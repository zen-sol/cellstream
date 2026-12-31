//! Streaming read and write of spreadsheets (csv, xls, xlsx, ods) with
//! memory that does not grow with the size of the file.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod arrays;
mod cfb;
mod cited_sheets;
mod color;
mod columns;
mod convert;
pub mod csv;
mod date;
mod deflate;
mod editor;
mod encryption;
mod error;
pub mod export;
mod formula;
#[cfg(fuzzing)]
#[doc(hidden)]
pub mod fuzz;
mod grid;
mod hex;
mod insertion_order;
mod iso8601;
mod le;
mod memory;
mod merges;
mod moves;
mod number_format;
mod number_text;
pub mod ods;
mod options;
mod output;
mod process;
mod properties;
mod range;
mod reader;
mod rich_text;
mod row;
mod serial;
mod sheet_name;
mod string_cache;
mod string_store;
mod style;
mod temp;
mod unread;
mod value;
mod writer;
pub mod xls;
pub mod xlsx;
mod xml;
mod xml_reader;
mod zip_archive;
mod zip_cipher;
mod zip_source;

pub use convert::{ConversionReport, ConvertOptions, LossReason, Losses, convert_path};
pub use date::{Date, DateTime, Duration};
pub use editor::{Editor, edit_path};
pub use error::{Error, ErrorKind, FormulaError, FormulaErrorReason, Location, Result};
pub use memory::{DEFAULT_MEMORY_BUDGET, MIN_MEMORY_BUDGET};
pub use options::{
    CsvOptions, DateOrder, EditOptions, LineEnding, PageOrientation, ReadOptions, SaveOptions,
    SheetOptions, StyleFidelity, WriteOptions,
};
pub use properties::{DocumentProperties, PropertyValue, Timestamp};
pub use range::CellRange;
pub use reader::{
    ColumnWidths, Reader, Rows, SheetInfo, SheetKind, SheetSelector, SheetVisibility, open_path,
};
pub use rich_text::{RichText, TextRun};
pub use row::{Cell, CellRef, Row, RowRef};
pub use style::{
    Border, BorderStyle, Borders, Color, Diagonal, DiagonalDirection, Font, HAlign, Script, Style,
    StyleId, Underline, VAlign,
};
pub use temp::spool;
pub use unread::UnreadContent;
pub use value::{ArrayKind, CellInput, ErrorValue, Value};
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

impl Format {
    /// The File Format of the extension of `path` (`.csv`, `.xls`, `.xlsx`,
    /// `.ods`, in any case), or `None` if it names none.
    ///
    /// # Examples
    ///
    /// ```
    /// use cellstream::Format;
    ///
    /// assert_eq!(Format::from_path("out/Report.XLSX"), Some(Format::Xlsx));
    /// assert_eq!(Format::from_path("report.txt"), None);
    /// ```
    pub fn from_path(path: impl AsRef<std::path::Path>) -> Option<Self> {
        let extension = path.as_ref().extension()?.to_str()?;
        [Self::Csv, Self::Xls, Self::Xlsx, Self::Ods]
            .into_iter()
            .find(|format| extension.eq_ignore_ascii_case(format.extension()))
    }

    /// The extension of the File Format, lowercase, also its name in the
    /// errors: `csv`, `xls`, `xlsx`, `ods`.
    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Xls => "xls",
            Self::Xlsx => "xlsx",
            Self::Ods => "ods",
        }
    }

    /// Checks that the options, which declare `declared`, fit a Reader or
    /// Writer of this File Format (spec §6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for another File Format declared.
    pub(crate) fn check_declared(self, declared: Option<Self>) -> Result<()> {
        match declared {
            Some(declared) if declared != self => Err(Error::new(
                ErrorKind::Usage,
                format!("the options declare {declared:?}, not {self:?}"),
            )),
            _ => Ok(()),
        }
    }
}
