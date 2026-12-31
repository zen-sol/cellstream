//! The PHP functions and constants that ext-php-rs does not bind on its own,
//! added through `EXT_PHP_RS_ALLOWED_BINDINGS` in `.cargo/config.toml`
//! (§7.3), with the signatures the Binding relies on. bindgen skips a name
//! that matches nothing without a word: a binding missing from the list, or
//! one whose signature changes, fails the build here.

use std::os::raw::{c_char, c_int};

use ext_php_rs::ffi::{php_stream, php_stream_context, zend_off_t, zend_string};

// The streams, for stream.rs.
const _: unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    c_int,
    *mut *mut zend_string,
    *mut php_stream_context,
) -> *mut php_stream = ext_php_rs::ffi::_php_stream_open_wrapper_ex;
// The `ssize_t` of PHP: bindgen gives `isize` on Unix, the `SSIZE_T` of
// main/config.w32.h (`i64`) on Windows.
#[cfg(not(windows))]
type Ssize = isize;
#[cfg(windows)]
type Ssize = i64;
const _: unsafe extern "C" fn(*mut php_stream, *mut c_char, usize) -> Ssize =
    ext_php_rs::ffi::_php_stream_read;
const _: unsafe extern "C" fn(*mut php_stream, *const c_char, usize) -> Ssize =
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
// Only its existence: `call_dtor` is `int` in PHP 8.3 and `bool` in 8.5, and
// stream.rs passes a value `From<bool>` to both.
const _: () = {
    let _ = ext_php_rs::ffi::php_stream_filter_remove;
};
const _: unsafe extern "C" fn(*const c_char) -> c_int = ext_php_rs::ffi::php_check_open_basedir;
const _: unsafe extern "C" fn(
    *const c_char,
    *mut c_char,
    *const c_char,
    usize,
    c_int,
) -> *mut c_char = ext_php_rs::ffi::expand_filepath_with_mode;
const _: u32 = ext_php_rs::ffi::CWD_EXPAND;
const _: u32 = ext_php_rs::ffi::REPORT_ERRORS;
const _: u32 = ext_php_rs::ffi::PHP_STREAM_FREE_CLOSE;
const _: u32 = ext_php_rs::ffi::PHP_STREAM_FLAG_NO_SEEK;

// The conversion of the scalar arguments, for coerce.rs.
const _: unsafe extern "C" fn(u32, *mut ext_php_rs::ffi::zval, bool, bool) -> bool =
    ext_php_rs::ffi::zend_verify_scalar_type_hint;

// The exceptions, for exception.rs: writes the private and protected
// properties of `\Exception` with its scope (§8.5). Only its existence: the
// scope is `zend_class_entry *` in PHP 8.3 and `const zend_class_entry *` in
// 8.5, and exception.rs passes a `*mut` to both.
const _: () = {
    let _ = ext_php_rs::ffi::zend_update_property;
};
