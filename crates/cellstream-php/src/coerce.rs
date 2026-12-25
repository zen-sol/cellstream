//! The declared scalar arguments, converted as in an internal function of PHP
//! by the `strict_types` of the calling file (§7.2, Q9, Q10).

use ext_php_rs::class::RegisteredClass;
use ext_php_rs::convert::{FromZval, FromZvalMut, StubLiteral};
use ext_php_rs::ffi::{IS_DOUBLE, IS_LONG, IS_STRING, MAY_BE_BOOL, zend_verify_scalar_type_hint};
use ext_php_rs::flags::{DataType, MethodFlags};
use ext_php_rs::prelude::*;
use ext_php_rs::types::Zval;
use ext_php_rs::zend::{ExecuteData, ExecutorGlobals};

use crate::exception;
use crate::values::Bytes;

/// An argument of the declared scalar type of `T`: a value of another type
/// converts in place as PHP converts the argument of an internal function,
/// and with `strict_types=1` only an `int` for a `float` does.
#[derive(Clone, Copy)]
pub struct Coerced<T>(pub T);

/// The scalar types an argument converts to, as a type mask of PHP.
pub trait Scalar {
    const MASK: u32;
}

impl Scalar for bool {
    const MASK: u32 = MAY_BE_BOOL;
}

impl Scalar for i64 {
    const MASK: u32 = 1 << IS_LONG;
}

impl Scalar for f64 {
    const MASK: u32 = 1 << IS_DOUBLE;
}

impl Scalar for Bytes {
    const MASK: u32 = 1 << IS_STRING;
}

// A nullable argument: a null is `None`, any other value converts as `T`.
impl<T: Scalar> Scalar for Option<T> {
    const MASK: u32 = T::MASK;
}

impl<'a, T: for<'b> FromZval<'b> + Scalar> FromZvalMut<'a> for Coerced<T> {
    const TYPE: DataType = T::TYPE;
    const NULLABLE: bool = <T as FromZval<'a>>::NULLABLE;

    fn from_missing() -> Option<Self> {
        <T as FromZval<'a>>::from_missing().map(Self)
    }

    fn from_zval_mut(zval: &'a mut Zval) -> Option<Self> {
        if T::from_zval(zval).is_none() {
            // SAFETY: the zval is the argument of the running call, which
            // PHP lets the callee convert in place, as its own parser does.
            if !unsafe { zend_verify_scalar_type_hint(T::MASK, zval, strict(), true) } {
                return None;
            }
        }
        T::from_zval(zval).map(Self)
    }
}

impl<T> From<T> for Coerced<T> {
    fn from(value: T) -> Self {
        Self(value)
    }
}

// The string defaults of `#[php(defaults)]`, which ext-php-rs turns into the
// argument with `.into()`.
impl From<&str> for Coerced<Bytes> {
    fn from(text: &str) -> Self {
        Self(text.into())
    }
}

impl<T: StubLiteral> StubLiteral for Coerced<T> {
    fn stub_literal(&self) -> String {
        self.0.stub_literal()
    }
}

/// Whether the file that calls the running function declares
/// `strict_types=1`, as `ZEND_ARG_USES_STRICT_TYPES()` of PHP.
fn strict() -> bool {
    let frame = ExecutorGlobals::get().current_execute_data;
    // SAFETY: the frames of the call stack outlive the running call.
    unsafe { frame.as_ref() }
        .and_then(ExecuteData::previous)
        .and_then(ExecuteData::function)
        .is_some_and(|function| {
            // SAFETY: `common` is the head that every kind of function shares.
            let flags = unsafe { function.common.fn_flags };
            MethodFlags::from_bits_retain(flags).contains(MethodFlags::StrictTypes)
        })
}

/// `ZEND_CALL_HAS_EXTRA_NAMED_PARAMS` of PHP, in the call info of a frame:
/// ext-php-rs has no binding for it.
const HAS_EXTRA_NAMED_PARAMS: u32 = 1 << 27;

/// Refuses arguments by name in the running variadic `method` of `C`, as an
/// internal function of PHP does: ext-php-rs drops them (§7.2, #469).
///
/// # Errors
///
/// `\ArgumentCountError` when the call has one.
pub fn refuse_named_arguments<C: RegisteredClass>(method: &str) -> PhpResult<()> {
    let frame = ExecutorGlobals::get().current_execute_data;
    // SAFETY: the frame of the running call outlives it, and `type_info` is
    // the whole of the union `u1`, which PHP sets in every frame.
    let named = unsafe { frame.as_ref() }
        .is_some_and(|frame| unsafe { frame.This.u1.type_info } & HAS_EXTRA_NAMED_PARAMS != 0);
    if named {
        return Err(exception::argument_count_error(format!(
            "{}::{method}() does not accept unknown named parameters",
            C::CLASS_NAME
        )));
    }
    Ok(())
}
