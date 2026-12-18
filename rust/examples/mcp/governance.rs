use std::sync::Arc;

use apcore::GovernedConfig;
use apcore_kit::config::{ACLAuthorizer, ACL};
use apcore_kit::mcp::{APCoreMCPBuilder, JWTAuthenticator};
use apcore_kit::ops::JsonlAuditSink;

pub fn configure(
    builder: APCoreMCPBuilder,
) -> Result<APCoreMCPBuilder, Box<dyn std::error::Error>> {
    let secret = std::env::var("APCORE_JWT_SECRET")?;
    if secret.trim().is_empty() || secret.len() < 32 {
        return Err("APCORE_JWT_SECRET must contain at least 32 bytes for HS256".into());
    }
    let acl = ACL::load(std::env::var("APCORE_MCP_ACL_FILE")?)?;
    let audit = JsonlAuditSink::open(std::env::var("APCORE_MCP_AUDIT_FILE")?)?;
    let mut governance = GovernedConfig::default();
    governance.authorizer = Some(Arc::new(ACLAuthorizer::new(acl)));
    governance.audit_sink = Some(Arc::new(audit));

    Ok(builder
        .governance(governance)
        .authenticator(JWTAuthenticator::new(
            &secret, None, None, None, None, None, None,
        )))
}
