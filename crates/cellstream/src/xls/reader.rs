//! Streaming Read of xls: the Globals Substream and the choice of a Sheet
//! ([MS-XLS] 2.1.7.20.3; spec §9.2).

use std::fmt;
use std::io::{Read, Seek};

use super::container::{BOF, WORKSHEET, WorkbookStream, open_workbook_stream, read_bof};
use super::record::kind;
use super::records::{Records, broken};
use super::string_table::StringTable;
use super::strings::short_xl_unicode_string;
use crate::memory::MemoryBudget;
use crate::reader::{SheetInfo, SheetSelector, SheetVisibility, find_sheet};
use crate::row::RowRef;
use crate::{
    CellRange, ColumnWidths, DocumentProperties, Error, ErrorKind, Location, ReadOptions, Result,
    Style, StyleId,
};

/// The Style of a Cell without format, until the Styles are read (4.27).
static DEFAULT_STYLE: std::sync::LazyLock<Style> = std::sync::LazyLock::new(Style::default);

/// [MS-XLS] 2.4.117 `FilePass`.
const FILE_PASS: u16 = 0x002F;
/// `dt` of [MS-XLS] 2.4.28 `BoundSheet8` for a worksheet or dialog sheet.
const WORKSHEET_OR_DIALOG: u8 = 0x00;
/// The `fDialog` bit of the first byte of [MS-XLS] 2.4.351 `WsBool`.
const DIALOG: u8 = 0x10;
/// Bytes accounted for a Sheet besides its name.
const SHEET_ESTIMATE: usize = 64;

/// Streaming Read of an xls Workbook, one Sheet at a time.
///
/// The rows, the Styles, the column widths, the merged ranges and the
/// Document Properties of xls come in later sub-parts of phase 4: until
/// then they give [`ErrorKind::UnsupportedFormat`], and every Style is the
/// default.
pub struct Reader<R> {
    stream: WorkbookStream<R>,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the rows use it from sub-part 4.28")
    )]
    budget: MemoryBudget,
    /// The Shared Strings Table, loaded at the first string asked.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the rows use it from sub-part 4.28")
    )]
    strings: StringTable,
    sheets: Vec<SheetInfo>,
    /// The stream position of the BOF of each Sheet.
    positions: Vec<u64>,
    /// The Workbook uses the 1904 date system ([MS-XLS] 2.4.77).
    date1904: bool,
    /// The Sheet chosen with `select_sheet`.
    selected: Option<usize>,
    /// The error that made the Reader unusable (spec §8.2).
    poisoned: Option<Error>,
}

impl<R> fmt::Debug for Reader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader")
            .field("sheets", &self.sheets)
            .field("date1904", &self.date1904)
            .field("selected", &self.selected)
            .field("poisoned", &self.poisoned.is_some())
            .finish_non_exhaustive()
    }
}

impl<R> Reader<R> {
    /// The Style `id` of a Cell: the default until the Styles of xls are
    /// read.
    pub fn style(&self, id: StyleId) -> &Style {
        let _ = id;
        &DEFAULT_STYLE
    }
}

/// What `open` takes from the Globals Substream.
struct Globals {
    sheets: Vec<BoundSheet>,
    date1904: bool,
    /// The stream position of the SST record.
    strings: Option<u64>,
}

/// A Sheet of `BoundSheet8`: name, visibility, position and type.
struct BoundSheet {
    name: String,
    visibility: SheetVisibility,
    position: u64,
    worksheet_or_dialog: bool,
}

