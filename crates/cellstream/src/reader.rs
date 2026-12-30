//! The facade of Streaming Read: recognising the File Format and opening a
//! Workbook (spec §6, §7.2).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::cfb::{CFB_SIGNATURE, CompoundFile};
use crate::columns::DigitWidth;
use crate::memory::MemoryBudget;
use crate::sheet_name::same_caseless;
use crate::unread::UnreadCounts;
use crate::zip_source::ZipSource;
use crate::{
    CellRange, DocumentProperties, Error, ErrorKind, Font, Format, PageOrientation, ReadOptions,
    Result, Row, RowRef, Style, StyleId, UnreadContent, csv, ods, xls, xlsx,
};

/// A Workbook open for Streaming Read, one Sheet at a time.
///
/// The File Format is recognised from the content, never from the name:
/// csv must be declared with [`ReadOptions::format`]. The methods need a
/// source with
/// [`Seek`]: a csv without one is read by [`csv::Reader`](crate::csv::Reader).
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{Format, ReadOptions, Reader, Value};
///
/// let options = ReadOptions::default().format(Format::Csv);
/// let mut reader = Reader::open_csv(Cursor::new(b"a,b\r\n1,2\r\n"), options)?;
/// reader.select_sheet(0)?;
/// let row = reader.next_row()?.unwrap();
/// assert_eq!(row.get(1).unwrap().value(), Value::String("b"));
/// # Ok::<(), cellstream::Error>(())
/// ```
#[non_exhaustive]
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "one Reader per Workbook: its size does not matter, a Box would change the variants"
)]
pub enum Reader<R> {
    /// A csv.
    Csv(csv::Reader<R>),
    /// An xlsx Workbook.
    Xlsx(xlsx::Reader<R>),
    /// An xls Workbook.
    Xls(xls::Reader<R>),
    /// An ods Workbook.
    Ods(ods::Reader<R>),
}

