//! The exceptions of cellstream (§8.5): the marker interface
//! `CellStream\Exception`, one class for each `ErrorKind`, `InvalidFormula`
//! under `InvalidValue` and `WrongPassword` under `EncryptedWorkbook`; all
//! `final` but the two parents.

use std::panic::{self, AssertUnwindSafe};
use std::{io, ptr};

use cellstream::{ErrorKind, FormulaError, Location};
use ext_php_rs::class::RegisteredClass;
use ext_php_rs::convert::{FromZval, IntoZval};
use ext_php_rs::ffi;
use ext_php_rs::flags::{ClassFlags, DataType};
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendCallable, ZendHashTable, ZendObject, Zval};
use ext_php_rs::zend::{ClassEntry, ExecuteData, ExecutorGlobals, ce};

use crate::coerce::Coerced;
use crate::enums::FormulaErrorReason;
use crate::values::Bytes;

/// Where an error happened, for the getters: all absent in an exception
/// built by PHP.
#[derive(Default)]
struct Place {
    location: Location,
    /// Of an `InvalidFormula` only.
    formula: Option<FormulaError>,
    /// Of a `WrongPassword` only.
    wrong_password: bool,
}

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

/// The parent of `InvalidFormula`, which [`register`] adds before it.
fn invalid_value_class() -> &'static ClassEntry {
    InvalidValue::get_metadata().ce()
}

/// The parent of `WrongPassword`, which [`register`] adds before it.
fn encrypted_workbook_class() -> &'static ClassEntry {
    EncryptedWorkbook::get_metadata().ce()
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
fn construct(message: &[u8], code: i64, previous: Option<&Zval>) -> PhpResult<()> {
    let frame = ExecutorGlobals::get().current_execute_data;
    // SAFETY: a constructor runs in its own frame, which outlives this call.
    let Some(object) = unsafe { frame.as_mut() }.and_then(ExecuteData::get_self) else {
        return Err("no object under construction".into());
    };
    // The first frame is this constructor, which a native exception lacks:
    // PHP fills it before calling the constructor.
    fill(object, message, code, previous, 1)
}

/// The exception of `error` (§8.5): the class of its kind, its location, and
/// the error that poisoned the object as `previous`, thrown from the running
/// method of the extension.
pub fn throw(error: &cellstream::Error) -> PhpException {
    thrown(exception(error))
}

/// The `IoFailure` of an error of the Binding's own I/O, such as `stream.rs`
/// (§7.2), without location.
pub fn io(error: &io::Error) -> PhpException {
    thrown(io_exception(error))
}

fn io_exception(error: &io::Error) -> PhpResult<Zval> {
    new(ErrorKind::Io, Place::default(), &error.to_string(), None)
}

/// An error that poisons an object outside the Core, such as a failed
/// `close()` (§8.2): of the Core, of the Binding's own I/O, or a panic with
/// its message (§7.3).
pub enum Poison {
    Core(cellstream::Error),
    Io(io::Error),
    Panic(String),
}

impl Poison {
    /// The exception of the error, as [`throw`] or [`io`].
    pub fn throw(&self) -> PhpException {
        thrown(self.exception())
    }

    fn exception(&self) -> PhpResult<Zval> {
        match self {
            Self::Core(error) => exception(error),
            Self::Io(error) => io_exception(error),
            // The `\Error` of ext-php-rs for a panic, filled by PHP.
            Self::Panic(message) => {
                let error = ZendObject::new(ce::error());
                error.try_call_method("__construct", vec![&format!("Rust panic: {message}")])?;
                Ok(error.into_zval(false)?)
            }
        }
    }
}

/// An object that an error poisons, such as a Writer or an Editor.
pub trait Poisonable {
    /// Drops the object of the Core and keeps `poison` for the next calls.
    fn poison(&mut self, poison: Poison);
}

/// `body` on `object`, which a panic poisons: its object of the Core is
/// dropped, as by one destroyed without `close()` or `save()` (§7.3, §8.2).
pub fn guarded<O: Poisonable, T>(
    object: &mut O,
    body: impl FnOnce(&mut O) -> PhpResult<T>,
) -> PhpResult<T> {
    let payload = match panic::catch_unwind(AssertUnwindSafe(|| body(object))) {
        Ok(result) => return result,
        Err(payload) => payload,
    };
    let message = payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic payload".to_owned());
    let poison = Poison::Panic(message);
    let exception = poison.throw();
    object.poison(poison);
    Err(exception)
}

