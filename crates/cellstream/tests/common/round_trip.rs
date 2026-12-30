//! The round trip of spec §12: a Workbook written by cellstream reads back
//! alike, once `normalize_for` has applied to what was written the losses
//! the spec declares. The model, the writing, the reading and the
//! comparison, shared by the round trips of each File Format; the
//! generator of the Workbooks the writers accept in `generate`, the
//! serials in `serial`, what belongs to one File Format alone in its own
//! module.

#[path = "round_trip/csv.rs"]
mod csv;
#[path = "round_trip/generate.rs"]
mod generate;
#[path = "round_trip/ods.rs"]
mod ods;
#[path = "round_trip/serial.rs"]
mod serial;
#[path = "round_trip/xls.rs"]
mod xls;
#[path = "round_trip/xlsx.rs"]
mod xlsx;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::Cursor;

use cellstream::{
    ArrayKind, CellInput, CellRange, CsvOptions, Date, DateTime, DocumentProperties, Duration,
    EditOptions, Editor, ErrorKind, ErrorValue, Font, Format, HAlign, PageOrientation, ReadOptions,
    Reader, RichText, SaveOptions, Script, SheetOptions, SheetVisibility, Style, TextRun,
    Underline, VAlign, Value, WriteOptions, Writer,
};
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

pub(crate) use generate::{pair, workbook};
use serial::{
    date, date_time_serial, duration_serial, gaps, kind_of, micros_of_date_time, retyped,
};

/// A [`Value`] that owns its text.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Owned {
    Empty,
    String(String),
    Number(f64),
    Bool(bool),
    Error(ErrorValue),
    Date(Date),
    DateTime(DateTime),
    Duration(Duration),
}

impl Owned {
    fn from_value(value: &Value<'_>) -> Result<Self, String> {
        Ok(match value {
            Value::Empty => Self::Empty,
            Value::String(text) => Self::String((*text).to_owned()),
            Value::Number(number) => Self::Number(*number),
            Value::Bool(bool) => Self::Bool(*bool),
            Value::Error(error) => Self::Error(error.clone()),
            Value::Date(date) => Self::Date(*date),
            Value::DateTime(date_time) => Self::DateTime(*date_time),
            Value::Duration(duration) => Self::Duration(*duration),
            other => return Err(format!("a Value the round trip does not know: {other:?}")),
        })
    }

    fn as_value(&self) -> Value<'_> {
        match self {
            Self::Empty => Value::Empty,
            Self::String(text) => Value::String(text),
            Self::Number(number) => Value::Number(*number),
            Self::Bool(bool) => Value::Bool(*bool),
            Self::Error(error) => Value::Error(error.clone()),
            Self::Date(date) => Value::Date(*date),
            Self::DateTime(date_time) => Value::DateTime(*date_time),
            Self::Duration(duration) => Value::Duration(*duration),
        }
    }
}

/// A Cell: its Value and its Style. Written, the Cell's own Style, if any;
/// read, the Style the Reader gives, compared by value (spec §12).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cell {
    pub(crate) value: Owned,
    /// The runs of a String (§5.1), whose text is `value`.
    pub(crate) rich_text: Option<RichText>,
    pub(crate) style: Option<Style>,
    pub(crate) formula: Option<Formula>,
}

/// The text of a Formula and the text it reads back with, which the
/// generator builds with it (§5.2); read, the two are the same.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Formula {
    pub(crate) text: String,
    pub(crate) canonical: String,
    /// The kind and the range of an array Formula; read, the range is there.
    pub(crate) array: Option<(ArrayKind, Option<CellRange>)>,
}

/// A Sheet: its name, its Cells by row and column, its column widths in
/// characters, its merged ranges and, written, the Styles of `add_row` by
/// row.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Sheet {
    pub(crate) name: String,
    pub(crate) visibility: SheetVisibility,
    pub(crate) cells: BTreeMap<(u32, u16), Cell>,
    pub(crate) row_styles: BTreeMap<u32, Style>,
    /// Read, without the columns as wide as `default_width`: in ods they
    /// have a width too (§9.3).
    pub(crate) widths: BTreeMap<u16, f64>,
    pub(crate) default_width: Option<f64>,
    pub(crate) merges: Vec<CellRange>,
    /// The frozen rows and columns.
    pub(crate) frozen_panes: (u32, u16),
    pub(crate) page_orientation: Option<PageOrientation>,
}

impl Sheet {
    fn new(name: String) -> Self {
        Self {
            name,
            visibility: SheetVisibility::Visible,
            cells: BTreeMap::new(),
            row_styles: BTreeMap::new(),
            widths: BTreeMap::new(),
            default_width: None,
            merges: Vec::new(),
            frozen_panes: (0, 0),
            page_orientation: None,
        }
    }
}

/// What the round trip writes and reads of a Workbook.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Workbook {
    pub(crate) sheets: Vec<Sheet>,
    /// The index of the active Sheet; written, `None` for the default one.
    pub(crate) active: Option<usize>,
    pub(crate) properties: DocumentProperties,
    /// Written, the Normal font of the options, if any; a Reader gives none.
    pub(crate) normal_font: Option<(&'static str, f64)>,
}

/// Writes `workbook` in `format`, reads it back and compares what it reads
/// with `normalize_for(format, workbook)`.
pub(crate) fn check(format: Format, workbook: &Workbook) -> Result<(), TestCaseError> {
    let bytes = write(format, workbook).map_err(|error| fail("write", &error))?;
    let read =
        read(format, bytes).map_err(|error| TestCaseError::fail(format!("read: {error}")))?;
    let formats = [format];
    let comparable = |read| without_run_colors(workbook, &formats, read);
    same(
        &comparable(&normalize_for(format, workbook)),
        &comparable(&read),
        &formats,
    )
}