impl<R: Read + Seek> Reader<R> {
    /// Opens the xls Workbook in `source`: reads the Globals Substream, its
    /// Sheets (worksheets only, also hidden ones) and its date system.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Memory Budget below 1 MiB;
    /// - [`ErrorKind::UnsupportedFormat`] without a Workbook stream, or for
    ///   BIFF5 or earlier;
    /// - [`ErrorKind::Encrypted`] for an encrypted Workbook;
    /// - [`ErrorKind::Corrupt`] for a Compound File or a Globals Substream
    ///   that cannot be read;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the Sheets do not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of xlsx::Reader::open; the rows of 4.28 keep the options"
    )]
    pub fn open(source: R, options: ReadOptions) -> Result<Self> {
        let mut budget = MemoryBudget::new(options.memory_budget)?;
        let mut stream = open_workbook_stream(source)?;
        let Globals {
            sheets: bound,
            date1904,
            strings,
        } = read_globals(&mut stream.records, &mut budget)?;
        let mut sheets = Vec::new();
        let mut positions = Vec::new();
        for sheet in bound {
            // Spec §9.2 (user decision 4.26): a dialog sheet is not a
            // worksheet; only its WsBool tells.
            if !sheet.worksheet_or_dialog || is_dialog(&mut stream.records, sheet.position)? {
                budget.release(sheet.name.len().saturating_add(SHEET_ESTIMATE));
                continue;
            }
            sheets.push(SheetInfo::new(sheet.name, sheet.visibility));
            positions.push(sheet.position);
        }
        Ok(Self {
            stream,
            budget,
            strings: StringTable::new(
                strings,
                options.temp_dir.clone().unwrap_or_else(std::env::temp_dir),
            ),
            sheets,
            positions,
            date1904,
            selected: None,
            poisoned: None,
        })
    }

    /// The Sheets of the Workbook in their order: the worksheets only, also
    /// hidden ones (spec §9.0).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Reader.
    pub fn sheets(&mut self) -> Result<&[SheetInfo]> {
        self.check_poisoned()?;
        Ok(&self.sheets)
    }

    /// Chooses the Sheet to read, by its 0-based index among
    /// [`sheets`](Self::sheets) or by its name: the exact name wins, then
    /// the first name equal regardless of case (spec §6).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for no such Sheet, or if an earlier error
    ///   poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] if the Sheet does not start with the BOF of
    ///   a worksheet;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<()> {
        self.check_poisoned()?;
        let index = find_sheet(&self.sheets, sheet.into())?;
        self.selected = None;
        let opened = self.open_sheet(index);
        match &opened {
            Ok(()) => self.selected = Some(index),
            Err(error) if error.poisons() => self.poisoned = Some(error.share()),
            Err(_) => {}
        }
        opened
    }

    fn open_sheet(&mut self, index: usize) -> Result<()> {
        let name = self.sheets.get(index).map_or("", SheetInfo::name);
        let at = Location::default().with_sheet(name);
        let position = self.positions.get(index).copied().unwrap_or(u64::MAX);
        let records = &mut self.stream.records;
        let started = records.seek(position).and_then(|()| {
            let record = records.next()?;
            read_bof(records, record)
        });
        match started {
            Ok(Some(WORKSHEET)) => Ok(()),
            Ok(_) => Err(
                broken("the Sheet does not start with the BOF of a worksheet").with_location(at),
            ),
            Err(error) => Err(error.with_location(at)),
        }
    }

    /// The next row of the selected Sheet.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    ///   error poisoned the Reader;
    /// - [`ErrorKind::UnsupportedFormat`] until the rows of xls are read
    ///   (phase 4, 4.28).
    pub fn next_row(&mut self) -> Result<Option<RowRef<'_>>> {
        self.check_selected()?;
        Err(not_yet("the rows"))
    }

    /// The Document Properties of the Workbook.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] if an earlier error poisoned the Reader;
    /// - [`ErrorKind::UnsupportedFormat`] until they are read (4.30).
    pub fn properties(&mut self) -> Result<DocumentProperties> {
        self.check_poisoned()?;
        Err(not_yet("the Document Properties"))
    }

    /// The explicit column widths of the selected Sheet.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    ///   error poisoned the Reader;
    /// - [`ErrorKind::UnsupportedFormat`] until they are read (4.29).
    pub fn column_widths(&mut self) -> Result<ColumnWidths> {
        self.check_selected()?;
        Err(not_yet("the column widths"))
    }

    /// The merged ranges of the selected Sheet.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    ///   error poisoned the Reader;
    /// - [`ErrorKind::UnsupportedFormat`] until they are read (4.29).
    pub fn merged_ranges(&mut self) -> Result<&[CellRange]> {
        self.check_selected()?;
        Err(not_yet("the merged ranges"))
    }

    /// The string at `index` of the Shared Strings Table, loaded the first
    /// time (spec §9.2, §10.2), for a `LabelSst` Cell.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for an index past the table, a missing table
    /// or one that cannot be read; [`ErrorKind::MemoryBudgetExceeded`] if a
    /// string does not fit; [`ErrorKind::Io`] if reading fails.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the LabelSst Cells use it from sub-part 4.28")
    )]
    pub(crate) fn shared_string(&mut self, index: u32) -> Result<String> {
        self.strings
            .get(index, &mut self.stream.records, &mut self.budget)
            .map(std::borrow::Cow::into_owned)
    }

    fn check_selected(&self) -> Result<()> {
        self.check_poisoned()?;
        if self.selected.is_none() {
            return Err(Error::new(
                ErrorKind::Usage,
                "the Sheet must be chosen with select_sheet first",
            ));
        }
        Ok(())
    }

    fn check_poisoned(&self) -> Result<()> {
        match &self.poisoned {
            Some(error) => Err(error.poisoned_by()),
            None => Ok(()),
        }
    }
}

