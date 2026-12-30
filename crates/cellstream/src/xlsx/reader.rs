//! Streaming Read of xlsx: the OPC package, the Workbook part and its
//! relationships ([ECMA-376-1] §12.3.23, [ECMA-376-2] §6.5; spec §9.1).

use std::cell::Cell;
use std::fmt;
use std::io::{BufReader, Read, Seek};
use std::marker::PhantomData;

use super::cell_metadata::{CellMetadata, RichParts};
use super::core::{APP, CORE};
use super::custom;
use super::decrypt::Package;
use super::package::{
    CALC_CHAIN_REL, CHARTSHEET_REL, CORE_PROPERTIES, CUSTOM_PROPERTIES, DIALOGSHEET_REL,
    EXTENDED_PROPERTIES, INTL_MACROSHEET_REL, MACROSHEET_REL, MAIN_NS, METADATA_REL,
    OFFICE_DOCUMENT_REL, PACKAGE_RELATIONSHIPS, PACKAGE_RELATIONSHIPS_NS, RELATIONSHIPS_NS,
    RICH_STRUCTURES_REL, RICH_VALUES_REL, SHARED_STRINGS_REL, SIGNATURE_ORIGIN_REL, STYLES_REL,
    THEME_REL, WORKSHEET_REL,
};
use super::shared_strings::SharedStrings;
use super::sheet::{Context, SheetReader, Strings};
use super::strict::transitional_relationship;
use super::stylesheet::{RunFonts, read_stylesheet, read_theme};
use super::xstring::decode_xstring;
use super::{corrupt, flag, unread};
use crate::columns::DigitWidth;
use crate::error::Poison;
use crate::memory::{Charge, MemoryBudget};
use crate::options::{CommonOptions, Password};
use crate::properties::none_if_broken;
use crate::reader::{self, SheetInfo, SheetKind, SheetSelector, SheetVisibility, find_sheet};
use crate::row::{RowBuffer, RowRef};
use crate::serial::{DateKind, DateSystem};
use crate::unread::UnreadCounts;
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_source::{ZipSource, missing};
use crate::{
    CellRange, ColumnWidths, DocumentProperties, Error, ErrorKind, Font, Format, Location,
    PageOrientation, ReadOptions, Result, Style, StyleId, UnreadContent,
};

/// The Style of a Cell without format, for an id that names no Style.
static DEFAULT_STYLE: std::sync::LazyLock<Style> = std::sync::LazyLock::new(Style::default);

/// Streaming Read of an xlsx Workbook, one Sheet at a time.
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{ReadOptions, SheetVisibility, WriteOptions};
///
/// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let file = writer.finish()?;
///
/// let mut reader = cellstream::xlsx::Reader::open(Cursor::new(file), ReadOptions::default())?;
/// let sheets = reader.sheets()?;
/// assert_eq!(sheets[0].name(), "Data");
/// assert_eq!(sheets[0].visibility(), SheetVisibility::Visible);
/// reader.select_sheet("data")?;
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Reader<R> {
    zip: ZipSource<Package<R>>,
    budget: MemoryBudget,
    sheets: Vec<SheetInfo>,
    /// The index of the active one.
    active: usize,
    /// The part of each Sheet, none when its relationship is broken.
    parts: Vec<Option<String>>,
    /// The Workbook part.
    workbook: String,
    /// The Workbook uses the 1904 date system ([ECMA-376-1] §18.2.28).
    date1904: bool,
    /// The Workbook part is Strict, which has dates of its own (spec §5.1).
    strict: bool,
    /// One Style per `cellXfs` entry, never empty (spec §5.3).
    styles: Vec<Style>,
    /// What the Number Format of each Style makes of a serial (spec §5.1).
    date_kinds: Vec<Option<DateKind>>,
    /// The digits of the Normal font, for the column widths (spec §5.4).
    digit: DigitWidth,
    /// What the Fonts of the runs are read with (spec §5.1).
    run_fonts: RunFonts,
    /// Serials stay Numbers (spec §5.1).
    raw_dates: bool,
    /// The Core Properties part, maybe missing.
    core_part: String,
    /// The Extended File Properties part, maybe missing.
    app_part: String,
    /// The Custom File Properties part, maybe missing.
    custom_part: String,
    /// The Document Properties, once read.
    properties: Option<DocumentProperties>,
    /// The Shared Strings Table, loaded at the first Cell that uses it.
    strings: SharedStrings,
    /// The Error Values stored as Rich Values, loaded at the first Cell
    /// that uses them.
    cell_metadata: CellMetadata,
    /// The Sheet chosen with `select_sheet`.
    selected: Option<usize>,
    /// The rows of the selected Sheet.
    sheet: Option<SheetReader<Package<R>>>,
    /// The buffer of the current row, reused from row to row.
    row: RowBuffer,
    /// The error that made the Reader unusable (spec §8.2).
    poisoned: Poison,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

impl<R> fmt::Debug for Reader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("xlsx::Reader")
            .field("sheets", &self.sheets)
            .field("selected", &self.selected)
            .field("poisoned", &self.poisoned.is_poisoned())
            .finish_non_exhaustive()
    }
}

impl<R> Reader<R> {
    /// The Style `id` of a Cell, holding only what differs from the default
    /// of the Workbook; the id of a Cell whose Style is not in the file gives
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

    /// The name and the size of the Normal font.
    pub(crate) fn normal_font(&self) -> Font {
        let normal = &self.run_fonts.normal;
        Font {
            name: normal.name.clone(),
            size: normal.size,
            ..Font::default()
        }
    }
}

impl<R: Read + Seek> Reader<R> {
    /// Opens the xlsx Workbook in `source`: reads the package relationships,
    /// the Workbook part and its relationships.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, or a format
    ///   other than xlsx declared in `options`;
    /// - [`ErrorKind::Encrypted`] for an encrypted Workbook that the password
    ///   of `options` does not open, or encrypted in a way that cellstream
    ///   does not know;
    /// - [`ErrorKind::Corrupt`] for a ZIP or a part that cannot be read, a
    ///   missing Workbook part or relationships, or an encrypted Workbook
    ///   whose integrity check fails;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the Sheets do not fit in the
    ///   Memory Budget;
    /// - [`ErrorKind::Io`] if reading the source fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like xlsx::Writer::create"
    )]
    pub fn open(source: R, options: ReadOptions) -> Result<Self> {
        let mut budget = MemoryBudget::new(options.common.memory_budget)?;
        let Opened {
            mut zip,
            password,
            signed: _,
            property_parts: [core_part, app_part, custom_part],
            property_ids: _,
            workbook,
            relationships,
            book,
        } = Opened::open(source, &options.common, &mut budget)?;
        let styles_part = relationships.target_of(STYLES_REL);
        let theme_part = relationships.target_of(THEME_REL);
        let strings_part = relationships.target_of(SHARED_STRINGS_REL);
        let rich_parts = RichParts {
            metadata: relationships.target_of(METADATA_REL),
            values: relationships.target_of(RICH_VALUES_REL),
            structures: relationships.target_of(RICH_STRUCTURES_REL),
        };
        relationships.release(&mut budget);
        let WorkbookPart {
            sheets,
            active,
            parts,
            date1904,
            strict,
            places: _,
            tabs: _,
        } = book;
        // Spec §9.1: missing Theme and styles.xml are tolerated.
        let theme = read_theme(&mut zip, theme_part.as_deref(), &mut budget)?;
        let stylesheet = read_stylesheet(&mut zip, styles_part.as_deref(), &theme, &mut budget)?;
        Ok(Self {
            zip,
            budget,
            sheets,
            active,
            parts,
            workbook,
            date1904,
            strict,
            styles: stylesheet.styles,
            date_kinds: stylesheet.date_kinds,
            digit: DigitWidth::of_font(&stylesheet.run_fonts.normal),
            run_fonts: stylesheet.run_fonts,
            raw_dates: options.raw_dates,
            core_part,
            app_part,
            custom_part,
            properties: None,
            strings: SharedStrings::new(strings_part, options.common.temp_dir(password.is_some())),
            cell_metadata: CellMetadata::new(rich_parts),
            selected: None,
            sheet: None,
            row: RowBuffer::default(),
            poisoned: Poison::default(),
            _not_sync: PhantomData,
        })
    }

    /// The next row of the selected Sheet with present Cells (spec §9.0),
    /// lent until the next call; none after the last row.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    ///   error poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] for a broken Sheet part, rows or Cells out
    ///   of order or past the grid, or a value that cannot be read;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the row does not fit in the
    ///   Memory Budget;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn next_row(&mut self) -> Result<Option<RowRef<'_>>> {
        self.check_selected("next_row")?;
        let Some(sheet) = self.sheet.as_mut() else {
            return Ok(None);
        };
        let context = Context {
            styles: &self.styles,
            date_kinds: &self.date_kinds,
            system: date_system(self.date1904, self.strict),
            strict: self.strict,
            raw_dates: self.raw_dates,
            run_fonts: &self.run_fonts,
        };
        let mut strings = Strings {
            table: &mut self.strings,
            cell_metadata: &mut self.cell_metadata,
            zip: &mut self.zip,
        };
        match sheet.next_row(&context, &mut strings, &mut self.row, &mut self.budget) {
            Ok(true) => Ok(Some(self.row.as_row())),
            Ok(false) => Ok(None),
            Err(error) => self.poisoned.record(Err(error)),
        }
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
    /// one if the file names none that is there (spec §6, §9.1).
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
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for no such Sheet, or if an earlier error
    ///   poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] if the part of the Sheet is missing or
    ///   cannot be read;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<usize> {
        self.poisoned.check()?;
        let index = find_sheet(&self.sheets, sheet.into())?;
        let opened = self.open_sheet(index);
        self.poisoned.record(opened).map(|()| index)
    }

    /// Where the temporary files go, and whether they are encrypted.
    #[cfg(test)]
    pub(super) fn temp_dir(&self) -> &crate::temp::TempDir {
        self.strings.temp_dir()
    }

    fn open_sheet(&mut self, index: usize) -> Result<()> {
        // Spec §6: a Sheet that is not a worksheet has no rows; its part is
        // not read.
        if reader::without_rows(&self.sheets, index) {
            if let Some(mut previous) = self.sheet.take() {
                previous.release(&mut self.budget);
            }
            self.selected = Some(index);
            return Ok(());
        }
        let name = self.sheets.get(index).map_or("", SheetInfo::name);
        let at = Location::default().with_sheet(name);
        let part = self.parts.get(index).cloned().flatten().ok_or_else(|| {
            Error::new(
                ErrorKind::Corrupt,
                "the relationship of the Sheet to its part is missing or broken",
            )
            .with_location(at.clone())
        })?;
        // Spec §6: choosing a Sheet closes the previous one.
        if let Some(mut previous) = self.sheet.take() {
            previous.release(&mut self.budget);
        }
        self.selected = None;
        let entry = self
            .zip
            .entry(&part)
            .map_err(|error| error.with_location(at.clone().with_part(&part)))?;
        let Some(entry) = entry else {
            return Err(
                Error::new(ErrorKind::Corrupt, "the part of the Sheet is missing")
                    .with_location(at.with_part(&part)),
            );
        };
        let mut sheet = SheetReader::new(entry, &part, name, self.digit);
        // Spec §5.4: the widths come before the rows.
        sheet.read_head(&mut self.budget)?;
        self.sheet = Some(sheet);
        self.selected = Some(index);
        Ok(())
    }

    /// The Document Properties of the Workbook (spec §5.6), read the first
    /// time, from `docProps/core.xml`, the manager and the company from
    /// `docProps/app.xml` and the custom ones from `docProps/custom.xml`:
    /// none from a part that is missing, or from one of the last two if it
    /// is broken, and `None` for a field that cannot be read.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Corrupt`] for a `docProps/core.xml` that is not well
    ///   formed, which does not poison the Reader;
    /// - [`ErrorKind::Usage`] if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if a property does not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn properties(&mut self) -> Result<DocumentProperties> {
        self.poisoned.check()?;
        if let Some(properties) = &self.properties {
            return Ok(properties.clone());
        }
        let read = CORE
            .read(&mut self.zip, &self.core_part, &mut self.budget)
            .and_then(|mut properties| {
                let app = APP.read(&mut self.zip, &self.app_part, &mut self.budget);
                let app = none_if_broken(app)?;
                properties.manager = app.manager;
                properties.company = app.company;
                let custom = custom::read(&mut self.zip, &self.custom_part, &mut self.budget);
                properties.custom = none_if_broken(custom)?;
                Ok(properties)
            });
        match read {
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
    /// - [`ErrorKind::Corrupt`] if a part to count is missing or broken, which
    ///   does not poison the Reader;
    /// - [`ErrorKind::Usage`] if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if a part does not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn unread_contents(&mut self) -> Result<Vec<(UnreadContent, u64)>> {
        self.count_unread()?.into_list()
    }

    /// As [`unread_contents`](Self::unread_contents), with what could be
    /// counted if a part is broken.
    pub(crate) fn count_unread(&mut self) -> Result<UnreadCounts> {
        self.poisoned.check()?;
        let counts = unread::count(
            &mut self.zip,
            &self.workbook,
            &self.parts,
            &self.cell_metadata,
            &mut self.budget,
        );
        self.poisoned.record(counts)
    }

    /// The explicit column widths of the selected Sheet (spec §5.4), at any
    /// time after `select_sheet`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    /// error poisoned the Reader.
    pub fn column_widths(&mut self) -> Result<ColumnWidths> {
        self.check_selected("column_widths")?;
        Ok(self
            .sheet
            .as_ref()
            .map_or_else(ColumnWidths::default, SheetReader::widths))
    }

    /// The merged ranges of the selected Sheet (spec §5.5), after its last
    /// row: in xlsx they come after the rows.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    ///   or if an earlier error poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] for a range that cannot be read or past the
    ///   grid, or column widths after the rows;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the ranges do not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn merged_ranges(&mut self) -> Result<&[CellRange]> {
        self.check_selected("merged_ranges")?;
        // Spec §6: a Sheet that is not a worksheet has none.
        let Some(sheet) = self.sheet.as_mut() else {
            return Ok(&[]);
        };
        self.poisoned
            .record(sheet.merged_ranges(&mut self.budget))?;
        Ok(self.sheet.as_mut().map_or(&[], |sheet| sheet.merges()))
    }

    /// The frozen panes of the selected Sheet, as rows and columns, after its
    /// last row; `(0, 0)` without them (spec §6, §9.1).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    /// or if an earlier error poisoned the Reader.
    pub fn frozen_panes(&mut self) -> Result<(u32, u16)> {
        self.check_selected("frozen_panes")?;
        // Spec §6: a Sheet that is not a worksheet has none.
        self.sheet.as_ref().map_or(Ok((0, 0)), |sheet| {
            sheet
                .frozen_panes()
                .map(Into::into)
                .ok_or_else(|| Error::before_last_row("frozen_panes"))
        })
    }

    /// How the selected Sheet is printed, after its last row, `None` when
    /// the file does not say it: in xlsx it comes after the rows (spec §6,
    /// §9.1).
    ///
    /// # Errors
    ///
    /// Those of [`merged_ranges`](Self::merged_ranges), which reads the same.
    pub fn page_orientation(&mut self) -> Result<Option<PageOrientation>> {
        self.check_selected("page_orientation")?;
        // Spec §6: a Sheet that is not a worksheet has none.
        let Some(sheet) = self.sheet.as_mut() else {
            return Ok(None);
        };
        self.poisoned
            .record(sheet.page_orientation(&mut self.budget))
    }

    fn check_selected(&self, method: &str) -> Result<()> {
        self.poisoned.check()?;
        if self.selected.is_none() {
            return Err(Error::no_selected_sheet(method));
        }
        Ok(())
    }
}

/// An xlsx just opened, as the Reader and the Editor both start.
pub(super) struct Opened<R> {
    pub(super) zip: ZipSource<Package<R>>,
    /// The password that opened the Workbook, `None` for one in clear.
    pub(super) password: Option<Password>,
    /// The package has a digital signature.
    pub(super) signed: bool,
    /// The Core, the Extended and the Custom File Properties parts, maybe
    /// missing.
    pub(super) property_parts: [String; 3],
    /// A free id of the package relationships for each of them without one.
    pub(super) property_ids: [Option<String>; 3],
    /// The Workbook part.
    pub(super) workbook: String,
    /// The relationships of the Workbook part.
    relationships: Relationships,
    pub(super) book: WorkbookPart,
}

impl<R> Opened<R> {
    /// The part of the Styles, maybe missing.
    pub(super) fn styles_part(&self) -> Option<String> {
        self.relationships.target_of(STYLES_REL)
    }

    /// The part of the Theme, maybe missing.
    pub(super) fn theme_part(&self) -> Option<String> {
        self.relationships.target_of(THEME_REL)
    }

    /// The part of the Shared Strings Table, maybe missing.
    pub(super) fn strings_part(&self) -> Option<String> {
        self.relationships.target_of(SHARED_STRINGS_REL)
    }

    /// The part of the calculation chain ([ECMA-376-1] §12.3.1), maybe
    /// missing.
    pub(super) fn chain_part(&self) -> Option<String> {
        self.relationships.target_of(CALC_CHAIN_REL)
    }

    /// The Metadata part ([ECMA-376-1] §12.3.10), maybe missing.
    pub(super) fn metadata_part(&self) -> Option<String> {
        self.relationships.target_of(METADATA_REL)
    }

    /// The first three ids that no relationship of the Workbook part has.
    pub(super) fn free_relationship_ids(&self) -> [String; 3] {
        let mut ids = self.relationships.free_ids();
        std::array::from_fn(|_| ids.next().unwrap_or_default())
    }
}

impl<R: Read + Seek> Opened<R> {
    /// Reads the package relationships, the Workbook part and its
    /// relationships of the xlsx in `source`.
    ///
    /// # Errors
    ///
    /// Those of [`Reader::open`], which `budget` does not survive.
    pub(super) fn open(
        source: R,
        options: &CommonOptions,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        // Spec §7.2: `Encrypted` comes before a declared format that differs.
        let source = Package::open(source, options.password(), budget)?;
        Format::Xlsx.check_declared(options.format)?;
        let password = source.password().cloned();
        let mut zip = ZipSource::new(source, budget)?;
        let package = Relationships::read(&mut zip, PACKAGE_RELATIONSHIPS, "", budget)?;
        let signed = package.list.iter().any(|r| r.kind == SIGNATURE_ORIGIN_REL);
        let workbook = package.office_document()?;
        // Spec §9.6: the Editor gives one to each property part without.
        let property_ids = {
            let mut unlinked = package.free_ids();
            [&CORE_PROPERTIES, &EXTENDED_PROPERTIES, &CUSTOM_PROPERTIES].map(|part| {
                let linked = package.target_of(part.relationship).is_some();
                unlinked.next().filter(|_| !linked)
            })
        };
        // Spec §5.6: without the relationship, where Excel writes the part.
        let property_parts =
            [&CORE_PROPERTIES, &EXTENDED_PROPERTIES, &CUSTOM_PROPERTIES].map(|part| {
                package
                    .target_of(part.relationship)
                    .unwrap_or_else(|| part.name.to_owned())
            });
        package.release(budget);
        // The Workbook part first, so that the error names it when both it
        // and its relationships are missing.
        if zip.entry(&workbook)?.is_none() {
            return Err(missing(&workbook));
        }
        let part = relationships_part(&workbook);
        let relationships = Relationships::read(&mut zip, &part, &workbook, budget)?;
        let book = read_workbook(&mut zip, &workbook, &relationships, budget)?;
        Ok(Self {
            zip,
            password,
            signed,
            property_parts,
            property_ids,
            workbook,
            relationships,
            book,
        })
    }
}

/// A relationship of a part ([ECMA-376-2] §6.5.3).
struct Relationship {
    id: String,
    kind: String,
    /// The target part, none for an external target or one outside the
    /// package.
    target: Option<String>,
}

/// The relationships of a part in the order of the file, accounted in the
/// budget. Spec §9.1 (user decision, #296): the first of a type is the
/// first in the file; of two with the same id, the first counts.
pub(super) struct Relationships {
    list: Vec<Relationship>,
    /// The positions in `list`, sorted by id; equal ids keep the order of
    /// the file.
    by_id: Vec<usize>,
    /// The strings in the budget.
    charge: Charge,
    /// The capacity of `list` in the budget.
    list_charge: Charge,
    /// The capacity of `by_id` in the budget.
    by_id_charge: Charge,
}

impl Relationships {
    /// The relationships in the Relationships part `part`, whose source is
    /// `source` (empty for the package).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the part is missing or not well formed.
    pub(super) fn read<R: Read + Seek>(
        zip: &mut ZipSource<R>,
        part: &str,
        source: &str,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut relationships = Self {
            list: Vec::new(),
            by_id: Vec::new(),
            charge: Charge::default(),
            list_charge: Charge::default(),
            by_id_charge: Charge::default(),
        };
        let read = relationships
            .fill(zip, part, source, budget)
            .and_then(|()| {
                let len = relationships.list.len();
                relationships
                    .by_id_charge
                    .reserve(&mut relationships.by_id, len, budget)
                    .map_err(|error| error.at_part(part))
            });
        if let Err(error) = read {
            relationships.release(budget);
            return Err(error);
        }
        let list = &relationships.list;
        relationships.by_id.extend(0..list.len());
        relationships
            .by_id
            .sort_by(|&a, &b| list[a].id.cmp(&list[b].id));
        Ok(relationships)
    }

    fn fill<R: Read + Seek>(
        &mut self,
        zip: &mut ZipSource<R>,
        part: &str,
        source: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let entry = zip.entry(part)?.ok_or_else(|| missing(part))?;
        let mut xml = XmlReader::new(BufReader::new(entry), part);
        let read = self.parse(&mut xml, part, source, budget);
        xml.release(budget);
        read
    }

    fn parse<B: std::io::BufRead>(
        &mut self,
        xml: &mut XmlReader<B>,
        part: &str,
        source: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut depth = 0_usize;
        loop {
            let found = match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    if depth == 1 && !element.is(PACKAGE_RELATIONSHIPS_NS, "Relationships") {
                        return Err(corrupt(part, "the root is not Relationships"));
                    }
                    if depth == 2 && element.is(PACKAGE_RELATIONSHIPS_NS, "Relationship") {
                        let id = element.attribute(None, "Id")?.map(String::from);
                        let kind = element
                            .attribute(None, "Type")?
                            .map(|kind| transitional_relationship(kind.into_owned()));
                        let external = element
                            .attribute(None, "TargetMode")?
                            .is_some_and(|mode| mode == "External");
                        let target = match element.attribute(None, "Target")? {
                            Some(target) if !external => resolve_target(source, &target, budget)
                                .map_err(|error| error.at_part(part))?,
                            _ => None,
                        };
                        id.zip(kind)
                            .map(|(id, kind)| Relationship { id, kind, target })
                    } else {
                        None
                    }
                }
                XmlEvent::End => {
                    depth = depth.saturating_sub(1);
                    None
                }
                XmlEvent::Eof => return Ok(()),
                XmlEvent::Text(_) | XmlEvent::Other => None,
            };
            if let Some(relationship) = found {
                let len = relationship.id.len()
                    + relationship.kind.len()
                    + relationship.target.as_ref().map_or(0, String::len);
                self.charge
                    .add(budget, len)
                    .and_then(|()| self.list_charge.push(&mut self.list, relationship, budget))
                    .map_err(|error| error.at_part(part))?;
            }
        }
    }

    /// The type and the target of each relationship.
    pub(super) fn iter(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.list
            .iter()
            .map(|relationship| (relationship.kind.as_str(), relationship.target.as_deref()))
    }

    /// The id and the target of each relationship.
    pub(super) fn ids(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.list
            .iter()
            .map(|relationship| (relationship.id.as_str(), relationship.target.as_deref()))
    }

    /// The target of the first relationship of type `kind`.
    fn target_of(&self, kind: &str) -> Option<String> {
        self.list
            .iter()
            .find(|relationship| relationship.kind == kind)
            .and_then(|relationship| relationship.target.clone())
    }

    /// Ids that no relationship has, always the same.
    pub(super) fn free_ids(&self) -> impl Iterator<Item = String> {
        (self.list.len().saturating_add(1)..)
            .map(|n| format!("rId{n}"))
            .filter(|id| self.get(id).is_none())
    }

    /// The first relationship in the file with the id `id`.
    fn get(&self, id: &str) -> Option<&Relationship> {
        let at = self
            .by_id
            .partition_point(|&at| self.list.get(at).is_some_and(|r| r.id.as_str() < id));
        self.by_id
            .get(at)
            .and_then(|&at| self.list.get(at))
            .filter(|relationship| relationship.id == id)
    }

    /// The Workbook part, the target of the `officeDocument` relationship
    /// ([ECMA-376-1] §12.3.23).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the relationship is missing.
    fn office_document(&self) -> Result<String> {
        if let Some(relationship) = self.list.iter().find(|r| r.kind == OFFICE_DOCUMENT_REL) {
            return relationship.target.clone().ok_or_else(|| {
                corrupt(
                    PACKAGE_RELATIONSHIPS,
                    "the Workbook part is outside the package",
                )
            });
        }
        Err(corrupt(
            PACKAGE_RELATIONSHIPS,
            "no relationship leads to the Workbook part",
        ))
    }

    pub(super) fn release(mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
        self.list_charge.clear(budget);
        self.by_id_charge.clear(budget);
    }
}

