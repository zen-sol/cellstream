//! The facade of the Streaming Write over every File Format.

use std::fs::File;
use std::io::Write;
use std::path::Path;

use crate::output::SiblingFile;
use crate::{
    CellInput, CellRange, Error, ErrorKind, Format, Result, Style, StyleId, WriteOptions, csv, xls,
    xlsx,
};

/// Streaming Write of a Workbook in any File Format.
///
/// One Sheet is open at a time: [`start_sheet`](Self::start_sheet) closes
/// the previous one. Rows come in strictly increasing order. Calling
/// [`finish`](Self::finish) is mandatory: dropping the Writer without it
/// discards the work, temporary files included.
///
/// # Examples
///
/// ```
/// use cellstream::{CellInput, Format, WriteOptions, Writer};
///
/// let mut writer = Writer::create(Vec::new(), Format::Xls, WriteOptions::default())?;
/// let bold = writer.add_style({
///     let mut style = cellstream::Style::default();
///     style.font.bold = Some(true);
///     style
/// })?;
/// writer.start_sheet("Report", &[])?;
/// writer.add_row(0, [(0, CellInput::new("Name")), (1, CellInput::new("Total"))], Some(bold))?;
/// writer.add_row(1, [(0, CellInput::new("A")), (1, CellInput::new(3.5))], None)?;
/// let bytes = writer.finish()?;
/// assert!(!bytes.is_empty());
/// # Ok::<(), cellstream::Error>(())
/// ```
#[non_exhaustive]
#[derive(Debug)]
pub enum Writer<W: Write> {
    /// A csv.
    Csv(csv::Writer<W>),
    /// An xls Workbook.
    Xls(xls::Writer<W>),
    /// An xlsx Workbook.
    Xlsx(xlsx::Writer<W>),
}

impl<W: Write> Writer<W> {
    /// A Writer of a Workbook in `format` to `sink`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for a File Format whose writer is not
    /// implemented yet; [`ErrorKind::Usage`] if `options` declare another
    /// File Format, or for csv with invalid [`CsvOptions`](crate::CsvOptions);
    /// the errors of the Writer of `format`.
    pub fn create(sink: W, format: Format, options: WriteOptions) -> Result<Self> {
        if let Some(declared) = options.format
            && declared != format
        {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("the options declare {declared:?}, but the format is {format:?}"),
            ));
        }
        match format {
            Format::Csv => csv::Writer::create(sink, options).map(Self::Csv),
            Format::Xls => xls::Writer::create(sink, options).map(Self::Xls),
            Format::Xlsx => xlsx::Writer::create(sink, options).map(Self::Xlsx),
            other => Err(not_implemented(other)),
        }
    }

    /// Registers `style` and returns its id; equal Styles share one id.
    ///
    /// # Errors
    ///
    /// See the Writer of each File Format, for example
    /// [`xls::Writer::add_style`].
    pub fn add_style(&mut self, style: Style) -> Result<StyleId> {
        match self {
            Self::Csv(writer) => writer.add_style(style),
            Self::Xls(writer) => writer.add_style(style),
            Self::Xlsx(writer) => writer.add_style(style),
        }
    }

    /// Starts a new Sheet, closing the previous one, with the widths of its
    /// columns in characters.
    ///
    /// # Errors
    ///
    /// See the Writer of each File Format, for example
    /// [`xls::Writer::start_sheet`].
    pub fn start_sheet(&mut self, name: &str, column_widths: &[(u16, f64)]) -> Result<()> {
        match self {
            Self::Csv(writer) => writer.start_sheet(name, column_widths),
            Self::Xls(writer) => writer.start_sheet(name, column_widths),
            Self::Xlsx(writer) => writer.start_sheet(name, column_widths),
        }
    }

    /// Merges the Cells of `range`, before the first row of the range.
    ///
    /// # Errors
    ///
    /// See the Writer of each File Format, for example
    /// [`xls::Writer::merge_cells`].
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()> {
        match self {
            Self::Csv(writer) => writer.merge_cells(range),
            Self::Xls(writer) => writer.merge_cells(range),
            Self::Xlsx(writer) => writer.merge_cells(range),
        }
    }

    /// Writes row `row` (0-based) with its Cells, in strictly increasing
    /// columns; `row_style` applies to the Cells without a Style.
    ///
    /// # Errors
    ///
    /// See the Writer of each File Format, for example
    /// [`xls::Writer::add_row`].
    pub fn add_row<'a>(
        &mut self,
        row: u32,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
        row_style: Option<StyleId>,
    ) -> Result<()> {
        match self {
            Self::Csv(writer) => writer.add_row(row, cells, row_style),
            Self::Xls(writer) => writer.add_row(row, cells, row_style),
            Self::Xlsx(writer) => writer.add_row(row, cells, row_style),
        }
    }

    /// Completes the Workbook and returns the sink.
    ///
    /// # Errors
    ///
    /// See the Writer of each File Format, for example
    /// [`xls::Writer::finish`].
    pub fn finish(self) -> Result<W> {
        match self {
            Self::Csv(writer) => writer.finish(),
            Self::Xls(writer) => writer.finish(),
            Self::Xlsx(writer) => writer.finish(),
        }
    }
}

