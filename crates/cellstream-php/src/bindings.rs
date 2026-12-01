//! The PHP functions and constants that ext-php-rs does not bind on its own,
//! added through `EXT_PHP_RS_ALLOWED_BINDINGS` in `.cargo/config.toml`
//! (§7.3), with the signatures the Binding relies on. bindgen skips a name
//! that matches nothing without a word: a binding missing from the list, or
//! one whose signature changes, fails the build here.

use std::os::raw::{c_char, c_int};

use ext_php_rs::ffi::{php_stream, php_stream_context, zend_long, zend_off_t, zend_string};

// The streams, for stream.rs.
const _: unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    c_int,
    *mut *mut zend_string,
    *mut php_stream_context,
) -> *mut php_stream = ext_php_rs::ffi::_php_stream_open_wrapper_ex;
const _: unsafe extern "C" fn(*mut php_stream, *mut c_char, usize) -> isize =
    ext_php_rs::ffi::_php_stream_read;
const _: unsafe extern "C" fn(*mut php_stream, *const c_char, usize) -> isize =
    ext_php_rs::ffi::_php_stream_write;
const _: unsafe extern "C" fn(*mut php_stream, zend_off_t, c_int) -> c_int =
    ext_php_rs::ffi::_php_stream_seek;
// Only its existence: the argument is `php_stream *` in PHP 8.3 and
// `const php_stream *` in 8.5, and stream.rs passes a `*mut` to both.
const _: () = {
    let _ = ext_php_rs::ffi::_php_stream_tell;
};
const _: unsafe extern "C" fn(*mut php_stream, c_int) -> c_int = ext_php_rs::ffi::_php_stream_flush;
const _: unsafe extern "C" fn(*mut php_stream, c_int) -> c_int = ext_php_rs::ffi::_php_stream_free;
const _: unsafe extern "C" fn(*const c_char) -> c_int = ext_php_rs::ffi::php_check_open_basedir;
const _: u32 = ext_php_rs::ffi::REPORT_ERRORS;
const _: u32 = ext_php_rs::ffi::PHP_STREAM_FREE_CLOSE;
const _: u32 = ext_php_rs::ffi::PHP_STREAM_FLAG_NO_SEEK;

// The file and line of the exceptions (§8.5). The trace comes from PHP's
// debug_backtrace(): zend_fetch_debug_backtrace is declared in a header that
// ext-php-rs does not include, so bindgen cannot bind it.
const _: unsafe extern "C" fn() -> *const c_char = ext_php_rs::ffi::zend_get_executed_filename;
const _: unsafe extern "C" fn() -> u32 = ext_php_rs::ffi::zend_get_executed_lineno;
// Writes the private and protected properties of `\Exception` with its scope.
// Only its existence: the scope is `zend_class_entry *` in PHP 8.3 and
// `const zend_class_entry *` in 8.5, and exception.rs passes a `*mut` to both.
const _: () = {
    let _ = ext_php_rs::ffi::zend_update_property;
};

// The INI settings.
const _: unsafe extern "C" fn(*const c_char, usize, c_int, *mut bool) -> *mut c_char =
    ext_php_rs::ffi::zend_ini_string_ex;
const _: unsafe extern "C" fn(*mut zend_string, *mut *mut zend_string) -> zend_long =
    ext_php_rs::ffi::zend_ini_parse_quantity;