impl<R: Read + Seek> Reader<R> {
    /// Opens the Workbook in `source`, recognising its File Format from the
    /// content; csv must be declared in `options`.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, or a declared
    ///   format other than the content;
    /// - [`ErrorKind::UnsupportedFormat`] for content that is not xls, xlsx
    ///   or ods, when csv is not declared;
    /// - [`ErrorKind::Encrypted`] for an encrypted Workbook;
    /// - [`ErrorKind::Corrupt`] for a ZIP or a Compound File that cannot be
    ///   read;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn open(mut source: R, options: ReadOptions) -> Result<Self> {
        let mut budget = MemoryBudget::new(options.common.memory_budget)?;
        if options.common.format == Some(Format::Csv) {
            return Self::open_csv(source, options);
        }
        // Each Reader checks the declared format against its own.
        match detect_format(&mut source, &mut budget)? {
            Format::Xlsx => Ok(Self::Xlsx(xlsx::Reader::open(source, options)?)),
            Format::Xls => Ok(Self::Xls(xls::Reader::open(source, options)?)),
            Format::Ods => Ok(Self::Ods(ods::Reader::open(source, options)?)),
            Format::Csv => unreachable!("csv is never recognised from the content"),
        }
    }

    /// The Sheets of the Workbook in their order, with their visibility
    /// (spec §9.0).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Reader.
    pub fn sheets(&mut self) -> Result<&[SheetInfo]> {
        match self {
            Self::Csv(reader) => reader.sheets(),
            Self::Xlsx(reader) => reader.sheets(),
            Self::Xls(reader) => reader.sheets(),
            Self::Ods(reader) => reader.sheets(),
        }
    }

    /// The 0-based index, among [`sheets`](Self::sheets), of the Sheet that
    /// was open when the Workbook was saved, hidden or of any kind (spec §6);
    /// [`select_sheet`](Self::select_sheet) takes it.
    ///
    /// It is the first Sheet when the file does not say which one, as in
    /// every ods saved by Excel, or names one that is not there.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the name of the Sheet, in an
    ///   ods, does not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use cellstream::{ReadOptions, open_path};
    ///
    /// fn read(path: &str) -> cellstream::Result<()> {
    ///     let mut reader = open_path(path, ReadOptions::default())?;
    ///     let active = reader.active_sheet()?;
    ///     reader.select_sheet(active)?;
    ///     Ok(())
    /// }
    /// # let _ = read;
    /// ```
    pub fn active_sheet(&mut self) -> Result<usize> {
        match self {
            Self::Csv(reader) => reader.active_sheet(),
            Self::Xlsx(reader) => reader.active_sheet(),
            Self::Xls(reader) => reader.active_sheet(),
            Self::Ods(reader) => reader.active_sheet(),
        }
    }

    /// Chooses the Sheet to read, by its 0-based index among
    /// [`sheets`](Self::sheets) or by its name: the exact name wins, then
    /// the first name equal regardless of case (spec §6). Gives the index
    /// of the chosen Sheet.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for no such Sheet, or if an earlier error
    ///   poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] if the part of the Sheet is missing or
    ///   cannot be read;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<usize> {
        match self {
            Self::Csv(reader) => reader.select_sheet(sheet),
            Self::Xlsx(reader) => reader.select_sheet(sheet),
            Self::Xls(reader) => reader.select_sheet(sheet),
            Self::Ods(reader) => reader.select_sheet(sheet),
        }
    }

    /// The name and the size of the Normal font of the file, where it gives
    /// them, as [`WriteOptions`](crate::WriteOptions) holds them.
    pub(crate) fn normal_font(&self) -> Font {
        match self {
            Self::Csv(_) => Font::default(),
            Self::Xlsx(reader) => reader.normal_font(),
            Self::Xls(reader) => reader.normal_font.clone(),
            Self::Ods(reader) => reader.normal_font(),
        }
    }

    /// The next row of the selected Sheet with present Cells (spec §9.0),
    /// lent until the next call; none after the last row.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    ///   error poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] for a broken Sheet, rows or Cells out of
    ///   order or past the grid, or a value that cannot be read;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the row does not fit in the
    ///   Memory Budget;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn next_row(&mut self) -> Result<Option<RowRef<'_>>> {
        match self {
            Self::Csv(reader) => reader.next_row(),
            Self::Xlsx(reader) => reader.next_row(),
            Self::Xls(reader) => reader.next_row(),
            Self::Ods(reader) => reader.next_row(),
        }
    }

    /// The Document Properties of the Workbook (spec §5.6), read the first
    /// time: all `None` without them, and `None` for a field that cannot be
    /// read. A custom property that cannot be read is not there, nor is any
    /// if their own part, in xlsx and xls, is broken.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Corrupt`] for standard properties that are not well
    ///   formed, which does not poison the Reader;
    /// - [`ErrorKind::Usage`] if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if a property does not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn properties(&mut self) -> Result<DocumentProperties> {
        match self {
            Self::Csv(reader) => reader.properties(),
            Self::Xlsx(reader) => reader.properties(),
            Self::Xls(reader) => reader.properties(),
            Self::Ods(reader) => reader.properties(),
        }
    }

    /// What the Workbook holds and cellstream does not read, such as images,
    /// charts and comments, with how many of each (spec §6): only the kinds
    /// that are there, none in a csv.
    ///
    /// It reads the whole file each time, so it costs a good part of a read;
    /// it can be called at any time, and leaves the selected Sheet where it
    /// is.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Corrupt`] if a part to count, such as a drawing, is
    ///   missing or broken, which does not poison the Reader: the rows still
    ///   read;
    /// - [`ErrorKind::Usage`] if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if a part does not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use cellstream::{ReadOptions, open_path};
    ///
    /// fn warn(path: &str) -> cellstream::Result<()> {
    ///     let mut reader = open_path(path, ReadOptions::default())?;
    ///     for (kind, count) in reader.unread_contents()? {
    ///         println!("{path} has {count} {kind:?} that are not imported");
    ///     }
    ///     Ok(())
    /// }
    /// # let _ = warn;
    /// ```
    pub fn unread_contents(&mut self) -> Result<Vec<(UnreadContent, u64)>> {
        match self {
            Self::Csv(reader) => reader.unread_contents(),
            Self::Xlsx(reader) => reader.unread_contents(),
            Self::Xls(reader) => reader.unread_contents(),
            Self::Ods(reader) => reader.unread_contents(),
        }
    }

    /// As [`unread_contents`](Self::unread_contents), with what could be
    /// counted if a part is broken.
    pub(crate) fn count_unread(&mut self) -> Result<UnreadCounts> {
        match self {
            Self::Csv(reader) => reader.unread_contents().map(|_| UnreadCounts::default()),
            Self::Xlsx(reader) => reader.count_unread(),
            Self::Xls(reader) => reader.count_unread(),
            Self::Ods(reader) => reader.count_unread(),
        }
    }

    /// The explicit column widths of the selected Sheet (spec §5.4), at any
    /// time after `select_sheet`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    /// error poisoned the Reader.
    pub fn column_widths(&mut self) -> Result<ColumnWidths> {
        match self {
            Self::Csv(reader) => reader.column_widths(),
            Self::Xlsx(reader) => reader.column_widths(),
            Self::Xls(reader) => reader.column_widths(),
            Self::Ods(reader) => reader.column_widths(),
        }
    }

    /// The merged ranges of the selected Sheet (spec §5.5), after its last
    /// row.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    ///   or if an earlier error poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] for a range that cannot be read or past the
    ///   grid;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the ranges do not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn merged_ranges(&mut self) -> Result<&[CellRange]> {
        match self {
            Self::Csv(reader) => reader.merged_ranges(),
            Self::Xlsx(reader) => reader.merged_ranges(),
            Self::Xls(reader) => reader.merged_ranges(),
            Self::Ods(reader) => reader.merged_ranges(),
        }
    }

    /// The frozen panes of the selected Sheet, after its last row: how many
    /// rows and how many columns stay in view while the others scroll,
    /// `(0, 0)` without them (spec §6).
    ///
    /// They count from the first row and column in view when the file was
    /// saved: 2 rows frozen after scrolling to row 5 are `(2, 0)` too, and
    /// written again they freeze rows 1 and 2. A window split but not frozen
    /// has none, and so does every ods saved by Excel.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    ///   or if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the settings of an ods do not
    ///   fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{Format, ReadOptions, Reader, SheetOptions, WriteOptions, Writer};
    ///
    /// let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default())?;
    /// writer.start_sheet("Prices", SheetOptions::default().frozen_panes(1, 0))?;
    /// let file = writer.finish()?;
    ///
    /// let mut reader = Reader::open(Cursor::new(file), ReadOptions::default())?;
    /// reader.select_sheet("Prices")?;
    /// while reader.next_row()?.is_some() {}
    /// assert_eq!(reader.frozen_panes()?, (1, 0));
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn frozen_panes(&mut self) -> Result<(u32, u16)> {
        match self {
            Self::Csv(reader) => reader.frozen_panes(),
            Self::Xlsx(reader) => reader.frozen_panes(),
            Self::Xls(reader) => reader.frozen_panes(),
            Self::Ods(reader) => reader.frozen_panes(),
        }
    }

    /// How the selected Sheet is printed, after its last row; `None` when
    /// the file does not say it, and programs print it in portrait (spec §6).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    ///   or if an earlier error poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] in xlsx for what follows the rows, as
    ///   [`merged_ranges`](Self::merged_ranges), which reads the same;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the merged ranges of an xlsx
    ///   or the styles of an ods do not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::io::Cursor;
    ///
    /// use cellstream::{
    ///     Format, PageOrientation, ReadOptions, Reader, SheetOptions, WriteOptions, Writer,
    /// };
    ///
    /// let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default())?;
    /// let options = SheetOptions::default().page_orientation(PageOrientation::Landscape);
    /// writer.start_sheet("Prices", options)?;
    /// let file = writer.finish()?;
    ///
    /// let mut reader = Reader::open(Cursor::new(file), ReadOptions::default())?;
    /// reader.select_sheet("Prices")?;
    /// while reader.next_row()?.is_some() {}
    /// assert_eq!(reader.page_orientation()?, Some(PageOrientation::Landscape));
    /// # Ok::<(), cellstream::Error>(())
    /// ```
    pub fn page_orientation(&mut self) -> Result<Option<PageOrientation>> {
        match self {
            Self::Csv(reader) => reader.page_orientation(),
            Self::Xlsx(reader) => reader.page_orientation(),
            Self::Xls(reader) => reader.page_orientation(),
            Self::Ods(reader) => reader.page_orientation(),
        }
    }

    /// The rows of the selected Sheet, owned: slower than
    /// [`next_row`](Self::next_row), without the Empty Cells at the end of a
    /// row and without the rows that have no Value (spec §6, §9.0).
    pub fn rows(&mut self) -> Rows<'_> {
        Rows::new(self)
    }
}

