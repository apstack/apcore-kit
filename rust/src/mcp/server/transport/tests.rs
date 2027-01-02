use super::*;
use std::error::Error;

use crate::mcp::conformance_fixtures;
use crate::mcp::server::router::SessionHandle;

// -----------------------------------------------------------------------
// Mock McpHandler for testing
// -----------------------------------------------------------------------

/// A mock handler that echoes back the request wrapped in a response envelope.
struct EchoHandler;

#[async_trait::async_trait]
impl McpHandler for EchoHandler {
    async fn handle_message(&self, message: Value) -> Option<Value> {
        // Simulate JSON-RPC: if the message has an "id", return a response.
        if message.get("id").is_some() {
            Some(serde_json::json!({
                "jsonrpc": "2.0",
                "id": message["id"],
                "result": message.get("params").cloned().unwrap_or(Value::Null),
            }))
        } else {
            // Notification — no response.
            None
        }
    }
}

// -----------------------------------------------------------------------
// Task 1 tests: TransportError
// -----------------------------------------------------------------------

#[test]
fn transport_error_invalid_port_display() {
    let err = TransportError::InvalidPort(0);
    assert_eq!(err.to_string(), "port must be between 1 and 65535, got 0");
}

#[test]
fn transport_error_invalid_host_display() {
    let err = TransportError::InvalidHost("".to_string());
    assert_eq!(err.to_string(), "invalid host: ");
}

#[test]
fn transport_error_io_wraps_and_preserves_message() {
    let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file gone");
    let err = TransportError::Io(io_err);
    assert_eq!(err.to_string(), "I/O error: file gone");
}

#[test]
fn transport_error_io_from_conversion() {
    let io_err = std::io::Error::other("boom");
    let err: TransportError = io_err.into();
    assert!(matches!(err, TransportError::Io(_)));
}

#[test]
fn transport_error_implements_std_error() {
    let err = TransportError::Server("oops".to_string());
    // Ensure it implements std::error::Error by using it as a trait object.
    let _: &dyn Error = &err;
}

#[test]
fn transport_error_server_display() {
    let err = TransportError::Server("something broke".to_string());
    assert_eq!(err.to_string(), "server error: something broke");
}

// -----------------------------------------------------------------------
// Task 2 tests: TransportManager struct
// -----------------------------------------------------------------------

#[test]
fn transport_manager_new_without_exporter() {
    let tm = TransportManager::new(None);
    assert!(tm.metrics_exporter.is_none());
    assert_eq!(tm.module_count, 0);
}

#[test]
fn transport_manager_new_with_exporter() {
    struct DummyExporter;
    impl MetricsExporter for DummyExporter {
        fn export_prometheus(&self) -> String {
            "dummy".to_string()
        }
    }
    let exporter: Arc<dyn MetricsExporter> = Arc::new(DummyExporter);
    let tm = TransportManager::new(Some(exporter));
    assert!(tm.metrics_exporter.is_some());
}

#[test]
fn transport_manager_module_count_defaults_to_zero() {
    let tm = TransportManager::new(None);
    assert_eq!(tm.module_count(), 0);
}

#[test]
fn transport_manager_set_module_count() {
    let mut tm = TransportManager::new(None);
    tm.set_module_count(5);
    assert_eq!(tm.module_count(), 5);
}

#[test]
fn validate_host_port_rejects_empty_host() {
    let result = TransportManager::validate_host_port("", 8080);
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        TransportError::InvalidHost(_)
    ));
}

#[test]
fn validate_host_port_rejects_port_zero() {
    let result = TransportManager::validate_host_port("localhost", 0);
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        TransportError::InvalidPort(0)
    ));
}

#[test]
fn validate_host_port_accepts_valid() {
    assert!(TransportManager::validate_host_port("127.0.0.1", 8080).is_ok());
    assert!(TransportManager::validate_host_port("localhost", 1).is_ok());
    assert!(TransportManager::validate_host_port("0.0.0.0", 65535).is_ok());
}

// -----------------------------------------------------------------------
// Task 3 tests: Health & Metrics
// -----------------------------------------------------------------------

#[test]
fn build_health_response_returns_ok_status() {
    let tm = TransportManager::new(None);
    let resp = tm.build_health_response();
    assert_eq!(resp.status, "ok");
    assert!(resp.uptime_seconds >= 0.0);
    assert_eq!(resp.module_count, 0);
}

#[test]
fn build_health_response_reflects_module_count() {
    let mut tm = TransportManager::new(None);
    tm.set_module_count(3);
    let resp = tm.build_health_response();
    assert_eq!(resp.module_count, 3);
}

#[test]
fn build_metrics_response_without_exporter_returns_err() {
    let tm = TransportManager::new(None);
    assert!(tm.build_metrics_response().is_err());
}

#[test]
fn build_metrics_response_with_exporter_returns_body() {
    struct MockExporter;
    impl MetricsExporter for MockExporter {
        fn export_prometheus(&self) -> String {
            "# HELP up\nup 1\n".to_string()
        }
    }
    let exporter: Arc<dyn MetricsExporter> = Arc::new(MockExporter);
    let tm = TransportManager::new(Some(exporter));
    let result = tm.build_metrics_response();
    assert!(result.is_ok());
    assert_eq!(result.unwrap(), "# HELP up\nup 1\n");
}

#[tokio::test]
async fn health_handler_returns_json() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let app = tm.health_metrics_router();

    let req = Request::builder()
        .uri("/health")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();

    assert_eq!(resp.status(), StatusCode::OK);

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "ok");
    assert_eq!(json["module_count"], 0);
    assert!(json["uptime_seconds"].as_f64().unwrap() >= 0.0);
}

#[tokio::test]
async fn metrics_handler_returns_404_without_exporter() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let app = tm.health_metrics_router();

    let req = Request::builder()
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn metrics_handler_returns_prometheus_text_with_exporter() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    struct MockExporter;
    impl MetricsExporter for MockExporter {
        fn export_prometheus(&self) -> String {
            "# TYPE gauge\nmy_metric 42\n".to_string()
        }
    }

    let exporter: Arc<dyn MetricsExporter> = Arc::new(MockExporter);
    let tm = Arc::new(TransportManager::new(Some(exporter)));
    let app = tm.health_metrics_router();

    let req = Request::builder()
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap();
    assert_eq!(ct, "text/plain; version=0.0.4; charset=utf-8");

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8(body.to_vec()).unwrap(),
        "# TYPE gauge\nmy_metric 42\n"
    );
}

#[tokio::test]
async fn health_handler_reflects_module_count() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let mut tm = TransportManager::new(None);
    tm.set_module_count(7);
    let tm = Arc::new(tm);
    let app = tm.health_metrics_router();

    let req = Request::builder()
        .uri("/health")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["module_count"], 7);
}

#[tokio::test]
async fn streamable_http_get_emits_endpoint_event_and_stays_open() {
    // [L-2] GET /mcp must open a per-connection SSE stream that emits the
    // `endpoint` event and then stays open (held by KeepAlive) rather than
    // closing immediately.
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let req = Request::builder()
        .method("GET")
        .uri("/mcp")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        ct.starts_with("text/event-stream"),
        "GET /mcp must be an SSE stream; content-type was {ct}"
    );

    // Read just the first frame; the stream stays open afterwards, so wrap
    // the read in a timeout (a closed-immediately stream would instead
    // yield None / end quickly).
    let mut body = resp.into_body();
    let frame = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame())
        .await
        .expect("first SSE frame should arrive promptly")
        .expect("stream must yield a frame")
        .expect("frame must not be an error");
    let data = frame.into_data().expect("data frame");
    let text = String::from_utf8_lossy(&data);
    assert!(
        text.contains("event:endpoint") || text.contains("event: endpoint"),
        "first SSE frame must be the endpoint event; got: {text:?}"
    );
    assert!(
        text.contains("/mcp?sessionId="),
        "endpoint event must carry the session-scoped URL; got: {text:?}"
    );
}

// -----------------------------------------------------------------------
// Task 4 tests: stdio transport
// -----------------------------------------------------------------------

#[tokio::test]
async fn stdio_reads_jsonrpc_request_and_writes_response() {
    let input = r#"{"jsonrpc":"2.0","id":1,"method":"ping","params":{}}"#.to_string() + "\n";
    let reader = std::io::Cursor::new(input.into_bytes());
    let mut output = Vec::new();

    let tm = TransportManager::new(None);
    let handler = EchoHandler;
    let result = tm.run_stdio_with_io(reader, &mut output, &handler).await;

    assert!(result.is_ok());
    let response_str = String::from_utf8(output).unwrap();
    let response: Value = serde_json::from_str(response_str.trim()).unwrap();
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], 1);
}

#[tokio::test]
async fn stdio_eof_returns_ok() {
    let reader = std::io::Cursor::new(Vec::<u8>::new());
    let mut output = Vec::new();

    let tm = TransportManager::new(None);
    let handler = EchoHandler;
    let result = tm.run_stdio_with_io(reader, &mut output, &handler).await;

    assert!(result.is_ok());
    assert!(output.is_empty());
}

/// [A-D-TR-2] stdio teardown must cancel the session's async tasks.
///
/// `StdioSessionGuard::drop` removed the session from the registry but
/// never reached the cancel handler — `notify_cancel` had exactly one call
/// site in the file, `SseSessionGuard::drop`. The
/// `set_async_task_bridge` / `set_cancel_handler` Contract is not
/// restricted to network transports, and Python honours it on stdio.
#[tokio::test]
async fn stdio_teardown_notifies_cancel_handler() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = Arc::new(AtomicUsize::new(0));
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));

    let calls_cb = Arc::clone(&calls);
    let seen_cb = Arc::clone(&seen);
    let mut tm = TransportManager::new(None);
    tm.set_cancel_handler(Some(Arc::new(move |session_id: &str| {
        calls_cb.fetch_add(1, Ordering::SeqCst);
        seen_cb.lock().unwrap().push(session_id.to_string());
    })));

    let reader = std::io::Cursor::new(Vec::<u8>::new());
    let mut output = Vec::new();
    tm.run_stdio_with_io(reader, &mut output, &EchoHandler)
        .await
        .expect("stdio run");

    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "stdio teardown must invoke the cancel handler exactly once"
    );
    assert!(
        !seen.lock().unwrap()[0].is_empty(),
        "the cancel handler must receive the stdio session id"
    );
}

#[tokio::test]
async fn stdio_invalid_json_is_skipped() {
    // First line is invalid, second line is valid.
    let input = "not-json\n{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"test\"}\n".to_string();
    let reader = std::io::Cursor::new(input.into_bytes());
    let mut output = Vec::new();

    let tm = TransportManager::new(None);
    let handler = EchoHandler;
    let result = tm.run_stdio_with_io(reader, &mut output, &handler).await;

    assert!(result.is_ok());
    let response_str = String::from_utf8(output).unwrap();
    let response: Value = serde_json::from_str(response_str.trim()).unwrap();
    assert_eq!(response["id"], 2);
}

#[tokio::test]
async fn stdio_notification_produces_no_output() {
    // Notification: no "id" field — handler returns None.
    let input = r#"{"jsonrpc":"2.0","method":"notify"}"#.to_string() + "\n";
    let reader = std::io::Cursor::new(input.into_bytes());
    let mut output = Vec::new();

    let tm = TransportManager::new(None);
    let handler = EchoHandler;
    let result = tm.run_stdio_with_io(reader, &mut output, &handler).await;

    assert!(result.is_ok());
    assert!(output.is_empty());
}

