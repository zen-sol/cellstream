//! The exceptions of cellstream (§8.5): the marker interface
//! `CellStream\Exception` and one `final` class for each `ErrorKind`.

use std::ffi::CStr;
use std::ptr;

use cellstream::Location;
use ext_php_rs::convert::{FromZval, IntoZval};
use ext_php_rs::ffi;
use ext_php_rs::flags::{ClassFlags, DataType};
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendCallable, ZendHashTable, ZendObject, ZendStr, Zval};
use ext_php_rs::zend::{ClassEntry, ExecuteData, ExecutorGlobals, ce};

/// The marker interface: where the error happened, with the conventions of
/// §7.2 (a name with `Index` is 0-based, one without is a 1-based number).
#[php_interface]
#[php(name = "CellStream\\Exception")]
#[php(extends(ce = ce::throwable, stub = "\\Throwable"))]
trait Exception {
    fn get_sheet(&self) -> Option<String>;
    fn get_row(&self) -> Option<i64>;
    fn get_row_index(&self) -> Option<i64>;
    fn get_column(&self) -> Option<i64>;
    fn get_column_index(&self) -> Option<i64>;
    fn get_part(&self) -> Option<String>;
    fn get_offset(&self) -> Option<i64>;
    fn get_csv_line(&self) -> Option<i64>;
    fn get_csv_line_index(&self) -> Option<i64>;
}

/// A class of SPL, which PHP registers before any shared extension. At
/// startup only `CG(class_table)` exists: `ClassEntry::try_find` reads
/// `EG(class_table)`, set at request startup.
fn spl(name: &str) -> &'static ClassEntry {
    // SAFETY: the compiler globals live as long as the process.
    let table = unsafe { (*ffi::ext_php_rs_compiler_globals()).class_table };
    // SAFETY: `table` is the engine's live class table and `name` is valid
    // for `name.len()` bytes; the lookup lowercases a copy.
    let found = unsafe { ffi::zend_hash_str_find_ptr_lc(table, name.as_ptr().cast(), name.len()) };
    // SAFETY: the class table holds class entries, which PHP frees only at
    // shutdown.
    let class = unsafe { found.cast::<ClassEntry>().as_ref() };
    #[expect(clippy::expect_used, reason = "SPL is always compiled into PHP 8")]
    class.expect("SPL registers its exceptions at startup")
}

fn runtime_exception() -> &'static ClassEntry {
    spl("RuntimeException")
}

fn domain_exception() -> &'static ClassEntry {
    spl("DomainException")
}

fn logic_exception() -> &'static ClassEntry {
    spl("LogicException")
}

/// The `?\Throwable $previous` argument of a constructor.
struct Throwable<'a>(&'a Zval);

impl<'a> FromZval<'a> for Throwable<'a> {
    const TYPE: DataType = DataType::object("Throwable");

    fn from_zval(zval: &'a Zval) -> Option<Self> {
        let object = zval.object()?;
        object.instance_of(ce::throwable()).then_some(Self(zval))
    }
}

/// Fills the object that the running `__construct` builds, as
/// `Exception::__construct` (message, code, previous) and
/// `zend_default_exception_new` (file, line, trace) would: ext-php-rs creates
/// the object without the latter (#203, §7.3).
fn construct(message: &str, code: i64, previous: Option<&Zval>) -> PhpResult<()> {
    let (frame, ignore_args) = {
        let globals = ExecutorGlobals::get();
        (globals.current_execute_data, globals.exception_ignore_args)
    };
    // SAFETY: a constructor runs in its own frame, which outlives this call.
    let Some(object) = unsafe { frame.as_mut() }.and_then(ExecuteData::get_self) else {
        return Err("no object under construction".into());
    };
    // SAFETY: PHP is running a script, so these name its innermost user frame.
    let (file, line) = unsafe {
        (
            CStr::from_ptr(ffi::zend_get_executed_filename()),
            ffi::zend_get_executed_lineno(),
        )
    };
    let options = if ignore_args {
        DEBUG_BACKTRACE_IGNORE_ARGS
    } else {
        0
    };
    let backtrace = ZendCallable::try_from_name("debug_backtrace")?.try_call(vec![&options])?;
    // The first frame is this constructor, which a native exception lacks:
    // PHP fills it before calling the constructor.
    let mut trace = ZendHashTable::new();
    for frame in backtrace
        .array()
        .into_iter()
        .flat_map(|frames| frames.values().skip(1))
    {
        trace.push(frame.shallow_clone())?;
    }

    set(object, "message", message.into_zval(false)?);
    set(object, "code", code.into_zval(false)?);
    if let Some(previous) = previous {
        set(object, "previous", previous.shallow_clone());
    }
    let mut zval = Zval::new();
    zval.set_zend_string(ZendStr::new(file.to_bytes(), false));
    set(object, "file", zval);
    set(object, "line", i64::from(line).into_zval(false)?);
    let mut zval = Zval::new();
    zval.set_hashtable(trace);
    set(object, "trace", zval);
    Ok(())
}