impl<R: Read + Seek> LendRows for Reader<R> {
    fn next_row(&mut self) -> Result<Option<RowRef<'_>>> {
        Reader::next_row(self)
    }
}

/// A reader that lends its rows one at a time, under [`Rows`].
pub(crate) trait LendRows {
    fn next_row(&mut self) -> Result<Option<RowRef<'_>>>;
}

/// The owned rows of the selected Sheet, from [`Reader::rows`]: after an
/// error, the iterator ends.
///
/// # Examples
///
/// ```
/// use std::io::{Read, Seek};
///
/// use cellstream::Reader;
///
/// fn count_rows<R: Read + Seek>(reader: &mut Reader<R>) -> cellstream::Result<usize> {
///     reader.select_sheet(0)?;
///     reader.rows().try_fold(0, |count, row| row.map(|_| count + 1))
/// }
/// # let _ = count_rows::<std::fs::File>;
/// ```
pub struct Rows<'a> {
    reader: &'a mut dyn LendRows,
    done: bool,
}

impl<'a> Rows<'a> {
    /// The owned rows of `reader`.
    pub(crate) fn new(reader: &'a mut dyn LendRows) -> Self {
        Self {
            reader,
            done: false,
        }
    }
}

impl std::fmt::Debug for Rows<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rows")
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

impl Iterator for Rows<'_> {
    type Item = Result<Row>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.done {
            match self.reader.next_row() {
                Ok(Some(row)) => {
                    if let Some(row) = row.to_value_row() {
                        return Some(Ok(row));
                    }
                }
                Ok(None) => self.done = true,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
            }
        }
        None
    }
}

impl<R: Read + Seek> Reader<R> {
    /// Opens the csv in `source`. The methods of the facade need [`Seek`]:
    /// a csv without it is read by [`csv::Reader::open`], with the same
    /// methods.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, invalid
    /// [`CsvOptions`](crate::CsvOptions), or a format other than csv
    /// declared in `options`.
    pub fn open_csv(source: R, options: ReadOptions) -> Result<Self> {
        Ok(Self::Csv(csv::Reader::open(source, options)?))
    }
}

impl<R> Reader<R> {
    /// The File Format of the Workbook.
    pub fn format(&self) -> Format {
        match self {
            Self::Csv(_) => Format::Csv,
            Self::Xlsx(_) => Format::Xlsx,
            Self::Xls(_) => Format::Xls,
            Self::Ods(_) => Format::Ods,
        }
    }

    /// The Style `id` of a Cell, holding only what differs from the default
    /// of the Workbook; the id of a Cell whose Style is not in the file gives
    /// the default (spec §5.3, §8.4).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a [`StyleId`] of another Reader or of a
    /// Writer.
    pub fn style(&self, id: StyleId) -> Result<&Style> {
        match self {
            Self::Csv(reader) => reader.style(id),
            Self::Xlsx(reader) => reader.style(id),
            Self::Xls(reader) => reader.style(id),
            Self::Ods(reader) => reader.style(id),
        }
    }
}

/// Whether the Sheet at `index` of `sheets` has no rows because it is not a
/// [`SheetKind::Worksheet`] (spec §6); `false` for an index out of bounds.
pub(crate) fn without_rows(sheets: &[SheetInfo], index: usize) -> bool {
    sheets
        .get(index)
        .is_some_and(|sheet| sheet.kind() != SheetKind::Worksheet)
}

/// The index of the Sheet that `selector` names among `sheets`: the exact
/// name wins, then the first name equal regardless of case (spec §6).
///
/// # Errors
///
/// [`ErrorKind::Usage`] for no such Sheet.
pub(crate) fn find_sheet(sheets: &[SheetInfo], selector: SheetSelector<'_>) -> Result<usize> {
    let found =
        match selector {
            SheetSelector::Index(index) => (index < sheets.len()).then_some(index),
            SheetSelector::Name(name) => sheets
                .iter()
                .position(|sheet| sheet.name == name)
                .or_else(|| {
                    sheets
                        .iter()
                        .position(|sheet| same_caseless(&sheet.name, name))
                }),
        };
    found.ok_or_else(|| {
        let which = match selector {
            SheetSelector::Index(index) => format!("at index {index}"),
            SheetSelector::Name(name) => format!("named {name:?}"),
        };
        Error::new(
            ErrorKind::Usage,
            format!(
                "the Workbook has no Sheet {which} among its {} Sheets",
                sheets.len()
            ),
        )
    })
}

/// Opens the Workbook at `path`: like [`Reader::open`], or
/// [`Reader::open_csv`] when `options` declares csv.
///
/// # Errors
///
/// As [`Reader::open`], and [`ErrorKind::Io`] if the file cannot be opened.
///
/// # Examples
///
/// ```
/// use cellstream::{ErrorKind, ReadOptions, open_path};
///
/// let error = open_path("missing.xlsx", ReadOptions::default()).unwrap_err();
/// assert_eq!(error.kind(), ErrorKind::Io);
/// ```
pub fn open_path(path: impl AsRef<Path>, options: ReadOptions) -> Result<Reader<File>> {
    let file = open_file(path.as_ref())?;
    if options.common.format == Some(Format::Csv) {
        Reader::open_csv(file, options)
    } else {
        Reader::open(file, options)
    }
}