/// `.map_err(|e| exception::throw(&e))` for the errors of the Core and of
/// the Binding's own I/O.
pub trait OrThrow<T> {
    /// The exception of the error, as [`throw`] or [`io`].
    fn or_throw(self) -> PhpResult<T>;
}

impl<T> OrThrow<T> for Result<T, cellstream::Error> {
    fn or_throw(self) -> PhpResult<T> {
        self.map_err(|e| throw(&e))
    }
}

impl<T> OrThrow<T> for io::Result<T> {
    fn or_throw(self) -> PhpResult<T> {
        self.map_err(|e| io(&e))
    }
}

/// PHP's `\ValueError`, for an argument PHP would refuse as well (§7.2).
pub fn value_error(message: impl Into<String>) -> PhpException {
    PhpException::new(message.into(), 0, ce::value_error())
}

/// Throws PHP's `\Error` for writing the `readonly` `property` of `C`, from
/// its setter, whose return value ext-php-rs drops (§7.2, #468).
pub fn readonly<C: RegisteredClass>(property: &str) {
    let message = format!(
        "Cannot modify readonly property {}::${property}",
        C::CLASS_NAME
    );
    PhpException::new(message, 0, ce::error()).throw();
}

/// PHP's `\TypeError`, for a type the API does not take (§7.2).
pub fn type_error(message: impl Into<String>) -> PhpException {
    PhpException::new(message.into(), 0, ce::type_error())
}

/// PHP's `\ArgumentCountError`, for an argument no parameter takes (§7.2).
pub fn argument_count_error(message: impl Into<String>) -> PhpException {
    PhpException::new(message.into(), 0, ce::argument_count_error())
}

/// The exception of `kind`, without location, of an error the Binding
/// catches itself.
fn own(kind: ErrorKind, message: &str) -> PhpException {
    thrown(new(kind, Place::default(), message, None))
}

/// The `InvalidUsage` of a misuse the Binding catches itself, such as a call
/// after `close()` (§7.2), without location.
pub fn usage(message: &str) -> PhpException {
    own(ErrorKind::Usage, message)
}

/// The `InvalidUsage` of a call on an object that `error` poisoned outside
/// the Core, such as by a failed `close()` (§8.2), with the message of the
/// Core's and `error` as `previous`.
pub fn poisoned(error: &Poison) -> PhpException {
    thrown(error.exception().and_then(|previous| {
        new(
            ErrorKind::Usage,
            Place::default(),
            "the object is unusable after an earlier error",
            Some(&previous),
        )
    }))
}

/// The error of a value converted for the Core. `?` in a function that gives
/// a `PhpResult` throws it without location; `addRow` adds the one it knows
/// with [`at`](Self::at) (§8.3, #834).
pub enum Refused {
    /// An `InvalidValue` with its message.
    Value(String),
    /// Any other error, thrown as it is.
    Other(PhpException),
}

impl Refused {
    /// The exception, an `InvalidValue` with the Sheet and what is known of
    /// the 0-based row and column.
    pub fn at(self, sheet: &str, row: Option<u32>, column: Option<u16>) -> PhpException {
        match self {
            Self::Value(message) => throw(&cellstream::Error::invalid_value_at(
                &message, sheet, row, column,
            )),
            Self::Other(exception) => exception,
        }
    }
}

impl From<Refused> for PhpException {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::Value(message) => own(ErrorKind::InvalidValue, &message),
            Refused::Other(exception) => exception,
        }
    }
}

impl From<PhpException> for Refused {
    fn from(exception: PhpException) -> Self {
        Self::Other(exception)
    }
}

impl From<ext_php_rs::error::Error> for Refused {
    fn from(error: ext_php_rs::error::Error) -> Self {
        Self::Other(error.into())
    }
}

impl From<&str> for Refused {
    fn from(message: &str) -> Self {
        Self::Other(message.into())
    }
}

/// The `InvalidValue` of a value the Binding cannot give the Core, such as a
/// string that is not UTF-8 (§7.1).
pub fn invalid_value(message: impl Into<String>) -> Refused {
    Refused::Value(message.into())
}

