//! Streaming Read of ods: the package (ODF 1.4 Part 2 §3) and `content.xml`
//! (ODF 1.4 Part 3; spec §9.3).

use std::cell::Cell;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::fmt;
use std::io::{BufRead, BufReader, Read, Seek};
use std::marker::PhantomData;

use super::columns::{ColumnStyles, Written};
use super::decrypt::{self, Package};
use super::meta::{LAYOUT, META};
use super::sheet::SheetReader;
use super::styles::{Automatic, CellStyles, StyleSheet};
use super::{
    CONTENT, ENTRY_ESTIMATE, MEDIA_TYPE, OFFICE_NS, STYLE_NS, TABLE_NS, corrupt, page_layout,
    settings, unread,
};
use crate::error::Poison;
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::from_ods::DataStyles;
use crate::reader::{SheetInfo, SheetSelector, SheetVisibility, find_sheet};
use crate::row::{RowBuffer, RowRef};
use crate::unread::UnreadCounts;
use crate::xml_reader::{Element, XmlEvent, XmlReader, odf_boolean};
use crate::zip_source::ZipSource;
use crate::{
    CellRange, ColumnWidths, DocumentProperties, Error, ErrorKind, Font, Format, Location,
    PageOrientation, ReadOptions, Result, Style, StyleId, UnreadContent,
};

/// Streaming Read of an ods Workbook, one Sheet at a time.
///
/// # Examples
///
/// ```
/// use std::fs::File;
///
/// use cellstream::ReadOptions;
///
/// fn open(file: File) -> cellstream::Result<cellstream::ods::Reader<File>> {
///     cellstream::ods::Reader::open(file, ReadOptions::default())
/// }
/// # let _ = open;
/// ```
pub struct Reader<R> {
    zip: ZipSource<Package<R>>,
    budget: MemoryBudget,
    sheets: Vec<SheetInfo>,
    /// The position of each Sheet among the `table:table` of the
    /// spreadsheet, the skipped ones included.
    positions: Vec<usize>,
    /// The master page of each Sheet, empty without one.
    masters: Vec<String>,
    /// The Sheets, their positions and their master pages in the Memory
    /// Budget, for the life of the Reader.
    #[expect(dead_code, reason = "the charges stay until the Reader drops")]
    charges: [Charge; 4],
    /// The Sheet chosen with `select_sheet`.
    selected: Option<usize>,
    /// The rows of the selected Sheet.
    sheet: Option<SheetReader<Package<R>>>,
    /// The buffer of the current row.
    row: RowBuffer,
    /// The error that poisoned the Reader (spec §8.3).
    poisoned: Poison,
    /// The cell styles, in the Memory Budget for the life of the Reader.
    styles: CellStyles,
    /// The widths of the column styles, in the Memory Budget for the life
    /// of the Reader.
    columns: ColumnStyles,
    /// The Document Properties, once read.
    properties: Option<DocumentProperties>,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

impl<R> fmt::Debug for Reader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ods::Reader")
            .field("sheets", &self.sheets)
            .field("selected", &self.selected)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> Reader<R> {
    /// Opens the ods Workbook in `source`.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, or a format
    ///   other than ods declared in `options`;
    /// - [`ErrorKind::UnsupportedFormat`] for a package whose mimetype is
    ///   not a spreadsheet or a spreadsheet template, or without one;
    /// - [`ErrorKind::Encrypted`] for an encrypted Workbook that the password
    ///   of `options` does not open, or encrypted in a way that cellstream
    ///   does not know;
    /// - [`ErrorKind::Corrupt`] for a ZIP that cannot be read;
    /// - [`ErrorKind::Io`] if reading the source fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like xlsx::Reader::open"
    )]
    pub fn open(source: R, options: ReadOptions) -> Result<Self> {
        let mut budget = MemoryBudget::new(options.common.memory_budget)?;
        Format::Ods.check_declared(options.common.format)?;
        let (mut zip, _) = decrypt::open(source, &options.common, &mut budget)?;
        // ODF 1.4 Part 3 §2.2: a spreadsheet has its cells in `content.xml`.
        if !zip.has(CONTENT) {
            return Err(corrupt(Location::in_part(CONTENT), "the part is missing"));
        }
        let mut sheet = StyleSheet::read(&mut zip, &mut budget)?;
        let tables = match Tables::read(&mut zip, &mut sheet, &mut budget) {
            Ok(tables) => tables,
            Err(error) => {
                sheet.release(&mut budget);
                return Err(error);
            }
        };
        let at_content = |error: Error| error.at_part(CONTENT);
        let columns = sheet.take_columns();
        let styles = sheet.finish(&mut budget).map_err(at_content)?;
        let columns = columns.finish(&mut budget).map_err(at_content)?;
        Ok(Self {
            zip,
            budget,
            sheets: tables.sheets,
            positions: tables.positions,
            masters: tables.masters,
            charges: tables.charges,
            selected: None,
            sheet: None,
            row: RowBuffer::default(),
            poisoned: Poison::default(),
            styles,
            columns,
            properties: None,
            _not_sync: PhantomData,
        })
    }

    /// The next row of the selected Sheet with present Cells (spec §9.0),
    /// borrowed until the next call; `None` after the last row.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    ///   error poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] for a broken `content.xml` or a value that
    ///   cannot be read;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the row does not fit in the
    ///   Memory Budget;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn next_row(&mut self) -> Result<Option<RowRef<'_>>> {
        self.poisoned.check()?;
        let Some(sheet) = self.sheet.as_mut() else {
            return Err(Error::no_selected_sheet("next_row"));
        };
        match sheet.next_row(&self.styles, &mut self.row, &mut self.budget) {
            Ok(true) => Ok(Some(self.row.as_row())),
            Ok(false) => Ok(None),
            Err(error) => self.poisoned.record(Err(error)),
        }
    }

    /// The Sheets of the Workbook in their order: the tables of the
    /// spreadsheet, also hidden ones, without linked tables and sub-tables
    /// (spec §9.0, §9.3).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Reader.
    pub fn sheets(&mut self) -> Result<&[SheetInfo]> {
        self.poisoned.check()?;
        Ok(&self.sheets)
    }

    /// The 0-based index, among [`sheets`](Self::sheets), of the Sheet that
    /// was open when the Workbook was saved, hidden ones included, read from
    /// `settings.xml` each time; the first one if the file names none that
    /// is there, as every ods saved by Excel (spec §6, §9.3).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the name does not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn active_sheet(&mut self) -> Result<usize> {
        self.poisoned.check()?;
        let active = settings::active_sheet(&mut self.zip, &self.sheets, &mut self.budget);
        self.poisoned.record(active)
    }

    /// Chooses the Sheet to read, by its 0-based index among
    /// [`sheets`](Self::sheets) or by its name: the exact name wins, then
    /// the first name equal regardless of case (spec §6).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for no such Sheet, or if an earlier error
    ///   poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] if `content.xml` cannot be read again;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<usize> {
        self.poisoned.check()?;
        let index = find_sheet(&self.sheets, sheet.into())?;
        // Spec §6: choosing a Sheet closes the previous one.
        if let Some(mut previous) = self.sheet.take() {
            previous.release(&mut self.budget);
        }
        self.selected = None;
        let name = self.sheets.get(index).map_or("", SheetInfo::name);
        let position = self.positions.get(index).copied().unwrap_or_default();
        // Spec §6: on ods choosing a Sheet costs a pass over `content.xml`;
        // spec §5.4: it reads the columns, which come before the rows.
        let sheet = SheetReader::open(
            &mut self.zip,
            (position, name),
            &self.styles,
            &self.columns,
            &mut self.budget,
        )
        .map_err(|error| error.with_location(Location::default().with_sheet(name)))?;
        self.sheet = Some(sheet);
        self.selected = Some(index);
        Ok(index)
    }

    /// The explicit column widths of the selected Sheet (spec §5.4, §9.3),
    /// at any time after `select_sheet`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, or if an earlier
    /// error poisoned the Reader.
    pub fn column_widths(&mut self) -> Result<ColumnWidths> {
        self.poisoned.check()?;
        self.sheet
            .as_ref()
            .map(|sheet| sheet.widths(self.styles.digit()))
            .ok_or_else(|| Error::no_selected_sheet("column_widths"))
    }

    /// The merged ranges of the selected Sheet (spec §5.5, §9.3), after
    /// its last row: in ods they come with the rows.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    /// or if an earlier error poisoned the Reader.
    pub fn merged_ranges(&mut self) -> Result<&[CellRange]> {
        Ok(self.after_last_row("merged_ranges")?.1)
    }

    /// The index of the selected Sheet and its merged ranges, for `method`,
    /// which comes after its last row.
    fn after_last_row(&self, method: &str) -> Result<(usize, &[CellRange])> {
        self.poisoned.check()?;
        let Some((sheet, index)) = self.sheet.as_ref().zip(self.selected) else {
            return Err(Error::no_selected_sheet(method));
        };
        let merges = sheet
            .merges()
            .ok_or_else(|| Error::before_last_row(method))?;
        Ok((index, merges))
    }

    /// The frozen panes of the selected Sheet, as rows and columns, after its
    /// last row, read from `settings.xml` each time; `(0, 0)` without them,
    /// as in every ods saved by Excel (spec §6, §9.3).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    ///   or if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if a setting does not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn frozen_panes(&mut self) -> Result<(u32, u16)> {
        let (index, _) = self.after_last_row("frozen_panes")?;
        let name = self.sheets.get(index).map_or("", SheetInfo::name);
        let panes = settings::frozen_panes(&mut self.zip, name, &mut self.budget);
        self.poisoned.record(panes).map(Into::into)
    }

    /// The page orientation of the selected Sheet, after its last row, read
    /// from `styles.xml` each time; `None` if the file does not say it (spec
    /// §6, §9.3).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] before any `select_sheet`, before the last row
    ///   or if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the page layouts do not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn page_orientation(&mut self) -> Result<Option<PageOrientation>> {
        let (index, _) = self.after_last_row("page_orientation")?;
        let master = self.masters.get(index).map_or("", String::as_str);
        if master.is_empty() {
            return Ok(None);
        }
        let orientation = page_layout::orientation(&mut self.zip, master, &mut self.budget);
        self.poisoned.record(orientation)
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
        let counts = unread::count(&mut self.zip, &mut self.budget);
        self.poisoned.record(counts)
    }

    /// The Document Properties of the Workbook (spec §5.6), read from
    /// `meta.xml` the first time: all `None` without the part, and `None`
    /// for a field that cannot be read.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Corrupt`] for a part that is not well formed, which
    ///   does not poison the Reader;
    /// - [`ErrorKind::Usage`] if an earlier error poisoned the Reader;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if a property does not fit;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn properties(&mut self) -> Result<DocumentProperties> {
        self.poisoned.check()?;
        if let Some(properties) = &self.properties {
            return Ok(properties.clone());
        }
        match LAYOUT.read(&mut self.zip, META, &mut self.budget) {
            Ok(properties) => {
                self.properties = Some(properties.clone());
                Ok(properties)
            }
            Err(error) => {
                // Spec §5.6, §8.2: Corrupt from properties() does not
                // poison.
                if error.poisons() && error.kind() != ErrorKind::Corrupt {
                    self.poisoned.poison(&error);
                }
                Err(error)
            }
        }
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
        Ok(self.styles.style(id).unwrap_or(&DEFAULT_STYLE))
    }

    /// The name and the size of the Normal font.
    pub(crate) fn normal_font(&self) -> Font {
        Font {
            name: self.styles.font.name.clone(),
            size: self.styles.font.size,
            ..Font::default()
        }
    }

    /// The [`StyleId`] of the cell style `name`, the default for a style
    /// that does not exist (spec §9.3).
    #[cfg(test)]
    pub(crate) fn style_id(&self, name: &str) -> StyleId {
        self.row.give(self.styles.id(name))
    }
}

