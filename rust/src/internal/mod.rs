pub(crate) mod delegation;
#[cfg(any(feature = "mcp-host", all(feature = "a2a", feature = "openapi")))]
pub(crate) mod openapi_registration;
pub(crate) mod remote_entry;
