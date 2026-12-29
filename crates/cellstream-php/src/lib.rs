//! The PHP extension of cellstream (§7): the `CellStream\` classes over the
//! Core.

// ext-php-rs calls PHP with vectorcall on Windows, a nightly feature (§7.3).
#![cfg_attr(windows, feature(abi_vectorcall))]

mod bindings;
mod coerce;
mod convert;
mod dates;
mod editor;
mod enums;
mod exception;
mod export;
mod ini;
#[cfg(feature = "test-hooks")]
mod internal;
mod memory;
mod reader;
mod rich_text;
mod sheet;
mod stream;
mod style;
mod values;
mod writer;

use ext_php_rs::prelude::*;

// ext-php-rs turns a panic into a PHP `\Error` by catching the unwind (§7.3).
#[cfg(not(panic = "unwind"))]
compile_error!("cellstream-php needs panic = \"unwind\": a panic must become a PHP \\Error");

// A debug build of PHP adds file and line arguments to the stream functions
// (§7.3). ext-php-rs sets its `php_debug` cfg only for itself, hence a
// constant rather than a `cfg`.
const _: () = assert!(
    !ext_php_rs::PHP_DEBUG,
    "cellstream-php builds only against a non-debug PHP"
);

/// The extension, named `cellstream` like the asset of PIE (§13) rather than
/// after the crate.
#[php_module]
pub fn get_module(module: ModuleBuilder) -> ModuleBuilder {
    let module = writer::register(sheet::register(reader::register(style::register(
        values::register(enums::register(ini::register(exception::register(
            memory::register(module.name("cellstream")),
        )))),
    ))));
    let module = rich_text::register(export::register(convert::register(module)));
    let module = editor::register(module);
    #[cfg(feature = "test-hooks")]
    let module = internal::register(module);
    module
}