#[tokio::test]
async fn stdio_multiple_requests() {
    let input = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"a"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"b"}"#,
        "\n",
    )
    .to_string();
    let reader = std::io::Cursor::new(input.into_bytes());
    let mut output = Vec::new();

    let tm = TransportManager::new(None);
    let handler = EchoHandler;
    tm.run_stdio_with_io(reader, &mut output, &handler)
        .await
        .unwrap();

    let output_str = String::from_utf8(output).unwrap();
    let lines: Vec<&str> = output_str.trim().split('\n').collect();
    assert_eq!(lines.len(), 2);
    let r1: Value = serde_json::from_str(lines[0]).unwrap();
    let r2: Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(r1["id"], 1);
    assert_eq!(r2["id"], 2);
}

#[tokio::test]
async fn stdio_empty_lines_are_skipped() {
    let input = "\n\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"x\"}\n\n".to_string();
    let reader = std::io::Cursor::new(input.into_bytes());
    let mut output = Vec::new();

    let tm = TransportManager::new(None);
    let handler = EchoHandler;
    tm.run_stdio_with_io(reader, &mut output, &handler)
        .await
        .unwrap();

    let output_str = String::from_utf8(output).unwrap();
    let lines: Vec<&str> = output_str.trim().split('\n').collect();
    assert_eq!(lines.len(), 1);
}

// -----------------------------------------------------------------------
// Task 5 tests: streamable-HTTP transport
// -----------------------------------------------------------------------

#[tokio::test]
async fn streamable_http_app_health_returns_200() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let req = Request::builder()
        .uri("/health")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn streamable_http_app_metrics_returns_404_without_exporter() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let req = Request::builder()
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn streamable_http_post_mcp_returns_jsonrpc_response() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 42,
        "method": "tools/list",
        "params": {}
    });
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().get("mcp-session-id").is_some());

    let resp_body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(json["jsonrpc"], "2.0");
    assert_eq!(json["id"], 42);
}

#[tokio::test]
async fn test_http_protocol_header_rejects_invalid_values() {
    use axum::body::Body;
    use axum::http::{HeaderValue, Request};
    use tower::ServiceExt;

    let transport = Arc::new(TransportManager::new(None));
    let app = transport.build_streamable_http_app(Arc::new(EchoHandler), None);
    for header in [
        HeaderValue::from_static("2099-01-01"),
        HeaderValue::from_static(""),
        HeaderValue::from_bytes(&[0xff]).unwrap(),
    ] {
        for method in ["POST", "GET", "DELETE"] {
            let request = Request::builder()
                .method(method)
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("mcp-protocol-version", header.clone())
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                ))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{method}");
        }
    }
}

#[tokio::test]
async fn streamable_http_post_notification_returns_202() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    // Notification: no "id" field.
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();

    assert_eq!(resp.status(), StatusCode::ACCEPTED);
}

#[tokio::test]
async fn streamable_http_delete_mcp_returns_200() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let req = Request::builder()
        .method("DELETE")
        .uri("/mcp")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn streamable_http_extra_routes_are_merged() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);

    let extra = Router::new().route("/custom", get(|| async { "custom-response" }));
    let app = tm.build_streamable_http_app(handler, Some(extra));

    let req = Request::builder()
        .uri("/custom")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(String::from_utf8(body.to_vec()).unwrap(), "custom-response");
}

#[tokio::test]
async fn run_streamable_http_rejects_empty_host() {
    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let result = tm.run_streamable_http(handler, "", 8080, None).await;
    assert!(matches!(result, Err(TransportError::InvalidHost(_))));
}

#[tokio::test]
async fn run_streamable_http_rejects_port_zero() {
    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let result = tm.run_streamable_http(handler, "localhost", 0, None).await;
    assert!(matches!(result, Err(TransportError::InvalidPort(0))));
}

#[tokio::test]
async fn streamable_http_get_mcp_returns_sse() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let req = Request::builder().uri("/mcp").body(Body::empty()).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(ct.contains("text/event-stream"));
}

// -----------------------------------------------------------------------
// Task 6 tests: SSE transport (deprecated)
// -----------------------------------------------------------------------

#[tokio::test]
async fn sse_app_health_returns_200() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    #[allow(deprecated)]
    let app = tm.build_sse_app(handler, None);

    let req = Request::builder()
        .uri("/health")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[tokio::test]
async fn sse_app_metrics_returns_404_without_exporter() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    #[allow(deprecated)]
    let app = tm.build_sse_app(handler, None);

    let req = Request::builder()
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

/// Open a `GET /sse` stream and return its body plus the session id read
/// off the mandatory `endpoint` event.
async fn open_sse_session(app: &Router) -> (axum::body::Body, String) {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let req = Request::builder().uri("/sse").body(Body::empty()).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body();
    let text = read_sse_chunk(&mut body).await;
    assert!(
        text.contains("event:endpoint") || text.contains("event: endpoint"),
        "first SSE frame must be the endpoint event; got: {text:?}"
    );
    let session_id = text
        .split("sessionId=")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("endpoint event must carry sessionId")
        .to_string();
    (body, session_id)
}

/// Read the next data chunk from an SSE body as UTF-8 text.
async fn read_sse_chunk(body: &mut axum::body::Body) -> String {
    use http_body_util::BodyExt;

    let frame = tokio::time::timeout(std::time::Duration::from_secs(2), body.frame())
        .await
        .expect("SSE frame should arrive promptly")
        .expect("stream must yield a frame")
        .expect("frame must not be an error");
    let data = frame.into_data().expect("data frame");
    String::from_utf8_lossy(&data).to_string()
}

/// Collect the next `count` JSON-RPC responses carried by `message` events.
async fn collect_sse_responses(body: &mut axum::body::Body, count: usize) -> Vec<Value> {
    collect_sse_messages(body, count, |message| message.get("id").is_some()).await
}

async fn collect_sse_messages(
    body: &mut axum::body::Body,
    count: usize,
    accept: impl Fn(&Value) -> bool,
) -> Vec<Value> {
    let mut responses = Vec::new();
    while responses.len() < count {
        let chunk = read_sse_chunk(body).await;
        for line in chunk.lines() {
            let Some(payload) = line.strip_prefix("data:") else {
                continue;
            };
            let Ok(value) = serde_json::from_str::<Value>(payload.trim()) else {
                continue;
            };
            if accept(&value) {
                responses.push(value);
            }
        }
    }
    responses
}

/// Collect the JSON-RPC ids carried by the next `count` `message` events.
async fn collect_sse_response_ids(body: &mut axum::body::Body, count: usize) -> Vec<i64> {
    collect_sse_responses(body, count)
        .await
        .iter()
        .filter_map(|v| v.get("id").and_then(Value::as_i64))
        .collect()
}

/// POST a JSON-RPC request bound to a specific SSE session.
async fn post_sse_message(app: &Router, session_id: &str, id: i64) -> StatusCode {
    post_sse_message_with_params(app, session_id, id, Value::Null)
        .await
        .0
}

/// POST a JSON-RPC request carrying explicit `params` to a specific
/// SSE session. `Value::Null` omits the member entirely. Returns the
/// status and the response body — the two 400 branches of
/// `sse_messages_handler` are distinguishable only by their body.
async fn post_sse_message_with_params(
    app: &Router,
    session_id: &str,
    id: i64,
    params: Value,
) -> (StatusCode, String) {
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let mut body = serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": "test" });
    if !params.is_null() {
        body["params"] = params;
    }
    let req = Request::builder()
        .method("POST")
        .uri(format!("/messages/?sessionId={session_id}"))
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8_lossy(&bytes).to_string())
}

/// Wait for the consumer task to notice its client left and deregister.
///
/// Polls the registry rather than probing `POST /messages/`: a probe is
/// itself a message, and the zombie-consumer regression only tears down
/// *after* pulling one more message off the queue, so a probing wait
/// would feed the zombie and then report success.
///
/// Panics if the session outlives its stream — that is the registry leak
/// this suite exists to catch, so it must fail loudly rather than fall
/// through unasserted.
async fn await_session_removal(sessions: &SseSessions, session_id: &str) {
    for _ in 0..1000 {
        tokio::task::yield_now().await;
        if !lock_sessions(sessions).contains_key(session_id) {
            return;
        }
    }
    panic!("session {session_id} was still registered after its stream closed");
}

fn sse_test_app() -> Router {
    sse_test_app_parts().0
}

/// An SSE test app plus its live-session registry.
fn sse_test_app_parts() -> (Router, SseSessions) {
    sse_test_app_parts_with(Arc::new(TransportManager::new(None)), Arc::new(EchoHandler))
}

/// As [`sse_test_app_parts`], with a caller-supplied manager and handler.
fn sse_test_app_parts_with(
    tm: Arc<TransportManager>,
    handler: Arc<dyn McpHandler>,
) -> (Router, SseSessions) {
    #[allow(deprecated)]
    tm.build_sse_app_parts(handler, None)
}

#[tokio::test]
async fn sse_dispatch_rebinds_the_current_authenticated_owner() {
    struct IdentityEcho;

    #[async_trait::async_trait]
    impl McpHandler for IdentityEcho {
        async fn handle_message(&self, message: Value) -> Option<Value> {
            Some(serde_json::json!({
                "id": message["id"],
                "roles": request_identity().as_ref().map(|identity| identity.roles()),
            }))
        }
    }

    let identity = |id: &str, role: &str| {
        apcore::Identity::new(
            id.to_owned(),
            "user".into(),
            vec![role.to_owned()],
            std::collections::HashMap::new(),
        )
    };
    let app = sse_test_app_parts_with(
        Arc::new(TransportManager::new(None)),
        Arc::new(IdentityEcho),
    )
    .0;
    let (mut stream, session_id) = AUTH_IDENTITY
        .scope(Some(identity("user", "previous")), open_sse_session(&app))
        .await;
    let denied = AUTH_IDENTITY
        .scope(
            Some(identity("other-user", "different")),
            post_sse_message(&app, &session_id, 1),
        )
        .await;
    assert_eq!(denied, StatusCode::BAD_REQUEST);
    let accepted = AUTH_IDENTITY
        .scope(
            Some(identity("user", "current")),
            post_sse_message(&app, &session_id, 2),
        )
        .await;
    assert_eq!(accepted, StatusCode::ACCEPTED);
    let responses = collect_sse_responses(&mut stream, 1).await;
    assert_eq!(
        responses,
        vec![serde_json::json!({"id":2,"roles":["current"]})]
    );
}

fn scoped_test_identity(subject: &str, scopes: &[&str]) -> apcore::Identity {
    let root = apcore::Identity::new(
        subject.into(),
        "user".into(),
        Vec::new(),
        Default::default(),
    )
    .with_authority(
        Some(vec!["read".into(), "write".into()]),
        Some("issuer".into()),
    )
    .unwrap();
    let actor = apcore::Identity::new(
        "worker".into(),
        "agent".into(),
        Vec::new(),
        Default::default(),
    );
    root.delegate(
        actor,
        scopes.iter().map(|scope| (*scope).to_owned()).collect(),
    )
    .unwrap()
}