/// Gives the current Sheet of `editor`, and `sheet`, the widths of `source`,
/// and its first column with a width of its own the default one.
fn edit_widths(
    editor: &mut Editor<Cursor<Vec<u8>>>,
    sheet: &mut Sheet,
    source: &Sheet,
    font: Option<(&str, f64)>,
) -> cellstream::Result<()> {
    let back = sheet.widths.keys().next().copied();
    let back = back.filter(|column| !source.widths.contains_key(column));
    let widths = source.widths.iter().map(|(&at, &width)| (at, Some(width)));
    let widths: Vec<_> = widths.chain(back.map(|column| (column, None))).collect();
    editor.set_column_widths(&widths)?;
    // In ods a column of the file as wide as its default, the usual one if it
    // has none, follows the new one (§9.6).
    if source.default_width.is_some() {
        let old = sheet.default_width.unwrap_or_else(|| usual_width(font));
        sheet
            .widths
            .retain(|_, &mut width| Some(width) != Some(old));
    }
    sheet.widths.extend(&source.widths);
    sheet.widths.retain(|&column, _| Some(column) != back);
    if source.default_width.is_some() {
        editor.set_default_column_width(source.default_width)?;
        sheet.default_width = source.default_width;
    }
    Ok(())
}

/// The standard default width with the Normal font `font`, in characters.
fn usual_width(font: Option<(&str, f64)>) -> f64 {
    if font == Some(("Verdana", 10.0)) {
        characters(72, 8.0)
    } else {
        characters(64, 7.0)
    }
}

/// Gives every column of `sheet` its width, keeping those that are not the
/// usual one with the Normal font `font`, and no default one.
fn flatten(sheet: &mut Sheet, font: Option<(&str, f64)>) {
    let usual = usual_width(font);
    let default = sheet.default_width.take().unwrap_or(usual);
    for column in 0..16_384 {
        sheet.widths.entry(column).or_insert(default);
    }
    sheet
        .widths
        .retain(|_, &mut width| Some(width) != Some(usual));
}

/// Takes from `read`, of the Normal font `font`, the widths as wide as the
/// usual default: one that no change touches stays in the file, also under a
/// new default of that width, and `normalize_for` drops it.
fn drop_default_widths(read: &mut Workbook, font: Option<(&str, f64)>) {
    let usual = usual_width(font);
    for sheet in &mut read.sheets {
        let default = Some(sheet.default_width.unwrap_or(usual));
        sheet.widths.retain(|_, width| Some(*width) != default);
    }
}

/// Splits the first merge of the current Sheet of `editor`, and of `sheet`, and
/// makes those of `source` that touch no other merge nor an array, emptying the
/// Cells that they cover; says whether there were any.
fn edit_merges(
    editor: &mut Editor<Cursor<Vec<u8>>>,
    sheet: &mut Sheet,
    source: &Sheet,
) -> cellstream::Result<bool> {
    if !sheet.merges.is_empty() {
        editor.unmerge_cells(sheet.merges.remove(0))?;
    }
    let arrays = array_cells(sheet);
    let mut emptied = false;
    for &range in &source.merges {
        let taken: BTreeSet<_> = sheet.merges.iter().copied().flat_map(positions).collect();
        if positions(range).any(|at| arrays.contains(&at) || taken.contains(&at)) {
            continue;
        }
        editor.merge_cells(range)?;
        sheet.merges.push(range);
        for at in positions(range).skip(1) {
            if let Some(cell) = sheet.cells.get_mut(&at) {
                editor.set_cell(at.0, at.1, CellInput::new(Value::Empty))?;
                emptied = true;
                cell.value = Owned::Empty;
                cell.rich_text = None;
                cell.formula = None;
            }
        }
    }
    Ok(emptied)
}

/// Adds a Sheet like `source` with `editor`, active or not, with its Values
/// and merges but no Formula and no Style, and returns what it holds.
fn add_sheet(
    editor: &mut Editor<Cursor<Vec<u8>>>,
    source: &Sheet,
    active: bool,
) -> cellstream::Result<Sheet> {
    let mut sheet = Sheet {
        name: "Added by the Editor".into(),
        cells: BTreeMap::new(),
        row_styles: BTreeMap::new(),
        merges: Vec::new(),
        ..source.clone()
    };
    let widths: Vec<_> = sheet.widths.iter().map(|(&c, &w)| (c, w)).collect();
    editor.add_sheet(&sheet.name, options_of(&sheet, &widths).active(active))?;
    for (&at, cell) in &source.cells {
        let input = match &cell.rich_text {
            Some(rich_text) => CellInput::new(rich_text),
            None => CellInput::new(cell.value.as_value()),
        };
        editor.set_cell(at.0, at.1, input)?;
        let cell = Cell {
            style: None,
            formula: None,
            ..cell.clone()
        };
        sheet.cells.insert(at, cell);
    }
    edit_merges(editor, &mut sheet, source)?;
    Ok(sheet)
}

/// The options of `sheet`, whose column widths are `widths`.
fn options_of<'a>(sheet: &Sheet, widths: &'a [(u16, f64)]) -> SheetOptions<'a> {
    let mut options = SheetOptions::from(widths)
        .visibility(sheet.visibility)
        .frozen_panes(sheet.frozen_panes.0, sheet.frozen_panes.1);
    if let Some(width) = sheet.default_width {
        options = options.default_column_width(width);
    }
    if let Some(orientation) = sheet.page_orientation {
        options = options.page_orientation(orientation);
    }
    options
}

/// Gives the Cells of `sheet`, the current one of `editor`, the Values of
/// `source`, and returns the Cells that took one.
fn edit_cells(
    editor: &mut Editor<Cursor<Vec<u8>>>,
    sheet: &mut Sheet,
    source: &Sheet,
) -> cellstream::Result<HashSet<(u32, u16)>> {
    // A covered Cell and one of an array are refused or empty the others.
    let mut fixed = array_cells(sheet);
    let covered = sheet
        .merges
        .iter()
        .flat_map(|&range| positions(range).skip(1));
    fixed.extend(covered);
    let mut new = HashSet::new();
    // The Cells of the file take the first Values, the new ones the rest.
    let targets: Vec<_> = sheet.cells.keys().chain(source.cells.keys()).collect();
    let targets: Vec<(u32, u16)> = targets.into_iter().copied().collect();
    for (&to, from) in targets.iter().zip(source.cells.values()) {
        if fixed.contains(&to) {
            continue;
        }
        let style = sheet.cells.get(&to).and_then(|cell| cell.style.as_ref());
        // The Editor replaces a Number Format that does not show a date,
        // the Writer keeps the one it is given (D8).
        let is_date = matches!(
            from.value,
            Owned::Date(_) | Owned::DateTime(_) | Owned::Duration(_)
        );
        if is_date && style.is_some_and(|style| style.number_format.is_some()) {
            continue;
        }
        let input = match &from.rich_text {
            Some(rich_text) => CellInput::new(rich_text),
            None => CellInput::new(from.value.as_value()),
        };
        editor.set_cell(to.0, to.1, input)?;
        new.insert(to);
        let cell = sheet.cells.entry(to).or_insert(Cell {
            value: Owned::Empty,
            rich_text: None,
            style: None,
            formula: None,
        });
        cell.value = from.value.clone();
        cell.rich_text.clone_from(&from.rich_text);
        cell.formula = None;
    }
    Ok(new)
}