/// The file at `path`, open for reading.
///
/// # Errors
///
/// [`ErrorKind::Io`], with the path, if it cannot be opened.
pub(crate) fn open_file(path: &Path) -> Result<File> {
    File::open(path)
        .map_err(|source| Error::io(format!("cannot open '{}'", path.display()), source))
}

/// The File Format of `source` from its content (spec §7.2), leaving the
/// source at its start: a Compound File is xls; a ZIP with
/// `[Content_Types].xml` is xlsx, one with `mimetype` is ods.
///
/// # Errors
///
/// [`ErrorKind::UnsupportedFormat`] for anything else,
/// [`ErrorKind::Corrupt`] for a ZIP or a Compound File that cannot be read,
/// [`ErrorKind::Io`] if reading fails.
pub(crate) fn detect_format<R: Read + Seek>(
    source: &mut R,
    budget: &mut MemoryBudget,
) -> Result<Format> {
    let failed = |source| Error::io("cannot read the input", source);
    let start = read_start(source)?;
    let format = if start == CFB_SIGNATURE {
        compound_file_format(source, budget)?
    } else if start.starts_with(b"PK\x03\x04") || start.starts_with(b"PK\x05\x06") {
        zip_format(source, budget)?
    } else {
        None
    };
    source.seek(SeekFrom::Start(0)).map_err(failed)?;
    format.ok_or_else(|| {
        Error::new(
            ErrorKind::UnsupportedFormat,
            "the content is not xls, xlsx or ods; csv must be declared",
        )
    })
}

/// The first bytes of `source`, as many as [`CFB_SIGNATURE`] or fewer if it
/// ends before, leaving it at its start.
///
/// # Errors
///
/// [`ErrorKind::Io`] if reading fails.
pub(crate) fn read_start<R: Read + Seek>(source: &mut R) -> Result<Vec<u8>> {
    let failed = |source| Error::io("cannot read the input", source);
    let mut start = Vec::with_capacity(CFB_SIGNATURE.len());
    source
        .by_ref()
        .take(CFB_SIGNATURE.len() as u64)
        .read_to_end(&mut start)
        .map_err(failed)?;
    source.seek(SeekFrom::Start(0)).map_err(failed)?;
    Ok(start)
}

/// xlsx from a Compound File that encrypts one, xls from any other.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a Compound File that cannot be read,
/// [`ErrorKind::MemoryBudgetExceeded`] if its DIFAT does not fit,
/// [`ErrorKind::Io`] if reading fails.
fn compound_file_format<R: Read + Seek>(
    source: &mut R,
    budget: &mut MemoryBudget,
) -> Result<Option<Format>> {
    let mut compound_file = CompoundFile::open(source, budget)?;
    // [MS-OFFCRYPTO] 2.3.4: an encrypted ECMA-376 document is a Compound
    // File with the stream `\EncryptionInfo` (2.3.4.5, 2.3.4.10).
    let encrypted = compound_file.find_stream(xlsx::INFO_STREAM, budget)?;
    Ok(Some(match encrypted {
        Some(_) => Format::Xlsx,
        None => Format::Xls,
    }))
}

/// xlsx or ods from the names in the central directory of a ZIP, if either.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a ZIP that cannot be read,
/// [`ErrorKind::MemoryBudgetExceeded`] if its central directory does not
/// fit, [`ErrorKind::Io`] if reading fails.
fn zip_format<R: Read + Seek>(source: &mut R, budget: &mut MemoryBudget) -> Result<Option<Format>> {
    // Spec §9.1: the part names match with the tolerances of reading.
    let zip = ZipSource::new(source, budget)?;
    let format = if zip.has("[Content_Types].xml") {
        Some(Format::Xlsx)
    } else if zip.has("mimetype") {
        Some(Format::Ods)
    } else {
        None
    };
    // The Reader of the format reads the central directory again.
    zip.release(budget);
    Ok(format)
}

/// A Sheet of a Workbook open for reading: its name, visibility and kind.
///
/// # Examples
///
/// ```
/// use cellstream::{SheetInfo, SheetVisibility};
///
/// fn visible_names(sheets: &[SheetInfo]) -> Vec<&str> {
///     sheets
///         .iter()
///         .filter(|sheet| sheet.visibility() == SheetVisibility::Visible)
///         .map(SheetInfo::name)
///         .collect()
/// }
/// # let _ = visible_names;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetInfo {
    name: String,
    visibility: SheetVisibility,
    kind: SheetKind,
}

impl SheetInfo {
    /// A worksheet as a reader finds it in the file.
    pub(crate) fn new(name: String, visibility: SheetVisibility) -> Self {
        Self::of_kind(name, visibility, SheetKind::Worksheet)
    }

    /// A Sheet of `kind` as a reader finds it in the file.
    pub(crate) fn of_kind(name: String, visibility: SheetVisibility, kind: SheetKind) -> Self {
        Self {
            name,
            visibility,
            kind,
        }
    }

    /// Gives it the name `name`, for the Editor.
    pub(crate) fn rename(&mut self, name: String) {
        self.name = name;
    }

    /// The kind of the Sheet: only a worksheet has rows (spec §6).
    pub fn kind(&self) -> SheetKind {
        self.kind
    }

    /// The name of the Sheet.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether the Sheet is visible, hidden or very hidden.
    pub fn visibility(&self) -> SheetVisibility {
        self.visibility
    }
}

/// The visibility of a Sheet (spec §9.0), written with
/// [`SheetOptions::visibility`](crate::SheetOptions::visibility).
///
/// # Examples
///
/// ```
/// use cellstream::SheetVisibility;
///
/// assert_ne!(SheetVisibility::Hidden, SheetVisibility::VeryHidden);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SheetVisibility {
    /// Shown.
    #[default]
    Visible,
    /// Hidden; the user can show it again.
    Hidden,
    /// Hidden; only a macro or the file can show it again.
    VeryHidden,
}