/// The Style of a Cell without format.
static DEFAULT_STYLE: std::sync::LazyLock<Style> = std::sync::LazyLock::new(Style::default);

/// The Sheets of `content.xml`, from one pass over it (spec §9.3).
pub(super) struct Tables {
    pub(super) sheets: Vec<SheetInfo>,
    /// The place of each Sheet among the tables of the spreadsheet.
    pub(super) positions: Vec<usize>,
    /// The tables of the spreadsheet, Sheets or not.
    count: usize,
    /// The master page of each Sheet, empty without one.
    masters: Vec<String>,
    /// The Sheets in the Memory Budget: the names, and the capacity of
    /// `sheets`, of `positions` and of `masters`.
    charges: [Charge; 4],
}

impl Tables {
    /// Reads the Sheets of `content.xml`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a part that is not well formed, with
    /// another root or a table without a name;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the Sheets do not fit;
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn read<R: Read + Seek>(
        zip: &mut ZipSource<R>,
        sheet: &mut StyleSheet,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let entry = zip
            .entry(CONTENT)?
            .ok_or_else(|| corrupt(Location::in_part(CONTENT), "the part is missing"))?;
        let mut tables = Self {
            sheets: Vec::new(),
            positions: Vec::new(),
            count: 0,
            masters: Vec::new(),
            charges: Default::default(),
        };
        let mut styles = TableStyles::default();
        let mut xml = XmlReader::new(BufReader::new(entry), CONTENT);
        let read = tables.parse(&mut xml, &mut styles, sheet, budget);
        xml.release(budget);
        styles.charge.clear(budget);
        match read {
            Ok(()) => Ok(tables),
            Err(error) => {
                tables.release(budget);
                Err(error)
            }
        }
    }

    /// Gives back to `budget` what the Sheets hold.
    pub(super) fn release(&mut self, budget: &mut MemoryBudget) {
        for charge in &mut self.charges {
            charge.clear(budget);
        }
    }

    fn parse<B: BufRead>(
        &mut self,
        xml: &mut XmlReader<B>,
        styles: &mut TableStyles,
        sheet: &mut StyleSheet,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let at_part = |error: Error| error.at_part(CONTENT);
        // Spec §9.3: a data style of `content.xml` wins over one of
        // `styles.xml` with its name.
        sheet.data_styles().next_part();
        let mut depth = 0_usize;
        // The element open at depth 2 is `office:font-face-decls` or
        // `office:automatic-styles`, the one at depth 3 is
        // `office:spreadsheet` in `office:body`.
        let mut in_faces = false;
        let mut in_styles = false;
        let mut in_body = false;
        let mut in_spreadsheet = false;
        // The automatic style open at depth 3.
        let mut style: Option<OpenStyle> = None;
        // The table open at depth 4: its name, its style, and whether it is a
        // Sheet.
        let mut table: Option<(String, TableStyle, bool)> = None;
        let mut position = 0_usize;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    match depth {
                        1 if !element.is(OFFICE_NS, "document-content") => {
                            return Err(corrupt(
                                Location::in_part(CONTENT),
                                "the root is not document-content",
                            ));
                        }
                        2 => {
                            in_faces = element.is(OFFICE_NS, "font-face-decls");
                            in_styles = element.is(OFFICE_NS, "automatic-styles");
                            in_body = element.is(OFFICE_NS, "body");
                        }
                        3 if in_body => in_spreadsheet = element.is(OFFICE_NS, "spreadsheet"),
                        // §16.23 style:font-face.
                        3 if in_faces => sheet.add_face(&element, budget).map_err(at_part)?,
                        3 if in_styles => {
                            // §16.29 a data style, read to its end.
                            if let Some(opening) = DataStyles::opening(&element)? {
                                sheet
                                    .data_styles()
                                    .read(opening, xml, budget)
                                    .map_err(at_part)?;
                                depth -= 1;
                                continue;
                            }
                            style = OpenStyle::open(&element, sheet)?;
                        }
                        4 if style.is_some() => {
                            if let Some(style) = style.as_mut() {
                                style.child(&element, sheet).map_err(at_part)?;
                            }
                        }
                        // §9.1.2 table:table, §19.677 table:name, §19.659
                        // table:is-sub-table.
                        4 if in_spreadsheet && element.is(TABLE_NS, "table") => {
                            let sub_table = element
                                .attribute(Some(TABLE_NS), "is-sub-table")?
                                .is_some_and(|value| odf_boolean(&value) == Some(true));
                            let name = element
                                .attribute(Some(TABLE_NS), "name")?
                                .filter(|name| !name.is_empty())
                                .ok_or_else(|| {
                                    corrupt(Location::in_part(CONTENT), "a table has no name")
                                })?
                                .into_owned();
                            let style_name = element.attribute(Some(TABLE_NS), "style-name")?;
                            let style = style_name.and_then(|name| styles.names.get(&*name));
                            table = Some((name, style.cloned().unwrap_or_default(), !sub_table));
                        }
                        // §9.2.6 table:table-source: a linked table.
                        5 if element.is(TABLE_NS, "table-source") => {
                            if let Some((_, _, is_sheet)) = table.as_mut() {
                                *is_sheet = false;
                            }
                        }
                        // Below the rows nothing says anything of the Sheets.
                        6.. if in_spreadsheet => xml.skip_plain_children()?,
                        _ => {}
                    }
                }
                XmlEvent::End => {
                    match depth {
                        2 => {
                            in_faces = false;
                            in_styles = false;
                            in_body = false;
                        }
                        3 => {
                            in_spreadsheet = false;
                            if let Some(style) = style.take() {
                                style.close(styles, sheet, budget).map_err(at_part)?;
                            }
                        }
                        4 => {
                            if let Some((name, style, is_sheet)) = table.take() {
                                if is_sheet {
                                    self.add_sheet(name, style, position, budget)
                                        .map_err(at_part)?;
                                }
                                position += 1;
                                self.count = position;
                            }
                        }
                        _ => {}
                    }
                    depth = depth.saturating_sub(1);
                }
                XmlEvent::Eof => return Ok(()),
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
    }

    /// Adds the Sheet `name` after the tables, as an Editor does.
    pub(super) fn append(
        &mut self,
        name: String,
        hidden: bool,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let style = TableStyle {
            hides: hidden,
            master: String::new(),
        };
        self.add_sheet(name, style, self.count, budget)?;
        self.count += 1;
        Ok(())
    }

    /// The place that the table of the next Sheet takes.
    pub(super) fn next_position(&self) -> usize {
        self.count
    }

    /// Takes the Sheet at `index` away, as an Editor does, and gives the place
    /// of its table; those of the others stay as they are.
    pub(super) fn remove(&mut self, index: usize) -> (SheetInfo, usize) {
        self.masters.remove(index);
        (self.sheets.remove(index), self.positions.remove(index))
    }

    /// Adds the Sheet `name` at `position` among the tables, its strings and
    /// the capacity of the lists in the Memory Budget (spec §10).
    fn add_sheet(
        &mut self,
        name: String,
        style: TableStyle,
        position: usize,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let visibility = if style.hides {
            SheetVisibility::Hidden
        } else {
            SheetVisibility::Visible
        };
        let [strings, sheets, positions, masters] = &mut self.charges;
        strings.add(budget, name.len() + style.master.len())?;
        sheets.push(&mut self.sheets, SheetInfo::new(name, visibility), budget)?;
        positions.push(&mut self.positions, position, budget)?;
        masters.push(&mut self.masters, style.master, budget)
    }
}