/// The `LimitExceeded` of an index past those of the API, which the Binding
/// catches before the Core (§7.2), without location.
pub fn limit_exceeded(message: &str) -> PhpException {
    own(ErrorKind::LimitExceeded, message)
}

fn thrown(exception: PhpResult<Zval>) -> PhpException {
    match exception {
        // The object carries its class and message.
        Ok(zval) => PhpException::new(String::new(), 0, ce::exception()).with_object(zval),
        Err(failure) => failure,
    }
}

/// The exception of `error` as [`throw`], not thrown: a loss of `convert`.
///
/// # Errors
///
/// When PHP cannot create the object.
pub fn exception(error: &cellstream::Error) -> PhpResult<Zval> {
    // Poisoned: the error that poisoned the object (§8.2).
    let previous = std::error::Error::source(error)
        .and_then(|source| source.downcast_ref::<cellstream::Error>())
        .map(exception)
        .transpose()?;
    new(
        error.kind(),
        Place {
            location: error.location().clone(),
            formula: error.formula().copied(),
            wrong_password: error.is_wrong_password(),
        },
        &error.to_string(),
        previous.as_ref(),
    )
}

/// A thrown exception of the class of `kind`, filled at the running method
/// of the extension.
fn new(kind: ErrorKind, place: Place, message: &str, previous: Option<&Zval>) -> PhpResult<Zval> {
    let mut zval = match kind {
        ErrorKind::Io => IoFailure { place }.into_zval(false),
        ErrorKind::UnsupportedFormat => UnsupportedFormat { place }.into_zval(false),
        ErrorKind::Encrypted if place.wrong_password => WrongPassword { place }.into_zval(false),
        ErrorKind::Encrypted => EncryptedWorkbook { place }.into_zval(false),
        ErrorKind::Corrupt => CorruptWorkbook { place }.into_zval(false),
        ErrorKind::LimitExceeded => LimitExceeded { place }.into_zval(false),
        ErrorKind::InvalidValue if place.formula.is_some() => {
            InvalidFormula { place }.into_zval(false)
        }
        ErrorKind::InvalidValue => InvalidValue { place }.into_zval(false),
        ErrorKind::MemoryBudgetExceeded => MemoryBudgetExceeded { place }.into_zval(false),
        ErrorKind::EditRefused => EditRefused { place }.into_zval(false),
        ErrorKind::Usage => InvalidUsage { place }.into_zval(false),
        // A panic is a PHP `\Error` (§7.3), until the Binding learns it.
        _ => unreachable!("the Core has an ErrorKind without an exception class"),
    }?;
    let object = zval.object_mut().ok_or("the exception is not an object")?;
    // Every frame stays: this method is the first, as for a native exception.
    fill(object, message.as_bytes(), 0, previous, 0)?;
    Ok(zval)
}

