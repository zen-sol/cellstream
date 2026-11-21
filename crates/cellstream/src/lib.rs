//! Streaming read and write of spreadsheets (csv, xls, xlsx, ods) with
//! memory that does not grow with the size of the file.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod cfb;
mod cited_sheets;
mod color;
mod columns;
mod date;
mod error;
mod formula;
mod insertion_order;
mod memory;
mod merges;
mod number_format;
mod number_text;
mod options;
mod output;
mod properties;
mod range;
mod reader;
mod row;
mod serial;
mod sheet_name;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the readers use it from sub-parts 4.16 and 4.26")
)]
mod string_store;
mod style;
mod temp;
mod value;
mod writer;
pub mod xls;
pub mod xlsx;
mod xml;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the xlsx reader uses it from sub-part 4.13")
)]
mod xml_reader;
mod zip_archive;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the xlsx reader uses it from sub-part 4.13")
)]
mod zip_source;

pub use date::{Date, DateTime, Duration};
pub use error::{Error, ErrorKind, Location, Result};
pub use options::{ReadOptions, StyleFidelity, WriteOptions};
pub use properties::{DocumentProperties, Timestamp};
pub use range::CellRange;
pub use reader::{ColumnWidths, Reader, SheetInfo, SheetSelector, SheetVisibility, open_path};
pub use row::{Cell, CellRef, Row, RowRef};
pub use style::{
    Border, BorderStyle, Borders, Color, Font, HAlign, Style, StyleId, Underline, VAlign,
};
pub use temp::spool;
pub use value::{CellInput, ErrorValue, Value};
pub use writer::{Writer, create_path};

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