/// What `workbook.xml` gives.
pub(super) struct WorkbookPart {
    pub(super) sheets: Vec<SheetInfo>,
    /// The index of the active one among `sheets`, 0 if it is not there.
    active: usize,
    pub(super) parts: Vec<Option<String>>,
    /// The place of each of `sheets` among the `<sheet>`.
    pub(super) places: Vec<usize>,
    date1904: bool,
    pub(super) strict: bool,
    /// How many `<sheet>` it has, also of the kinds that are skipped: what
    /// `activeTab` counts.
    pub(super) tabs: usize,
}

impl WorkbookPart {
    pub(super) fn date_system(&self) -> DateSystem {
        date_system(self.date1904, self.strict)
    }
}

fn date_system(date1904: bool, strict: bool) -> DateSystem {
    match (date1904, strict) {
        (true, _) => DateSystem::Base1904,
        (false, true) => DateSystem::Strict1900,
        (false, false) => DateSystem::Base1900,
    }
}

/// Reads the Workbook part `part` ([ECMA-376-1] §18.2): its worksheets with
/// their parts and the date system.
fn read_workbook<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    part: &str,
    relationships: &Relationships,
    budget: &mut MemoryBudget,
) -> Result<WorkbookPart> {
    let entry = zip.entry(part)?.ok_or_else(|| missing(part))?;
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let mut workbook = WorkbookPart {
        sheets: Vec::new(),
        active: 0,
        parts: Vec::new(),
        places: Vec::new(),
        date1904: false,
        strict: false,
        tabs: 0,
    };
    // The Sheets stay with the Reader: the charges, of the strings and of
    // the capacity of the three lists, are given back only if reading fails.
    let mut charges = <[Charge; 4]>::default();
    let read = parse_workbook(
        &mut xml,
        part,
        relationships,
        budget,
        &mut workbook,
        &mut charges,
    );
    xml.release(budget);
    if let Err(error) = read {
        for charge in &mut charges {
            charge.clear(budget);
        }
        return Err(error);
    }
    Ok(workbook)
}