/// The error for what the reader of xls does not read yet.
fn not_yet(what: &str) -> Error {
    Error::new(
        ErrorKind::UnsupportedFormat,
        format!("reading {what} of xls is not available yet"),
    )
}

/// The Sheets of `BoundSheet8`, the date system and where the SST is, from
/// the Globals Substream up to its EOF ([MS-XLS] 2.1.7.20.3).
///
/// # Errors
///
/// [`ErrorKind::Encrypted`] with a `FilePass` (spec §9.2);
/// [`ErrorKind::Corrupt`] for a Sheet without name, a `Date1904` other than
/// 0 or 1, or a substream without EOF; [`ErrorKind::MemoryBudgetExceeded`]
/// if the Sheets do not fit; [`ErrorKind::Io`] if reading fails.
fn read_globals<R: Read>(records: &mut Records<R>, budget: &mut MemoryBudget) -> Result<Globals> {
    let mut sheets = Vec::new();
    let mut date1904 = false;
    let mut strings = None;
    loop {
        match records.next()? {
            Some(kind::EOF) => {
                return Ok(Globals {
                    sheets,
                    date1904,
                    strings,
                });
            }
            // Spec §10.2: loaded at the first string asked.
            Some(kind::SST) => strings = Some(records.record_start()),
            // Spec §9.2 (user decision 4.25): `FilePass` anywhere in the
            // Globals Substream; the headers of the records stay in clear.
            Some(FILE_PASS) => {
                return Err(Error::new(
                    ErrorKind::Encrypted,
                    "the xls is encrypted: reading it needs the password",
                ));
            }
            Some(kind::BOUND_SHEET8) => {
                let mut head = [0; 6];
                records.read(&mut head)?;
                let name = short_xl_unicode_string(records)?;
                if name.is_empty() {
                    return Err(broken("a Sheet has no name"));
                }
                budget.reserve(name.len().saturating_add(SHEET_ESTIMATE))?;
                // Spec §9.1, §9.2: an unknown state is visible.
                let visibility = match head[4] & 0x03 {
                    1 => SheetVisibility::Hidden,
                    2 => SheetVisibility::VeryHidden,
                    _ => SheetVisibility::Visible,
                };
                sheets.push(BoundSheet {
                    name,
                    visibility,
                    position: u64::from(u32::from_le_bytes([head[0], head[1], head[2], head[3]])),
                    worksheet_or_dialog: head[5] == WORKSHEET_OR_DIALOG,
                });
            }
            Some(kind::DATE_1904) => {
                let mut value = [0; 2];
                records.read(&mut value)?;
                date1904 = match u16::from_le_bytes(value) {
                    0 => false,
                    1 => true,
                    other => {
                        return Err(broken(&format!("Date1904 is {other}, neither 0 nor 1")));
                    }
                };
            }
            Some(_) => {}
            None => return Err(broken("the Globals Substream has no EOF")),
        }
    }
}

