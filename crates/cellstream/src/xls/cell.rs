//! Values as BIFF8 cells: numbers and error codes.

use crate::{Error, ErrorKind, ErrorValue, Result};

/// A Number as an `Xnum` ([MS-XLS] 2.5.342): never infinite, NaN,
/// subnormal or negative zero. Negative zero becomes zero, the same Number
/// (spec §9.2).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for NaN, an infinity or a subnormal number.
pub(crate) fn number(value: f64) -> Result<f64> {
    if !value.is_finite() {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!("{value} is not a finite Number"),
        ));
    }
    if value.is_subnormal() {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!("{value:e} is a subnormal Number, which xls cannot store"),
        ));
    }
    Ok(if value == 0.0 { 0.0 } else { value })
}

/// The `bBoolErr` of an Error Value ([MS-XLS] 2.5.10 Bes), after the common
/// rules of [`ErrorValue::for_writing`] (spec §5.1).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for a code that BIFF8 cannot store, such as
/// `#SPILL!`, or an [`ErrorValue::Other`] not shaped like a code.
pub(crate) fn error_code(value: &ErrorValue) -> Result<u8> {
    Ok(match value.for_writing()? {
        ErrorValue::Null => 0x00,
        ErrorValue::Div0 => 0x07,
        ErrorValue::Value => 0x0F,
        ErrorValue::Ref => 0x17,
        ErrorValue::Name => 0x1D,
        ErrorValue::Num => 0x24,
        ErrorValue::Na => 0x2A,
        ErrorValue::GettingData => 0x2B,
        other => {
            return Err(Error::new(
                ErrorKind::InvalidValue,
                format!("error value {} cannot be written to xls", other.code()),
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // [MS-XLS] 2.5.342 Xnum.
    #[test]
    fn numbers_that_xnum_forbids() {
        for value in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            5e-324,
            f64::MIN_POSITIVE / 2.0,
        ] {
            assert_eq!(
                number(value).unwrap_err().kind(),
                ErrorKind::InvalidValue,
                "{value}"
            );
        }
        assert_eq!(number(-0.0).unwrap().to_bits(), 0.0_f64.to_bits());
        assert_eq!(number(f64::MIN_POSITIVE).unwrap(), f64::MIN_POSITIVE);
        assert_eq!(number(f64::MAX).unwrap(), f64::MAX);
    }

    // [MS-XLS] 2.5.10 Bes.
    #[test]
    fn error_codes() {
        let codes = [
            (ErrorValue::Null, 0x00),
            (ErrorValue::Div0, 0x07),
            (ErrorValue::Value, 0x0F),
            (ErrorValue::Ref, 0x17),
            (ErrorValue::Name, 0x1D),
            (ErrorValue::Num, 0x24),
            (ErrorValue::Na, 0x2A),
            (ErrorValue::GettingData, 0x2B),
        ];
        for (value, code) in codes {
            assert_eq!(error_code(&value).unwrap(), code);
        }
        assert_eq!(error_code(&ErrorValue::Other("#N/A".into())).unwrap(), 0x2A);
        for value in [
            ErrorValue::Spill,
            ErrorValue::Other("#NEW!".into()),
            ErrorValue::Other(String::new()),
            ErrorValue::Other("abc".into()),
        ] {
            assert_eq!(
                error_code(&value).unwrap_err().kind(),
                ErrorKind::InvalidValue
            );
        }
    }
}
