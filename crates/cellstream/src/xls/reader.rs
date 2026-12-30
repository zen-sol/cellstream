//! Streaming Read of xls: the Globals Substream and the choice of a Sheet
//! ([MS-XLS] 2.1.7.20.3; spec §9.2).

use std::cell::Cell;
use std::fmt;
use std::io::{Read, Seek};
use std::marker::PhantomData;
use std::sync::Arc;

use super::container::{BOF_HEAD, WORKSHEET, WorkbookStream, open_workbook_stream, read_bof};
use super::decrypt::{ENCRYPTION_STREAM, Rc4Key, property_stream};
use super::formula::FormulaContext;
use super::link_table::LinkTable;
use super::record::kind;
use super::records::{Records, broken};
use super::rows::{Context, SheetRows};
use super::string_table::StringTable;
use super::strings::short_xl_unicode_string;
use super::stylesheet::{RunFonts, StyleRecords};
use super::{summary_information, unread};
use crate::cfb::{CompoundFile, StreamReader};
use crate::columns::DigitWidth;
use crate::error::Poison;
use crate::memory::{Charge, MemoryBudget};
use crate::properties::none_if_broken;
use crate::reader::{self, SheetInfo, SheetKind, SheetSelector, SheetVisibility, find_sheet};
use crate::row::{RowBuffer, RowRef};
use crate::serial::{DateKind, DateSystem};
use crate::unread::UnreadCounts;
use crate::{
    CellRange, ColumnWidths, DocumentProperties, Error, ErrorKind, Font, Format, Location,
    PageOrientation, ReadOptions, Result, Style, StyleId, UnreadContent,
};

/// The Style of an id that names no XF (spec §8.4).
static DEFAULT_STYLE: std::sync::LazyLock<Style> = std::sync::LazyLock::new(Style::default);

/// The `fDialog` bit of the first byte of [MS-XLS] 2.4.351 `WsBool`.
const DIALOG: u8 = 0x10;
/// The `hsState` bits of [MS-XLS] 2.4.28 `BoundSheet8` and its hidden and
/// very hidden values.
const HS_STATE: u8 = 0x03;
pub(super) const HS_HIDDEN: u8 = 1;
pub(super) const HS_VERY_HIDDEN: u8 = 2;

/// Streaming Read of an xls Workbook, one Sheet at a time.
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{ReadOptions, SheetVisibility, WriteOptions};
///
/// let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let file = writer.finish()?;
///
/// let mut reader = cellstream::xls::Reader::open(Cursor::new(file), ReadOptions::default())?;
/// let sheets = reader.sheets()?;
/// assert_eq!(sheets[0].name(), "Data");
/// assert_eq!(sheets[0].visibility(), SheetVisibility::Visible);
/// reader.select_sheet("data")?;
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Reader<R> {
    pub(super) stream: WorkbookStream<R>,
    pub(super) budget: MemoryBudget,
    /// The Shared Strings Table, loaded at the first string asked.
    strings: StringTable,
    /// The Styles, one per XF record (spec §5.3).
    pub(super) styles: Vec<Style>,
    /// What the Number Format of each Style makes of a serial (spec §5.1).
    pub(super) date_kinds: Vec<Option<DateKind>>,
    /// The name and the size of the Normal font.
    pub(crate) normal_font: Font,
    /// The Fonts of the runs of the Rich Texts.
    pub(super) run_fonts: RunFonts,
    /// The digits of the Normal font, for the column widths (spec §5.4).
    pub(super) digit: DigitWidth,
    /// Numbers stay Numbers whatever their Number Format (spec §6).
    raw_dates: bool,
    pub(super) sheets: Vec<SheetInfo>,
    /// The index of the active one.
    active: usize,
    /// The stream position of the BOF of each Sheet.
    pub(super) positions: Vec<u64>,
    /// The Workbook uses the 1904 date system ([MS-XLS] 2.4.77).
    pub(super) date1904: bool,
    /// The Sheet chosen with `select_sheet`.
    selected: Option<usize>,
    /// The rows of the selected Sheet.
    rows: Option<SheetRows>,
    /// The buffer of the current row.
    row: RowBuffer,
    /// The Document Properties, once read.
    properties: Option<DocumentProperties>,
    /// The error that made the Reader unusable (spec §8.2).
    poisoned: Poison,
    /// What the Formulas point to (spec §9.2).
    pub(super) formulas: Arc<FormulaContext>,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

impl<R> fmt::Debug for Reader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("xls::Reader")
            .field("sheets", &self.sheets)
            .field("date1904", &self.date1904)
            .field("selected", &self.selected)
            .field("poisoned", &self.poisoned.is_poisoned())
            .finish_non_exhaustive()
    }
}

impl<R> Reader<R> {
    /// The Style `id` of a Cell, holding only what differs from the default
    /// of the Workbook; the id of a Cell whose XF is not in the file gives
    /// the default (spec §5.3, §8.4).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for a [`StyleId`] of another Reader or of a
    /// Writer.
    pub fn style(&self, id: StyleId) -> Result<&Style> {
        self.row.check_owner(id)?;
        let style = id.index().and_then(|index| self.styles.get(index));
        Ok(style.unwrap_or(&DEFAULT_STYLE))
    }
}

/// What `open` takes from the Globals Substream.
struct Globals {
    sheets: Vec<BoundSheet>,
    /// The capacity of `sheets` in the Memory Budget, without the names.
    sheets_charge: Charge,
    /// The index of the active one among `sheets`, maybe past them.
    active: u16,
    date1904: bool,
    /// The stream position of the SST record.
    strings: Option<u64>,
    styles: StyleRecords,
    /// The links of the Formulas to the Sheets (spec §9.2).
    links: LinkTable,
}

/// A Sheet of `BoundSheet8`: name, visibility, position and type.
struct BoundSheet {
    name: String,
    visibility: SheetVisibility,
    position: u64,
    /// `Worksheet` also for a dialog sheet; none for an unknown `dt`.
    kind: Option<SheetKind>,
}

impl<R: Read + Seek> Reader<R> {
    /// Opens the xls Workbook in `source`: reads the Globals Substream, its
    /// Sheets (also hidden ones, each with its kind) and its date system.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, or a format
    ///   other than xls declared in `options`;
    /// - [`ErrorKind::UnsupportedFormat`] without a Workbook stream, or for
    ///   BIFF5 or earlier;
    /// - [`ErrorKind::Encrypted`] for an encrypted Workbook that the password
    ///   in `options` does not open;
    /// - [`ErrorKind::Corrupt`] for a Compound File or a Globals Substream
    ///   that cannot be read, or a worksheet whose records before its
    ///   `WsBool` cannot be read;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the Sheets do not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like xlsx::Reader::open"
    )]
    pub fn open(source: R, options: ReadOptions) -> Result<Self> {
        let mut budget = MemoryBudget::new(options.common.memory_budget)?;
        Format::Xls.check_declared(options.common.format)?;
        let mut stream = open_workbook_stream(source, &mut budget)?;
        let Globals {
            sheets: bound,
            sheets_charge: mut bound_charge,
            active: active_tab,
            date1904,
            strings,
            styles,
            links,
        } = read_globals(&mut stream, options.common.password(), &mut budget)?;
        let temp_dir = options.common.temp_dir(stream.is_encrypted());
        let stylesheet = styles.build(&mut budget)?;
        // Spec §9.2: an XTI counts every BoundSheet8, also charts and
        // macro sheets.
        // The copies live as long as the Reader: they count apart from the
        // BoundSheet8 names, which go to `sheets` or are released below.
        let copies = bound
            .iter()
            .fold(0, |sum: usize, sheet| sum.saturating_add(sheet.name.len()));
        let mut names = Vec::new();
        Charge::default().reserve(&mut names, bound.len(), &mut budget)?;
        budget.reserve(copies)?;
        names.extend(bound.iter().map(|sheet| sheet.name.clone()));
        // Spec §9.2 (user decision 4.26): a dialog sheet is not a
        // worksheet; only its WsBool tells. Each distinct `lbPlyPos` is read
        // once (user decision 8.17f).
        let mut dialogs = Vec::new();
        let mut dialogs_charge = Charge::default();
        dialogs_charge.reserve(&mut dialogs, bound.len(), &mut budget)?;
        dialogs.extend(
            bound
                .iter()
                .filter(|sheet| sheet.kind == Some(SheetKind::Worksheet))
                .map(|sheet| (sheet.position, false)),
        );
        dialogs.sort_unstable();
        dialogs.dedup();
        for (position, dialog) in &mut dialogs {
            *dialog = is_dialog(&mut stream.records, *position)?;
        }
        // The two lists stay with the Reader: their charges are not given
        // back.
        let (mut sheets, mut sheets_charge) = (Vec::new(), Charge::default());
        let (mut positions, mut positions_charge) = (Vec::new(), Charge::default());
        let mut active = 0;
        for (tab, sheet) in bound.into_iter().enumerate() {
            let Some(mut kind) = sheet.kind else {
                budget.release(sheet.name.len());
                continue;
            };
            if tab == usize::from(active_tab) {
                active = sheets.len();
            }
            if kind == SheetKind::Worksheet
                && dialogs.binary_search(&(sheet.position, true)).is_ok()
            {
                kind = SheetKind::DialogSheet;
            }
            sheets_charge.push(
                &mut sheets,
                SheetInfo::of_kind(sheet.name, sheet.visibility, kind),
                &mut budget,
            )?;
            positions_charge.push(&mut positions, sheet.position, &mut budget)?;
        }
        dialogs_charge.clear(&mut budget);
        bound_charge.clear(&mut budget);
        Ok(Self {
            stream,
            budget,
            strings: StringTable::new(strings, temp_dir),
            styles: stylesheet.styles,
            date_kinds: stylesheet.date_kinds,
            digit: DigitWidth::of_font(&stylesheet.normal_font),
            normal_font: stylesheet.normal_font,
            run_fonts: stylesheet.run_fonts,
            raw_dates: options.raw_dates,
            sheets,
            active,
            positions,
            date1904,
            selected: None,
            rows: None,
            row: RowBuffer::default(),
            properties: None,
            poisoned: Poison::default(),
            formulas: Arc::new(FormulaContext::new(names, links)),
            _not_sync: PhantomData,
        })
    }

    /// The Sheets of the Workbook in the order of the tabs, also hidden
    /// ones, each with its kind (spec §6, §9.0).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Reader.
    pub fn sheets(&mut self) -> Result<&[SheetInfo]> {
        self.poisoned.check()?;
        Ok(&self.sheets)
    }

    /// The 0-based index, among [`sheets`](Self::sheets), of the Sheet that
    /// was open when the Workbook was saved, hidden or of any kind; the first
    /// one if the file names none that is there (spec §6, §9.2).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Reader.
    pub fn active_sheet(&mut self) -> Result<usize> {
        self.poisoned.check()?;
        Ok(self.active)
    }

    /// Chooses the Sheet to read, by its 0-based index among
    /// [`sheets`](Self::sheets) or by its name: the exact name wins, then
    /// the first name equal regardless of case (spec §6).
    ///
    /// Cells out of order, which Excel never writes, are sorted here in
    /// temporary files (spec §9.2).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for no such Sheet, or if an earlier error
    ///   poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] if the Sheet does not start with the BOF of
    ///   a Sheet, or its column widths or Cells to sort cannot be read;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the column widths, or a
    ///   Cell to sort, do not fit;
    /// - [`ErrorKind::Io`] if reading the source or sorting fails.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<usize> {
        self.poisoned.check()?;
        let index = find_sheet(&self.sheets, sheet.into())?;
        self.selected = None;
        // Spec §5.2: the masters are those of the current Sheet.
        if let Some(mut previous) = self.rows.take() {
            previous.release(&mut self.budget);
        }
        let opened = self.open_sheet(index);
        if opened.is_ok() {
            self.selected = Some(index);
        }
        self.poisoned.record(opened).map(|()| index)
    }

    fn open_sheet(&mut self, index: usize) -> Result<()> {
        // Spec §6: a Sheet that is not a worksheet has no rows; its
        // substream is not read.
        if reader::without_rows(&self.sheets, index) {
            return Ok(());
        }
        let name = self.sheets.get(index).map_or("", SheetInfo::name);
        let at = Location::default().with_sheet(name);
        let position = self.positions.get(index).copied().unwrap_or(u64::MAX);
        let records = &mut self.stream.records;
        let started = records.seek(position).and_then(|()| {
            let record = records.next()?;
            read_bof(records, record)
        });
        match started {
            Ok(Some(WORKSHEET)) => {}
            Ok(_) => {
                return Err(
                    broken("the Sheet does not start with the BOF of a Sheet").with_location(at)
                );
            }
            Err(error) => return Err(error.with_location(at)),
        }
        // Spec §5.4: the widths come first, read here.
        let mut rows = SheetRows::new(name, Arc::clone(&self.formulas), self.digit);
        if let Err(error) = rows.read_widths(records, self.strings.temp_dir(), &mut self.budget) {
            rows.release(&mut self.budget);
            return Err(error);
        }
        self.rows = Some(rows);
        Ok(())
    }

    /// The next row of the selected Sheet with a present Cell (spec §9.0);
    /// `None` at the end of the Sheet.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    ///   error poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] for a present Cell past the grid, a value
    ///   that cannot be read or a Sheet without EOF;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the row does not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn next_row(&mut self) -> Result<Option<RowRef<'_>>> {
        self.check_selected("next_row")?;
        let Some(rows) = self.rows.as_mut() else {
            return Ok(None);
        };
        let context = Context {
            styles: &self.styles,
            date_kinds: &self.date_kinds,
            run_fonts: &self.run_fonts,
            system: if self.date1904 {
                DateSystem::Base1904
            } else {
                DateSystem::Base1900
            },
            raw_dates: self.raw_dates,
        };
        match rows.next_row(
            &mut self.stream.records,
            &context,
            &mut self.strings,
            &mut self.row,
            &mut self.budget,
        ) {
            Ok(true) => Ok(Some(self.row.as_row_with(rows.masters()))),
            Ok(false) => Ok(None),
            Err(error) => self.poisoned.record(Err(error)),
        }
    }

    /// The Document Properties of the Workbook (spec §5.6), read the first
    /// time from the `SummaryInformation` stream, and the category, the
    /// manager, the company, the status and the custom ones from the
    /// `DocumentSummaryInformation`: none from a stream that is missing, or
    /// from the second if it is broken, and `None` for a field that cannot
    /// be read.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Corrupt`] for a `SummaryInformation` whose structure
    ///   cannot be read, which does not poison the Reader;
    /// - [`ErrorKind::Usage`] if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the stream does not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn properties(&mut self) -> Result<DocumentProperties> {
        self.poisoned.check()?;
        if let Some(properties) = &self.properties {
            return Ok(properties.clone());
        }
        let key = self.stream.property_key();
        let compound_file = self.stream.compound_file_mut();
        match read_properties(compound_file, key.as_ref(), &mut self.budget) {
            Ok(properties) => {
                self.properties = Some(properties.clone());
                Ok(properties)
            }
            Err(error) => {
                // Spec §8.2: Corrupt from properties() does not poison.
                if error.poisons() && error.kind() != ErrorKind::Corrupt {
                    self.poisoned.poison(&error);
                }
                Err(error)
            }
        }
    }

    /// What the Workbook holds and cellstream does not read, with how many of
    /// each, only the kinds that are there; it reads every Sheet, at any
    /// time, and leaves the selected one where it is (spec §6).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Corrupt`] if a record to count or the search of the
    ///   macros is broken, which does not poison the Reader;
    /// - [`ErrorKind::Usage`] if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the search of the macros does
    ///   not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn unread_contents(&mut self) -> Result<Vec<(UnreadContent, u64)>> {
        self.count_unread()?.into_list()
    }

    /// As [`unread_contents`](Self::unread_contents), with what could be
    /// counted if the file is broken.
    pub(crate) fn count_unread(&mut self) -> Result<UnreadCounts> {
        self.poisoned.check()?;
        let counts = unread::count(&mut self.stream, &mut self.budget);
        self.poisoned.record(counts)
    }

    /// The explicit column widths of the selected Sheet (spec §5.4), at any
    /// time after `select_sheet`, which reads them.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    /// error poisoned the Reader.
    pub fn column_widths(&mut self) -> Result<ColumnWidths> {
        self.check_selected("column_widths")?;
        Ok(self
            .rows
            .as_ref()
            .map_or_else(ColumnWidths::default, SheetRows::widths))
    }

    /// The merged ranges of the selected Sheet (spec §5.5), after its last
    /// row: in xls they come after the Cells.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    /// or if an earlier error poisoned the Reader.
    pub fn merged_ranges(&mut self) -> Result<&[CellRange]> {
        self.check_selected("merged_ranges")?;
        match &self.rows {
            Some(rows) if rows.is_done() => Ok(rows.merges()),
            Some(_) => Err(Error::before_last_row("merged_ranges")),
            // Spec §6: a Sheet that is not a worksheet has none.
            None => Ok(&[]),
        }
    }

    /// The frozen panes of the selected Sheet, as rows and columns, after its
    /// last row; `(0, 0)` without them (spec §6, §9.2).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    /// or if an earlier error poisoned the Reader.
    pub fn frozen_panes(&mut self) -> Result<(u32, u16)> {
        self.check_selected("frozen_panes")?;
        match &self.rows {
            Some(rows) if rows.is_done() => Ok(rows.frozen_panes().into()),
            Some(_) => Err(Error::before_last_row("frozen_panes")),
            None => Ok((0, 0)),
        }
    }

    /// The page orientation of the selected Sheet, after its last row;
    /// `None` if the file does not say it (spec §6, §9.2).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    /// or if an earlier error poisoned the Reader.
    pub fn page_orientation(&mut self) -> Result<Option<PageOrientation>> {
        self.check_selected("page_orientation")?;
        match &self.rows {
            Some(rows) if rows.is_done() => Ok(rows.page_orientation()),
            Some(_) => Err(Error::before_last_row("page_orientation")),
            None => Ok(None),
        }
    }

    /// The string at `index` of the Shared Strings Table, loaded the first
    /// time (spec §9.2, §10.2), for a `LabelSst` Cell.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for an index past the table, a missing table
    /// or one that cannot be read; [`ErrorKind::MemoryBudgetExceeded`] if a
    /// string does not fit; [`ErrorKind::Io`] if reading fails.
    #[cfg(test)]
    pub(crate) fn shared_string(&mut self, index: u32) -> Result<String> {
        self.strings
            .get(
                index,
                &mut self.stream.records,
                &self.run_fonts,
                &mut self.budget,
            )
            .map(|(text, _)| text.to_owned())
    }

    /// Where the temporary files go, and whether they are encrypted.
    #[cfg(test)]
    pub(super) fn temp_dir(&self) -> &crate::temp::TempDir {
        self.strings.temp_dir()
    }

    fn check_selected(&self, method: &str) -> Result<()> {
        self.poisoned.check()?;
        if self.selected.is_none() {
            return Err(Error::no_selected_sheet(method));
        }
        Ok(())
    }
}