#[tokio::test]
async fn delegated_sse_binds_the_open_response_stream_to_its_authority() {
    let app = sse_test_app();
    let original = scoped_test_identity("alice", &["read", "write"]);
    let (_stream, id) = AUTH_IDENTITY
        .scope(Some(original), open_sse_session(&app))
        .await;
    for requester in [
        scoped_test_identity("bob", &["read", "write"]),
        scoped_test_identity("alice", &["read"]),
    ] {
        let status = AUTH_IDENTITY
            .scope(Some(requester), post_sse_message(&app, &id, 1))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let equivalent = scoped_test_identity("alice", &["write", "read"]);
    let status = AUTH_IDENTITY
        .scope(Some(equivalent), post_sse_message(&app, &id, 2))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
}

#[tokio::test]
async fn delegated_streamable_http_reuses_only_equivalent_authority() {
    let app = Arc::new(TransportManager::new(None))
        .build_streamable_http_app(Arc::new(EchoHandler), None);
    let original = scoped_test_identity("alice", &["read", "write"]);
    let initialize = serde_json::json!({"jsonrpc":"2.0", "id":1, "method":"initialize"});
    let initial = AUTH_IDENTITY
        .scope(
            Some(original),
            post_http_rpc(&app, None, initialize.clone()),
        )
        .await;
    let id = initial.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_string();
    let narrowed = scoped_test_identity("alice", &["read"]);
    let ping = serde_json::json!({"jsonrpc":"2.0", "id":2, "method":"ping"});
    let other = scoped_test_identity("bob", &["read", "write"]);
    for different in [other, narrowed.clone()] {
        let denied = AUTH_IDENTITY
            .scope(
                Some(different),
                post_http_rpc(&app, Some(&id), ping.clone()),
            )
            .await;
        assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    }
    let refreshed = scoped_test_identity("alice", &["write", "read"]);
    let accepted = AUTH_IDENTITY
        .scope(
            Some(refreshed),
            post_http_rpc(&app, Some(&id), ping.clone()),
        )
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
    let second_session = AUTH_IDENTITY
        .scope(
            Some(narrowed.clone()),
            post_http_rpc(&app, None, initialize),
        )
        .await;
    let new_id = second_session.headers()["mcp-session-id"].to_str().unwrap();
    assert_ne!(id, new_id);
    let accepted = AUTH_IDENTITY
        .scope(Some(narrowed), post_http_rpc(&app, Some(new_id), ping))
        .await;
    assert_eq!(accepted.status(), StatusCode::OK);
}

#[tokio::test]
async fn sse_messages_post_returns_202_for_a_live_session() {
    let app = sse_test_app();
    let (_body, session_id) = open_sse_session(&app).await;
    assert_eq!(
        post_sse_message(&app, &session_id, 1).await,
        StatusCode::ACCEPTED
    );
}

#[tokio::test]
async fn sse_messages_post_rejects_missing_session_id() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let app = sse_test_app();
    let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "test" });
    let req = Request::builder()
        .method("POST")
        .uri("/messages/")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn sse_messages_post_rejects_unknown_session_id() {
    let app = sse_test_app();
    assert_eq!(
        post_sse_message(&app, "no-such-session", 1).await,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn sse_get_returns_event_stream() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let app = sse_test_app();
    let req = Request::builder().uri("/sse").body(Body::empty()).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(ct.contains("text/event-stream"));
}

#[tokio::test]
async fn sse_get_emits_endpoint_event_before_any_message() {
    // A spec-compliant SSE client waits for `endpoint` to learn the POST
    // URL; a stream that stays silent until the first response hangs it.
    let app = sse_test_app();
    let (_body, session_id) = open_sse_session(&app).await;
    assert!(!session_id.is_empty());
}

#[tokio::test]
async fn sse_dispatch_stamps_the_connection_session_id() {
    // Without this the session id never reaches the AsyncTaskBridge:
    // `notify_cancel` fires with the server-minted uuid on disconnect,
    // but `session_tasks` is keyed from `params._meta.sessionId`, so
    // `cancel_session_tasks` matches zero tasks and a submitted task
    // runs to completion after the client is gone.
    let app = sse_test_app();
    let (mut body, session_id) = open_sse_session(&app).await;
    assert_eq!(
        post_sse_message_with_params(&app, &session_id, 1, serde_json::json!({}))
            .await
            .0,
        StatusCode::ACCEPTED
    );

    // EchoHandler mirrors `params` back as `result`.
    let responses = collect_sse_responses(&mut body, 1).await;
    assert_eq!(
        responses[0]["result"]["_meta"]["sessionId"],
        Value::String(session_id.clone()),
        "the dispatched message must carry this connection's session id"
    );
}

#[tokio::test]
async fn sse_dispatch_overwrites_a_client_supplied_session_id() {
    // A client that could name its own session could name someone
    // else's: `notifications/cancelled` routes a caller-supplied key
    // straight into `cancel_session_tasks`. The transport id must win.
    let app = sse_test_app();
    let (mut body, session_id) = open_sse_session(&app).await;
    let params = serde_json::json!({
        "_meta": { "sessionId": "victim-session", "progressToken": 7 }
    });
    assert_eq!(
        post_sse_message_with_params(&app, &session_id, 1, params)
            .await
            .0,
        StatusCode::ACCEPTED
    );

    let responses = collect_sse_responses(&mut body, 1).await;
    let meta = &responses[0]["result"]["_meta"];
    assert_eq!(
        meta["sessionId"],
        Value::String(session_id),
        "a client-supplied sessionId must be overwritten, not honoured"
    );
    assert_eq!(
        meta["progressToken"], 7,
        "stamping must preserve the other _meta members"
    );
}

#[test]
fn stamp_session_id_replaces_a_non_object_meta() {
    let mut message = serde_json::json!({
        "method": "tools/call",
        "params": { "name": "t", "_meta": "not-an-object" }
    });
    stamp_session_id(&mut message, "sess-1");
    assert_eq!(message["params"]["_meta"]["sessionId"], "sess-1");
    assert_eq!(message["params"]["name"], "t");
}

#[test]
fn test_stamp_session_id_preserves_malformed_params_and_stamps_absent_params() {
    for mut message in [
        serde_json::json!({ "method": "tools/list", "params": [1, 2] }),
        serde_json::json!({ "method": "tools/list", "params": null }),
    ] {
        let before = message.clone();
        stamp_session_id(&mut message, "sess-1");
        assert_eq!(message, before);
    }
    let mut message = serde_json::json!({"method":"tools/list"});
    stamp_session_id(&mut message, "sess-1");
    assert_eq!(message["params"]["_meta"]["sessionId"], "sess-1");
}

#[test]
fn test_protocol_metadata_is_transport_owned() {
    let mut message = serde_json::json!({"method":"tools/call","params":{
            "_meta":{"sessionId":"forged","_meta":{"sessionId":"forged-nested"},
                     "mcpProtocolVersion":"2025-06-18","progressToken":"p"}}});
    stamp_stateless_protocol(&mut message, "2025-03-26");
    assert_eq!(
        message["params"]["_meta"]["mcpProtocolVersion"],
        "2025-03-26"
    );
    assert!(message["params"]["_meta"].get("sessionId").is_none());
    assert!(message["params"]["_meta"]["_meta"]
        .get("sessionId")
        .is_none());
    stamp_session_id(&mut message, "real-session");
    assert!(message["params"]["_meta"]
        .get("mcpProtocolVersion")
        .is_none());
    assert_eq!(message["params"]["_meta"]["sessionId"], "real-session");
    assert_eq!(message["params"]["_meta"]["progressToken"], "p");
}

#[tokio::test]
async fn sse_concurrent_sessions_receive_only_their_own_responses() {
    // Two simultaneous streams. The pre-fix implementation shared one
    // process-global receiver behind an `Arc<Mutex<..>>` whose guard was
    // held across `recv().await`; tokio's Mutex is FIFO-fair, so the two
    // consumers alternated strictly and handed out responses round-robin.
    //
    // The ids are therefore posted in *runs* — 1,2,3 to A then 4,5,6 to B
    // — and asserted unsorted. Round-robin over a shared queue can only
    // produce the alternating split {1,3,5}/{2,4,6}, so it cannot satisfy
    // these assertions no matter how the streams are scheduled. (An
    // interleaved post order plus `sort_unstable()` is satisfied *by* the
    // bug, which is what the previous version of this test did.)
    let (app, sessions) = sse_test_app_parts();
    let (mut body_a, session_a) = open_sse_session(&app).await;
    let (mut body_b, session_b) = open_sse_session(&app).await;
    assert_ne!(
        session_a, session_b,
        "each connection needs its own session"
    );

    for (session, id) in [
        (&session_a, 1),
        (&session_a, 2),
        (&session_a, 3),
        (&session_b, 4),
        (&session_b, 5),
        (&session_b, 6),
    ] {
        assert_eq!(
            post_sse_message(&app, session, id).await,
            StatusCode::ACCEPTED
        );
    }

    // Sorted, because dispatch within a session is concurrent and
    // responses may complete out of order. Sorting is safe here in a way
    // it was not before: the round-robin split is {1,3,5}/{2,4,6}, which
    // does not become {1,2,3}/{4,5,6} under any ordering.
    let mut ids_a = collect_sse_response_ids(&mut body_a, 3).await;
    let mut ids_b = collect_sse_response_ids(&mut body_b, 3).await;
    ids_a.sort_unstable();
    ids_b.sort_unstable();
    assert_eq!(ids_a, vec![1, 2, 3], "stream A leaked or lost responses");
    assert_eq!(ids_b, vec![4, 5, 6], "stream B leaked or lost responses");

    // Partial regression guard: isolation restored but the zombie
    // consumer reintroduced. A leaves; its consumer must go with it
    // unprompted (so the very next post to A is rejected rather than
    // silently eaten), while B — untouched by A's departure — keeps
    // working.
    drop(body_a);
    await_session_removal(&sessions, &session_a).await;
    let (status, message) = post_sse_message_with_params(&app, &session_a, 99, Value::Null).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a departed session must stop accepting messages"
    );
    assert_eq!(message, "unknown session");
    assert_eq!(
        post_sse_message(&app, &session_b, 7).await,
        StatusCode::ACCEPTED,
        "one client leaving must not disturb another's session"
    );
    assert_eq!(collect_sse_response_ids(&mut body_b, 1).await, vec![7]);
}

#[tokio::test]
async fn sse_disconnect_does_not_swallow_later_messages() {
    // Every past disconnect used to leave a zombie consumer that ate
    // exactly one subsequent message while POST still answered 202.
    let (app, sessions) = sse_test_app_parts();
    for _ in 0..3 {
        let (body, session_id) = open_sse_session(&app).await;
        drop(body);
        // The consumer must notice the closed stream on its own, without
        // being handed a message to trip over.
        await_session_removal(&sessions, &session_id).await;
        let (status, message) =
            post_sse_message_with_params(&app, &session_id, 0, Value::Null).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "the first message after a disconnect was consumed, not rejected"
        );
        assert_eq!(message, "unknown session");
    }

    let (mut body, session_id) = open_sse_session(&app).await;
    for id in [1, 2, 3] {
        assert_eq!(
            post_sse_message(&app, &session_id, id).await,
            StatusCode::ACCEPTED
        );
    }
    let mut ids = collect_sse_response_ids(&mut body, 3).await;
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![1, 2, 3],
        "messages were swallowed after disconnect"
    );
}