/// Fills `object` as `Exception::__construct` (message, code, previous) and
/// `zend_default_exception_new` (file, line, trace) would, leaving out the
/// first `skip` frames of the trace.
fn fill(
    object: &mut ZendObject,
    message: &[u8],
    code: i64,
    previous: Option<&Zval>,
    skip: usize,
) -> PhpResult<()> {
    let ignore_args = ExecutorGlobals::get().exception_ignore_args;
    let options = if ignore_args {
        DEBUG_BACKTRACE_IGNORE_ARGS
    } else {
        0
    };
    let backtrace = ZendCallable::try_from_name("debug_backtrace")?.try_call(vec![&options])?;
    // The innermost user frame, as zend_get_executed_filename() and _lineno():
    // a frame called by an internal function, such as array_map(), has no file.
    let (file, line) = backtrace
        .array()
        .into_iter()
        .flat_map(|frames| frames.values())
        .find_map(|frame| {
            let frame = frame.array()?;
            Some((frame.get("file")?.binary()?, frame.get("line")?.long()?))
        })
        .unwrap_or_else(|| (b"[no active file]".to_vec(), 0));
    let mut trace = ZendHashTable::new();
    for frame in backtrace
        .array()
        .into_iter()
        .flat_map(|frames| frames.values().skip(skip))
    {
        trace.push(frame.shallow_clone())?;
    }

    let mut zval = Zval::new();
    zval.set_binary(message.to_vec());
    set(object, "message", zval);
    set(object, "code", code.into_zval(false)?);
    if let Some(previous) = previous {
        set(object, "previous", previous.shallow_clone());
    }
    let mut zval = Zval::new();
    zval.set_binary(file);
    set(object, "file", zval);
    set(object, "line", line.into_zval(false)?);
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

/// A count kept as an unsigned number, as a PHP `int`: `PHP_INT_MAX` beyond.
pub fn int(n: impl TryInto<i64>) -> i64 {
    n.try_into().unwrap_or(i64::MAX)
}

/// Declares the exception class `$class`, named `$name` in PHP, under the
/// class that `$parent` returns: `final` unless other `$flags` follow, with
/// the methods `$method` besides those of the interface.
macro_rules! exception {
    ($class:ident, $name:tt, $parent:ident, $stub:tt $(, { $($method:tt)* })?) => {
        exception!($class, $name, $parent, $stub, ClassFlags::Final $(, { $($method)* })?);
    };
    ($class:ident, $name:tt, $parent:ident, $stub:tt, $flags:expr $(, { $($method:tt)* })?) => {
        #[php_class]
        #[php(name = $name)]
        #[php(extends(ce = $parent, stub = $stub))]
        #[php(flags = $flags)]
        struct $class {
            place: Place,
        }

        #[php_impl]
        impl $class {
            $($($method)*)?

            #[php(defaults(message = "\"\"", code = 0))]
            fn __construct(
                message: Coerced<Bytes>,
                code: Coerced<i64>,
                previous: Option<Throwable<'_>>,
            ) -> PhpResult<Self> {
                let Coerced(Bytes(message)) = message;
                construct(&message, code.0, previous.map(|Throwable(zval)| zval))?;
                Ok(Self {
                    place: Place::default(),
                })
            }
        }

        #[php_impl_interface]
        impl Exception for $class {
            fn get_sheet(&self) -> Option<String> {
                self.place.location.sheet().map(str::to_owned)
            }

            fn get_row(&self) -> Option<i64> {
                self.place.location.row().map(|row| i64::from(row) + 1)
            }

            fn get_row_index(&self) -> Option<i64> {
                self.place.location.row().map(i64::from)
            }

            fn get_column(&self) -> Option<i64> {
                self.place.location.column().map(|column| i64::from(column) + 1)
            }

            fn get_column_index(&self) -> Option<i64> {
                self.place.location.column().map(i64::from)
            }

            fn get_part(&self) -> Option<String> {
                self.place.location.part().map(str::to_owned)
            }

            fn get_offset(&self) -> Option<i64> {
                self.place.location.offset().map(int)
            }

            fn get_csv_line(&self) -> Option<i64> {
                self.place.location.line().map(|line| int(line).saturating_add(1))
            }

            fn get_csv_line_index(&self) -> Option<i64> {
                self.place.location.line().map(int)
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
    "\\RuntimeException",
    ClassFlags::empty()
);
exception!(
    WrongPassword,
    "CellStream\\WrongPassword",
    encrypted_workbook_class,
    "\\CellStream\\EncryptedWorkbook"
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
    "\\DomainException",
    ClassFlags::empty()
);
exception!(
    InvalidFormula,
    "CellStream\\InvalidFormula",
    invalid_value_class,
    "\\CellStream\\InvalidValue",
    {
        fn get_reason(&self) -> Option<FormulaErrorReason> {
            self.place.formula.map(|formula| formula.reason().into())
        }

        fn get_position(&self) -> Option<i64> {
            self.get_position_index().map(|position| position + 1)
        }

        fn get_position_index(&self) -> Option<i64> {
            self.place.formula?.position().map(i64::from)
        }
    }
);
exception!(
    MemoryBudgetExceeded,
    "CellStream\\MemoryBudgetExceeded",
    runtime_exception,
    "\\RuntimeException"
);
exception!(
    EditRefused,
    "CellStream\\EditRefused",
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
        .class::<WrongPassword>()
        .class::<CorruptWorkbook>()
        .class::<LimitExceeded>()
        .class::<InvalidValue>()
        .class::<InvalidFormula>()
        .class::<MemoryBudgetExceeded>()
        .class::<EditRefused>()
        .class::<InvalidUsage>()
}