/// The Document Properties of the `SummaryInformation` and
/// `DocumentSummaryInformation` streams of `compound_file`, all `None`
/// without them (spec §5.6); with a `key` they are inside the `encryption`
/// stream (spec §9.5). Each stream counts in the Memory Budget while it is
/// read.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a `SummaryInformation` whose structure cannot
/// be read: a broken `DocumentSummaryInformation` gives no property;
/// [`ErrorKind::MemoryBudgetExceeded`] if a stream does not fit;
/// [`ErrorKind::Io`] if reading fails.
fn read_properties<R: Read + Seek>(
    compound_file: &mut CompoundFile<R>,
    key: Option<&Rc4Key>,
    budget: &mut MemoryBudget,
) -> Result<DocumentProperties> {
    let summary = read_property_stream(
        compound_file,
        summary_information::STREAM_NAME,
        key,
        budget,
        |bytes, _| summary_information::decode(bytes),
    )?;
    let document = none_if_broken(read_property_stream(
        compound_file,
        summary_information::DOCUMENT_STREAM_NAME,
        key,
        budget,
        summary_information::decode_document,
    ))?;
    Ok(DocumentProperties {
        category: document.category,
        manager: document.manager,
        company: document.company,
        status: document.status,
        custom: document.custom,
        ..summary
    })
}

/// What `decode` makes of the stream `name`, decrypted with `key` if there
/// is one; the default without it.
fn read_property_stream<R: Read + Seek, T: Default>(
    compound_file: &mut CompoundFile<R>,
    name: &str,
    key: Option<&Rc4Key>,
    budget: &mut MemoryBudget,
    decode: impl FnOnce(&[u8], &mut MemoryBudget) -> Result<T>,
) -> Result<T> {
    let Some(key) = key else {
        return read_stream(compound_file, name, budget, decode);
    };
    read_stream(compound_file, ENCRYPTION_STREAM, budget, |bytes, budget| {
        // The copies in clear: the list of the streams, then one of them.
        budget.reserve(bytes.len())?;
        let read = property_stream(bytes, key, name).and_then(|stream| match stream {
            Some(stream) => decode(&stream, budget),
            None => Ok(T::default()),
        });
        budget.release(bytes.len());
        read
    })
}

/// What `decode` makes of the stream `name`, the default without it. The
/// stream counts in `budget` until then.
fn read_stream<R: Read + Seek, T: Default>(
    compound_file: &mut CompoundFile<R>,
    name: &str,
    budget: &mut MemoryBudget,
    decode: impl FnOnce(&[u8], &mut MemoryBudget) -> Result<T>,
) -> Result<T> {
    let Some(entry) = compound_file.find_stream(name, budget)? else {
        return Ok(T::default());
    };
    let len = usize::try_from(entry.size).unwrap_or(usize::MAX);
    budget.reserve(len)?;
    // Exactly what is reserved: `read_to_end` from empty doubles past it.
    let mut bytes = Vec::with_capacity(len);
    let read = StreamReader::new(compound_file, entry)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            Error::carried_by(&error)
                .unwrap_or_else(|| Error::io("cannot read the Document Properties", error))
        })
        .and_then(|_| decode(&bytes, budget));
    budget.release(len);
    read
}

