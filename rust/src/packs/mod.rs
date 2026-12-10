//! Pack manifest verification and lifecycle surfaces.

pub mod canonical_json;
pub mod signature;

pub use canonical_json::{canonicalize_json, PackError};
pub use signature::{signing_input, verify_envelope};
