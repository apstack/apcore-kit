#![cfg(feature = "device-auth")]

use std::time::Duration;

use apcore_kit::toolkit::auth::{
    DeviceAuthConfig, HttpTransport, RequestBody, ReqwestTransport,
};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

use crate::toolkit_common as common;

async fn accept_discovery_request(listener: &TcpListener, path: &str) -> TcpStream {
    let (stream, _) = listener.accept().await.unwrap();
    let mut request = BufReader::new(stream);
    let mut line = String::new();
    request.read_line(&mut line).await.unwrap();
    assert_eq!(line, format!("GET {path} HTTP/1.1\r\n"));
    loop {
        line.clear();
        assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
    }
    request.into_inner()
}

async fn serve_discovery(listener: TcpListener, issuer: &str, delay_headers: bool) {
    let metadata = serde_json::json!({
        "issuer": issuer,
        "device_authorization_endpoint": "https://example.com/device",
        "token_endpoint": "https://example.com/token",
    })
    .to_string();
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        metadata.len()
    );
    let mut stalled =
        accept_discovery_request(&listener, "/.well-known/oauth-authorization-server").await;
    if !delay_headers {
        stalled
            .write_all(format!("{headers}{{").as_bytes())
            .await
            .unwrap();
    }

    // Keep the first response incomplete until the client times out and tries the fallback.
    let mut fallback =
        accept_discovery_request(&listener, "/.well-known/openid-configuration").await;
    fallback
        .write_all(format!("{headers}{metadata}").as_bytes())
        .await
        .unwrap();
    fallback.shutdown().await.unwrap();
    drop(stalled);
}

#[tokio::test]
async fn test_discovery_http_timeout_covers_headers_and_body_and_allows_fallback() {
    for delay_headers in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let mut config = DeviceAuthConfig::new("test");
        config.issuer = Some(issuer.clone());
        // Allow the successful loopback request some scheduling headroom on loaded CI runners.
        config.http_timeout_seconds = Some(0.5);
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(
                config.discover_reported(),
                serve_discovery(listener, &issuer, delay_headers)
            )
        })
        .await
        .expect("discovery must honor its configured HTTP timeout");
        let (_, report) = result.expect("discovery must accept the fallback metadata");
        assert_eq!(report.candidate_used, Some(2));
        assert!(report
            .warnings
            .iter()
            .any(|warning| warning.contains("failed")));
    }
}

#[tokio::test]
async fn test_auth_post_http_timeout_covers_headers_and_complete_body() {
    for (drip, delay_headers) in [(false, true), (false, false), (true, false)] {
        let (base, _started, _closed, server) = common::slow_server(200, drip, delay_headers);
        let transport = ReqwestTransport::with_timeout(Duration::from_millis(80)).unwrap();
        let outcome = tokio::time::timeout(
            Duration::from_millis(250),
            transport.post(
                &base,
                &std::collections::HashMap::new(),
                RequestBody::Form("grant_type=device_code".into()),
            ),
        )
        .await;
        server.join().unwrap();
        assert!(outcome
            .expect(
                "authentication POST must retain its per-request timeout through body consumption"
            )
            .is_err());
    }
}