/// Renames the first Sheet of `workbook`, written in `format`, and then back,
/// each time with an Editor: the names are the same, and every Formula cites
/// the same Sheets, with the apostrophes and the case that the name asks for.
pub(crate) fn check_renamed(format: Format, workbook: &Workbook) -> Result<(), TestCaseError> {
    let bytes = write(format, workbook).map_err(|error| fail("write", &error))?;
    let rename = |bytes: Vec<u8>, name: &str| {
        let mut editor = Editor::open(Cursor::new(bytes), EditOptions::default())?;
        editor.rename_sheet(0, name)?;
        editor.save(Vec::new(), SaveOptions::default())
    };
    let old = workbook.sheets.first().map_or("", |sheet| &sheet.name);
    let saved = rename(bytes.clone(), "Renamed & 'new'!1").map_err(|error| fail("new", &error))?;
    let back = rename(saved.clone(), old).map_err(|error| fail("back", &error))?;
    let cited = |bytes: Vec<u8>| {
        let read = read(format, bytes).map_err(TestCaseError::fail)?;
        let sheets = read.sheets.into_iter();
        let sheets = sheets.map(|sheet| {
            let formulas = sheet.cells.into_iter().filter_map(|(at, cell)| {
                let text = cell.formula?.text.replace('\'', "").to_lowercase();
                Some((at, text))
            });
            (sheet.name, formulas.collect::<Vec<_>>())
        });
        Ok::<_, TestCaseError>(sheets.collect::<Vec<_>>())
    };
    let new = cited(saved)?;
    prop_assert_eq!(
        new.first().map(|sheet| &*sheet.0),
        Some("Renamed & 'new'!1")
    );
    prop_assert_eq!(cited(back)?, cited(bytes)?);
    Ok(())
}

/// Removes the first Sheet of `workbook`, written in `format`, with an Editor:
/// the others read back as they were, without any Cached Result, unless a
/// Formula of theirs cites it (§9.6).
pub(crate) fn check_removed(format: Format, workbook: &Workbook) -> Result<(), TestCaseError> {
    let bytes = write(format, workbook).map_err(|error| fail("write", &error))?;
    let mut expected = read(format, bytes.clone()).map_err(TestCaseError::fail)?;
    let gone = expected.sheets.remove(0);
    let visible = |sheet: &Sheet| sheet.visibility == SheetVisibility::Visible;
    let first_visible = expected.sheets.iter().position(visible);
    let mut editor = Editor::open(Cursor::new(bytes), EditOptions::default())
        .map_err(|error| fail("open", &error))?;
    if let Err(error) = editor.remove_sheet(0) {
        prop_assert_eq!(error.kind(), ErrorKind::Usage, "{}", error);
        prop_assert_eq!(first_visible, None);
        return Ok(());
    }
    let name = gone.name.to_lowercase();
    let mentions = |cell: &Cell| {
        let text = cell.formula.as_ref().map(|formula| &formula.text);
        text.is_some_and(|text| text.replace("''", "'").to_lowercase().contains(&name))
    };
    let saved = match editor.save(Vec::new(), SaveOptions::default()) {
        Ok(saved) => saved,
        Err(error) => {
            prop_assert_eq!(error.kind(), ErrorKind::EditRefused, "{}", error);
            let mut cells = expected
                .sheets
                .iter()
                .flat_map(|sheet| sheet.cells.values());
            prop_assert!(cells.any(mentions), "{}", error);
            return Ok(());
        }
    };
    expected.active = match expected.active {
        Some(0) => first_visible,
        active => active.map(|active| active - 1),
    };
    expected.sheets.iter_mut().for_each(drop_cached_results);
    let read = read(format, saved).map_err(TestCaseError::fail)?;
    for (expected, read) in expected.sheets.iter_mut().zip(&read.sheets) {
        // Nothing is left of a Cell of an array that had only its result.
        expected.cells.retain(|_, cell| {
            let styled = cell.style != Some(Style::default());
            cell.formula.is_some() || styled || cell.value != Owned::Empty
        });
        // A range of Sheets that started or ended at it is shorter.
        for (at, cell) in expected.cells.iter_mut().filter(|(_, cell)| mentions(cell)) {
            let read = read.cells.get(at).and_then(|cell| cell.formula.as_ref());
            if let (Some(formula), Some(read)) = (&mut cell.formula, read) {
                formula.text.clone_from(&read.text);
                formula.canonical.clone_from(&read.canonical);
            }
        }
    }
    let formats = [format];
    let comparable = |read| without_run_colors(workbook, &formats, read);
    same(&comparable(&expected), &comparable(&read), &formats)
}