/// An automatic style of `content.xml` whose children are being read.
enum OpenStyle {
    /// A cell style (spec §9.3, Q4).
    Cell(Automatic),
    /// A text style, that of a run of a Rich Text.
    Text(Automatic),
    /// A table style (spec §9.3, Q9).
    Table(String, TableStyle),
    /// A column style (spec §9.3, Q11).
    Column(String, Written),
}

impl OpenStyle {
    /// The style that `element`, a child of `office:automatic-styles`
    /// other than a data style, opens, if it counts.
    fn open(element: &Element<'_>, sheet: &StyleSheet) -> Result<Option<Self>> {
        // ODF 1.4 Part 3 §16.2 style:style, §19.476 style:family.
        let family = element.attribute(Some(STYLE_NS), "family")?;
        if !element.is(STYLE_NS, "style") {
            return Ok(None);
        }
        Ok(match family.as_deref() {
            Some("table-cell") => sheet.open_automatic(element)?.map(Self::Cell),
            Some("text") => sheet.open_text(element)?.map(Self::Text),
            Some("table-column") => {
                Written::open(element)?.map(|(name, written)| Self::Column(name, written))
            }
            // §19.501 style:master-page-name.
            Some("table") => {
                let master = element.attribute(Some(STYLE_NS), "master-page-name")?;
                let style = TableStyle {
                    hides: false,
                    master: master.unwrap_or_default().into_owned(),
                };
                element
                    .attribute(Some(STYLE_NS), "name")?
                    .map(|name| Self::Table(name.into_owned(), style))
            }
            _ => None,
        })
    }

    /// Reads `element`, a child of the style.
    fn child(&mut self, element: &Element<'_>, sheet: &StyleSheet) -> Result<()> {
        match self {
            Self::Cell(style) | Self::Text(style) => sheet.apply(style, element),
            // §17.15 style:table-properties, §20.416 table:display.
            Self::Table(_, style) => {
                if element.is(STYLE_NS, "table-properties") {
                    let display = element.attribute(Some(TABLE_NS), "display")?;
                    style.hides = display.and_then(|display| odf_boolean(&display)) == Some(false);
                }
                Ok(())
            }
            Self::Column(_, written) => written.child(element),
        }
    }

    /// Keeps the style, whose children are all read.
    fn close(
        self,
        tables: &mut TableStyles,
        sheet: &mut StyleSheet,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        match self {
            Self::Cell(cell) => sheet.add_automatic(cell, budget),
            Self::Text(text) => sheet.add_text(text, budget),
            Self::Table(name, style) => tables.add(name, style, budget),
            Self::Column(name, written) => sheet.columns().add_automatic(name, written, budget),
        }
    }
}

/// What counts of an automatic table style.
#[derive(Clone, Default)]
struct TableStyle {
    /// Whether it hides its table.
    hides: bool,
    /// The master page it names, empty without one.
    master: String,
}

/// The automatic table styles by name, in the Memory Budget.
#[derive(Default)]
struct TableStyles {
    names: BTreeMap<String, TableStyle>,
    charge: Charge,
}

impl TableStyles {
    /// Adds the style `name`, unless one with its name came first (ODF 1.4
    /// Part 3 §19.502.2: one name per family; spec §9.3, user decision in
    /// 6.25).
    fn add(&mut self, name: String, style: TableStyle, budget: &mut MemoryBudget) -> Result<()> {
        if let Entry::Vacant(entry) = self.names.entry(name) {
            let strings = entry.key().len() + style.master.len();
            self.charge.add(budget, strings + ENTRY_ESTIMATE)?;
            entry.insert(style);
        }
        Ok(())
    }
}

/// The mimetypes of the documents read as ods (spec §9.3, Q2): a
/// spreadsheet and a spreadsheet template (ODF 1.4 Part 2 §3.3, Part 3
/// Appendix C).
const MIMETYPES: [&str; 2] = [MEDIA_TYPE, concat!(media_type!(), "-template")];