#[tokio::test]
async fn sse_disconnect_deregisters_the_session() {
    // Status codes alone cannot certify deregistration: drop the
    // `sessions.remove(..)` call and a post to a dead session still
    // answers 400, just via the "the stream closed between lookup and
    // send" arm instead of the registry miss. The two are told apart
    // only by their body, and only the registry itself can show that
    // the entry is gone rather than merely inert — an unbounded leak
    // otherwise goes undetected for the lifetime of the process.
    let (app, sessions) = sse_test_app_parts();

    let (body, session_id) = open_sse_session(&app).await;
    assert!(
        lock_sessions(&sessions).contains_key(&session_id),
        "an open stream must be registered"
    );

    drop(body);
    await_session_removal(&sessions, &session_id).await;
    assert!(
        lock_sessions(&sessions).is_empty(),
        "the closed session leaked into the registry"
    );

    let (status, message) = post_sse_message_with_params(&app, &session_id, 1, Value::Null).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message, "unknown session",
        "the rejection must come from the registry miss, not from a send \
             onto a dropped receiver of a still-registered session"
    );
}

/// A handler that holds message id 1 until released and answers every
/// other id immediately. Stands in for a slow `tools/call` with a cheap
/// `ping` pipelined behind it.
struct GatedHandler {
    release: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl McpHandler for GatedHandler {
    async fn handle_message(&self, message: Value) -> Option<Value> {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        if id == 1 {
            self.release.notified().await;
        }
        Some(serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": null }))
    }
}

#[tokio::test]
async fn sse_dispatch_does_not_head_of_line_block_a_session() {
    // `handle_message` used to be awaited inside the select arm, so one
    // slow call stalled every later message on that connection — and
    // stalled disconnect detection with it, delaying TM-4 cancellation
    // by the full duration of the slow call.
    let release = Arc::new(tokio::sync::Notify::new());
    let (app, _sessions) = sse_test_app_parts_with(
        Arc::new(TransportManager::new(None)),
        Arc::new(GatedHandler {
            release: Arc::clone(&release),
        }),
    );
    let (mut body, session_id) = open_sse_session(&app).await;

    // 1 blocks; 2 is posted behind it and must not wait for it.
    assert_eq!(
        post_sse_message(&app, &session_id, 1).await,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        post_sse_message(&app, &session_id, 2).await,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        collect_sse_response_ids(&mut body, 1).await,
        vec![2],
        "a cheap message must overtake a blocked one"
    );

    // `notify_one` stores a permit, so it cannot be missed if the waiter
    // has not reached `notified()` yet.
    release.notify_one();
    assert_eq!(collect_sse_response_ids(&mut body, 1).await, vec![1]);
}

/// A handler that panics on message id 1 and echoes anything else.
struct PanickingHandler;

#[async_trait::async_trait]
impl McpHandler for PanickingHandler {
    async fn handle_message(&self, message: Value) -> Option<Value> {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        assert_ne!(id, 1, "deliberate handler panic");
        Some(serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": null }))
    }
}

/// A `TransportManager` whose cancel handler records the session ids it
/// is called with, plus that record.
#[allow(clippy::type_complexity)]
fn recording_transport_manager() -> (Arc<TransportManager>, Arc<std::sync::Mutex<Vec<String>>>) {
    let cancelled: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(vec![]));
    let recorder = Arc::clone(&cancelled);
    let mut tm = TransportManager::new(None);
    tm.set_cancel_handler(Some(Arc::new(move |session_id: &str| {
        recorder
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(session_id.to_string());
    })));
    (Arc::new(tm), cancelled)
}

#[test]
fn sse_session_guard_deregisters_during_a_panic_unwind() {
    // Teardown used to be two statements after the dispatch loop, which
    // an unwind walks straight past: the registry entry would leak for
    // the lifetime of the process and TM-4 cancellation would never run
    // for the tasks that session had launched. Drop runs on the unwind
    // path; straight-line code does not.
    //
    // The panic message this prints to stderr is expected.
    let sessions: SseSessions = Arc::new(std::sync::Mutex::new(Default::default()));
    let (tm, cancelled) = recording_transport_manager();
    let (inbound_tx, _inbound_rx) = tokio::sync::mpsc::channel::<SseInbound>(1);

    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _guard = SseSessionGuard::register(
            "sess-1".to_string(),
            Arc::clone(&sessions),
            Arc::clone(&tm),
            inbound_tx,
            None,
        );
        assert!(lock_sessions(&sessions).contains_key("sess-1"));
        panic!("deliberate panic while the session is registered");
    }));

    assert!(unwound.is_err(), "the panic must have propagated");
    assert!(
        lock_sessions(&sessions).is_empty(),
        "the session leaked into the registry across an unwind"
    );
    assert_eq!(
        *cancelled.lock().unwrap_or_else(|p| p.into_inner()),
        vec!["sess-1".to_string()],
        "TM-4 cancellation must run on the unwind path too"
    );
}

#[tokio::test]
async fn sse_handler_panic_does_not_kill_the_session() {
    // Concurrent dispatch confines a panicking handler to its own task,
    // so one bad message no longer takes the whole connection with it —
    // and teardown still happens, on the guard, when the client leaves.
    //
    // The panic message this prints to stderr is expected.
    let (tm, cancelled) = recording_transport_manager();
    let (app, sessions) = sse_test_app_parts_with(tm, Arc::new(PanickingHandler));

    let (mut body, session_id) = open_sse_session(&app).await;
    assert_eq!(
        post_sse_message(&app, &session_id, 1).await,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        post_sse_message(&app, &session_id, 2).await,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        collect_sse_response_ids(&mut body, 1).await,
        vec![2],
        "a panic in one dispatch must not stop the session serving others"
    );

    drop(body);
    await_session_removal(&sessions, &session_id).await;
    assert!(lock_sessions(&sessions).is_empty());
    assert_eq!(
        *cancelled.lock().unwrap_or_else(|p| p.into_inner()),
        vec![session_id]
    );
}

#[tokio::test]
async fn sse_extra_routes_are_merged() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let extra = Router::new().route("/extra", get(|| async { "extra" }));
    #[allow(deprecated)]
    let app = tm.build_sse_app(handler, Some(extra));

    let req = Request::builder()
        .uri("/extra")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
}

#[allow(deprecated)]
#[tokio::test]
async fn run_sse_rejects_empty_host() {
    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let result = tm.run_sse(handler, "", 8080, None).await;
    assert!(matches!(result, Err(TransportError::InvalidHost(_))));
}

#[allow(deprecated)]
#[tokio::test]
async fn run_sse_rejects_port_zero() {
    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let result = tm.run_sse(handler, "localhost", 0, None).await;
    assert!(matches!(result, Err(TransportError::InvalidPort(0))));
}

// -----------------------------------------------------------------------
// Additional unit tests: edge cases and error paths
// -----------------------------------------------------------------------

#[test]
fn transport_error_bind_display() {
    // Construct a Bind error with a hyper::Error source.
    // We can't easily construct hyper::Error directly, so test the other variants.
    let err = TransportError::Server("bind failed".to_string());
    assert!(err.to_string().contains("bind failed"));
}

#[test]
fn transport_error_is_debug() {
    let err = TransportError::InvalidPort(99);
    let debug = format!("{:?}", err);
    assert!(debug.contains("InvalidPort"));
    assert!(debug.contains("99"));
}

#[test]
fn transport_error_invalid_host_preserves_value() {
    let err = TransportError::InvalidHost("bad-host!".to_string());
    assert_eq!(err.to_string(), "invalid host: bad-host!");
}

#[test]
fn transport_error_invalid_port_boundary_65535() {
    let err = TransportError::InvalidPort(65535);
    assert_eq!(
        err.to_string(),
        "port must be between 1 and 65535, got 65535"
    );
}

#[test]
fn validate_host_port_rejects_both_invalid() {
    // Empty host is checked first.
    let result = TransportManager::validate_host_port("", 0);
    assert!(matches!(
        result.unwrap_err(),
        TransportError::InvalidHost(_)
    ));
}

#[test]
fn health_response_serializes_correctly() {
    let tm = TransportManager::new(None);
    let resp = tm.build_health_response();
    let json = serde_json::to_value(&resp).unwrap();
    assert!(json.get("status").is_some());
    assert!(json.get("uptime_seconds").is_some());
    assert!(json.get("module_count").is_some());
}

#[tokio::test]
async fn stdio_whitespace_only_lines_are_skipped() {
    let input = "   \n\t\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"x\"}\n".to_string();
    let reader = std::io::Cursor::new(input.into_bytes());
    let mut output = Vec::new();

    let tm = TransportManager::new(None);
    let handler = EchoHandler;
    tm.run_stdio_with_io(reader, &mut output, &handler)
        .await
        .unwrap();

    let output_str = String::from_utf8(output).unwrap();
    let lines: Vec<&str> = output_str.trim().split('\n').collect();
    assert_eq!(lines.len(), 1);
    let r: Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(r["id"], 1);
}

#[tokio::test]
async fn stdio_response_ends_with_newline() {
    let input = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_string() + "\n";
    let reader = std::io::Cursor::new(input.into_bytes());
    let mut output = Vec::new();

    let tm = TransportManager::new(None);
    let handler = EchoHandler;
    tm.run_stdio_with_io(reader, &mut output, &handler)
        .await
        .unwrap();

    // Each response line must end with \n.
    assert!(output.last() == Some(&b'\n'));
}

#[tokio::test]
async fn stdio_mixed_notifications_and_requests() {
    let input = concat!(
        r#"{"jsonrpc":"2.0","method":"notify1"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"req1"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notify2"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"req2"}"#,
        "\n",
    )
    .to_string();
    let reader = std::io::Cursor::new(input.into_bytes());
    let mut output = Vec::new();

    let tm = TransportManager::new(None);
    let handler = EchoHandler;
    tm.run_stdio_with_io(reader, &mut output, &handler)
        .await
        .unwrap();

    let output_str = String::from_utf8(output).unwrap();
    let lines: Vec<&str> = output_str.trim().split('\n').collect();
    // Only 2 responses for the 2 requests (notifications produce nothing).
    assert_eq!(lines.len(), 2);
}

#[tokio::test]
async fn streamable_http_metrics_returns_200_with_exporter() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    struct MockExporter;
    impl MetricsExporter for MockExporter {
        fn export_prometheus(&self) -> String {
            "test_metric 1\n".to_string()
        }
    }

    let exporter: Arc<dyn MetricsExporter> = Arc::new(MockExporter);
    let tm = Arc::new(TransportManager::new(Some(exporter)));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let req = Request::builder()
        .uri("/metrics")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(String::from_utf8(body.to_vec()).unwrap(), "test_metric 1\n");
}

#[tokio::test]
async fn streamable_http_unknown_route_returns_404() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let req = Request::builder()
        .uri("/nonexistent")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn streamable_http_post_mcp_returns_session_id_header() {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"test"});
    let req = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body).unwrap()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();

    let session_id = resp
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap();
    // Session ID should be a valid UUID (36 chars with hyphens).
    assert_eq!(session_id.len(), 36);
    assert!(uuid::Uuid::parse_str(session_id).is_ok());
}

// -----------------------------------------------------------------------
// Integration-style tests: real TCP listener on ephemeral port
// -----------------------------------------------------------------------

/// Helper: collect a hyper Incoming body into bytes.
async fn collect_body(body: hyper::body::Incoming) -> Vec<u8> {
    use http_body_util::BodyExt;
    let collected = body.collect().await.unwrap();
    collected.to_bytes().to_vec()
}

/// Helper: build an HTTP client for integration tests.
fn test_client() -> hyper_util::client::legacy::Client<
    hyper_util::client::legacy::connect::HttpConnector,
    axum::body::Body,
> {
    hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new()).build_http()
}

