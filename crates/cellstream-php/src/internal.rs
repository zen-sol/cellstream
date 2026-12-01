//! `CellStream\Internal\`: hooks for the tests of `PHPUnit`, only with the cargo
//! feature `test-hooks`, never in a released binary and absent from the stub
//! (§7.3, Q12).

use ext_php_rs::prelude::*;

/// Adds the functions of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.function(wrap_function!(panic))
}

/// Panics, for the test that a panic reaches PHP as `\Error`.
#[php_function]
#[php(name = "CellStream\\Internal\\panic")]
#[expect(clippy::panic, reason = "the hook exists to panic")]
pub fn panic() {
    panic!("CellStream\\Internal\\panic() was called");
}