/// Whether the substream at `position` is a dialog sheet: its `WsBool` has
/// `fDialog` ([MS-XLS] 2.4.28, 2.4.351). A substream whose start cannot be
/// read is not a dialog sheet: choosing it gives the error.
///
/// # Errors
///
/// [`ErrorKind::Io`] if reading fails.
fn is_dialog<R: Read + Seek>(records: &mut Records<R>, position: u64) -> Result<bool> {
    let read = (|| -> Result<bool> {
        records.seek(position)?;
        let record = records.next()?;
        if read_bof(records, record)? != Some(WORKSHEET) {
            return Ok(false);
        }
        loop {
            match records.next()? {
                Some(kind::WS_BOOL) => {
                    let mut flags = [0; 2];
                    records.read(&mut flags)?;
                    return Ok(flags[0] & DIALOG != 0);
                }
                Some(kind::EOF | BOF) | None => return Ok(false),
                Some(_) => {}
            }
        }
    })();
    match read {
        Err(error) if error.kind() == ErrorKind::Io => Err(error),
        Err(_) => Ok(false),
        Ok(dialog) => Ok(dialog),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs::File;
    use std::io::{Cursor, Write};

    use super::*;

    fn fixture(name: &str) -> File {
        File::open(format!(
            "{}/tests/files/excel/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap()
    }

    // Spec §9.2, §10.2 (4.26c): the Shared Strings Table loads at the first
    // string asked, after a Sheet is chosen, across its Continue records
    // (`sst-rich-continue.xls`: 300 rich strings whose runs the Continue
    // records split, 200 strings beyond ASCII); an index past it is broken.
    #[test]
    fn the_shared_strings_of_excel_are_read() {
        let mut reader =
            Reader::open(fixture("sst-rich-continue.xls"), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let filler = "abcdefghij".repeat(12);
        let mut expected: HashSet<String> = (1..=300)
            .map(|r| format!("r{r:04} {filler}").chars().take(120).collect())
            .collect();
        expected.extend((1..=200).map(|r| format!("東京{r}")));
        let read: HashSet<String> = (0..500)
            .map(|index| reader.shared_string(index).unwrap())
            .collect();
        assert_eq!(read, expected);
        let error = reader.shared_string(500).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        reader.select_sheet(0).unwrap();
    }

    // Spec §9.2, §10.2: `excel-07-sst-continue.xls` (phase 1 checklist,
    // resaved by Excel desktop) holds 5,000 long strings that the Continue
    // records split inside their characters; with the smallest Memory
    // Budget the table spills to disk.
    #[test]
    fn long_shared_strings_cross_continue_records_and_spill() {
        let expected: HashSet<String> = (0..5000_usize)
            .map(|row| {
                let piece = if row % 2 == 0 { "€" } else { "e" };
                format!("row {:05} {}", row + 1, piece.repeat(row % 40 * 100 + 1))
            })
            .collect();
        for budget in [None, Some(MemoryBudget::MIN)] {
            let mut options = ReadOptions::default();
            if let Some(budget) = budget {
                options = options.memory_budget(budget);
            }
            let mut reader = Reader::open(fixture("excel-07-sst-continue.xls"), options).unwrap();
            let read: HashSet<String> = (0..5000)
                .map(|index| reader.shared_string(index).unwrap())
                .collect();
            assert_eq!(read, expected);
            assert!(reader.shared_string(5000).is_err());
        }
    }

    // Spec §9.1, §9.2: a Workbook without a Shared Strings Table has no
    // string at any index.
    #[test]
    fn without_a_shared_strings_table_there_is_no_string() {
        let mut bytes = Vec::new();
        for (kind, data) in [(0x0809_u16, &[0x00, 0x06, 0x05, 0x00][..]), (0x000A, &[])] {
            bytes.extend(kind.to_le_bytes());
            bytes.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
            bytes.extend(data);
        }
        let mut cfb = ::cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        cfb.create_stream("/Workbook")
            .unwrap()
            .write_all(&bytes)
            .unwrap();
        let mut file = cfb.into_inner();
        file.set_position(0);
        let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
        let error = reader.shared_string(0).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }
}