#[tokio::test]
async fn integration_health_endpoint_responds() {
    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let client = test_client();
    let resp = client
        .request(
            hyper::Request::builder()
                .uri(format!("http://{}/health", addr))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = collect_body(resp.into_body()).await;
    let json: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "ok");
    assert_eq!(json["module_count"], 0);

    server.abort();
}

#[tokio::test]
async fn integration_metrics_endpoint_404_without_exporter() {
    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let client = test_client();
    let resp = client
        .request(
            hyper::Request::builder()
                .uri(format!("http://{}/metrics", addr))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    server.abort();
}

#[tokio::test]
async fn integration_metrics_endpoint_200_with_exporter() {
    struct TestExporter;
    impl MetricsExporter for TestExporter {
        fn export_prometheus(&self) -> String {
            "# HELP test\ntest_total 99\n".to_string()
        }
    }

    let exporter: Arc<dyn MetricsExporter> = Arc::new(TestExporter);
    let tm = Arc::new(TransportManager::new(Some(exporter)));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let client = test_client();
    let resp = client
        .request(
            hyper::Request::builder()
                .uri(format!("http://{}/metrics", addr))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = collect_body(resp.into_body()).await;
    assert_eq!(
        String::from_utf8(body).unwrap(),
        "# HELP test\ntest_total 99\n"
    );

    server.abort();
}

#[tokio::test]
async fn integration_usage_endpoint_404_without_exporter() {
    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let client = test_client();
    let resp = client
        .request(
            hyper::Request::builder()
                .uri(format!("http://{}/usage", addr))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    server.abort();
}

#[tokio::test]
async fn integration_usage_endpoint_200_with_exporter() {
    struct TestUsage;
    impl UsageExporter for TestUsage {
        fn export_json(&self) -> Value {
            serde_json::json!({"modules": [{"module_id": "a", "call_count": 1}]})
        }
    }
    let mut tm = TransportManager::new(None);
    let exporter: Arc<dyn UsageExporter> = Arc::new(TestUsage);
    tm.set_usage_exporter(Some(exporter));
    let tm = Arc::new(tm);
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let client = test_client();
    let resp = client
        .request(
            hyper::Request::builder()
                .uri(format!("http://{}/usage", addr))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = collect_body(resp.into_body()).await;
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    assert!(parsed.get("modules").is_some());
    server.abort();
}

#[test]
fn cancel_handler_invocation() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let counter = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&counter);
    let mut tm = TransportManager::new(None);
    tm.set_cancel_handler(Some(Arc::new(move |_sid: &str| {
        c.fetch_add(1, Ordering::SeqCst);
    })));
    tm.notify_cancel("sess-1");
    tm.notify_cancel("sess-2");
    assert_eq!(counter.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn integration_mcp_post_endpoint_responds() {
    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let app = tm.build_streamable_http_app(handler, None);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let body = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}});
    let client = test_client();
    let resp = client
        .request(
            hyper::Request::builder()
                .method("POST")
                .uri(format!("http://{}/mcp", addr))
                .header("content-type", "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let resp_body = collect_body(resp.into_body()).await;
    let json: Value = serde_json::from_slice(&resp_body).unwrap();
    assert_eq!(json["jsonrpc"], "2.0");
    assert_eq!(json["id"], 1);

    server.abort();
}

#[tokio::test]
async fn integration_extra_routes_served() {
    let tm = Arc::new(TransportManager::new(None));
    let handler: Arc<dyn McpHandler> = Arc::new(EchoHandler);
    let extra = Router::new().route("/custom", get(|| async { "hello-integration" }));
    let app = tm.build_streamable_http_app(handler, Some(extra));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let client = test_client();
    let resp = client
        .request(
            hyper::Request::builder()
                .uri(format!("http://{}/custom", addr))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::OK);
    let body = collect_body(resp.into_body()).await;
    assert_eq!(String::from_utf8(body).unwrap(), "hello-integration");

    server.abort();
}

// ---- HttpAuthConfig tests ────────────────────────────────────────

#[test]
fn http_auth_config_default() {
    let cfg = HttpAuthConfig::default();
    assert!(cfg.authenticator.is_none());
    assert!(!cfg.require_auth);
    assert!(cfg.explorer_prefix.is_none());
    assert!(cfg.exempt_paths.is_none());
}

#[test]
fn http_auth_config_debug_does_not_panic() {
    let cfg = HttpAuthConfig::default();
    let debug = format!("{:?}", cfg);
    assert!(debug.contains("HttpAuthConfig"));
}

#[test]
fn http_auth_config_clone() {
    let cfg = HttpAuthConfig {
        require_auth: true,
        explorer_prefix: Some("/explorer".into()),
        ..Default::default()
    };
    let cloned = cfg.clone();
    assert!(cloned.require_auth);
    assert_eq!(cloned.explorer_prefix.as_deref(), Some("/explorer"));
}

#[test]
fn apply_auth_layer_without_authenticator_is_noop() {
    let app = Router::new().route("/test", get(|| async { "ok" }));
    let result = super::apply_auth_layer(app, HttpAuthConfig::default());
    // Should return a valid router (no panic).
    let _ = result;
}

// -----------------------------------------------------------------------
// Server-initiated requests over stdio (callpact#29)
// -----------------------------------------------------------------------

/// A real [`ServerHandler`] whose one tool answers by eliciting.
///
/// Only the tool body is a stand-in. `initialize` capability recording,
/// JSON-RPC dispatch, session lookup by the stamped id, and the transport
/// loop are all the shipping code paths.
///
/// [`ServerHandler`]: crate::mcp::server::server::ServerHandler
fn eliciting_handler(
    registry: Arc<SessionRegistry>,
) -> Arc<crate::mcp::server::server::ServerHandler> {
    use crate::mcp::server::server::{CallToolHandler, MCPServer, ServerHandler};
    use crate::mcp::server::types::{
        CallToolResult, InitializationOptions, ServerCapabilities, TextContent, Tool,
        ToolsCapability,
    };

    let mut server = MCPServer::with_params("test", "stdio", "127.0.0.1", 0);
    server.list_tools_handler = Some(Arc::new(|| {
        vec![Tool {
            output_schema: None,
            name: "demo.gated".into(),
            description: "needs approval".into(),
            input_schema: serde_json::json!({"type": "object"}),
            annotations: None,
            meta: None,
        }]
    }));

    let call_registry = Arc::clone(&registry);
    let call_tool: CallToolHandler = Arc::new(move |_name, _args, extra| {
        let registry = Arc::clone(&call_registry);
        Box::pin(async move {
            // Exactly what the router does: recover the connection from
            // the session id the transport stamped onto `_meta`.
            let session = extra
                .as_ref()
                .and_then(|meta| meta.get("sessionId"))
                .and_then(|v| v.as_str())
                .and_then(|id| registry.get(id));
            let Some(session) = session else {
                return CallToolResult::new(
                    vec![TextContent::new("no session on this call".to_string())],
                    true,
                );
            };
            match session
                .elicit_form(
                    "approve demo.gated?",
                    &serde_json::json!({"type": "object"}),
                )
                .await
            {
                Ok(result) => CallToolResult::new(
                    vec![TextContent::new(format!("action={:?}", result.action))],
                    false,
                ),
                Err(e) => CallToolResult::new(vec![TextContent::new(format!("denied: {e}"))], true),
            }
        })
    });
    server.call_tool_handler = Some(call_tool);
    server.session_registry = Some(registry);

    Arc::new(
        ServerHandler::from_server(
            &server,
            InitializationOptions {
                server_name: "test-server".into(),
                server_version: "1.0.0".into(),
                capabilities: ServerCapabilities {
                    tools: Some(ToolsCapability { list_changed: true }),
                    resources: None,
                    extensions: None,
                },
            },
        )
        .expect("handlers are registered"),
    )
}

type ClientReader = tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>;
type ClientWriter = tokio::io::WriteHalf<tokio::io::DuplexStream>;

/// Read one JSON line from the server, failing loudly instead of hanging.
///
/// The timeout is the assertion that matters most here: with a serial
/// dispatch loop the server never writes the prompt, because it is blocked
/// inside the very call that wants to send it.
async fn recv(lines: &mut ClientReader) -> Value {
    let line = tokio::time::timeout(std::time::Duration::from_secs(5), lines.next_line())
        .await
        .expect("server went silent — a serial dispatch loop deadlocks here")
        .expect("read from server")
        .expect("server closed the stream early");
    serde_json::from_str(&line).expect("server wrote a non-JSON line")
}

async fn send(writer: &mut ClientWriter, message: Value) {
    let mut bytes = serde_json::to_vec(&message).expect("serialize");
    bytes.push(b'\n');
    writer.write_all(&bytes).await.expect("write to server");
    writer.flush().await.expect("flush");
}

struct GatedCalls {
    handler: Arc<crate::mcp::server::server::ServerHandler>,
    entries: tokio::sync::mpsc::UnboundedReceiver<String>,
    cancellations: tokio::sync::mpsc::UnboundedReceiver<String>,
    release: Arc<tokio::sync::Semaphore>,
}

fn gated_calls() -> GatedCalls {
    use apcore::registry::ModuleDescriptor;
    use apcore::{Context, Module, Registry};
    use tokio::sync::{mpsc, Semaphore};

    struct GatedModule {
        entered: mpsc::UnboundedSender<String>,
        cancelled: mpsc::UnboundedSender<String>,
        release: Arc<Semaphore>,
    }

    #[async_trait::async_trait]
    impl Module for GatedModule {
        fn input_schema(&self) -> Value {
            serde_json::json!({"type": "object"})
        }

        fn output_schema(&self) -> Value {
            serde_json::json!({"type": "object"})
        }

        fn description(&self) -> &str {
            "Wait for cancellation or release"
        }

        async fn execute(
            &self,
            input: Value,
            context: &Context<Value>,
        ) -> Result<Value, apcore::errors::ModuleError> {
            let name = input["name"].as_str().unwrap().to_string();
            let token = context.cancel_token.as_ref().expect("execution token");
            self.entered.send(name.clone()).unwrap();
            tokio::select! {
                biased;
                () = token.cancelled() => {
                    self.cancelled.send(name).unwrap();
                    Err(token.check().unwrap_err().into())
                }
                permit = self.release.acquire() => {
                    permit.unwrap().forget();
                    Ok(input)
                }
            }
        }
    }

    let (entered, entries) = mpsc::unbounded_channel();
    let (cancelled, cancellations) = mpsc::unbounded_channel();
    let release = Arc::new(Semaphore::new(0));
    let registry = Arc::new(Registry::new());
    registry
        .register(
            "test.gated",
            Box::new(GatedModule {
                entered,
                cancelled,
                release: Arc::clone(&release),
            }),
            ModuleDescriptor {
                module_id: "test.gated".to_string(),
                description: "Wait for cancellation or release".to_string(),
                input_schema: serde_json::json!({"type": "object"}),
                output_schema: serde_json::json!({"type": "object"}),
                enabled: true,
                name: None,
                documentation: None,
                version: "1.0.0".to_string(),
                tags: vec![],
                annotations: None,
                examples: vec![],
                metadata: Default::default(),
                display: None,
                sunset_date: None,
                dependencies: vec![],
            },
        )
        .unwrap();

    let bridge = crate::mcp::APCoreMCP::builder()
        .backend(registry)
        .build()
        .unwrap();
    let (server, _, _, options, _, _) = bridge.build_server_components().unwrap();
    let handler =
        Arc::new(crate::mcp::server::server::ServerHandler::from_server(&server, options).unwrap());

    GatedCalls {
        handler,
        entries,
        cancellations,
        release,
    }
}

fn gated_call(id: Value, name: &str) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {"name": "test.gated", "arguments": {"name": name}}
    })
}