/// `DEBUG_BACKTRACE_IGNORE_ARGS` of PHP.
const DEBUG_BACKTRACE_IGNORE_ARGS: i64 = 2;

/// Writes the property `name` of `\Exception`, private ones included.
fn set(object: &mut ZendObject, name: &str, mut value: Zval) {
    let scope = ptr::from_ref(ce::exception()).cast_mut();
    // SAFETY: `object` is a live `\Exception` and `name` is valid for
    // `name.len()` bytes; PHP copies `value`, which this frame then drops.
    unsafe {
        ffi::zend_update_property(
            scope,
            object,
            name.as_ptr().cast(),
            name.len(),
            &raw mut value,
        );
    }
}

/// A count the Core keeps as an unsigned number, as a PHP `int`.
fn int(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Declares the exception class `$class`, named `$name` in PHP, under the SPL
/// class that `$parent` returns.
macro_rules! exception {
    ($class:ident, $name:tt, $parent:ident, $stub:tt) => {
        #[php_class]
        #[php(name = $name)]
        #[php(extends(ce = $parent, stub = $stub))]
        #[php(flags = ClassFlags::Final)]
        struct $class {
            location: Location,
        }

        #[php_impl]
        impl $class {
            #[php(defaults(message = "\"\"", code = 0))]
            fn __construct(
                message: String,
                code: i64,
                previous: Option<Throwable<'_>>,
            ) -> PhpResult<Self> {
                construct(&message, code, previous.map(|Throwable(zval)| zval))?;
                Ok(Self {
                    location: Location::default(),
                })
            }
        }

        #[php_impl_interface]
        impl Exception for $class {
            fn get_sheet(&self) -> Option<String> {
                self.location.sheet().map(str::to_owned)
            }

            fn get_row(&self) -> Option<i64> {
                self.location.row().map(|row| i64::from(row) + 1)
            }

            fn get_row_index(&self) -> Option<i64> {
                self.location.row().map(i64::from)
            }

            fn get_column(&self) -> Option<i64> {
                self.location.column().map(|column| i64::from(column) + 1)
            }

            fn get_column_index(&self) -> Option<i64> {
                self.location.column().map(i64::from)
            }

            fn get_part(&self) -> Option<String> {
                self.location.part().map(str::to_owned)
            }

            fn get_offset(&self) -> Option<i64> {
                self.location.offset().map(int)
            }

            fn get_csv_line(&self) -> Option<i64> {
                self.location.line().map(|line| int(line).saturating_add(1))
            }

            fn get_csv_line_index(&self) -> Option<i64> {
                self.location.line().map(int)
            }
        }
    };
}

exception!(
    IoFailure,
    "CellStream\\IoFailure",
    runtime_exception,
    "\\RuntimeException"
);
exception!(
    UnsupportedFormat,
    "CellStream\\UnsupportedFormat",
    runtime_exception,
    "\\RuntimeException"
);
exception!(
    EncryptedWorkbook,
    "CellStream\\EncryptedWorkbook",
    runtime_exception,
    "\\RuntimeException"
);
exception!(
    CorruptWorkbook,
    "CellStream\\CorruptWorkbook",
    runtime_exception,
    "\\RuntimeException"
);
exception!(
    LimitExceeded,
    "CellStream\\LimitExceeded",
    domain_exception,
    "\\DomainException"
);
exception!(
    InvalidValue,
    "CellStream\\InvalidValue",
    domain_exception,
    "\\DomainException"
);
exception!(
    MemoryBudgetExceeded,
    "CellStream\\MemoryBudgetExceeded",
    runtime_exception,
    "\\RuntimeException"
);
exception!(
    InvalidUsage,
    "CellStream\\InvalidUsage",
    logic_exception,
    "\\LogicException"
);

/// Adds the interface and the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module
        .interface::<PhpInterfaceException>()
        .class::<IoFailure>()
        .class::<UnsupportedFormat>()
        .class::<EncryptedWorkbook>()
        .class::<CorruptWorkbook>()
        .class::<LimitExceeded>()
        .class::<InvalidValue>()
        .class::<MemoryBudgetExceeded>()
        .class::<InvalidUsage>()
}