/// Writes `workbook` in `format`, changes its Cells and those of `edits` with
/// an Editor, taking the Values of `edits`, but in xls its column widths and
/// merges, and in xlsx its last Sheet as a new one, and reads it back: the same as
/// `workbook` with those, without any Cached Result but in xls (§9.6).
pub(crate) fn check_edited(
    format: Format,
    workbook: &Workbook,
    edits: &Workbook,
) -> Result<(), TestCaseError> {
    let bytes = write(format, workbook).map_err(|error| fail("write", &error))?;
    // What the file holds: its Cells have the default Number Formats of the
    // dates, which a new Value keeps.
    let mut expected = read(format, bytes.clone())
        .map_err(|error| TestCaseError::fail(format!("read: {error}")))?;
    expected.normal_font = workbook.normal_font;
    let mut editor = Editor::open(Cursor::new(bytes), EditOptions::default())
        .map_err(|error| fail("open", &error))?;
    // The Sheets with a column of its own past the middle of the grid, which
    // can leave an ods without a default width (§9.3).
    let mut far: Vec<bool> = expected
        .sheets
        .iter()
        .enumerate()
        .map(|(at, sheet)| {
            let given = edits.sheets.get(at).map(|sheet| &sheet.widths);
            let widths = [Some(&sheet.widths), given].into_iter().flatten();
            widths.flat_map(BTreeMap::keys).any(|&column| column > 8190)
        })
        .collect();
    let edited = expected.sheets.iter_mut().zip(&edits.sheets);
    let mut changed = false;
    // The Cells that a change gives a Value, of each Sheet.
    let mut new = vec![HashSet::new(); edits.sheets.len()];
    for (at, (sheet, source)) in edited.enumerate() {
        editor
            .select_sheet(at)
            .map_err(|error| fail("select", &error))?;
        // xls does not change them yet (#889 12.8q).
        if format != Format::Xls {
            changed |=
                edit_merges(&mut editor, sheet, source).map_err(|error| fail("merges", &error))?;
        }
        let cells =
            edit_cells(&mut editor, sheet, source).map_err(|error| fail("set_cell", &error))?;
        changed |= !cells.is_empty();
        if let Some(new) = new.get_mut(at) {
            *new = cells;
        }
        // xls does not change them yet (#889 12.8p).
        if format != Format::Xls {
            edit_widths(&mut editor, sheet, source, workbook.normal_font)
                .map_err(|error| fail("widths", &error))?;
        }
    }
    // xls does not add them yet (#889 12.8s).
    if format != Format::Xls
        && let Some(source) = edits.sheets.last()
    {
        let visible = source.visibility == SheetVisibility::Visible;
        let active = visible && edits.active == Some(edits.sheets.len() - 1);
        let sheet =
            add_sheet(&mut editor, source, active).map_err(|error| fail("add_sheet", &error))?;
        new.resize(expected.sheets.len(), HashSet::new());
        new.push(sheet.cells.keys().copied().collect());
        far.resize(expected.sheets.len(), false);
        far.push(sheet.widths.keys().any(|&column| column > 8190));
        if active {
            expected.active = Some(expected.sheets.len());
        }
        expected.sheets.push(sheet);
        changed = true;
    }
    let saved = editor
        .save(Vec::new(), SaveOptions::default())
        .map_err(|error| fail("save", &error))?;
    // With no change at all, the Cached Results stay, and in xls always.
    if changed && format != Format::Xls {
        expected.sheets.iter_mut().for_each(drop_cached_results);
    }
    let read =
        read(format, saved).map_err(|error| TestCaseError::fail(format!("read: {error}")))?;
    let formats = [format];
    let comparable = |read| without_run_colors(workbook, &formats, read);
    let mut wanted = normalize_for(format, &expected);
    // What no change touches is as it was read from the file: in ods
    // normalizing it again is not the same.
    for (at, (wanted, sheet)) in wanted.sheets.iter_mut().zip(&expected.sheets).enumerate() {
        if format == Format::Xls {
            wanted.widths.clone_from(&sheet.widths);
            wanted.default_width = sheet.default_width;
        }
        for (to, cell) in &mut wanted.cells {
            let kept = new.get(at).is_none_or(|new| !new.contains(to));
            if let Some(read) = sheet.cells.get(to).filter(|_| kept) {
                cell.clone_from(read);
            }
        }
    }
    let (mut wanted, mut read) = (comparable(&wanted), comparable(&read));
    if format != Format::Xls {
        drop_default_widths(&mut read, workbook.normal_font);
    }
    // A default width that ods cannot keep leaves every column with one of its
    // own: those Sheets are compared column by column.
    if format == Format::Ods {
        let sheets = wanted.sheets.iter_mut().zip(&mut read.sheets);
        for ((wanted, read), far) in sheets.zip(far) {
            if far {
                flatten(wanted, workbook.normal_font);
                flatten(read, workbook.normal_font);
            }
        }
    }
    // The palette of an xls never changes: a new run has its nearest colour
    // (§9.6, D24).
    if format == Format::Xls {
        for side in [&mut wanted, &mut read] {
            for (sheet, new) in side.sheets.iter_mut().zip(&new) {
                let new = sheet.cells.iter_mut().filter(|(at, _)| new.contains(at));
                new.for_each(|(_, cell)| drop_run_colors(cell));
            }
        }
    }
    same(&wanted, &read, &formats)
}

/// Whether `format` writes the dates and the Durations as serials (§5.1),
/// which round trip at their precision; ods writes them as text (§9.3), but
/// for the negative Durations ([`is_serial`]).
fn serials(format: Format) -> bool {
    matches!(format, Format::Xlsx | Format::Xls)
}

/// Whether `format` writes `value`, a date or a Duration, as a serial.
fn is_serial(format: Format, value: &Owned) -> bool {
    let negative = matches!(value, Owned::Duration(duration) if duration.as_micros() < 0);
    serials(format) || (format == Format::Ods && negative)
}

/// The cross-format pair of the matrix of spec §12: writes `workbook` in
/// `from`, reads it back, writes what it read in `to` and reads that back;
/// what it reads is `workbook` with the losses of `from`, then those of
/// `to`.
pub(crate) fn check_cross(
    from: Format,
    to: Format,
    workbook: &Workbook,
) -> Result<(), TestCaseError> {
    let bytes = write(from, workbook).map_err(|error| fail("write", &error))?;
    let first = read(from, bytes).map_err(|error| TestCaseError::fail(format!("read: {error}")))?;
    let bytes = write(to, &first).map_err(|error| fail("write again", &error))?;
    let second =
        read(to, bytes).map_err(|error| TestCaseError::fail(format!("read again: {error}")))?;
    let formats = [from, to];
    let comparable = |read| without_run_colors(workbook, &formats, read);
    same(
        &comparable(&normalize_for(to, &normalize_for(from, workbook))),
        &comparable(&second),
        &formats,
    )
}

fn fail(step: &str, error: &cellstream::Error) -> TestCaseError {
    TestCaseError::fail(format!("{step}: {error}"))
}

