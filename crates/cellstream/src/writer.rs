//! The facade of the Streaming Write over every File Format.

use std::fs::File;
use std::io::Write;
use std::path::Path;

use crate::output::SiblingFile;
use crate::{
    CellInput, CellRange, Error, ErrorKind, Format, Result, SheetOptions, Style, StyleId,
    WriteOptions, csv, ods, xls, xlsx,
};

/// Streaming Write of a Workbook in any File Format.
///
/// One Sheet is open at a time: [`start_sheet`](Self::start_sheet) closes
/// the previous one. Rows come in strictly increasing order. Calling
/// [`finish`](Self::finish) is mandatory: dropping the Writer without it
/// discards the work, temporary files included.
///
/// A Writer belongs to the process that created it: used by the child of a
/// `fork` it gives [`ErrorKind::Io`], at a later row or at
/// [`finish`](Self::finish), and the parent can still complete it.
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
    /// An ods Workbook.
    Ods(ods::Writer<W>),
}

impl<W: Write> Writer<W> {
    /// A Writer of a Workbook in `format` to `sink`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if `options` declare another
    /// File Format, or for csv with invalid [`CsvOptions`](crate::CsvOptions);
    /// the errors of the Writer of `format`.
    pub fn create(sink: W, format: Format, options: WriteOptions) -> Result<Self> {
        format.check_declared(options.common.format)?;
        match format {
            Format::Csv => csv::Writer::create(sink, options).map(Self::Csv),
            Format::Xls => xls::Writer::create(sink, options).map(Self::Xls),
            Format::Xlsx => xlsx::Writer::create(sink, options).map(Self::Xlsx),
            Format::Ods => ods::Writer::create(sink, options).map(Self::Ods),
        }
    }

    /// The File Format of the Workbook.
    pub(crate) fn format(&self) -> Format {
        match self {
            Self::Csv(_) => Format::Csv,
            Self::Xls(_) => Format::Xls,
            Self::Xlsx(_) => Format::Xlsx,
            Self::Ods(_) => Format::Ods,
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
            Self::Ods(writer) => writer.add_style(style),
        }
    }

    /// Starts a new Sheet, closing the previous one, with its
    /// [`SheetOptions`]: the widths of its columns in characters, alone as
    /// `&[(0, 20.0)]`, and the width of the others.
    ///
    /// # Errors
    ///
    /// See the Writer of each File Format, for example
    /// [`xls::Writer::start_sheet`].
    pub fn start_sheet<'a>(
        &mut self,
        name: &str,
        options: impl Into<SheetOptions<'a>>,
    ) -> Result<()> {
        match self {
            Self::Csv(writer) => writer.start_sheet(name, options),
            Self::Xls(writer) => writer.start_sheet(name, options),
            Self::Xlsx(writer) => writer.start_sheet(name, options),
            Self::Ods(writer) => writer.start_sheet(name, options),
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
            Self::Ods(writer) => writer.merge_cells(range),
        }
    }

    /// Writes row `row` (0-based) with its Cells, in strictly increasing
    /// columns; `row_style` applies to the Cells without a Style.
    ///
    /// An empty String is written as [`Value::Empty`](crate::Value::Empty)
    /// is, and reads back as Empty: in xlsx and xls Excel would keep it as a
    /// Cell that looks empty but is not (`ISBLANK` gives FALSE), and an empty
    /// String often comes from a database or a csv for no value. As the
    /// Cached Result of a Formula it stays an empty String, except in a csv.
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
            Self::Ods(writer) => writer.add_row(row, cells, row_style),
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
            Self::Ods(writer) => writer.finish(),
        }
    }
}