fn cancel_request(id: Value) -> Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": id}
    })
}

#[derive(serde::Deserialize)]
struct CancellationCase {
    id: String,
    transport: String,
    target: String,
    peer: String,
    expected: CancellationOutcome,
}

#[derive(serde::Deserialize)]
struct CancellationOutcome {
    cancelled: String,
    peer_result: Value,
}

fn cancellation_case(transport: &str) -> Option<CancellationCase> {
    #[derive(serde::Deserialize)]
    struct Fixture {
        test_cases: Vec<CancellationCase>,
    }

    let fixture: Fixture = conformance_fixtures::load_fixture("request_cancellation.json")?;
    Some(
        fixture
            .test_cases
            .into_iter()
            .find(|case| case.transport == transport)
            .unwrap_or_else(|| panic!("missing {transport} request cancellation case")),
    )
}

fn assert_cancellation_peer_result(response: &Value, expected: &Value) {
    assert_eq!(response["result"]["isError"], false);
    let content = response["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(&serde_json::from_str::<Value>(content).unwrap(), expected);
}

#[tokio::test]
async fn stdio_notification_cancels_only_the_matching_wire_request() {
    let Some(case) = cancellation_case("stdio") else {
        return;
    };
    let GatedCalls {
        handler,
        mut entries,
        mut cancellations,
        release,
    } = gated_calls();
    let mut clients = Vec::new();
    let mut transports = Vec::new();
    for _ in 0..2 {
        let (client_io, server_io) = tokio::io::duplex(1024);
        let (reader, writer) = tokio::io::split(client_io);
        let (server_reader, server_writer) = tokio::io::split(server_io);
        let handler = Arc::clone(&handler);
        transports.push(tokio::spawn(async move {
            TransportManager::new(None)
                .run_stdio_with_io(server_reader, server_writer, handler.as_ref())
                .await
                .unwrap();
        }));
        clients.push((BufReader::new(reader).lines(), writer));
    }

    send(&mut clients[0].1, gated_call(7.into(), &case.target)).await;
    send(&mut clients[0].1, gated_call("7".into(), &case.peer)).await;
    send(&mut clients[1].1, gated_call(7.into(), "second-session")).await;

    let deadline = std::time::Duration::from_secs(3);
    for _ in 0..3 {
        tokio::time::timeout(deadline, entries.recv())
            .await
            .unwrap()
            .unwrap();
    }
    send(&mut clients[0].1, cancel_request(7.into())).await;
    let target = tokio::time::timeout(deadline, cancellations.recv()).await;
    release.add_permits(2);
    assert_eq!(
        target.unwrap().unwrap(),
        case.expected.cancelled,
        "{}",
        case.id
    );
    let peer = recv(&mut clients[0].0).await;
    assert_eq!(peer["id"], "7");
    assert_cancellation_peer_result(&peer, &case.expected.peer_result);
    let second_session_peer = recv(&mut clients[1].0).await;
    assert_eq!(second_session_peer["id"], 7);
    assert_eq!(second_session_peer["result"]["isError"], false);
    assert!(cancellations.try_recv().is_err());

    drop(clients);
    for transport in transports {
        transport.await.unwrap();
    }
}

async fn post_http_rpc(
    app: &Router,
    session: Option<&str>,
    body: Value,
) -> axum::response::Response {
    use tower::ServiceExt;
    let mut request = Request::builder()
        .method("POST")
        .uri("/mcp")
        .header("content-type", "application/json");
    if let Some(session) = session {
        request = request.header("mcp-session-id", session);
    }
    app.clone()
        .oneshot(
            request
                .body(axum::body::Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn http_notification_cancels_only_the_request_in_the_initialized_session() {
    use tower::ServiceExt;

    let Some(case) = cancellation_case("streamable-http") else {
        return;
    };
    let GatedCalls {
        handler,
        mut entries,
        mut cancellations,
        release,
    } = gated_calls();
    let app = Arc::new(TransportManager::new(None)).build_streamable_http_app(handler, None);
    let mut sessions = Vec::new();
    for _ in 0..2 {
        let initialized = post_http_rpc(
            &app,
            None,
            serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                           "clientInfo": {"name": "test", "version": "1"}}
            }),
        )
        .await;
        assert_eq!(initialized.status(), StatusCode::OK);
        sessions.push(
            initialized.headers()["mcp-session-id"]
                .to_str()
                .unwrap()
                .to_string(),
        );
    }
    assert_ne!(sessions[0], sessions[1]);

    let a = tokio::spawn({
        let app = app.clone();
        let session = sessions[0].clone();
        let call = gated_call(2.into(), &case.target);
        async move { post_http_rpc(&app, Some(&session), call).await }
    });
    let b = tokio::spawn({
        let app = app.clone();
        let session = sessions[1].clone();
        let call = gated_call(2.into(), &case.peer);
        async move { post_http_rpc(&app, Some(&session), call).await }
    });

    let deadline = std::time::Duration::from_secs(3);
    for _ in 0..2 {
        tokio::time::timeout(deadline, entries.recv())
            .await
            .unwrap()
            .unwrap();
    }
    assert_eq!(
        post_http_rpc(&app, Some(&sessions[0]), cancel_request(2.into()))
            .await
            .status(),
        StatusCode::ACCEPTED
    );
    let target = tokio::time::timeout(deadline, cancellations.recv()).await;
    release.add_permits(1);
    assert_eq!(
        target.unwrap().unwrap(),
        case.expected.cancelled,
        "{}",
        case.id
    );
    assert_eq!(a.await.unwrap().status(), StatusCode::ACCEPTED);
    let peer = b.await.unwrap();
    assert_eq!(peer.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(peer.into_body(), usize::MAX)
        .await
        .unwrap();
    let peer: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(peer["id"], 2);
    assert_cancellation_peer_result(&peer, &case.expected.peer_result);
    assert!(cancellations.try_recv().is_err());

    let delete = Request::builder()
        .method("DELETE")
        .uri("/mcp")
        .header("mcp-session-id", &sessions[0])
        .body(axum::body::Body::empty())
        .unwrap();
    assert_eq!(
        app.clone().oneshot(delete).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        post_http_rpc(&app, Some(&sessions[0]), cancel_request(2.into()))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_http_rpc(&app, Some(&sessions[1]), cancel_request(2.into()))
            .await
            .status(),
        StatusCode::ACCEPTED
    );
}

#[tokio::test]
async fn sse_notification_bypasses_full_request_dispatch_queue() {
    let GatedCalls {
        handler,
        mut entries,
        mut cancellations,
        release,
    } = gated_calls();
    #[allow(deprecated)]
    let app = Arc::new(TransportManager::new(None)).build_sse_app(handler, None);
    let (_body, session) = open_sse_session(&app).await;
    for index in 0..MAX_CONCURRENT_SESSION_DISPATCHES {
        assert_eq!(
            post_sse_raw(&app, &session, gated_call(index.into(), &index.to_string())).await,
            StatusCode::ACCEPTED,
        );
    }
    let deadline = std::time::Duration::from_secs(3);
    for _ in 0..MAX_CONCURRENT_SESSION_DISPATCHES {
        tokio::time::timeout(deadline, entries.recv())
            .await
            .unwrap()
            .unwrap();
    }
    assert_eq!(
        post_sse_raw(
            &app,
            &session,
            gated_call(100.into(), "cancelled while queued")
        )
        .await,
        StatusCode::ACCEPTED,
    );
    assert_eq!(
        post_sse_raw(&app, &session, cancel_request(100.into())).await,
        StatusCode::ACCEPTED,
    );
    assert_eq!(
        post_sse_raw(&app, &session, cancel_request(0.into())).await,
        StatusCode::ACCEPTED,
    );
    let target = tokio::time::timeout(deadline, cancellations.recv()).await;
    release.add_permits(MAX_CONCURRENT_SESSION_DISPATCHES);
    assert_eq!(target.unwrap().as_deref(), Some("0"));
    assert!(cancellations.try_recv().is_err());
    assert_eq!(
        post_sse_raw(&app, &session, gated_call(101.into(), "control")).await,
        StatusCode::ACCEPTED,
    );
    assert_eq!(
        tokio::time::timeout(deadline, entries.recv())
            .await
            .unwrap()
            .as_deref(),
        Some("control")
    );
}

#[tokio::test]
async fn sse_cancellation_releases_a_stream_blocked_on_progress() {
    use apcore::{ChunkStream, Context, Module, ModuleError, Registry, StreamingModule};
    use serde_json::json;
    use tokio::sync::{mpsc, Notify, Semaphore};

    struct StreamingTool(Arc<()>);

    #[async_trait::async_trait]
    impl Module for StreamingTool {
        fn input_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn output_schema(&self) -> Value {
            json!({"type": "object"})
        }

        fn description(&self) -> &str {
            "Return one native stream chunk"
        }

        async fn execute(&self, _: Value, _: &Context<Value>) -> Result<Value, ModuleError> {
            panic!("expected native streaming")
        }

        fn as_streaming(&self) -> Option<&dyn StreamingModule> {
            Some(self)
        }
    }

    impl StreamingModule for StreamingTool {
        fn stream_typed(&self, _: Value, _: &Context<Value>) -> ChunkStream {
            let lease = Arc::clone(&self.0);
            let mut chunks = [Ok(json!({"value": 1}))].into_iter();
            Box::pin(futures::stream::poll_fn(move |_| {
                let _lease = &lease;
                std::task::Poll::Ready(chunks.next())
            }))
        }
    }

    struct ObservedSseSink {
        sink: SseSink,
        sending: Arc<Notify>,
    }

    #[async_trait::async_trait]
    impl OutboundSink for ObservedSseSink {
        async fn send(&self, message: Value) -> Result<(), SessionError> {
            assert_eq!(message["method"], "notifications/progress");
            self.sending.notify_one();
            self.sink.send(message).await
        }
    }

    let producer_lease = Arc::new(());
    let registry = Arc::new(Registry::new());
    registry
        .register_module(
            "test.stream",
            Box::new(StreamingTool(Arc::clone(&producer_lease))),
        )
        .unwrap();
    let bridge = crate::mcp::APCoreMCP::builder()
        .backend(registry)
        .build()
        .unwrap();
    let (server, router, _, options, _, _) = bridge.build_server_components().unwrap();
    let handler =
        Arc::new(crate::mcp::server::server::ServerHandler::from_server(&server, options).unwrap());
    let (events, pending_events) = mpsc::channel(1);
    events
        .try_send(Ok(axum::response::sse::Event::default()))
        .unwrap();
    let sending = Arc::new(Notify::new());
    router.session_registry().insert(Arc::new(McpSession::new(
        "test-session",
        Arc::new(ObservedSseSink {
            sink: SseSink { events },
            sending: Arc::clone(&sending),
        }),
    )));
    let request = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "test.stream", "arguments": {}}
    });
    let mut blocked_request = request.clone();
    blocked_request["params"]["_meta"] = json!({"progressToken": "test"});
    stamp_session_id(&mut blocked_request, "test-session");
    let requests = DirectRequests::default();
    let slot = Arc::new(Semaphore::new(1));
    let registration = requests.register(&blocked_request);
    let blocked = tokio::spawn({
        let requests = requests.clone();
        let handler = Arc::clone(&handler);
        let slot = Arc::clone(&slot);
        async move {
            requests
                .dispatch_registered(handler.as_ref(), blocked_request, registration, Some(slot))
                .await
        }
    });
    let deadline = std::time::Duration::from_secs(3);
    tokio::time::timeout(deadline, sending.notified())
        .await
        .expect("stream reached the full progress sink");
    assert_eq!(pending_events.len(), 1);
    assert_eq!(slot.available_permits(), 0);
    assert_eq!(Arc::strong_count(&producer_lease), 3);

    assert!(requests
        .dispatch(handler.as_ref(), cancel_request(1.into()))
        .await
        .is_none());
    assert!(tokio::time::timeout(deadline, blocked)
        .await
        .expect("cancelled stream must release its slot without draining progress")
        .unwrap()
        .is_none());
    assert_eq!(pending_events.len(), 1);
    assert_eq!(Arc::strong_count(&producer_lease), 2);

    let registration = requests.register(&request);
    let response = tokio::time::timeout(
        deadline,
        requests.dispatch_registered(handler.as_ref(), request, registration, Some(slot)),
    )
    .await
    .expect("a subsequent request can use the same slot")
    .unwrap();
    assert_eq!(response["id"], 1);
    assert_eq!(response["result"]["isError"], false);
}

