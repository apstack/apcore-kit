//! Pack manifest verification and lifecycle surfaces.

pub mod archive;
pub mod canonical_json;
pub mod manager;
pub mod signature;

pub use archive::{extract_artifact, ArchiveLimits};
pub use canonical_json::{canonicalize_json, PackError};
pub use manager::PackManager;
pub use signature::{signing_input, verify_envelope};
