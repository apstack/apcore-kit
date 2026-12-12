//! Opt-in hosted download links for finalized A2A results.

use std::collections::{hash_map::Entry, HashMap, HashSet};
use std::sync::{Arc, LazyLock};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::schema_projection::artifact_fields;
use apcore::{ArtifactRef, Identity, SchemaValidator};
use async_trait::async_trait;
use regex::Regex;
use reqwest::Url;
use serde_json::{Map, Value};

use crate::a2a::types::Part;

const DEFAULT_MAX_BYTES: u64 = 8_388_608;
static HOST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\A[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*\z",
    )
    .expect("valid hostname pattern")
});
static MEDIA_TYPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[A-Za-z0-9][A-Za-z0-9!#$&^_.+-]*/[A-Za-z0-9][A-Za-z0-9!#$&^_.+-]*\z")
        .expect("valid media type pattern")
});
static OPAQUE_ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\A[A-Za-z0-9_-]{1,128}\z").expect("valid artifact identifier pattern")
});
static NON_PRINTABLE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\p{C}\p{Z}&&[^ ]]").expect("valid nonprintable character pattern")
});

/// Authorized download metadata issued by the host.
#[derive(Clone, Debug)]
pub struct HostedArtifact {
    pub url: String,
    pub filename: String,
    pub media_type: String,
    pub size_bytes: u64,
    /// Unix timestamp in seconds. A finite future value is required.
    pub expires_at: f64,
}

/// The host resolves opaque artifact identifiers for the verified caller.
///
/// Implementations authorize every lookup for `identity`. The adapter only
/// projects returned metadata and may discard invalid or failed lookups.
#[async_trait]
pub trait ArtifactResolver: Send + Sync {
    async fn resolve(
        &self,
        artifact_id: &str,
        identity: &Identity,
    ) -> Result<Option<HostedArtifact>, Box<dyn std::error::Error + Send + Sync>>;
}

/// A hosted artifact link policy could not be configured.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ArtifactLinkPolicyError {
    #[error("Artifact links require exact allowed hostnames")]
    InvalidHosts,
    #[error("Artifact link size limit must be positive")]
    InvalidSizeLimit,
}

/// Ask a trusted host resolver for A2A links without fetching content.
#[derive(Clone)]
pub struct ArtifactLinkPolicy {
    resolver: Arc<dyn ArtifactResolver>,
    allowed_hosts: HashSet<String>,
    max_bytes: u64,
}

impl std::fmt::Debug for ArtifactLinkPolicy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ArtifactLinkPolicy")
            .field("allowed_hosts", &self.allowed_hosts)
            .field("max_bytes", &self.max_bytes)
            .finish_non_exhaustive()
    }
}