/// The kind of a Sheet (spec §6): xls and xlsx have all of them, ods and
/// csv only worksheets. A Sheet that is not a worksheet is selected with no
/// rows, no widths and no merged Cells.
///
/// # Examples
///
/// ```
/// use cellstream::{SheetInfo, SheetKind};
///
/// fn worksheets(sheets: &[SheetInfo]) -> usize {
///     sheets
///         .iter()
///         .filter(|sheet| sheet.kind() == SheetKind::Worksheet)
///         .count()
/// }
/// # let _ = worksheets;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SheetKind {
    /// A grid of Cells.
    Worksheet,
    /// A sheet holding a single chart.
    Chartsheet,
    /// A dialog sheet of Excel 5.
    DialogSheet,
    /// An Excel 4 macro sheet.
    MacroSheet,
    /// A VB module.
    VbModule,
}

/// Which Sheet to read: by 0-based index among the Sheets of the Workbook,
/// or by name (spec §6). A name matches exactly first, then without case.
///
/// # Examples
///
/// ```
/// use cellstream::SheetSelector;
///
/// assert_eq!(SheetSelector::from(0), SheetSelector::Index(0));
/// assert_eq!(SheetSelector::from("Data"), SheetSelector::Name("Data"));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a Sheet is chosen by position or by name, and by nothing else"
)]
pub enum SheetSelector<'a> {
    /// The 0-based position among the Sheets.
    Index(usize),
    /// The name of the Sheet.
    Name(&'a str),
}

impl From<usize> for SheetSelector<'_> {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

impl<'a> From<&'a str> for SheetSelector<'a> {
    fn from(name: &'a str) -> Self {
        Self::Name(name)
    }
}

/// The explicit column widths of a Sheet (spec §5.4), in pixels at 96 DPI
/// and in characters as Excel shows them, computed from the pixels: 0 is a
/// hidden column, and a column without an explicit width has none: it takes
/// the default width of the Sheet, given here too.
///
/// Characters and pixels depend on the digits of the Normal font of the
/// Workbook: 8 px wide in Calibri 12, Aptos Narrow 12, Arial 11 and Verdana
/// 10, and counted as 7 px in every other font.
///
/// # Examples
///
/// ```
/// use cellstream::ColumnWidths;
///
/// fn width_of_a(widths: &ColumnWidths) -> f64 {
///     widths.get(0).or(widths.default_width()).unwrap_or(8.43)
/// }
/// # let _ = width_of_a;
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ColumnWidths {
    /// In increasing columns without overlaps: a range of the file stays
    /// one entry.
    ranges: Vec<WidthRange>,
    /// The pixels of the columns without an explicit width, if they are not
    /// the usual ones of the Normal font.
    default: Option<u16>,
    /// The digits of the Normal font, which give the characters.
    digit: DigitWidth,
}

/// The columns `first` to `last` (0-based) of one width in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WidthRange {
    pub(crate) first: u16,
    pub(crate) last: u16,
    pub(crate) pixels: u16,
}

/// Sorts `ranges` by their first column; the first range that overlaps the
/// one before it, if any (spec §9.1, §9.2).
pub(crate) fn sort_widths(ranges: &mut [WidthRange]) -> Option<WidthRange> {
    ranges.sort_unstable_by_key(|range| range.first);
    ranges
        .windows(2)
        .find(|pair| pair[1].first <= pair[0].last)
        .map(|pair| pair[1])
}

impl ColumnWidths {
    /// The widths of a file whose Normal font has the digits `digit`, in
    /// increasing columns without overlaps, and the default width it gives:
    /// past 255 characters they are 255 (spec §9.1).
    pub(crate) fn from_pixels(
        mut ranges: Vec<WidthRange>,
        default: Option<u16>,
        digit: DigitWidth,
    ) -> Self {
        let most = digit.max_pixels();
        for range in &mut ranges {
            range.pixels = range.pixels.min(most);
        }
        Self {
            ranges,
            default: default
                .map(|pixels| pixels.min(most))
                .filter(|&pixels| pixels != digit.default_pixels()),
            digit,
        }
    }

    /// The default width of the Sheet in characters: the one of the columns
    /// without an explicit width, 0 if they are hidden. `None` when the file
    /// gives none, or gives the 8.43 of Excel.
    pub fn default_width(&self) -> Option<f64> {
        self.default.map(|pixels| self.digit.characters(pixels))
    }

    /// As [`default_width`](Self::default_width), in pixels at 96 DPI;
    /// `None` stands for 64, or for 72 with a Normal font whose digits are 8
    /// px wide: Calibri 12, Aptos Narrow 12, Arial 11, Verdana 10.
    pub fn default_width_pixels(&self) -> Option<u16> {
        self.default
    }

    /// The width of `column` (0-based) in characters, or `None` without an
    /// explicit one.
    pub fn get(&self, column: u16) -> Option<f64> {
        self.get_pixels(column)
            .map(|pixels| self.digit.characters(pixels))
    }

    /// The width of `column` (0-based) in pixels at 96 DPI, or `None`
    /// without an explicit one.
    pub fn get_pixels(&self, column: u16) -> Option<u16> {
        let i = self.ranges.partition_point(|range| range.last < column);
        self.ranges
            .get(i)
            .filter(|range| range.first <= column)
            .map(|range| range.pixels)
    }

    /// Each column with an explicit width and its width in characters, in
    /// increasing columns.
    pub fn iter(&self) -> impl Iterator<Item = (u16, f64)> + '_ {
        self.iter_pixels()
            .map(|(column, pixels)| (column, self.digit.characters(pixels)))
    }

    /// Each column with an explicit width and its width in pixels at 96 DPI,
    /// in increasing columns.
    pub fn iter_pixels(&self) -> impl Iterator<Item = (u16, u16)> + '_ {
        self.ranges
            .iter()
            .flat_map(|range| (range.first..=range.last).map(move |column| (column, range.pixels)))
    }
}

