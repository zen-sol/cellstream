//! The INI settings `cellstream.memory_budget` and `cellstream.temp_dir`
//! (§7.2, Q4): defaults for the named arguments of `Reader::open` and
//! `Writer::create`, any string accepted, checked only when read.

use std::ffi::{CStr, CString, c_int, c_void};
use std::panic;
use std::path::PathBuf;

use cellstream::MIN_MEMORY_BUDGET;
use ext_php_rs::convert::IntoZvalDyn;
use ext_php_rs::ffi::{ZEND_RESULT_CODE_SUCCESS, zend_ini_entry, zend_string};
use ext_php_rs::flags::IniEntryPermission;
use ext_php_rs::prelude::*;
use ext_php_rs::types::ZendCallable;
use ext_php_rs::zend::{ExecutorGlobals, IniEntryDef, IniEntryDefs};

use crate::exception::{OrThrow, value_error};
use crate::stream;
use crate::values::Bytes;

const MEMORY_BUDGET: &CStr = c"cellstream.memory_budget";
const TEMP_DIR: &CStr = c"cellstream.temp_dir";

const MIB: usize = 1 << 20;

/// The Core's default budget as a setting, `64M`: two digits and `M`.
const DEFAULT_BUDGET: &CStr = {
    const MEBIBYTES: usize = cellstream::DEFAULT_MEMORY_BUDGET / MIB;
    const TEXT: [u8; 4] = [
        b"0123456789"[MEBIBYTES / 10],
        b"0123456789"[MEBIBYTES % 10],
        b'M',
        0,
    ];
    assert!(MEBIBYTES * MIB == cellstream::DEFAULT_MEMORY_BUDGET && MEBIBYTES >= 10);
    match CStr::from_bytes_with_nul(&TEXT) {
        Ok(text) => text,
        Err(_) => panic!("TEXT ends with its only NUL"),
    }
};

// PHP keeps the table for the life of the process.
static ENTRIES: IniEntryDefs<3> = IniEntryDefs::new([
    entry(MEMORY_BUDGET, DEFAULT_BUDGET),
    // Empty: the directory of sys_get_temp_dir().
    entry(TEMP_DIR, c""),
    IniEntryDef::end(),
]);

const fn entry(name: &'static CStr, default: &'static CStr) -> IniEntryDef {
    IniEntryDef {
        on_modify: Some(accept),
        ..IniEntryDef::new(name, default, IniEntryPermission::All)
    }
}

// Any string is accepted (§7.2). Without an `on_modify`, PHP refuses
// `ini_restore()` at runtime: it counts only on the handler for success.
extern "C" fn accept(
    _entry: *mut zend_ini_entry,
    _value: *mut zend_string,
    _arg1: *mut c_void,
    _arg2: *mut c_void,
    _arg3: *mut c_void,
    _stage: c_int,
) -> c_int {
    ZEND_RESULT_CODE_SUCCESS
}

/// Registers the settings when the extension starts.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.startup_function(startup)
}

// The MINIT, which ext-php-rs takes only as a function pointer. No unwind may
// cross into C, hence `catch_unwind`, though the table above cannot fail.
extern "C" fn startup(_type: i32, module_number: i32) -> i32 {
    const SUCCESS: i32 = 0;
    const FAILURE: i32 = -1;
    panic::catch_unwind(|| IniEntryDef::register(ENTRIES.as_slice(), module_number))
        .map_or(FAILURE, |()| SUCCESS)
}

/// The current value of `name`, empty if it has none.
fn value(name: &CStr) -> String {
    ExecutorGlobals::get()
        .ini_values()
        .remove(name.to_string_lossy().as_ref())
        .flatten()
        .unwrap_or_default()
}

/// The `$memoryBudget` of `open` or `create` in bytes, or else
/// `cellstream.memory_budget`.
///
/// # Errors
///
/// `\ValueError` for less than 1 MiB, naming the setting when the budget
/// comes from it.
pub fn memory_budget(argument: Option<i64>) -> PhpResult<usize> {
    if let Some(bytes) = argument {
        return usize::try_from(bytes)
            .ok()
            .filter(|&bytes| bytes >= MIN_MEMORY_BUDGET)
            .ok_or_else(|| {
                value_error(format!(
                    "$memoryBudget must be at least {MIN_MEMORY_BUDGET} bytes, {bytes} given"
                ))
            });
    }
    let setting = value(MEMORY_BUDGET);
    quantity(&setting)
        .filter(|&bytes| bytes >= MIN_MEMORY_BUDGET)
        .ok_or_else(|| {
            value_error(format!(
                "{} must be a quantity of at least {}M, \"{setting}\" given",
                MEMORY_BUDGET.to_string_lossy(),
                MIN_MEMORY_BUDGET / MIB
            ))
        })
}

/// The bytes of `setting` in a subset of the notation of `memory_limit`
/// (§7.2): decimal digits and an optional `K`, `M` or `G`, in either case,
/// with spaces around. `None` for anything else and on overflow.
fn quantity(setting: &str) -> Option<usize> {
    let setting = setting.trim_ascii();
    let (digits, unit) = match setting.as_bytes().last()?.to_ascii_uppercase() {
        b'K' => (&setting[..setting.len() - 1], 1 << 10),
        b'M' => (&setting[..setting.len() - 1], MIB),
        b'G' => (&setting[..setting.len() - 1], 1 << 30),
        _ => (setting, 1),
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse::<usize>().ok()?.checked_mul(unit)
}

/// The `$tempDir` of `open` or `create`, or else `cellstream.temp_dir`, or
/// `sys_get_temp_dir()` when that is empty. Taken as a `$path` (§7.2): a
/// directory that does not exist is the Core's `Io` (§10.3).
///
/// # Errors
///
/// `\ValueError` for a NUL byte, naming the argument or the setting;
/// `IoFailure` outside `open_basedir`, or not UTF-8 on Windows; when
/// `ini_get()` or `sys_get_temp_dir()` cannot be called.
pub fn temp_dir(argument: Option<Bytes>) -> PhpResult<PathBuf> {
    if let Some(dir) = argument {
        return allowed_dir(dir.0, "$tempDir");
    }
    let name = TEMP_DIR.to_string_lossy().into_owned();
    // ini_get() keeps the bytes, where ini_values() decodes them lossily.
    let setting = call("ini_get", vec![&name])?;
    if !setting.is_empty() {
        return allowed_dir(setting, &name);
    }
    // PHP's own choice, outside the reach of open_basedir as for tmpfile().
    stream::os_path(call("sys_get_temp_dir", vec![])?).or_throw()
}

fn allowed_dir(dir: Vec<u8>, name: &str) -> PhpResult<PathBuf> {
    let dir = CString::new(dir)
        .map_err(|_| value_error(format!("{name} must not contain any null bytes")))?;
    stream::allowed_path(dir).or_throw()
}

fn call(function: &str, arguments: Vec<&dyn IntoZvalDyn>) -> PhpResult<Vec<u8>> {
    let result = ZendCallable::try_from_name(function)?.try_call(arguments)?;
    Ok(result.binary().unwrap_or_default())
}