/// Checks that the `mimetype` file of the package (ODF 1.4 Part 2 §3.3)
/// names a spreadsheet.
///
/// # Errors
///
/// [`ErrorKind::UnsupportedFormat`] for another mimetype or none,
/// [`ErrorKind::Corrupt`] for an entry that cannot be read,
/// [`ErrorKind::Io`] if reading fails.
pub(super) fn check_mimetype<R: Read + Seek>(zip: &mut ZipSource<R>) -> Result<()> {
    let longest = MIMETYPES.iter().map(|mimetype| mimetype.len()).max();
    let mut found = Vec::new();
    if let Some(entry) = zip.entry("mimetype")? {
        // One byte past the longest is enough to tell a longer one apart.
        let limit = longest.unwrap_or_default() as u64 + 1;
        entry.take(limit).read_to_end(&mut found).map_err(|error| {
            Error::carried_by(&error)
                .unwrap_or_else(|| Error::io("cannot read the mimetype of the ods", error))
        })?;
    }
    if MIMETYPES
        .iter()
        .any(|mimetype| mimetype.as_bytes() == found.as_slice())
    {
        Ok(())
    } else {
        Err(Error::new(
            ErrorKind::UnsupportedFormat,
            "the mimetype of the package is not an OpenDocument spreadsheet",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::io::Cursor;

    use super::*;
    use crate::zip_source::tests::zip;
    use crate::{ReadOptions, SheetVisibility};

    const SPREADSHEET: &str = "application/vnd.oasis.opendocument.spreadsheet";

    const CONTENT: &str = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"><office:body><office:spreadsheet/></office:body></office:document-content>"#;

    /// A package with the mimetype `mimetype` and `content.xml`.
    fn package(mimetype: &str) -> Cursor<Vec<u8>> {
        zip(&[("mimetype", mimetype), ("content.xml", CONTENT)])
    }

    fn open(source: Cursor<Vec<u8>>) -> crate::Result<Reader<Cursor<Vec<u8>>>> {
        Reader::open(source, ReadOptions::default())
    }

    // ODF 1.4 Part 2 §3.3; spec §9.3 (Q2): the mimetype decides, and a
    // template reads as a spreadsheet.
    #[test]
    fn spreadsheets_and_templates_open() {
        open(package(SPREADSHEET)).unwrap();
        open(package(
            "application/vnd.oasis.opendocument.spreadsheet-template",
        ))
        .unwrap();
    }

    fn open_error(source: Cursor<Vec<u8>>) -> crate::Error {
        open(source).err().unwrap()
    }

    // ODF 1.4 Part 2 §3.3; spec §9.3 (Q2): another document, a mimetype
    // that differs at all, or none, is not an ods.
    #[test]
    fn other_mimetypes_are_unsupported() {
        for mimetype in [
            "application/vnd.oasis.opendocument.text",
            "application/vnd.oasis.opendocument.spreadsheetx",
            "application/vnd.oasis.opendocument.spreadsheet\n",
            " application/vnd.oasis.opendocument.spreadsheet",
            "APPLICATION/VND.OASIS.OPENDOCUMENT.SPREADSHEET",
            "",
        ] {
            let error = open_error(package(mimetype));
            assert_eq!(error.kind(), ErrorKind::UnsupportedFormat, "{mimetype:?}");
        }
        let error = open_error(zip(&[("content.xml", CONTENT)]));
        assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
    }

    // Spec §9.3 (Q2): the cells are in `content.xml` (ODF 1.4 Part 3 §2.2).
    #[test]
    fn a_package_without_content_is_corrupt() {
        let error = open_error(zip(&[("mimetype", SPREADSHEET)]));
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("content.xml"));
    }

    /// A manifest with the file entries `entries` (ODF 1.4 Part 2 §4).
    fn manifest(entries: &str) -> String {
        format!(
            r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.4"><manifest:file-entry manifest:full-path="/" manifest:media-type="{SPREADSHEET}"/>{entries}</manifest:manifest>"#
        )
    }

    /// A file entry for `path`, encrypted as LibreOffice does (ODF 1.4 Part
    /// 2 §4.4).
    fn encrypted(path: &str) -> String {
        format!(
            r#"<manifest:file-entry manifest:full-path="{path}" manifest:media-type="text/xml" manifest:size="1000"><manifest:encryption-data manifest:checksum-type="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0#sha256-1k" manifest:checksum="AAAA"><manifest:algorithm manifest:algorithm-name="http://www.w3.org/2001/04/xmlenc#aes256-cbc" manifest:initialisation-vector="AAAA"/><manifest:start-key-generation manifest:start-key-generation-name="http://www.w3.org/2000/09/xmldsig#sha256" manifest:key-size="32"/><manifest:key-derivation manifest:key-derivation-name="PBKDF2" manifest:key-size="32" manifest:iteration-count="100000" manifest:salt="AAAA"/></manifest:encryption-data></manifest:file-entry>"#
        )
    }

    // ODF 1.4 Part 2 §3.4, §4.4; spec §9.3 (Q3, user decision in 6.10):
    // `encryption-data` on any file entry, also the single entry of a whole
    // encrypted package without `content.xml`, is an encrypted Workbook.
    #[test]
    fn encrypted_entries_are_encrypted_when_opening() {
        let plain = r#"<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>"#;
        let cases = [
            (encrypted("content.xml"), true),
            (encrypted("styles.xml"), true),
            (encrypted("Pictures/1.png"), true),
            (encrypted("encrypted-package"), false),
        ];
        for (entry, with_content) in cases {
            let manifest = manifest(&format!("{plain}{entry}"));
            let mut parts = vec![
                ("mimetype", SPREADSHEET),
                ("META-INF/manifest.xml", manifest.as_str()),
            ];
            if with_content {
                parts.push(("content.xml", CONTENT));
            }
            let error = open_error(zip(&parts));
            assert_eq!(error.kind(), ErrorKind::Encrypted, "{entry}");
        }
        let manifest = manifest(plain);
        open(zip(&[
            ("mimetype", SPREADSHEET),
            ("META-INF/manifest.xml", &manifest),
            ("content.xml", CONTENT),
        ]))
        .unwrap();
    }

    // ODF 1.4 Part 2 §3.2 asks for the manifest; spec §9.3 (user decision
    // in 6.10): without it the package still reads, but one that is not
    // well formed is broken.
    #[test]
    fn a_missing_manifest_reads_and_a_broken_one_is_corrupt() {
        open(package(SPREADSHEET)).unwrap();
        for broken in ["<manifest:manifest", "<a/><b/>", "<x:manifest/>"] {
            let error = open_error(zip(&[
                ("mimetype", SPREADSHEET),
                ("META-INF/manifest.xml", broken),
                ("content.xml", CONTENT),
            ]));
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{broken}");
            assert_eq!(error.location().part(), Some("META-INF/manifest.xml"));
        }
    }

    // Spec §6: ods::Reader::open reads only ods.
    #[test]
    fn another_declared_format_is_a_usage_error() {
        let options = ReadOptions::default().format(crate::Format::Xlsx);
        let error = Reader::open(package(SPREADSHEET), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
    }

    // ODF 1.4 Part 2 §3; spec §9.3: the packages of Excel and of
    // LibreOffice open.
    #[test]
    fn excel_and_libreoffice_packages_open() {
        let files = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files");
        let mut opened = 0;
        for folder in ["excel", "libreoffice"] {
            for entry in std::fs::read_dir(format!("{files}/{folder}")).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_some_and(|extension| extension == "ods") {
                    let file = std::fs::File::open(&path).unwrap();
                    Reader::open(file, ReadOptions::default())
                        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
                    opened += 1;
                }
            }
        }
        assert!(opened > 30, "{opened}");
    }

    /// A `content.xml` with the automatic styles `styles` and the body
    /// `tables`.
    fn content(styles: &str, tables: &str) -> String {
        format!(
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:xlink="http://www.w3.org/1999/xlink"><office:automatic-styles>{styles}</office:automatic-styles><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"#
        )
    }

    fn with_content(styles: &str, tables: &str) -> Cursor<Vec<u8>> {
        zip(&[
            ("mimetype", SPREADSHEET),
            ("content.xml", &content(styles, tables)),
        ])
    }

    fn names(reader: &mut Reader<Cursor<Vec<u8>>>) -> Vec<(String, SheetVisibility)> {
        reader
            .sheets()
            .unwrap()
            .iter()
            .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
            .collect()
    }

    /// A table style whose `table:display` is `display` (ODF 1.4 Part 3
    /// §20.416).
    fn table_style(name: &str, display: &str) -> String {
        format!(
            r#"<style:style style:name="{name}" style:family="table"><style:table-properties table:display="{display}"/></style:style>"#
        )
    }

    // Spec §9.0, §9.3 (Q9, user decision in 6.10): the tables of the
    // spreadsheet in order; `table:display="false"` in the automatic style
    // of the table hides it, and a style that is missing, of another family
    // or without the property shows it. Linked tables (ODF 1.4 Part 3
    // §9.2.6), sub-tables (§19.659) and tables nested in a cell are not
    // Sheets.
    #[test]
    fn sheets_are_the_tables_in_order() {
        let styles = format!(
            "{}{}{}{}",
            table_style("shown", "true"),
            table_style("hidden", "false"),
            r#"<style:style style:name="cell" style:family="table-cell"><style:table-properties table:display="false"/></style:style>"#,
            r#"<style:style style:name="bare" style:family="table"/>"#,
        );
        let tables = r#"<table:table table:name="B" table:style-name="shown"/>
            <table:table table:name="Linked"><table:table-source xlink:href="other.ods" table:table-name="X"/><table:table-row/></table:table>
            <table:table table:name="A" table:style-name="hidden"><table:table-row><table:table-cell><table:table table:name="Nested"/></table:table-cell></table:table-row></table:table>
            <table:table table:name="Sub" table:is-sub-table="true"/>
            <table:table table:name="C"/>
            <table:table table:name="D" table:style-name="missing"/>
            <table:table table:name="E" table:style-name="cell"/>
            <table:table table:name="F" table:style-name="bare"/>
            <table:table table:name="G" table:style-name="hidden" table:is-sub-table="false"/>"#;
        let mut reader = open(with_content(&styles, tables)).unwrap();
        let visible = SheetVisibility::Visible;
        let hidden = SheetVisibility::Hidden;
        let expected = [
            ("B", visible),
            ("A", hidden),
            ("C", visible),
            ("D", visible),
            ("E", visible),
            ("F", visible),
            ("G", hidden),
        ];
        assert_eq!(
            names(&mut reader),
            expected.map(|(name, visibility)| (name.to_owned(), visibility))
        );
    }

    /// The `ActiveTable` named `name` of a view (ODF 1.4 Part 3 §3.10).
    fn active_table(name: &str) -> String {
        format!(
            r#"<config:config-item-map-entry><config:config-item config:name="ViewId" config:type="string">view1</config:config-item><config:config-item-map-named config:name="Tables"><config:config-item-map-entry config:name="A"><config:config-item config:name="ActiveTable" config:type="string">A</config:config-item></config:config-item-map-entry></config:config-item-map-named><config:config-item config:name="ActiveTable" config:type="string">{name}</config:config-item></config:config-item-map-entry>"#
        )
    }

    /// A `settings.xml` with the item set `set` and the views `views`.
    fn settings(set: &str, views: &str) -> String {
        format!(
            r#"<office:document-settings xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:config="urn:oasis:names:tc:opendocument:xmlns:config:1.0"><office:settings><config:config-item-set config:name="{set}"><config:config-item-map-indexed config:name="Views">{views}</config:config-item-map-indexed></config:config-item-set></office:settings></office:document-settings>"#
        )
    }

    // Spec §9.3 (#827 11.12a): the values are what LibreOffice 26.8 opens
    // (tried on 2026-12-26), but for the hidden Sheet, which it leaves for
    // the next visible one.
    #[test]
    fn the_active_sheet_is_the_active_table_of_the_first_view() {
        let set = "ooo:view-settings";
        let none = "<config:config-item-map-entry/>";
        let cases = [
            (settings(set, &active_table("B &amp; b")), 1),
            (settings(set, &active_table("b &amp; B")), 1),
            (settings(set, &active_table("Hidden")), 2),
            (settings(set, &active_table("Nope")), 0),
            (settings(set, &active_table("")), 0),
            (settings(set, &active_table(" Hidden ")), 0),
            (settings(set, none), 0),
            (
                settings(set, &(active_table("Hidden") + &active_table("A"))),
                2,
            ),
            (
                settings(set, &(none.to_owned() + &active_table("Hidden"))),
                2,
            ),
            (
                settings("ooo:configuration-settings", &active_table("Hidden")),
                0,
            ),
            ("hello".to_owned(), 0),
            (
                settings(set, &active_table("Hidden")).replace("Hidden</config:config-item>", ""),
                0,
            ),
        ];
        let tables = r#"<table:table table:name="A"/><table:table table:name="B &amp; b"/><table:table table:name="Hidden" table:style-name="hidden"/>"#;
        let content = content(&table_style("hidden", "false"), tables);
        for (settings, expected) in cases {
            let source = zip(&[
                ("mimetype", SPREADSHEET),
                ("content.xml", &content),
                ("settings.xml", &settings),
            ]);
            let mut reader = open(source).unwrap();
            let used = reader.budget.used();
            assert_eq!(reader.active_sheet().unwrap(), expected, "{settings}");
            assert_eq!(reader.budget.used(), used, "{settings}");
            // Neither a broken part nor asking twice poisons the Reader.
            assert_eq!(reader.active_sheet().unwrap(), expected, "{settings}");
        }
    }

    /// A view whose Sheet `name` has `items`, (name, value) pairs.
    fn table_view(name: &str, items: &[(&str, &str)]) -> String {
        let items = items
            .iter()
            .map(|(name, value)| {
                format!(r#"<config:config-item config:name="{name}" config:type="int">{value}</config:config-item>"#)
            })
            .collect::<Vec<_>>()
            .concat();
        format!(
            r#"<config:config-item-map-entry><config:config-item-map-named config:name="Tables"><config:config-item-map-entry config:name="other"><config:config-item config:name="VerticalSplitMode" config:type="short">2</config:config-item><config:config-item config:name="VerticalSplitPosition" config:type="int">9</config:config-item></config:config-item-map-entry><config:config-item-map-entry config:name="{name}">{items}</config:config-item-map-entry></config:config-item-map-named></config:config-item-map-entry>"#
        )
    }

    // Spec §9.3 (#827 11.12b): the values are what LibreOffice 26.8 freezes
    // (tried on 2026-12-26), but past the grid, where it stops at the last
    // row or column.
    #[test]
    fn the_frozen_panes_are_those_of_the_sheet_in_the_first_view() {
        let set = "ooo:view-settings";
        let mode = ("VerticalSplitMode", "2");
        let one = &[mode, ("VerticalSplitPosition", "1")];
        let rows = |position| table_view("A &amp; b", &[mode, ("VerticalSplitPosition", position)]);
        let columns = |mode, position| {
            let items = [
                ("HorizontalSplitMode", mode),
                ("HorizontalSplitPosition", position),
                ("PositionRight", "7"),
            ];
            table_view("A &amp; b", &[&items[..], one].concat())
        };
        for (views, expected) in [
            (rows("1"), (1, 0)),
            (columns("2", "3"), (1, 3)),
            (table_view("a &amp; B", one), (1, 0)),
            (rows("1") + &rows("3"), (1, 0)),
            (
                "<config:config-item-map-entry/>".to_owned() + &rows("1"),
                (0, 0),
            ),
            // Only split, not frozen; a value that cannot be read; the grid.
            (columns("1", "1000"), (1, 0)),
            (columns("3", "1"), (1, 0)),
            (columns("2", "x"), (1, 0)),
            (columns("2", "16383"), (1, 16_383)),
            (columns("2", "16384"), (1, 0)),
            (rows("1048575"), (1_048_575, 0)),
            (rows("1048576"), (0, 0)),
            (rows("2.7"), (0, 0)),
            (rows(" 2 "), (0, 0)),
            (rows("-1"), (0, 0)),
            (rows(""), (0, 0)),
            (table_view("A &amp; b", &one[1..]), (0, 0)),
            (table_view("Nope", one), (0, 0)),
            (rows("1</config:config-item"), (0, 0)),
        ] {
            let settings = settings(set, &views);
            let source = zip(&[
                ("mimetype", SPREADSHEET),
                (
                    "content.xml",
                    &content("", r#"<table:table table:name="A &amp; b"/>"#),
                ),
                ("settings.xml", &settings),
            ]);
            let mut reader = open(source).unwrap();
            reader.select_sheet(0).unwrap();
            assert!(reader.next_row().unwrap().is_none());
            let used = reader.budget.used();
            // Neither a broken part nor asking twice poisons the Reader.
            for _ in 0..2 {
                assert_eq!(reader.frozen_panes().unwrap(), expected, "{views}");
                assert_eq!(reader.budget.used(), used, "{views}");
            }
        }
    }

    // Spec §9.3 e §6 (#827 11.11 R17): the exact name wins, the one equal
    // regardless of case is only the fallback, as in select_sheet.
    #[test]
    fn the_frozen_panes_are_those_of_the_exact_name_first() {
        let frozen = |name: &str, rows: &str| {
            let items = [("VerticalSplitMode", "2"), ("VerticalSplitPosition", rows)];
            table_view(name, &items)
        };
        // One view whose `Tables` has both entries.
        let both = frozen("Dati", "1").replace(
            "</config:config-item-map-named></config:config-item-map-entry>",
            r#"<config:config-item-map-entry config:name="DATI"><config:config-item config:name="VerticalSplitMode" config:type="short">2</config:config-item><config:config-item config:name="VerticalSplitPosition" config:type="int">2</config:config-item></config:config-item-map-entry></config:config-item-map-named></config:config-item-map-entry>"#,
        );
        let tables = r#"<table:table table:name="Dati"/><table:table table:name="DATI"/>"#;
        for (views, sheet, expected) in [
            (both.clone(), "Dati", (1, 0)),
            (both, "DATI", (2, 0)),
            (frozen("dati", "3"), "Dati", (3, 0)),
        ] {
            let source = zip(&[
                ("mimetype", SPREADSHEET),
                ("content.xml", &content("", tables)),
                ("settings.xml", &settings("ooo:view-settings", &views)),
            ]);
            let mut reader = open(source).unwrap();
            reader.select_sheet(sheet).unwrap();
            assert_eq!(reader.frozen_panes().unwrap(), expected, "{sheet}: {views}");
        }
    }

    // Spec §9.3 (#827 11.12d): only `style:print-orientation` of the master
    // page that the style of the Sheet names counts, as in Excel (tried on
    // 2026-12-26); ODF 1.4 Part 3 §16.5, §16.9, §19.501, §20.333.
    #[test]
    fn the_page_orientation_is_that_of_the_named_master_page() {
        use PageOrientation::{Landscape, Portrait};
        let layout = |name: &str, attributes: &str| {
            format!(
                r#"<style:page-layout style:name="{name}"><style:page-layout-properties {attributes}/><style:header-style/></style:page-layout>"#
            )
        };
        let print = |value: &str| format!(r#"style:print-orientation="{value}""#);
        let wide = &layout("p", &print("landscape"));
        let tall = &layout("p", &print("portrait"));
        let master = |name: &str, layout: &str| {
            format!(
                r#"<style:master-page style:name="{name}" style:page-layout-name="{layout}"><style:header/></style:master-page>"#
            )
        };
        let named = &master("m", "p");
        let other = &(layout("q", &print("portrait")) + wide);
        for (layouts, masters, expected) in [
            (wide, named, Some(Landscape)),
            (tall, named, Some(Portrait)),
            (other, named, Some(Landscape)),
            (&layout("p", &print("default")), named, None),
            (&layout("p", &print("Landscape")), named, None),
            (&layout("p", &print(" landscape ")), named, None),
            (
                &layout("p", r#"fo:page-width="29.7cm" fo:page-height="21cm""#),
                named,
                None,
            ),
            (wide, &master("Default", "p"), None),
            (wide, &master("m", "P"), None),
            (
                wide,
                &r#"<style:master-page style:name="m"/>"#.to_owned(),
                None,
            ),
            (wide, &String::new(), None),
            (&String::new(), named, None),
            // The first of a name wins.
            (&(wide.clone() + tall), named, Some(Landscape)),
            (other, &(master("m", "q") + named), Some(Portrait)),
        ] {
            let styles = styles_part("", "").replace(
                "</office:document-styles>",
                &format!(
                    "<office:automatic-styles>{layouts}</office:automatic-styles><office:master-styles>{masters}</office:master-styles></office:document-styles>"
                ),
            );
            let content = content(
                r#"<style:style style:name="a" style:family="table" style:master-page-name="m"/>
                    <style:style style:name="a" style:family="table"/>
                    <style:style style:name="b" style:family="table" style:master-page-name=""/>"#,
                r#"<table:table table:name="A" table:style-name="a"/>
                    <table:table table:name="B" table:style-name="b"/>
                    <table:table table:name="C" table:style-name="Default"/>
                    <table:table table:name="D"/>"#,
            );
            let mut reader = open(zip(&[
                ("mimetype", SPREADSHEET),
                ("styles.xml", &styles),
                ("content.xml", &content),
            ]))
            .unwrap();
            for (index, expected) in [expected, None, None, None].into_iter().enumerate() {
                reader.select_sheet(index).unwrap();
                assert!(reader.next_row().unwrap().is_none());
                let used = reader.budget.used();
                for _ in 0..2 {
                    let found = reader.page_orientation().unwrap();
                    assert_eq!(found, expected, "{index} {layouts} {masters}");
                    assert_eq!(reader.budget.used(), used, "{styles}");
                }
            }
        }
    }

    // Spec §9.3 (user decision in 8.17m): a boolean is trimmed, and one that
    // is not `true` or `false` is not there.
    #[test]
    fn table_booleans_are_trimmed_and_others_are_not_there() {
        let styles = format!(
            "{}{}",
            table_style("hidden", " false "),
            table_style("odd", "0"),
        );
        let tables = r#"<table:table table:name="A" table:style-name="hidden"/>
            <table:table table:name="Sub" table:is-sub-table=" true "/>
            <table:table table:name="B" table:style-name="odd" table:is-sub-table="1"/>"#;
        let mut reader = open(with_content(&styles, tables)).unwrap();
        assert_eq!(
            names(&mut reader),
            [
                ("A".to_owned(), SheetVisibility::Hidden),
                ("B".to_owned(), SheetVisibility::Visible),
            ]
        );
    }

    // ODF 1.4 Part 3 §19.502.2: one name per family; spec §9.3 (user
    // decision in 6.25): of two table styles with one name the first wins.
    #[test]
    fn of_two_table_styles_with_one_name_the_first_wins() {
        let styles = [
            table_style("one", "true"),
            table_style("one", "false"),
            table_style("two", "false"),
            table_style("two", "true"),
        ]
        .concat();
        let tables = r#"<table:table table:name="A" table:style-name="one"/><table:table table:name="B" table:style-name="two"/>"#;
        let mut reader = open(with_content(&styles, tables)).unwrap();
        assert_eq!(
            names(&mut reader),
            [
                ("A".to_owned(), SheetVisibility::Visible),
                ("B".to_owned(), SheetVisibility::Hidden),
            ]
        );
    }

    // ODF 1.4 Part 3 §2.2, §19.677 (table:name is required); spec §6: a
    // Sheet without a name, or with an empty one, is broken when opening,
    // as in xlsx and xls.
    #[test]
    fn broken_content_is_corrupt_when_opening() {
        let cases = [
            with_content("", "<table:table/>"),
            with_content("", r#"<table:table table:name=""/>"#),
            with_content("", r#"<table:table table:name="A">"#),
            zip(&[
                ("mimetype", SPREADSHEET),
                (
                    "content.xml",
                    r#"<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"/>"#,
                ),
            ]),
        ];
        for (case, source) in cases.into_iter().enumerate() {
            let error = open_error(source);
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{case}");
            assert_eq!(error.location().part(), Some("content.xml"), "{case}");
        }
    }

    // Spec §10.1, CONTRIBUTING: the Sheets grow with the file, so they count
    // in the Memory Budget.
    #[test]
    fn the_sheets_count_in_the_memory_budget() {
        let name = "n".repeat(1000);
        let mut tables = String::new();
        for i in 0..2000 {
            let _ = write!(tables, r#"<table:table table:name="{name}{i}"/>"#);
        }
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let error = Reader::open(with_content("", &tables), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("content.xml"));
    }

    // Spec §10: the Sheets that stay with the Reader count their allocated
    // capacity.
    #[test]
    fn the_sheets_count_their_capacity() {
        let mut tables = String::new();
        for i in 0..1_025 {
            let _ = write!(tables, r#"<table:table table:name="s{i}"/>"#);
        }
        let reader = open(with_content("", &tables)).unwrap();
        let names: usize = reader.sheets.iter().map(|sheet| sheet.name().len()).sum();
        let held = reader.sheets.capacity() * size_of::<SheetInfo>()
            + reader.positions.capacity() * size_of::<usize>()
            + names;
        assert!(
            reader.budget.used() >= held,
            "{} < {held}",
            reader.budget.used()
        );
    }

    /// The bytes in use once all rows of the table `body` are read, with the
    /// allocated bytes of the lists of the Sheet.
    fn held_by_sheet(body: &str) -> (usize, [usize; 5]) {
        let styles = r#"<style:style style:name="co1" style:family="table-column"><style:table-column-properties style:column-width="1in"/></style:style><style:style style:name="ce1" style:family="table-cell"><style:text-properties xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" fo:font-weight="bold"/></style:style>"#;
        let tables = format!(r#"<table:table table:name="S">{body}</table:table>"#);
        let mut reader = open(with_content(styles, &tables)).unwrap();
        reader.select_sheet(0).unwrap();
        while reader.next_row().unwrap().is_some() {}
        let capacities = reader.sheet.as_ref().unwrap().capacities();
        (reader.budget.used(), capacities)
    }

    /// Spec §10: the list `list` of the Sheet counts its allocated
    /// capacity: what `many` holds over `one` grows with it.
    fn assert_sheet_list_counted(list: usize, one: &str, many: &str) {
        let (one_used, one_capacities) = held_by_sheet(one);
        let (many_used, many_capacities) = held_by_sheet(many);
        let grown = many_capacities[list] - one_capacities[list];
        assert!(grown > 0);
        assert!(
            many_used - one_used >= grown,
            "{} < {grown}",
            many_used - one_used
        );
    }

    const SPAN: &str =
        r#"<table:table-cell table:number-columns-spanned="1" table:number-rows-spanned="2"/>"#;

    // Spec §10: the column widths count their capacity.
    #[test]
    fn the_column_widths_count_their_capacity() {
        let column = r#"<table:table-column table:style-name="co1"/>"#;
        assert_sheet_list_counted(0, column, &column.repeat(8_193));
    }

    // Spec §10: the column styles count their capacity.
    #[test]
    fn the_column_styles_count_their_capacity() {
        let column = r#"<table:table-column table:default-cell-style-name="ce1"/>"#;
        assert_sheet_list_counted(1, column, &column.repeat(8_193));
    }

    // Spec §10: the spans of a row count their capacity, kept across rows.
    #[test]
    fn the_spans_count_their_capacity() {
        let row = |cells: &str| format!("<table:table-row>{cells}</table:table-row>");
        assert_sheet_list_counted(2, &row(SPAN), &row(&SPAN.repeat(8_193)));
    }

    // Spec §10: the repeated empty Cells waiting in a row count their
    // capacity, kept across rows.
    #[test]
    fn the_pending_cells_count_their_capacity() {
        let pending = r#"<table:table-cell table:style-name="ce1" table:number-columns-repeated="2"/><table:table-cell/>"#;
        let row = |cells: &str| format!("<table:table-row>{cells}</table:table-row>");
        assert_sheet_list_counted(3, &row(pending), &row(&pending.repeat(4_097)));
    }

    // Spec §10: the merged ranges count their capacity.
    #[test]
    fn the_merged_ranges_count_their_capacity() {
        let rows = |repeat: u32| {
            format!(
                r#"<table:table-row table:number-rows-repeated="{repeat}"><table:table-cell table:number-columns-spanned="2"/></table:table-row>"#
            )
        };
        assert_sheet_list_counted(4, &rows(1), &rows(8_193));
    }

    // Spec §10: the attributes of a Cell copied while its text and row are
    // read count in the Memory Budget: the event, the copy and the row
    // value of a 400 KB office:string-value (ODF 1.4 Part 3 §19.383) do
    // not fit in the minimum budget.
    #[test]
    fn the_cell_attributes_count_in_the_memory_budget() {
        let tables = format!(
            r#"<table:table table:name="S"><table:table-row><table:table-cell office:value-type="string" office:string-value="{}"/></table:table-row></table:table>"#,
            "s".repeat(400_000)
        );
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = Reader::open(with_content("", &tables), options).unwrap();
        reader.select_sheet(0).unwrap();
        let error = reader.next_row().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("content.xml"));
    }

    // Spec §6: by index among the Sheets, or by name: exact first, then
    // regardless of case; no such Sheet is a usage error.
    #[test]
    fn sheets_are_selected_by_index_or_name() {
        let tables = r#"<table:table table:name="Data"/><table:table table:name="data"/><table:table table:name="Other"/>"#;
        let mut reader = open(with_content("", tables)).unwrap();
        reader.select_sheet(2).unwrap();
        reader.select_sheet("data").unwrap();
        reader.select_sheet("OTHER").unwrap();
        for error in [
            reader.select_sheet(3).unwrap_err(),
            reader.select_sheet("Missing").unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::Usage);
        }
        reader.select_sheet(0).unwrap();
    }

    /// A `styles.xml` with the font faces `faces` and the common styles
    /// `styles` (ODF 1.4 Part 3 §3.1.3.3).
    fn styles_part(faces: &str, styles: &str) -> String {
        format!(
            r#"<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0"><office:font-face-decls>{faces}</office:font-face-decls><office:styles>{styles}</office:styles></office:document-styles>"#
        )
    }

    fn with_styles(faces: &str, styles: &str) -> Cursor<Vec<u8>> {
        zip(&[
            ("mimetype", SPREADSHEET),
            ("styles.xml", &styles_part(faces, styles)),
            ("content.xml", CONTENT),
        ])
    }

    /// The Style of the cell style `name`.
    fn style_of(reader: &Reader<Cursor<Vec<u8>>>, name: &str) -> crate::Style {
        reader.style(reader.style_id(name)).unwrap().clone()
    }

    // ODF 1.4 Part 3 §16.2, §16.4; spec §5.3, §9.3 (Q4): a common style
    // starts from its parent, also one written after it, and the default
    // style below them all; the default of the Workbook is the default
    // style with "Default", and a Style holds only what differs from it.
    #[test]
    fn common_styles_inherit_from_their_parents() {
        let faces = r#"<style:font-face style:name="Sans" svg:font-family="'Liberation Sans'"/>"#;
        let styles = r#"<style:style style:name="Heading1" style:family="table-cell" style:parent-style-name="Heading"><style:text-properties fo:font-style="italic"/></style:style>
            <style:default-style style:family="table-cell"><style:text-properties style:font-name="Sans" fo:font-size="10pt"/></style:default-style>
            <style:style style:name="Default" style:family="table-cell"><style:text-properties fo:font-size="11pt"/></style:style>
            <style:style style:name="Heading" style:family="table-cell" style:parent-style-name="Default"><style:text-properties fo:font-weight="bold" fo:font-size="12pt"/></style:style>
            <style:style style:name="Plain" style:family="table-cell"><style:table-cell-properties fo:wrap-option="wrap"/></style:style>"#;
        let reader = open(with_styles(faces, styles)).unwrap();
        assert_eq!(style_of(&reader, "Default"), crate::Style::default());
        let mut heading = crate::Style::default();
        heading.font.bold = Some(true);
        heading.font.size = Some(12.0);
        assert_eq!(style_of(&reader, "Heading"), heading);
        heading.font.italic = Some(true);
        assert_eq!(style_of(&reader, "Heading1"), heading);
        // Without a parent, the default style alone: 10 points, not 11.
        let mut plain = crate::Style::default();
        plain.font.size = Some(10.0);
        plain.wrap_text = Some(true);
        assert_eq!(style_of(&reader, "Plain"), plain);
    }

    // Spec §9.3 (user decision in 6.11): the chain of parents stops at a
    // parent that does not exist, as Excel cites "Default" without writing
    // it, or that it has already met; a missing style is the default.
    #[test]
    fn the_chain_stops_at_a_missing_or_repeated_parent() {
        let styles = r#"<style:default-style style:family="table-cell"><style:table-cell-properties fo:wrap-option="wrap"/></style:default-style>
            <style:style style:name="Orphan" style:family="table-cell" style:parent-style-name="Default"><style:text-properties fo:font-weight="bold"/></style:style>
            <style:style style:name="A" style:family="table-cell" style:parent-style-name="B"><style:text-properties fo:font-style="italic"/></style:style>
            <style:style style:name="B" style:family="table-cell" style:parent-style-name="A"><style:text-properties fo:font-style="normal" fo:font-weight="bold"/></style:style>
            <style:style style:name="C" style:family="table-cell" style:parent-style-name="A"><style:text-properties fo:font-size="9pt"/></style:style>"#;
        let reader = open(with_styles("", styles)).unwrap();
        let mut bold = crate::Style::default();
        bold.font.bold = Some(true);
        assert_eq!(style_of(&reader, "Orphan"), bold);
        // A: B, then A over it; B: A, then B over it; C: B, A, then C.
        let mut a = bold.clone();
        a.font.italic = Some(true);
        assert_eq!(style_of(&reader, "A"), a);
        // B: `normal` is the neutral value (spec §5.3, Q12).
        let b = bold;
        assert_eq!(style_of(&reader, "B"), b);
        let mut c = a;
        c.font.size = Some(9.0);
        assert_eq!(style_of(&reader, "C"), c);
        assert_eq!(style_of(&reader, "Missing"), crate::Style::default());
    }

    /// A Style with only the Number Format `format`.
    fn formatted(format: &str) -> crate::Style {
        crate::Style {
            number_format: Some(format.to_owned()),
            ..crate::Style::default()
        }
    }

    // ODF 1.4 Part 3 §19.473.3; spec §5.3.1, §9.3 (user decision in 6.11):
    // the data style of a common style, also one written after it, gives
    // its Number Format, and a style without one inherits it from its
    // parent; a data style that is missing is General, as no data style.
    #[test]
    fn common_styles_have_the_number_format_of_their_data_style() {
        let styles = r#"<style:style style:name="Default" style:family="table-cell" style:data-style-name="N2"/>
            <style:style style:name="Percent" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="P0"/>
            <style:style style:name="Child" style:family="table-cell" style:parent-style-name="Percent"/>
            <style:style style:name="Inherits" style:family="table-cell" style:parent-style-name="Default"/>
            <style:style style:name="Missing" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="Nope"/>
            <style:style style:name="Orphan" style:family="table-cell"/>
            <number:number-style style:name="N2"><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"/></number:number-style>
            <number:percentage-style style:name="P0"><number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1"/><number:text>%</number:text></number:percentage-style>"#;
        let reader = open(with_styles("", styles)).unwrap();
        assert_eq!(style_of(&reader, "Default"), crate::Style::default());
        assert_eq!(style_of(&reader, "Percent"), formatted("0%"));
        assert_eq!(style_of(&reader, "Child"), formatted("0%"));
        assert_eq!(style_of(&reader, "Inherits"), crate::Style::default());
        assert_eq!(style_of(&reader, "Missing"), formatted("General"));
        assert_eq!(style_of(&reader, "Orphan"), formatted("General"));
    }

    /// A package with the common styles `common` and a `content.xml` with
    /// the font faces `faces` and the automatic styles `automatic`.
    fn with_automatic(common: &str, faces: &str, automatic: &str) -> Cursor<Vec<u8>> {
        let content = format!(
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:font-face-decls>{faces}</office:font-face-decls><office:automatic-styles>{automatic}</office:automatic-styles><office:body><office:spreadsheet><table:table table:name="S"/></office:spreadsheet></office:body></office:document-content>"#
        );
        zip(&[
            ("mimetype", SPREADSHEET),
            ("styles.xml", &styles_part("", common)),
            ("content.xml", &content),
        ])
    }

    // ODF 1.4 Part 3 §3.15.3, §16.2, §19.510; spec §9.3 (Q4): an automatic
    // style of `content.xml` starts from its common parent, with the font
    // faces and the data styles of `content.xml` too, also written after
    // it; it wins over a common style with its name, as a reference looks
    // in its own file first (§16.1).
    #[test]
    fn automatic_styles_start_from_their_common_parent() {
        let common = r#"<style:default-style style:family="table-cell"><style:text-properties fo:font-size="10pt"/></style:default-style>
            <style:style style:name="Default" style:family="table-cell" style:data-style-name="N2"><style:text-properties fo:font-size="11pt"/></style:style>
            <style:style style:name="Shared" style:family="table-cell"><style:text-properties fo:font-style="italic"/></style:style>
            <number:number-style style:name="N2"><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"/></number:number-style>"#;
        let faces = r#"<style:font-face style:name="Mono" svg:font-family="'DejaVu Sans Mono'"/>"#;
        let automatic = r#"<style:style style:name="ce1" style:family="table-cell" style:parent-style-name="Default"><style:text-properties fo:font-weight="bold"/></style:style>
            <style:style style:name="ce2" style:family="table-cell" style:parent-style-name="Default" style:data-style-name="P1"/>
            <style:style style:name="ce3" style:family="table-cell"><style:text-properties style:font-name="Mono"/></style:style>
            <style:style style:name="ce4" style:family="table-cell" style:parent-style-name="Missing"/>
            <style:style style:name="Shared" style:family="table-cell" style:parent-style-name="Default"/>
            <style:style style:name="co1" style:family="table-column"/>
            <number:percentage-style style:name="P1"><number:number number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="1"/><number:text>%</number:text></number:percentage-style>"#;
        let reader = open(with_automatic(common, faces, automatic)).unwrap();
        let mut bold = crate::Style::default();
        bold.font.bold = Some(true);
        assert_eq!(style_of(&reader, "ce1"), bold);
        assert_eq!(style_of(&reader, "ce2"), formatted("0.0%"));
        // Without a parent: the default style, General, 10 points.
        let mut mono = formatted("General");
        mono.font.name = Some("DejaVu Sans Mono".to_owned());
        mono.font.size = Some(10.0);
        assert_eq!(style_of(&reader, "ce3"), mono);
        let mut orphan = formatted("General");
        orphan.font.size = Some(10.0);
        assert_eq!(style_of(&reader, "ce4"), orphan);
        assert_eq!(style_of(&reader, "Shared"), crate::Style::default());
        assert_eq!(style_of(&reader, "co1"), crate::Style::default());
    }

    // ODF 1.4 Part 3 §16.1; spec §9.3 (user decision in 8.17i): for the
    // automatic styles a font face of `content.xml` wins over one of
    // `styles.xml` with its name, and within a part the first wins; the
    // common styles keep the one of `styles.xml`.
    #[test]
    fn a_font_face_of_content_wins_for_the_automatic_styles() {
        let faces = r#"<style:font-face style:name="F" svg:font-family="Arial"/>"#;
        let common = r#"<style:style style:name="Common" style:family="table-cell"><style:text-properties style:font-name="F"/></style:style>"#;
        let content = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"><office:font-face-decls><style:font-face style:name="F" svg:font-family="Courier"/><style:font-face style:name="F" svg:font-family="Times"/></office:font-face-decls><office:automatic-styles><style:style style:name="ce1" style:family="table-cell"><style:text-properties style:font-name="F"/></style:style></office:automatic-styles><office:body><office:spreadsheet><table:table table:name="S"/></office:spreadsheet></office:body></office:document-content>"#;
        let reader = open(zip(&[
            ("mimetype", SPREADSHEET),
            ("styles.xml", &styles_part(faces, common)),
            ("content.xml", content),
        ]))
        .unwrap();
        let font = |name| style_of(&reader, name).font.name;
        assert_eq!(font("ce1").as_deref(), Some("Courier"));
        assert_eq!(font("Common").as_deref(), Some("Arial"));
    }

    // ODF 1.4 Part 3 §16.2, §16.4; spec §5.3, §9.3 (Q4): the common
    // styles of LibreOffice: "Heading 1" over "Heading" over
    // "Default", whose font is the default of the Workbook; the neutral
    // values "Heading" writes are absent (Q12).
    #[test]
    fn libreoffice_common_styles_inherit() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/files/libreoffice/styles.ods"
        );
        let file = std::fs::File::open(path).unwrap();
        let reader = Reader::open(file, ReadOptions::default()).unwrap();
        let style = reader.style(reader.style_id("Heading_20_1")).unwrap();
        let mut expected = crate::Style::default();
        expected.font.bold = Some(true);
        expected.font.size = Some(18.0);
        assert_eq!(*style, expected);
        assert_eq!(
            *reader.style(reader.style_id("Default")).unwrap(),
            crate::Style::default()
        );
    }

    // ODF 1.4 Part 3 §3.1.3.3: `styles.xml` that is not well formed, or
    // with another root, is broken; without it the package reads.
    #[test]
    fn broken_styles_are_corrupt_when_opening() {
        for broken in [
            "<office:document-styles",
            r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"/>"#,
            &styles_part(
                "",
                r#"<style:style style:name="A" style:family="table-cell"><style:text-properties x:y="1"/></style:style>"#,
            ),
        ] {
            let error = open_error(zip(&[
                ("mimetype", SPREADSHEET),
                ("styles.xml", broken),
                ("content.xml", CONTENT),
            ]));
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{broken}");
            assert_eq!(error.location().part(), Some("styles.xml"), "{broken}");
        }
        let reader = open(package(SPREADSHEET)).unwrap();
        assert_eq!(style_of(&reader, "Default"), crate::Style::default());
    }

    // Spec §10.1, CONTRIBUTING: the styles grow with the file, so they count
    // in the Memory Budget.
    #[test]
    fn the_styles_count_in_the_memory_budget() {
        let mut styles = String::new();
        for i in 0..2000 {
            let _ = write!(
                styles,
                r#"<style:style style:name="s{i}" style:family="table-cell"><style:text-properties style:font-name="{}"/></style:style>"#,
                "f".repeat(500)
            );
        }
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let error = Reader::open(with_styles("", &styles), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("styles.xml"));
        let mut automatic = String::new();
        for i in 0..5000 {
            let _ = write!(
                automatic,
                r#"<style:style style:name="ce{i}" style:family="table-cell"/>"#
            );
        }
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let error = Reader::open(with_automatic("", "", &automatic), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("content.xml"));
    }

    // Spec §9.3, §10: the Styles that stay with the Reader count their
    // allocated capacity.
    #[test]
    fn the_cell_styles_count_their_capacity() {
        let mut styles = String::new();
        for i in 0..2_048 {
            let _ = write!(
                styles,
                r#"<style:style style:name="s{i}" style:family="table-cell"/>"#
            );
        }
        let reader = open(with_styles("", &styles)).unwrap();
        let held = reader.styles.capacity() * size_of::<crate::Style>();
        assert!(
            reader.budget.used() >= held,
            "{} < {held}",
            reader.budget.used()
        );
    }

    // Spec §9.3, §10: the automatic styles count their allocated capacity
    // while the package opens: 2.200 fit at a fixed estimate each, not with
    // the capacity doubled.
    #[test]
    fn the_automatic_styles_count_their_capacity() {
        let mut automatic = String::new();
        for i in 0..2_200 {
            let _ = write!(
                automatic,
                r#"<style:style style:name="c{i}" style:family="table-cell"/>"#
            );
        }
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let error = Reader::open(with_automatic("", "", &automatic), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("content.xml"));
    }

    // Spec §9.3, §10: the elements of properties of a common style count
    // their allocated capacity: 8.000 fit at a fixed estimate each, not with
    // the capacity doubled.
    #[test]
    fn the_style_elements_count_their_capacity() {
        let styles = format!(
            r#"<style:style style:name="s" style:family="table-cell">{}</style:style>"#,
            "<style:text-properties/>".repeat(8_000)
        );
        let options = ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let error = Reader::open(with_styles("", &styles), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("styles.xml"));
    }

    // The automatic styles of Excel (spec §9.3): each over "Default", which
    // Excel writes with its font, so a Style holds only what the cell
    // changes, through the public facade.
    #[test]
    fn excel_automatic_styles_hold_what_differs() {
        let file = crate::reader::fixture("styles.ods");
        let reader = Reader::open(file, ReadOptions::default()).unwrap();
        let style = |name| reader.style(reader.style_id(name)).unwrap();
        let mut expected = crate::Style::default();
        expected.font.name = Some("Arial".to_owned());
        expected.font.size = Some(14.0);
        assert_eq!(*style("ce2"), expected);
        let mut expected = crate::Style::default();
        expected.font.bold = Some(true);
        assert_eq!(*style("ce3"), expected);
        let expected = crate::Style {
            fill: Some(crate::Color::rgb(0xFF, 0xC0, 0x00)),
            ..crate::Style::default()
        };
        assert_eq!(*style("ce9"), expected);
        assert_eq!(*style("ce1"), crate::Style::default());
    }
}