/// The Excel fixture `name` of `tests/files/excel`, for the unit tests.
#[cfg(test)]
pub(crate) fn fixture(name: &str) -> std::fs::File {
    let path = format!("{}/tests/files/excel/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::File::open(path).unwrap()
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read, Write};

    use super::*;
    use crate::ErrorKind;
    use crate::xls::kind;

    /// A package with the entries `names`, each holding `x`.
    fn zip_with(names: &[&str]) -> Cursor<Vec<u8>> {
        let parts: Vec<_> = names.iter().map(|name| (*name, "x")).collect();
        crate::zip_source::tests::zip(&parts)
    }

    fn detect<R: Read + Seek>(source: &mut R) -> Result<Format> {
        detect_format(source, &mut crate::memory::budget())
    }

    // Spec §7.2: the format comes from the content: CFB is xls, a ZIP with
    // `[Content_Types].xml` is xlsx, a ZIP with `mimetype` is ods.
    #[test]
    fn the_format_comes_from_the_content() {
        assert_eq!(
            detect(&mut fixture("excel-01-properties.xls")).unwrap(),
            Format::Xls
        );
        assert_eq!(
            detect(&mut fixture("excel-01-properties.xlsx")).unwrap(),
            Format::Xlsx
        );
        assert_eq!(detect(&mut fixture("styles.ods")).unwrap(), Format::Ods);
        assert_eq!(
            detect(&mut zip_with(&["_rels/.rels", "[Content_Types].xml"])).unwrap(),
            Format::Xlsx
        );
        assert_eq!(
            detect(&mut zip_with(&["mimetype", "content.xml"])).unwrap(),
            Format::Ods
        );
        // Spec §9.1: the part names of the ZIP match with their tolerances,
        // as when the parts are read.
        assert_eq!(
            detect(&mut zip_with(&["/[content_types].XML"])).unwrap(),
            Format::Xlsx
        );
        assert_eq!(
            detect(&mut compound_file_with(&["Workbook"])).unwrap(),
            Format::Xls
        );
    }

    fn compound_file_with(streams: &[&str]) -> Cursor<Vec<u8>> {
        let mut compound_file = ::cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        for name in streams {
            compound_file
                .create_stream(format!("/{name}"))
                .unwrap()
                .write_all(b"x")
                .unwrap();
        }
        let mut file = compound_file.into_inner();
        file.set_position(0);
        file
    }

    // Spec §9.0, [MS-OFFCRYPTO] 2.3.4: an encrypted xlsx is a Compound File
    // with the stream `EncryptionInfo` in its root storage.
    #[test]
    fn an_encrypted_xlsx_is_refused_when_opening() {
        for options in [
            ReadOptions::default(),
            ReadOptions::default().format(Format::Xls),
            ReadOptions::default().format(Format::Xlsx),
        ] {
            let source = compound_file_with(&["EncryptionInfo", "EncryptedPackage"]);
            let error = Reader::open(source, options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Encrypted);
        }
        let format = detect(&mut compound_file_with(&["EncryptionInfo"])).unwrap();
        assert_eq!(format, Format::Xlsx);
    }

    // Spec §9.2, [MS-XLS] 2.4.117: a Workbook with `FilePass` is
    // encrypted (`protection-encrypted.xls`, password `cellstream`).
    #[test]
    fn an_encrypted_xls_is_refused_when_opening() {
        let error =
            Reader::open(fixture("protection-encrypted.xls"), ReadOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Encrypted);
    }

    /// A Compound File with the stream `name` holding records given as
    /// (type, data).
    fn xls_with(name: &str, records: &[(u16, &[u8])]) -> Cursor<Vec<u8>> {
        let mut bytes = Vec::new();
        for (kind, data) in records {
            bytes.extend(kind.to_le_bytes());
            bytes.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
            bytes.extend(*data);
        }
        let mut compound_file = ::cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        compound_file
            .create_stream(format!("/{name}"))
            .unwrap()
            .write_all(&bytes)
            .unwrap();
        let mut file = compound_file.into_inner();
        file.set_position(0);
        file
    }

    // Spec §9.2 (user decisions, 4.25): the Workbook stream, by any of its
    // names, must start with the BOF of a BIFF8 Globals Substream and reach
    // its EOF; BIFF5 and earlier, or a Compound File without the stream,
    // are not supported; `FilePass` anywhere in the Globals is encrypted.
    #[test]
    fn the_workbook_stream_is_biff8() {
        // [MS-XLS] 2.4.21 BOF: BIFF8, a Globals Substream.
        const GLOBALS_BOF: &[u8] = &[0x00, 0x06, 0x05, 0x00, 0, 0, 0, 0];
        // [MS-XLS] 2.4.52 CodePage: 1252.
        const CODE_PAGE: (u16, &[u8]) = (kind::CODE_PAGE, &[0xE4, 0x04]);
        // [MS-XLS] 2.4.117 FilePass: RC4.
        const FILE_PASS: (u16, &[u8]) = (kind::FILE_PASS, &[1, 0]);
        let kind_of = |name: &str, records: &[(u16, &[u8])]| {
            Reader::open(xls_with(name, records), ReadOptions::default())
                .unwrap_err()
                .kind()
        };
        let globals =
            |middle: (u16, &'static [u8])| [(kind::BOF, GLOBALS_BOF), middle, (kind::EOF, &[][..])];
        // Valid, by any name of the stream: a Workbook without Sheets.
        for name in ["Workbook", "WORKBOOK", "Book"] {
            let records = globals(CODE_PAGE);
            let mut reader =
                Reader::open(xls_with(name, &records), ReadOptions::default()).unwrap();
            assert_eq!(reader.sheets().unwrap().len(), 0);
        }
        for (name, records, expected) in [
            (
                "Book",
                &[(kind::BOF, &[0x00, 0x05, 0x05, 0x00][..]), (kind::EOF, &[])][..],
                ErrorKind::UnsupportedFormat,
            ),
            (
                "Book",
                // The BOF of BIFF4, which [MS-XLS] does not describe.
                &[(0x0409, &[0x00, 0x00, 0x10, 0x00][..])],
                ErrorKind::UnsupportedFormat,
            ),
            (
                "WordDocument",
                &globals(CODE_PAGE),
                ErrorKind::UnsupportedFormat,
            ),
            (
                "Workbook",
                &[CODE_PAGE, (kind::EOF, &[])],
                ErrorKind::Corrupt,
            ),
            ("Workbook", &[], ErrorKind::Corrupt),
            (
                "Workbook",
                &[(kind::BOF, &[0x00, 0x06][..]), (kind::EOF, &[])],
                ErrorKind::Corrupt,
            ),
            (
                "Workbook",
                &[(kind::BOF, &[0x00, 0x06, 0x10, 0x00][..]), (kind::EOF, &[])],
                ErrorKind::Corrupt,
            ),
            ("Workbook", &[(kind::BOF, GLOBALS_BOF)], ErrorKind::Corrupt),
            (
                "Workbook",
                &[
                    (kind::BOF, GLOBALS_BOF),
                    (kind::INTERFACE_END, &[]),
                    FILE_PASS,
                    (kind::EOF, &[]),
                ],
                ErrorKind::Encrypted,
            ),
            ("Workbook", &globals(FILE_PASS), ErrorKind::Encrypted),
            (
                "Workbook",
                &[
                    (kind::BOF, GLOBALS_BOF),
                    CODE_PAGE,
                    FILE_PASS,
                    (kind::EOF, &[]),
                ],
                ErrorKind::Encrypted,
            ),
        ] {
            assert_eq!(kind_of(name, records), expected, "{name} {records:?}");
        }
    }

    /// A Sheet of [`xls_book`]: name, `hsState`, `dt`, and the records
    /// after its BOF (none: `lbPlyPos` past the stream).
    type BookSheet<'a> = (&'a str, u8, u8, Option<&'a [(u16, &'a [u8])]>);

    /// An xls whose Globals Substream has `extra` records and one
    /// `BoundSheet8` per Sheet, each Sheet a substream after it.
    fn xls_book(extra: &[(u16, &[u8])], sheets: &[BookSheet<'_>]) -> Cursor<Vec<u8>> {
        // [MS-XLS] 2.4.21 BOF: BIFF8, a Globals Substream.
        const GLOBALS_BOF: [u8; 4] = [0x00, 0x06, 0x05, 0x00];
        let record_len = |data: usize| 4 + data;
        let bound_len = |name: &str| record_len(8 + name.len());
        let mut globals_len = record_len(GLOBALS_BOF.len()) + record_len(0);
        globals_len += extra
            .iter()
            .map(|(_, data)| record_len(data.len()))
            .sum::<usize>();
        globals_len += sheets
            .iter()
            .map(|(name, ..)| bound_len(name))
            .sum::<usize>();
        let mut bodies: Vec<Vec<(u16, Vec<u8>)>> = Vec::new();
        let mut positions = Vec::new();
        let mut at = globals_len;
        for (_, _, _, body) in sheets {
            match body {
                Some(body) => {
                    positions.push(u32::try_from(at).unwrap());
                    let mut records = vec![(kind::BOF, vec![0x00, 0x06, 0x10, 0x00])];
                    records.extend(body.iter().map(|(kind, data)| (*kind, data.to_vec())));
                    records.push((kind::EOF, Vec::new()));
                    at += records
                        .iter()
                        .map(|(_, data)| record_len(data.len()))
                        .sum::<usize>();
                    bodies.push(records);
                }
                None => positions.push(0x00FF_FFFF),
            }
        }
        let mut records: Vec<(u16, Vec<u8>)> = vec![(kind::BOF, GLOBALS_BOF.to_vec())];
        records.extend(extra.iter().map(|(kind, data)| (*kind, data.to_vec())));
        for ((name, state, kind, _), position) in sheets.iter().zip(&positions) {
            let mut data = position.to_le_bytes().to_vec();
            data.extend([*state, *kind, u8::try_from(name.len()).unwrap(), 0]);
            data.extend(name.bytes());
            records.push((kind::BOUND_SHEET8, data));
        }
        records.push((kind::EOF, Vec::new()));
        records.extend(bodies.into_iter().flatten());
        let borrowed: Vec<(u16, &[u8])> = records
            .iter()
            .map(|(kind, data)| (*kind, data.as_slice()))
            .collect();
        xls_with("Workbook", &borrowed)
    }

    // Spec §6, §9.0, §9.2, [MS-XLS] 2.4.28 (user decisions 4.13, 4.26,
    // #738 9.2): every BoundSheet8 with its kind, also hidden ones; a dialog
    // sheet by `fDialog` of its WsBool; an unknown state is visible. One
    // that is not a worksheet selects with no rows, its substream unread.
    #[test]
    fn xls_sheets_have_their_kind() {
        let mut reader = Reader::open(
            xls_book(
                &[(kind::DATE_1904, &[1, 0])],
                &[
                    ("plain", 0, 0, Some(&[(kind::WS_BOOL, &[0x01, 0x04])])),
                    ("chart", 0, 2, Some(&[])),
                    ("dialog", 0, 0, Some(&[(kind::WS_BOOL, &[0x11, 0x04])])),
                    ("macro", 0, 1, Some(&[])),
                    ("hidden", 1, 0, Some(&[])),
                    ("odd state", 3, 0, Some(&[(kind::WS_BOOL, &[0x00, 0x00])])),
                    ("module", 2, 6, None),
                ],
            ),
            ReadOptions::default(),
        )
        .unwrap();
        let sheets: Vec<_> = reader
            .sheets()
            .unwrap()
            .iter()
            .map(|sheet| (sheet.name().to_owned(), sheet.visibility(), sheet.kind()))
            .collect();
        let sheet = |name: &str, visibility, kind| (name.to_owned(), visibility, kind);
        assert_eq!(
            sheets,
            [
                sheet("plain", SheetVisibility::Visible, SheetKind::Worksheet),
                sheet("chart", SheetVisibility::Visible, SheetKind::Chartsheet),
                sheet("dialog", SheetVisibility::Visible, SheetKind::DialogSheet),
                sheet("macro", SheetVisibility::Visible, SheetKind::MacroSheet),
                sheet("hidden", SheetVisibility::Hidden, SheetKind::Worksheet),
                sheet("odd state", SheetVisibility::Visible, SheetKind::Worksheet),
                sheet("module", SheetVisibility::VeryHidden, SheetKind::VbModule),
            ]
        );
        // Spec §6: first a Sheet is chosen; this one has no Cells.
        assert_eq!(reader.next_row().unwrap_err().kind(), ErrorKind::Usage);
        reader.select_sheet("hidden").unwrap();
        assert!(reader.next_row().unwrap().is_none());
        assert_eq!(reader.select_sheet("module").unwrap(), 6);
        assert!(reader.next_row().unwrap().is_none());
        assert_eq!(reader.merged_ranges().unwrap(), []);
    }

    // Spec §8.2, §9.2 (user decisions 4.13, 4.26): a Sheet without name or a
    // Date1904 other than 0 or 1 break the Workbook; a Sheet that does not
    // start with the BOF of a Sheet stays listed, and choosing it gives
    // Corrupt and poisons the Reader.
    #[test]
    fn broken_xls_globals_and_sheets() {
        for (extra, name) in [(&[(kind::DATE_1904, &[2, 0][..])][..], "a"), (&[], "")] {
            let error = Reader::open(
                xls_book(extra, &[(name, 0, 0, Some(&[]))]),
                ReadOptions::default(),
            )
            .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{name:?}");
        }
        let mut reader = Reader::open(
            xls_book(&[], &[("good", 0, 0, Some(&[])), ("lost", 0, 0, None)]),
            ReadOptions::default(),
        )
        .unwrap();
        assert_eq!(reader.sheets().unwrap().len(), 2);
        reader.select_sheet("good").unwrap();
        let error = reader.select_sheet("lost").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().sheet(), Some("lost"));
        assert_eq!(reader.sheets().unwrap_err().kind(), ErrorKind::Usage);
    }

    // Spec §9.2: every xls saved by Excel desktop has a BIFF8 Workbook
    // stream; only the `protection-encrypted*` ones are encrypted.
    #[test]
    fn the_xls_of_excel_pass_the_container() {
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files/excel");
        let mut seen = 0;
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "xls") {
                let result =
                    Reader::open(std::fs::File::open(&path).unwrap(), ReadOptions::default());
                let encrypted = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("protection-encrypted"));
                match result {
                    Ok(mut reader) => {
                        assert!(!encrypted);
                        assert!(!reader.sheets().unwrap().is_empty(), "{}", path.display());
                    }
                    Err(error) => {
                        assert!(encrypted, "{}: {error}", path.display());
                        assert_eq!(error.kind(), ErrorKind::Encrypted);
                    }
                }
                seen += 1;
            }
        }
        assert!(seen > 20);
    }

    // Spec §7.2: a Compound File that cannot be read is a broken file.
    #[test]
    fn a_broken_compound_file_is_corrupt() {
        let mut broken = CFB_SIGNATURE.to_vec();
        broken.extend([0; 600]);
        let error = Reader::open(Cursor::new(broken), ReadOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }

    // Spec §7.2: anything else is not a supported format.
    #[test]
    fn other_content_is_unsupported() {
        for content in [
            &b""[..],
            b"a,b\r\n1,2\r\n",
            b"PK",
            &CFB_SIGNATURE[..4],
            b"%PDF-1.7",
        ] {
            let error = detect(&mut Cursor::new(content.to_vec())).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::UnsupportedFormat, "{content:?}");
        }
        let error = detect(&mut zip_with(&["readme.txt"])).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
        let error = detect(&mut zip_with(&[])).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
    }

    // Spec §8: a ZIP that cannot be read is a broken file.
    #[test]
    fn a_broken_zip_is_corrupt() {
        let mut broken = b"PK\x03\x04".to_vec();
        broken.extend([0; 40]);
        let error = detect(&mut Cursor::new(broken)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }

    // Spec §6: recognising the format leaves the source at its start.
    #[test]
    fn detecting_rewinds_the_source() {
        for mut source in [zip_with(&["[Content_Types].xml"]), zip_with(&["mimetype"])] {
            detect(&mut source).unwrap();
            let mut start = [0; 4];
            source.read_exact(&mut start).unwrap();
            assert_eq!(&start, b"PK\x03\x04");
        }
        let mut file = fixture("excel-01-properties.xls");
        detect(&mut file).unwrap();
        let mut start = [0; 8];
        file.read_exact(&mut start).unwrap();
        assert_eq!(start, CFB_SIGNATURE);
    }

    // Spec §5.4: a column without an explicit width has none; a range of
    // the file covers each of its columns.
    #[test]
    fn column_widths_answer_per_column() {
        let range = |first, last, pixels| WidthRange {
            first,
            last,
            pixels,
        };
        let ranges = vec![
            range(0, 0, 0),
            range(2, 4, 114),
            range(6, 6, 7),
            // Past 255 characters the width stops at 255 (spec §9.1).
            range(16_383, 16_383, 2000),
        ];
        let widths = ColumnWidths::from_pixels(ranges, None, DigitWidth::default());
        assert_eq!(widths.get(0), Some(0.0));
        assert_eq!(widths.get(1), None);
        // Spec §5.4: the characters come from the pixels, (px - 5) / 7 from
        // 12 px, px / 12 below, not rounded: Excel shows 15.57.
        assert_eq!(widths.get(3), Some(109.0 / 7.0));
        assert_eq!(widths.get_pixels(3), Some(114));
        assert_eq!(widths.get(5), None);
        assert_eq!(widths.get(6), Some(7.0 / 12.0));
        assert_eq!(widths.get(16_383), Some(255.0));
        let all: Vec<_> = widths.iter_pixels().collect();
        assert_eq!(
            all,
            [(0, 0), (2, 114), (3, 114), (4, 114), (6, 7), (16_383, 1790)]
        );
        assert_eq!(widths.iter().nth(1), Some((2, 109.0 / 7.0)));
        assert_eq!(ColumnWidths::default().get(0), None);
    }
}