impl ArtifactLinkPolicy {
    /// Configure an exact HTTPS hostname allowlist and the default 8 MiB limit.
    pub fn new(
        resolver: Arc<dyn ArtifactResolver>,
        allowed_hosts: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Self, ArtifactLinkPolicyError> {
        let allowed_hosts: HashSet<_> = allowed_hosts
            .into_iter()
            .map(|host| host.as_ref().to_ascii_lowercase())
            .collect();
        if allowed_hosts.is_empty()
            || allowed_hosts
                .iter()
                .any(|host| host.len() > 253 || !HOST.is_match(host))
        {
            return Err(ArtifactLinkPolicyError::InvalidHosts);
        }
        Ok(Self {
            resolver,
            allowed_hosts,
            max_bytes: DEFAULT_MAX_BYTES,
        })
    }

    /// Override the default maximum size in bytes.
    pub fn with_max_bytes(mut self, max_bytes: u64) -> Result<Self, ArtifactLinkPolicyError> {
        if max_bytes == 0 {
            return Err(ArtifactLinkPolicyError::InvalidSizeLimit);
        }
        self.max_bytes = max_bytes;
        Ok(self)
    }

    fn is_allowed(&self, artifact: &HostedArtifact) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0.0, |duration| duration.as_secs_f64());
        let filename = &artifact.filename;
        artifact.size_bytes <= self.max_bytes
            && artifact.expires_at.is_finite()
            && now < artifact.expires_at
            && (1..=200).contains(&filename.chars().count())
            && !filename.contains(['/', '\\'])
            && !matches!(filename.as_str(), "." | "..")
            && !NON_PRINTABLE.is_match(filename)
            && artifact.media_type.len() <= 127
            && MEDIA_TYPE.is_match(&artifact.media_type)
            && self.is_allowed_url(&artifact.url)
    }

    fn is_allowed_url(&self, url: &str) -> bool {
        if url.len() > 4096
            || url.contains(['\\', '#'])
            || !url.bytes().all(|byte| (b'!'..=b'~').contains(&byte))
        {
            return false;
        }
        let Some((scheme, remainder)) = url.split_once("://") else {
            return false;
        };
        if !scheme.eq_ignore_ascii_case("https") {
            return false;
        }
        let authority = remainder.split(['/', '?']).next().unwrap_or_default();
        let host = authority.strip_suffix(":443").unwrap_or(authority);
        let Ok(parsed) = Url::parse(url) else {
            return false;
        };
        parsed.host_str().is_some_and(|parsed_host| {
            host.eq_ignore_ascii_case(parsed_host) && self.allowed_hosts.contains(parsed_host)
        })
    }

    pub(crate) async fn resolve_parts(
        &self,
        output: &Map<String, Value>,
        fields: &[(String, Option<Value>)],
        identity: &Identity,
    ) -> Vec<Part> {
        let mut resolved = HashMap::new();
        let mut artifacts = Vec::new();
        let validator = SchemaValidator::new();
        for (field, schema) in fields {
            let Some(value) = output.get(field) else {
                continue;
            };
            let reference = match schema {
                Some(schema) if validator.validate(value, schema).valid => {
                    let Ok(reference) = serde_json::from_value::<ArtifactRef>(value.clone()) else {
                        continue;
                    };
                    Some(reference)
                }
                Some(_) => continue,
                None => None,
            };
            let Some(artifact_id) = reference
                .as_ref()
                .map(|r| r.id.as_str())
                .or_else(|| value.as_str())
            else {
                continue;
            };
            if !OPAQUE_ID.is_match(artifact_id) {
                continue;
            }
            let candidate = match resolved.entry(artifact_id.to_owned()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    // Keep signed URLs and resolver errors out of task diagnostics.
                    let artifact = self
                        .resolver
                        .resolve(artifact_id, identity)
                        .await
                        .ok()
                        .flatten()
                        .filter(|artifact| self.is_allowed(artifact));
                    entry.insert(artifact)
                }
            };
            let Some(artifact) = candidate.as_ref() else {
                continue;
            };
            if reference.as_ref().is_some_and(|reference| {
                artifact.size_bytes != reference.size_bytes
                    || artifact.media_type != reference.media_type
            }) {
                continue;
            }
            if let Some(artifact) = candidate.take() {
                artifacts.push(artifact);
            }
        }
        artifacts
            .into_iter()
            .filter(|artifact| self.is_allowed(artifact))
            .map(|artifact| Part::HostedFileUrl {
                url: artifact.url,
                filename: artifact.filename,
                media_type: artifact.media_type,
            })
            .collect()
    }
}

