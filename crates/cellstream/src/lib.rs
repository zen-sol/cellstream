//! Streaming read and write of spreadsheets (csv, xls, xlsx, ods) with
//! memory that does not grow with the size of the file.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the xls writer from phase 1")
)]
mod cfb;
mod date;
mod error;
mod memory;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the xls writer from phase 1")
)]
mod number_format;
mod options;
mod output;
mod properties;
mod range;
mod style;
mod temp;
mod value;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the xls writer from phase 1")
)]
mod xls;

pub use date::{Date, DateTime, Duration};
pub use error::{Error, ErrorKind, Location, Result};
pub use options::{ReadOptions, StyleFidelity, WriteOptions};
pub use properties::{DocumentProperties, Timestamp};
pub use range::CellRange;
pub use style::{
    Border, BorderStyle, Borders, Color, Font, HAlign, Style, StyleId, Underline, VAlign,
};
pub use temp::spool;
pub use value::{CellInput, ErrorValue, Value};

/// The File Format of a Workbook.
///
/// # Examples
///
/// ```
/// use cellstream::{Format, ReadOptions};
///
/// let options = ReadOptions::default().format(Format::Csv);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Format {
    /// csv, RFC 4180 and the dialect of Excel.
    Csv,
    /// xls, BIFF8 in a CFB container.
    Xls,
    /// xlsx, OOXML Transitional.
    Xlsx,
    /// ods, ODF 1.2 to 1.4.
    Ods,
}