fn write(format: Format, workbook: &Workbook) -> cellstream::Result<Vec<u8>> {
    let mut options = WriteOptions::default().properties(workbook.properties.clone());
    if let Some((name, size)) = workbook.normal_font {
        options = options.normal_font(name, size);
    }
    let mut writer = Writer::create(Vec::new(), format, options)?;
    for (at, sheet) in workbook.sheets.iter().enumerate() {
        let widths: Vec<(u16, f64)> = sheet.widths.iter().map(|(&c, &w)| (c, w)).collect();
        let options = options_of(sheet, &widths).active(workbook.active == Some(at));
        writer.start_sheet(&sheet.name, options)?;
        for &range in &sheet.merges {
            writer.merge_cells(range)?;
        }
        let mut rows: BTreeMap<u32, Vec<(u16, CellInput<'_>)>> = BTreeMap::new();
        for (&(row, column), cell) in &sheet.cells {
            let mut input = match &cell.rich_text {
                Some(rich_text) => CellInput::new(rich_text),
                None => CellInput::new(cell.value.as_value()),
            };
            if let Some(formula) = &cell.formula {
                input = input.with_formula(&formula.text);
                if let Some((kind, range)) = formula.array {
                    input = input.with_array_kind(kind);
                    input.array_range = range;
                }
            }
            if let Some(style) = &cell.style {
                input = input.with_style(writer.add_style(style.clone())?);
            }
            rows.entry(row).or_default().push((column, input));
        }
        for (row, cells) in rows {
            let row_style = match sheet.row_styles.get(&row) {
                Some(style) => Some(writer.add_style(style.clone())?),
                None => None,
            };
            writer.add_row(row, cells, row_style)?;
        }
    }
    writer.finish()
}

/// Reads the Workbook in `bytes`, written in `format`: the csv with Type
/// Inference (§9.4), the others by their content.
fn read(format: Format, bytes: Vec<u8>) -> Result<Workbook, String> {
    let text = |error: cellstream::Error| error.to_string();
    let options = if format == Format::Csv {
        let csv = CsvOptions::default().infer_types(true);
        ReadOptions::default().format(Format::Csv).csv(csv)
    } else {
        ReadOptions::default()
    };
    let mut reader = Reader::open(Cursor::new(bytes), options).map_err(text)?;
    let names: Vec<(String, SheetVisibility)> = reader
        .sheets()
        .map_err(text)?
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
        .collect();
    let active = Some(reader.active_sheet().map_err(text)?);
    let properties = reader.properties().map_err(text)?;
    let mut sheets = Vec::new();
    for (at, (name, visibility)) in names.into_iter().enumerate() {
        reader.select_sheet(at).map_err(text)?;
        let widths = reader.column_widths().map_err(text)?;
        let default_width = widths.default_width();
        let widths = widths
            .iter()
            .filter(|&(_, width)| Some(width) != default_width)
            .collect();
        let mut cells = Vec::new();
        while let Some(row) = reader.next_row().map_err(text)? {
            for (column, cell) in row.cells() {
                let value = Owned::from_value(&cell.value())?;
                let formula = if cell.has_formula() {
                    let text = cell.formula().ok_or("a Formula that reads as None")?;
                    Some(Formula {
                        text: text.to_string(),
                        canonical: text.into_owned(),
                        array: cell.array_kind().map(|kind| (kind, cell.array_range())),
                    })
                } else {
                    None
                };
                let content = (value, cell.rich_text());
                cells.push(((row.index(), column), content, cell.style(), formula));
            }
        }
        let cells = cells
            .into_iter()
            .map(|(at, (value, rich_text), style, formula)| {
                let cell = Cell {
                    value,
                    rich_text,
                    style: Some(reader.style(style).map_err(text)?.clone()),
                    formula,
                };
                Ok((at, cell))
            })
            .collect::<Result<_, String>>()?;
        let merges = reader.merged_ranges().map_err(text)?.to_vec();
        let frozen_panes = reader.frozen_panes().map_err(text)?;
        let page_orientation = reader.page_orientation().map_err(text)?;
        sheets.push(Sheet {
            visibility,
            cells,
            widths,
            default_width,
            merges,
            frozen_panes,
            page_orientation,
            ..Sheet::new(name)
        });
    }
    Ok(Workbook {
        sheets,
        active,
        properties,
        normal_font: None,
    })
}

/// `workbook` with the losses of `format` that spec §12 declares: what it
/// reads back, but for the precision of the serials, which [`same`] allows.
pub(crate) fn normalize_for(format: Format, workbook: &Workbook) -> Workbook {
    if format == Format::Csv {
        return csv::normalized(workbook);
    }
    let normal = workbook.normal_font.unwrap_or(match format {
        Format::Xls => ("Arial", 10.0),
        Format::Ods => ("Liberation Sans", 10.0),
        _ => ("Calibri", 11.0),
    });
    // §5.4: the digits of the generated fonts, in pixels.
    let digit = if normal == ("Verdana", 10.0) {
        8.0
    } else {
        7.0
    };
    let pixels = |chars| pixels(chars, digit);
    let characters = |pixels| characters(pixels, digit);
    let usual = if digit > 7.0 { 72 } else { 64 };
    let sheets = workbook
        .sheets
        .iter()
        .map(|sheet| {
            // §9.2: xls writes a `Formula` record in every Cell of an array,
            // without result nor Style in those the user does not write.
            let in_arrays = if format == Format::Xls {
                array_cells(sheet)
            } else {
                BTreeSet::new()
            };
            let mut written = sheet.cells.clone();
            for &at in &in_arrays {
                written.entry(at).or_insert_with(|| Cell {
                    value: Owned::Empty,
                    rich_text: None,
                    style: Some(Style::default()),
                    formula: None,
                });
            }
            let cells = written
                .iter()
                .map(|(&at, cell)| {
                    let row_style = sheet.row_styles.get(&at.0);
                    let mut cell = normalized(format, normal, at, cell, row_style);
                    // §9.2: there an Empty result is the empty string, and a
                    // Rich Text its plain text.
                    if in_arrays.contains(&at) {
                        cell.rich_text = None;
                        if cell.value == Owned::Empty {
                            cell.value = Owned::String(String::new());
                        }
                    }
                    (at, cell)
                })
                // §9.0, §9.1: an Empty Cell whose Style holds only the
                // defaults is not written, or not present when read.
                // A Cell with a Formula is always present.
                .filter(|(_, cell)| {
                    cell.value != Owned::Empty
                        || cell.style != Some(Style::default())
                        || cell.formula.is_some()
                })
                .collect();
            // §5.4: a width reads back at the pixel, and a column as wide
            // as the default (64 px, or 72 with digits of 8 px, if no other
            // is given) is not written.
            let default = sheet.default_width.map_or(usual, pixels);
            let mut widths: BTreeMap<u16, f64> = sheet
                .widths
                .iter()
                .map(|(&column, &chars)| (column, pixels(chars)))
                .filter(|&(_, pixels)| pixels != default)
                .map(|(column, pixels)| (column, characters(pixels)))
                .collect();
            let mut default_width = Some(default)
                .filter(|&pixels| pixels != usual)
                .map(characters);
            // §9.3: in ods the default is the width of the last columns, if
            // they are more than half of the grid; else they only have it.
            let last = widths.last_key_value().map_or(0, |(&column, _)| column);
            if format == Format::Ods
                && last > 8190
                && let Some(width) = default_width.take()
            {
                for column in 0..16_384 {
                    widths.entry(column).or_insert(width);
                }
            }
            // §9.3: ods has no very hidden Sheet.
            let visibility = match sheet.visibility {
                SheetVisibility::VeryHidden if format == Format::Ods => SheetVisibility::Hidden,
                visibility => visibility,
            };
            Sheet {
                visibility,
                cells,
                widths,
                default_width,
                row_styles: BTreeMap::new(),
                ..sheet.clone()
            }
        })
        .collect();
    let mut properties = workbook.properties.clone();
    // §5.6: ods reads the keywords without the spaces at their edges.
    if format == Format::Ods {
        properties.keywords = properties.keywords.map(|text| text.trim().to_owned());
    }
    // §9.0: without an active Sheet, the first visible one.
    let visible = |sheet: &Sheet| sheet.visibility == SheetVisibility::Visible;
    let first_visible = workbook.sheets.iter().position(visible);
    Workbook {
        sheets,
        active: workbook.active.or(first_visible),
        properties,
        normal_font: None,
    }
}

/// The Cells in the ranges of the array Formulas of `sheet`.
fn array_cells(sheet: &Sheet) -> BTreeSet<(u32, u16)> {
    sheet
        .cells
        .values()
        .filter_map(|cell| cell.formula.as_ref()?.array?.1)
        .flat_map(positions)
        .collect()
}

/// The Cells of `range`, row by row.
fn positions(range: CellRange) -> impl Iterator<Item = (u32, u16)> {
    (range.first_row()..=range.last_row()).flat_map(move |row| {
        (range.first_column()..=range.last_column()).map(move |column| (row, column))
    })
}

/// The pixels of a width of `chars` characters, with digits of `digit` pixels
/// (§5.4).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "at most 255 characters, 2045 pixels"
)]
fn pixels(chars: f64, digit: f64) -> u16 {
    if chars >= 1.0 {
        (chars * digit).round() as u16 + 5
    } else {
        (chars * (digit + 5.0)).round() as u16
    }
}