/// A Writer to the file at `path`, in the File Format of its extension
/// (`.csv`, `.xls`, `.xlsx`, `.ods`, in any case) or of
/// [`WriteOptions::format`].
///
/// The Workbook goes to a hidden sibling file in the same directory,
/// renamed over `path` at [`Writer::finish`]: `path` never holds a partial
/// file, and an existing file stays intact if anything fails.
///
/// # Errors
///
/// [`ErrorKind::Usage`] for an extension that names no File Format, without
/// [`WriteOptions::format`], or for csv with invalid
/// [`CsvOptions`](crate::CsvOptions); [`ErrorKind::UnsupportedFormat`] for a File
/// Format whose writer is not implemented yet; [`ErrorKind::Io`] if the
/// sibling file cannot be created.
///
/// # Examples
///
/// ```
/// use cellstream::{CellInput, WriteOptions};
///
/// let dir = std::env::temp_dir();
/// let path = dir.join("cellstream-doc-create-path.xls");
/// let mut writer = cellstream::create_path(&path, WriteOptions::default())?;
/// writer.start_sheet("Sheet1", &[])?;
/// writer.add_row(0, [(0, CellInput::new(1.0))], None)?;
/// writer.finish()?;
/// assert!(path.exists());
/// # std::fs::remove_file(path).ok();
/// # Ok::<(), cellstream::Error>(())
/// ```
pub fn create_path(path: impl AsRef<Path>, options: WriteOptions) -> Result<Writer<File>> {
    let path = path.as_ref();
    let format = match options.format {
        Some(format) => format,
        None => format_of(path)?,
    };
    // The csv options are checked before creating anything.
    let encoding = match format {
        Format::Csv => Some(options.csv.validate_write()?),
        _ => None,
    };
    if !matches!(format, Format::Csv | Format::Xls | Format::Xlsx) {
        return Err(not_implemented(format));
    }
    let (file, pending) = SiblingFile::create(path)?.split();
    let rename = Box::new(move |file: &File| pending.persist(file));
    Ok(match (format, encoding) {
        (Format::Csv, Some(encoding)) => {
            Writer::Csv(csv::Writer::create_in(file, &options, encoding)?.with_rename(rename))
        }
        (Format::Xls, _) => Writer::Xls(xls::Writer::create(file, options)?.with_rename(rename)),
        _ => Writer::Xlsx(xlsx::Writer::create(file, options)?.with_rename(rename)),
    })
}

/// The File Format of the extension of `path`, in any case.
fn format_of(path: &Path) -> Result<Format> {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("csv") => Ok(Format::Csv),
        Some("xls") => Ok(Format::Xls),
        Some("xlsx") => Ok(Format::Xlsx),
        Some("ods") => Ok(Format::Ods),
        _ => Err(Error::new(
            ErrorKind::Usage,
            format!(
                "the extension of '{}' names no File Format: declare it with WriteOptions::format",
                path.display()
            ),
        )),
    }
}

fn not_implemented(format: Format) -> Error {
    Error::new(
        ErrorKind::UnsupportedFormat,
        format!("writing {format:?} is not implemented yet"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_from_extensions() {
        assert_eq!(format_of(Path::new("a/b.XLS")).unwrap(), Format::Xls);
        assert_eq!(format_of(Path::new("b.ods")).unwrap(), Format::Ods);
        assert_eq!(format_of(Path::new("b.Csv")).unwrap(), Format::Csv);
        assert_eq!(format_of(Path::new("b.xlsx")).unwrap(), Format::Xlsx);
        for path in ["b.txt", "b", "b.xls.bak"] {
            assert_eq!(
                format_of(Path::new(path)).unwrap_err().kind(),
                ErrorKind::Usage
            );
        }
    }
}