#[tokio::test]
async fn stdio_carries_an_elicitation_round_trip() {
    let registry = Arc::new(SessionRegistry::new());
    let handler = eliciting_handler(Arc::clone(&registry));
    let tm = Arc::new(TransportManager::new(None));

    let (client, server) = tokio::io::duplex(64 * 1024);
    let (client_read, mut client_write) = tokio::io::split(client);
    let mut client_lines = BufReader::new(client_read).lines();

    let serve = tokio::spawn({
        let tm = Arc::clone(&tm);
        let handler = Arc::clone(&handler);
        async move {
            let (server_read, server_write) = tokio::io::split(server);
            tm.run_stdio_with_io(server_read, server_write, handler.as_ref())
                .await
        }
    });

    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "capabilities": { "elicitation": {} } },
        }),
    )
    .await;
    let init = recv(&mut client_lines).await;
    assert_eq!(init["id"], 1, "initialize must be answered first: {init}");

    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "demo.gated", "arguments": {} },
        }),
    )
    .await;

    // The server asks. Reaching this line at all is the fix.
    let prompt = recv(&mut client_lines).await;
    assert_eq!(
        prompt["method"], "elicitation/create",
        "the server must issue the MCP elicitation request: {prompt}"
    );
    assert_eq!(prompt["params"]["message"], "approve demo.gated?");
    assert!(
        !prompt["id"].is_null(),
        "the prompt needs an id for the client to answer on: {prompt}"
    );

    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc": "2.0", "id": prompt["id"], "result": { "action": "accept" },
        }),
    )
    .await;

    let result = recv(&mut client_lines).await;
    assert_eq!(
        result["id"], 2,
        "the answer must complete the original call: {result}"
    );
    let text = result["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.contains("Accept"),
        "the call must carry the user's actual answer: {result}"
    );

    drop(client_write);
    drop(client_lines);
    serve
        .await
        .expect("join")
        .expect("the stdio loop must exit cleanly on EOF");
}

type RetainedContext = Arc<std::sync::Mutex<Option<apcore::Context<Value>>>>;

struct NativeInteraction(RetainedContext, Option<Value>);

#[async_trait::async_trait]
impl apcore::Module for NativeInteraction {
    fn input_schema(&self) -> Value {
        serde_json::json!({"type":"object"})
    }

    fn output_schema(&self) -> Value {
        serde_json::json!({"type":"object"})
    }

    fn description(&self) -> &'static str {
        "Use the Core Context interaction methods"
    }

    async fn execute(
        &self,
        _inputs: Value,
        context: &apcore::Context<Value>,
    ) -> Result<Value, apcore::ModuleError> {
        context
            .report_progress(2.0, Some(3.0), Some("native progress"))
            .await?;
        let reply = context.elicit("Native prompt?", self.1.clone()).await?;
        *self.0.lock().unwrap() = Some(context.clone());
        Ok(serde_json::json!({"reply":reply}))
    }
}

fn native_interaction_handler(
    requested_schema: Option<Value>,
) -> (
    Arc<crate::mcp::server::server::ServerHandler>,
    String,
    RetainedContext,
) {
    let retained = RetainedContext::default();
    let registry = Arc::new(apcore::Registry::new());
    registry
        .register_module(
            "demo.native",
            Box::new(NativeInteraction(Arc::clone(&retained), requested_schema)),
        )
        .unwrap();
    let bridge = crate::mcp::APCoreMCP::builder()
        .backend(registry)
        .build()
        .unwrap();
    let (server, _, tools, options, _, _) = bridge.build_server_components().unwrap();
    let handler = crate::mcp::server::server::ServerHandler::from_server(&server, options).unwrap();
    (Arc::new(handler), tools[0].name.clone(), retained)
}

fn native_init(capabilities: Value) -> Value {
    serde_json::json!({
        "jsonrpc":"2.0","id":1,"method":"initialize",
        "params":{"protocolVersion":"2025-06-18","capabilities":capabilities}
    })
}

fn native_call(tool_name: &str, id: u64) -> Value {
    serde_json::json!({
        "jsonrpc":"2.0","id":id,"method":"tools/call",
        "params":{"name":tool_name,"arguments":{},"_meta":{"progressToken":"native"}}
    })
}

fn native_prompt(progress: &Value, prompt: &Value, expected_schema: &Value) {
    assert_eq!(progress["method"], "notifications/progress");
    assert_eq!(progress["params"]["progressToken"], "native");
    assert_eq!(progress["params"]["progress"], 2.0);
    assert_eq!(progress["params"]["message"], "native progress");
    assert_eq!(prompt["method"], "elicitation/create");
    assert_eq!(prompt["params"]["message"], "Native prompt?");
    assert_eq!(&prompt["params"]["requestedSchema"], expected_schema);
}

fn native_result(response: &Value) -> Value {
    assert_eq!(response["id"], 2);
    assert_eq!(response["result"]["isError"], false);
    serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

#[tokio::test]
async fn stdio_delivers_native_context_progress_and_elicitation() {
    let schema = serde_json::json!({"type":"object","properties":{"confirmed":{"type":"boolean"}}});
    let (handler, name, retained) = native_interaction_handler(Some(schema.clone()));
    let tm = TransportManager::new(None);
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (client_read, mut client_write) = tokio::io::split(client);
    let mut client_lines = BufReader::new(client_read).lines();
    let serve = tokio::spawn(async move {
        let (server_read, server_write) = tokio::io::split(server);
        tm.run_stdio_with_io(server_read, server_write, handler.as_ref())
            .await
    });
    send(
        &mut client_write,
        native_init(serde_json::json!({"elicitation":{}})),
    )
    .await;
    assert_eq!(recv(&mut client_lines).await["id"], 1);
    send(&mut client_write, native_call(&name, 2)).await;
    let progress = recv(&mut client_lines).await;
    assert_eq!(progress["method"], "notifications/progress");
    let prompt = recv(&mut client_lines).await;
    native_prompt(&progress, &prompt, &schema);
    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc":"2.0","id":prompt["id"],
            "result":{"action":"accept","content":{"confirmed":true}}
        }),
    )
    .await;
    let output = native_result(&recv(&mut client_lines).await);
    assert_eq!(
        output["reply"],
        serde_json::json!({"action":"accept","content":{"confirmed":true}})
    );
    let stale = retained.lock().unwrap().take().unwrap();
    let late_progress = stale
        .report_progress(1.0, None, Some("late"))
        .await
        .unwrap_err();
    assert_eq!(late_progress.code, apcore::ErrorCode::ExecutionCancelled);
    let late_elicit = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        stale.elicit("Late prompt", None),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(late_elicit.code, apcore::ErrorCode::ExecutionCancelled);
    send(&mut client_write, native_call(&name, 3)).await;
    let progress = recv(&mut client_lines).await;
    let prompt = recv(&mut client_lines).await;
    native_prompt(&progress, &prompt, &schema);
    send(&mut client_write, cancel_request(3.into())).await;
    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc":"2.0","id":4,"method":"tools/list","params":{}
        }),
    )
    .await;
    // The transport suppresses cancelled responses. The next request
    // still receives its response while the client ignores the old prompt.
    let next = recv(&mut client_lines).await;
    assert_eq!(next["id"], 4);
    assert!(next["result"]["tools"].is_array());
    drop(client_write);
    drop(client_lines);
    serve.await.unwrap().unwrap();
}

#[tokio::test]
async fn sse_delivers_native_context_interactions_on_the_calling_session() {
    let (handler, name, _) = native_interaction_handler(None);
    let (app, _) = sse_test_app_parts_with(Arc::new(TransportManager::new(None)), handler);
    let (mut body, id) = open_sse_session(&app).await;
    assert_eq!(
        post_sse_raw(
            &app,
            &id,
            native_init(serde_json::json!({"elicitation":{"form":{}}}))
        )
        .await,
        StatusCode::ACCEPTED
    );
    assert_eq!(collect_sse_responses(&mut body, 1).await[0]["id"], 1);
    assert_eq!(
        post_sse_raw(&app, &id, native_call(&name, 2)).await,
        StatusCode::ACCEPTED
    );
    let messages = collect_sse_messages(&mut body, 2, |_| true).await;
    native_prompt(
        &messages[0],
        &messages[1],
        &serde_json::json!({"type":"object","properties":{}}),
    );
    assert_eq!(
        post_sse_raw(
            &app,
            &id,
            serde_json::json!({
                "jsonrpc":"2.0","id":messages[1]["id"],"result":{"action":"decline"}
            })
        )
        .await,
        StatusCode::ACCEPTED
    );
    let result = collect_sse_responses(&mut body, 1).await;
    assert_eq!(
        native_result(&result[0])["reply"],
        serde_json::json!({"action":"decline"})
    );
}

#[tokio::test]
async fn stdio_without_form_elicitation_gets_no_native_prompt() {
    assert_no_native_form_prompt(serde_json::json!({})).await;
    assert_no_native_form_prompt(serde_json::json!({"elicitation":{"url":{}}})).await;
}

async fn assert_no_native_form_prompt(capabilities: Value) {
    let (handler, name, _) = native_interaction_handler(None);
    let tm = TransportManager::new(None);
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (client_read, mut client_write) = tokio::io::split(client);
    let mut client_lines = BufReader::new(client_read).lines();
    let serve = tokio::spawn(async move {
        let (server_read, server_write) = tokio::io::split(server);
        tm.run_stdio_with_io(server_read, server_write, handler.as_ref())
            .await
    });
    send(&mut client_write, native_init(capabilities)).await;
    assert_eq!(recv(&mut client_lines).await["id"], 1);
    send(&mut client_write, native_call(&name, 2)).await;
    assert_eq!(
        recv(&mut client_lines).await["method"],
        "notifications/progress"
    );
    assert!(native_result(&recv(&mut client_lines).await)["reply"].is_null());
    drop(client_write);
    drop(client_lines);
    serve.await.unwrap().unwrap();
}