/// A Writer to the file at `path`, in the File Format of its extension
/// (`.csv`, `.xls`, `.xlsx`, `.ods`, in any case) or of
/// [`WriteOptions::format`].
///
/// The Workbook goes to a hidden sibling file in the same directory,
/// renamed over `path` at [`Writer::finish`]: `path` never holds a partial
/// file, and an existing file stays intact if anything fails. On Unix a
/// replaced file keeps its permission bits, not its owner, group or ACL. A
/// symbolic link is replaced itself, with the permission bits of its target.
///
/// # Errors
///
/// [`ErrorKind::Usage`] for an extension that names no File Format, without
/// [`WriteOptions::format`], or for csv with invalid
/// [`CsvOptions`](crate::CsvOptions); [`ErrorKind::Io`] if the sibling file
/// cannot be created, or the permissions of the existing file cannot be read
/// or given to it.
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
    let format = match options.common.format {
        Some(format) => format,
        None => Format::from_path(path).ok_or_else(|| {
            Error::new(
                ErrorKind::Usage,
                format!(
                    "the extension of '{}' names no File Format: declare it with WriteOptions::format",
                    path.display()
                ),
            )
        })?,
    };
    // The csv options are checked before creating anything.
    let encoding = match format {
        Format::Csv => Some(options.common.csv.write_encoding()?),
        _ => None,
    };
    let (file, pending) = SiblingFile::create(path)?.split();
    let rename = Box::new(move |file: &File| pending.persist(file));
    Ok(match (format, encoding) {
        (Format::Csv, Some(encoding)) => {
            Writer::Csv(csv::Writer::create_in(file, &options, encoding)?.with_rename(rename))
        }
        (Format::Xls, _) => Writer::Xls(xls::Writer::create(file, options)?.with_rename(rename)),
        (Format::Ods, _) => Writer::Ods(ods::Writer::create(file, options)?.with_rename(rename)),
        (Format::Xlsx, _) => Writer::Xlsx(xlsx::Writer::create(file, options)?.with_rename(rename)),
        (Format::Csv, None) => unreachable!("the encoding of a csv is read above"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::tests::in_a_child;

    #[test]
    fn formats_from_extensions() {
        assert_eq!(Format::from_path("a/b.XLS"), Some(Format::Xls));
        assert_eq!(Format::from_path("b.ods"), Some(Format::Ods));
        assert_eq!(Format::from_path("b.Csv"), Some(Format::Csv));
        assert_eq!(Format::from_path("b.xlsx"), Some(Format::Xlsx));
        for path in ["b.txt", "b", "b.xls.bak"] {
            assert_eq!(Format::from_path(path), None, "{path}");
            assert_eq!(
                create_path(path, WriteOptions::default())
                    .err()
                    .map(|e| e.kind()),
                Some(ErrorKind::Usage)
            );
        }
    }

    /// Writes `rows` of a String and a Number, from row `first`.
    fn add_rows(writer: &mut Writer<File>, first: u32, rows: u32) -> Result<()> {
        for row in first..first + rows {
            let text = format!("text {row}");
            let cells = [
                (0, CellInput::new(text.as_str())),
                (1, CellInput::new(f64::from(row))),
            ];
            writer.add_row(row, cells, None)?;
        }
        Ok(())
    }

    /// A Writer in `dir` with `rows` rows, in the File Format of `extension`.
    fn started(dir: &Path, extension: &str, rows: u32) -> Writer<File> {
        let path = dir.join(format!("out.{extension}"));
        let mut writer = create_path(path, WriteOptions::default()).unwrap();
        writer.start_sheet("S", &[]).unwrap();
        add_rows(&mut writer, 0, rows).unwrap();
        writer
    }

    /// The names and the bytes of the files in `dir`.
    fn files(dir: &Path) -> Vec<(String, Vec<u8>)> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let name = entry.file_name().to_string_lossy().into_owned();
                (name, std::fs::read(entry.path()).unwrap())
            })
            .collect()
    }

    /// A few rows, all in the buffers, and enough for the thread of deflate.
    const ROWS: [u32; 2] = [3, 20_000];
    const EXTENSIONS: [&str; 4] = ["csv", "xls", "xlsx", "ods"];

    fn assert_other_process(error: &Error, case: &str) {
        assert_eq!(error.kind(), ErrorKind::Io, "{case}: {error}");
        let message = error.to_string();
        for part in ["the process that created it", "in the child process"] {
            assert!(message.contains(part), "{case}: {message}");
        }
    }

    // Spec §6 (#563): the child of a `fork` cannot complete the Writer of its
    // parent, however short, and the error says why.
    #[test]
    fn a_child_process_cannot_finish() {
        for extension in EXTENSIONS {
            for rows in ROWS {
                let dir = tempfile::tempdir().unwrap();
                let writer = started(dir.path(), extension, rows);
                let before = files(dir.path());
                let error = in_a_child(|| writer.finish()).unwrap_err();
                assert_other_process(&error, &format!("{extension}, {rows}"));
                // The sibling file is of the parent, which completes it.
                assert!(files(dir.path()) == before, "{extension}, {rows}");
            }
        }
    }

    // Spec §6 (#563): nor can it write on: the error comes at one of the
    // writes, not of each row, and nothing reaches the file of the parent.
    #[test]
    fn a_child_process_cannot_write_on() {
        for extension in EXTENSIONS {
            for rows in ROWS {
                let dir = tempfile::tempdir().unwrap();
                let mut writer = started(dir.path(), extension, rows);
                let before = files(dir.path());
                let written = in_a_child(|| {
                    let written = add_rows(&mut writer, rows, 60_000);
                    drop(writer);
                    written
                });
                assert_other_process(&written.unwrap_err(), &format!("{extension}, {rows}"));
                assert!(files(dir.path()) == before, "{extension}, {rows}");
            }
        }
    }

    // Spec §10.4 (#563): the child that ends drops its copy of the Writer,
    // which leaves the file of the parent as it is.
    #[test]
    fn a_child_process_that_ends_leaves_the_file_to_its_parent() {
        for extension in EXTENSIONS {
            for rows in ROWS {
                let dir = tempfile::tempdir().unwrap();
                let writer = started(dir.path(), extension, rows);
                let before = files(dir.path());
                in_a_child(|| drop(writer));
                assert!(files(dir.path()) == before, "{extension}, {rows}");
            }
        }
    }
}