fn parse_workbook<B: std::io::BufRead>(
    xml: &mut XmlReader<B>,
    part: &str,
    relationships: &Relationships,
    budget: &mut MemoryBudget,
    workbook: &mut WorkbookPart,
    charges: &mut [Charge; 4],
) -> Result<()> {
    let mut depth = 0_usize;
    let mut in_sheets = false;
    let mut in_views = false;
    // [ECMA-376-1] §18.2.30 workbookView: the `activeTab` of the first one,
    // among every `<sheet>`; `bookViews` comes before `sheets` (§18.2.27).
    let mut active_tab = None;
    loop {
        let sheet = match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match depth {
                    1 if element.is(MAIN_NS, "workbook") => {
                        // [ECMA-376-1] §18.2.27: the conformance class says
                        // the dates of Strict, as for Excel, not the namespace.
                        workbook.strict =
                            element.attribute(None, "conformance")?.as_deref() == Some("strict");
                        None
                    }
                    1 => {
                        return Err(corrupt(
                            part,
                            "the root is not a Transitional or Strict workbook",
                        ));
                    }
                    2 if element.is(MAIN_NS, "workbookPr") => {
                        // [ECMA-376-1] §18.2.28 date1904, an xsd:boolean.
                        if let Some(value) = flag(&element, "date1904", |why| corrupt(part, why))? {
                            workbook.date1904 = value;
                        }
                        None
                    }
                    2 => {
                        in_sheets = element.is(MAIN_NS, "sheets");
                        in_views = element.is(MAIN_NS, "bookViews");
                        None
                    }
                    // Spec §9.1: one that cannot be read is the first Sheet.
                    3 if in_views
                        && active_tab.is_none()
                        && element.is(MAIN_NS, "workbookView") =>
                    {
                        let index = element.attribute(None, "activeTab")?;
                        // `+4` is an xsd:unsignedInt, but not for Excel.
                        let number = index.filter(|i| !i.starts_with('+'));
                        active_tab = Some(number.and_then(|i| i.parse().ok()).unwrap_or(0));
                        None
                    }
                    3 if in_sheets && element.is(MAIN_NS, "sheet") => {
                        let is_active = active_tab == u32::try_from(workbook.tabs).ok();
                        workbook.tabs = workbook.tabs.saturating_add(1);
                        // [ECMA-376-1] §18.2.19 sheet, §18.18.68 ST_SheetState.
                        let relationship = element
                            .attribute(Some(RELATIONSHIPS_NS), "id")?
                            .and_then(|id| relationships.get(&id));
                        // User decision (#738 9.2): another kind is skipped
                        // in silence, before its name.
                        if let Some(kind) = sheet_kind(relationship.map(|r| r.kind.as_str())) {
                            if is_active {
                                workbook.active = workbook.sheets.len();
                            }
                            // Spec §9.1 (user decisions, #296, #738 9.2): an
                            // empty name is no name, as in xls, for every kind.
                            let name = element
                                .attribute(None, "name")?
                                .filter(|name| !name.is_empty())
                                .ok_or_else(|| corrupt(part, "a Sheet has no name"))?;
                            let visibility = match element.attribute(None, "state")?.as_deref() {
                                Some("hidden") => SheetVisibility::Hidden,
                                Some("veryHidden") => SheetVisibility::VeryHidden,
                                _ => SheetVisibility::Visible,
                            };
                            Some((
                                decode_xstring(&name).into_owned(),
                                visibility,
                                kind,
                                relationship.and_then(|r| r.target.clone()),
                            ))
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            }
            XmlEvent::End => {
                if depth == 2 {
                    in_sheets = false;
                }
                depth = depth.saturating_sub(1);
                None
            }
            XmlEvent::Eof => return Ok(()),
            XmlEvent::Text(_) | XmlEvent::Other => None,
        };
        if let Some((name, visibility, kind, target)) = sheet {
            let len = name.len() + target.as_ref().map_or(0, String::len);
            let place = workbook.tabs.saturating_sub(1);
            let [strings, sheets, parts, places] = &mut *charges;
            strings
                .add(budget, len)
                .and_then(|()| {
                    sheets.push(
                        &mut workbook.sheets,
                        SheetInfo::of_kind(name, visibility, kind),
                        budget,
                    )
                })
                .and_then(|()| parts.push(&mut workbook.parts, target, budget))
                .and_then(|()| places.push(&mut workbook.places, place, budget))
                .map_err(|error| error.at_part(part))?;
        }
    }
}

/// The kind of a Sheet, which only the type of its relationship gives (spec
/// §6, §9.1): a broken one is a worksheet; none for another type.
fn sheet_kind(relationship: Option<&str>) -> Option<SheetKind> {
    match relationship {
        None | Some(WORKSHEET_REL) => Some(SheetKind::Worksheet),
        Some(CHARTSHEET_REL) => Some(SheetKind::Chartsheet),
        Some(DIALOGSHEET_REL) => Some(SheetKind::DialogSheet),
        Some(MACROSHEET_REL | INTL_MACROSHEET_REL) => Some(SheetKind::MacroSheet),
        Some(_) => None,
    }
}

/// The name of the Relationships part of the part `source` ([ECMA-376-2]
/// §6.5.2.3): `xl/workbook.xml` has `xl/_rels/workbook.xml.rels`.
pub(super) fn relationships_part(source: &str) -> String {
    match source.rsplit_once('/') {
        Some((folder, name)) => format!("{folder}/_rels/{name}.rels"),
        None => format!("_rels/{source}.rels"),
    }
}

/// The part that `target` names, relative to the folder of the part
/// `source` unless it starts with `/` ([ECMA-376-2] §6.4, §6.5.2), with
/// `\` read as `/` (spec §9.1); none if `..` leaves the package. The
/// segments count in `budget` while they are resolved (spec §10).
///
/// # Errors
///
/// [`ErrorKind::MemoryBudgetExceeded`] if the segments do not fit.
fn resolve_target(source: &str, target: &str, budget: &mut MemoryBudget) -> Result<Option<String>> {
    let mut segments: Vec<&str> = Vec::new();
    let mut charge = Charge::default();
    let resolved = segments_of(source, target, &mut segments, &mut charge, budget)
        .map(|inside| inside.then(|| segments.join("/")));
    charge.clear(budget);
    resolved
}

/// Pushes to `segments` the segments of the part that `target` names from
/// `source`, as [`resolve_target`] reads them, counting their capacity in
/// `charge`; `false` if `..` leaves the package.
fn segments_of<'a>(
    source: &'a str,
    target: &'a str,
    segments: &mut Vec<&'a str>,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    const SEPARATORS: [char; 2] = ['/', '\\'];
    if !target.starts_with(SEPARATORS) {
        for segment in source.split('/') {
            charge.push(segments, segment, budget)?;
        }
        // The source part itself is not a folder.
        segments.pop();
    }
    for segment in target.split(SEPARATORS) {
        match segment {
            "" | "." => {}
            ".." => {
                if segments.pop().is_none() {
                    return Ok(false);
                }
            }
            other => charge.push(segments, other, budget)?,
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::fmt::Write as _;
    use std::io::Cursor;

    use super::*;
    use crate::zip_source::tests::zip;
    use crate::{
        Border, BorderStyle, Color, Date, DateTime, Diagonal, DiagonalDirection, Duration,
        ErrorValue, HAlign, Script, Timestamp, Underline, VAlign, Value,
    };

    /// A Relationships part: (id, type after the Transitional prefix or a
    /// whole URI, target).
    fn rels(relationships: &[(&str, &str, &str)]) -> String {
        let mut xml = format!("<Relationships xmlns=\"{PACKAGE_RELATIONSHIPS_NS}\">");
        for (id, kind, target) in relationships {
            let kind = if kind.contains(':') {
                (*kind).to_owned()
            } else {
                format!("{RELATIONSHIPS_NS}/{kind}")
            };
            let _ = write!(
                xml,
                "<Relationship Id=\"{id}\" Type=\"{kind}\" Target=\"{target}\"/>"
            );
        }
        xml + "</Relationships>"
    }

    fn workbook(inside: &str) -> String {
        format!("<workbook xmlns=\"{MAIN_NS}\" xmlns:r=\"{RELATIONSHIPS_NS}\">{inside}</workbook>")
    }

    /// An empty Worksheet part ([ECMA-376-1] §18.3.1.99).
    fn empty_sheet() -> String {
        format!("<worksheet xmlns=\"{MAIN_NS}\"/>")
    }

    /// A package with `sheets` (the `<sheet>` elements), the workbook
    /// relationships `relationships` and the parts `more`.
    fn package(
        sheets: &str,
        relationships: &[(&str, &str, &str)],
        more: &[(&str, &str)],
    ) -> Cursor<Vec<u8>> {
        let mut parts = vec![
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            (
                "xl/workbook.xml",
                workbook(&format!("<sheets>{sheets}</sheets>")),
            ),
            ("xl/_rels/workbook.xml.rels", rels(relationships)),
        ];
        parts.extend(more.iter().map(|(name, xml)| (*name, (*xml).to_owned())));
        zip(&parts)
    }

    fn open(source: Cursor<Vec<u8>>) -> Result<crate::Reader<Cursor<Vec<u8>>>> {
        crate::Reader::open(source, ReadOptions::default())
    }

    fn names(reader: &mut crate::Reader<Cursor<Vec<u8>>>) -> Vec<(String, SheetVisibility)> {
        reader
            .sheets()
            .unwrap()
            .iter()
            .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
            .collect()
    }

    // Spec §6, §9.0; [ECMA-376-1] §18.2.19, §18.18.68: the Sheets in the
    // order of the file, with their visibility and the kind of their
    // relationship (#738 9.2; user decision: `xlIntlMacrosheet` is a macro
    // sheet, another kind is skipped). The parts come from the relationships
    // ([ECMA-376-1] §12.3.23 Workbook, §12.3.24 Worksheet).
    #[test]
    fn sheets_are_in_order_with_their_kind() {
        let source = package(
            "<sheet name=\"B\" sheetId=\"1\" r:id=\"rId2\"/>\
             <sheet name=\"Chart\" sheetId=\"2\" r:id=\"rId3\"/>\
             <sheet name=\"A_x0031_\" sheetId=\"3\" state=\"hidden\" r:id=\"rId1\"/>\
             <sheet name=\"Dialog\" sheetId=\"4\" r:id=\"rId4\"/>\
             <sheet name=\"C\" sheetId=\"5\" state=\"veryHidden\" r:id=\"rId5\"/>\
             <sheet name=\"Macro\" sheetId=\"6\" r:id=\"rId6\"/>\
             <sheet name=\"D\" sheetId=\"7\" state=\"shown\" r:id=\"rId7\"/>\
             <sheet name=\"Intl\" sheetId=\"8\" r:id=\"rId8\"/>\
             <sheet name=\"Other\" sheetId=\"9\" r:id=\"rId9\"/>",
            &[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                ("rId2", "worksheet", "worksheets/sheet2.xml"),
                ("rId3", "chartsheet", "chartsheets/sheet1.xml"),
                ("rId4", "dialogsheet", "dialogsheets/sheet1.xml"),
                ("rId5", "worksheet", "worksheets/sheet3.xml"),
                ("rId6", MACROSHEET_REL, "macrosheets/sheet1.xml"),
                ("rId7", "worksheet", "worksheets/sheet4.xml"),
                ("rId8", INTL_MACROSHEET_REL, "macrosheets/intlsheet1.xml"),
                ("rId9", "http://example.com/other", "other/sheet1.xml"),
            ],
            &[],
        );
        let mut reader = open(source).unwrap();
        assert_eq!(reader.format(), Format::Xlsx);
        assert_eq!(
            names(&mut reader),
            [
                ("B".to_owned(), SheetVisibility::Visible),
                ("Chart".to_owned(), SheetVisibility::Visible),
                ("A1".to_owned(), SheetVisibility::Hidden),
                ("Dialog".to_owned(), SheetVisibility::Visible),
                ("C".to_owned(), SheetVisibility::VeryHidden),
                ("Macro".to_owned(), SheetVisibility::Visible),
                ("D".to_owned(), SheetVisibility::Visible),
                ("Intl".to_owned(), SheetVisibility::Visible),
            ]
        );
        let kinds: Vec<_> = reader
            .sheets()
            .unwrap()
            .iter()
            .map(SheetInfo::kind)
            .collect();
        assert_eq!(
            kinds,
            [
                SheetKind::Worksheet,
                SheetKind::Chartsheet,
                SheetKind::Worksheet,
                SheetKind::DialogSheet,
                SheetKind::Worksheet,
                SheetKind::MacroSheet,
                SheetKind::Worksheet,
                SheetKind::MacroSheet,
            ]
        );
    }

    // Spec §9.1; [ECMA-376-1] §18.2.30: `activeTab` counts every `<sheet>`,
    // also one of an unknown kind, which is skipped. The values are what
    // Excel opens (#827 11.12a, tried on 2026-12-26), but for the skipped
    // one.
    #[test]
    fn the_active_sheet_is_the_active_tab_of_the_first_view() {
        let cases = [
            ("", 0),
            ("<bookViews/>", 0),
            ("<bookViews><workbookView/></bookViews>", 0),
            (
                "<bookViews><workbookView activeTab=\"1\"/><workbookView activeTab=\"4\"/></bookViews>",
                1,
            ),
            (
                "<bookViews><workbookView/><workbookView activeTab=\"4\"/></bookViews>",
                0,
            ),
            // The skipped one, the one after it, which is hidden, and none.
            ("<bookViews><workbookView activeTab=\"2\"/></bookViews>", 0),
            ("<bookViews><workbookView activeTab=\"3\"/></bookViews>", 2),
            ("<bookViews><workbookView activeTab=\"9\"/></bookViews>", 0),
            ("<bookViews><workbookView activeTab=\"-1\"/></bookViews>", 0),
            // No number for Excel, though XSD allows the sign (#827 11.11 R24).
            ("<bookViews><workbookView activeTab=\"+3\"/></bookViews>", 0),
            (
                "<bookViews><workbookView activeTab=\"1.5\"/></bookViews>",
                0,
            ),
            ("<bookViews><workbookView activeTab=\"x\"/></bookViews>", 0),
            (
                "<bookViews><workbookView activeTab=\"99999999999\"/></bookViews>",
                0,
            ),
        ];
        for (views, expected) in cases {
            let sheets = "<sheets>\
                 <sheet name=\"A\" sheetId=\"1\" r:id=\"rId1\"/>\
                 <sheet name=\"Chart\" sheetId=\"2\" r:id=\"rId2\"/>\
                 <sheet name=\"Other\" sheetId=\"3\" r:id=\"rId3\"/>\
                 <sheet name=\"B\" sheetId=\"4\" state=\"hidden\" r:id=\"rId1\"/>\
                 <sheet name=\"C\" sheetId=\"5\" r:id=\"rId1\"/></sheets>";
            let relationships = rels(&[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                ("rId2", "chartsheet", "chartsheets/sheet1.xml"),
                ("rId3", "http://example.com/other", "other/sheet1.xml"),
            ]);
            let source = zip(&[
                ("[Content_Types].xml", "<Types/>".to_owned()),
                (
                    "_rels/.rels",
                    rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                ),
                ("xl/workbook.xml", workbook(&format!("{views}{sheets}"))),
                ("xl/_rels/workbook.xml.rels", relationships),
            ]);
            let mut reader = open(source).unwrap();
            assert_eq!(reader.active_sheet().unwrap(), expected, "{views}");
        }
    }

    // Spec §6: a chartsheet has no rows, no column widths and no merged
    // ranges, and its part is not read; before `select_sheet` the same
    // methods are Usage.
    #[test]
    fn a_chartsheet_has_no_rows_widths_or_merges() {
        let source = package(
            "<sheet name=\"Chart\" sheetId=\"1\" r:id=\"rId1\"/>",
            &[("rId1", "chartsheet", "chartsheets/sheet1.xml")],
            &[],
        );
        let mut reader = open(source).unwrap();
        assert_eq!(reader.next_row().unwrap_err().kind(), ErrorKind::Usage);
        assert_eq!(reader.column_widths().unwrap_err().kind(), ErrorKind::Usage);
        assert_eq!(reader.merged_ranges().unwrap_err().kind(), ErrorKind::Usage);
        reader.select_sheet(0).unwrap();
        assert!(reader.next_row().unwrap().is_none());
        assert_eq!(reader.column_widths().unwrap(), ColumnWidths::default());
        assert_eq!(reader.merged_ranges().unwrap(), []);
    }

    fn date1904(inside: &str) -> Result<bool> {
        let source = zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            ("xl/workbook.xml", workbook(inside)),
            ("xl/_rels/workbook.xml.rels", rels(&[])),
        ]);
        Reader::open(source, ReadOptions::default()).map(|reader| reader.date1904)
    }

    // [ECMA-376-1] §18.2.28: date1904 is an xsd:boolean, false by default;
    // a value that is not a boolean is a broken file (spec §9.1).
    #[test]
    fn the_date_system_comes_from_workbook_pr() {
        assert!(!date1904("").unwrap());
        assert!(!date1904("<workbookPr/>").unwrap());
        assert!(date1904("<workbookPr date1904=\"1\"/>").unwrap());
        assert!(date1904("<workbookPr date1904=\" true \"/>").unwrap());
        assert!(!date1904("<workbookPr date1904=\"false\"/>").unwrap());
        let error = date1904("<workbookPr date1904=\"yes\"/>").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("xl/workbook.xml"));
    }

    // Spec §9.1, [ECMA-376-2] §6.4, §6.5.2: targets are relative to the
    // folder of the source part, or absolute; `\`, `.`, `..`, case and
    // percent-encoding are tolerated. The relationships of the package
    // (§6.5.2.2) and of a part (§6.5.2.3), each a §6.5.3 Relationship.
    #[test]
    fn targets_resolve_against_the_source_part() {
        let source = package(
            "<sheet name=\"1\" r:id=\"rId1\"/><sheet name=\"2\" r:id=\"rId2\"/>\
             <sheet name=\"3\" r:id=\"rId3\"/><sheet name=\"4\" r:id=\"rId4\"/>",
            &[
                ("rId1", "worksheet", "/xl/worksheets/sheet1.xml"),
                ("rId2", "worksheet", "worksheets\\Sheet2.XML"),
                ("rId3", "worksheet", "./a/../../xl/worksheets/sheet3.xml"),
                ("rId4", "worksheet", "worksheets/sheet%204.xml"),
            ],
            &[
                ("xl/worksheets/sheet1.xml", &empty_sheet()),
                ("xl/worksheets/sheet2.xml", &empty_sheet()),
                ("xl/worksheets/sheet3.xml", &empty_sheet()),
                ("xl/worksheets/sheet 4.xml", &empty_sheet()),
            ],
        );
        let mut reader = open(source).unwrap();
        for index in 0..4 {
            reader.select_sheet(index).unwrap();
        }
        let mut budget = crate::memory::budget();
        assert_eq!(
            resolve_target("", "/xl/workbook.xml", &mut budget)
                .unwrap()
                .as_deref(),
            Some("xl/workbook.xml")
        );
        assert_eq!(
            resolve_target("xl/workbook.xml", "../../x.xml", &mut budget).unwrap(),
            None
        );
        assert_eq!(budget.used(), 0);
        assert_eq!(
            relationships_part("xl/workbook.xml"),
            "xl/_rels/workbook.xml.rels"
        );
        assert_eq!(relationships_part("book.xml"), "_rels/book.xml.rels");
    }

    // Spec §6: the exact name wins, then the first name equal regardless of
    // case; by index only the Sheets of `sheets()` count; no match is a
    // usage error that does not poison.
    #[test]
    fn sheets_are_selected_by_index_or_name() {
        let source = package(
            "<sheet name=\"data\" r:id=\"rId1\"/><sheet name=\"Data\" r:id=\"rId2\"/>\
             <sheet name=\"Ärger\" r:id=\"rId3\"/>",
            &[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                ("rId2", "worksheet", "worksheets/sheet2.xml"),
                ("rId3", "worksheet", "worksheets/sheet3.xml"),
            ],
            &[
                ("xl/worksheets/sheet1.xml", &empty_sheet()),
                ("xl/worksheets/sheet2.xml", &empty_sheet()),
                ("xl/worksheets/sheet3.xml", &empty_sheet()),
            ],
        );
        let crate::Reader::Xlsx(mut reader) = open(source).unwrap() else {
            unreachable!("the source is an xlsx");
        };
        reader.select_sheet("Data").unwrap();
        assert_eq!(reader.selected, Some(1));
        reader.select_sheet("DATA").unwrap();
        assert_eq!(reader.selected, Some(0));
        reader.select_sheet("ärger").unwrap();
        assert_eq!(reader.selected, Some(2));
        reader.select_sheet(2).unwrap();
        for wrong in [SheetSelector::Index(3), SheetSelector::Name("nope")] {
            let error = reader.select_sheet(wrong).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage);
        }
        reader.select_sheet(0).unwrap();
    }

    fn open_error(source: Cursor<Vec<u8>>) -> Error {
        open(source).err().unwrap()
    }

    // Spec §9.1: the package relationships, the Workbook part and its
    // relationships are needed to open; a Sheet without a name is broken.
    #[test]
    fn missing_workbook_parts_are_corrupt_when_opening() {
        let workbook_xml = workbook("<sheets/>");
        let cases = [
            (vec![], "_rels/.rels"),
            (
                vec![("_rels/.rels", rels(&[("rId1", "styles", "x.xml")]))],
                "_rels/.rels",
            ),
            (
                vec![(
                    "_rels/.rels",
                    rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                )],
                "xl/workbook.xml",
            ),
            (
                vec![
                    (
                        "_rels/.rels",
                        rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                    ),
                    ("xl/workbook.xml", workbook_xml.clone()),
                ],
                "xl/_rels/workbook.xml.rels",
            ),
            (
                vec![
                    (
                        "_rels/.rels",
                        rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                    ),
                    (
                        "xl/workbook.xml",
                        workbook("<sheets><sheet r:id=\"rId1\"/></sheets>"),
                    ),
                    ("xl/_rels/workbook.xml.rels", rels(&[])),
                ],
                "xl/workbook.xml",
            ),
            // Spec §9.1 (user decision, #296): an empty name is no name.
            (
                vec![
                    (
                        "_rels/.rels",
                        rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                    ),
                    (
                        "xl/workbook.xml",
                        workbook("<sheets><sheet name=\"\" r:id=\"rId1\"/></sheets>"),
                    ),
                    ("xl/_rels/workbook.xml.rels", rels(&[])),
                ],
                "xl/workbook.xml",
            ),
            // Spec §9.1 (user decision, #738 9.2): a Sheet that is not a
            // worksheet needs a name too.
            (
                vec![
                    (
                        "_rels/.rels",
                        rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                    ),
                    (
                        "xl/workbook.xml",
                        workbook("<sheets><sheet name=\"\" r:id=\"rId1\"/></sheets>"),
                    ),
                    (
                        "xl/_rels/workbook.xml.rels",
                        rels(&[("rId1", "chartsheet", "chartsheets/sheet1.xml")]),
                    ),
                ],
                "xl/workbook.xml",
            ),
            (
                vec![
                    (
                        "_rels/.rels",
                        rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                    ),
                    ("xl/workbook.xml", "<book/>".to_owned()),
                    ("xl/_rels/workbook.xml.rels", rels(&[])),
                ],
                "xl/workbook.xml",
            ),
        ];
        for (mut parts, part) in cases {
            parts.push(("[Content_Types].xml", "<Types/>".to_owned()));
            let error = open_error(zip(&parts));
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{part}");
            assert_eq!(error.location().part(), Some(part));
        }
    }

    // Spec §9.1, [ECMA-376-2] §6.5.3 (user decision, #296): the first
    // relationship of a type is the first in the file (`rId2`, though
    // `rId10` comes first as text), and of two with the same id the first
    // counts.
    #[test]
    fn relationships_count_in_the_order_of_the_file() {
        let bold = format!(
            "<styleSheet xmlns=\"{MAIN_NS}\"><fonts><font/><font><b/></font></fonts>\
             <cellXfs><xf/><xf fontId=\"1\"/></cellXfs></styleSheet>"
        );
        let plain =
            format!("<styleSheet xmlns=\"{MAIN_NS}\"><cellXfs><xf/></cellXfs></styleSheet>");
        let data = format!(
            "<worksheet xmlns=\"{MAIN_NS}\"><sheetData><row r=\"1\"><c r=\"A1\" s=\"1\"><v>1</v></c>\
             </row></sheetData></worksheet>"
        );
        let source = zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            (
                "xl/workbook.xml",
                workbook("<sheets><sheet name=\"S\" r:id=\"rId1\"/></sheets>"),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                rels(&[
                    ("rId2", "styles", "bold.xml"),
                    ("rId10", "styles", "plain.xml"),
                    ("rId1", "worksheet", "worksheets/data.xml"),
                    ("rId1", "worksheet", "worksheets/empty.xml"),
                ]),
            ),
            ("xl/bold.xml", bold),
            ("xl/plain.xml", plain),
            ("xl/worksheets/data.xml", data),
            ("xl/worksheets/empty.xml", empty_sheet()),
        ]);
        let mut reader = open(source).unwrap();
        reader.select_sheet(0).unwrap();
        let id = reader.next_row().unwrap().unwrap().get(0).unwrap().style();
        assert_eq!(reader.style(id).unwrap().font.bold, Some(true));
    }

    // Spec §9.1, [ECMA-376-1] §18.3.1.99 (user decision, #296): a Worksheet
    // part whose root is not `worksheet` in the main namespace is Corrupt in
    // `select_sheet`.
    #[test]
    fn a_sheet_with_another_root_is_corrupt() {
        for part in ["<worksheet/>", "<chartsheet xmlns=\"x\"/>"] {
            let source = package(
                "<sheet name=\"S\" r:id=\"rId1\"/>",
                &[("rId1", "worksheet", "worksheets/sheet1.xml")],
                &[("xl/worksheets/sheet1.xml", part)],
            );
            let error = open(source).unwrap().select_sheet(0).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{part}");
            assert_eq!(error.location().sheet(), Some("S"));
        }
    }

    // Spec §8.2, §9.1: a missing Sheet part, a broken relationship and an
    // external target are Corrupt in `select_sheet`, which poisons the
    // Reader; the other Sheets are still listed when opening.
    #[test]
    fn a_missing_sheet_part_is_corrupt_when_selected() {
        let sheets = "<sheet name=\"ok\" r:id=\"rId1\"/><sheet name=\"gone\" r:id=\"rId2\"/>\
                      <sheet name=\"no id\"/><sheet name=\"wrong id\" r:id=\"rId9\"/>\
                      <sheet name=\"far\" r:id=\"rId3\"/>";
        let relationships = [
            ("rId1", "worksheet", "worksheets/sheet1.xml"),
            ("rId2", "worksheet", "worksheets/sheet2.xml"),
            (
                "rId3",
                "worksheet",
                "https://example.com/sheet.xml\" TargetMode=\"External",
            ),
        ];
        for broken in 1..5 {
            let source = package(
                sheets,
                &relationships,
                &[("xl/worksheets/sheet1.xml", &empty_sheet())],
            );
            let mut reader = open(source).unwrap();
            assert_eq!(reader.sheets().unwrap().len(), 5);
            reader.select_sheet(0).unwrap();
            let error = reader.select_sheet(broken).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{broken}");
            assert!(error.location().sheet().is_some());
            assert_eq!(reader.sheets().unwrap_err().kind(), ErrorKind::Usage);
            assert_eq!(reader.select_sheet(0).unwrap_err().kind(), ErrorKind::Usage);
        }
    }

    // Spec §9.1: a part is Strict by its own namespaces, whatever the
    // others are; `strict.xlsx` of tests/strict.rs is a whole Workbook. A
    // Strict namespace of something else is not `SpreadsheetML`.
    #[test]
    fn strict_and_transitional_parts_read_together() {
        let with_root = |namespace: &str| {
            open(zip(&[
                ("[Content_Types].xml", "<Types/>".to_owned()),
                (
                    "_rels/.rels",
                    rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                ),
                (
                    "xl/workbook.xml",
                    format!(
                        "<workbook xmlns=\"http://purl.oclc.org/ooxml/{namespace}\">\
                         <sheets><sheet name=\"S\"/></sheets></workbook>"
                    ),
                ),
                ("xl/_rels/workbook.xml.rels", rels(&[])),
            ]))
        };
        let mut reader = with_root("spreadsheetml/main").unwrap();
        assert_eq!(reader.sheets().unwrap()[0].name(), "S");
        let error = with_root("wordprocessingml/main").err().unwrap();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }

    // Spec §6: the options of `xlsx::Reader::open` cannot declare another
    // format.
    #[test]
    fn another_declared_format_is_a_usage_error() {
        let source = package("", &[], &[]);
        let options = ReadOptions::default().format(Format::Xls);
        assert_eq!(
            Reader::open(source, options).err().unwrap().kind(),
            ErrorKind::Usage
        );
    }

    // Spec §10.1, CONTRIBUTING: the Sheets grow with the file, so they count
    // in the Memory Budget.
    #[test]
    fn the_sheets_count_in_the_memory_budget() {
        let name = "n".repeat(1000);
        let mut sheets = String::new();
        for i in 0..2000 {
            let _ = write!(sheets, "<sheet name=\"{name}{i}\" r:id=\"rId1\"/>");
        }
        let source = package(
            &sheets,
            &[("rId1", "worksheet", "worksheets/sheet1.xml")],
            &[],
        );
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let error = crate::Reader::open(source, options).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("xl/workbook.xml"));
    }

    // Spec §10: the Sheets that stay with the Reader count their allocated
    // capacity.
    #[test]
    fn the_sheets_count_their_capacity() {
        let mut sheets = String::new();
        for i in 0..1_025 {
            let _ = write!(sheets, "<sheet name=\"s{i}\"/>");
        }
        let reader = Reader::open(package(&sheets, &[], &[]), ReadOptions::default()).unwrap();
        let names: usize = reader.sheets.iter().map(|sheet| sheet.name().len()).sum();
        let held = reader.sheets.capacity() * size_of::<SheetInfo>()
            + reader.parts.capacity() * size_of::<Option<String>>()
            + names;
        assert!(
            reader.budget.used() >= held,
            "{} < {held}",
            reader.budget.used()
        );
    }

    // Spec §10: the relationships count their allocated capacity: 8.193
    // fit at 64 bytes each, not at 72 with the capacity doubled.
    #[test]
    fn the_relationships_count_their_capacity() {
        let mut relationships = vec![("rId1".to_owned(), "officeDocument", "xl/workbook.xml")];
        relationships.extend((0..8_192).map(|i| (format!("r{i}"), "k:", "t")));
        let relationships: Vec<(&str, &str, &str)> = relationships
            .iter()
            .map(|(id, kind, target)| (id.as_str(), *kind, *target))
            .collect();
        let error = tight_open_error(zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            ("_rels/.rels", rels(&relationships)),
        ]));
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("_rels/.rels"));
    }

    // Spec §10: resolving a Target counts its segments: 50.000 `a/` are
    // 100 KB of text, but 800 KB of segments.
    #[test]
    fn resolving_a_target_counts_its_segments() {
        let target = "a/".repeat(50_000);
        let error = tight_open_error(zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[
                    ("rId1", "officeDocument", "xl/workbook.xml"),
                    ("rId2", "k:", &target),
                ]),
            ),
        ]));
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("_rels/.rels"));
    }

    const THEME_XML: &str = "<a:theme xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\">\
        <a:themeElements><a:clrScheme name=\"Office\">\
        <a:dk1><a:sysClr val=\"windowText\" lastClr=\"000000\"/></a:dk1>\
        <a:lt1><a:sysClr val=\"window\" lastClr=\"FFFFFF\"/></a:lt1>\
        <a:dk2><a:srgbClr val=\"0E2841\"/></a:dk2><a:lt2><a:srgbClr val=\"E8E8E8\"/></a:lt2>\
        <a:accent1><a:srgbClr val=\"156082\"/></a:accent1><a:accent2><a:srgbClr val=\"E97132\"/></a:accent2>\
        <a:accent3><a:srgbClr val=\"196B24\"/></a:accent3><a:accent4><a:srgbClr val=\"0F9ED5\"/></a:accent4>\
        <a:accent5><a:srgbClr val=\"A02B93\"/></a:accent5><a:accent6><a:srgbClr val=\"4EA72E\"/></a:accent6>\
        <a:hlink><a:srgbClr val=\"467886\"/></a:hlink><a:folHlink><a:srgbClr val=\"96607D\"/></a:folHlink>\
        </a:clrScheme></a:themeElements>\
        <a:objectDefaults><a:clrScheme name=\"Other\"><a:dk1><a:srgbClr val=\"123456\"/></a:dk1></a:clrScheme></a:objectDefaults>\
        </a:theme>";

    /// A Reader of a Workbook with `styles` as `styles.xml` (none: no part)
    /// and `theme` as its Theme.
    fn styled(styles: Option<&str>, theme: Option<&str>) -> Result<Reader<Cursor<Vec<u8>>>> {
        let mut parts = vec![
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            ("xl/workbook.xml", workbook("<sheets/>")),
            (
                "xl/_rels/workbook.xml.rels",
                rels(&[
                    ("rId1", "styles", "styles.xml"),
                    ("rId2", "theme", "theme/theme1.xml"),
                ]),
            ),
        ];
        if let Some(styles) = styles {
            parts.push((
                "xl/styles.xml",
                format!("<styleSheet xmlns=\"{MAIN_NS}\">{styles}</styleSheet>"),
            ));
        }
        if let Some(theme) = theme {
            parts.push(("xl/theme/theme1.xml", theme.to_owned()));
        }
        Reader::open(zip(&parts), ReadOptions::default())
    }

    fn style_of(reader: &Reader<Cursor<Vec<u8>>>, index: u32) -> Style {
        let id = reader.row.give(StyleId::from_test(index));
        reader.style(id).unwrap().clone()
    }

    const DEFAULT_FONT: &str =
        "<font><sz val=\"11\"/><color theme=\"1\"/><name val=\"Aptos Narrow\"/></font>";

    // Spec §9.1, [ECMA-376-1] §18.8.30 (user decision, #296): a `numFmt`
    // without `numFmtId` or `formatCode` is ignored: General stays General.
    #[test]
    fn a_number_format_without_id_or_code_is_ignored() {
        let styles = "<numFmts><numFmt formatCode=\"0.0\"/><numFmt numFmtId=\"164\"/></numFmts>\
                      <cellXfs><xf/><xf numFmtId=\"164\"/></cellXfs>";
        let reader = styled(Some(styles), None).unwrap();
        // Both Styles are General, the default: no Number Format of their
        // own.
        assert_eq!(style_of(&reader, 1).number_format, None);
    }

    // Spec §9.1, [ECMA-376-1] §18.8.29: `name/@val` (`CT_FontName`) is an
    // `ST_Xstring`: its `_xHHHH_` escapes are decoded, as in `formatCode`.
    #[test]
    fn a_font_name_is_an_xstring() {
        let styles = format!(
            "<fonts>{DEFAULT_FONT}<font><name val=\"A_x0026_B\"/></font></fonts>\
             <cellXfs><xf/><xf fontId=\"1\"/></cellXfs>"
        );
        let reader = styled(Some(&styles), None).unwrap();
        assert_eq!(style_of(&reader, 1).font.name.as_deref(), Some("A&B"));
    }

    // Spec §5.3: a Style holds only what differs from cellXfs[0], the
    // default of the Workbook; [ECMA-376-1] §18.8.1, §18.8.22, §18.8.33,
    // §18.8.45; §18.3.1.15 colours, §18.18.3 borders, §18.18.40 and
    // §18.18.88 alignments, §18.18.85 underlines; [MS-OI29500] 2.1.721:
    // the cell style under an xf is not applied.
    #[test]
    fn styles_hold_what_differs_from_the_default() {
        let styles = format!(
            "<numFmts count=\"1\"><numFmt numFmtId=\"164\" formatCode=\"0.0_x0025_\"/></numFmts>\
             <fonts>{DEFAULT_FONT}\
             <font><b/><sz val=\"11\"/><color rgb=\"FFFF0000\"/><name val=\"Aptos Narrow\"/></font>\
             <font><i val=\"1\"/><strike/><u val=\"double\"/><sz val=\"14.5\"/><color theme=\"1\"/><name val=\"Arial\"/></font>\
             <font><b val=\"0\"/><u val=\"singleAccounting\"/><sz val=\"11\"/><color theme=\"1\"/><name val=\"Aptos Narrow\"/></font>\
             </fonts>\
             <fills><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill>\
             <fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFFFC000\"/><bgColor indexed=\"64\"/></patternFill></fill>\
             <fill><patternFill patternType=\"darkGray\"><fgColor rgb=\"FF00FF00\"/></patternFill></fill></fills>\
             <borders><border><left/><right/><top/><bottom/><diagonal/></border>\
             <border><left style=\"thin\"><color rgb=\"FF0000FF\"/></left><right style=\"slantDashDot\"/>\
             <top style=\"none\"/><bottom style=\"wavy\"><color rgb=\"FF0000FF\"/></bottom><diagonal/></border></borders>\
             <cellStyleXfs><xf fontId=\"1\" fillId=\"2\"/></cellStyleXfs>\
             <cellXfs>\
             <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>\
             <xf fontId=\"1\" applyFont=\"0\"/>\
             <xf fontId=\"2\" fillId=\"2\" borderId=\"1\"/>\
             <xf fontId=\"3\" fillId=\"3\"/>\
             <xf><alignment horizontal=\"centerContinuous\" vertical=\"top\" wrapText=\"1\" shrinkToFit=\"true\" textRotation=\"45\"/></xf>\
             <xf><alignment horizontal=\"middle\" textRotation=\"135\"/></xf>\
             <xf><alignment vertical=\"bottom\" textRotation=\"255\"/><protection locked=\"0\" hidden=\"1\"/></xf>\
             <xf><alignment textRotation=\"200\"/></xf>\
             <xf numFmtId=\"164\"/><xf numFmtId=\"14\"/><xf numFmtId=\"200\"/>\
             <xf fontId=\"99\" fillId=\"99\" borderId=\"99\"/>\
             </cellXfs>"
        );
        let reader = styled(Some(&styles), Some(THEME_XML)).unwrap();
        let red = Color::rgb(0xFF, 0, 0);
        let blue = Color::rgb(0, 0, 0xFF);
        let mut expected = vec![Style::default(); 12];
        expected[1].font.bold = Some(true);
        expected[1].font.color = Some(red);
        expected[2].font.name = Some("Arial".into());
        expected[2].font.size = Some(14.5);
        expected[2].font.italic = Some(true);
        expected[2].font.strikethrough = Some(true);
        expected[2].font.underline = Some(Underline::Double);
        expected[2].fill = Some(Color::rgb(0xFF, 0xC0, 0));
        expected[2].borders.left = Some(Border::new(BorderStyle::Thin, Some(blue)));
        expected[2].borders.right = Some(Border::new(BorderStyle::SlantDashDot, None));
        expected[3].font.underline = Some(Underline::SingleAccounting);
        expected[4].h_align = Some(HAlign::CenterContinuous);
        expected[4].v_align = Some(VAlign::Top);
        expected[4].wrap_text = Some(true);
        expected[4].shrink_to_fit = Some(true);
        expected[4].rotation = Some(45);
        expected[5].rotation = Some(-45);
        expected[6].vertical_text = Some(true);
        expected[6].locked = Some(false);
        expected[6].hidden = Some(true);
        expected[8].number_format = Some("0.0%".into());
        expected[9].number_format = Some("m/d/yyyy".into());
        for (index, style) in expected.iter().enumerate() {
            let index = u32::try_from(index).unwrap();
            assert_eq!(&style_of(&reader, index), style, "cellXfs[{index}]");
        }
        // Spec §8.4: an id past cellXfs gives the default.
        assert_eq!(style_of(&reader, 12), Style::default());
        // Spec §5.1: what the Number Formats make of a serial.
        assert_eq!(reader.date_kinds[8], None);
        assert_eq!(reader.date_kinds[9], Some(DateKind::Date));
        assert_eq!(reader.date_kinds[0], None);
    }

    // [ECMA-376-1] §18.4.14 vertAlign, §22.9.2.17: `baseline`, a value that
    // is not of the schema and none are no script (spec §9.1).
    #[test]
    fn vert_align_gives_superscript_and_subscript() {
        for (element, expected) in [
            (
                "<vertAlign val=\"superscript\"/>",
                Some(Script::Superscript),
            ),
            ("<vertAlign val=\"subscript\"/>", Some(Script::Subscript)),
            ("<vertAlign val=\"baseline\"/>", None),
            ("<vertAlign val=\"middle\"/>", None),
            ("<vertAlign/>", None),
        ] {
            let styles = format!(
                "<fonts>{DEFAULT_FONT}<font>{element}<sz val=\"11\"/></font></fonts>\
                 <cellXfs><xf/><xf fontId=\"1\"/></cellXfs>"
            );
            let reader = styled(Some(&styles), None).unwrap();
            assert_eq!(style_of(&reader, 1).font.script, expected, "{element}");
        }
    }

    /// The indent of `cellXfs[1]` with the attribute `indent`.
    fn indent_read(indent: &str) -> Result<Option<u8>> {
        let styles = format!(
            "<cellXfs><xf/><xf><alignment horizontal=\"center\" indent=\"{indent}\"/></xf></cellXfs>"
        );
        styled(Some(&styles), None).map(|reader| style_of(&reader, 1).indent)
    }

    // [ECMA-376-1] §18.8.1 `indent`; spec §5.3 (user decision, #827 11.3b):
    // with any alignment, 251 to 255 as 250, above none as in Excel; a value
    // that is not an integer is Corrupt (spec §9.1).
    #[test]
    fn indents_are_read_up_to_250() {
        for (indent, expected) in [
            ("0", None),
            ("1", Some(1)),
            ("250", Some(250)),
            ("251", Some(250)),
            ("255", Some(250)),
            ("256", None),
            ("4294967298", None),
            ("-1", None),
        ] {
            assert_eq!(indent_read(indent).unwrap(), expected, "{indent}");
        }
        for indent in ["", "big", "1.5"] {
            let error = indent_read(indent).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{indent}");
        }
    }

    // [ECMA-376-1] §18.8.4 border, §18.8.13 diagonal: a line needs both a
    // style and a direction, as in Excel.
    #[test]
    fn diagonals_need_a_style_and_a_direction() {
        let line = "<diagonal style=\"medium\"><color rgb=\"FFFF0000\"/></diagonal>";
        let border = Border::new(BorderStyle::Medium, Some(Color::rgb(0xFF, 0, 0)));
        for (flags, line, expected) in [
            ("diagonalUp=\"1\"", line, Some(DiagonalDirection::Up)),
            ("diagonalDown=\"true\"", line, Some(DiagonalDirection::Down)),
            (
                "diagonalUp=\"1\" diagonalDown=\"1\"",
                line,
                Some(DiagonalDirection::Both),
            ),
            ("diagonalUp=\"0\"", line, None),
            ("", line, None),
            ("diagonalUp=\"1\"", "<diagonal/>", None),
        ] {
            let styles = format!(
                "<borders><border/><border {flags}>{line}</border></borders>\
                 <cellXfs><xf/><xf borderId=\"1\"/></cellXfs>"
            );
            let reader = styled(Some(&styles), None).unwrap();
            assert_eq!(
                style_of(&reader, 1).borders.diagonal,
                expected.map(|direction| Diagonal::new(direction, border)),
                "{flags} {line}"
            );
        }
        let styles = "<borders><border diagonalUp=\"x\"/></borders><cellXfs><xf/></cellXfs>";
        let error = styled(Some(styles), None).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }

    // Spec §5.3 (Phase 9 grilling, Q12, #392): what cellXfs[0] does not
    // say, here because it is unreadable, has its neutral value, and an
    // explicit neutral value is absent.
    #[test]
    fn explicit_neutral_values_are_absent() {
        let styles = format!(
            "<fonts>{DEFAULT_FONT}</fonts>\
             <cellXfs>\
             <xf><alignment horizontal=\"x\" vertical=\"x\" textRotation=\"200\"/></xf>\
             <xf><alignment horizontal=\"general\" vertical=\"bottom\" textRotation=\"0\"/></xf>\
             </cellXfs>"
        );
        let reader = styled(Some(&styles), None).unwrap();
        assert_eq!(style_of(&reader, 1), Style::default());
    }

    fn font_colors(colors: &[&str], theme: Option<&str>, extra: &str) -> Vec<Option<Color>> {
        let mut fonts = String::from(DEFAULT_FONT);
        let mut xfs = String::from("<xf/>");
        for (index, color) in colors.iter().enumerate() {
            let _ = write!(
                fonts,
                "<font><sz val=\"11\"/>{color}<name val=\"Aptos Narrow\"/></font>"
            );
            let _ = write!(xfs, "<xf fontId=\"{}\"/>", index + 1);
        }
        let styles = format!("<fonts>{fonts}</fonts><cellXfs>{xfs}</cellXfs>{extra}");
        let reader = styled(Some(&styles), theme).unwrap();
        (1..=colors.len())
            .map(|index| style_of(&reader, u32::try_from(index).unwrap()).font.color)
            .collect()
    }

    // Spec §5.3: theme colours in Excel's order (0/1 and 2/3 swapped,
    // confirmed by `theme-colors.ods` in 4.22), a system colour by its
    // lastClr, the tint with HLSMAX 240 (white with tint -0.5 is `808080`
    // in `theme-colors.ods`), the default palette, theme > rgb > indexed
    // ([MS-OI29500] 2.1.704 a); auto, indexed 64 and a theme past the
    // scheme are absent. The Theme part ([ECMA-376-1] §14.2.7), its
    // §20.1.6.2 clrScheme of §20.1.2.3.32 srgbClr and sysClr
    // ([MS-OI29500] 2.1.1242).
    #[test]
    fn colors_resolve_as_excel_does() {
        let colors = font_colors(
            &[
                "<color theme=\"0\"/>",
                "<color theme=\"2\"/>",
                "<color theme=\"3\"/>",
                "<color theme=\"4\" tint=\"0.39997558519241921\"/>",
                "<color theme=\"11\" tint=\"x\"/>",
                "<color indexed=\"10\"/>",
                "<color indexed=\"2\" rgb=\"FF00FF00\" theme=\"5\"/>",
                "<color rgb=\"00123456\" indexed=\"10\"/>",
                "<color auto=\"1\"/>",
                "<color indexed=\"64\"/>",
                "<color theme=\"12\"/>",
                "<color rgb=\"FFFFFF\" tint=\"-0.5\"/>",
            ],
            Some(THEME_XML),
            "",
        );
        let rgb = |value: u32| {
            let [_, r, g, b] = value.to_be_bytes();
            Some(Color::rgb(r, g, b))
        };
        assert_eq!(
            colors,
            [
                rgb(0xFF_FFFF),
                rgb(0xE8_E8E8),
                rgb(0x0E_2841),
                rgb(0x44_B3E1),
                rgb(0x96_607D),
                rgb(0xFF_0000),
                rgb(0xE9_7132),
                rgb(0x12_3456),
                None,
                None,
                None,
                rgb(0x80_8080),
            ]
        );
        // The default font, theme 1, is dk1: the same as the default.
        let reader = styled(
            Some(&format!(
                "<fonts>{DEFAULT_FONT}</fonts><cellXfs><xf/></cellXfs>"
            )),
            Some(THEME_XML),
        )
        .unwrap();
        assert_eq!(style_of(&reader, 0), Style::default());
        // Without a Theme part the theme colours are absent.
        assert_eq!(font_colors(&["<color theme=\"4\"/>"], None, ""), [None]);
        // [MS-OI29500] 2.1.709: a custom palette replaces the default.
        let palette =
            "<colors><indexedColors><rgbColor rgb=\"FF010203\"/></indexedColors></colors>";
        assert_eq!(
            font_colors(
                &["<color indexed=\"0\"/>", "<color indexed=\"10\"/>"],
                None,
                palette
            ),
            [rgb(0x01_0203), rgb(0xFF_0000)]
        );
    }

    // Spec §9.1, [MS-OI29500] 2.1.705 b: Excel ignores what fills 0 and 1
    // say, and [ECMA-376-1] §18.8.32 a pattern other than solid; styles.xml
    // (§12.3.20) and the Theme may be missing.
    #[test]
    fn reserved_fills_and_missing_parts_give_the_default() {
        let styles = "<fills><fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFFF0000\"/></patternFill></fill></fills>\
                      <cellXfs><xf/><xf fillId=\"0\"/></cellXfs>";
        let reader = styled(Some(styles), None).unwrap();
        assert_eq!(style_of(&reader, 1), Style::default());
        let reader = styled(None, None).unwrap();
        assert_eq!(style_of(&reader, 0), Style::default());
        assert_eq!(reader.date_kinds, [None]);
        let reader = styled(Some(""), None).unwrap();
        assert_eq!(style_of(&reader, 0), Style::default());
    }

    // Spec §8, §9.1: a number that cannot be read, a boolean that is not one
    // or XML that is not well formed are a broken file.
    #[test]
    fn broken_styles_are_corrupt() {
        for styles in [
            "<fonts><font><sz val=\"abc\"/></font></fonts>",
            // Spec §9.1, [ECMA-376-1] §18.4.11: a size that is not finite
            // or not positive.
            "<fonts><font><sz val=\"NaN\"/></font></fonts>",
            "<fonts><font><sz val=\"inf\"/></font></fonts>",
            "<fonts><font><sz val=\"0\"/></font></fonts>",
            "<fonts><font><sz val=\"-3\"/></font></fonts>",
            "<cellXfs><xf fontId=\"x\"/></cellXfs>",
            "<cellXfs><xf><alignment wrapText=\"yes\"/></xf></cellXfs>",
            "<cellXfs><xf><alignment textRotation=\"1.5\"/></xf></cellXfs>",
            "<fonts><font></fonts>",
        ] {
            let error = styled(Some(styles), None).err().unwrap();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{styles}");
            assert_eq!(error.location().part(), Some("xl/styles.xml"));
        }
    }

    // Spec §9.1 (user decision, #523 8.18 R18): an integer `textRotation`
    // out of range, even negative or past u32, is no rotation.
    #[test]
    fn a_text_rotation_out_of_range_is_no_rotation() {
        for value in ["-5", "4294967296", "181"] {
            let styles =
                format!("<cellXfs><xf/><xf><alignment textRotation=\"{value}\"/></xf></cellXfs>");
            let reader = styled(Some(&styles), None).unwrap();
            assert_eq!(style_of(&reader, 1), Style::default(), "{value}");
        }
    }

    // Spec §5.3 (user decision, #523 8.18 R19): `textRotation` decodes as
    // `trot` of xls: vertical text has no rotation, a value out of range
    // leaves both absent. Seen from a plain `xf` (rotation 0, not vertical)
    // after a default `xf` with the value, where an absent value is the
    // neutral one (Q12): rotation 0, not vertical.
    #[test]
    fn text_rotation_reads_as_trot_of_xls() {
        for (value, expected) in [
            ("255", (None, Some(false))),
            ("200", (None, None)),
            ("-1", (None, None)),
            ("135", (Some(0), None)),
        ] {
            let styles =
                format!("<cellXfs><xf><alignment textRotation=\"{value}\"/></xf><xf/></cellXfs>");
            let reader = styled(Some(&styles), None).unwrap();
            let style = style_of(&reader, 1);
            assert_eq!((style.rotation, style.vertical_text), expected, "{value}");
        }
    }

    // Spec §5.3 (4.39c5, user decision): a colour that is not hexadecimal
    // is no colour, in a Style, in the Theme or in a custom palette
    // (PhpSpreadsheet `issue.2494.xlsx`: `rgb="FF"`); in a Style the other
    // attributes still count.
    #[test]
    fn an_unreadable_colour_is_no_colour() {
        let theme = THEME_XML.replace("0E2841", "0E28GG");
        // #523 8.18 R18: an `rgbColor` without `rgb` keeps its slot.
        let palette = "<colors><indexedColors><rgbColor rgb=\"XYZ\"/><rgbColor/>\
                       <rgbColor rgb=\"FF010203\"/></indexedColors></colors>";
        let colors = font_colors(
            &[
                "<color rgb=\"FF\"/>",
                "<color rgb=\"FFZZ0000\" indexed=\"10\"/>",
                "<color theme=\"3\"/>",
                "<color indexed=\"0\"/>",
                "<color indexed=\"1\"/>",
                "<color indexed=\"2\"/>",
                // [ECMA-376-1] §18.18.86: the alpha is hexadecimal too,
                // and there is no sign.
                "<color rgb=\"ZZFF0000\" indexed=\"12\"/>",
                "<color rgb=\"FF+F0000\" indexed=\"12\"/>",
            ],
            Some(&theme),
            palette,
        );
        assert_eq!(
            colors,
            [
                None,
                Some(Color::rgb(0xFF, 0, 0)),
                None,
                None,
                None,
                Some(Color::rgb(1, 2, 3)),
                Some(Color::rgb(0, 0, 0xFF)),
                Some(Color::rgb(0, 0, 0xFF)),
            ]
        );
    }

    // Spec §10.1: the Styles count in the Memory Budget.
    #[test]
    fn the_styles_count_in_the_memory_budget() {
        let name = "n".repeat(500);
        let mut styles =
            format!("<numFmts><numFmt numFmtId=\"164\" formatCode=\"{name}\"/></numFmts><cellXfs>");
        for _ in 0..4000 {
            styles.push_str("<xf numFmtId=\"164\"/>");
        }
        styles.push_str("</cellXfs>");
        let source = zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            ("xl/workbook.xml", workbook("<sheets/>")),
            (
                "xl/_rels/workbook.xml.rels",
                rels(&[("rId1", "styles", "styles.xml")]),
            ),
            (
                "xl/styles.xml",
                format!("<styleSheet xmlns=\"{MAIN_NS}\"><cellXfs><xf/></cellXfs></styleSheet>")
                    .replace("<cellXfs><xf/></cellXfs>", &styles),
            ),
        ]);
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let error = Reader::open(source, options).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("xl/styles.xml"));
    }

    /// A Workbook without Sheets whose `styles.xml` holds `inside`.
    fn with_styles(inside: &str) -> Cursor<Vec<u8>> {
        zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            ("xl/workbook.xml", workbook("<sheets/>")),
            (
                "xl/_rels/workbook.xml.rels",
                rels(&[("rId1", "styles", "styles.xml")]),
            ),
            (
                "xl/styles.xml",
                format!("<styleSheet xmlns=\"{MAIN_NS}\">{inside}</styleSheet>"),
            ),
        ])
    }

    /// The error of opening `source` within the smallest Memory Budget.
    fn tight_open_error(source: Cursor<Vec<u8>>) -> Error {
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        Reader::open(source, options).err().unwrap()
    }

    // Spec §9.1, §10: the borders of `styles.xml` count their allocated
    // capacity: 5.000 fit at 96 bytes each, not at 160 with the capacity
    // doubled.
    #[test]
    fn the_borders_count_their_capacity() {
        let borders = format!("<borders>{}</borders>", "<border/>".repeat(5_000));
        let error = tight_open_error(with_styles(&borders));
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("xl/styles.xml"));
    }

    // Spec §9.1, §10: the fonts of `styles.xml` count their names.
    #[test]
    fn the_fonts_count_their_names() {
        let font = format!("<font><name val=\"{}\"/></font>", "n".repeat(200));
        let error = tight_open_error(with_styles(&format!(
            "<fonts>{}</fonts>",
            font.repeat(4_000)
        )));
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("xl/styles.xml"));
    }

    // Spec §9.1 ("Gli Style contano nel Memory Budget"), §10: the Styles
    // that stay with the Reader count their allocated capacity.
    #[test]
    fn the_styles_count_their_capacity() {
        let xfs = format!("<cellXfs>{}</cellXfs>", "<xf/>".repeat(2_049));
        let reader = Reader::open(with_styles(&xfs), ReadOptions::default()).unwrap();
        let held = reader.styles.capacity() * size_of::<Style>()
            + reader.date_kinds.capacity() * size_of::<Option<crate::serial::DateKind>>();
        assert!(
            reader.budget.used() >= held,
            "{} < {held}",
            reader.budget.used()
        );
    }

    // Spec §5.3.1, §10.1: of two numFmt with the same identifier the last
    // wins, and the one it replaces leaves the Memory Budget.
    #[test]
    fn a_replaced_number_format_leaves_the_budget() {
        let mut formats = String::from("<numFmts>");
        for index in 0..4000 {
            let code = format!("{index:0>500}");
            formats.extend(["<numFmt numFmtId=\"164\" formatCode=\"", &code, "\"/>"]);
        }
        formats.push_str("</numFmts><cellXfs><xf/><xf numFmtId=\"164\"/></cellXfs>");
        let source = zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            ("xl/workbook.xml", workbook("<sheets/>")),
            (
                "xl/_rels/workbook.xml.rels",
                rels(&[("rId1", "styles", "styles.xml")]),
            ),
            (
                "xl/styles.xml",
                format!("<styleSheet xmlns=\"{MAIN_NS}\">{formats}</styleSheet>"),
            ),
        ]);
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let reader = Reader::open(source, options).unwrap();
        let last = format!("{:0>500}", 3999);
        assert_eq!(style_of(&reader, 1).number_format, Some(last));
    }

    fn dedup<T: PartialEq>(items: impl Iterator<Item = T>) -> Vec<T> {
        let mut unique = Vec::new();
        for item in items {
            if !unique.contains(&item) {
                unique.push(item);
            }
        }
        unique
    }

    // Spec §5.3: the Styles of `styles.xlsx`, saved by Excel desktop, as the
    // fixture README lists them: fills in RGB, accent1 with tint (as
    // `styles.ods`, saved by Excel, shows it) and indexed; the fonts; the
    // border styles; the 8 + 5 alignments; the Number Formats.
    #[test]
    fn excel_styles_are_read() {
        let file = crate::reader::fixture("styles.xlsx");
        let reader = Reader::open(file, ReadOptions::default()).unwrap();
        assert_eq!(reader.styles[0], Style::default());
        let styles = &reader.styles;
        let fills: Vec<Color> = styles.iter().filter_map(|style| style.fill).collect();
        for fill in [
            Color::rgb(0xFF, 0xC0, 0x00),
            Color::rgb(0x44, 0xB3, 0xE1),
            Color::rgb(0xFF, 0x00, 0x00),
        ] {
            assert!(fills.contains(&fill), "{fill}");
        }
        assert!(styles.iter().any(|s| s.font.bold == Some(true)));
        assert!(styles.iter().any(|s| s.font.italic == Some(true)));
        assert!(styles.iter().any(|s| s.font.strikethrough == Some(true)));
        assert!(
            styles
                .iter()
                .any(|s| s.font.underline == Some(Underline::Single))
        );
        assert!(
            styles
                .iter()
                .any(|s| s.font.underline == Some(Underline::Double))
        );
        assert!(
            styles
                .iter()
                .any(|s| s.font.color == Some(Color::rgb(0xFF, 0, 0)))
        );
        assert!(
            styles
                .iter()
                .any(|s| s.font.name.as_deref() == Some("Arial") && s.font.size == Some(14.0))
        );
        let borders = dedup(
            styles
                .iter()
                .flat_map(|s| {
                    [
                        s.borders.top,
                        s.borders.right,
                        s.borders.bottom,
                        s.borders.left,
                    ]
                })
                .flatten()
                .map(|border| border.style),
        );
        // The README says 13, but the file has no slantDashDot.
        assert_eq!(borders.len(), 12);
        assert!(!borders.contains(&BorderStyle::SlantDashDot));
        // Every alignment but the defaults, General and Bottom.
        assert_eq!(dedup(styles.iter().filter_map(|s| s.h_align)).len(), 7);
        assert_eq!(dedup(styles.iter().filter_map(|s| s.v_align)).len(), 4);
        assert!(styles.iter().any(|s| s.wrap_text == Some(true)));
        assert!(styles.iter().any(|s| s.shrink_to_fit == Some(true)));
        assert!(styles.iter().any(|s| s.locked == Some(false)));
        let formats: Vec<&str> = styles
            .iter()
            .filter_map(|s| s.number_format.as_deref())
            .collect();
        for format in ["[mm]:ss", "0.0%", "[$-410]dddd\\ d\\ mmmm\\ yyyy"] {
            assert!(formats.contains(&format), "{format}");
        }
    }

    /// Styles for the rows: 0 default, 1 bold, 2 date (14), 3 date with time
    /// (22), 4 elapsed time (46), 5 bold and date (14).
    const ROW_STYLES: &str = "<fonts><font><sz val=\"11\"/></font><font><b/><sz val=\"11\"/></font></fonts>\
        <cellXfs><xf/><xf fontId=\"1\"/><xf numFmtId=\"14\"/><xf numFmtId=\"22\"/><xf numFmtId=\"46\"/>\
        <xf numFmtId=\"14\" fontId=\"1\"/></cellXfs>";

    /// A Reader on a Workbook with one Sheet whose `<sheetData>` holds
    /// `data`, with [`ROW_STYLES`], positioned on that Sheet.
    fn sheet_with(
        data: &str,
        workbook_pr: &str,
        options: ReadOptions,
    ) -> crate::Reader<Cursor<Vec<u8>>> {
        sheet_with_strings(data, workbook_pr, None, options)
    }

    /// As [`sheet_with`], with `strings` as the `<sst>` content of
    /// `xl/sharedStrings.xml` (none: no part).
    fn sheet_with_strings(
        data: &str,
        workbook_pr: &str,
        strings: Option<&str>,
        options: ReadOptions,
    ) -> crate::Reader<Cursor<Vec<u8>>> {
        sheet_with_styles(data, workbook_pr, strings, ROW_STYLES, options)
    }

    /// As [`sheet_with_strings`], with `styles` in place of [`ROW_STYLES`].
    fn sheet_with_styles(
        data: &str,
        workbook_pr: &str,
        strings: Option<&str>,
        styles: &str,
        options: ReadOptions,
    ) -> crate::Reader<Cursor<Vec<u8>>> {
        let mut parts = vec![
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            (
                "xl/workbook.xml",
                workbook(&format!(
                    "{workbook_pr}<sheets><sheet name=\"S\" r:id=\"rId1\"/></sheets>"
                )),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                rels(&[
                    ("rId1", "worksheet", "worksheets/sheet1.xml"),
                    ("rId2", "styles", "styles.xml"),
                    ("rId3", "sharedStrings", "sharedStrings.xml"),
                ]),
            ),
            (
                "xl/styles.xml",
                format!("<styleSheet xmlns=\"{MAIN_NS}\">{styles}</styleSheet>"),
            ),
            (
                "xl/worksheets/sheet1.xml",
                format!(
                    "<worksheet xmlns=\"{MAIN_NS}\"><cols><col min=\"1\" max=\"1\" width=\"9\"/></cols>\
                     <sheetData>{data}</sheetData><mergeCells/></worksheet>"
                ),
            ),
        ];
        if let Some(strings) = strings {
            parts.push((
                "xl/sharedStrings.xml",
                format!("<sst xmlns=\"{MAIN_NS}\" count=\"99\" uniqueCount=\"1\">{strings}</sst>"),
            ));
        }
        let source = zip(&parts);
        let mut reader = crate::Reader::open(source, options).unwrap();
        reader.select_sheet(0).unwrap();
        reader
    }

    /// Rows as (row, [(column, value, style)]).
    type Seen = Vec<(u32, Vec<(u16, String, u32)>)>;

    /// Every row of `reader`.
    fn all_rows(reader: &mut crate::Reader<Cursor<Vec<u8>>>) -> Result<Seen> {
        let mut rows = Vec::new();
        while let Some(row) = reader.next_row()? {
            let cells = row
                .cells()
                .map(|(column, cell)| {
                    let style = u32::try_from(cell.style().index().unwrap()).unwrap();
                    (column, format!("{:?}", cell.value()), style)
                })
                .collect();
            rows.push((row.index(), cells));
        }
        Ok(rows)
    }

    fn rows_of(data: &str) -> Result<Seen> {
        all_rows(&mut sheet_with(data, "", ReadOptions::default()))
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "the tests read best with values"
    )]
    fn cell(column: u16, value: Value<'_>, style: u32) -> (u16, String, u32) {
        (column, format!("{value:?}"), style)
    }

    // Spec §9.1, [ECMA-376-1] §18.3.1.73, §18.3.1.4, §18.18.11: the types
    // of a Cell; `_xHHHH_` decoded; rich text flattened without phonetic
    // guides (§18.4.6 rPh).
    #[test]
    fn cells_give_their_values() {
        let rows = rows_of(
            "<row r=\"1\">\
             <c r=\"A1\"><v>1.5</v></c><c r=\"B1\" t=\"n\"><v> -2E3 </v></c>\
             <c r=\"C1\" t=\"b\"><v>1</v></c><c r=\"D1\" t=\"b\"><v>false</v></c>\
             <c r=\"E1\" t=\"e\"><v>#DIV/0!</v></c><c r=\"F1\" t=\"e\"><v>#SPILL!</v></c>\
             <c r=\"G1\" t=\"str\"><f>A1</f><v>a_x000D_b</v></c><c r=\"H1\" t=\"str\"><v></v></c>\
             <c r=\"I1\" t=\"inlineStr\"><is><t>plain</t></is></c>\
             <c r=\"J1\" t=\"inlineStr\"><is><r><t>ri</t></r><r><rPr><b/></rPr><t xml:space=\"preserve\">ch </t></r>\
             <rPh sb=\"0\" eb=\"1\"><t>フリ</t></rPh><phoneticPr fontId=\"1\"/></is></c>\
             <c r=\"K1\" t=\"d\"><v>2024-03-01</v></c><c r=\"L1\" t=\"d\"><v>2024-03-01T13:45:30.25</v></c>\
             <c r=\"M1\" t=\"d\"><v>01:02:03</v></c><c r=\"N1\"><v/></c><c r=\"O1\" t=\"s\"><v/></c>\
             </row>",
        )
        .unwrap();
        let date = Date::new(2024, 3, 1).unwrap();
        assert_eq!(
            rows,
            [(
                0,
                vec![
                    cell(0, Value::Number(1.5), 0),
                    cell(1, Value::Number(-2000.0), 0),
                    cell(2, Value::Bool(true), 0),
                    cell(3, Value::Bool(false), 0),
                    cell(4, Value::Error(ErrorValue::from_code("#DIV/0!")), 0),
                    cell(5, Value::Error(ErrorValue::from_code("#SPILL!")), 0),
                    cell(6, Value::String("a\rb"), 0),
                    cell(7, Value::String(""), 0),
                    cell(8, Value::String("plain"), 0),
                    cell(9, Value::String("rich "), 0),
                    cell(10, Value::Date(date), 0),
                    cell(
                        11,
                        Value::DateTime(DateTime::new(date, 13, 45, 30, 250_000).unwrap()),
                        0
                    ),
                    cell(12, Value::Duration(Duration::from_micros(3_723_000_000)), 0),
                ]
            )]
        );
    }

    // Spec §9.1 (user decisions, #296): a Cell reference is trimmed; `<is>`
    // counts only in an `inlineStr`, where it wins over `<v>`; an empty
    // `inlineStr` is Empty.
    #[test]
    fn inline_strings_and_references_read_alike() {
        let rows = rows_of(
            "<row r=\"1\">\
             <c r=\" A1 \"><v>1</v></c>\
             <c r=\"B1\" t=\"n\"><is><t>5</t></is></c>\
             <c r=\"C1\" t=\"n\"><v>2</v><is><t>5</t></is></c>\
             <c r=\"D1\" t=\"inlineStr\"><v>v</v><is><t>is</t></is></c>\
             <c r=\"E1\" t=\"inlineStr\"><is><t>is</t></is><v>v</v></c>\
             <c r=\"F1\" t=\"inlineStr\"><is/></c>\
             <c r=\"G1\" t=\"inlineStr\"><is><t></t></is></c>\
             <c r=\"H1\" t=\"inlineStr\"><v>v</v></c>\
             </row>",
        )
        .unwrap();
        assert_eq!(
            rows,
            [(
                0,
                vec![
                    cell(0, Value::Number(1.0), 0),
                    cell(2, Value::Number(2.0), 0),
                    cell(3, Value::String("is"), 0),
                    cell(4, Value::String("is"), 0),
                    cell(7, Value::String("v"), 0),
                ]
            )]
        );
    }

    // Spec §9.0, §9.1: without `r` rows and Cells go on in sequence; a row
    // without present Cells is skipped; an empty Cell is present only with a
    // Style that has an attribute.
    #[test]
    fn rows_and_cells_follow_their_references() {
        let rows = rows_of(
            "<row><c><v>1</v></c><c><v>2</v></c><c r=\"E1\"><v>5</v></c><c><v>6</v></c></row>\
             <row><c s=\"1\"/><c s=\"0\"/><c s=\"99\"/><c r=\"D2\" s=\"1\"><v>4</v></c></row>\
             <row r=\"7\" s=\"1\" customFormat=\"1\"><c r=\"A7\" s=\"0\"/></row>\
             <row r=\"9\" spans=\"1:2\"><c r=\"B9\"><v>9</v></c></row>\
             <row><c r=\"A10\"><v>10</v></c></row>",
        )
        .unwrap();
        assert_eq!(
            rows,
            [
                (
                    0,
                    vec![
                        cell(0, Value::Number(1.0), 0),
                        cell(1, Value::Number(2.0), 0),
                        cell(4, Value::Number(5.0), 0),
                        cell(5, Value::Number(6.0), 0),
                    ]
                ),
                (
                    1,
                    vec![cell(0, Value::Empty, 1), cell(3, Value::Number(4.0), 1)]
                ),
                (8, vec![cell(1, Value::Number(9.0), 0)]),
                (9, vec![cell(0, Value::Number(10.0), 0)]),
            ]
        );
    }

    // Spec §5.1: a serial under a date Number Format gives a date, in the
    // Date System of the Workbook, unless `raw_dates`; an invalid serial
    // stays a Number.
    #[test]
    fn serials_with_date_formats_give_dates() {
        let xml = "<row r=\"1\"><c r=\"A1\" s=\"2\"><v>45352</v></c><c r=\"B1\" s=\"2\"><v>45352.5</v></c>\
                    <c r=\"C1\" s=\"3\"><v>45352.25</v></c><c r=\"D1\" s=\"4\"><v>1.5</v></c>\
                    <c r=\"E1\" s=\"2\"><v>60</v></c><c r=\"F1\" s=\"5\"><v>0</v></c></row>";
        let date = Date::new(2024, 3, 1).unwrap();
        let in_1900 = vec![
            cell(0, Value::Date(date), 2),
            cell(
                1,
                Value::DateTime(DateTime::new(date, 12, 0, 0, 0).unwrap()),
                2,
            ),
            cell(
                2,
                Value::DateTime(DateTime::new(date, 6, 0, 0, 0).unwrap()),
                3,
            ),
            cell(
                3,
                Value::Duration(Duration::from_micros(129_600_000_000)),
                4,
            ),
            cell(4, Value::Number(60.0), 2),
            cell(5, Value::Number(0.0), 5),
        ];
        let mut reader = sheet_with(xml, "", ReadOptions::default());
        assert_eq!(all_rows(&mut reader).unwrap(), [(0, in_1900)]);
        let mut reader = sheet_with(xml, "<workbookPr date1904=\"1\"/>", ReadOptions::default());
        let rows = all_rows(&mut reader).unwrap();
        let date_1904 = Date::new(2028, 3, 2).unwrap();
        assert_eq!(rows[0].1[0], cell(0, Value::Date(date_1904), 2));
        assert_eq!(
            rows[0].1[5],
            cell(5, Value::Date(Date::new(1904, 1, 1).unwrap()), 5)
        );
        let mut reader = sheet_with(xml, "", ReadOptions::default().raw_dates(true));
        let rows = all_rows(&mut reader).unwrap();
        assert_eq!(rows[0].1[0], cell(0, Value::Number(45352.0), 2));
    }

    fn corrupt_row(data: &str) -> Error {
        let mut reader = sheet_with(data, "", ReadOptions::default());
        let error = all_rows(&mut reader).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{data}");
        assert_eq!(error.location().part(), Some("xl/worksheets/sheet1.xml"));
        assert_eq!(error.location().sheet(), Some("S"));
        // Spec §8.2: Corrupt poisons the Reader.
        assert_eq!(reader.next_row().err().unwrap().kind(), ErrorKind::Usage);
        error
    }

    // Spec §9.0, §9.1: rows and Cells only go forward, a Cell is in its row
    // and in the grid, and a value that cannot be read is a broken file.
    #[test]
    fn broken_rows_and_cells_are_corrupt() {
        for data in [
            "<row r=\"2\"/><row r=\"2\"/>",
            "<row r=\"3\"/><row r=\"2\"/>",
            "<row r=\"0\"/>",
            "<row r=\"x\"/>",
            "<row r=\"1\"><c r=\"B1\"><v>1</v></c><c r=\"A1\"><v>1</v></c></row>",
            "<row r=\"1\"><c r=\"B1\"/><c r=\"B1\"/></row>",
            "<row r=\"5\"><c r=\"B6\"><v>1</v></c></row>",
            "<row r=\"1\"><c r=\"1A\"><v>1</v></c></row>",
            "<row r=\"1\"><c r=\"XFE1\"><v>1</v></c></row>",
            "<row r=\"1048577\"><c r=\"A1048577\"><v>1</v></c></row>",
            "<row r=\"1048577\"><c r=\"A1048577\" s=\"1\"/></row>",
            "<row r=\"1\"><c r=\"A1\"><v>abc</v></c></row>",
            "<row r=\"1\"><c r=\"A1\"><v>INF</v></c></row>",
            "<row r=\"1\"><c r=\"A1\"><v>1e999</v></c></row>",
            "<row r=\"1\"><c r=\"A1\" t=\"b\"><v>2</v></c></row>",
            "<row r=\"1\"><c r=\"A1\" t=\"d\"><v>2024-03-01T10:00:00+01:00</v></c></row>",
            "<row r=\"1\"><c r=\"A1\" t=\"d\"><v>10:00:00Z</v></c></row>",
            "<row r=\"1\"><c r=\"A1\" t=\"d\"><v>2024-03-01Z</v></c></row>",
            "<row r=\"1\"><c r=\"A1\" t=\"d\"><v>2024-02-30</v></c></row>",
            // Excel does not open a file with a negative duration.
            "<row r=\"1\"><c r=\"A1\" t=\"d\"><v>-PT1H</v></c></row>",
            "<row r=\"1\"><c r=\"A1\" t=\"d\"><v>P1M</v></c></row>",
            "<row r=\"1\"><c r=\"A1\" t=\"x\"><v>1</v></c></row>",
            // Spec §9.1: an unknown `t` is Corrupt also without a value.
            "<row r=\"1\"><c r=\"A1\" t=\"x\"/></row>",
            "<row r=\"1\"><c r=\"A1\" t=\"x\"><v/></c></row>",
            "<row r=\"1\"><c r=\"A1\" t=\"x\"><v> </v></c></row>",
            "<row r=\"1\"><c r=\"A1\" t=\"s\"><v>0</v></c></row>",
            "<row r=\"1\"><c r=\"A1\" s=\"x\"><v>1</v></c></row>",
        ] {
            corrupt_row(data);
        }
        let error =
            corrupt_row("<row r=\"3\"><c r=\"B3\"><v>1</v></c><c r=\"A3\"><v>1</v></c></row>");
        assert_eq!(
            (error.location().row(), error.location().column()),
            (Some(2), Some(0))
        );
        // Spec §8.3 (#296): a row number that cannot be read names no row;
        // a Style index that cannot be read names its Cell.
        let error = corrupt_row("<row r=\"1\"/><row r=\"x\"/>");
        assert_eq!(error.location().row(), None);
        assert_eq!(error.location().sheet(), Some("S"));
        let error = corrupt_row("<row r=\"2\"><c r=\"C2\" s=\"x\"><v>1</v></c></row>");
        assert_eq!(
            (error.location().row(), error.location().column()),
            (Some(1), Some(2))
        );
        // Spec §9.0: empty content past the grid without a Style is ignored.
        let past = rows_of("<row r=\"1048577\"><c r=\"XFE1048577\"/></row>").unwrap();
        assert_eq!(past.len(), 0);
    }

    // Spec §5.1 (4.39c2, user decision): a `t="d"` date and time in UTC,
    // with the `Z` of ISO 8601 (OpenSpout `sheet_with_all_cell_types.xlsx`),
    // reads as its DateTime without the zone.
    #[test]
    fn an_iso_date_time_in_utc_reads_without_its_zone() {
        let rows =
            rows_of("<row r=\"1\"><c r=\"A1\" t=\"d\"><v>2015-06-03T13:21:58Z</v></c></row>")
                .unwrap();
        let date = Date::new(2015, 6, 3).unwrap();
        assert_eq!(
            rows,
            [(
                0,
                vec![cell(
                    0,
                    Value::DateTime(DateTime::new(date, 13, 21, 58, 0).unwrap()),
                    0
                )]
            )]
        );
    }

    /// The Values of the first row, `data`, of a Workbook whose
    /// `workbook.xml` is Strict, with `workbook_pr` and [`ROW_STYLES`].
    fn strict_values(data: &str, workbook_pr: &str, options: ReadOptions) -> Vec<String> {
        let source = zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            (
                "xl/workbook.xml",
                workbook(&format!(
                    "{workbook_pr}<sheets><sheet name=\"S\" r:id=\"rId1\"/></sheets>"
                ))
                .replace(MAIN_NS, "http://purl.oclc.org/ooxml/spreadsheetml/main")
                .replacen("<workbook ", "<workbook conformance=\"strict\" ", 1),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                rels(&[
                    ("rId1", "worksheet", "worksheets/sheet1.xml"),
                    ("rId2", "styles", "styles.xml"),
                ]),
            ),
            (
                "xl/styles.xml",
                format!("<styleSheet xmlns=\"{MAIN_NS}\">{ROW_STYLES}</styleSheet>"),
            ),
            (
                "xl/worksheets/sheet1.xml",
                format!(
                    "<worksheet xmlns=\"{MAIN_NS}\"><sheetData><row r=\"1\">{data}</row></sheetData></worksheet>"
                ),
            ),
        ]);
        let mut reader = crate::Reader::open(source, options).unwrap();
        reader.select_sheet(0).unwrap();
        let mut rows = all_rows(&mut reader).unwrap();
        let (_, cells) = rows.remove(0);
        cells.into_iter().map(|(_, value, _)| value).collect()
    }

    fn debug(values: &[Value<'_>]) -> Vec<String> {
        values.iter().map(|value| format!("{value:?}")).collect()
    }

    // Spec §5.1 (#827 11.6a, user decision): in a Strict Workbook the
    // Number Format gives the type of a date written as text, and serial 0
    // is 1899-12-30, also for a serial written as a number. Style 2 is
    // `m/d/yy`, 3 `m/d/yy h:mm`, 4 `[h]:mm:ss`. What Excel shows of each is
    // in the README of the fixtures.
    #[test]
    fn the_dates_of_a_strict_workbook_take_the_type_of_their_format() {
        let date = |y, m, d| Date::new(y, m, d).unwrap();
        let time = |date, hour| Value::DateTime(DateTime::new(date, hour, 0, 0, 0).unwrap());
        let hours = |hours: i64| Value::Duration(Duration::from_micros(hours * 3_600_000_000));
        let cells = "<c r=\"A1\" s=\"3\" t=\"d\"><v>2026-12-24</v></c>\
             <c r=\"B1\" s=\"2\" t=\"d\"><v>2026-12-24T00:00:00.000</v></c>\
             <c r=\"C1\" s=\"4\" t=\"d\"><v>1899-12-30</v></c>\
             <c r=\"D1\" t=\"d\"><v>2026-12-24T12:00:00</v></c>\
             <c r=\"E1\" s=\"2\" t=\"d\"><v>06:00:00.000</v></c>\
             <c r=\"F1\" s=\"4\" t=\"d\"><v>P1DT2H</v></c>\
             <c r=\"G1\" s=\"3\" t=\"d\"><v>PT36H0M0.000S</v></c>\
             <c r=\"H1\" s=\"2\" t=\"d\"><v>1850-06-15</v></c>\
             <c r=\"I1\" s=\"2\"><v>0</v></c><c r=\"J1\" s=\"2\"><v>60</v></c>\
             <c r=\"K1\" s=\"2\"><v>61</v></c><c r=\"L1\" s=\"2\"><v>-3</v></c>\
             <c r=\"M1\" s=\"4\"><v>-0.5</v></c>\
             <c r=\"N1\" s=\"4\" t=\"d\"><v>PT0.0000019S</v></c>";
        let expected = debug(&[
            time(date(2026, 12, 24), 0),
            Value::Date(date(2026, 12, 24)),
            hours(0),
            Value::Number(46380.5),
            time(date(1899, 12, 30), 6),
            hours(26),
            time(date(1899, 12, 31), 12),
            Value::Date(date(1850, 6, 15)),
            Value::Date(date(1899, 12, 30)),
            Value::Date(date(1900, 2, 28)),
            Value::Date(date(1900, 3, 1)),
            Value::Number(-3.0),
            hours(-12),
            Value::Duration(Duration::from_micros(2)),
        ]);
        assert_eq!(strict_values(cells, "", ReadOptions::default()), expected);
        // `raw_dates` is about serials: a date written as text has none.
        let raw = strict_values(cells, "", ReadOptions::default().raw_dates(true));
        assert_eq!(raw[..8], expected[..8]);
        assert_eq!(raw[8], "Number(0.0)");
        // The 1904 Date System, as Excel writes the serials 0, 0.25 and 1.
        let values = strict_values(
            "<c r=\"A1\" s=\"2\" t=\"d\"><v>1904-01-01</v></c>\
             <c r=\"B1\" s=\"3\" t=\"d\"><v>06:00:00.000</v></c>\
             <c r=\"C1\" s=\"4\" t=\"d\"><v>1904-01-02</v></c>\
             <c r=\"D1\" s=\"2\"><v>0</v></c>",
            "<workbookPr date1904=\"1\"/>",
            ReadOptions::default(),
        );
        let start = date(1904, 1, 1);
        assert_eq!(
            values,
            debug(&[
                Value::Date(start),
                time(start, 6),
                hours(24),
                Value::Date(start)
            ])
        );
    }

    // Spec §5.1 (#827 11.6a, user decision): a duration `PT…` reads in a
    // Transitional Workbook too, whatever the Number Format, as a time alone.
    #[test]
    fn an_iso_duration_reads_as_a_duration() {
        let rows = rows_of(
            "<row r=\"1\"><c r=\"A1\" s=\"4\" t=\"d\"><v>PT36H0M0.000S</v></c>\
             <c r=\"B1\" t=\"d\"><v>PT1.5S</v></c></row>",
        )
        .unwrap();
        let micros = |micros| Value::Duration(Duration::from_micros(micros));
        assert_eq!(
            rows[0].1,
            [
                cell(0, micros(36 * 3_600_000_000), 4),
                cell(1, micros(1_500_000), 0)
            ]
        );
    }

    // Spec §9.1 (4.39c4, user decision): an empty `s` is the default
    // Style, as if missing (calamine `empty_s_attribute.xlsx`): an Empty
    // Cell with it is no Cell at all.
    #[test]
    fn an_empty_style_index_is_the_default_style() {
        let rows =
            rows_of("<row r=\"1\"><c r=\"A1\" s=\"\"><v>1</v></c><c r=\"B1\" s=\" \"/></row>")
                .unwrap();
        assert_eq!(rows, [(0, vec![cell(0, Value::Number(1.0), 0)])]);
    }

    // Spec §9.1 (4.39c3, user decision): an `inlineStr` with its text in
    // `<v>` instead of `<is>` reads as a String, like `t="str"` (POI
    // `52575_main.xlsx`, written by LibreOffice, and
    // `duplicate-filename.xlsx`).
    #[test]
    fn an_inline_string_in_v_reads_as_a_string() {
        let rows = rows_of(
            "<row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><v>v2</v></c>\
             <c r=\"B1\" t=\"inlineStr\"><f>A1</f><v t=\"inlineStr\">a_x000D_b</v></c></row>",
        )
        .unwrap();
        assert_eq!(
            rows,
            [(
                0,
                vec![
                    cell(0, Value::String("v2"), 0),
                    cell(1, Value::String("a\rb"), 0)
                ]
            )]
        );
    }

    // Spec §6: rows come from the selected Sheet; another selection starts
    // it again; `next_row` needs a Sheet; after the end, nothing.
    #[test]
    fn next_row_reads_the_selected_sheet() {
        let mut reader = sheet_with(
            "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>",
            "",
            ReadOptions::default(),
        );
        assert_eq!(reader.next_row().unwrap().unwrap().index(), 0);
        assert!(reader.next_row().unwrap().is_none());
        assert!(reader.next_row().unwrap().is_none());
        reader.select_sheet("S").unwrap();
        assert_eq!(all_rows(&mut reader).unwrap().len(), 1);
        let source = package(
            "<sheet name=\"S\" r:id=\"rId1\"/>",
            &[("rId1", "worksheet", "worksheets/sheet1.xml")],
            &[],
        );
        let mut reader = open(source).unwrap();
        let error = reader.next_row().err().unwrap();
        assert_eq!(error.kind(), ErrorKind::Usage);
        reader.sheets().unwrap();
    }

    // Spec §6, §9.0: `rows()` gives owned rows without the Empty Cells at
    // their end and without the rows that have no Value.
    #[test]
    fn rows_are_owned_and_trimmed() {
        let mut reader = sheet_with(
            "<row r=\"1\"><c r=\"A1\" s=\"1\"/><c r=\"B1\"><v>2</v></c><c r=\"C1\" s=\"1\"/></row>\
             <row r=\"2\"><c r=\"A2\" s=\"1\"/></row>\
             <row r=\"3\"><c r=\"A3\"><v>3</v></c></row>",
            "",
            ReadOptions::default(),
        );
        let rows: Vec<crate::Row> = reader.rows().collect::<Result<_>>().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].index(), 0);
        let cells: Vec<(u16, Value<'_>)> = rows[0]
            .cells()
            .map(|(column, cell)| (column, cell.value()))
            .collect();
        assert_eq!(cells, [(0, Value::Empty), (1, Value::Number(2.0))]);
        assert_eq!(rows[1].index(), 2);
        // An error ends the iterator.
        let mut reader = sheet_with(
            "<row r=\"1\"><c r=\"A1\"><v>x</v></c></row>",
            "",
            ReadOptions::default(),
        );
        let mut rows = reader.rows();
        assert_eq!(rows.next().unwrap().unwrap_err().kind(), ErrorKind::Corrupt);
        assert!(rows.next().is_none());
    }

    // Spec §10.1: the text of a Cell counts in the Memory Budget.
    #[test]
    fn a_huge_cell_exceeds_the_memory_budget() {
        let text = "x".repeat(600_000);
        let mut reader = sheet_with(
            &format!("<row r=\"1\"><c r=\"A1\" t=\"inlineStr\"><is><t>{text}</t></is></c></row>"),
            "",
            ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET),
        );
        let error = all_rows(&mut reader).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    /// The Cells of the first row of a Sheet whose `<sheetData>` holds
    /// `data`, as (column, Value, `has_formula`, Formula).
    fn formulas_of(data: &str) -> Vec<(u16, String, bool, Option<String>)> {
        let mut reader = sheet_with(data, "", ReadOptions::default());
        let row = reader.next_row().unwrap().unwrap();
        row.cells()
            .map(|(column, cell)| {
                (
                    column,
                    format!("{:?}", cell.value()),
                    cell.has_formula(),
                    cell.formula().map(Cow::into_owned),
                )
            })
            .collect()
    }

    /// One Cell with Formula `f` and no Cached Result, read back as
    /// (`has_formula`, Formula).
    fn formula_of(f: &str) -> (bool, Option<String>) {
        let cells = formulas_of(&format!("<row r=\"1\"><c r=\"A1\"><f>{f}</f></c></row>"));
        let (_, _, has, formula) = cells.into_iter().next().unwrap();
        (has, formula)
    }

    // Spec §5.2, §9.0, §9.1: the Formula of `<f>` in Canonical Formula
    // Syntax, with its `=`; its Value is the Cached Result, Empty without
    // `<v>`, and a Cell with a Formula is present even then.
    #[test]
    fn formulas_give_their_text_and_cached_result() {
        let cells = formulas_of(
            "<row r=\"1\"><c r=\"A1\"><f>sum(A1:A2)</f><v>3</v></c>\
             <c r=\"B1\" t=\"str\"><f>\"a\"&amp;\"b\"</f><v>ab</v></c>\
             <c r=\"C1\"><f>1+1</f></c><c r=\"D1\"><v>4</v></c></row>",
        );
        assert_eq!(
            cells,
            [
                (
                    0,
                    "Number(3.0)".to_owned(),
                    true,
                    Some("=SUM(A1:A2)".to_owned())
                ),
                (
                    1,
                    "String(\"ab\")".to_owned(),
                    true,
                    Some("=\"a\"&\"b\"".to_owned())
                ),
                (2, "Empty".to_owned(), true, Some("=1+1".to_owned())),
                (3, "Number(4.0)".to_owned(), false, None),
            ]
        );
    }

    // Spec §5.2: `_xlfn.` and `_xlfn._xlws.` come off the functions of the
    // table only, as the exact inverse of the emitter; `_xlpm.` and `xlpm.`
    // from a parameter in its scope (#575 X1).
    #[test]
    fn prefixes_come_off_as_the_emitter_puts_them() {
        for (f, canonical) in [
            ("_xlfn.CONCAT(\"a\",B1)", "=CONCAT(\"a\",B1)"),
            ("_xlfn._xlws.FILTER(A1:A2,B1:B2)", "=FILTER(A1:A2,B1:B2)"),
            ("_xlfn.MYFUNCTION(1)", "=_xlfn.MYFUNCTION(1)"),
            ("_xlfn.LET(_xlpm.x,1,_xlpm.x+1)", "=LET(x,1,x+1)"),
            (
                "_xlfn.LAMBDA(xlpm.a,_XLPM.b,xlpm.a*_XLPM.b)",
                "=LAMBDA(a,b,a*b)",
            ),
            // The corpus IronCalc, `LOGICAL/LAMBDA.xlsx`: a parameter
            // called as a function.
            (
                "_xlfn.LET(_xlpm.area, _xlfn.LAMBDA(_xlpm.x,_xlpm.y,_xlpm.x*_xlpm.y), _xlpm.area(D1,E1))",
                "=LET(area, LAMBDA(x,y,x*y), area(D1,E1))",
            ),
            // Out of the scope of a parameter the prefix stays (#575 X1).
            ("xlpm.f(1)", "=xlpm.f(1)"),
        ] {
            assert_eq!(formula_of(f), (true, Some(canonical.to_owned())), "{f}");
        }
    }

    use crate::xlsx::cell_metadata::RICH_NS;

    /// The Values of the first row of a Sheet whose `<sheetData>` holds
    /// `data`, with the Metadata, Rich Value Data and Rich Value Structure
    /// parts holding `metadata`, `values` and `structures` (none: no part).
    fn rich_values_of(
        data: &str,
        metadata: Option<&str>,
        values: Option<&str>,
        structures: Option<&str>,
    ) -> Vec<String> {
        rich_values_with(data, metadata, values, structures, ReadOptions::default()).unwrap()
    }

    /// As [`rich_values_of`], read with `options`.
    fn rich_values_with(
        data: &str,
        metadata: Option<&str>,
        values: Option<&str>,
        structures: Option<&str>,
        options: ReadOptions,
    ) -> Result<Vec<String>> {
        let package = rich_package(data, metadata, values, structures);
        let mut reader = crate::Reader::open(package, options)?;
        reader.select_sheet(0)?;
        let row = reader.next_row()?.unwrap();
        Ok(row
            .cells()
            .map(|(_, cell)| format!("{:?}", cell.value()))
            .collect())
    }

    /// The package of [`rich_values_of`].
    fn rich_package(
        data: &str,
        metadata: Option<&str>,
        values: Option<&str>,
        structures: Option<&str>,
    ) -> Cursor<Vec<u8>> {
        let mut relationships = vec![("rId1", "worksheet", "worksheets/sheet1.xml")];
        let mut parts = vec![
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            (
                "xl/workbook.xml",
                workbook("<sheets><sheet name=\"S\" r:id=\"rId1\"/></sheets>"),
            ),
            (
                "xl/worksheets/sheet1.xml",
                format!("<worksheet xmlns=\"{MAIN_NS}\"><sheetData>{data}</sheetData></worksheet>"),
            ),
        ];
        for (id, kind, name, content) in [
            (
                "rId2",
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sheetMetadata",
                "metadata.xml",
                metadata.map(|inside| {
                    format!(
                        "<metadata xmlns=\"{MAIN_NS}\" xmlns:xlrd=\"{RICH_NS}\">{inside}</metadata>"
                    )
                }),
            ),
            (
                "rId3",
                "http://schemas.microsoft.com/office/2017/06/relationships/rdRichValue",
                "richData/rdrichvalue.xml",
                values.map(|inside| format!("<rvData xmlns=\"{RICH_NS}\">{inside}</rvData>")),
            ),
            (
                "rId4",
                "http://schemas.microsoft.com/office/2017/06/relationships/rdRichValueStructure",
                "richData/rdrichvaluestructure.xml",
                structures.map(|inside| {
                    format!("<rvStructures xmlns=\"{RICH_NS}\">{inside}</rvStructures>")
                }),
            ),
        ] {
            if let Some(content) = content {
                relationships.push((id, kind, name));
                parts.push((
                    match name {
                        "metadata.xml" => "xl/metadata.xml",
                        "richData/rdrichvalue.xml" => "xl/richData/rdrichvalue.xml",
                        _ => "xl/richData/rdrichvaluestructure.xml",
                    },
                    content,
                ));
            }
        }
        parts.push(("xl/_rels/workbook.xml.rels", rels(&relationships)));
        zip(&parts)
    }

    // Spec §6, §9.1: an image in a Cell is a Rich Value, `_localImage` as
    // Excel writes it, which the Cell reads as `#VALUE!`; the same image in
    // two Cells shows twice.
    #[test]
    fn images_in_cells_are_unread_contents() {
        let data = "<row r=\"1\"><c t=\"e\" vm=\"1\"/><c t=\"e\" vm=\"2\"/><c t=\"e\" vm=\"1\"/>\
            <c t=\"e\" vm=\"3\"/><c vm=\"9\"/><c/></row>";
        let values = "<rv s=\"1\"><v>0</v><v>5</v></rv><rv s=\"0\"><v>8</v></rv>";
        let structures = "<s t=\"_error\"><k n=\"errorType\" t=\"i\"/></s>\
            <s t=\"_localImage\"><k n=\"_rvRel:LocalImageIdentifier\" t=\"i\"/></s>";
        let metadata = rich_metadata(2);
        let count = |structures| {
            let package = rich_package(data, Some(&metadata), Some(values), structures);
            open(package).unwrap().unread_contents().unwrap()
        };
        assert_eq!(count(Some(structures)), [(UnreadContent::Image, 2)]);
        assert_eq!(count(None), []);
    }

    // Spec §6 (user decision, #827 11.7f): a part of what is not read that is
    // missing or broken is `Corrupt`, does not poison the Reader and gives
    // back its budget; the count of a conversion has the rest.
    #[test]
    fn a_broken_part_makes_the_unread_contents_corrupt_and_the_reader_goes_on() {
        let drawing = |inside: &str| {
            format!(
                "<d:wsDr xmlns:d=\"{}\">{inside}</d:wsDr>",
                crate::xlsx::package::SPREADSHEET_DRAWING_NS
            )
        };
        let relationships = rels(&[
            ("rId1", "drawing", "../drawings/drawing1.xml"),
            ("rId2", "table", "../tables/table1.xml"),
        ]);
        let outside = rels(&[
            ("rId1", "drawing", "../../../drawing1.xml"),
            ("rId2", "table", "../tables/table1.xml"),
        ]);
        let sheet_rels = "xl/worksheets/_rels/sheet1.xml.rels";
        let drawing_part = "xl/drawings/drawing1.xml";
        let table = (UnreadContent::Table, 1);
        let image = |count| (UnreadContent::Image, count);
        for (relationships, drawing, broken, expected) in [
            (
                &*relationships,
                Some(drawing("<d:pic/><d:pic/>")),
                None,
                vec![image(2), table],
            ),
            (
                &relationships,
                Some(drawing("<d:pic/><d:pic>")),
                Some(drawing_part),
                vec![image(2), table],
            ),
            (&relationships, None, Some(drawing_part), vec![table]),
            (&outside, None, Some(sheet_rels), vec![table]),
            ("<Relationships", None, Some(sheet_rels), vec![]),
        ] {
            let sheet = empty_sheet();
            let mut parts = vec![
                ("xl/worksheets/sheet1.xml", &*sheet),
                (sheet_rels, relationships),
            ];
            if let Some(drawing) = &drawing {
                parts.push((drawing_part, drawing));
            }
            let package = package(
                "<sheet name=\"S\" r:id=\"rId1\"/>",
                &[("rId1", "worksheet", "worksheets/sheet1.xml")],
                &parts,
            );
            let mut reader = Reader::open(package, ReadOptions::default()).unwrap();
            let used = reader.budget.used();
            match (reader.unread_contents(), broken) {
                (Ok(contents), None) => assert_eq!(contents, expected),
                (Err(error), Some(part)) => {
                    assert_eq!(error.kind(), ErrorKind::Corrupt);
                    assert_eq!(error.location().part(), Some(part));
                }
                (read, _) => panic!("{read:?} {broken:?}"),
            }
            let (counts, incomplete) = reader.count_unread().unwrap().into_partial();
            assert_eq!((counts, incomplete), (expected, broken.is_some()));
            assert_eq!(reader.budget.used(), used);
            reader.select_sheet(0).unwrap();
            assert!(reader.next_row().unwrap().is_none());
        }
    }

    // Spec §6: of the parts of the Rich Values, one that breaks after the
    // others leaves nothing in the budget.
    #[test]
    fn broken_rich_values_make_the_unread_contents_corrupt() {
        let data = "<row r=\"1\"><c vm=\"1\"/></row>";
        let structures = "<s t=\"_localImage\"/>";
        let metadata = rich_metadata(1);
        for (metadata, values, part) in [
            (
                &*metadata,
                "<rv s=\"0\"/><rv>",
                "xl/richData/rdrichvalue.xml",
            ),
            ("<valueMetadata>", "<rv s=\"0\"/>", "xl/metadata.xml"),
        ] {
            let package = rich_package(data, Some(metadata), Some(values), Some(structures));
            let mut reader = Reader::open(package, ReadOptions::default()).unwrap();
            let used = reader.budget.used();
            let error = reader.unread_contents().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt);
            assert_eq!(error.location().part(), Some(part));
            assert_eq!(reader.budget.used(), used);
        }
    }

    // Spec §9.1, §10: the tables of the Rich Values count their allocated
    // capacity: 22.000 value blocks fit at 16 bytes each, not at 24 with
    // the capacity doubled.
    #[test]
    fn the_rich_value_tables_count_their_capacity() {
        let blocks = "<bk><rc t=\"1\" v=\"0\"/></bk>".repeat(22_000);
        let metadata = format!(
            "<metadataTypes><metadataType name=\"XLDAPR\"/></metadataTypes>\
             <valueMetadata>{blocks}</valueMetadata>"
        );
        let error = rich_values_with(
            "<row r=\"1\"><c t=\"e\" vm=\"1\"><v>#VALUE!</v></c></row>",
            Some(&metadata),
            Some(""),
            Some(""),
            ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET),
        )
        .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    /// The range of each Cell of a row of `data`, with its kind, read with
    /// the Metadata part `metadata`.
    fn arrays_of(data: &str, metadata: Option<&str>) -> Vec<Option<(crate::ArrayKind, String)>> {
        let sheet =
            format!("<worksheet xmlns=\"{MAIN_NS}\"><sheetData>{data}</sheetData></worksheet>");
        let metadata = metadata.map(|inside| {
            format!(
                "<metadata xmlns=\"{MAIN_NS}\" xmlns:xda=\"http://schemas.microsoft.com/office/spreadsheetml/2017/dynamicarray\">{inside}</metadata>"
            )
        });
        let mut relationships = vec![("rId1", "worksheet", "worksheets/sheet1.xml")];
        let mut parts = vec![("xl/worksheets/sheet1.xml", sheet.as_str())];
        if let Some(metadata) = &metadata {
            relationships.push((
                "rId2",
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sheetMetadata",
                "metadata.xml",
            ));
            parts.push(("xl/metadata.xml", metadata));
        }
        let source = package(
            "<sheet name=\"S\" sheetId=\"1\" r:id=\"rId1\"/>",
            &relationships,
            &parts,
        );
        let mut reader = open(source).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        row.cells()
            .map(|(_, cell)| {
                assert_eq!(cell.array_kind().is_some(), cell.array_range().is_some());
                cell.array_kind()
                    .zip(cell.array_range().map(|range| range.to_string()))
            })
            .collect()
    }

    // Spec §5.2, §9.1 (user decision, #792 10.7c): a `ref` that is missing,
    // cannot be read, leaves the grid or does not start at its Cell gives a
    // Formula with neither kind nor range.
    #[test]
    fn an_array_ref_that_cannot_be_used_is_dropped() {
        let cell =
            |r: &str, more: &str| format!("<c r=\"{r}\"><f t=\"array\" {more}>1</f><v>1</v></c>");
        let data = format!(
            "<row r=\"1\">{}{}{}{}{}{}</row>",
            cell("A1", ""),
            cell("B1", "ref=\"zz\""),
            cell("C1", "ref=\"C1:C1048577\""),
            cell("D1", "ref=\"D1:XFE1\""),
            cell("E1", "ref=\"F1:F3\""),
            cell("F1", "ref=\"F1:F3\""),
        );
        let classic = (crate::ArrayKind::Classic, "F1:F3".to_owned());
        assert_eq!(
            arrays_of(&data, None),
            [None, None, None, None, None, Some(classic)]
        );
    }

    // Spec §5.2, §9.1 (#176): Dynamic only if `cm` leads to `XLDAPR` with
    // `fDynamic`; of the `<rc>` of a block the first counts, as for `vm`; a
    // broken Metadata part gives Classic.
    #[test]
    fn a_cm_without_a_dynamic_array_is_classic() {
        let block = |flag: &str| {
            format!(
                "<bk><extLst><ext><xda:dynamicArrayProperties fDynamic=\"{flag}\"/></ext></extLst></bk>"
            )
        };
        let metadata = format!(
            "<metadataTypes><metadataType name=\"XLDAPR\"/><metadataType name=\"Other\"/></metadataTypes>\
             <futureMetadata name=\"XLDAPR\">{}{}</futureMetadata>\
             <cellMetadata>\
             <bk><rc t=\"1\" v=\"0\"/></bk>\
             <bk><rc t=\"1\" v=\"1\"/></bk>\
             <bk><rc t=\"2\" v=\"0\"/></bk>\
             <bk><rc t=\"2\" v=\"0\"/><rc t=\"1\" v=\"0\"/></bk>\
             </cellMetadata>",
            block("1"),
            block("0"),
        );
        let mut data = String::from("<row r=\"1\">");
        for (column, cm) in ["A", "B", "C", "D", "E", "F"]
            .iter()
            .zip(["1", "2", "3", "4", "9", "x"])
        {
            write!(
                data,
                "<c r=\"{column}1\" cm=\"{cm}\"><f t=\"array\" ref=\"{column}1\">1</f></c>"
            )
            .unwrap();
        }
        data.push_str("</row>");
        let kinds = |metadata: Option<&str>| -> Vec<_> {
            arrays_of(&data, metadata)
                .into_iter()
                .map(|array| array.unwrap().0)
                .collect()
        };
        let mut expected = vec![crate::ArrayKind::Classic; 6];
        assert_eq!(kinds(Some("<cellMetadata>")), expected);
        assert_eq!(kinds(None), expected);
        expected[0] = crate::ArrayKind::Dynamic;
        assert_eq!(kinds(Some(&metadata)), expected);
    }

    /// Metadata with the types XLDAPR and XLRICHVALUE, `rich` blocks of
    /// Rich Values (block i is `<rv>` i) and one value block per Rich
    /// Value, plus a last one of type XLDAPR.
    fn rich_metadata(rich: usize) -> String {
        let mut blocks = String::new();
        let mut values = String::new();
        for i in 0..rich {
            write!(
                blocks,
                "<bk><extLst><ext uri=\"{{3e2802c4-a4d2-4d8b-9148-e3be6c30e623}}\"><xlrd:rvb i=\"{i}\"/></ext></extLst></bk>"
            )
            .unwrap();
            write!(values, "<bk><rc t=\"2\" v=\"{i}\"/></bk>").unwrap();
        }
        format!(
            "<metadataTypes count=\"2\"><metadataType name=\"XLDAPR\"/><metadataType name=\"XLRICHVALUE\"/></metadataTypes>\
             <futureMetadata name=\"XLRICHVALUE\">{blocks}</futureMetadata>\
             <cellMetadata><bk><rc t=\"1\" v=\"0\"/></bk></cellMetadata>\
             <valueMetadata>{values}<bk><rc t=\"1\" v=\"0\"/></bk></valueMetadata>"
        )
    }

    // Spec §9.1, [MS-XLSX] 2.3.6.1.3 (user decisions 4.23): the `errorType`
    // of an `_error` Rich Value gives its Error Value; 19 is `#TIMEOUT!`.
    // External (18), an unknown code, a Rich Value that is not an error,
    // an `_error` without `errorType`, a block that is not a Rich Value and
    // a `vm` past the blocks keep the `<v>` fallback. The parts:
    // [ECMA-376-1] §12.3.10 Metadata, §18.9; [MS-XLSX] 2.1.10, 2.1.11,
    // 2.4.77, 2.6.163, 2.6.175, 2.6.176, 2.6.180.
    #[test]
    fn rich_errors_read_their_error_type() {
        let codes = [4, 8, 9, 10, 11, 12, 13, 14, 17, 19, 18, 99];
        let mut values = String::new();
        for code in codes {
            write!(values, "<rv s=\"0\"><v>{code}</v><v>1</v></rv>").unwrap();
        }
        values.push_str("<rv s=\"2\"><v>0</v></rv><rv s=\"1\"><v>0</v></rv>");
        let structures = "<s t=\"_error\"><k n=\"errorType\" t=\"i\"/><k n=\"subType\" t=\"i\"/></s>\
            <s t=\"_error\"><k n=\"subType\" t=\"i\"/></s>\
            <s t=\"_localImage\"><k n=\"_rvRel:LocalImageIdentifier\" t=\"i\"/></s>";
        let blocks = codes.len() + 2;
        let mut data = String::from("<row r=\"1\">");
        for vm in 1..=blocks + 1 {
            write!(data, "<c t=\"e\" vm=\"{vm}\"><v>#VALUE!</v></c>").unwrap();
        }
        data.push_str(
            "<c t=\"e\" vm=\"99\"><v>#VALUE!</v></c><c t=\"e\" vm=\"x\"><v>#VALUE!</v></c>",
        );
        data.push_str("<c t=\"e\"><v>#N/A</v></c></row>");
        let value = |e: ErrorValue| format!("{:?}", Value::Error(e));
        let fallback = value(ErrorValue::Value);
        assert_eq!(
            rich_values_of(
                &data,
                Some(&rich_metadata(blocks)),
                Some(&values),
                Some(structures)
            ),
            [
                value(ErrorValue::Name),
                value(ErrorValue::Spill),
                value(ErrorValue::Connect),
                value(ErrorValue::Blocked),
                value(ErrorValue::Unknown),
                value(ErrorValue::Field),
                value(ErrorValue::Calc),
                value(ErrorValue::Busy),
                value(ErrorValue::Busy),
                value(ErrorValue::Other("#TIMEOUT!".to_owned())),
                fallback.clone(),
                fallback.clone(),
                fallback.clone(),
                fallback.clone(),
                fallback.clone(),
                fallback.clone(),
                fallback,
                value(ErrorValue::Na),
            ]
        );
    }

    // Spec §9.1 (user decision 4.23): missing or broken Rich Value parts
    // never fail reading: the Cells keep the `<v>` fallback.
    #[test]
    fn broken_rich_values_keep_the_fallback() {
        let data = "<row r=\"1\"><c t=\"e\" vm=\"1\"><v>#VALUE!</v></c></row>";
        let structures = "<s t=\"_error\"><k n=\"errorType\" t=\"i\"/></s>";
        let values = "<rv s=\"0\"><v>8</v></rv>";
        let metadata = rich_metadata(1);
        let fallback = vec![format!("{:?}", Value::Error(ErrorValue::Value))];
        // The complete chain works.
        assert_eq!(
            rich_values_of(data, Some(&metadata), Some(values), Some(structures)),
            [format!("{:?}", Value::Error(ErrorValue::Spill))]
        );
        for (metadata, values, structures) in [
            (None, Some(values), Some(structures)),
            (Some(metadata.as_str()), None, Some(structures)),
            (Some(metadata.as_str()), Some(values), None),
            (
                Some(metadata.as_str()),
                Some("<rv s=\"0\"><v>8</rv>"),
                Some(structures),
            ),
            (Some("<valueMetadata><bk>"), Some(values), Some(structures)),
        ] {
            assert_eq!(
                rich_values_of(data, metadata, values, structures),
                fallback,
                "{metadata:?} {values:?} {structures:?}"
            );
        }
    }

    // Spec §9.1: the first `<rc>` of a value block counts: an unreadable
    // one keeps the `<v>` fallback even if a readable one follows.
    #[test]
    fn the_first_record_of_a_value_block_counts() {
        let data = "<row r=\"1\"><c t=\"e\" vm=\"1\"><v>#VALUE!</v></c></row>";
        let structures = "<s t=\"_error\"><k n=\"errorType\" t=\"i\"/></s>";
        let values = "<rv s=\"0\"><v>8</v></rv>";
        let metadata = rich_metadata(1);
        for (first, expected) in [
            ("<rc t=\"x\" v=\"0\"/>", ErrorValue::Value),
            ("<rc t=\"2\"/>", ErrorValue::Value),
            ("<rc t=\"2\" v=\"0\"/>", ErrorValue::Spill),
        ] {
            let metadata = metadata.replacen(
                "<bk><rc t=\"2\" v=\"0\"/></bk>",
                &format!("<bk>{first}<rc t=\"2\" v=\"0\"/></bk>"),
                1,
            );
            assert_eq!(
                rich_values_of(data, Some(&metadata), Some(values), Some(structures)),
                [format!("{:?}", Value::Error(expected))],
                "{first}"
            );
        }
    }

    // Spec §5.2 (4.22, user decision 4.23): `_xlfn.ANCHORARRAY` and
    // `_xlfn.SINGLE`, as Excel writes them (`rich-errors.xlsx`), read as
    // Excel shows them: `#` after a Cell or a name, `@` before an operand,
    // `@( )` around anything else; any other argument keeps the call.
    #[test]
    fn spill_and_implicit_intersection_read_as_excel_shows_them() {
        for (f, canonical) in [
            ("SUM(_xlfn.ANCHORARRAY(F2))", "=SUM(F2#)"),
            ("D2:D4+_xlfn.SINGLE(F2:F4)", "=D2:D4+@F2:F4"),
            ("_xlfn.SEQUENCE(_xlfn.SINGLE(D2:D4))", "=SEQUENCE(@D2:D4)"),
            ("_xlfn.ANCHORARRAY('My Sheet'!$A$1)", "='My Sheet'!$A$1#"),
            ("_xlfn.anchorarray(Total)*2", "=Total#*2"),
            ("_xlfn.SINGLE(A1+1)", "=@(A1+1)"),
            ("_xlfn.SINGLE(INDEX(A1:A2,1))", "=@INDEX(A1:A2,1)"),
            ("_xlfn.ANCHORARRAY(A1:B2)", "=_xlfn.ANCHORARRAY(A1:B2)"),
            (
                "_xlfn.ANCHORARRAY(INDEX(A1:A2,1))",
                "=_xlfn.ANCHORARRAY(INDEX(A1:A2,1))",
            ),
            ("_xlfn.SINGLE(1,2)", "=_xlfn.SINGLE(1,2)"),
        ] {
            assert_eq!(formula_of(f), (true, Some(canonical.to_owned())), "{f}");
        }
    }

    // Spec §5.2: Excel writes a constant of more than 255 characters as
    // `_xlfn._LONGTEXT("…")`, in chunks of 255 characters, one per argument
    // (`excel-15-formula-256-character-constant.xlsx`), and shows the
    // constant; reading has no limits of Excel.
    #[test]
    fn long_text_becomes_its_constant() {
        let long = "y".repeat(300);
        assert_eq!(
            formula_of(&format!("LEN(_xlfn._LONGTEXT(\"{long}\"))")),
            (true, Some(format!("=LEN(\"{long}\")")))
        );
        let chunk = "z".repeat(255);
        assert_eq!(
            formula_of(&format!("LEN(_xlfn._LONGTEXT(\"{chunk}\",\"y\"\"\"))")),
            (true, Some(format!("=LEN(\"{chunk}y\"\"\")")))
        );
        // Anything but text constants stays a call.
        assert_eq!(
            formula_of("_xlfn._LONGTEXT(\"a\",A1)"),
            (true, Some("=_xlfn._LONGTEXT(\"a\",A1)".to_owned()))
        );
        assert_eq!(
            formula_of("_xlfn._longtext( \"a\"\"b\" )&amp;1"),
            (true, Some("= \"a\"\"b\" &1".to_owned()))
        );
    }

    // Spec §5.2: a Formula that cannot be translated never fails reading:
    // `formula()` gives `None`, `has_formula()` `true`. References to other
    // Workbooks and more than 64 levels of nesting cannot be translated;
    // structured references stay as written (user decision, 4.19).
    #[test]
    fn untranslatable_formulas_give_none() {
        let nested = |levels: usize| format!("{}A1{}", "ABS(".repeat(levels), ")".repeat(levels));
        for f in [
            "[1]Sheet1!A1+1".to_owned(),
            "'[1]My Sheet'!A1".to_owned(),
            "SUM([1]!Total)".to_owned(),
            "[1]Sheet1!Total".to_owned(),
            "SUM(A1".to_owned(),
            "A1#".to_owned(),
            String::new(),
            nested(65),
        ] {
            assert_eq!(formula_of(&f), (true, None), "{f}");
        }
        assert_eq!(
            formula_of(&nested(64)),
            (true, Some(format!("={}", nested(64))))
        );
        assert_eq!(
            formula_of("SUM(Table1[Col])+Sheet1!Total"),
            (true, Some("=SUM(Table1[Col])+Sheet1!Total".to_owned()))
        );
        // Spec §5.2 (user decision, #296): `[0]` is the Workbook itself, so
        // `[0]!Total` is the name `Total` of the Workbook.
        assert_eq!(
            formula_of("SUM([0]!Total)"),
            (true, Some("=SUM(Total)".to_owned()))
        );
    }

    // Spec §9.1, §10: a font name counts its capacity: decoding 60.000
    // `_xHHHH_` keeps the 420 KB of the escapes for 60 KB of name.
    #[test]
    fn the_font_names_count_their_capacity() {
        let font = format!("<font><name val=\"{}\"/></font>", "_x0041_".repeat(60_000));
        let error = tight_open_error(with_styles(&format!("<fonts>{font}</fonts>")));
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("xl/styles.xml"));
    }

    // Spec §9.1: `<f>` is an `ST_Xstring`, whose `_xHHHH_` escapes are
    // decoded. A lone LF, which XML makes of a CR LF in the file, is read
    // as the CR LF of the grammar (user decision, 4.19).
    #[test]
    fn formula_text_is_decoded_and_line_breaks_are_cr_lf() {
        for (f, canonical) in [
            ("\"_x0041__x005F_x0041_\"", "=\"A_x0041_\""),
            ("SUM(A1,&#10;B1)", "=SUM(A1,\r\nB1)"),
            ("SUM(A1,\r\n B1)", "=SUM(A1,\r\n B1)"),
            ("SUM(A1,&#13;&#10;B1)", "=SUM(A1,\r\nB1)"),
        ] {
            assert_eq!(formula_of(f), (true, Some(canonical.to_owned())), "{f:?}");
        }
        assert_eq!(formula_of("SUM(A1,&#13;B1)"), (true, None));
    }

    // Spec §10.1: the text of `<f>` counts in the Memory Budget.
    #[test]
    fn a_huge_formula_exceeds_the_memory_budget() {
        let f = "1+".repeat(300_000);
        let mut reader = sheet_with(
            &format!("<row r=\"1\"><c r=\"A1\"><f>{f}1</f></c></row>"),
            "",
            ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET),
        );
        let error = all_rows(&mut reader).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §5.2, §6: the owned rows of `rows()` keep `has_formula()` for a
    // Formula that cannot be translated.
    #[test]
    fn owned_rows_keep_untranslatable_formulas() {
        let mut reader = sheet_with(
            "<row r=\"1\"><c r=\"A1\"><f>[1]S!A1</f><v>2</v></c><c r=\"B1\"><f>A1</f><v>2</v></c></row>",
            "",
            ReadOptions::default(),
        );
        let row = reader.rows().next().unwrap().unwrap();
        let cells: Vec<_> = row
            .cells()
            .map(|(column, cell)| {
                (
                    column,
                    cell.has_formula(),
                    cell.formula().map(str::to_owned),
                )
            })
            .collect();
        assert_eq!(cells, [(0, true, None), (1, true, Some("=A1".to_owned()))]);
    }

    /// The Formulas of every present Cell of a Sheet whose `<sheetData>`
    /// holds `data`, as (row, column, `has_formula`, Formula).
    fn all_formulas_of(data: &str) -> Vec<(u32, u16, bool, Option<String>)> {
        let mut reader = sheet_with(data, "", ReadOptions::default());
        let mut cells = Vec::new();
        while let Some(row) = reader.next_row().unwrap() {
            let index = row.index();
            cells.extend(row.cells().map(|(column, cell)| {
                (
                    index,
                    column,
                    cell.has_formula(),
                    cell.formula().map(Cow::into_owned),
                )
            }));
        }
        cells
    }

    // Spec §5.2, [ECMA-376-1] §18.3.1.40: every Cell of a shared Formula
    // gives the master's text with its relative references moved by the
    // Cell's distance from the master (`formulas.xlsx`, D1:D5).
    #[test]
    fn shared_formulas_move_their_relative_references() {
        let cells = all_formulas_of(
            "<row r=\"1\"><c r=\"D1\"><f t=\"shared\" ref=\"D1:E3\" si=\"0\">A1*$B$1+A$1+$A1</f><v>1</v></c>\
             <c r=\"E1\"><f t=\"shared\" si=\"0\"/><v>1</v></c></row>\
             <row r=\"3\"><c r=\"D3\"><f t=\"shared\" si=\"0\"/><v>1</v></c></row>",
        );
        let some = |f: &str| Some(f.to_owned());
        assert_eq!(
            cells,
            [
                (0, 3, true, some("=A1*$B$1+A$1+$A1")),
                (0, 4, true, some("=B1*$B$1+B$1+$A1")),
                (2, 3, true, some("=A3*$B$1+A$1+$A3")),
            ]
        );
    }

    // Spec §5.2 (user decision, 4.20), [ECMA-376-1] §18.3.1.40: the master
    // is the first Cell of the group with a text, wherever its `ref`; the
    // Cells before it, an `si` without master or that cannot be read give
    // `None`; the text of a later Cell is ignored. Without `si`, a
    // `t="shared"` Formula is a Formula of its own.
    #[test]
    fn a_shared_formula_comes_from_the_first_text_of_its_group() {
        let cells = all_formulas_of(
            "<row r=\"1\"><c r=\"A1\"><f t=\"shared\" si=\"1\"/></c>\
             <c r=\"B1\"><f t=\"shared\" si=\"1\">C1</f></c>\
             <c r=\"C1\"><f t=\"shared\" si=\"1\">Z9</f></c>\
             <c r=\"D1\"><f t=\"shared\" si=\"2\"/></c>\
             <c r=\"E1\"><f t=\"shared\" si=\"x\">A1</f></c>\
             <c r=\"F1\"><f t=\"shared\">A1</f></c></row>\
             <row r=\"9\"><c r=\"A9\"><f t=\"shared\" si=\"1\"/></c></row>",
        );
        let some = |f: &str| Some(f.to_owned());
        assert_eq!(
            cells,
            [
                (0, 0, true, None),
                (0, 1, true, some("=C1")),
                (0, 2, true, some("=D1")),
                (0, 3, true, None),
                (0, 4, true, None),
                (0, 5, true, some("=A1")),
                (8, 0, true, some("=B9")),
            ]
        );
    }

    // Spec §5.2: whole columns and rows and references to other Sheets move
    // too; names do not. A relative reference moved off the grid gives
    // `None`.
    #[test]
    fn shared_formulas_move_every_kind_of_reference() {
        let cells = all_formulas_of(
            "<row r=\"1\"><c r=\"B1\"><f t=\"shared\" ref=\"A1:B2\" si=\"0\">SUM(A:B,1:$2,S!A1,Total,$XFD$1)</f></c></row>\
             <row r=\"2\"><c r=\"A2\"><f t=\"shared\" si=\"0\"/></c><c r=\"B2\"><f t=\"shared\" si=\"0\"/></c></row>\
             <row r=\"3\"><c r=\"A3\"><f t=\"shared\" ref=\"A3:A4\" si=\"1\">A1048576+XFD1</f></c></row>\
             <row r=\"4\"><c r=\"A4\"><f t=\"shared\" si=\"1\"/></c></row>",
        );
        let some = |f: &str| Some(f.to_owned());
        assert_eq!(
            cells,
            [
                (0, 1, true, some("=SUM(A:B,1:$2,S!A1,Total,$XFD$1)")),
                // A column to the left of A is off the grid.
                (1, 0, true, None),
                (1, 1, true, some("=SUM(A:B,2:$2,S!A2,Total,$XFD$1)")),
                (2, 0, true, some("=A1048576+XFD1")),
                // A row below 1,048,576 is off the grid.
                (3, 0, true, None),
            ]
        );
    }

    /// A Sheet with `groups` shared Formulas of `len` characters, one master
    /// per row.
    fn masters(groups: u32, len: usize) -> String {
        let f = format!("{}1", "1+".repeat(len / 2));
        let mut data = String::new();
        for r in 1..=groups {
            write!(
                data,
                "<row r=\"{r}\"><c r=\"A{r}\"><f t=\"shared\" si=\"{r}\">{f}</f></c></row>"
            )
            .unwrap();
        }
        data
    }

    // Spec §5.2, §10.1: the masters of the shared Formulas of the Sheet
    // stay in RAM, inside the Memory Budget.
    #[test]
    fn the_masters_of_shared_formulas_count_in_the_memory_budget() {
        let mut reader = sheet_with(
            &masters(3_000, 400),
            "",
            ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET),
        );
        let error = all_rows(&mut reader).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §9.1, §10: decoding the `_xHHHH_` of a `t="str"` Cell counts the
    // copy: 42.000 escapes are 294 KB of text, read twice by the XML event
    // and once by the text, and 294 KB more of copy.
    #[test]
    fn decoding_a_string_cell_counts_the_copy() {
        let text = "_x0041_".repeat(42_000);
        let mut reader = sheet_with(
            &format!("<row r=\"1\"><c r=\"A1\" t=\"str\"><v>{text}</v></c></row>"),
            "",
            ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET),
        );
        let error = all_rows(&mut reader).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §9.1, §10: decoding the `_xHHHH_` of a shared string counts the
    // copy, as for a `t="str"` Cell.
    #[test]
    fn decoding_a_shared_string_counts_the_copy() {
        let text = "_x0041_".repeat(42_000);
        let mut reader = sheet_with_strings(
            "<row r=\"1\"><c r=\"A1\" t=\"s\"><v>0</v></c></row>",
            "",
            Some(&format!("<si><t>{text}</t></si>")),
            ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET),
        );
        let error = all_rows(&mut reader).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §5.2, §10: the masters count the table of their map: 14.337
    // fit at 65 bytes each, not with the table doubled to 32.768 entries
    // of 41 bytes.
    #[test]
    fn the_masters_count_their_table() {
        let mut reader = sheet_with(
            &masters(14_337, 0),
            "",
            ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET),
        );
        let error = all_rows(&mut reader).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §5.2, §6: the masters are those of the current Sheet; choosing
    // a Sheet gives their memory back.
    #[test]
    fn choosing_a_sheet_gives_back_the_masters() {
        let mut reader = sheet_with(
            &masters(1_400, 400),
            "",
            ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET),
        );
        for _ in 0..3 {
            assert_eq!(all_rows(&mut reader).unwrap().len(), 1_400);
            reader.select_sheet(0).unwrap();
        }
    }

    // Spec §5.2, [ECMA-376-1] §18.3.1.40: a data table cannot be
    // translated, even with a text: `has_formula()` is `true`, `formula()`
    // `None`.
    #[test]
    fn data_tables_give_none() {
        let cells = all_formulas_of(
            "<row r=\"2\"><c r=\"B2\"><f t=\"dataTable\" ref=\"B2:B3\" dt2D=\"0\" dtr=\"0\" r1=\"A1\"/><v>1</v></c>\
             <c r=\"C2\"><f t=\"dataTable\" ref=\"C2:C3\" r1=\"A1\">TABLE(,A1)</f><v>1</v></c></row>\
             <row r=\"3\"><c r=\"B3\"><v>2</v></c></row>",
        );
        assert_eq!(
            cells,
            [(1, 1, true, None), (1, 2, true, None), (2, 1, false, None)]
        );
    }

    // Spec §5.2: the text of an array Formula is in the top left Cell only,
    // without braces; the other Cells have no Formula and their own Cached
    // Result. An empty `<f t="array"/>` is an empty Formula like any other,
    // and an unknown `t` is a Formula of its own (user decisions, 4.21).
    #[test]
    fn array_formulas_are_in_the_top_left_cell() {
        let cells = all_formulas_of(
            "<row r=\"1\"><c r=\"A1\"><f t=\"array\" ref=\"A1:B2\" aca=\"false\">SUM(C1:C2*D1:D2)</f><v>1</v></c>\
             <c r=\"B1\"><v>2</v></c></row>\
             <row r=\"2\"><c r=\"A2\"><f t=\"array\"/><v>3</v></c>\
             <c r=\"B2\"><v>4</v></c><c r=\"C2\"><f t=\"other\">D2+1</f></c></row>",
        );
        let some = |f: &str| Some(f.to_owned());
        assert_eq!(
            cells,
            [
                (0, 0, true, some("=SUM(C1:C2*D1:D2)")),
                (0, 1, false, None),
                (1, 0, true, None),
                (1, 1, false, None),
                (1, 2, true, some("=D2+1")),
            ]
        );
    }

    const STRINGS: &str = "<si><t>plain</t></si>\
        <si><r><t>ri</t></r><r><rPr><b/></rPr><t xml:space=\"preserve\">ch </t></r>\
        <rPh sb=\"0\" eb=\"1\"><t>フリ</t></rPh><phoneticPr fontId=\"0\"/></si>\
        <si><t>a_x0001_b_x005F_x0041_</t></si><si><t/></si><si/>";

    // Spec §9.1, §10.2, [ECMA-376-1] §18.4.8: a `t="s"` Cell names a string
    // of the Shared Strings Table (§12.3.15, §18.4.9); rich text (§18.4.4
    // r, §18.4.12 t) flattened without phonetic guides (§18.4.6);
    // `uniqueCount` ignored.
    #[test]
    fn shared_strings_give_their_text() {
        let mut reader = sheet_with_strings(
            "<row r=\"1\"><c r=\"A1\" t=\"s\"><v>1</v></c><c r=\"B1\" t=\"s\"><v>0</v></c>\
             <c r=\"C1\" t=\"s\"><v> 2 </v></c><c r=\"D1\" t=\"s\"><v>3</v></c><c r=\"E1\" t=\"s\"><v>4</v></c>\
             <c r=\"F1\" t=\"s\" s=\"1\"><v/></c><c r=\"G1\" t=\"s\"><v>0</v></c></row>",
            "",
            Some(STRINGS),
            ReadOptions::default(),
        );
        assert_eq!(
            all_rows(&mut reader).unwrap(),
            [(
                0,
                vec![
                    cell(0, Value::String("rich "), 0),
                    cell(1, Value::String("plain"), 0),
                    cell(2, Value::String("a\u{1}b_x0041_"), 0),
                    cell(3, Value::String(""), 0),
                    cell(4, Value::String(""), 0),
                    cell(5, Value::Empty, 1),
                    cell(6, Value::String("plain"), 0),
                ]
            )]
        );
    }

    /// The Normal font, dark blue; a loud one; one with neither size, name nor
    /// colour.
    const RUN_STYLES: &str = "<fonts>\
        <font><sz val=\"11\"/><color rgb=\"FF000080\"/><name val=\"Calibri\"/></font>\
        <font><b/><u/><vertAlign val=\"superscript\"/><sz val=\"20\"/><color rgb=\"FFFF0000\"/>\
        <name val=\"Arial\"/></font></fonts><cellXfs><xf/><xf fontId=\"1\"/></cellXfs>";

    /// The runs of the content `item` of an `<si>`, in a Cell of the default
    /// Style and in a loud one, the same in an `<is>`: the text of each and
    /// what its Font says.
    fn runs_of(item: &str) -> [Vec<(String, String)>; 2] {
        let cell = |column: &str, style: u32| {
            format!(
                "<c r=\"{column}1\" s=\"{style}\" t=\"s\"><v>0</v></c>\
                 <c r=\"{column}A1\" s=\"{style}\" t=\"inlineStr\"><is>{item}</is></c>"
            )
        };
        let row = |style| format!("<row r=\"1\">{}</row>", cell("A", style));
        [0, 1].map(|style| {
            let mut reader = sheet_with_styles(
                &row(style),
                "",
                Some(&format!("<si>{item}</si>")),
                RUN_STYLES,
                ReadOptions::default(),
            );
            let row = reader.next_row().unwrap().unwrap();
            let [shared, inline] = [0, 26].map(|column| row.get(column).unwrap().rich_text());
            assert_eq!(shared, inline, "{item}");
            let runs = shared.map(|rich| {
                let runs = rich.runs().iter().map(|run| {
                    let font = run.font.as_ref().map_or(String::new(), says);
                    (run.text.clone(), font)
                });
                runs.collect()
            });
            runs.unwrap_or_default()
        })
    }

    /// What `font` says, attribute by attribute.
    fn says(font: &crate::Font) -> String {
        let all = [
            font.name.clone(),
            font.size.map(|size| size.to_string()),
            font.bold.map(|bold| format!("b={bold}")),
            font.italic.map(|italic| format!("i={italic}")),
            font.underline.map(|line| format!("u={line:?}")),
            font.strikethrough.map(|strike| format!("s={strike}")),
            font.color.map(|color| color.to_string()),
            font.script.map(|script| format!("{script:?}")),
        ];
        let said: Vec<_> = all.into_iter().flatten().collect();
        said.join(" ")
    }

    // Spec §5.1, §9.1 (#827 11.9c), [ECMA-376-1] §18.4.4 r, §18.4.7 rPr: as
    // Excel shows them (`generation-log-rich-text.json`, the Cells of
    // `rich-text-written.xlsx`), the runs before the first with a Font have
    // that of the Cell and those after it the Normal font, which also gives a
    // missing name or size; a missing colour is black; `<rPr/>` is as none,
    // and each `<t>` decodes on its own.
    #[test]
    fn runs_read_as_excel_shows_them() {
        let green =
            "<rPr><i/><sz val=\"14\"/><color rgb=\"FF00FF00\"/><rFont val=\"Verdana\"/></rPr>";
        let green_says = [
            "Verdana 14 i=true #00FF00",
            "Verdana 14 b=false i=true u=None #00FF00 Baseline",
        ];
        let normal_says = ["", "Calibri 11 b=false u=None #000080 Baseline"];
        for (item, runs) in [
            (
                format!("<r>{green}<t>ab</t></r><r><t>cd</t></r><r><rPr/><t>e</t></r>"),
                vec![("ab", green_says), ("cd", normal_says), ("e", normal_says)],
            ),
            (
                format!("<r><t>ab</t></r><r><rPr/><t>c</t></r><r>{green}<t>d</t></r>"),
                vec![("ab", [""; 2]), ("c", [""; 2]), ("d", green_says)],
            ),
            (
                "<r><rPr><b/></rPr><t>ab</t></r>".to_owned(),
                vec![(
                    "ab",
                    ["b=true #000000", "Calibri 11 u=None #000000 Baseline"],
                )],
            ),
            (
                "<r><rPr><u val=\"none\"/><color auto=\"1\"/><vertAlign val=\"baseline\"/>\
                 <b val=\"0\"/><rFont val=\"Arial\"/></rPr><t>ab</t></r>"
                    .to_owned(),
                vec![(
                    "ab",
                    ["Arial #000000", "11 b=false u=None #000000 Baseline"],
                )],
            ),
            (
                format!("<t>ab</t><r>{green}<t>cd</t></r><t>ef</t>"),
                vec![("ab", [""; 2]), ("cd", green_says), ("ef", [""; 2])],
            ),
            (
                format!(
                    "<r>{green}<t>_x00</t></r><r>{green}<t>41_</t></r>\
                     <r>{green}<t>é_x0041__x005F_x0042_</t></r>"
                ),
                vec![
                    ("_x00", green_says),
                    ("41_", green_says),
                    ("éA_x0042_", green_says),
                ],
            ),
            (
                format!(
                    "<r>{green}<t></t></r><r><t>ab</t></r><r>{green}</r><r>{green}<t/></r>\
                     <rPh sb=\"0\" eb=\"1\"><t>フリ</t></rPh>"
                ),
                vec![],
            ),
        ] {
            let expected = [0, 1].map(|cell| {
                let runs = runs
                    .iter()
                    .map(|(text, says)| ((*text).to_owned(), says[cell].to_owned()));
                runs.collect::<Vec<_>>()
            });
            assert_eq!(runs_of(&item), expected, "{item}");
        }
    }

    // Spec §5.1: a run whose Font is that of the Cell says nothing, and then
    // the Cell has no runs.
    #[test]
    fn runs_as_the_cell_are_no_runs() {
        let loud = "<r><rPr><b/><u/><vertAlign val=\"superscript\"/><sz val=\"20\"/>\
                    <color rgb=\"FFFF0000\"/><rFont val=\"Arial\"/></rPr><t>ab</t></r>";
        let [in_default, in_loud] = runs_of(loud);
        assert_eq!(
            in_default[0].1,
            "Arial 20 b=true u=Single #FF0000 Superscript"
        );
        assert_eq!(in_loud, []);
    }

    // Spec §9.1: what cannot be read in the Font of a run is as not said, so
    // the text of the file reads all the same.
    #[test]
    fn what_cannot_be_read_in_the_font_of_a_run_is_not_said() {
        for broken in [
            "<sz val=\"big\"/>",
            "<sz val=\"0\"/>",
            "<b val=\"maybe\"/>",
            "<color theme=\"x\"/>",
            "<color rgb=\"zz\"/>",
            "<u val=\"wavy\"/>",
        ] {
            let item = format!("<r><rPr><i/>{broken}<rFont val=\"Arial\"/></rPr><t>a</t></r>");
            let [in_default, _] = runs_of(&item);
            let expected = ("a".to_owned(), "Arial i=true #000000".to_owned());
            assert_eq!(in_default, [expected], "{broken}");
        }
    }

    // Spec §10.1, §10.2: the runs of a shared string spill with it, and
    // the name of a Font counts in the budget.
    #[test]
    fn the_runs_of_shared_strings_spill_with_their_text() {
        let mut strings = String::new();
        let mut data = String::new();
        for index in 0..300_u32 {
            let _ = write!(
                strings,
                "<si><r><t>{index:04}</t></r><r><rPr><b/><rFont val=\"F{index}\"/></rPr>\
                 <t>{}</t></r></si><si><t>plain {index}</t></si>",
                "s".repeat(4000)
            );
            let row = index + 1;
            let _ = write!(
                data,
                "<row r=\"{row}\"><c r=\"A{row}\" t=\"s\"><v>{}</v></c>\
                 <c r=\"B{row}\" t=\"s\"><v>{}</v></c></row>",
                2 * (299 - index),
                2 * index + 1
            );
        }
        let tight = || ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = sheet_with_strings(&data, "", Some(&strings), tight());
        let mut count = 0;
        while let Some(row) = reader.next_row().unwrap() {
            let index = 299 - row.index();
            let rich = row.get(0).unwrap().rich_text().unwrap();
            let [first, second] = rich.runs() else {
                panic!("{} runs", rich.runs().len());
            };
            assert_eq!(
                (&*first.text, &first.font),
                (&*format!("{index:04}"), &None)
            );
            assert_eq!(second.text.len(), 4000);
            let font = second.font.as_ref().unwrap();
            assert_eq!(font.name, Some(format!("F{index}")));
            let plain = row.get(1).unwrap();
            assert_eq!(
                (plain.value(), plain.rich_text()),
                (Value::String(&format!("plain {}", row.index())), None)
            );
            count += 1;
        }
        assert_eq!(count, 300);

        let long = format!(
            "<si><r><rPr><rFont val=\"{}\"/></rPr><t>a</t></r></si>",
            "n".repeat(300_000)
        );
        let data = "<row r=\"1\"><c r=\"A1\" t=\"s\"><v>0</v></c></row>";
        let mut reader = sheet_with_strings(data, "", Some(&long), tight());
        let error = all_rows(&mut reader).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §9.1: an index past the table, an index that cannot be read, a
    // missing table and a table that is not well formed are broken files.
    #[test]
    fn broken_shared_strings_are_corrupt() {
        let cases = [
            (
                "<row r=\"1\"><c r=\"A1\" t=\"s\"><v>5</v></c></row>",
                Some(STRINGS),
                "xl/worksheets/sheet1.xml",
            ),
            (
                "<row r=\"1\"><c r=\"A1\" t=\"s\"><v>-1</v></c></row>",
                Some(STRINGS),
                "xl/worksheets/sheet1.xml",
            ),
            (
                "<row r=\"1\"><c r=\"A1\" t=\"s\"><v>0</v></c></row>",
                None,
                "xl/worksheets/sheet1.xml",
            ),
            (
                "<row r=\"1\"><c r=\"A1\" t=\"s\"><v>0</v></c></row>",
                Some("<si><t>x</si>"),
                "xl/sharedStrings.xml",
            ),
        ];
        for (data, strings, part) in cases {
            let mut reader = sheet_with_strings(data, "", strings, ReadOptions::default());
            let error = all_rows(&mut reader).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{data} {strings:?}");
            assert_eq!(error.location().part(), Some(part), "{data} {strings:?}");
            if part != "xl/sharedStrings.xml" {
                assert_eq!(error.location().row(), Some(0));
                assert_eq!(error.location().column(), Some(0));
            }
        }
    }

    // Spec §10.2: the table loads at the first Cell that uses it, so a broken
    // table no Cell uses does not stop the rows.
    #[test]
    fn shared_strings_load_lazily() {
        let mut reader = sheet_with_strings(
            "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>",
            "",
            Some("<si><t>broken</si>"),
            ReadOptions::default(),
        );
        assert_eq!(all_rows(&mut reader).unwrap().len(), 1);
    }

    // Spec §10.2: past half of the Memory Budget the strings spill to
    // temporary files and still read back.
    #[test]
    fn shared_strings_spill_past_half_of_the_budget() {
        let mut strings = String::new();
        let mut data = String::new();
        // About 1.2 MB of strings, read from the last to the first.
        for index in 0..300_u32 {
            let _ = write!(strings, "<si><t>{index:04}{}</t></si>", "s".repeat(4000));
            let row = index + 1;
            let _ = write!(
                data,
                "<row r=\"{row}\"><c r=\"A{row}\" t=\"s\"><v>{}</v></c></row>",
                299 - index
            );
        }
        let mut reader = sheet_with_strings(
            &data,
            "",
            Some(&strings),
            ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET),
        );
        let mut count = 0;
        while let Some(row) = reader.next_row().unwrap() {
            let Some(Value::String(text)) = row.get(0).map(|cell| cell.value()) else {
                panic!("no string in row {}", row.index());
            };
            assert_eq!(text[..4], format!("{:04}", 299 - row.index()));
            assert_eq!(text.len(), 4004);
            count += 1;
        }
        assert_eq!(count, 300);
    }

    /// A Reader on a Workbook whose one Sheet has `body` inside
    /// `<worksheet>`, after `select_sheet`.
    fn worksheet(body: &str) -> Result<crate::Reader<Cursor<Vec<u8>>>> {
        let source = package(
            "<sheet name=\"S\" r:id=\"rId1\"/>",
            &[("rId1", "worksheet", "worksheets/sheet1.xml")],
            &[(
                "xl/worksheets/sheet1.xml",
                &format!("<worksheet xmlns=\"{MAIN_NS}\">{body}</worksheet>"),
            )],
        );
        let mut reader = open(source)?;
        reader.select_sheet(0)?;
        Ok(reader)
    }

    // Spec §5.4, [ECMA-376-1] §18.3.1.17, §18.3.1.13: the widths of `<cols>` in pixels
    // and characters, ranges kept; hidden is 0, without width null, past the
    // grid cut, past 255 characters 255; available before and after rows.
    #[test]
    fn column_widths_come_from_cols() {
        let mut reader = worksheet(
            "<sheetFormatPr defaultColWidth=\"20\"/><cols>\
             <col min=\"1\" max=\"1\" width=\"16.28515625\" customWidth=\"1\"/>\
             <col min=\"2\" max=\"2\" width=\"9\" hidden=\"1\"/>\
             <col min=\"3\" max=\"3\" style=\"1\"/>\
             <col min=\"5\" max=\"6\" width=\"10.7109375\"/></cols>\
             <cols><col min=\"7\" max=\"7\" width=\"300\"/><col min=\"16380\" max=\"20000\" width=\"1.7109375\"/></cols>\
             <sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row></sheetData>",
        )
        .unwrap();
        let widths = reader.column_widths().unwrap();
        let pixels: Vec<(u16, u16)> = widths.iter_pixels().collect();
        assert_eq!(
            pixels,
            [
                (0, 114),
                (1, 0),
                (4, 75),
                (5, 75),
                (6, 1790),
                (16_379, 12),
                (16_380, 12),
                (16_381, 12),
                (16_382, 12),
                (16_383, 12),
            ]
        );
        assert_eq!(widths.get(0), Some(109.0 / 7.0));
        assert_eq!(widths.get(2), None);
        reader.next_row().unwrap();
        assert_eq!(reader.column_widths().unwrap(), widths);
        assert_eq!(
            worksheet("<sheetData/>").unwrap().column_widths().unwrap(),
            ColumnWidths::default()
        );
    }

    // Spec §9.1 (user decision, #827 11.3d): Excel does not open these
    // files, which read all the same: the first `<sheetFormatPr>` counts,
    // after `<cols>` too, and one after the rows does not; a width that is
    // negative or cannot be read is not given, one past 255 characters is
    // 255.
    #[test]
    fn a_default_width_never_breaks_a_file() {
        let default = |before: &str, after: &str| {
            let mut reader = worksheet(&format!("{before}<sheetData/>{after}")).unwrap();
            while reader.next_row().unwrap().is_some() {}
            reader.column_widths().unwrap().default_width_pixels()
        };
        let format = |attributes: &str| format!("<sheetFormatPr {attributes}/>");
        let ten = format("defaultColWidth=\"10.7109375\"");
        let twenty = format("defaultColWidth=\"20\"");
        assert_eq!(default(&format!("{ten}{twenty}"), ""), Some(75));
        assert_eq!(default(&format!("{}{ten}", format("")), ""), None);
        assert_eq!(default(&format!("<cols/>{ten}"), ""), Some(75));
        assert_eq!(default("", &ten), None);
        for (attributes, pixels) in [
            ("defaultColWidth=\"-1\"", None),
            ("defaultColWidth=\"&wrong;\"", None),
            ("defaultColWidth=\"300\"", Some(1790)),
            ("defaultColWidth=\"-1\" baseColWidth=\"10\"", Some(80)),
            ("baseColWidth=\"256\"", None),
            ("baseColWidth=\"70000\"", None),
        ] {
            assert_eq!(default(&format(attributes), ""), pixels, "{attributes}");
        }
    }

    // Spec §9.1 (4.39c7, user decision): `<col>` out of order are sorted
    // (PhpSpreadsheet `namespaces.xlsx`), one with min past max is ignored
    // (`sec9c78.xlsx`).
    #[test]
    fn cols_out_of_order_are_sorted_and_backwards_ignored() {
        let mut reader = worksheet(
            "<cols><col min=\"5\" max=\"6\" width=\"10.7109375\"/>\
             <col min=\"9\" max=\"8\" width=\"9\"/><col min=\"1\" max=\"1\" width=\"0\"/></cols>\
             <sheetData/>",
        )
        .unwrap();
        let pixels: Vec<(u16, u16)> = reader.column_widths().unwrap().iter_pixels().collect();
        assert_eq!(pixels, [(0, 0), (4, 75), (5, 75)]);
    }

    // Spec §9.1: a `<col>` that cannot be read, empty or overlapping another
    // with a width is a broken file, found by `select_sheet`.
    #[test]
    fn broken_cols_are_corrupt() {
        for cols in [
            "<col min=\"0\" max=\"1\" width=\"9\"/>",
            "<col min=\"1\" max=\"3\" width=\"9\"/><col min=\"3\" max=\"4\" width=\"9\"/>",
            "<col min=\"3\" max=\"4\" width=\"9\"/><col min=\"1\" max=\"3\" width=\"9\"/>",
            "<col min=\"1\" max=\"1\" width=\"-1\"/>",
            "<col min=\"1\" max=\"1\" width=\"abc\"/>",
            "<col max=\"1\" width=\"9\"/>",
            "<col min=\"1\" max=\"1\" width=\"9\" hidden=\"yes\"/>",
        ] {
            let error = worksheet(&format!("<cols>{cols}</cols><sheetData/>"))
                .err()
                .unwrap();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{cols}");
            assert_eq!(error.location().sheet(), Some("S"));
        }
    }

    // Spec §5.5, [ECMA-376-1] §18.3.1.55: the merged ranges after the last
    // row; backwards normalized, one Cell skipped, overlaps kept.
    #[test]
    fn merged_ranges_come_after_the_rows() {
        let mut reader = worksheet(
            "<sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row></sheetData>\
             <mergeCells count=\"9\"><mergeCell ref=\"A1:B2\"/><mergeCell ref=\"D4:C3\"/>\
             <mergeCell ref=\"E5\"/><mergeCell ref=\"F6:F6\"/><mergeCell ref=\"B2:C3\"/></mergeCells>\
             <pageMargins left=\"0.7\"/>",
        )
        .unwrap();
        assert_eq!(
            reader.merged_ranges().err().unwrap().kind(),
            ErrorKind::Usage
        );
        while reader.next_row().unwrap().is_some() {}
        let range = |a, b, c, d| CellRange::new(a, b, c, d).unwrap();
        let expected = [range(0, 0, 1, 1), range(2, 2, 3, 3), range(1, 1, 2, 2)];
        assert_eq!(reader.merged_ranges().unwrap(), expected);
        assert_eq!(reader.merged_ranges().unwrap(), expected);
        let mut reader = worksheet("<sheetData/>").unwrap();
        assert!(reader.next_row().unwrap().is_none());
        assert_eq!(reader.merged_ranges().unwrap(), []);
    }

    // Spec §5.5, §9.1 (user decision, #308): `<mergeCells>` before
    // `<sheetData>`, against the order of the schema, reads as the one after
    // it; with both, the ranges of the two in the order of the file.
    #[test]
    fn merged_ranges_before_the_rows_are_read_too() {
        let range = |a, b, c, d| CellRange::new(a, b, c, d).unwrap();
        let before = "<mergeCells><mergeCell ref=\"B2:A1\"/><mergeCell ref=\"E5\"/>\
             <mergeCell ref=\"D:D\"/></mergeCells>";
        let after = "<mergeCells><mergeCell ref=\"B2:C3\"/></mergeCells>";
        let cols = "<cols><col min=\"1\" max=\"1\" width=\"9\"/></cols>";
        let data = "<sheetData><row r=\"1\"><c r=\"A1\"><v>1</v></c></row></sheetData>";
        let early = [range(0, 0, 1, 1), range(0, 3, 1_048_575, 3)];
        let both = [early[0], early[1], range(1, 1, 2, 2)];
        for (body, rows, expected) in [
            (format!("{before}{cols}{data}"), 1, &early[..]),
            (format!("{cols}{before}{data}{after}"), 1, &both),
            (before.to_owned(), 0, &early),
        ] {
            let mut reader = worksheet(&body).unwrap();
            if rows > 0 {
                let error = reader.merged_ranges().err().unwrap();
                assert_eq!(error.kind(), ErrorKind::Usage, "{body}");
            }
            let mut read = 0;
            while reader.next_row().unwrap().is_some() {
                read += 1;
            }
            assert_eq!(read, rows, "{body}");
            assert_eq!(reader.merged_ranges().unwrap(), expected, "{body}");
        }
    }

    // Spec §9.1 (#827 11.12b): the values are those that Excel shows (tried on
    // 2026-12-26), but for the panes it refuses with the whole file, the last
    // four; [ECMA-376-1] §18.3.1.66.
    #[test]
    fn the_frozen_panes_are_those_of_the_first_view() {
        let pane = |attributes: &str| {
            format!("<sheetView workbookViewId=\"0\"><pane {attributes}/></sheetView>")
        };
        let frozen = |attributes: &str| pane(&format!("{attributes} state=\"frozen\""));
        let none = "<sheetView workbookViewId=\"1\"/>";
        for (views, expected) in [
            (frozen("ySplit=\"1\" topLeftCell=\"A2\""), (1, 0)),
            (frozen("xSplit=\"1\" ySplit=\"2\""), (2, 1)),
            (pane("ySplit=\"1\" state=\"frozenSplit\""), (1, 0)),
            (pane("ySplit=\"1200\" topLeftCell=\"A5\""), (0, 0)),
            (pane("ySplit=\"1\" state=\"split\""), (0, 0)),
            (pane("ySplit=\"1\" state=\"foo\""), (0, 0)),
            (frozen("xSplit=\"0\" ySplit=\"0\""), (0, 0)),
            (frozen("ySplit=\"2.7\""), (2, 0)),
            (frozen("ySplit=\"0.5\""), (0, 0)),
            (frozen("ySplit=\"1e1\""), (10, 0)),
            (frozen("ySplit=\" 2 \""), (0, 0)),
            (frozen("ySplit=\"NaN\""), (0, 0)),
            (frozen("xSplit=\"x\" ySplit=\"1\""), (1, 0)),
            (
                frozen("xSplit=\"16383\" ySplit=\"1048575\""),
                (1_048_575, 16_383),
            ),
            (frozen("ySplit=\"1\"") + none, (1, 0)),
            (none.to_owned() + &frozen("ySplit=\"1\""), (0, 0)),
            (String::new(), (0, 0)),
            (frozen("ySplit=\"-1\""), (0, 0)),
            (frozen("xSplit=\"16384\""), (0, 0)),
            (frozen("ySplit=\"1048576\""), (0, 0)),
            (frozen("ySplit=\"1e99\""), (0, 0)),
        ] {
            let body = format!("<sheetViews>{views}</sheetViews><sheetData/>");
            let mut reader = worksheet(&body).unwrap();
            assert!(reader.next_row().unwrap().is_none());
            assert_eq!(reader.frozen_panes().unwrap(), expected, "{views}");
        }
    }

    // Spec §9.1 (#827 11.12d): the values are those that Excel shows (tried on
    // 2026-12-26), but for two `<pageSetup>`, which it refuses with the whole
    // file; [ECMA-376-1] §18.3.1.63, §18.18.50.
    #[test]
    fn the_page_orientation_is_that_of_the_first_page_setup() {
        use PageOrientation::{Landscape, Portrait};
        let setup = |attributes: &str| format!("<pageSetup {attributes}/>");
        let wide = setup("orientation=\"landscape\"");
        let tall = setup("paperSize=\"9\" orientation=\"portrait\"");
        for (setups, expected) in [
            (wide.clone(), Some(Landscape)),
            (tall.clone(), Some(Portrait)),
            (setup("orientation=\"default\""), None),
            (setup("orientation=\"Landscape\""), None),
            (setup("orientation=\" landscape \""), None),
            (setup("paperSize=\"9\""), None),
            (
                setup("orientation=\"landscape\" usePrinterDefaults=\"0\""),
                None,
            ),
            (
                setup("orientation=\"landscape\" usePrinterDefaults=\"false\""),
                None,
            ),
            (
                setup("orientation=\"landscape\" usePrinterDefaults=\"1\""),
                Some(Landscape),
            ),
            (wide.clone() + &tall, Some(Landscape)),
            (setup("") + &wide, None),
            (
                format!(
                    "<customSheetViews><customSheetView>{wide}</customSheetView></customSheetViews>"
                ),
                None,
            ),
            (String::new(), None),
        ] {
            for body in [
                format!("<sheetData/>{setups}"),
                format!("{setups}<sheetData><row><c><v>1</v></c></row></sheetData>"),
            ] {
                let mut reader = worksheet(&body).unwrap();
                while reader.next_row().unwrap().is_some() {}
                for _ in 0..2 {
                    assert_eq!(reader.page_orientation().unwrap(), expected, "{body}");
                }
            }
        }
    }

    // Spec §9.1 (#308): a range before `<sheetData>` that cannot be read is
    // Corrupt too, from `select_sheet`, which reads up to there.
    #[test]
    fn broken_merges_before_the_rows_are_corrupt() {
        for merge in [
            "<mergeCell ref=\"A1:XFE2\"/>",
            "<mergeCell ref=\"A1:B\"/>",
            "<mergeCell/>",
        ] {
            let body = format!("<mergeCells>{merge}</mergeCells><sheetData/>");
            let error = worksheet(&body).err().unwrap();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{merge}");
            assert_eq!(error.location().sheet(), Some("S"));
        }
    }

    // Spec §5.5, §10: the merged ranges count their allocated capacity:
    // 65.537 fit at 12 bytes each, not with the capacity doubled.
    #[test]
    fn the_merged_ranges_count_their_capacity() {
        let merges = "<mergeCell ref=\"A1:B2\"/>".repeat(65_537);
        let source = package(
            "<sheet name=\"S\" r:id=\"rId1\"/>",
            &[("rId1", "worksheet", "worksheets/sheet1.xml")],
            &[(
                "xl/worksheets/sheet1.xml",
                &format!(
                    "<worksheet xmlns=\"{MAIN_NS}\"><sheetData/><mergeCells>{merges}</mergeCells></worksheet>"
                ),
            )],
        );
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = Reader::open(source, options).unwrap();
        reader.select_sheet(0).unwrap();
        // The merged ranges are read at the end of the rows.
        let error = reader.next_row().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    // Spec §5.5 (4.39c6, user decision): a merged range of whole columns or
    // whole rows covers them over the grid (PhpSpreadsheet
    // `issue.2501.b.xlsx`: `A:A`).
    #[test]
    fn merged_whole_columns_and_rows_cover_the_grid() {
        let mut reader = worksheet(
            "<sheetData/><mergeCells><mergeCell ref=\"A:A\"/><mergeCell ref=\"D:B\"/>\
             <mergeCell ref=\"1:2\"/><mergeCell ref=\"7:7\"/></mergeCells>",
        )
        .unwrap();
        assert!(reader.next_row().unwrap().is_none());
        let range = |a, b, c, d| CellRange::new(a, b, c, d).unwrap();
        assert_eq!(
            reader.merged_ranges().unwrap(),
            [
                range(0, 0, 1_048_575, 0),
                range(0, 1, 1_048_575, 3),
                range(0, 0, 1, 16_383),
                range(6, 0, 6, 16_383),
            ]
        );
    }

    // Spec §5.4, §9.1: a merged range that cannot be read or past the grid,
    // and widths after the rows, are broken files.
    #[test]
    fn broken_merges_are_corrupt() {
        for tail in [
            "<mergeCells><mergeCell ref=\"A1:XFE2\"/></mergeCells>",
            "<mergeCells><mergeCell ref=\"A1:B\"/></mergeCells>",
            "<mergeCells><mergeCell/></mergeCells>",
            "<cols><col min=\"1\" max=\"1\" width=\"9\"/></cols>",
        ] {
            // Spec §5.4, §5.5 (#296): the last `next_row` reads the rest of
            // the part, so it gives the error, even if `merged_ranges` is
            // never called.
            let mut reader = worksheet(&format!("<sheetData/>{tail}")).unwrap();
            let error = reader.next_row().err().unwrap();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{tail}");
            assert_eq!(reader.sheets().err().unwrap().kind(), ErrorKind::Usage);
        }
    }

    const CORE_OPEN: &str = "<cp:coreProperties \
        xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
        xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" \
        xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">";

    /// A Reader on a Workbook with `core` inside `coreProperties` at `part`,
    /// with the package relationship to it when `related`.
    fn with_core(core: &str, part: &str, related: bool) -> crate::Reader<Cursor<Vec<u8>>> {
        let mut relationships = vec![("rId1", "officeDocument", "xl/workbook.xml")];
        if related {
            relationships.push((
                "rId2",
                "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties",
                part,
            ));
        }
        let source = zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            ("_rels/.rels", rels(&relationships)),
            ("xl/workbook.xml", workbook("<sheets/>")),
            ("xl/_rels/workbook.xml.rels", rels(&[])),
            (part, format!("{CORE_OPEN}{core}</cp:coreProperties>")),
        ]);
        open(source).unwrap()
    }

    // Spec §5.6, [ECMA-376-2] §8.3.4: the eight properties by namespace;
    // an empty one is the empty string; of a repeated one the first counts.
    #[test]
    fn properties_come_from_core_xml() {
        let mut reader = with_core(
            "<dc:title>Titolo &amp; 日本</dc:title><dc:subject>Subject</dc:subject>\
             <dc:creator>Author</dc:creator><cp:keywords>a, b</cp:keywords>\
             <dc:description>line\r\nbreak&#13;</dc:description><cp:lastModifiedBy/>\
             <dcterms:created xsi:type=\"dcterms:W3CDTF\">2024-03-01T12:34:56Z</dcterms:created>\
             <dcterms:modified xsi:type=\"dcterms:W3CDTF\">2026-11-20T18:25:00Z</dcterms:modified>\
             <dc:title>Second</dc:title><cp:category>ignored</cp:category><x:title xmlns:x=\"urn:x\">no</x:title>",
            "docProps/core.xml",
            true,
        );
        let properties = reader.properties().unwrap();
        assert_eq!(properties.title.as_deref(), Some("Titolo & 日本"));
        assert_eq!(properties.subject.as_deref(), Some("Subject"));
        assert_eq!(properties.author.as_deref(), Some("Author"));
        assert_eq!(properties.keywords.as_deref(), Some("a, b"));
        assert_eq!(properties.description.as_deref(), Some("line\nbreak\r"));
        assert_eq!(properties.last_modified_by.as_deref(), Some(""));
        assert_eq!(
            properties.created,
            Some(Timestamp::from_unix_seconds(1_709_296_496))
        );
        assert_eq!(
            properties.modified,
            Some(Timestamp::from_unix_seconds(1_795_199_100))
        );
        assert_eq!(reader.properties().unwrap(), properties);
    }

    fn created(text: &str) -> Option<Timestamp> {
        let core = format!("<dcterms:created xsi:type=\"dcterms:W3CDTF\">{text}</dcterms:created>");
        with_core(&core, "docProps/core.xml", true)
            .properties()
            .unwrap()
            .created
    }

    // Spec §5.6, §9.1: W3CDTF dates in UTC; a partial date is the start of
    // its period; a time without zone is UTC; fractions truncated; what
    // cannot be read is none.
    #[test]
    fn w3cdtf_dates_become_utc() {
        let at = |seconds| Some(Timestamp::from_unix_seconds(seconds));
        assert_eq!(created("\n  2005-06-12\n  "), at(1_118_534_400));
        assert_eq!(created("2005"), at(1_104_537_600));
        assert_eq!(created("2005-06"), at(1_117_584_000));
        assert_eq!(created("2024-03-01T12:00+02:00"), at(1_709_287_200));
        assert_eq!(created("2024-03-01T10:00:00.999Z"), at(1_709_287_200));
        assert_eq!(created("2024-03-01T10:00:00"), at(1_709_287_200));
        for broken in [
            "",
            "yesterday",
            "2024-13-01",
            "2024-02-30",
            "2024-03-01T25:00Z",
            "2024-03-01T10:00+2",
            "24-03-01",
        ] {
            assert_eq!(created(broken), None, "{broken}");
        }
    }

    // Spec §5.6: the part is found by its relationship, else at
    // docProps/core.xml; missing, all none; broken, Corrupt that does not
    // poison.
    #[test]
    fn properties_part_is_found_or_missing() {
        let title = "<dc:title>T</dc:title>";
        let mut reader = with_core(title, "meta/props.xml", true);
        assert_eq!(reader.properties().unwrap().title.as_deref(), Some("T"));
        let mut reader = with_core(title, "docProps/core.xml", false);
        assert_eq!(reader.properties().unwrap().title.as_deref(), Some("T"));
        let mut reader = with_core(title, "meta/props.xml", false);
        assert_eq!(reader.properties().unwrap(), DocumentProperties::default());
        let mut reader = with_core("<dc:title>T</dc:title", "docProps/core.xml", true);
        let error = reader.properties().err().unwrap();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("docProps/core.xml"));
        reader.sheets().unwrap();
    }
}