#[tokio::test]
async fn streamable_http_does_not_offer_native_callbacks_on_the_shared_session() {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let (handler, name, _) = native_interaction_handler(None);
    let sessions = handler.session_registry().unwrap();
    let tm = Arc::new(TransportManager::new(None));
    let app = tm.build_streamable_http_app(handler, None);
    let post = |message: Value| {
        let app = app.clone();
        async move {
            let request = Request::post("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(message.to_string()))
                .unwrap();
            let response = app.oneshot(request).await.unwrap();
            let body = response.into_body().collect().await.unwrap().to_bytes();
            serde_json::from_slice::<Value>(&body).unwrap()
        }
    };
    assert_eq!(
        post(native_init(serde_json::json!({"elicitation":{}}))).await["id"],
        1
    );
    let result = post(native_call(&name, 2)).await;
    assert!(native_result(&result)["reply"].is_null());
    assert!(sessions.is_empty());
}

#[tokio::test]
async fn stdio_does_not_prompt_a_client_that_never_declared_elicitation() {
    // The control for the test above. If capability gating were dropped,
    // that test would still pass and this one would hang on a prompt no
    // conforming client is obliged to answer.
    let registry = Arc::new(SessionRegistry::new());
    let handler = eliciting_handler(Arc::clone(&registry));
    let tm = Arc::new(TransportManager::new(None));

    let (client, server) = tokio::io::duplex(64 * 1024);
    let (client_read, mut client_write) = tokio::io::split(client);
    let mut client_lines = BufReader::new(client_read).lines();

    let serve = tokio::spawn({
        let tm = Arc::clone(&tm);
        let handler = Arc::clone(&handler);
        async move {
            let (server_read, server_write) = tokio::io::split(server);
            tm.run_stdio_with_io(server_read, server_write, handler.as_ref())
                .await
        }
    });

    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "capabilities": { "roots": {} } },
        }),
    )
    .await;
    let _init = recv(&mut client_lines).await;

    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "demo.gated", "arguments": {} },
        }),
    )
    .await;

    let next = recv(&mut client_lines).await;
    assert_eq!(
        next["id"], 2,
        "the next message must be the call's own answer, not a prompt: {next}"
    );
    assert_eq!(
        next["result"]["isError"], true,
        "an approval that cannot be asked for must fail closed: {next}"
    );

    drop(client_write);
    drop(client_lines);
    serve.await.expect("join").expect("stdio loop");
}

#[tokio::test]
async fn stdio_passes_an_unsolicited_response_to_the_handler() {
    // Interception must be narrow. A response-shaped message carrying an
    // id this server never issued is the handler's business — swallowing
    // it here would hide a client bug behind silence.
    let registry = Arc::new(SessionRegistry::new());
    let handler = eliciting_handler(Arc::clone(&registry));
    let tm = Arc::new(TransportManager::new(None));

    let (client, server) = tokio::io::duplex(64 * 1024);
    let (client_read, mut client_write) = tokio::io::split(client);
    let mut client_lines = BufReader::new(client_read).lines();

    let serve = tokio::spawn({
        let tm = Arc::clone(&tm);
        let handler = Arc::clone(&handler);
        async move {
            let (server_read, server_write) = tokio::io::split(server);
            tm.run_stdio_with_io(server_read, server_write, handler.as_ref())
                .await
        }
    });

    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc": "2.0", "id": "never-issued", "result": { "action": "accept" },
        }),
    )
    .await;

    let response = recv(&mut client_lines).await;
    assert_eq!(response["id"], "never-issued");
    assert_eq!(
        response["error"]["code"], -32600,
        "an unrecognised response must still get the handler's verdict: {response}"
    );

    drop(client_write);
    drop(client_lines);
    serve.await.expect("join").expect("stdio loop");
}

#[tokio::test]
async fn stdio_keeps_serving_other_requests_while_a_call_awaits_an_answer() {
    // Concurrency is load-bearing, not incidental: a second client request
    // must be answered while the first is parked on an elicitation.
    let registry = Arc::new(SessionRegistry::new());
    let handler = eliciting_handler(Arc::clone(&registry));
    let tm = Arc::new(TransportManager::new(None));

    let (client, server) = tokio::io::duplex(64 * 1024);
    let (client_read, mut client_write) = tokio::io::split(client);
    let mut client_lines = BufReader::new(client_read).lines();

    let serve = tokio::spawn({
        let tm = Arc::clone(&tm);
        let handler = Arc::clone(&handler);
        async move {
            let (server_read, server_write) = tokio::io::split(server);
            tm.run_stdio_with_io(server_read, server_write, handler.as_ref())
                .await
        }
    });

    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "capabilities": { "elicitation": {} } },
        }),
    )
    .await;
    let _init = recv(&mut client_lines).await;

    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "demo.gated", "arguments": {} },
        }),
    )
    .await;
    let prompt = recv(&mut client_lines).await;
    assert_eq!(prompt["method"], "elicitation/create");

    // The gated call is now parked. An unrelated request must not queue
    // behind it.
    send(
        &mut client_write,
        serde_json::json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
    )
    .await;
    let listed = recv(&mut client_lines).await;
    assert_eq!(
        listed["id"], 3,
        "tools/list must be answered while the gated call waits: {listed}"
    );

    send(
        &mut client_write,
        serde_json::json!({
            "jsonrpc": "2.0", "id": prompt["id"], "result": { "action": "decline" },
        }),
    )
    .await;
    let result = recv(&mut client_lines).await;
    assert_eq!(result["id"], 2);

    drop(client_write);
    drop(client_lines);
    serve.await.expect("join").expect("stdio loop");
}

// -----------------------------------------------------------------------
// Server-initiated requests over SSE
// -----------------------------------------------------------------------

/// POST an arbitrary JSON-RPC message to a specific SSE session.
async fn post_sse_raw(app: &Router, session_id: &str, message: Value) -> StatusCode {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    let req = Request::builder()
        .method("POST")
        .uri(format!("/messages/?sessionId={session_id}"))
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&message).unwrap()))
        .unwrap();
    app.clone().oneshot(req).await.unwrap().status()
}

fn eliciting_sse_app(registry: Arc<SessionRegistry>) -> Router {
    let handler = eliciting_handler(registry) as Arc<dyn McpHandler>;
    sse_test_app_parts_with(Arc::new(TransportManager::new(None)), handler).0
}

#[tokio::test]
async fn sse_carries_an_elicitation_round_trip() {
    let registry = Arc::new(SessionRegistry::new());
    let app = eliciting_sse_app(Arc::clone(&registry));
    let (mut body, session_id) = open_sse_session(&app).await;

    assert_eq!(
        post_sse_raw(
            &app,
            &session_id,
            serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "capabilities": { "elicitation": {} } },
            })
        )
        .await,
        StatusCode::ACCEPTED
    );
    let init = collect_sse_responses(&mut body, 1).await;
    assert_eq!(init[0]["id"], 1, "initialize must be answered: {:?}", init);

    assert_eq!(
        post_sse_raw(
            &app,
            &session_id,
            serde_json::json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "demo.gated", "arguments": {} },
            })
        )
        .await,
        StatusCode::ACCEPTED
    );

    let prompt = collect_sse_responses(&mut body, 1).await;
    assert_eq!(
        prompt[0]["method"], "elicitation/create",
        "the prompt must travel the client's own stream: {:?}",
        prompt
    );

    assert_eq!(
        post_sse_raw(
            &app,
            &session_id,
            serde_json::json!({
                "jsonrpc": "2.0", "id": prompt[0]["id"], "result": { "action": "accept" },
            })
        )
        .await,
        StatusCode::ACCEPTED
    );

    let result = collect_sse_responses(&mut body, 1).await;
    assert_eq!(result[0]["id"], 2);
    let text = result[0]["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.contains("Accept"),
        "the call must carry the user's answer: {:?}",
        result
    );
}

#[tokio::test]
async fn sse_elicitation_reaches_only_the_connection_that_triggered_it() {
    // The confidentiality property the session isolation work established
    // must hold for the server-to-client direction too: a prompt naming
    // one client's pending action must never surface on another's stream.
    let registry = Arc::new(SessionRegistry::new());
    let app = eliciting_sse_app(Arc::clone(&registry));
    let (mut body_a, session_a) = open_sse_session(&app).await;
    let (mut body_b, session_b) = open_sse_session(&app).await;
    assert_ne!(session_a, session_b);

    for session in [&session_a, &session_b] {
        post_sse_raw(
            &app,
            session,
            serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": { "capabilities": { "elicitation": {} } },
            }),
        )
        .await;
    }
    let _ = collect_sse_responses(&mut body_a, 1).await;
    let _ = collect_sse_responses(&mut body_b, 1).await;

    // Only A calls the gated tool.
    post_sse_raw(
        &app,
        &session_a,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "demo.gated", "arguments": {} },
        }),
    )
    .await;

    let prompt = collect_sse_responses(&mut body_a, 1).await;
    assert_eq!(prompt[0]["method"], "elicitation/create");

    // B must see nothing. Its keep-alive is 15s away, so a frame arriving
    // inside one second is a leaked message, not a heartbeat.
    use http_body_util::BodyExt;
    let leaked = tokio::time::timeout(std::time::Duration::from_secs(1), body_b.frame()).await;
    assert!(
        leaked.is_err(),
        "another connection's stream received a frame while idle: {:?}",
        leaked.map(|f| f.map(|f| f.map(|f| f.into_data())))
    );
}

#[tokio::test]
async fn sse_disconnect_wakes_a_call_waiting_on_an_answer() {
    // Without deregistration on disconnect the parked call would sit on
    // its full timeout after the client is already gone.
    let registry = Arc::new(SessionRegistry::new());
    let app = eliciting_sse_app(Arc::clone(&registry));
    let (mut body, session_id) = open_sse_session(&app).await;

    post_sse_raw(
        &app,
        &session_id,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "capabilities": { "elicitation": {} } },
        }),
    )
    .await;
    let _ = collect_sse_responses(&mut body, 1).await;

    post_sse_raw(
        &app,
        &session_id,
        serde_json::json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": { "name": "demo.gated", "arguments": {} },
        }),
    )
    .await;
    let prompt = collect_sse_responses(&mut body, 1).await;
    assert_eq!(prompt[0]["method"], "elicitation/create");
    assert_eq!(registry.len(), 1, "the session is live while it waits");

    // The client walks away mid-prompt.
    drop(body);

    for _ in 0..1000 {
        if registry.get(&session_id).is_none() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("a disconnected client left its session registered");
}

#[tokio::test]
async fn streamable_http_elicitation_fails_closed() {
    // Guards the decision documented on `StreamableHttpState`: this
    // transport's session id is per-application, so wiring it into the
    // registry would let one client's prompt land on another's stream.
    // Until per-connection sessions exist here, a gated call must be
    // denied rather than prompted — and this test must be updated, not
    // deleted, when that changes.
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    let registry = Arc::new(SessionRegistry::new());
    let handler = eliciting_handler(Arc::clone(&registry)) as Arc<dyn McpHandler>;
    let tm = Arc::new(TransportManager::new(None));
    let app = tm.build_streamable_http_app(handler, None);

    let post = |body: Value| {
        let app = app.clone();
        async move {
            let req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap();
            let resp = app.oneshot(req).await.unwrap();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null)
        }
    };

    post(serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "capabilities": { "elicitation": {} } },
    }))
    .await;

    let result = post(serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": "demo.gated", "arguments": {} },
    }))
    .await;

    assert_eq!(
        result["result"]["isError"], true,
        "a gated call must be denied where it cannot be prompted: {result}"
    );
    assert!(
        registry.is_empty(),
        "streamable HTTP must not register its shared session id — doing so \
             would point every connection at one session"
    );
}