pub(crate) fn link_fields(schema: &Value) -> Vec<(String, Option<Value>)> {
    artifact_fields(schema, "x-a2a-artifact")
        .into_iter()
        .map(|(name, reference)| (name.to_owned(), reference.cloned()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct NoArtifacts;

    #[async_trait]
    impl ArtifactResolver for NoArtifacts {
        async fn resolve(
            &self,
            _: &str,
            _: &Identity,
        ) -> Result<Option<HostedArtifact>, Box<dyn std::error::Error + Send + Sync>> {
            Ok(None)
        }
    }

    #[test]
    fn invalid_metadata_is_omitted() {
        let policy = ArtifactLinkPolicy::new(Arc::new(NoArtifacts), ["Downloads.example"])
            .unwrap()
            .with_max_bytes(512)
            .unwrap();
        let valid = HostedArtifact {
            url: "https://Downloads.example:443/report?sig=test".to_owned(),
            // Escape form keeps this source file ASCII-only (apdev check-chars).
            filename: "\u{4f1a}\u{8bae} notes.csv".to_owned(),
            media_type: "text/csv".to_owned(),
            size_bytes: 512,
            expires_at: f64::from(u32::MAX),
        };
        assert!(policy.is_allowed(&valid));
        for url in [
            "http://downloads.example/report",
            "https://specific.downloads.example/report",
            "https://downloads.example:8443/report",
            "https://user@downloads.example/report",
            "https://downloads.example/report#section",
            "https://downloads.example/report with spaces",
        ] {
            assert!(!policy.is_allowed(&HostedArtifact {
                url: url.into(),
                ..valid.clone()
            }));
        }
        for filename in [
            "",
            "../notes.csv",
            ".",
            "draft\u{202e}txt",
            "scan\nnotes.csv",
        ] {
            assert!(!policy.is_allowed(&HostedArtifact {
                filename: filename.into(),
                ..valid.clone()
            }));
        }
        assert!(!policy.is_allowed(&HostedArtifact {
            size_bytes: 513,
            ..valid.clone()
        }));
        assert!(!policy.is_allowed(&HostedArtifact {
            media_type: "text/plain; charset=utf-8".into(),
            ..valid.clone()
        }));
        for expires_at in [0.0, f64::INFINITY, f64::NAN] {
            assert!(!policy.is_allowed(&HostedArtifact {
                expires_at,
                ..valid.clone()
            }));
        }
    }

    #[test]
    fn extraction_only_uses_non_sensitive_direct_string_properties() {
        let mut schema = json!({
            "type": "object",
            "properties": {
                "eligible": {"type": "string", "x-a2a-artifact": true},
                "secret": {"type": "string", "x-a2a-artifact": true, "x-sensitive": true},
                "ref": {"type": "string", "x-a2a-artifact": true, "$ref": "#/$defs/link"},
                "nested": {"type": "object", "properties": {"id": {"type": "string", "x-a2a-artifact": true}}}
            }
        });
        assert_eq!(link_fields(&schema), [("eligible".into(), None)]);
        schema["allOf"] = json!([]);
        assert!(link_fields(&schema).is_empty());
    }

    #[tokio::test]
    async fn links_expiring_during_resolution_are_omitted() {
        use std::time::Duration;

        struct Hosted;

        #[async_trait]
        impl ArtifactResolver for Hosted {
            async fn resolve(
                &self,
                id: &str,
                _: &Identity,
            ) -> Result<Option<HostedArtifact>, Box<dyn std::error::Error + Send + Sync>>
            {
                if id == "second" {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64();
                Ok(Some(HostedArtifact {
                    url: "https://downloads.example/report".into(),
                    filename: id.into(),
                    media_type: "text/plain".into(),
                    size_bytes: 3,
                    expires_at: now + if id == "first" { 0.2 } else { 30.0 },
                }))
            }
        }

        let policy = ArtifactLinkPolicy::new(Arc::new(Hosted), ["downloads.example"]).unwrap();
        let output = json!({"one": "first", "two": "second"});
        let fields = [("one".into(), None), ("two".into(), None)];
        let identity = Identity::new("owner".into(), "user".into(), vec![], Default::default());
        let parts = policy
            .resolve_parts(output.as_object().unwrap(), &fields, &identity)
            .await;
        assert!(
            matches!(&parts[..], [Part::HostedFileUrl { filename, .. }] if filename == "second")
        );
    }

    #[tokio::test]
    async fn core_artifact_references_match_the_authorized_metadata() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Default)]
        struct Hosted(AtomicUsize);

        #[async_trait]
        impl ArtifactResolver for Hosted {
            async fn resolve(
                &self,
                id: &str,
                identity: &Identity,
            ) -> Result<Option<HostedArtifact>, Box<dyn std::error::Error + Send + Sync>>
            {
                assert_eq!(id, "report-id");
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok((identity.id() == "owner").then(|| HostedArtifact {
                    url: "https://downloads.example/report".into(),
                    filename: "report.txt".into(),
                    media_type: "text/plain".into(),
                    size_bytes: 3,
                    expires_at: f64::from(u32::MAX),
                }))
            }
        }

        let hosted = Arc::new(Hosted::default());
        let policy = ArtifactLinkPolicy::new(hosted.clone(), ["downloads.example"]).unwrap();
        let schema = json!({"type": "object", "properties": {
            "artifact": {"x-a2a-artifact": true, "x-artifact-ref": true, "x-max-bytes": 3},
            "ambiguous": {"type":"string", "x-a2a-artifact": true, "x-artifact-ref": true}
        }});
        let fields = link_fields(&schema);
        let owner = Identity::new("owner".into(), "user".into(), vec![], Default::default());
        for (value, count) in [
            (
                json!({"id":"report-id","media_type":"text/plain","size_bytes":3}),
                1,
            ),
            (
                json!({"id":"report-id","media_type":"text/csv","size_bytes":3}),
                0,
            ),
            (
                json!({"id":"report-id","media_type":"text/plain","size_bytes":4}),
                0,
            ),
            (json!("report-id"), 0),
        ] {
            let output = json!({"artifact": value, "ambiguous": "report-id"});
            assert_eq!(
                policy
                    .resolve_parts(output.as_object().unwrap(), &fields, &owner)
                    .await
                    .len(),
                count,
            );
        }
        let mut duplicate_fields = fields;
        duplicate_fields.push(("another".into(), duplicate_fields[0].1.clone()));
        let output = json!({
            "artifact": {"id":"report-id","media_type":"text/csv","size_bytes":3},
            "another": {"id":"report-id","media_type":"text/plain","size_bytes":3}
        });
        let lookups = hosted.0.load(Ordering::Relaxed);
        assert_eq!(
            policy
                .resolve_parts(output.as_object().unwrap(), &duplicate_fields, &owner)
                .await
                .len(),
            1,
        );
        assert_eq!(hosted.0.load(Ordering::Relaxed), lookups + 1);
    }
}
