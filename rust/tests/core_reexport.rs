//! Core is reachable through the Kit without a direct `apcore` dependency.

use apcore_kit::core::{ModuleDeclaration, ModuleError, TypedHandle};

#[apcore_kit::core::module(
    id = "kit.core.echo",
    description = "Echo the input string",
    crate = ::apcore_kit::core
)]
async fn echo(input: String) -> Result<String, ModuleError> {
    Ok(input)
}

#[test]
fn core_paths_and_macro_resolve_through_the_kit() {
    let declaration: ModuleDeclaration = echo::DECLARATION;
    let handle: TypedHandle<String, String> = echo::HANDLE;
    assert_eq!(declaration.module_id(), "kit.core.echo");
    assert_eq!(handle.module_id(), "kit.core.echo");
}