/// The characters of `pixels`, their exact inverse (§5.4).
fn characters(pixels: u16, digit: f64) -> f64 {
    let pixels = f64::from(pixels);
    if pixels >= digit + 5.0 {
        (pixels - 5.0) / digit
    } else {
        pixels / (digit + 5.0)
    }
}

fn normalized(
    format: Format,
    normal: (&str, f64),
    (row, column): (u32, u16),
    cell: &Cell,
    row_style: Option<&Style>,
) -> Cell {
    // §5.3: the Style of the row is the Style of each Cell without its own.
    let mut style = cell
        .style
        .clone()
        .or_else(|| row_style.cloned())
        .unwrap_or_default();
    if format == Format::Xls {
        style.font.size = style.font.size.map(twips);
    }
    if format == Format::Ods {
        ods::approximated(&mut style);
    }
    let mut formula = cell.formula.clone();
    let value = match &cell.value {
        // §9.1: the empty string is written as an Empty Cell, but as the
        // Cached Result of a Formula it stays the empty string (§5.2).
        Owned::String(text) if text.is_empty() && cell.formula.is_none() => Owned::Empty,
        // §9.3: ods has no literal CR, which reads back as LF.
        Owned::String(text) if format == Format::Ods => {
            Owned::String(text.replace("\r\n", "\n").replace('\r', "\n"))
        }
        // §9.3: in ods a Formula that is only the code of its Error Value
        // reads back as the constant.
        Owned::Error(error)
            if format == Format::Ods
                && formula
                    .as_ref()
                    .is_some_and(|f| f.canonical == format!("={}", error.code())) =>
        {
            formula = None;
            Owned::Error(ErrorValue::from_code(error.code()))
        }
        // §9.1: negative zero is written `0`.
        Owned::Number(number) if *number == 0.0 => Owned::Number(0.0),
        // §5.1: an `Other` holding a known code is that code.
        Owned::Error(error) => Owned::Error(ErrorValue::from_code(error.code())),
        // §9.2: xls writes an Empty Cached Result as the empty string.
        Owned::Empty if format == Format::Xls && cell.formula.is_some() => {
            Owned::String(String::new())
        }
        other => other.clone(),
    };
    // §5.1: without a Number Format a date takes ID 14, 22 or 46, which
    // reads back with the strings Excel gives them (§5.3.1).
    let default_format = match value {
        Owned::Date(_) => Some("m/d/yyyy"),
        Owned::DateTime(_) => Some("m/d/yyyy h:mm"),
        Owned::Duration(_) => Some("[h]:mm:ss"),
        _ => None,
    };
    if style.number_format.is_none() {
        style.number_format = default_format.map(str::to_owned);
    }
    let kind = kind_of(style.number_format.as_deref());
    let value = if format == Format::Ods {
        style.number_format = style.number_format.map(ods::read_format);
        ods::retyped(value, kind)
    } else {
        retyped(value, kind)
    };
    // §5.2: the Formula reads back in its canonical text.
    let formula = formula.as_ref().map(|formula| Formula {
        text: formula.canonical.clone(),
        canonical: formula.canonical.clone(),
        // §5.2: without a range the array is the Cell alone; only xlsx has
        // the dynamic ones.
        array: formula.array.map(|(kind, range)| {
            let kind = match format {
                Format::Xlsx => kind,
                _ => ArrayKind::Classic,
            };
            (
                kind,
                range.or_else(|| CellRange::new(row, column, row, column)),
            )
        }),
    });
    // §5.1: a Cached Result is the plain text.
    let rich_text = cell.rich_text.as_ref().filter(|_| formula.is_none());
    let rich_text = rich_text.and_then(|rich| {
        let runs = rich.runs().iter().map(|run| {
            let mut run = run.clone();
            if let Some(font) = &mut run.font {
                match format {
                    Format::Xls => font.size = font.size.map(twips),
                    Format::Ods => font.underline = font.underline.map(ods::underline),
                    _ => {}
                }
            }
            run
        });
        let rich = read_runs(&RichText::new(runs), &style.font, normal)?;
        Some(match format {
            Format::Ods => ods::lines(&rich),
            _ => rich,
        })
        .filter(has_font)
    });
    // §5.3: in a Style these say nothing.
    style.font.underline = style.font.underline.filter(|&line| line != Underline::None);
    style.font.script = style
        .font
        .script
        .filter(|&script| script != Script::Baseline);
    Cell {
        value,
        rich_text,
        style: Some(without_defaults(format, normal, style)),
        formula,
    }
}