/// The Sheets of `BoundSheet8`, the date system and where the SST is, from
/// the Globals Substream up to its EOF ([MS-XLS] 2.1.7.20.3).
///
/// # Errors
///
/// [`ErrorKind::Encrypted`] with a `FilePass` that `password` does not open
/// (spec §9.5);
/// [`ErrorKind::Corrupt`] for a Sheet without name, a `Date1904` other than
/// 0 or 1, or a substream without EOF; [`ErrorKind::MemoryBudgetExceeded`]
/// if the Sheets do not fit; [`ErrorKind::Io`] if reading fails.
fn read_globals<R: Read + Seek>(
    stream: &mut WorkbookStream<R>,
    password: Option<&str>,
    budget: &mut MemoryBudget,
) -> Result<Globals> {
    let mut sheets = Vec::new();
    let mut sheets_charge = Charge::default();
    let mut active = None;
    let mut date1904 = false;
    let mut strings = None;
    let mut styles = StyleRecords::default();
    let mut links = LinkTable::default();
    loop {
        let records = &mut stream.records;
        match records.next()? {
            Some(kind::EOF) => {
                return Ok(Globals {
                    sheets,
                    sheets_charge,
                    active: active.unwrap_or(0),
                    date1904,
                    strings,
                    styles,
                    links,
                });
            }
            Some(kind) if styles.read(kind, records, budget)? => {}
            Some(kind) if links.read(kind, records, budget)? => {}
            // Spec §10.2: loaded at the first string asked.
            Some(kind::SST) => strings = Some(records.record_start()),
            // Spec §9.2 (user decision 4.25): `FilePass` anywhere in the
            // Globals Substream; what comes before it is in clear.
            Some(kind::FILE_PASS) => stream.decrypt(password, budget)?,
            Some(kind::BOUND_SHEET8) => {
                let mut head = [0; 6];
                records.read(&mut head)?;
                let name = short_xl_unicode_string(records, budget)?;
                if name.is_empty() {
                    return Err(broken("a Sheet has no name"));
                }
                budget.reserve(name.len())?;
                // Spec §9.1, §9.2: an unknown state is visible.
                let visibility = match head[4] & HS_STATE {
                    HS_HIDDEN => SheetVisibility::Hidden,
                    HS_VERY_HIDDEN => SheetVisibility::VeryHidden,
                    _ => SheetVisibility::Visible,
                };
                let sheet = BoundSheet {
                    name,
                    visibility,
                    position: u64::from(u32::from_le_bytes([head[0], head[1], head[2], head[3]])),
                    // [MS-XLS] 2.4.28: a dialog sheet has `dt` 0 too, and
                    // only its WsBool tells (spec §9.2).
                    kind: match head[5] {
                        0 => Some(SheetKind::Worksheet),
                        1 => Some(SheetKind::MacroSheet),
                        2 => Some(SheetKind::Chartsheet),
                        6 => Some(SheetKind::VbModule),
                        // User decision (#738 9.2): another `dt` is skipped
                        // in silence.
                        _ => None,
                    },
                };
                sheets_charge.push(&mut sheets, sheet, budget)?;
            }
            // [MS-XLS] 2.4.345: `itabCur`, of the first window; a record too
            // short to have it says nothing (spec §9.2).
            Some(kind::WINDOW1) if active.is_none() && records.left() >= 12 => {
                let mut head = [0; 12];
                records.read(&mut head)?;
                active = Some(u16::from_le_bytes([head[10], head[11]]));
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
/// `fDialog` ([MS-XLS] 2.4.28, 2.4.351). Without a `WsBool` before
/// `Dimensions`, a Cell, the EOF or a nested BOF, it is not; a substream
/// whose BOF cannot be read, or is of another kind, is not a dialog sheet
/// either: choosing it gives the error.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a chain defect of the Compound File or a
/// record after a worksheet BOF that cannot be read (spec §9.2, user
/// decision 8.17f); [`ErrorKind::Io`] if reading fails.
fn is_dialog<R: Read + Seek>(records: &mut Records<R>, position: u64) -> Result<bool> {
    // A BOF that would cross the end of the stream is skipped before any
    // read, so that every error below is the Workbook's, not the BOF's.
    const BOF_END: u64 = 4 + BOF_HEAD as u64;
    if position.saturating_add(BOF_END) > records.stream_len()? {
        return Ok(false);
    }
    records.seek(position)?;
    let record = records.next()?;
    if record != Some(kind::BOF)
        || records.left() < BOF_HEAD
        || read_bof(records, record)? != Some(WORKSHEET)
    {
        return Ok(false);
    }
    loop {
        match records.next()? {
            Some(kind::WS_BOOL) => {
                let mut flags = [0; 2];
                records.read(&mut flags)?;
                return Ok(flags[0] & DIALOG != 0);
            }
            // Spec §9.2 (user decisions 8.17f and 10.3b): [MS-XLS]
            // 2.1.7.20.5 puts Dimensions and the Cells after WsBool; an EOF
            // or a nested BOF leaves the substream of the Sheet.
            Some(
                kind::EOF
                | kind::BOF
                | kind::DIMENSIONS
                | kind::FORMULA
                | kind::BLANK
                | kind::MUL_BLANK
                | kind::RK
                | kind::MUL_RK
                | kind::BOOL_ERR
                | kind::NUMBER
                | kind::LABEL_SST,
            )
            | None => return Ok(false),
            Some(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::io::{Cursor, Write};

    use super::*;
    use crate::reader::fixture;
    use crate::xls::records::tests::stream;
    use crate::xls::stylesheet::{ICV_BACKGROUND, ICV_FOREGROUND};
    use crate::{
        Border, BorderStyle, Borders, Color, Diagonal, DiagonalDirection, HAlign, Script,
        Underline, VAlign, Value,
    };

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
        for budget in [None, Some(crate::MIN_MEMORY_BUDGET)] {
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

    /// A Compound File whose `Workbook` stream is the Globals Substream with
    /// `globals` between its BOF and its EOF.
    fn workbook(globals: &[(u16, Vec<u8>)]) -> Cursor<Vec<u8>> {
        let records: Vec<(u16, &[u8])> =
            std::iter::once((kind::BOF, &[0x00, 0x06, 0x05, 0x00][..]))
                .chain(globals.iter().map(|(kind, data)| (*kind, data.as_slice())))
                .chain([(kind::EOF, &[][..])])
                .collect();
        compound_file(&stream(&records))
    }

    /// A Compound File whose `Workbook` stream is `bytes`.
    fn compound_file(bytes: &[u8]) -> Cursor<Vec<u8>> {
        let mut cfb = ::cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        cfb.create_stream("/Workbook")
            .unwrap()
            .write_all(bytes)
            .unwrap();
        let mut file = cfb.into_inner();
        file.set_position(0);
        file
    }

    // Spec §9.2 (user decision 4.31): `SupBook` and `ExternSheet` records
    // that cannot be read never fail opening; the links count in the Memory
    // Budget (§10.1).
    #[test]
    fn link_records_never_fail_opening() {
        let broken = [(0x01AE, vec![1]), (0x0017, vec![5, 0, 1])];
        assert!(Reader::open(workbook(&broken), ReadOptions::default()).is_ok());
        let many = vec![(0x01AE, vec![1, 0, 1, 4]); 70_000];
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let error = Reader::open(workbook(&many), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §9.2, §10.1: the names of every BoundSheet8, charts too, stay
    // with the Reader for the Formulas, and count in the Memory Budget.
    #[test]
    fn the_names_kept_for_the_formulas_count_in_the_memory_budget() {
        let chart = |count: usize| {
            let mut data = vec![0, 0, 0, 0, 0, 2, 255, 0];
            data.extend([b'c'; 255]);
            vec![(kind::BOUND_SHEET8, data); count]
        };
        let options = || ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        assert!(Reader::open(workbook(&chart(1)), options()).is_ok());
        let error = Reader::open(workbook(&chart(2500)), options()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert!(Reader::open(workbook(&chart(2500)), ReadOptions::default()).is_ok());
    }

    // Spec §9.2: the Workbook stream reads through our Compound File
    // reader, whose chain defects come out as Corrupt.
    #[test]
    fn a_broken_chain_of_the_workbook_stream_is_corrupt() {
        let mut bytes = workbook(&[]).into_inner();
        let name: Vec<u8> = "Workbook"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let entry = bytes.windows(name.len()).position(|w| w == name).unwrap();
        // [MS-CFB] 2.6.3: Starting Sector Location, here ENDOFCHAIN.
        bytes[entry + 0x74..entry + 0x78].copy_from_slice(&0xFFFF_FFFE_u32.to_le_bytes());
        let error = Reader::open(Cursor::new(bytes), ReadOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert!(
            error.to_string().contains("a stream chain is shorter"),
            "{error}"
        );
    }

    // Spec §9.1, §9.2: a Workbook without a Shared Strings Table has no
    // string at any index.
    #[test]
    fn without_a_shared_strings_table_there_is_no_string() {
        let mut reader = Reader::open(workbook(&[]), ReadOptions::default()).unwrap();
        let error = reader.shared_string(0).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }

    /// A [MS-XLS] 2.4.122 Font record: `name` in `points`, weight `bls`,
    /// the flags of its second field, colour `icv` and underline `uls`.
    fn font(name: &str, points: u16, bls: u16, flags: u16, icv: u16, uls: u8) -> (u16, Vec<u8>) {
        let mut data = Vec::new();
        data.extend((points * 20).to_le_bytes());
        data.extend(flags.to_le_bytes());
        data.extend(icv.to_le_bytes());
        data.extend(bls.to_le_bytes());
        data.extend([0, 0, uls, 0, 0, 0]);
        data.extend([u8::try_from(name.len()).unwrap(), 0]);
        data.extend(name.bytes());
        (kind::FONT, data)
    }

    /// The four Font records every Workbook starts with: Arial 10, plain.
    fn default_fonts() -> Vec<(u16, Vec<u8>)> {
        vec![font("Arial", 10, 400, 0, 0x7FFF, 0); 4]
    }

    /// The data of a cell XF ([MS-XLS] 2.4.353, 2.5.20) with the Font index
    /// `font` and the Number Format `format`, locked, bottom aligned, no
    /// border, no fill.
    fn cell_xf(font: u16, format: u16) -> [u8; 20] {
        let mut xf = [0; 20];
        xf[0..2].copy_from_slice(&font.to_le_bytes());
        xf[2..4].copy_from_slice(&format.to_le_bytes());
        xf[4] = 1;
        xf[6] = 2 << 4;
        let pattern = u16::from(ICV_FOREGROUND) | u16::from(ICV_BACKGROUND) << 7;
        xf[18..20].copy_from_slice(&pattern.to_le_bytes());
        xf
    }

    /// The 16 XF records every Workbook starts with ([MS-XLS] 2.5.282):
    /// 15 cell style XFs, then XF 15, the cell without format.
    fn default_xfs() -> Vec<(u16, Vec<u8>)> {
        let mut style = cell_xf(0, 0);
        style[4..6].copy_from_slice(&0xFFF5_u16.to_le_bytes());
        let mut xfs = vec![(kind::XF, style.to_vec()); 15];
        xfs.push((kind::XF, cell_xf(0, 0).to_vec()));
        xfs
    }

    fn style_of(reader: &Reader<Cursor<Vec<u8>>>, index: u32) -> Style {
        let id = reader.row.give(StyleId::from_test(index));
        reader.style(id).unwrap().clone()
    }

    // Spec §5.3: a Style holds only what differs from XF 15, the Cell
    // without format; [MS-XLS] 2.5.129: from 5 on, `ifnt` counts from 1.
    #[test]
    fn styles_hold_what_differs_from_xf_15() {
        let mut globals = default_fonts();
        globals.push(font("Arial", 10, 700, 0, 0x7FFF, 0));
        globals.extend(default_xfs());
        globals.push((kind::XF, cell_xf(5, 0).to_vec()));
        let reader = Reader::open(workbook(&globals), ReadOptions::default()).unwrap();
        let mut bold = Style::default();
        bold.font.bold = Some(true);
        assert_eq!(style_of(&reader, 16), bold);
        assert_eq!(style_of(&reader, 15), Style::default());
        assert_eq!(style_of(&reader, 17), Style::default());
    }

    // Spec §5.3 (Phase 9 grilling, Q12, #392): without XF 15 the default
    // of the Workbook is the neutral values, so a plain cell XF has only
    // what has no neutral: the font name and size, and the Number Format.
    #[test]
    fn without_xf_15_the_neutral_values_are_absent() {
        let mut globals = default_fonts();
        globals.push((kind::XF, cell_xf(0, 0).to_vec()));
        let reader = Reader::open(workbook(&globals), ReadOptions::default()).unwrap();
        let mut expected = Style::default();
        expected.font.name = Some("Arial".into());
        expected.font.size = Some(10.0);
        expected.number_format = Some("General".into());
        assert_eq!(style_of(&reader, 0), expected);
    }

    /// A Reader of a Workbook with `fonts` after the four default ones, the
    /// 16 default XFs, then one cell XF per font.
    fn with_fonts(fonts: Vec<(u16, Vec<u8>)>) -> Reader<Cursor<Vec<u8>>> {
        let count = u16::try_from(fonts.len()).unwrap();
        let mut globals = default_fonts();
        globals.extend(fonts);
        globals.extend(default_xfs());
        globals.extend((5..5 + count).map(|ifnt| (kind::XF, cell_xf(ifnt, 0).to_vec())));
        Reader::open(workbook(&globals), ReadOptions::default()).unwrap()
    }

    // Spec §5.3; [MS-XLS] 2.4.122 Font, 2.5.161 Icv, 2.5.163 IcvFont.
    #[test]
    fn fonts_give_their_attributes() {
        use super::super::stylesheet::{ITALIC, STRIKE_OUT};
        let script = |sss| {
            let (kind, mut data) = font("Arial", 10, 400, 0, 0x7FFF, 0);
            data[8] = sss;
            (kind, data)
        };
        let reader = with_fonts(vec![
            font(
                "Times New Roman",
                14,
                400,
                u16::from(ITALIC | STRIKE_OUT),
                0x7FFF,
                0,
            ),
            font("Arial", 10, 600, 0, 0x7FFF, 0x01),
            font("Arial", 10, 400, 0, 0x7FFF, 0x02),
            font("Arial", 10, 400, 0, 0x7FFF, 0x21),
            font("Arial", 10, 400, 0, 0x7FFF, 0x22),
            font("Arial", 10, 400, 0, 0x7FFF, 0x05),
            // Built-in colour 2, palette colours 0x0A and 0x3F, the system
            // colour 0x51.
            font("Arial", 10, 400, 0, 0x02, 0),
            font("Arial", 10, 400, 0, 0x0A, 0),
            font("Arial", 10, 400, 0, 0x3F, 0),
            font("Arial", 10, 400, 0, 0x51, 0),
            script(1),
            script(2),
            script(3),
        ]);
        let mut expected = vec![Style::default(); 13];
        expected[0].font.name = Some("Times New Roman".into());
        expected[0].font.size = Some(14.0);
        expected[0].font.italic = Some(true);
        expected[0].font.strikethrough = Some(true);
        // User decision 4.27: 600 is not bold.
        expected[1].font.underline = Some(Underline::Single);
        expected[2].font.underline = Some(Underline::Double);
        expected[3].font.underline = Some(Underline::SingleAccounting);
        expected[4].font.underline = Some(Underline::DoubleAccounting);
        expected[6].font.color = Some(Color::rgb(0xFF, 0, 0));
        expected[7].font.color = Some(Color::rgb(0xFF, 0, 0));
        expected[8].font.color = Some(Color::rgb(0x33, 0x33, 0x33));
        // Spec §9.2: an unknown `sss` is absent.
        expected[10].font.script = Some(Script::Superscript);
        expected[11].font.script = Some(Script::Subscript);
        for (index, style) in expected.iter().enumerate() {
            let index = u32::try_from(index).unwrap() + 16;
            assert_eq!(&style_of(&reader, index), style, "XF {index}");
        }
    }

    /// A Reader of a Workbook with the 16 default XFs, then `xfs`.
    fn with_xfs(xfs: &[[u8; 20]]) -> Reader<Cursor<Vec<u8>>> {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        globals.extend(xfs.iter().map(|xf| (kind::XF, xf.to_vec())));
        Reader::open(workbook(&globals), ReadOptions::default()).unwrap()
    }

    /// The default cell XF changed by `change`.
    fn xf(change: impl FnOnce(&mut [u8; 20])) -> [u8; 20] {
        let mut xf = cell_xf(0, 0);
        change(&mut xf);
        xf
    }

    /// Writes `value` at bit `shift` of the little-endian `u32` at `at`.
    fn set_bits(xf: &mut [u8; 20], at: usize, shift: u32, value: u32) {
        let mut word = u32::from_le_bytes(xf[at..at + 4].try_into().unwrap());
        word |= value << shift;
        xf[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }

    // Spec §5.3; [MS-XLS] 2.4.353 XF, 2.5.20 CellXF, 2.5.15 BorderStyle,
    // 2.5.159 HorizAlign, 2.5.275 VertAlign, 2.5.289 XFPropTextRotation.
    #[test]
    fn xf_records_give_their_attributes() {
        let reader = with_xfs(&[
            // Centered across columns, top, wrapped, shrunk, 45°.
            xf(|xf| {
                xf[6] = 6 | 1 << 3;
                xf[7] = 45;
                xf[8] = 1 << 4;
            }),
            // Distributed, 45° clockwise, unlocked and hidden.
            xf(|xf| {
                xf[4] = 0x02;
                xf[6] = 7 | 4 << 4;
                xf[7] = 135;
            }),
            xf(|xf| xf[7] = 255),
            // An unknown vertical alignment and rotation are absent.
            xf(|xf| {
                xf[6] = 6 << 4;
                xf[7] = 200;
            }),
            // Left thin red, right slant dash dot without colour, top
            // double in palette colour 0x0C, bottom in the unknown style 14.
            xf(|xf| {
                set_bits(xf, 10, 0, 1 | 13 << 4 | 6 << 8 | 14 << 12 | 0x0A << 16);
                set_bits(xf, 14, 0, 0x0C | 0x0C << 7);
            }),
            // A solid fill in palette colour 0x0D.
            xf(|xf| {
                set_bits(xf, 14, 26, 1);
                xf[18..20].copy_from_slice(&(0x0D_u16 | 0x41 << 7).to_le_bytes());
            }),
            // A pattern and a solid fill in the system foreground colour.
            xf(|xf| {
                set_bits(xf, 14, 26, 2);
                xf[18..20].copy_from_slice(&(0x0D_u16 | 0x41 << 7).to_le_bytes());
            }),
            // A solid fill in icv 0: [MS-XLS] 2.5.164 IcvXF starts at 0x01,
            // so no colour (spec §9.2).
            xf(|xf| set_bits(xf, 14, 26, 1)),
        ]);
        let mut expected = vec![Style::default(); 8];
        expected[0].h_align = Some(HAlign::CenterContinuous);
        expected[0].v_align = Some(VAlign::Top);
        expected[0].wrap_text = Some(true);
        expected[0].shrink_to_fit = Some(true);
        expected[0].rotation = Some(45);
        expected[1].h_align = Some(HAlign::Distributed);
        expected[1].v_align = Some(VAlign::Distributed);
        expected[1].rotation = Some(-45);
        expected[1].locked = Some(false);
        expected[1].hidden = Some(true);
        expected[2].vertical_text = Some(true);
        expected[2].rotation = None;
        expected[3].v_align = None;
        expected[3].rotation = None;
        let blue = Some(Color::rgb(0, 0, 0xFF));
        expected[4].borders.left =
            Some(Border::new(BorderStyle::Thin, Some(Color::rgb(0xFF, 0, 0))));
        expected[4].borders.right = Some(Border::new(BorderStyle::SlantDashDot, None));
        expected[4].borders.top = Some(Border::new(BorderStyle::Double, blue));
        expected[5].fill = Some(Color::rgb(0xFF, 0xFF, 0));
        for (index, style) in expected.iter().enumerate() {
            let index = u32::try_from(index).unwrap() + 16;
            assert_eq!(&style_of(&reader, index), style, "XF {index}");
        }
    }

    /// XF 16 with a solid fill in palette colour 0x0D (yellow) and a thin
    /// left border in 0x0A (red).
    fn coloured_xf() -> [u8; 20] {
        xf(|xf| {
            // Not the Font of Normal, whose colour XFExt cannot change.
            xf[0] = 1;
            set_bits(xf, 10, 0, 1);
            set_bits(xf, 10, 16, 0x0A);
            set_bits(xf, 14, 26, 1);
            xf[18..20].copy_from_slice(&(0x0D_u16 | 0x41 << 7).to_le_bytes());
        })
    }

    /// The globals with the default fonts and XFs, then [`coloured_xf`].
    fn coloured_globals() -> Vec<(u16, Vec<u8>)> {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        globals.push((kind::XF, coloured_xf().to_vec()));
        globals
    }

    /// A [MS-XLS] 2.4.354 XFCRC for the XF records in `globals`.
    fn xf_crc(globals: &[(u16, Vec<u8>)]) -> (u16, Vec<u8>) {
        let xfs = globals.iter().filter(|(record, _)| *record == kind::XF);
        let count = u16::try_from(xfs.clone().count()).unwrap();
        let crc = xfs.fold(0, |crc, (_, xf)| super::super::xf_ext::crc(crc, xf));
        let mut data = vec![0; 14];
        data.extend(count.to_le_bytes());
        data.extend(crc.to_le_bytes());
        (kind::XF_CRC, data)
    }

    /// A [MS-XLS] 2.4.355 `XFExt` of XF `ixfe` with `properties`, each an
    /// `extType` and its data.
    fn xf_ext(ixfe: u16, properties: &[(u16, Vec<u8>)]) -> (u16, Vec<u8>) {
        let mut data = vec![0; 14];
        data.extend(ixfe.to_le_bytes());
        data.extend([0, 0]);
        data.extend(u16::try_from(properties.len()).unwrap().to_le_bytes());
        for (ext_type, value) in properties {
            data.extend(ext_type.to_le_bytes());
            data.extend(u16::try_from(value.len() + 4).unwrap().to_le_bytes());
            data.extend(value);
        }
        (kind::XF_EXT, data)
    }

    /// A [MS-XLS] 2.5.155 `FullColorExt`.
    fn full_color(kind: u16, tint: i16, value: u32) -> Vec<u8> {
        let mut data = kind.to_le_bytes().to_vec();
        data.extend(tint.to_le_bytes());
        data.extend(value.to_le_bytes());
        data.extend([0; 8]);
        data
    }

    /// `FullColorExt` of the RGB `0x102030`, as `LongRGBA`.
    fn rgb() -> Vec<u8> {
        full_color(2, 0, 0xFF30_2010)
    }

    /// The fill, left border colour and font colour of XF 16.
    fn colours_of(globals: &[(u16, Vec<u8>)]) -> [Option<Color>; 3] {
        let reader = Reader::open(workbook(globals), ReadOptions::default()).unwrap();
        let style = style_of(&reader, 16);
        let left = style.borders.left.and_then(|border| border.color);
        [style.fill, left, style.font.color]
    }

    const RED: Option<Color> = Some(Color::rgb(0xFF, 0, 0));
    const YELLOW: Option<Color> = Some(Color::rgb(0xFF, 0xFF, 0));
    const EXACT: Option<Color> = Some(Color::rgb(0x10, 0x20, 0x30));

    // Spec §5.3, [MS-XLS] 2.5.20 CellXF: `cIndent`, `grbitDiag` (1 down,
    // 2 up), `icvDiag` and `dgDiag`; a line without a direction, or a
    // direction without a line, is none.
    #[test]
    fn xf_records_give_the_indent_and_the_diagonals() {
        let diagonal = |directions, line| {
            xf(|xf| {
                set_bits(xf, 10, 30, directions);
                set_bits(xf, 14, 14, 0x0A);
                set_bits(xf, 14, 21, line);
            })
        };
        let reader = with_xfs(&[
            xf(|xf| xf[8] = 3),
            xf(|xf| xf[8] = 15 | 1 << 4),
            diagonal(1, 1),
            diagonal(2, 1),
            diagonal(3, 6),
            diagonal(0, 1),
            diagonal(3, 0),
        ]);
        let style = |index: u32| style_of(&reader, 16 + index);
        assert_eq!([style(0).indent, style(1).indent], [Some(3), Some(15)]);
        assert_eq!(style(2).indent, None);
        assert_eq!(style(1).shrink_to_fit, Some(true));
        let line = |direction, border| Some(Diagonal::new(direction, Border::new(border, RED)));
        assert_eq!(
            [2, 3, 4, 5, 6].map(|index| style(index).borders.diagonal),
            [
                line(DiagonalDirection::Down, BorderStyle::Thin),
                line(DiagonalDirection::Up, BorderStyle::Thin),
                line(DiagonalDirection::Both, BorderStyle::Double),
                None,
                None,
            ]
        );
    }

    // Spec §9.2; [MS-XLS] 2.5.108 ExtProp: 0x000F is the indent, up to 250,
    // 0x000B the colour of the diagonal lines; a malformed indent leaves that
    // of the XF.
    #[test]
    fn xfext_gives_the_indent_and_the_colour_of_the_diagonal() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let record = xf(|xf| {
            xf[8] = 15;
            set_bits(xf, 10, 30, 3);
            set_bits(xf, 14, 14, 0x0A);
            set_bits(xf, 14, 21, 1);
        });
        globals.push((kind::XF, record.to_vec()));
        let without_crc = {
            let mut globals = globals.clone();
            globals.push(xf_ext(16, &[(0x0F, vec![40, 0])]));
            globals
        };
        globals.push(xf_crc(&globals));
        let read = |globals: &[(u16, Vec<u8>)]| {
            let reader = Reader::open(workbook(globals), ReadOptions::default()).unwrap();
            let style = style_of(&reader, 16);
            let color = style.borders.diagonal.and_then(|line| line.border.color);
            (style.indent, color)
        };
        assert_eq!(read(&without_crc), (Some(15), RED));
        for (indent, expected) in [
            (vec![40, 0], 40),
            (vec![250, 0], 250),
            (vec![251, 0], 15),
            (vec![0, 1], 15),
            (vec![40], 15),
        ] {
            let mut globals = globals.clone();
            globals.push(xf_ext(16, &[(0x0F, indent.clone()), (0x0B, rgb())]));
            assert_eq!(read(&globals), (Some(expected), EXACT), "{indent:?}");
        }
    }

    // Spec §9.2 (user decision 10.6b): XFExt wins over the XF for the fill,
    // the borders and the font; an icv or theme colour is tinted, an
    // automatic one is absent, and a theme colour without theme leaves that
    // of the XF.
    #[test]
    fn xfext_gives_the_exact_colours() {
        let mut globals = coloured_globals();
        globals.push(xf_crc(&globals));
        globals.push(xf_ext(
            16,
            &[
                (0x04, rgb()),
                // Tinted to white: nTintShade 32767 is the tint 1.
                (0x09, full_color(1, i16::MAX, 0x0A)),
                (0x0D, rgb()),
                // No top border: the colour does nothing.
                (0x07, rgb()),
            ],
        ));
        let white = Some(Color::rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(colours_of(&globals), [EXACT, white, EXACT]);
        let reader = Reader::open(workbook(&globals), ReadOptions::default()).unwrap();
        assert_eq!(style_of(&reader, 16).borders.top, None);
        // With the first Font, that of Normal, the font colour of the XFExt
        // does not count, as in Excel.
        let mut normal = default_fonts();
        normal.extend(default_xfs());
        let mut xf = coloured_xf();
        xf[0] = 0;
        normal.push((kind::XF, xf.to_vec()));
        normal.push(xf_crc(&normal));
        normal.push(xf_ext(16, &[(0x04, rgb()), (0x0D, rgb())]));
        assert_eq!(colours_of(&normal), [EXACT, RED, None]);
        for (value, expected) in [
            (full_color(0, 0, 0), None),
            (full_color(4, 0, 0), None),
            (full_color(1, 0, 0x40), None),
            (full_color(3, 0, 4), YELLOW),
        ] {
            let mut globals = coloured_globals();
            globals.push(xf_crc(&globals));
            globals.push(xf_ext(16, &[(0x04, value)]));
            assert_eq!(colours_of(&globals)[0], expected);
        }
    }

    // Spec §9.2 (user decision 10.6b): the XFExt records count only after an
    // XFCRC that matches the XF records before it.
    #[test]
    fn xfext_needs_a_matching_xfcrc() {
        let plain = coloured_globals();
        let good = xf_crc(&plain);
        let ext = xf_ext(16, &[(0x04, rgb())]);
        let with = |records: &[&(u16, Vec<u8>)]| {
            let mut globals = plain.clone();
            globals.extend(records.iter().map(|&record| record.clone()));
            colours_of(&globals)[0]
        };
        let (mut crc, mut count) = (good.clone(), good.clone());
        crc.1[16] ^= 1;
        count.1[14] ^= 1;
        let short = (kind::XF_CRC, good.1[..19].to_vec());
        assert_eq!(with(&[&good, &ext]), EXACT);
        // One that matches is enough.
        assert_eq!(with(&[&crc, &good, &ext]), EXACT);
        assert_eq!(with(&[&good, &crc, &ext]), EXACT);
        for records in [
            vec![&ext],
            vec![&crc, &ext],
            vec![&count, &ext],
            vec![&short, &ext],
            vec![&ext, &good],
        ] {
            assert_eq!(with(&records), YELLOW);
        }
        // An XFCRC before the XF records matches nothing.
        let mut globals = default_fonts();
        globals.push(good);
        globals.extend(plain[default_fonts().len()..].iter().cloned());
        globals.push(ext);
        assert_eq!(colours_of(&globals)[0], YELLOW);
    }

    // Spec §9.2 (user decision 10.6b): a malformed XFExt record or property
    // is ignored; of two properties for the same XF the last wins.
    #[test]
    fn a_malformed_xfext_is_ignored() {
        let cut = |mut record: (u16, Vec<u8>), len: usize| {
            record.1.truncate(len);
            record
        };
        let whole = xf_ext(16, &[(0x04, rgb())]);
        let mut fewer = whole.clone();
        fewer.1[18] = 0;
        let mut more = whole.clone();
        more.1[18] = 2;
        let mut size = whole.clone();
        size.1[22] = 3;
        for record in [
            cut(whole.clone(), 10),
            cut(whole.clone(), whole.1.len() - 1),
            fewer,
            more,
            size,
            xf_ext(900, &[(0x04, rgb())]),
            xf_ext(16, &[(0x04, full_color(5, 0, 0))]),
            xf_ext(16, &[(0x04, full_color(3, 0, 12))]),
            xf_ext(16, &[(0x04, rgb()[..15].to_vec())]),
            xf_ext(16, &[(0x77, rgb())]),
        ] {
            let mut globals = coloured_globals();
            globals.push(xf_crc(&globals));
            globals.push(record);
            assert_eq!(colours_of(&globals), [YELLOW, RED, None]);
        }
        let mut globals = coloured_globals();
        globals.push(xf_crc(&globals));
        globals.push(xf_ext(16, &[(0x04, full_color(0, 0, 0)), (0x04, rgb())]));
        globals.push(xf_ext(16, &[(0x0D, rgb())]));
        globals.push(xf_ext(16, &[(0x04, full_color(5, 0, 0))]));
        assert_eq!(colours_of(&globals), [EXACT, RED, EXACT]);
    }

    /// A [MS-XLS] 2.4.126 Format record.
    fn format(ifmt: u16, code: &str) -> (u16, Vec<u8>) {
        let mut data = ifmt.to_le_bytes().to_vec();
        data.extend(u16::try_from(code.len()).unwrap().to_le_bytes());
        data.push(0);
        data.extend(code.bytes());
        (kind::FORMAT, data)
    }

    // Spec §5.3.1: a Format record wins over the built-in format, the last
    // of two with the same id wins, an id without definition is General;
    // spec §5.1: what each format makes of a serial ([MS-XLS] 2.4.126).
    #[test]
    fn number_formats_come_from_format_records_or_the_built_in_ones() {
        let mut globals = default_fonts();
        globals.push(format(5, "#,##0 \"EUR\""));
        globals.push(format(164, "0.0"));
        globals.push(format(164, "dd/mm/yyyy"));
        globals.extend(default_xfs());
        for ifmt in [5, 164, 14, 46, 2, 200, 31] {
            globals.push((kind::XF, cell_xf(0, ifmt).to_vec()));
        }
        let reader = Reader::open(workbook(&globals), ReadOptions::default()).unwrap();
        let formats: Vec<_> = (16..23)
            .map(|index| style_of(&reader, index).number_format)
            .collect();
        let expected = [
            "#,##0 \"EUR\"",
            "dd/mm/yyyy",
            "m/d/yyyy",
            "[h]:mm:ss",
            "0.00",
        ];
        let mut expected: Vec<_> = expected.into_iter().map(|f| Some(f.to_owned())).collect();
        expected.extend([None, None]);
        assert_eq!(formats, expected);
        assert_eq!(
            reader.date_kinds[15..23],
            [
                None,
                None,
                Some(DateKind::Date),
                Some(DateKind::Date),
                Some(DateKind::Duration),
                None,
                None,
                Some(DateKind::Date)
            ]
        );
    }

    // Spec §8.4: a Font, Format or XF record shorter than its fields is
    // broken; more bytes than its fields are tolerated (spec §9.2).
    #[test]
    fn short_style_records_are_broken() {
        let (_, font_data) = font("Arial", 10, 400, 0, 0x7FFF, 0);
        let (_, format_data) = format(164, "0.0");
        for (kind, data) in [
            (kind::FONT, font_data[..font_data.len() - 1].to_vec()),
            (kind::FORMAT, format_data[..format_data.len() - 1].to_vec()),
            (kind::XF, vec![0; 19]),
        ] {
            let error =
                Reader::open(workbook(&[(kind, data)]), ReadOptions::default()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "record {kind:#06x}");
        }
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let mut long = cell_xf(0, 14).to_vec();
        long.extend([0xFF; 4]);
        globals.push((kind::XF, long));
        let reader = Reader::open(workbook(&globals), ReadOptions::default()).unwrap();
        assert_eq!(
            style_of(&reader, 16).number_format.as_deref(),
            Some("m/d/yyyy")
        );
    }

    // Spec §9.2, §10.1: the Styles count in the Memory Budget.
    #[test]
    fn styles_count_in_the_memory_budget() {
        let mut globals = default_fonts();
        globals.extend(vec![(kind::XF, cell_xf(0, 0).to_vec()); 20_000]);
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let error = Reader::open(workbook(&globals), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert!(Reader::open(workbook(&globals), ReadOptions::default()).is_ok());
    }

    // Spec §5.3: the colours that the xls Writer puts in its Palette read
    // back exact ([MS-XLS] 2.4.188 Palette).
    #[test]
    fn colours_of_the_palette_read_back_exact() {
        let fill = Color::rgb(0x12, 0x34, 0x56);
        let font = Color::rgb(0xFE, 0xDC, 0xBA);
        let border = Color::rgb(0x01, 0x02, 0x03);
        let mut style = Style::default();
        style.font.color = Some(font);
        style.fill = Some(fill);
        style.borders.bottom = Some(Border::new(BorderStyle::Thin, Some(border)));
        let mut writer =
            crate::xls::Writer::create(Vec::new(), crate::WriteOptions::default()).unwrap();
        writer.add_style(style.clone()).unwrap();
        writer.start_sheet("Sheet1", &[]).unwrap();
        let bytes = writer.finish().unwrap();
        let reader = Reader::open(Cursor::new(bytes), ReadOptions::default()).unwrap();
        let styles: Vec<Style> = (0..100).map(|index| style_of(&reader, index)).collect();
        assert!(styles.contains(&style), "{styles:?}");
    }

    // Spec §9.2, principle 3: a Palette shorter than its `ccv` replaces only
    // the slots it has; [MS-XLS] 2.5.161: icv 0 to 7 stay the built-in
    // colours whatever the Palette.
    #[test]
    fn a_short_palette_replaces_only_its_slots() {
        let mut palette = 56_u16.to_le_bytes().to_vec();
        palette.extend([0x01, 0x02, 0x03, 0x00, 0x04, 0x05, 0x06, 0x00]);
        let mut globals = default_fonts();
        for icv in [0x08, 0x09, 0x0A, 0x00] {
            globals.push(font("Arial", 10, 400, 0, icv, 0));
        }
        globals.extend(default_xfs());
        globals.extend((5..9).map(|ifnt| (kind::XF, cell_xf(ifnt, 0).to_vec())));
        globals.push((kind::PALETTE, palette));
        let reader = Reader::open(workbook(&globals), ReadOptions::default()).unwrap();
        let colors: Vec<_> = (16..20)
            .map(|index| style_of(&reader, index).font.color)
            .collect();
        assert_eq!(
            colors,
            [
                Some(Color::rgb(1, 2, 3)),
                Some(Color::rgb(4, 5, 6)),
                Some(Color::rgb(0xFF, 0, 0)),
                Some(Color::rgb(0, 0, 0)),
            ]
        );
    }

    // Spec §9.2 (user decision 8.17f, 3): a Palette without its `ccv` is
    // ignored, the default palette stays.
    #[test]
    fn a_palette_without_its_count_keeps_the_default_palette() {
        for palette in [vec![], vec![0x38]] {
            let mut globals = default_fonts();
            globals.push(font("Arial", 10, 400, 0, 0x0A, 0));
            globals.extend(default_xfs());
            globals.push((kind::XF, cell_xf(5, 0).to_vec()));
            globals.push((kind::PALETTE, palette));
            let reader = Reader::open(workbook(&globals), ReadOptions::default()).unwrap();
            assert_eq!(
                style_of(&reader, 16).font.color,
                Some(Color::rgb(0xFF, 0, 0))
            );
        }
    }

    /// The Styles of the Excel fixture `name`.
    fn fixture_styles(name: &str) -> Vec<Style> {
        Reader::open(fixture(name), ReadOptions::default())
            .unwrap()
            .styles
    }

    // Spec §5.3, §9.2: `excel-04-palette-57.xls` (phase 1 checklist,
    // resaved by Excel desktop) fills 56 Cells with 56 exact colours of its
    // Palette, and a 57th, through `XFExt`, exact too.
    #[test]
    fn the_palette_of_excel_gives_exact_colours() {
        let fills: HashSet<Color> = fixture_styles("excel-04-palette-57.xls")
            .into_iter()
            .filter_map(|style| style.fill)
            .collect();
        for i in 0..56_u8 {
            let color = Color::rgb(
                i.wrapping_mul(37),
                255 - i.wrapping_mul(4),
                i.wrapping_mul(97),
            );
            assert!(fills.contains(&color), "{color}");
        }
    }

    // Spec §5.3, §9.2: `excel-03-styles.xls` (phase 1 checklist, resaved by
    // Excel desktop) holds the Styles of the checklist; each reads back
    // holding only what differs from XF 15.
    #[test]
    fn the_styles_of_excel_read_back() {
        let styles = fixture_styles("excel-03-styles.xls");
        let style = |change: &dyn Fn(&mut Style)| {
            let mut style = Style::default();
            change(&mut style);
            style
        };
        let mut expected = vec![
            style(&|s| s.font.bold = Some(true)),
            style(&|s| s.font.italic = Some(true)),
            style(&|s| s.font.underline = Some(Underline::Double)),
            style(&|s| s.font.strikethrough = Some(true)),
            style(&|s| {
                s.font.name = Some("Times New Roman".into());
                s.font.size = Some(14.0);
            }),
            style(&|s| s.font.color = Some(Color::rgb(0xC0, 0, 0))),
            style(&|s| s.fill = Some(Color::rgb(0xFF, 0xFF, 0))),
            style(&|s| s.locked = Some(false)),
            style(&|s| s.hidden = Some(true)),
            style(&|s| {
                s.borders.bottom = Some(Border::new(
                    BorderStyle::Medium,
                    Some(Color::rgb(0, 0x70, 0xC0)),
                ));
            }),
            style(&|s| s.borders = Borders::all(BorderStyle::SlantDashDot, None)),
            style(&|s| s.h_align = Some(HAlign::CenterContinuous)),
            style(&|s| s.v_align = Some(VAlign::Distributed)),
            style(&|s| s.wrap_text = Some(true)),
            style(&|s| s.shrink_to_fit = Some(true)),
            style(&|s| s.rotation = Some(-45)),
            style(&|s| s.vertical_text = Some(true)),
            style(&|s| s.number_format = Some("[h]:mm:ss".into())),
            style(&|s| s.number_format = Some("#,##0.00\\ [$€-410]".into())),
        ];
        expected.retain(|style| !styles.contains(style));
        assert!(expected.is_empty(), "missing: {expected:?}");
        assert_eq!(styles[15], Style::default());
    }

    /// A Compound File with the Globals Substream (`globals`, then one
    /// `BoundSheet8` named `Sheet1`) and the worksheet `sheet` after it.
    fn book(globals: &[(u16, Vec<u8>)], sheet: &[(u16, Vec<u8>)]) -> Cursor<Vec<u8>> {
        let record = |bytes: &mut Vec<u8>, kind: u16, data: &[u8]| {
            bytes.extend(stream(&[(kind, data)]));
        };
        let bound_sheet = |position: u32| {
            let mut data = position.to_le_bytes().to_vec();
            data.extend([0, 0, 6, 0]);
            data.extend(b"Sheet1");
            data
        };
        let mut bytes = Vec::new();
        record(&mut bytes, kind::BOF, &[0x00, 0x06, 0x05, 0x00]);
        for (kind, data) in globals {
            record(&mut bytes, *kind, data);
        }
        let start = bytes.len();
        record(&mut bytes, kind::BOUND_SHEET8, &bound_sheet(0));
        record(&mut bytes, kind::EOF, &[]);
        let position = u32::try_from(bytes.len()).unwrap();
        bytes[start + 4..start + 8].copy_from_slice(&position.to_le_bytes());
        record(&mut bytes, kind::BOF, &[0x00, 0x06, 0x10, 0x00]);
        for (kind, data) in sheet {
            record(&mut bytes, *kind, data);
        }
        record(&mut bytes, kind::EOF, &[]);
        compound_file(&bytes)
    }

    /// The `Cell` structure ([MS-XLS] 2.5.19): row, column, XF.
    fn cell(row: u16, column: u16, xf: u16) -> Vec<u8> {
        [row, column, xf]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect()
    }

    /// A [MS-XLS] 2.4.180 Number record.
    fn number(row: u16, column: u16, xf: u16, value: f64) -> (u16, Vec<u8>) {
        let mut data = cell(row, column, xf);
        data.extend(value.to_le_bytes());
        (kind::NUMBER, data)
    }

    /// The rows of the only Sheet of `bytes`, as owned rows.
    fn rows_of(bytes: Cursor<Vec<u8>>) -> Result<Vec<crate::Row>> {
        let mut reader = Reader::open(bytes, ReadOptions::default())?;
        reader.select_sheet(0)?;
        let mut rows = Vec::new();
        while let Some(row) = reader.next_row()? {
            rows.push(row.to_row());
        }
        Ok(rows)
    }

    /// A source that counts the bytes read from it and the calls to `read`.
    struct Counted<'a> {
        inner: Cursor<Vec<u8>>,
        read: &'a std::cell::Cell<usize>,
        calls: &'a std::cell::Cell<usize>,
    }

    impl Read for Counted<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let read = self.inner.read(buf)?;
            self.read.set(self.read.get() + read);
            self.calls.set(self.calls.get() + 1);
            Ok(read)
        }
    }

    impl Seek for Counted<'_> {
        fn seek(&mut self, position: std::io::SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(position)
        }
    }

    /// `count` `BoundSheet8` records `S0`, `S1`… for the globals of `book`,
    /// each pointing to its worksheet: after the BOF, these records, its own
    /// `BoundSheet8` and the EOF.
    fn copies(count: usize) -> Vec<(u16, Vec<u8>)> {
        let name = |n: usize| format!("S{n}");
        let lengths: usize = (0..count).map(|n| 4 + 8 + name(n).len()).sum();
        let position = u32::try_from(8 + lengths + 18 + 4).unwrap();
        (0..count)
            .map(|n| {
                let mut data = position.to_le_bytes().to_vec();
                data.extend([0, 0, u8::try_from(name(n).len()).unwrap(), 0]);
                data.extend(name(n).bytes());
                (kind::BOUND_SHEET8, data)
            })
            .collect()
    }

    // Spec §10: what `open` holds together for the `BoundSheet8` records
    // (their list, the Sheets with their positions, the names of the
    // Formulas) counts its allocated capacity: 8.194 Sheets fit at a fixed
    // estimate each, not with the capacities doubled.
    #[test]
    fn the_sheets_count_their_capacity() {
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let error = Reader::open(book(&copies(8_193), &[]), options)
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §9.2 (user decision 8.17f): `open` reads the start of each
    // distinct `lbPlyPos` once, up to the `WsBool` or the first record that
    // [MS-XLS] 2.1.7.20.5 puts after it (Dimensions, a Cell).
    #[test]
    fn open_reads_the_start_of_a_sheet_once() {
        const COPIES: usize = 500;
        let mut sheet = vec![(kind::DIMENSIONS, vec![0; 14])];
        sheet.extend((0..6000).map(|row| number(row, 0, 15, 1.0)));
        let inner = book(&copies(COPIES), &sheet);
        let size = inner.get_ref().len();
        let read = std::cell::Cell::new(0);
        let calls = std::cell::Cell::new(0);
        let source = Counted {
            inner,
            read: &read,
            calls: &calls,
        };
        let mut reader = Reader::open(source, ReadOptions::default()).unwrap();
        assert_eq!(reader.sheets().unwrap().len(), COPIES + 1);
        assert!(read.get() < size / 2, "{} of {size} bytes read", read.get());
    }

    // Spec §9.2 (user decision, #792 10.3b): the search for the `WsBool`
    // stays in the substream of the Sheet, so its EOF and a nested BOF end
    // it too.
    #[test]
    fn a_ws_bool_of_another_substream_is_not_the_sheets() {
        let ws_bool = || (kind::WS_BOOL, vec![DIALOG, 0]);
        let chart_bof = (kind::BOF, vec![0x00, 0x06, 0x20, 0x00]);
        for (before, expected) in [
            (vec![], SheetKind::DialogSheet),
            (vec![(kind::EOF, vec![])], SheetKind::Worksheet),
            (vec![chart_bof], SheetKind::Worksheet),
        ] {
            let mut sheet = before.clone();
            sheet.push(ws_bool());
            let mut reader = Reader::open(book(&[], &sheet), ReadOptions::default()).unwrap();
            assert_eq!(reader.sheets().unwrap()[0].kind(), expected, "{before:?}");
        }
    }

    // #757 24.3 (user decision): the records of the Workbook stream are
    // read through a buffer, not with a read of the source for each header
    // and each record.
    #[test]
    fn records_are_read_through_a_buffer() {
        const RECORDS: u16 = 6000;
        let sheet: Vec<_> = (0..RECORDS).map(|row| number(row, 0, 15, 1.0)).collect();
        let read = std::cell::Cell::new(0);
        let calls = std::cell::Cell::new(0);
        let source = Counted {
            inner: book(&[], &sheet),
            read: &read,
            calls: &calls,
        };
        let mut reader = Reader::open(source, ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let mut rows = 0;
        while reader.next_row().unwrap().is_some() {
            rows += 1;
        }
        assert_eq!(rows, usize::from(RECORDS));
        let calls = calls.get();
        assert!(
            calls < usize::from(RECORDS) / 10,
            "{calls} reads for {RECORDS} records"
        );
    }

    // Spec §9.2 (user decision 8.17f, #523 8.17 R47): looking for the
    // `WsBool`, only a BOF that cannot be read or of another kind leaves the
    // Sheet in the list; a chain defect of the Compound File is Corrupt in
    // `open`, and so is a record after a worksheet BOF that cannot be read.
    #[test]
    fn open_is_corrupt_when_the_start_of_a_sheet_breaks() {
        // `lbPlyPos` 1000 inside a Stream Size raised to 2000, past the
        // chain of the stream.
        let mut bound_sheet = 1000_u32.to_le_bytes().to_vec();
        bound_sheet.extend([0, 0, 1, 0, b'S']);
        let mut bytes = workbook(&[(kind::BOUND_SHEET8, bound_sheet)]).into_inner();
        let name: Vec<u8> = "Workbook"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let entry = bytes.windows(name.len()).position(|w| w == name).unwrap();
        // [MS-CFB] 2.6.3: Stream Size.
        bytes[entry + 0x78..entry + 0x80].copy_from_slice(&2000_u64.to_le_bytes());
        let error = Reader::open(Cursor::new(bytes), ReadOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert!(
            error.to_string().contains("the Compound File is broken"),
            "{error}"
        );
        let short_ws_bool = book(&[], &[(kind::WS_BOOL, vec![0])]);
        let error = Reader::open(short_ws_bool, ReadOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }

    // Spec §9.2 (user decision, #738 9.2): a `BoundSheet8.dt` that
    // [MS-XLS] 2.4.28 does not list is skipped in silence.
    #[test]
    fn an_unknown_dt_is_skipped() {
        let bound_sheet = |dt: u8, name: u8| {
            let mut data = 0_u32.to_le_bytes().to_vec();
            data.extend([0, dt, 1, 0, name]);
            (kind::BOUND_SHEET8, data)
        };
        let mut reader = Reader::open(
            workbook(&[bound_sheet(3, b'U'), bound_sheet(2, b'C')]),
            ReadOptions::default(),
        )
        .unwrap();
        let sheets: Vec<_> = reader
            .sheets()
            .unwrap()
            .iter()
            .map(|sheet| (sheet.name().to_owned(), sheet.kind()))
            .collect();
        assert_eq!(sheets, [("C".to_owned(), SheetKind::Chartsheet)]);
    }

    // Spec §9.2 (#827 11.12a); [MS-XLS] 2.4.345: `itabCur` of the first
    // `Window1` counts every `BoundSheet8`, also a skipped one.
    #[test]
    fn the_active_sheet_is_the_itab_cur_of_the_first_window() {
        let bound_sheet = |dt: u8, name: u8| {
            let mut data = 0_u32.to_le_bytes().to_vec();
            data.extend([0, dt, 1, 0, name]);
            (kind::BOUND_SHEET8, data)
        };
        let window = |tab: u8| {
            let mut data = vec![0; 18];
            data[10] = tab;
            (kind::WINDOW1, data)
        };
        let cases = [
            (vec![], 0),
            (vec![window(2)], 1),
            (vec![window(2), window(0)], 1),
            // The skipped one, one past the last, and a short record.
            (vec![window(1)], 0),
            (vec![window(3)], 0),
            (vec![(kind::WINDOW1, vec![2; 11])], 0),
        ];
        for (mut globals, expected) in cases {
            globals.extend([
                bound_sheet(2, b'A'),
                bound_sheet(3, b'U'),
                bound_sheet(2, b'B'),
            ]);
            let shown = format!("{globals:?}");
            let mut reader = Reader::open(workbook(&globals), ReadOptions::default()).unwrap();
            assert_eq!(reader.active_sheet().unwrap(), expected, "{shown}");
        }
    }

    /// The row `index` with `cells` as (column, Value), all in XF 15.
    fn row(index: u32, cells: &[(u16, Value<'_>)]) -> String {
        let cells: Vec<String> = cells.iter().map(|(c, v)| format!("{c}={v:?}")).collect();
        format!("{index}: {}", cells.join(" "))
    }

    /// `rows` in the form of [`row`].
    fn shown(rows: &[crate::Row]) -> Vec<String> {
        rows.iter()
            .map(|r| {
                let cells: Vec<_> = r.cells().map(|(c, cell)| (c, cell.value())).collect();
                row(r.index(), &cells)
            })
            .collect()
    }

    // Spec §6, §9.0: the rows of a Sheet in order, each with its present
    // Cells; [MS-XLS] 2.4.180 Number.
    #[test]
    fn number_cells_come_in_their_rows() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let sheet = [number(0, 1, 15, 1.5), number(2, 0, 15, -3.0)];
        let rows = rows_of(book(&globals, &sheet)).unwrap();
        assert_eq!(
            shown(&rows),
            [
                row(0, &[(1, Value::Number(1.5))]),
                row(2, &[(0, Value::Number(-3.0))])
            ]
        );
    }

    /// An [MS-XLS] 2.5.217 `RkNumber` of the integer `value`, divided by 100
    /// with `x100`.
    fn rk_int(value: i32, x100: bool) -> u32 {
        u32::from_le_bytes((value << 2 | 2 | i32::from(x100)).to_le_bytes())
    }

    /// An `RkNumber` of the 30 high bits of `value`.
    fn rk_float(value: f64) -> u32 {
        u32::try_from(value.to_bits() >> 32).unwrap() & !3
    }

    /// A [MS-XLS] 2.4.220 RK record.
    fn rk(row: u16, column: u16, rk: u32) -> (u16, Vec<u8>) {
        let mut data = cell(row, column, 15);
        data.extend(rk.to_le_bytes());
        (kind::RK, data)
    }

    // Spec §9.2 (user decision 4.28): the entries of MulRk count, not its
    // `colLast`; [MS-XLS] 2.4.220 RK, 2.4.175 MulRk, 2.5.217 RkNumber.
    #[test]
    fn rk_numbers_are_read() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let mut mul_rk = [1_u16, 2]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        for value in [rk_int(1, false), rk_float(0.25), rk_int(-250, true)] {
            mul_rk.extend(15_u16.to_le_bytes());
            mul_rk.extend(value.to_le_bytes());
        }
        mul_rk.extend(9_u16.to_le_bytes());
        let sheet = [
            rk(0, 0, rk_int(7, false)),
            rk(0, 1, rk_int(12_345, true)),
            rk(0, 2, rk_float(1.5)),
            rk(0, 3, rk_int(-5, false)),
            (kind::MUL_RK, mul_rk),
        ];
        let rows = rows_of(book(&globals, &sheet)).unwrap();
        assert_eq!(
            shown(&rows),
            [
                row(
                    0,
                    &[
                        (0, Value::Number(7.0)),
                        (1, Value::Number(123.45)),
                        (2, Value::Number(1.5)),
                        (3, Value::Number(-5.0))
                    ]
                ),
                row(
                    1,
                    &[
                        (2, Value::Number(1.0)),
                        (3, Value::Number(0.25)),
                        (4, Value::Number(-2.5))
                    ]
                ),
            ]
        );
    }

    /// A [MS-XLS] 2.4.24 `BoolErr` record: `value` with `error` set or not.
    fn bool_err(row: u16, column: u16, value: u8, error: u8) -> (u16, Vec<u8>) {
        let mut data = cell(row, column, 15);
        data.extend([value, error]);
        (kind::BOOL_ERR, data)
    }

    /// The globals with the default fonts and XFs, then XF 16 bold.
    fn globals_with_bold_xf() -> Vec<(u16, Vec<u8>)> {
        let mut globals = default_fonts();
        globals.push(font("Arial", 10, 700, 0, 0x7FFF, 0));
        globals.extend(default_xfs());
        globals.push((kind::XF, cell_xf(5, 0).to_vec()));
        globals
    }

    // Spec §5.1, §9.0: Bool and Error Values; an empty Cell is present only
    // with a Style that differs from the default. [MS-XLS] 2.4.24 BoolErr,
    // 2.5.10 Bes, 2.4.20 Blank, 2.4.174 MulBlank (user decision 4.28: its
    // entries count, not `colLast`).
    #[test]
    fn bool_error_and_blank_cells_are_read() {
        let mut mul_blank = [1_u16, 0, 15, 16, 15, 16]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        mul_blank.extend(0_u16.to_le_bytes());
        let sheet = [
            bool_err(0, 0, 1, 0),
            bool_err(0, 1, 0, 0),
            bool_err(0, 2, 0x07, 1),
            bool_err(0, 3, 0x2B, 1),
            (kind::BLANK, cell(0, 4, 15)),
            (kind::BLANK, cell(0, 5, 16)),
            (kind::MUL_BLANK, mul_blank),
            (kind::BLANK, cell(2, 0, 15)),
        ];
        let mut reader = Reader::open(
            book(&globals_with_bold_xf(), &sheet),
            ReadOptions::default(),
        )
        .unwrap();
        reader.select_sheet(0).unwrap();
        let first = reader.next_row().unwrap().unwrap().to_row();
        assert_eq!(
            shown(std::slice::from_ref(&first)),
            [row(
                0,
                &[
                    (0, Value::Bool(true)),
                    (1, Value::Bool(false)),
                    (2, Value::Error(crate::ErrorValue::Div0)),
                    (3, Value::Error(crate::ErrorValue::GettingData)),
                    (5, Value::Empty)
                ]
            )]
        );
        assert_eq!(first.get(5).unwrap().style().index(), Some(16));
        let second = reader.next_row().unwrap().unwrap().to_row();
        assert_eq!(
            shown(&[second]),
            [row(1, &[(1, Value::Empty), (3, Value::Empty)])]
        );
        assert!(reader.next_row().unwrap().is_none());
    }

    /// A [MS-XLS] 2.4.127 Formula record at `row`, `column` in XF 15, with
    /// the `FormulaValue` `value` and the `CellParsedFormula` of `rgce`,
    /// whose `cce` is `cce`.
    fn formula(row: u16, column: u16, value: [u8; 8], cce: u16, rgce: &[u8]) -> (u16, Vec<u8>) {
        let mut data = cell(row, column, 15);
        data.extend(value);
        data.extend([0; 6]);
        data.extend(cce.to_le_bytes());
        data.extend(rgce);
        (kind::FORMULA, data)
    }

    /// A `FormulaValue` that is not a number: `kind`, then `byte3`.
    fn other(kind: u8, byte3: u8) -> [u8; 8] {
        [kind, 0, byte3, 0, 0, 0, 0xFF, 0xFF]
    }

    /// A [MS-XLS] 2.4.268 String record with `text`, compressed.
    fn string(text: &str) -> (u16, Vec<u8>) {
        let mut data = u16::try_from(text.len()).unwrap().to_le_bytes().to_vec();
        data.push(0);
        data.extend(text.bytes());
        (kind::STRING, data)
    }

    /// The Values and Formulas of the rows of `rows`.
    fn formulas_of(rows: &[crate::Row]) -> Vec<(u32, u16, Value<'_>, Option<&str>)> {
        rows.iter()
            .flat_map(|row| {
                row.cells()
                    .map(|(column, cell)| (row.index(), column, cell.value(), cell.formula()))
            })
            .collect()
    }

    // [MS-XLS] 2.4.127 Formula and 2.5.133 FormulaValue: a Number, a Bool,
    // an Error Value, a blank string, or a String in the String record
    // (2.4.268) after it, past an Array, Table or ShrFmla record. Spec
    // §5.2: the Formula translates when asked; one that cannot (a PtgExp
    // without its master, a `cce` past the record) is still there.
    #[test]
    fn formula_cells_are_read() {
        let six = 6.0_f64.to_le_bytes();
        let sheet = [
            formula(0, 0, six, 3, &[0x1E, 6, 0]),
            formula(0, 1, other(1, 1), 2, &[0x1D, 1]),
            formula(0, 2, other(2, 0x07), 2, &[0x1C, 0x07]),
            formula(0, 3, other(3, 0), 3, &[0x17, 0, 0]),
            formula(0, 4, other(0, 0), 4, &[0x17, 1, 0, b'x']),
            string("ab"),
            formula(0, 5, other(0, 0), 4, &[0x17, 1, 0, b'y']),
            (kind::ARRAY, vec![0; 14]),
            string("cd"),
            formula(1, 0, six, 5, &[0x01, 0, 0, 0, 0]),
            formula(1, 1, six, 9, &[0x1E, 6, 0]),
            (kind::STRING, vec![1, 0, 0, b'z']),
        ];
        let rows = rows_of(book(&globals_with_bold_xf(), &sheet)).unwrap();
        assert_eq!(
            formulas_of(&rows),
            [
                (0, 0, Value::Number(6.0), Some("=6")),
                (0, 1, Value::Bool(true), Some("=TRUE")),
                (
                    0,
                    2,
                    Value::Error(crate::ErrorValue::Div0),
                    Some("=#DIV/0!")
                ),
                (0, 3, Value::String(""), Some("=\"\"")),
                (0, 4, Value::String("ab"), Some("=\"x\"")),
                (0, 5, Value::String("cd"), Some("=\"y\"")),
                (1, 0, Value::Number(6.0), None),
                (1, 1, Value::Number(6.0), None),
            ]
        );
        assert!(rows[1].get(0).unwrap().has_formula());
    }

    /// A [MS-XLS] 2.5.198.58 `PtgExp` to the Cell at `row`, `column`.
    fn exp(row: u16, column: u16) -> Vec<u8> {
        let mut rgce = vec![0x01];
        rgce.extend(row.to_le_bytes());
        rgce.extend(column.to_le_bytes());
        rgce
    }

    /// A [MS-XLS] 2.4.260 `ShrFmla` record over `rows` and `columns`, with
    /// the `SharedParsedFormula` of `rgce`, whose `cce` is `cce`.
    fn shr_fmla(rows: [u16; 2], columns: [u8; 2], cce: u16, rgce: &[u8]) -> (u16, Vec<u8>) {
        let mut data: Vec<u8> = rows.iter().flat_map(|r| r.to_le_bytes()).collect();
        data.extend(columns);
        data.extend([0, 1]);
        data.extend(cce.to_le_bytes());
        data.extend(rgce);
        (kind::SHR_FMLA, data)
    }

    // [MS-XLS] 2.4.260 ShrFmla after the Formula of the first Cell of the
    // group, before its String record; 2.5.198.58 PtgExp in each Cell of
    // the group, the first one too. Spec §5.2, §9.2: each Cell gives the
    // Formula with its PtgRefN moved; the `ref` is ignored (user decision
    // 4.33). A PtgExp to a Cell without ShrFmla, a ShrFmla after another
    // record or one whose `cce` goes past it give `None`.
    #[test]
    fn shared_formulas_are_read() {
        let six = 6.0_f64.to_le_bytes();
        // `=A1*2` from B1: column -1, then `* 2`.
        let twice = [0x4C, 0, 0, 0xFF, 0xC0, 0x1E, 2, 0, 0x05];
        // `=B1` from B2: row -1.
        let above = [0x4C, 0xFF, 0xFF, 0x00, 0xC0];
        let sheet = [
            formula(0, 1, six, 5, &exp(0, 1)),
            shr_fmla([0, 1], [1, 1], 9, &twice),
            formula(1, 1, six, 5, &exp(0, 1)),
            formula(2, 1, other(0, 0), 5, &exp(2, 1)),
            shr_fmla([2, 3], [1, 2], 5, &above),
            string("s"),
            formula(3, 1, six, 5, &exp(2, 1)),
            formula(3, 2, six, 5, &exp(2, 1)),
            formula(3, 3, six, 5, &exp(2, 1)),
            formula(4, 0, six, 5, &exp(9, 9)),
            formula(4, 1, six, 5, &exp(4, 1)),
            number(4, 2, 15, 1.0),
            shr_fmla([4, 4], [2, 3], 5, &above),
            formula(4, 3, six, 5, &exp(4, 2)),
            formula(5, 0, six, 5, &exp(5, 0)),
            shr_fmla([5, 5], [0, 0], 50, &above),
            // After the String record the ShrFmla comes after another
            // record: ignored.
            formula(6, 0, other(0, 0), 5, &exp(6, 0)),
            string("t"),
            shr_fmla([6, 7], [0, 0], 5, &above),
            formula(7, 0, six, 5, &exp(6, 0)),
        ];
        let rows = rows_of(book(&globals_with_bold_xf(), &sheet)).unwrap();
        let n = Value::Number(6.0);
        assert_eq!(
            formulas_of(&rows),
            [
                (0, 1, n.clone(), Some("=A1*2")),
                (1, 1, n.clone(), Some("=A2*2")),
                (2, 1, Value::String("s"), Some("=B2")),
                (3, 1, n.clone(), Some("=B3")),
                (3, 2, n.clone(), Some("=C3")),
                (3, 3, n.clone(), Some("=D3")),
                (4, 0, n.clone(), None),
                (4, 1, n.clone(), None),
                (4, 2, Value::Number(1.0), None),
                (4, 3, n.clone(), None),
                (5, 0, n.clone(), None),
                (6, 0, Value::String("t"), None),
                (7, 0, n, None),
            ]
        );
        assert!(rows[4].get(0).unwrap().has_formula());
    }

    /// A [MS-XLS] 2.4.4 Array record over `rows` and `columns`, with the
    /// `ArrayParsedFormula` of `rgce`, whose `cce` is `cce`.
    fn array(rows: [u16; 2], columns: [u8; 2], cce: u16, rgce: &[u8]) -> (u16, Vec<u8>) {
        let mut data: Vec<u8> = rows.iter().flat_map(|r| r.to_le_bytes()).collect();
        data.extend(columns);
        data.extend([0; 6]);
        data.extend(cce.to_le_bytes());
        data.extend(rgce);
        (kind::ARRAY, data)
    }

    // [MS-XLS] 2.4.4 Array after the Formula of the top left Cell, before
    // its String record; 2.5.198.58 PtgExp in each Cell. Spec §5.2, §9.2:
    // the top left Cell gives the text, the others no Formula and their
    // own Cached Result; the `ref` is ignored. A Cell read before its Array
    // record, or an Array whose `cce` goes past it, has a Formula that
    // cannot be translated (user decisions 4.34).
    #[test]
    fn array_formulas_are_read() {
        let n = |value: f64| value.to_le_bytes();
        let two = [0x1E, 2, 0];
        let sheet = [
            formula(0, 0, n(2.0), 5, &exp(0, 0)),
            array([0, 1], [0, 1], 3, &two),
            formula(0, 1, n(2.0), 5, &exp(0, 0)),
            formula(1, 0, n(2.0), 5, &exp(0, 0)),
            formula(1, 1, n(2.0), 5, &exp(0, 0)),
            formula(1, 2, n(2.0), 5, &exp(0, 0)),
            formula(2, 0, other(0, 0), 5, &exp(2, 0)),
            array([2, 2], [0, 1], 4, &[0x17, 1, 0, b'x']),
            string("x"),
            formula(2, 1, other(0, 0), 5, &exp(2, 0)),
            string("y"),
            formula(3, 0, n(3.0), 5, &exp(4, 0)),
            formula(4, 0, n(3.0), 5, &exp(4, 0)),
            array([3, 4], [0, 0], 3, &[0x1E, 3, 0]),
            formula(5, 0, n(5.0), 5, &exp(5, 0)),
            array([5, 5], [0, 0], 50, &two),
        ];
        let rows = rows_of(book(&globals_with_bold_xf(), &sheet)).unwrap();
        let read: Vec<_> = rows
            .iter()
            .flat_map(|row| {
                row.cells().map(|(column, cell)| {
                    (
                        row.index(),
                        column,
                        format!("{:?}", cell.value()),
                        cell.has_formula(),
                        cell.formula().map(str::to_owned),
                    )
                })
            })
            .collect();
        let cell = |row: u32, column: u16, value: &str, has: bool, text: Option<&str>| {
            (row, column, value.to_owned(), has, text.map(str::to_owned))
        };
        assert_eq!(
            read,
            [
                cell(0, 0, "Number(2.0)", true, Some("=2")),
                cell(0, 1, "Number(2.0)", false, None),
                cell(1, 0, "Number(2.0)", false, None),
                cell(1, 1, "Number(2.0)", false, None),
                cell(1, 2, "Number(2.0)", false, None),
                cell(2, 0, "String(\"x\")", true, Some("=\"x\"")),
                cell(2, 1, "String(\"y\")", false, None),
                cell(3, 0, "Number(3.0)", true, None),
                cell(4, 0, "Number(3.0)", true, Some("=3")),
                cell(5, 0, "Number(5.0)", true, None),
            ]
        );
    }

    // Spec §9.2 (#122): an `Array` that goes on in a `Continue`, as Excel
    // saves long array constants, is read whole.
    #[test]
    fn an_array_record_goes_on_in_continue() {
        // `{5;5}`: PtgArray, then its PtgExtraArray.
        let mut data = vec![0x40, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0];
        for _ in 0..2 {
            data.push(0x01);
            data.extend(5.0_f64.to_le_bytes());
        }
        let (first, rest) = data.split_at(20);
        let sheet = [
            formula(0, 0, 5.0_f64.to_le_bytes(), 5, &exp(0, 0)),
            array([0, 0], [0, 0], 8, first),
            (kind::CONTINUE, rest.to_vec()),
        ];
        let rows = rows_of(book(&globals_with_bold_xf(), &sheet)).unwrap();
        assert_eq!(rows[0].get(0).unwrap().formula(), Some("={5;5}"));
    }

    // Spec §5.2, §9.2 (user decision, #792 10.7c): an `Array` whose `ref`
    // does not start at the Cell of its Formula still gives the text, with
    // neither kind nor range.
    #[test]
    fn an_array_ref_from_another_cell_gives_no_range() {
        let value = 2.0_f64.to_le_bytes();
        let two = [0x1E, 2, 0];
        let sheet = [
            formula(0, 0, value, 5, &exp(0, 0)),
            array([0, 1], [0, 0], 3, &two),
            formula(3, 0, value, 5, &exp(3, 0)),
            array([3, 4], [1, 1], 3, &two),
        ];
        let rows = rows_of(book(&globals_with_bold_xf(), &sheet)).unwrap();
        let read: Vec<_> = rows
            .iter()
            .map(|row| {
                let cell = row.get(0).unwrap();
                let range = cell.array_range().map(|range| range.to_string());
                (cell.formula(), cell.array_kind(), range)
            })
            .collect();
        assert_eq!(
            read,
            [
                (
                    Some("=2"),
                    Some(crate::ArrayKind::Classic),
                    Some("A1:A2".to_owned())
                ),
                (Some("=2"), None, None),
            ]
        );
    }

    /// A [MS-XLS] 2.5.198.92 `PtgTbl` to the data table whose first Cell is
    /// at `row`, `column`.
    fn tbl(row: u16, column: u16) -> Vec<u8> {
        let mut rgce = vec![0x02];
        rgce.extend(row.to_le_bytes());
        rgce.extend(column.to_le_bytes());
        rgce
    }

    // [MS-XLS] 2.4.319 Table after the Formula of the first Cell of a data
    // table, before its String record; 2.5.198.92 PtgTbl in each Cell.
    // Spec §5.2, §9.2 (user decision 4.34): as in xlsx, only the first Cell
    // has a Formula, which cannot be translated; the others have none. A
    // Cell read before its Table record keeps its Formula.
    #[test]
    fn data_tables_are_read() {
        let n = |value: f64| value.to_le_bytes();
        let table = (kind::TABLE, vec![0; 16]);
        let sheet = [
            formula(1, 1, n(1.0), 5, &tbl(1, 1)),
            table.clone(),
            formula(1, 2, n(2.0), 5, &tbl(1, 1)),
            formula(2, 1, n(3.0), 5, &tbl(1, 1)),
            formula(3, 0, n(4.0), 5, &tbl(4, 1)),
            formula(4, 1, other(0, 0), 5, &tbl(4, 1)),
            table,
            string("t"),
        ];
        let rows = rows_of(book(&globals_with_bold_xf(), &sheet)).unwrap();
        let read: Vec<_> = rows
            .iter()
            .flat_map(|row| {
                row.cells().map(|(column, cell)| {
                    (
                        row.index(),
                        column,
                        format!("{:?}", cell.value()),
                        cell.has_formula(),
                        cell.formula().map(str::to_owned),
                    )
                })
            })
            .collect();
        let cell = |row: u32, column: u16, value: &str, has: bool| {
            (row, column, value.to_owned(), has, None)
        };
        assert_eq!(
            read,
            [
                cell(1, 1, "Number(1.0)", true),
                cell(1, 2, "Number(2.0)", false),
                cell(2, 1, "Number(3.0)", false),
                cell(3, 0, "Number(4.0)", true),
                cell(4, 1, "String(\"t\")", true),
            ]
        );
    }

    /// A Sheet with `groups` shared Formulas of about `len` bytes of Ptgs,
    /// one group of one Cell per row.
    fn masters(groups: u16, len: usize) -> Vec<(u16, Vec<u8>)> {
        let mut rgce = vec![0x1E, 1, 0];
        while rgce.len() < len {
            rgce.extend([0x1E, 1, 0, 0x03]);
        }
        let cce = u16::try_from(rgce.len()).unwrap();
        (0..groups)
            .flat_map(|row| {
                [
                    formula(row, 0, 1.0_f64.to_le_bytes(), 5, &exp(row, 0)),
                    shr_fmla([row, row], [0, 0], cce, &rgce),
                ]
            })
            .collect()
    }

    // Spec §10.1 (#523 8.17 R40): the Cells of one record wait in a row
    // buffer inside the Memory Budget; a MulBlank of 65,534 bytes, past the
    // 8,224 of [MS-XLS] 2.1.4, holds 32,764 of them.
    #[test]
    fn the_cells_of_a_record_count_in_the_memory_budget() {
        let mut mul_blank = [0_u16; 2].to_vec();
        mul_blank.extend(vec![15_u16; 32_764]);
        mul_blank.push(32_763);
        let data: Vec<u8> = mul_blank.iter().flat_map(|v| v.to_le_bytes()).collect();
        let sheet = [(kind::MUL_BLANK, data)];
        let read = |budget| {
            let options = ReadOptions::default().memory_budget(budget);
            let mut reader = Reader::open(book(&globals_with_bold_xf(), &sheet), options)?;
            reader.select_sheet(0)?;
            reader.next_row().map(|row| row.is_none())
        };
        assert!(read(crate::DEFAULT_MEMORY_BUDGET).unwrap());
        let error = read(crate::MIN_MEMORY_BUDGET).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded, "{error}");
    }

    // Spec §5.2, §10.1: the masters of the shared Formulas of the Sheet
    // stay in RAM, inside the Memory Budget; choosing a Sheet gives their
    // memory back.
    #[test]
    fn the_masters_of_shared_formulas_count_in_the_memory_budget() {
        let options = || ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = Reader::open(
            book(&globals_with_bold_xf(), &masters(3_000, 400)),
            options(),
        )
        .unwrap();
        reader.select_sheet(0).unwrap();
        let error = loop {
            match reader.next_row() {
                Ok(Some(_)) => {}
                Ok(None) => panic!("the masters fit"),
                Err(error) => break error,
            }
        };
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);

        let mut reader = Reader::open(
            book(&globals_with_bold_xf(), &masters(1_400, 400)),
            options(),
        )
        .unwrap();
        for _ in 0..3 {
            reader.select_sheet(0).unwrap();
            let mut count = 0;
            while reader.next_row().unwrap().is_some() {
                count += 1;
            }
            assert_eq!(count, 1_400);
        }
    }

    // Spec §9.2 (#523 8.17 R52): a master whose `cce` is past the record
    // keeps no Ptg, and the bytes of its record are not kept unaccounted:
    // 300 ShrFmla of 8,224 bytes ([MS-XLS] 2.1.4) with `cce` 0xFFFF fit
    // in the minimum Memory Budget.
    #[test]
    fn a_master_past_its_record_keeps_nothing() {
        let sheet: Vec<_> = (0..300)
            .flat_map(|row| {
                [
                    formula(row, 0, 1.0_f64.to_le_bytes(), 5, &exp(row, 0)),
                    shr_fmla([row, row], [0, 0], 0xFFFF, &[0x1E; 8_224 - 10]),
                ]
            })
            .collect();
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = Reader::open(book(&globals_with_bold_xf(), &sheet), options).unwrap();
        reader.select_sheet(0).unwrap();
        let mut count = 0;
        while reader.next_row().unwrap().is_some() {
            count += 1;
        }
        assert_eq!(count, 300);
    }

    // Spec §9.2 (#523 8.17 R52): a second master of the same Cell, between
    // its Formula and its String record, replaces the first one and gives
    // its memory back: 3,000 of 400 bytes fit in the minimum Memory Budget.
    #[test]
    fn a_replaced_master_gives_its_memory_back() {
        let (_, shared) = masters(1, 400).remove(1);
        let mut sheet = vec![formula(0, 0, other(0, 0), 5, &exp(0, 0))];
        sheet.extend((0..3_000).map(|_| (kind::SHR_FMLA, shared.clone())));
        sheet.push(string("t"));
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = Reader::open(book(&globals_with_bold_xf(), &sheet), options).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        assert!(row.get(0).unwrap().has_formula());
    }

    // Spec §9.2 (user decisions 4.32): a FormulaValue of an unknown type, a
    // boolean other than 0 and 1, an error code outside BErr or a number
    // that is not finite is broken, as in BoolErr and Number; so is a
    // String Cached Result without its String record.
    #[test]
    fn broken_formula_cells_are_corrupt() {
        let a1 = [0x1E, 1, 0];
        let cases: [&[(u16, Vec<u8>)]; 7] = [
            &[formula(0, 0, other(4, 0), 3, &a1)],
            &[formula(0, 0, other(1, 2), 3, &a1)],
            &[formula(0, 0, other(2, 0x30), 3, &a1)],
            &[formula(0, 0, f64::INFINITY.to_le_bytes(), 3, &a1)],
            &[formula(0, 0, other(0, 0), 3, &a1)],
            &[formula(0, 0, other(0, 0), 3, &a1), number(0, 1, 15, 1.0)],
            &[
                formula(0, 0, other(0, 0), 3, &a1),
                (kind::STRING, vec![5, 0, 0, b'a']),
            ],
        ];
        for (case, sheet) in cases.iter().enumerate() {
            let error = rows_of(book(&globals_with_bold_xf(), sheet)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "case {case}: {error}");
            assert_eq!(error.location().row(), Some(0), "case {case}: {error}");
            assert_eq!(error.location().column(), Some(0), "case {case}: {error}");
        }
    }

    // Spec §8.4 (user decision 4.28): a BoolErr without a known value and a
    // Number, an RK or a MulRk entry that is not finite ([MS-XLS] 2.5.217:
    // the 30 high bits of an f64 can be an infinity or a NaN) are broken;
    // spec §9.0: a Cell present past the grid is broken, an empty Cell
    // without Style past the grid is ignored.
    #[test]
    fn broken_cells_are_corrupt() {
        let mut mul_rk = [0_u16, 0, 15]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        mul_rk.extend(0x7FF8_0000_u32.to_le_bytes());
        mul_rk.extend(0_u16.to_le_bytes());
        let cases: [&[(u16, Vec<u8>)]; 9] = [
            &[bool_err(0, 0, 0x30, 1)],
            &[bool_err(0, 0, 2, 0)],
            &[bool_err(0, 0, 0, 2)],
            &[number(0, 0, 15, f64::NAN)],
            &[number(0, 0, 15, f64::INFINITY)],
            &[rk(0, 0, 0x7FF0_0000)],
            &[rk(0, 0, 0xFFF8_0000)],
            &[(kind::MUL_RK, mul_rk)],
            &[number(0, 256, 15, 1.0)],
        ];
        for (case, sheet) in cases.iter().enumerate() {
            let error = rows_of(book(&globals_with_bold_xf(), sheet)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "case {case}: {error}");
            assert_eq!(error.location().sheet(), Some("Sheet1"), "case {case}");
        }
        // Spec §9.0, §9.2 (#296): a MulBlank whose entries go past column
        // 65,535 is past the grid, not out of order.
        let mut past = [0_u16, 65_535]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        past.extend([15_u16, 15, 0].iter().flat_map(|v| v.to_le_bytes()));
        let error = rows_of(book(&globals_with_bold_xf(), &[(kind::MUL_BLANK, past)])).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert!(error.to_string().contains("past the grid"), "{error}");
        // Spec §8.3 (#296): a Cell record cut short is broken in its Cell
        // once the Cell is read, in its Sheet before.
        let mut short = number(3, 2, 15, 1.0);
        short.1.truncate(8);
        let error = rows_of(book(&globals_with_bold_xf(), &[short])).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        let at = error.location();
        assert_eq!(
            (at.sheet(), at.row(), at.column()),
            (Some("Sheet1"), Some(3), Some(2))
        );
        let error =
            rows_of(book(&globals_with_bold_xf(), &[(kind::NUMBER, vec![3, 0])])).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().sheet(), Some("Sheet1"));
        let sheet = [number(0, 0, 15, 1.0), (kind::BLANK, cell(0, 300, 15))];
        let rows = rows_of(book(&globals_with_bold_xf(), &sheet)).unwrap();
        assert_eq!(shown(&rows), [row(0, &[(0, Value::Number(1.0))])]);
        let sheet = [(kind::BLANK, cell(0, 300, 16))];
        let error = rows_of(book(&globals_with_bold_xf(), &sheet)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }

    // Spec §8.3 (#296): a Cell record cut short after its row and column,
    // before its XF, is broken in its Cell; a ColInfo cut short in its
    // Sheet.
    #[test]
    fn records_cut_short_name_what_is_known() {
        let kinds = [
            kind::NUMBER,
            kind::RK,
            kind::BOOL_ERR,
            kind::BLANK,
            kind::LABEL_SST,
            kind::LABEL,
            kind::RSTRING,
            kind::FORMULA,
        ];
        for record in kinds {
            for len in [4, 5] {
                let mut data = cell(3, 2, 15);
                data.truncate(len);
                let error = rows_of(book(&globals_with_bold_xf(), &[(record, data)])).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::Corrupt, "{record:#x} {len}");
                let at = error.location();
                assert_eq!(
                    (at.sheet(), at.row(), at.column()),
                    (Some("Sheet1"), Some(3), Some(2)),
                    "{record:#x} {len}: {error}"
                );
            }
        }
        let mut short = col_info(0, 1, 256, false);
        short.1.truncate(6);
        let globals = globals_with_bold_xf();
        let mut reader = Reader::open(book(&globals, &[short]), ReadOptions::default()).unwrap();
        let error = reader.select_sheet(0).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
        assert_eq!(error.location().sheet(), Some("Sheet1"), "{error}");
    }

    // Spec §8.4, §9.2: an XF index past the XF records is XF 15, for the
    // Style and for what its Number Format makes of a serial.
    #[test]
    fn an_xf_past_the_records_reads_dates_as_xf_15() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        globals[default_fonts().len() + 15] = (kind::XF, cell_xf(0, 14).to_vec());
        let rows = rows_of(book(&globals, &[number(0, 0, 99, 45_352.0)])).unwrap();
        let date = crate::Date::new(2024, 3, 1).unwrap();
        assert_eq!(shown(&rows), [row(0, &[(0, Value::Date(date))])]);
    }

    // Spec §5.1: a Number in a date format is a Date, a DateTime or a
    // Duration, in the date system of the Workbook ([MS-XLS] 2.4.77
    // Date1904); with `raw_dates` it stays a Number (spec §6).
    #[test]
    fn numbers_in_date_formats_are_dates() {
        let sheet = [
            number(0, 0, 16, 45_352.0),
            number(0, 1, 17, 45_352.5),
            rk(0, 2, rk_float(1.5)),
        ];
        let sheet = {
            let mut sheet = sheet.to_vec();
            // The RK in XF 18, the Duration format.
            sheet[2].1[4..6].copy_from_slice(&18_u16.to_le_bytes());
            sheet
        };
        for (date1904, first) in [(false, (2024, 3, 1)), (true, (2028, 3, 2))] {
            let mut globals = default_fonts();
            if date1904 {
                globals.push((kind::DATE_1904, vec![1, 0]));
            }
            globals.extend(default_xfs());
            for format in [14, 22, 46] {
                globals.push((kind::XF, cell_xf(0, format).to_vec()));
            }
            let rows = rows_of(book(&globals, &sheet)).unwrap();
            let (y, m, d) = first;
            let date = crate::Date::new(y, m, d).unwrap();
            assert_eq!(
                shown(&rows),
                [row(
                    0,
                    &[
                        (0, Value::Date(date)),
                        (
                            1,
                            Value::DateTime(crate::DateTime::new(date, 12, 0, 0, 0).unwrap())
                        ),
                        (
                            2,
                            Value::Duration(crate::Duration::from_micros(36 * 3_600_000_000))
                        ),
                    ]
                )],
                "date1904 {date1904}"
            );
            let options = ReadOptions::default().raw_dates(true);
            let mut reader = Reader::open(book(&globals, &sheet), options).unwrap();
            reader.select_sheet(0).unwrap();
            let raw = reader.next_row().unwrap().unwrap().to_row();
            assert_eq!(raw.get(0).unwrap().value(), Value::Number(45_352.0));
        }
    }

    /// The Cells of every Sheet of `rows`, as (Sheet, row, column, Value).
    type Cells = Vec<(usize, u32, u16, String)>;

    /// The Cells of the Excel fixture `name`.xls and `name`.xlsx, each with
    /// its Value and Formula.
    fn excel_cells(name: &str) -> (Cells, Cells) {
        let mut xls =
            Reader::open(fixture(&format!("{name}.xls")), ReadOptions::default()).unwrap();
        let mut xlsx =
            crate::xlsx::Reader::open(fixture(&format!("{name}.xlsx")), ReadOptions::default())
                .unwrap();
        let (mut from_xls, mut from_xlsx) = (Vec::new(), Vec::new());
        for sheet in 0..xls.sheets().unwrap().len() {
            xls.select_sheet(sheet).unwrap();
            let shown =
                |cell: crate::CellRef<'_>| format!("{:?} {:?}", cell.value(), cell.formula());
            while let Some(row) = xls.next_row().unwrap() {
                for (column, cell) in row.cells() {
                    from_xls.push((sheet, row.index(), column, shown(cell)));
                }
            }
            xlsx.select_sheet(sheet).unwrap();
            while let Some(row) = xlsx.next_row().unwrap() {
                for (column, cell) in row.cells() {
                    from_xlsx.push((sheet, row.index(), column, shown(cell)));
                }
            }
        }
        (from_xls, from_xlsx)
    }

    // Spec §5.1, §9.0, §9.2: the same Workbooks saved by Excel desktop as
    // xls and as xlsx give the same Values (`values`, `dates-1900`,
    // `dates-1904`; README of the fixtures).
    #[test]
    fn excel_workbooks_give_the_values_of_their_xlsx() {
        for name in [
            "values",
            "dates-1900",
            "dates-1904",
            "styles",
            "merged",
            "properties",
            "protection-sheet",
        ] {
            let (xls, xlsx) = excel_cells(name);
            assert!(!xls.is_empty(), "{name}");
            assert_eq!(xls, xlsx, "{name}");
        }
    }

    /// A [MS-XLS] 2.4.265 SST record with `strings`, all compressed.
    fn sst(strings: &[&str]) -> (u16, Vec<u8>) {
        let count = u32::try_from(strings.len()).unwrap();
        let mut data = [count, count]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        for text in strings {
            data.extend(u16::try_from(text.len()).unwrap().to_le_bytes());
            data.push(0);
            data.extend(text.bytes());
        }
        (kind::SST, data)
    }

    /// A Cell record with `text` as an [MS-XLS] 2.5.294 `XLUnicodeString`,
    /// in UTF-16, then `tail`.
    fn text_cell(kind: u16, row: u16, column: u16, text: &str, tail: &[u8]) -> (u16, Vec<u8>) {
        let mut data = cell(row, column, 15);
        let units: Vec<u16> = text.encode_utf16().collect();
        data.extend(u16::try_from(units.len()).unwrap().to_le_bytes());
        data.push(1);
        data.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
        data.extend(tail);
        (kind, data)
    }

    /// A [MS-XLS] 2.4.149 `LabelSst` record.
    fn label_sst(row: u16, column: u16, index: u32) -> (u16, Vec<u8>) {
        let mut data = cell(row, column, 15);
        data.extend(index.to_le_bytes());
        (kind::LABEL_SST, data)
    }

    // Spec §9.2 (user decision 4.28): Strings from LabelSst through the
    // Shared Strings Table, and from Label ([MS-XLS] 2.4.148) and RString
    // (documentation of OpenOffice.org), whose format runs are ignored; an
    // index past the table is broken, with the Cell.
    #[test]
    fn string_cells_are_read() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        globals.push(sst(&["first", "", "third"]));
        let runs = [1, 0, 0, 0, 0, 0];
        let sheet = [
            label_sst(0, 0, 2),
            label_sst(0, 1, 1),
            text_cell(kind::LABEL, 0, 2, "€ label", &[]),
            text_cell(kind::RSTRING, 1, 0, "日本 rich", &runs),
            label_sst(1, 1, 0),
        ];
        let rows = rows_of(book(&globals, &sheet)).unwrap();
        assert_eq!(
            shown(&rows),
            [
                row(
                    0,
                    &[
                        (0, Value::String("third")),
                        (1, Value::String("")),
                        (2, Value::String("€ label"))
                    ]
                ),
                row(
                    1,
                    &[(0, Value::String("日本 rich")), (1, Value::String("first"))]
                ),
            ]
        );
        let error = rows_of(book(&globals, &[label_sst(4, 3, 3)])).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(
            (error.location().row(), error.location().column()),
            (Some(4), Some(3))
        );
    }

    // Spec §5.3, §9.2: `styles`, `theme-colors`, `underline` and `script` saved
    // by Excel desktop as xls and as xlsx give the same Style on every Cell,
    // the colours too: XFExt holds the exact ones, with the theme of the Theme
    // record. In `indent` XFExt holds the indents above 15 (#827 11.3b).
    #[test]
    fn excel_styles_match_their_xlsx() {
        for name in ["styles", "theme-colors", "underline", "indent", "script"] {
            xls_matches_xlsx(name, None);
        }
        let scripts: Vec<_> = fixture_styles("script.xls")
            .iter()
            .filter_map(|style| style.font.script)
            .collect();
        for script in [Script::Superscript, Script::Subscript] {
            assert!(scripts.contains(&script), "{script:?}: {scripts:?}");
        }
        let indents: Vec<_> = fixture_styles("indent.xls")
            .iter()
            .filter_map(|style| style.indent)
            .collect();
        for indent in [1, 2, 15, 16, 250] {
            assert!(indents.contains(&indent), "{indent}: {indents:?}");
        }
    }

    // Spec §9.2 (#792 10.6a, 10.6b): the rules of `XFCRC` and of an empty
    // `Theme`, one case per file of `xf-ext/` (`scripts/xf_ext_probes.py`),
    // give the colours of what Excel desktop resaved as xlsx. B1 is the fill
    // of XFExt (`123457`) or of the palette, E1 a theme colour.
    #[test]
    fn excel_xf_ext_workbook_rules_match_excel() {
        let (exact, palette) = (Color::rgb(0x12, 0x34, 0x57), Color::rgb(0, 0x33, 0x66));
        let current = Color::rgb(0x44, 0xB3, 0xE1);
        let office_2007 = Color::rgb(0x95, 0xB3, 0xD7);
        let ignored = Color::rgb(0x33, 0xCC, 0xCC);
        for (name, b1, e1) in [
            ("crc", palette, ignored),
            ("count", palette, ignored),
            ("no-crc", palette, ignored),
            ("ext-first", palette, current),
            ("two-crc-bad-first", exact, current),
            ("two-crc-bad-last", exact, current),
            ("theme-124226", exact, office_2007),
            ("theme-123820", exact, office_2007),
        ] {
            let name = format!("xf-ext/{name}");
            xls_matches_xlsx(&name, Some(GRADIENT));
            let fills = fills_of_row(&format!("{name}.xls"), 0);
            assert_eq!((fills[1], fills[4]), (Some(b1), Some(e1)), "{name}");
        }
    }

    /// B6 of the `xf-ext` fixtures: a gradient, that only `XFExt` tells. It
    /// stays the solid colour of the XF, while the xlsx has no fill.
    const GRADIENT: (u32, u16) = (5, 1);

    // Spec §9.2 (#792 10.6b): the rules of one Cell, in `xf-ext/cells.xls`:
    // of two XFExt of an XF the last value of a property wins, and an
    // automatic colour is absent.
    #[test]
    fn excel_xf_ext_cell_rules_match_excel() {
        xls_matches_xlsx("xf-ext/cells", Some(GRADIENT));
        let b = |row| fills_of_row("xf-ext/cells.xls", row)[1];
        assert_eq!(
            [b(1), b(2), b(3), b(4), b(5)],
            [
                Some(Color::rgb(0, 0xFF, 0)),
                Some(Color::rgb(0x12, 0x34, 0x59)),
                None,
                None,
                Some(Color::rgb(0xFF, 0, 0)),
            ]
        );
    }

    /// The fill of each Cell of row `at` (from 0) of the fixture `name`.
    fn fills_of_row(name: &str, at: u32) -> Vec<Option<Color>> {
        let mut reader = Reader::open(fixture(name), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let mut styles = Vec::new();
        while let Some(row) = reader.next_row().unwrap() {
            if row.index() == at {
                styles.extend(row.cells().map(|(_, cell)| cell.style()));
            }
        }
        let fill = |&id| reader.style(id).unwrap().fill;
        styles.iter().map(fill).collect()
    }

    /// Every Cell of `name`.xls but `except` has the Style it has in
    /// `name`.xlsx.
    fn xls_matches_xlsx(name: &str, except: Option<(u32, u16)>) {
        let mut xls =
            Reader::open(fixture(&format!("{name}.xls")), ReadOptions::default()).unwrap();
        let mut xlsx =
            crate::xlsx::Reader::open(fixture(&format!("{name}.xlsx")), ReadOptions::default())
                .unwrap();
        xls.select_sheet(0).unwrap();
        xlsx.select_sheet(0).unwrap();
        let (mut ids_xls, mut ids_xlsx) = (Vec::new(), Vec::new());
        while let Some(row) = xls.next_row().unwrap() {
            ids_xls.extend(row.cells().map(|(c, cell)| (row.index(), c, cell.style())));
        }
        while let Some(row) = xlsx.next_row().unwrap() {
            ids_xlsx.extend(row.cells().map(|(c, cell)| (row.index(), c, cell.style())));
        }
        let from_xls: Vec<_> = ids_xls
            .into_iter()
            .map(|(r, c, id)| (r, c, xls.style(id).unwrap().clone()))
            .collect();
        let from_xlsx: Vec<_> = ids_xlsx
            .into_iter()
            .map(|(r, c, id)| (r, c, xlsx.style(id).unwrap().clone()))
            .collect();
        let differ: Vec<_> = from_xls
            .iter()
            .zip(&from_xlsx)
            .filter(|(a, b)| a != b && Some((a.0, a.1)) != except)
            .collect();
        assert!(differ.is_empty(), "{differ:#?}");
        assert_eq!(from_xls.len(), from_xlsx.len());
    }

    // Spec §5.4, §9.2: the widths that Excel saved in
    // `column-widths-arial10.xls` (README of the fixtures) give the pixels
    // Excel shows: `coldx` is the xlsx `width` × 256; the default width
    // writes no ColInfo. The rows still read after the widths.
    #[test]
    fn excel_column_widths_give_the_pixels_excel_shows() {
        let mut reader =
            Reader::open(fixture("column-widths-arial10.xls"), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let widths = reader.column_widths().unwrap();
        let pixels: Vec<_> = (0..11).map(|column| widths.get_pixels(column)).collect();
        assert_eq!(
            pixels,
            [
                Some(0),
                Some(6),
                Some(12),
                Some(19),
                None,
                Some(75),
                Some(114),
                Some(355),
                Some(705),
                Some(1790),
                None
            ]
        );
        let mut rows = 0;
        while reader.next_row().unwrap().is_some() {
            rows += 1;
        }
        assert!(rows > 0);
        assert_eq!(reader.column_widths().unwrap().get_pixels(6), Some(114));
    }

    /// A [MS-XLS] 2.4.53 `ColInfo` record, hidden or not.
    fn col_info(first: u16, last: u16, coldx: u16, hidden: bool) -> (u16, Vec<u8>) {
        let data = [first, last, coldx, 15, u16::from(hidden), 0];
        (
            kind::COL_INFO,
            data.iter().flat_map(|v| v.to_le_bytes()).collect(),
        )
    }

    /// The width in pixels of columns 0 to 255 of the only Sheet of
    /// `bytes`.
    fn widths_of(bytes: Cursor<Vec<u8>>) -> Result<Vec<Option<u16>>> {
        let mut reader = Reader::open(bytes, ReadOptions::default())?;
        reader.select_sheet(0)?;
        let widths = reader.column_widths()?;
        Ok((0..=255).map(|column| widths.get_pixels(column)).collect())
    }

    // Spec §5.4, §9.2: ColInfo as `<col>` in xlsx (§9.1): `fHidden` is 0
    // pixels, a range that ends past the grid stops at it, one that starts
    // past it is skipped; backward ranges are ignored and ranges out of
    // order sorted (user decision, #296); overlapping ranges are broken, in
    // `select_sheet`.
    #[test]
    fn column_widths_follow_the_rules_of_xlsx() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let sheet = [
            col_info(0, 1, 4169, false),
            col_info(2, 2, 4169, true),
            col_info(250, 300, 2742, false),
            col_info(301, 400, 2742, false),
            number(0, 0, 15, 1.0),
        ];
        let widths = widths_of(book(&globals, &sheet)).unwrap();
        let mut expected = vec![None; 256];
        expected[0] = Some(114);
        expected[1] = Some(114);
        expected[2] = Some(0);
        for width in &mut expected[250..] {
            *width = Some(75);
        }
        assert_eq!(widths, expected);
        let sheet = [
            col_info(4, 5, 4169, false),
            col_info(3, 2, 2742, false),
            col_info(0, 1, 2742, false),
        ];
        let widths = widths_of(book(&globals, &sheet)).unwrap();
        let mut expected = vec![None; 256];
        expected[0] = Some(75);
        expected[1] = Some(75);
        expected[4] = Some(114);
        expected[5] = Some(114);
        assert_eq!(widths, expected);
        let sheet = [col_info(0, 3, 256, false), col_info(3, 5, 256, false)];
        let mut reader = Reader::open(book(&globals, &sheet), ReadOptions::default()).unwrap();
        let error = reader.select_sheet(0).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
        assert_eq!(error.location().sheet(), Some("Sheet1"));
    }

    // Spec §9.2 (user decision, #827 11.3d): the default width counts
    // wherever it is, with the Cells in order or not, but in a nested
    // substream; a record cut short is broken, as every other.
    #[test]
    fn the_default_width_is_read_wherever_it_is() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let default = |sheet: &[(u16, Vec<u8>)]| -> Result<Option<u16>> {
            let mut reader = Reader::open(book(&globals, sheet), ReadOptions::default())?;
            reader.select_sheet(0)?;
            let pixels = reader.column_widths()?.default_width_pixels();
            while reader.next_row()?.is_some() {}
            Ok(pixels)
        };
        let width = |kind, value: u16| (kind, value.to_le_bytes().to_vec());
        let dx = || width(kind::DX_GCOL, 2742);
        let cells = || [number(0, 0, 15, 1.0), number(1, 0, 15, 2.0)];
        let [first, second] = cells();
        // The last record before the EOF, which ends the stream.
        for sheet in [
            vec![dx()],
            vec![first.clone(), dx()],
            vec![second.clone(), first.clone(), dx()],
            vec![dx(), second, first.clone()],
            vec![first.clone(), dx(), width(kind::DEF_COL_WIDTH, 20)],
        ] {
            assert_eq!(default(&sheet).unwrap(), Some(75), "{sheet:?}");
        }
        let nested = [
            first.clone(),
            (kind::BOF, vec![0x00, 0x06, 0x20, 0x00]),
            dx(),
            (kind::EOF, Vec::new()),
        ];
        assert_eq!(default(&nested).unwrap(), None);
        for kind in [kind::DEF_COL_WIDTH, kind::DX_GCOL] {
            for sheet in [
                vec![(kind, vec![10]), first.clone()],
                vec![first.clone(), (kind, vec![10])],
            ] {
                let error = default(&sheet).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::Corrupt, "{sheet:?}");
                assert_eq!(error.location().sheet(), Some("Sheet1"));
            }
        }
    }

    // Spec §5.4, §9.2 (user decision, #792 10.3d): the widths after the
    // data, or between the Cells, are read by `select_sheet` as those before
    // them, whether the Cells come in order or not; those of a nested
    // substream do not count, and one cut short is broken.
    #[test]
    fn column_widths_after_the_data_are_read() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let before = col_info(3, 3, 4169, false);
        let after = [
            col_info(1, 1, 4169, true),
            (kind::BOF, vec![0x00, 0x06, 0x20, 0x00]),
            col_info(5, 5, 4169, false),
            (kind::EOF, Vec::new()),
            col_info(0, 0, 2742, false),
        ];
        let cells = [number(0, 0, 15, 1.0), number(1, 0, 15, 2.0)];
        let expected: Vec<_> = (0..=255)
            .map(|column| match column {
                0 => Some(75),
                1 => Some(0),
                3 => Some(114),
                _ => None,
            })
            .collect();
        for order in [[0, 1], [1, 0]] {
            let mut sheet = vec![before.clone(), cells[order[0]].clone(), after[0].clone()];
            sheet.push(cells[order[1]].clone());
            sheet.extend_from_slice(&after[1..]);
            let widths = widths_of(book(&globals, &sheet)).unwrap();
            assert_eq!(widths, expected, "{order:?}");
            let rows = rows_of(book(&globals, &sheet)).unwrap();
            let expected = [
                row(0, &[(0, Value::Number(1.0))]),
                row(1, &[(0, Value::Number(2.0))]),
            ];
            assert_eq!(shown(&rows), expected, "{order:?}");

            sheet.push(col_info(2, 3, 256, false));
            let error = widths_of(book(&globals, &sheet)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
            assert_eq!(error.location().sheet(), Some("Sheet1"), "{error}");

            sheet.pop();
            let mut short = col_info(4, 4, 256, false);
            short.1.truncate(6);
            sheet.push(short);
            let error = rows_of(book(&globals, &sheet)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
            assert_eq!(error.location().sheet(), Some("Sheet1"), "{error}");
        }
    }

    // Spec §5.4: the widths of the phase 1 checklist read back in
    // characters, rounded to the pixel as Excel shows them (15.5 is 15.57,
    // the default 8.43 is no width), from the xls Writer and from
    // `excel-05-widths.xls`, resaved by Excel desktop.
    #[test]
    fn written_widths_read_back() {
        let widths = [0.0, 0.5, 1.0, 2.0, 8.43, 10.0, 15.5, 50.0, 100.0, 255.0];
        let columns: Vec<(u16, f64)> = (0..).zip(widths).collect();
        let mut writer =
            crate::xls::Writer::create(Vec::new(), crate::WriteOptions::default()).unwrap();
        writer.start_sheet("Widths", &columns).unwrap();
        let written = Cursor::new(writer.finish().unwrap());
        let resaved = Cursor::new(
            std::fs::read(format!(
                "{}/tests/files/excel/excel-05-widths.xls",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap(),
        );
        let expected = [
            Some(0.0),
            Some(0.5),
            Some(1.0),
            Some(2.0),
            None,
            Some(10.0),
            Some(15.57),
            Some(50.0),
            Some(100.0),
            Some(255.0),
        ];
        for bytes in [written, resaved] {
            let mut reader = Reader::open(bytes, ReadOptions::default()).unwrap();
            reader.select_sheet(0).unwrap();
            let read = reader.column_widths().unwrap();
            let shown: Vec<_> = (0..10)
                .map(|column| read.get(column).map(|c| (c * 100.0).round() / 100.0))
                .collect();
            assert_eq!(shown, expected);
        }
    }

    // Spec §5.5, §9.2: `merged` saved by Excel desktop as xls and as xlsx
    // gives the same merged ranges, after the last row.
    #[test]
    fn excel_merged_ranges_match_their_xlsx() {
        let mut xls = Reader::open(fixture("merged.xls"), ReadOptions::default()).unwrap();
        let mut xlsx =
            crate::xlsx::Reader::open(fixture("merged.xlsx"), ReadOptions::default()).unwrap();
        xls.select_sheet(0).unwrap();
        xlsx.select_sheet(0).unwrap();
        while xls.next_row().unwrap().is_some() {}
        while xlsx.next_row().unwrap().is_some() {}
        let expected = xlsx.merged_ranges().unwrap().to_vec();
        assert!(expected.len() >= 4);
        assert_eq!(xls.merged_ranges().unwrap(), expected);
    }

    /// A [MS-XLS] 2.4.168 `MergeCells` record with `ranges` as (first row,
    /// last row, first column, last column), and `cmcs` as its count.
    fn merge_cells(cmcs: u16, ranges: &[[u16; 4]]) -> (u16, Vec<u8>) {
        let mut data = cmcs.to_le_bytes().to_vec();
        data.extend(ranges.iter().flatten().flat_map(|v| v.to_le_bytes()));
        (kind::MERGE_CELLS, data)
    }

    fn range(first_row: u32, first_column: u16, last_row: u32, last_column: u16) -> CellRange {
        CellRange::new(first_row, first_column, last_row, last_column).unwrap()
    }

    // Spec §5.5, §9.2: MergeCells as `<mergeCell>` in xlsx (§9.1): after the
    // last row; the ranges present count, not `cmcs`; a backward range is
    // normalised, one of a single Cell skipped, one past the grid broken.
    #[test]
    fn merged_ranges_follow_the_rules_of_xlsx() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let sheet = [
            number(0, 0, 15, 1.0),
            merge_cells(9, &[[0, 0, 0, 3], [5, 2, 4, 1], [7, 7, 7, 7]]),
            merge_cells(1, &[[10, 20, 0, 255]]),
        ];
        let mut reader = Reader::open(book(&globals, &sheet), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        assert_eq!(reader.merged_ranges().unwrap_err().kind(), ErrorKind::Usage);
        while reader.next_row().unwrap().is_some() {}
        assert_eq!(
            reader.merged_ranges().unwrap(),
            [range(0, 0, 0, 3), range(2, 1, 5, 4), range(10, 0, 20, 255)]
        );
        let sheet = [merge_cells(1, &[[0, 1, 0, 256]])];
        let error = rows_of(book(&globals, &sheet)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
    }

    // Spec §9.2 (#827 11.12b); [MS-XLS] 2.4.346 Window2, 2.4.189 Pane: the
    // panes of the first window, if `fFrozenRt` says they are frozen, with
    // the Cells in order or not, or without any.
    #[test]
    fn the_frozen_panes_are_those_of_the_first_window() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let window = |flags: u16| {
            let mut data = flags.to_le_bytes().to_vec();
            data.resize(18, 0);
            (kind::WINDOW2, data)
        };
        let pane = |x: u16, y: u16| {
            let data = [x, y, y, x, 0].into_iter().flat_map(u16::to_le_bytes);
            (kind::PANE, data.collect())
        };
        // `fFrozenRt`, with and without `fFrozenNoSplit`.
        let (frozen, split_before) = (window(0x01BE), window(0x00BE));
        let split = window(0x00B6);
        for (records, expected) in [
            (vec![frozen.clone(), pane(1, 2)], (2, 1)),
            (vec![split_before, pane(0, 1)], (1, 0)),
            (vec![frozen.clone(), pane(255, 65_535)], (65_535, 255)),
            (vec![split.clone(), pane(0, 1200)], (0, 0)),
            // Excel saves this for panes past the grid of xls.
            (vec![frozen.clone()], (0, 0)),
            (vec![pane(1, 2), frozen.clone()], (0, 0)),
            (vec![frozen.clone(), pane(256, 1)], (1, 0)),
            // A second window.
            (
                vec![frozen.clone(), pane(0, 1), frozen.clone(), pane(0, 3)],
                (1, 0),
            ),
            (vec![split, frozen.clone(), pane(0, 3)], (0, 0)),
            (vec![frozen.clone(), frozen.clone(), pane(0, 3)], (0, 0)),
            // Records cut short.
            (vec![(kind::WINDOW2, vec![0xBE]), pane(0, 1)], (0, 0)),
            (vec![frozen, (kind::PANE, vec![0, 0, 1])], (0, 0)),
            (vec![], (0, 0)),
        ] {
            let ordered = [number(0, 0, 15, 1.0), number(1, 0, 15, 1.0)];
            let backwards = [number(1, 0, 15, 1.0), number(0, 0, 15, 1.0)];
            for cells in [&ordered[..], &backwards, &[]] {
                let sheet: Vec<_> = cells.iter().cloned().chain(records.clone()).collect();
                let mut reader =
                    Reader::open(book(&globals, &sheet), ReadOptions::default()).unwrap();
                reader.select_sheet(0).unwrap();
                while reader.next_row().unwrap().is_some() {}
                assert_eq!(reader.frozen_panes().unwrap(), expected, "{records:?}");
            }
        }
    }

    // Spec §9.2 (#827 11.12d); [MS-XLS] 2.4.257 Setup: `fPortrait`, unless
    // `fNoPls` or `fNoOrient` say that it counts for nothing (tried in Excel
    // on 2026-12-26), before the Cells or after them.
    #[test]
    fn the_page_orientation_is_that_of_the_first_setup() {
        use PageOrientation::{Landscape, Portrait};
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let setup = |flags: u16| {
            let mut data = [9, 100, 1, 1, 1, flags]
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>();
            data.resize(34, 0);
            (kind::SETUP, data)
        };
        for (records, expected) in [
            (vec![setup(0x02)], Some(Portrait)),
            (vec![setup(0x00)], Some(Landscape)),
            // `fLeftToRight` and `fUsePage` say nothing.
            (vec![setup(0x81)], Some(Landscape)),
            (vec![setup(0x06)], None),
            (vec![setup(0x04)], None),
            (vec![setup(0x42)], None),
            (vec![setup(0x40)], None),
            (vec![setup(0x00), setup(0x02)], Some(Landscape)),
            (vec![setup(0x04), setup(0x00)], None),
            // Cut short before and in the flags.
            (vec![(kind::SETUP, vec![0; 10])], None),
            (vec![(kind::SETUP, vec![0; 11])], None),
            (vec![(kind::SETUP, vec![0; 11]), setup(0x00)], None),
            (vec![], None),
        ] {
            let ordered = [number(0, 0, 15, 1.0), number(1, 0, 15, 1.0)];
            let backwards = [number(1, 0, 15, 1.0), number(0, 0, 15, 1.0)];
            for cells in [&ordered[..], &backwards, &[]] {
                for sheet in [
                    [cells, &records[..]].concat(),
                    [&records[..], cells].concat(),
                ] {
                    let mut reader =
                        Reader::open(book(&globals, &sheet), ReadOptions::default()).unwrap();
                    reader.select_sheet(0).unwrap();
                    while reader.next_row().unwrap().is_some() {}
                    let found = reader.page_orientation().unwrap();
                    assert_eq!(found, expected, "{records:?}");
                }
            }
        }
    }

    // Spec §9.2: a nested substream (an embedded chart, [MS-XLS] 2.1.7.20.5
    // OBJ, CHART) is skipped up to its EOF without touching the Cells.
    #[test]
    fn nested_substreams_are_skipped() {
        let mut globals = default_fonts();
        globals.extend(default_xfs());
        let chart_bof = (kind::BOF, vec![0x00, 0x06, 0x20, 0x00]);
        let sheet = [
            number(0, 1, 15, 1.0),
            chart_bof.clone(),
            number(0, 0, 15, 9.0),
            chart_bof,
            (kind::EOF, Vec::new()),
            number(5, 5, 15, 9.0),
            (kind::EOF, Vec::new()),
            number(1, 0, 15, 2.0),
        ];
        let rows = rows_of(book(&globals, &sheet)).unwrap();
        assert_eq!(
            shown(&rows),
            [
                row(0, &[(1, Value::Number(1.0))]),
                row(1, &[(0, Value::Number(2.0))])
            ]
        );
    }

    // Spec §9.2 (user decision, #792 10.3d): Cells repeated and out of order
    // read as Excel desktop reads them (`repeated-cells`; README of the
    // fixtures): the first Cell with a content, the last blank one. Unlike
    // Excel, which drops the entries of a MulRk and of a MulBlank from the
    // first one whose place is taken, the others are read (B10, C10, C23,
    // C24): they are repeated nowhere.
    #[test]
    fn repeated_cells_read_as_in_excel() {
        macro_rules! cells {
            ($reader:expr) => {{
                let mut reader = $reader.unwrap();
                reader.select_sheet(0).unwrap();
                let mut cells = Vec::new();
                while let Some(row) = reader.next_row().unwrap() {
                    for (column, cell) in row.cells() {
                        let shown = format!("{:?} {:?}", cell.value(), cell.formula());
                        cells.push((row.index(), column, shown, cell.style()));
                    }
                }
                cells
                    .into_iter()
                    .map(|(row, column, shown, id)| {
                        (row, column, shown, reader.style(id).unwrap().fill)
                    })
                    .collect::<Vec<_>>()
            }};
        }
        let options = ReadOptions::default;
        let mut xls = cells!(Reader::open(fixture("repeated-cells.xls"), options()));
        let xlsx = cells!(crate::xlsx::Reader::open(
            fixture("repeated-cells.xlsx"),
            options()
        ));
        let beyond: Vec<_> = xls
            .extract_if(.., |(row, column, ..)| {
                (*row == 9 && *column > 0) || (*row >= 22 && *column == 2)
            })
            .map(|(row, column, shown, _)| (row, column, shown))
            .collect();
        assert_eq!(
            beyond,
            [
                (9, 1, "Number(2.0) None".to_owned()),
                (9, 2, "Number(3.0) None".to_owned()),
                (22, 2, "Number(3.0) None".to_owned()),
                (23, 2, "Empty None".to_owned())
            ]
        );
        assert_eq!(xls.len(), 25);
        assert_eq!(xls, xlsx);
    }

    // Spec §9.2 (user decision, #792 10.3d): Cells out of order are sorted,
    // each with what follows its record (the ShrFmla and the String of a
    // Formula, the Continue of a Label); the entries of a MulRk and of a
    // MulBlank ([MS-XLS] 2.4.175, 2.4.174) are Cells of their own; the
    // merged ranges and the nested substreams between the Cells still count.
    #[test]
    fn cells_out_of_order_are_sorted() {
        let mut globals = globals_with_bold_xf();
        globals.push(sst(&["shared"]));
        let mut mul_rk: Vec<u8> = [2_u16, 1].iter().flat_map(|v| v.to_le_bytes()).collect();
        for value in [7, 8] {
            mul_rk.extend(15_u16.to_le_bytes());
            mul_rk.extend(rk_int(value, false).to_le_bytes());
        }
        mul_rk.extend(2_u16.to_le_bytes());
        let mul_blank = [2_u16, 0, 16, 16, 16, 16, 3];
        let mul_blank = mul_blank.iter().flat_map(|v| v.to_le_bytes()).collect();
        let (label, text) = text_cell(kind::LABEL, 0, 3, "ab", &[]);
        let sheet = [
            (kind::MUL_RK, mul_rk),
            formula(1, 1, other(0, 0), 5, &exp(1, 1)),
            shr_fmla([1, 2], [1, 1], 3, &[0x1E, 6, 0]),
            string("text"),
            merge_cells(1, &[[5, 6, 0, 1]]),
            (kind::BOF, vec![0x00, 0x06, 0x20, 0x00]),
            number(0, 0, 15, 9.0),
            (kind::EOF, Vec::new()),
            (kind::MUL_BLANK, mul_blank),
            (label, text[..text.len() - 2].to_vec()),
            (kind::CONTINUE, vec![1, b'b', 0]),
            label_sst(0, 1, 0),
        ];
        let mut reader = Reader::open(book(&globals, &sheet), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        assert_eq!(reader.merged_ranges().unwrap_err().kind(), ErrorKind::Usage);
        let mut rows = Vec::new();
        while let Some(row) = reader.next_row().unwrap() {
            rows.push(row.to_row());
        }
        assert_eq!(
            formulas_of(&rows),
            [
                (0, 1, Value::String("shared"), None),
                (0, 3, Value::String("ab"), None),
                (1, 1, Value::String("text"), Some("=6")),
                (2, 0, Value::Empty, None),
                (2, 1, Value::Number(7.0), None),
                (2, 2, Value::Number(8.0), None),
                (2, 3, Value::Empty, None),
            ]
        );
        assert_eq!(reader.merged_ranges().unwrap(), [range(5, 0, 6, 1)]);
        // Chosen again, it reads again.
        reader.select_sheet(0).unwrap();
        assert_eq!(reader.next_row().unwrap().unwrap().index(), 0);
    }

    // Spec §9.2 (user decision, #792 10.9 R3): the ShrFmla or Array of a
    // repeated Cell that is dropped goes with it (A1 and C1 here), and a
    // PtgExp to a master that the sort leaves after it (A5, its master A6
    // before it in the file) finds none: no Formula, no error.
    #[test]
    fn cells_whose_master_is_dropped_or_sorted_after_them_have_no_formula() {
        let six = 6.0_f64.to_le_bytes();
        let rgce = [0x1E, 6, 0];
        let sheet = [
            number(0, 0, 15, 1.0),
            formula(0, 0, six, 5, &exp(0, 0)),
            shr_fmla([0, 2], [0, 0], 3, &rgce),
            number(0, 2, 15, 1.0),
            formula(0, 2, six, 5, &exp(0, 2)),
            array([0, 1], [2, 2], 3, &rgce),
            formula(1, 0, six, 5, &exp(0, 0)),
            formula(1, 2, six, 5, &exp(0, 2)),
            formula(2, 0, six, 5, &exp(0, 0)),
            formula(5, 0, six, 5, &exp(5, 0)),
            shr_fmla([4, 5], [0, 0], 3, &rgce),
            formula(4, 0, six, 5, &exp(5, 0)),
        ];
        let rows = rows_of(book(&globals_with_bold_xf(), &sheet)).unwrap();
        let (one, n) = (Value::Number(1.0), Value::Number(6.0));
        assert_eq!(
            formulas_of(&rows),
            [
                (0, 0, one.clone(), None),
                (0, 2, one, None),
                (1, 0, n.clone(), None),
                (1, 2, n.clone(), None),
                (2, 0, n.clone(), None),
                (4, 0, n.clone(), None),
                (5, 0, n, Some("=6")),
            ]
        );
    }

    // Spec §9.2, §10.1 (user decision, #792 10.3d): the sort stays in the
    // minimum Memory Budget, with more runs than one merge takes, and the
    // Cell that counts is the same when the repeated ones are in runs far
    // apart; what the sort takes goes back when it ends.
    #[test]
    fn many_cells_out_of_order_are_sorted_in_the_memory_budget() {
        const ROWS: u16 = 2_000;
        const COLUMNS: u16 = 100;
        let mut sheet = vec![
            (kind::BLANK, cell(0, 0, 16)),
            number(1, 0, 15, -1.0),
            (kind::BLANK, cell(2, 100, 15)),
        ];
        for column in 0..COLUMNS {
            for row in 0..ROWS {
                sheet.push(number(
                    row,
                    column,
                    15,
                    f64::from(row) + f64::from(column) / 1e3,
                ));
            }
        }
        sheet.push((kind::BLANK, cell(2, 100, 16)));
        sheet.push((kind::BLANK, cell(3, 0, 16)));
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = Reader::open(book(&globals_with_bold_xf(), &sheet), options).unwrap();
        let used = reader.budget.used();
        reader.select_sheet(0).unwrap();
        assert_eq!(reader.budget.used(), used);
        for index in 0..ROWS {
            let row = reader.next_row().unwrap().unwrap().to_row();
            assert_eq!(row.index(), u32::from(index));
            let mut expected: Vec<_> = (0..COLUMNS)
                .map(|column| f64::from(index) + f64::from(column) / 1e3)
                .map(Value::Number)
                .collect();
            if index == 1 {
                expected[0] = Value::Number(-1.0);
            }
            if index == 2 {
                expected.push(Value::Empty);
            }
            let values: Vec<_> = row.cells().map(|(_, cell)| cell.value()).collect();
            assert_eq!(values, expected);
        }
        assert!(reader.next_row().unwrap().is_none());
    }

    // Spec §8.2, §10.3: a full disk while the Cells are sorted is Io, a
    // record that cannot be read Corrupt; both poison the Reader.
    #[test]
    fn a_sort_that_fails_poisons() {
        let sheet = [number(1, 0, 15, 1.0), number(0, 0, 15, 1.0)];
        let globals = globals_with_bold_xf();
        let mut reader = Reader::open(book(&globals, &sheet), ReadOptions::default()).unwrap();
        let error = crate::temp::tests::with_full_disk(10, || reader.select_sheet(0)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io, "{error}");
        assert_eq!(reader.sheets().unwrap_err().kind(), ErrorKind::Usage);
        let past = [0_u16, 65_535, 15, 15, 0];
        let past = past.iter().flat_map(|v| v.to_le_bytes()).collect();
        for broken in [(kind::MUL_BLANK, past), (kind::NUMBER, vec![0, 0])] {
            let sheet = [sheet[0].clone(), sheet[1].clone(), broken];
            let mut reader = Reader::open(book(&globals, &sheet), ReadOptions::default()).unwrap();
            let error = reader.select_sheet(0).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
            assert_eq!(error.location().sheet(), Some("Sheet1"), "{error}");
        }
    }

    // Spec §5.5: the merged ranges of the phase 1 checklist read back from
    // `excel-06-merged.xls`, resaved by Excel desktop.
    #[test]
    fn written_merged_ranges_read_back() {
        let mut reader =
            Reader::open(fixture("excel-06-merged.xls"), ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        while reader.next_row().unwrap().is_some() {}
        let mut ranges = reader.merged_ranges().unwrap().to_vec();
        ranges.sort_by_key(|r| (r.first_row(), r.first_column()));
        assert_eq!(
            ranges,
            [
                range(0, 0, 0, 3),
                range(2, 0, 5, 0),
                range(2, 2, 4, 4),
                range(9, 0, 1999, 25)
            ]
        );
    }

    // Spec §5.5, §10.1: the merged ranges of a Sheet count in the Memory
    // Budget, and choosing a Sheet gives their memory back, as in xlsx.
    #[test]
    fn choosing_a_sheet_gives_back_the_merged_ranges() {
        let sheet: Vec<_> = (0..40_u16)
            .map(|record| {
                let ranges: Vec<[u16; 4]> = (0..1_000)
                    .map(|at| {
                        let row = record * 1_000 + at;
                        [row, row, 0, 1]
                    })
                    .collect();
                merge_cells(1_000, &ranges)
            })
            .collect();
        let mut reader = Reader::open(
            book(&globals_with_bold_xf(), &sheet),
            ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET),
        )
        .unwrap();
        for _ in 0..3 {
            reader.select_sheet(0).unwrap();
            while reader.next_row().unwrap().is_some() {}
            assert_eq!(reader.merged_ranges().unwrap().len(), 40_000);
        }
    }

    // Spec §5.6, §9.2: `properties` saved by Excel desktop as xls (CodePage
    // 65001, the empty author as four nulls) and as xlsx gives the same
    // Document Properties.
    #[test]
    fn excel_properties_match_their_xlsx() {
        let mut xls = Reader::open(fixture("properties.xls"), ReadOptions::default()).unwrap();
        let mut xlsx =
            crate::xlsx::Reader::open(fixture("properties.xlsx"), ReadOptions::default()).unwrap();
        let expected = xlsx.properties().unwrap();
        assert_eq!(expected.author.as_deref(), Some(""));
        assert_eq!(xls.properties().unwrap(), expected);
    }

    // Spec §5.6: the Document Properties of the phase 1 checklist read back
    // from `excel-01-properties.xls`, resaved by Excel desktop, which set
    // the last author and the modification time; and from the xls Writer,
    // with a null inside a string (user decision 4.30: it stays).
    #[test]
    fn written_properties_read_back() {
        let mut reader =
            Reader::open(fixture("excel-01-properties.xls"), ReadOptions::default()).unwrap();
        let mut expected = DocumentProperties {
            title: Some("Titolo è € 日本語".into()),
            subject: Some("Oggetto con emoji 😀".into()),
            author: Some("Autore Àccentato".into()),
            keywords: Some("uno, due, tre".into()),
            description: Some("Descrizione\nsu due righe".into()),
            last_modified_by: Some("cellstream".into()),
            created: Some(crate::Timestamp::from_unix_seconds(1_709_296_496)),
            modified: Some(crate::Timestamp::from_unix_seconds(1_795_115_967)),
            ..DocumentProperties::default()
        };
        assert_eq!(reader.properties().unwrap(), expected);

        expected.title = Some("a\0b".into());
        expected.last_modified_by = Some(String::new());
        expected.modified = Some(crate::Timestamp::from_unix_seconds(-11_644_473_600));
        let options = crate::WriteOptions::default().properties(expected.clone());
        let mut writer = crate::xls::Writer::create(Vec::new(), options).unwrap();
        writer.start_sheet("Sheet1", &[]).unwrap();
        let bytes = Cursor::new(writer.finish().unwrap());
        let mut reader = Reader::open(bytes, ReadOptions::default()).unwrap();
        assert_eq!(reader.properties().unwrap(), expected);
    }

    /// A Compound File with an empty Workbook and `summary` as its
    /// `SummaryInformation` stream.
    fn with_summary(summary: &[u8]) -> Cursor<Vec<u8>> {
        let bytes = workbook(&[]).into_inner();
        let mut cfb = ::cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
        cfb.create_stream("/\u{5}SummaryInformation")
            .unwrap()
            .write_all(summary)
            .unwrap();
        let mut file = cfb.into_inner();
        file.set_position(0);
        file
    }

    /// A `SummaryInformation` stream ([MS-OLEPS] 2.21) with one property set
    /// of `properties` as (identifier, typed value).
    fn summary(properties: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut set = Vec::new();
        let pairs = 8 + 8 * properties.len();
        let size = pairs + properties.iter().map(|(_, v)| v.len()).sum::<usize>();
        set.extend(u32::try_from(size).unwrap().to_le_bytes());
        set.extend(u32::try_from(properties.len()).unwrap().to_le_bytes());
        let mut offset = pairs;
        for (id, value) in properties {
            set.extend(id.to_le_bytes());
            set.extend(u32::try_from(offset).unwrap().to_le_bytes());
            offset += value.len();
        }
        for (_, value) in properties {
            set.extend(value);
        }
        let mut stream = vec![0xFE, 0xFF, 0, 0, 0, 0, 0, 0];
        stream.extend([0; 16]);
        stream.extend(1_u32.to_le_bytes());
        stream.extend([
            0xE0, 0x85, 0x9F, 0xF2, 0xF9, 0x4F, 0x68, 0x10, 0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27,
            0xB3, 0xD9,
        ]);
        stream.extend(48_u32.to_le_bytes());
        stream.extend(set);
        stream
    }

    /// A typed value ([MS-OLEPS] 2.15): `kind`, padding, then `data`, padded
    /// to 4 bytes.
    fn typed(kind: u16, data: &[u8]) -> Vec<u8> {
        let mut value = kind.to_le_bytes().to_vec();
        value.extend([0, 0]);
        value.extend(data);
        value.resize(value.len().div_ceil(4) * 4, 0);
        value
    }

    /// A string of `bytes` with its `Size` (or `Length`) field `size`.
    fn sized(size: u32, bytes: &[u8]) -> Vec<u8> {
        let mut data = size.to_le_bytes().to_vec();
        data.extend(bytes);
        data
    }

    fn utf16_bytes(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    // Spec §5.6 (user decisions 4.30); [MS-OLEPS] 2.5, 2.7, 2.8, 2.18.2:
    // CodePage 1200 strings are UTF-16, VT_LPWSTR is read too, trailing
    // nulls go; without CodePage the strings are None and the dates read; a
    // value past the property set is None.
    #[test]
    fn summary_information_strings_and_dates_are_read() {
        let title = utf16_bytes("Titolo 日本\0\0");
        let subject = utf16_bytes("wide");
        let filetime = (11_644_473_600_u64 + 60) * 10_000_000;
        let stream = summary(&[
            (1, typed(0x0002, &1200_u16.to_le_bytes())),
            (
                2,
                typed(0x001E, &sized(u32::try_from(title.len()).unwrap(), &title)),
            ),
            (3, typed(0x001F, &sized(4, &subject))),
            (12, typed(0x0040, &filetime.to_le_bytes())),
            (13, typed(0x0003, &[1, 0, 0, 0])),
        ]);
        let mut reader = Reader::open(with_summary(&stream), ReadOptions::default()).unwrap();
        let properties = reader.properties().unwrap();
        assert_eq!(properties.title.as_deref(), Some("Titolo 日本"));
        assert_eq!(properties.subject.as_deref(), Some("wide"));
        assert_eq!(
            properties.created,
            Some(crate::Timestamp::from_unix_seconds(60))
        );
        assert_eq!(properties.modified, None);

        let stream = summary(&[
            (2, typed(0x001E, &sized(2, b"a\0"))),
            (12, typed(0x0040, &filetime.to_le_bytes())),
            (4, typed(0x001E, &sized(400, b"past"))),
        ]);
        let mut reader = Reader::open(with_summary(&stream), ReadOptions::default()).unwrap();
        let properties = reader.properties().unwrap();
        assert_eq!(properties.title, None);
        assert_eq!(properties.author, None);
        assert!(properties.created.is_some());

        let mut reader = Reader::open(workbook(&[]), ReadOptions::default()).unwrap();
        assert_eq!(reader.properties().unwrap(), DocumentProperties::default());
    }

    // Spec §5.6: the code pages of `encoding_rs` ([MS-UCODEREF] 2.2.1);
    // Excel writes 1252 when the text fits (`values.xls`, with the empty
    // author as four nulls, as in `values.xlsx`); an unknown code page or
    // bytes it does not decode give None.
    #[test]
    fn legacy_code_pages_are_read() {
        let mut xls = Reader::open(fixture("values.xls"), ReadOptions::default()).unwrap();
        let mut xlsx =
            crate::xlsx::Reader::open(fixture("values.xlsx"), ReadOptions::default()).unwrap();
        assert_eq!(xls.properties().unwrap(), xlsx.properties().unwrap());
        for (code_page, bytes, expected) in [
            (1252_u16, &b"Titolo \xE8 \x80\0"[..], Some("Titolo è €")),
            (932, &b"\x93\xFA\x96\x7B\0"[..], Some("日本")),
            (10_000, &b"caf\x8E\0"[..], Some("café")),
            (1251, &b"\xC0\xE1\0"[..], Some("Аб")),
            (437, &b"abc\0"[..], None),
            (932, &b"\x81\0"[..], None),
        ] {
            let size = u32::try_from(bytes.len()).unwrap();
            let stream = summary(&[
                (1, typed(0x0002, &code_page.to_le_bytes())),
                (2, typed(0x001E, &sized(size, bytes))),
            ]);
            let mut reader = Reader::open(with_summary(&stream), ReadOptions::default()).unwrap();
            let title = reader.properties().unwrap().title;
            assert_eq!(title.as_deref(), expected, "code page {code_page}");
        }
    }

    // Spec §5.6: of two properties with the same identifier the first
    // wins, also when its value is past the property set.
    #[test]
    fn the_first_of_two_properties_wins_even_unreadable() {
        let code_page = (1, typed(0x0002, &65001_u16.to_le_bytes()));
        let first = (2, typed(0x001E, &sized(6, b"first\0")));
        let second = (2, typed(0x001E, &sized(7, b"second\0")));
        let stream = summary(&[code_page.clone(), first.clone(), second.clone()]);
        let mut reader = Reader::open(with_summary(&stream), ReadOptions::default()).unwrap();
        assert_eq!(reader.properties().unwrap().title.as_deref(), Some("first"));
        let mut stream = summary(&[code_page, first, second]);
        // The offset of the second pair, the first title.
        stream[48 + 8 + 8 + 4..48 + 8 + 8 + 8].copy_from_slice(&0xFFFF_FF00_u32.to_le_bytes());
        let mut reader = Reader::open(with_summary(&stream), ReadOptions::default()).unwrap();
        assert_eq!(reader.properties().unwrap().title, None);
    }

    // Spec §5.6, §8.2: a SummaryInformation whose structure cannot be read
    // gives Corrupt from properties() only, without poisoning the Reader.
    #[test]
    fn broken_summary_information_is_corrupt_without_poisoning() {
        let good = summary(&[(1, typed(0x0002, &65001_u16.to_le_bytes()))]);
        let mut wrong_order = good.clone();
        wrong_order[0] = 0xFF;
        let mut other_set = good.clone();
        other_set[28] = 0;
        let mut set_past = good.clone();
        set_past[44] = 0xF0;
        let mut pairs_past = good.clone();
        pairs_past[52] = 9;
        for stream in [
            good[..40].to_vec(),
            wrong_order,
            other_set,
            set_past,
            pairs_past,
        ] {
            let mut reader = Reader::open(with_summary(&stream), ReadOptions::default()).unwrap();
            let error = reader.properties().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
            assert!(reader.sheets().is_ok());
        }
    }

    // Spec §9.2; [MS-XLS] 2.5.129: `ifnt` 4 names no Font, and neither does
    // one past the Font records: the font stays that of XF 15, here bold,
    // italic and struck out (fItalic 0x02, fStrikeOut 0x08, 2.4.122).
    #[test]
    fn a_font_index_without_font_keeps_the_font_of_xf_15() {
        let mut globals = default_fonts();
        globals[0] = font("Arial", 10, 700, 0x0A, 0x7FFF, 0);
        globals.push(font("Arial", 10, 700, 0, 0x7FFF, 0));
        globals.extend(default_xfs());
        globals.push((kind::XF, cell_xf(4, 0).to_vec()));
        globals.push((kind::XF, cell_xf(6, 0).to_vec()));
        let reader = Reader::open(workbook(&globals), ReadOptions::default()).unwrap();
        assert_eq!(style_of(&reader, 16), Style::default());
        assert_eq!(style_of(&reader, 17), Style::default());
    }
}
