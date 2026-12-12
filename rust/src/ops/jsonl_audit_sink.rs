//! Append-only file adapter for Core governed audit records.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use apcore::audit::{AuditAck, AuditRecord, AuditSink};
use apcore::ModuleError;
use async_trait::async_trait;

/// Serializes writes within one host and acknowledges only after syncing the file.
/// Use a dedicated file for each host process.
#[derive(Debug)]
pub struct JsonlAuditSink {
    file: Arc<Mutex<File>>,
}

impl JsonlAuditSink {
    /// Open an existing regular file for append, or create one with owner-only
    /// permissions on Unix. The caller supplies an existing parent directory.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        match path.metadata() {
            Ok(metadata) if !metadata.is_file() => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "audit path must be a regular file",
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = options.open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "audit path must be a regular file",
            ));
        }
        Ok(Self {
            file: Arc::new(Mutex::new(file)),
        })
    }
}

#[async_trait]
impl AuditSink for JsonlAuditSink {
    async fn record(&self, entry: AuditRecord) -> Result<AuditAck, ModuleError> {
        let audit_id = entry.audit_id.clone();
        let writer = Arc::clone(&self.file);
        let result = tokio::task::spawn_blocking(move || {
            let mut line = serde_json::to_vec(&entry)?;
            line.push(b'\n');
            let mut file = writer
                .lock()
                .map_err(|_| io::Error::other("audit writer unavailable"))?;
            file.write_all(&line)?;
            file.sync_data()
        })
        .await;
        Ok(match result {
            Ok(Ok(())) => AuditAck::ok(audit_id),
            Ok(Err(error)) => AuditAck::rejected(audit_id, error.to_string()),
            Err(_) => AuditAck::rejected(audit_id, "audit writer unavailable"),
        })
    }
}