/// The size of a font as xls writes it, in twips (§9.2).
fn twips(size: f64) -> f64 {
    (size * 20.0).round() / 20.0
}

/// `workbook` without the colours of the runs, if it went through xls and
/// `source`, what was written, has more colours than its palette: those of
/// the runs are then the nearest ones (§9.2).
fn without_run_colors(source: &Workbook, formats: &[Format], workbook: &Workbook) -> Workbook {
    let mut colors = HashSet::new();
    for sheet in &source.sheets {
        let styles = sheet.cells.values().filter_map(|cell| cell.style.as_ref());
        for style in styles.chain(sheet.row_styles.values()) {
            let borders = &style.borders;
            let diagonal = borders.diagonal.map(|diagonal| diagonal.border);
            let sides = [
                borders.top,
                borders.right,
                borders.bottom,
                borders.left,
                diagonal,
            ];
            let sides = sides.into_iter().flatten().map(|side| side.color);
            colors.extend(sides.chain([style.font.color, style.fill]).flatten());
        }
        for rich in sheet
            .cells
            .values()
            .filter_map(|cell| cell.rich_text.as_ref())
        {
            colors.extend(
                rich.runs()
                    .iter()
                    .filter_map(|run| run.font.as_ref()?.color),
            );
        }
    }
    let mut workbook = workbook.clone();
    if colors.len() <= 56 || !formats.contains(&Format::Xls) {
        return workbook;
    }
    for sheet in &mut workbook.sheets {
        sheet.cells.values_mut().for_each(drop_run_colors);
    }
    workbook
}

/// Empties the Cells of `sheet` that a Formula gives a Value.
fn drop_cached_results(sheet: &mut Sheet) {
    let in_arrays = array_cells(sheet);
    for (at, cell) in &mut sheet.cells {
        if cell.formula.is_some() || in_arrays.contains(at) {
            cell.value = Owned::Empty;
            cell.rich_text = None;
        }
    }
}

/// `cell` without the colours of its runs.
fn drop_run_colors(cell: &mut Cell) {
    cell.rich_text = cell.rich_text.take().and_then(|rich| {
        let runs = rich.runs().iter().cloned().map(|mut run| {
            run.font = run.font.and_then(|mut font| {
                font.color = None;
                (font != Font::default()).then_some(font)
            });
            run
        });
        // Of two runs with one colour now, ods makes one (§9.3).
        Some(ods::joined(runs)).filter(has_font)
    });
}

/// Whether a run of `rich` has a Font: else the Cell reads without runs
/// (§5.1).
fn has_font(rich: &RichText) -> bool {
    rich.runs().iter().any(|run| run.font.is_some())
}

/// The runs that `rich` reads back with in a Cell with the Font `cell` and
/// the Normal font `normal` (§5.1): those with a text, each with what is not
/// as in the Cell; none if every run is.
fn read_runs(rich: &RichText, cell: &Font, (name, size): (&str, f64)) -> Option<RichText> {
    /// `run` where it is not `cell`, both with `neutral` for what they do
    /// not say.
    fn own<T: PartialEq + Clone>(run: Option<&T>, cell: Option<&T>, neutral: &T) -> Option<T> {
        let cell = cell.unwrap_or(neutral);
        run.filter(|&run| run != cell).cloned()
    }
    let runs = rich.runs().iter().filter(|run| !run.text.is_empty());
    let runs = runs.map(|run| {
        let mut read = TextRun::new(&*run.text);
        let Some(font) = &run.font else {
            return read;
        };
        let mut said = Font::default();
        said.name = own(font.name.as_ref(), cell.name.as_ref(), &name.to_owned());
        said.size = own(font.size.as_ref(), cell.size.as_ref(), &size);
        said.bold = own(font.bold.as_ref(), cell.bold.as_ref(), &false);
        said.italic = own(font.italic.as_ref(), cell.italic.as_ref(), &false);
        said.strikethrough = own(
            font.strikethrough.as_ref(),
            cell.strikethrough.as_ref(),
            &false,
        );
        said.underline = own(
            font.underline.as_ref(),
            cell.underline.as_ref(),
            &Underline::None,
        );
        said.script = own(
            font.script.as_ref(),
            cell.script.as_ref(),
            &Script::Baseline,
        );
        // The colour has no neutral: said, it is not that of the Cell.
        said.color = font.color.filter(|&color| cell.color != Some(color));
        read.font = Some(said).filter(|said| *said != Font::default());
        read
    });
    Some(RichText::new(runs)).filter(has_font)
}

