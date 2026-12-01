//! `CellStream\Internal\`: hooks for the tests of `PHPUnit`, only with the cargo
//! feature `test-hooks`, never in a released binary and absent from the stub
//! (§7.3, Q12).

use ext_php_rs::prelude::*;

use crate::values::CsvOptions;

/// Adds the functions of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module
        .function(wrap_function!(panic))
        .function(wrap_function!(memory_budget))
        .function(wrap_function!(temp_dir))
        .function(wrap_function!(csv_read_options))
        .function(wrap_function!(csv_write_options))
}

/// The check `Reader::open` would make of the csv options.
#[php_function]
#[php(name = "CellStream\\Internal\\csv_read_options")]
pub fn csv_read_options(options: &CsvOptions) -> PhpResult<()> {
    options.read_options().map(drop)
}

/// The check `Writer::create` would make of the csv options.
#[php_function]
#[php(name = "CellStream\\Internal\\csv_write_options")]
pub fn csv_write_options(options: &CsvOptions) -> PhpResult<()> {
    options.write_options().map(drop)
}

/// The budget `Reader::open` would take from `cellstream.memory_budget`.
#[php_function]
#[php(name = "CellStream\\Internal\\memory_budget")]
pub fn memory_budget() -> PhpResult<usize> {
    crate::ini::memory_budget()
}

/// The directory `Reader::open` would take from `cellstream.temp_dir`.
#[php_function]
#[php(name = "CellStream\\Internal\\temp_dir")]
pub fn temp_dir() -> PhpResult<String> {
    crate::ini::temp_dir()
}

/// Panics, for the test that a panic reaches PHP as `\Error`.
#[php_function]
#[php(name = "CellStream\\Internal\\panic")]
#[expect(clippy::panic, reason = "the hook exists to panic")]
pub fn panic() {
    panic!("CellStream\\Internal\\panic() was called");
}
