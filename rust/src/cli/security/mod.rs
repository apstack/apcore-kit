// apcore-cli — Security module re-exports.
// Protocol spec: SEC-01 through SEC-04

pub mod audit;
#[cfg(feature = "cli-host")]
pub mod auth;
#[cfg(feature = "cli-host")]
pub mod config_encryptor;
#[cfg(feature = "cli-host")]
pub mod device_login;
pub mod sandbox;

pub use audit::{AuditLogError, AuditLogger};
#[cfg(feature = "cli-host")]
pub use auth::{AuthProvider, AuthenticationError};
#[cfg(feature = "cli-host")]
pub use config_encryptor::{ConfigDecryptionError, ConfigEncryptor};
pub use sandbox::{ModuleExecutionError, ModuleNotFoundError, Sandbox, SchemaValidationError};