/// `style` without the attributes equal to the default of a Workbook that
/// cellstream wrote in `format` (§5.3) with the Normal font of name `font` and
/// `size` points: in xlsx `cellXfs[0]` (§9.1), in xls the XF 15 (§9.2); the
/// defaults of the format for the rest.
fn without_defaults(format: Format, (font, size): (&str, f64), style: Style) -> Style {
    fn drop<T: PartialEq>(value: Option<T>, default: &T) -> Option<T> {
        value.filter(|value| value != default)
    }
    let mut out = style;
    out.font.name = out.font.name.filter(|name| name != font);
    out.font.size = drop(out.font.size, &size);
    out.font.bold = drop(out.font.bold, &false);
    out.font.italic = drop(out.font.italic, &false);
    out.font.strikethrough = drop(out.font.strikethrough, &false);
    out.h_align = drop(out.h_align, &HAlign::General);
    // §5.3 (Q12): in ods an absent vertical alignment is `automatic`, not
    // `Bottom`, so a `Bottom` written reads back.
    if format != Format::Ods {
        out.v_align = drop(out.v_align, &VAlign::Bottom);
    }
    out.rotation = drop(out.rotation, &0);
    out.indent = drop(out.indent, &0);
    out.wrap_text = drop(out.wrap_text, &false);
    out.shrink_to_fit = drop(out.shrink_to_fit, &false);
    out.vertical_text = drop(out.vertical_text, &false);
    out.locked = drop(out.locked, &true);
    out.hidden = drop(out.hidden, &false);
    out.number_format = out.number_format.filter(|format| format != "General");
    out
}

/// Compares what was written, normalized, with what was read: equal, but,
/// for the `DateTime` and `Duration` Values that one of `formats`, those the
/// Workbook went through, writes as serials: they round trip at the
/// precision of their serial (§5.1, §12).
fn same(expected: &Workbook, read: &Workbook, formats: &[Format]) -> Result<(), TestCaseError> {
    let names = |workbook: &Workbook| -> Vec<(String, SheetVisibility)> {
        workbook
            .sheets
            .iter()
            .map(|sheet| (sheet.name.clone(), sheet.visibility))
            .collect()
    };
    prop_assert_eq!(names(expected), names(read));
    prop_assert_eq!(expected.active, read.active);
    prop_assert_eq!(&expected.properties, &read.properties);
    for (expected, read) in expected.sheets.iter().zip(&read.sheets) {
        prop_assert_eq!(&expected.widths, &read.widths, "Sheet {}", expected.name);
        prop_assert_eq!(
            expected.default_width,
            read.default_width,
            "Sheet {}",
            expected.name
        );
        let sorted = |sheet: &Sheet| -> Vec<(u32, u16, u32, u16)> {
            let mut ranges: Vec<_> = sheet
                .merges
                .iter()
                .map(|r| {
                    (
                        r.first_row(),
                        r.first_column(),
                        r.last_row(),
                        r.last_column(),
                    )
                })
                .collect();
            ranges.sort_unstable();
            ranges
        };
        prop_assert_eq!(sorted(expected), sorted(read), "Sheet {}", expected.name);
        let at = |sheet: &Sheet| -> Vec<(u32, u16)> { sheet.cells.keys().copied().collect() };
        prop_assert_eq!(at(expected), at(read), "Sheet {}", expected.name);
        for ((at, expected), read) in expected.cells.iter().zip(read.cells.values()) {
            prop_assert_eq!(&expected.style, &read.style, "Cell {:?}", at);
            prop_assert_eq!(&expected.formula, &read.formula, "Cell {:?}", at);
            prop_assert_eq!(&expected.rich_text, &read.rich_text, "Cell {:?}", at);
            let serial = formats.iter().any(|&f| is_serial(f, &expected.value));
            let same = if serial {
                same_value(&expected.value, &read.value)
            } else {
                same_bits(&expected.value, &read.value)
            };
            prop_assert!(
                same,
                "Cell {:?}: written {:?}, read {:?}",
                at,
                expected.value,
                read.value
            );
        }
    }
    Ok(())
}

/// Equal, the Numbers bit for bit, so that `-0` and `0` differ.
fn same_bits(expected: &Owned, read: &Owned) -> bool {
    match (expected, read) {
        (Owned::Number(expected), Owned::Number(read)) => expected.to_bits() == read.to_bits(),
        _ => expected == read,
    }
}

fn same_value(expected: &Owned, read: &Owned) -> bool {
    match (expected, read) {
        (Owned::Number(_), Owned::Number(_)) => same_bits(expected, read),
        // §5.1: exact up to the serial 65,536; beyond, within one gap
        // between two serials (±20 µs in 9999).
        (Owned::DateTime(expected), Owned::DateTime(read)) => {
            let serial = date_time_serial(*expected);
            let allowed = if serial < 65_536.0 {
                0
            } else {
                gaps(serial, 1.0)
            };
            micros_of_date_time(*expected).abs_diff(micros_of_date_time(*read)) <= allowed
        }
        // §5.1: within two gaps between two serials, for the three roundings
        // of microseconds to `f64`, of the division into days and of the
        // product back; exact while that is below one microsecond.
        (Owned::Duration(expected), Owned::Duration(read)) => {
            let serial = duration_serial(*expected);
            expected.as_micros().abs_diff(read.as_micros()) <= gaps(serial, 2.0)
        }
        // §5.1: a Duration whose serial reads back past the microseconds of
        // an `i64` stays the Number of its serial.
        (Owned::Duration(expected), Owned::Number(read)) => {
            let serial = duration_serial(*expected);
            let edge =
                expected.as_micros().unsigned_abs() >= i64::MAX.unsigned_abs() - gaps(serial, 2.0);
            edge && (read - serial).abs()
                <= f64::from_bits(serial.abs().to_bits() + 1) - serial.abs()
        }
        _ => expected == read,
    }
}

/// The last microsecond of 9999 (§5.1).
#[expect(clippy::expect_used, reason = "a constant time")]
pub(crate) fn last_date_time() -> Owned {
    let last = DateTime::new(date(9999, 12, 31), 23, 59, 59, 999_999);
    Owned::DateTime(last.expect("a valid time"))
}

/// A Workbook of one Sheet with `value` in A1.
pub(crate) fn one_cell(value: Owned) -> Workbook {
    let cell = Cell {
        value,
        rich_text: None,
        style: None,
        formula: None,
    };
    Workbook {
        sheets: vec![Sheet {
            cells: BTreeMap::from([((0, 0), cell)]),
            ..Sheet::new("Sheet1".to_owned())
        }],
        active: None,
        properties: DocumentProperties::default(),
        normal_font: None,
    }
}
