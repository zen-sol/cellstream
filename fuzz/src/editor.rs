//! The Editor on any input, for the targets `xlsx_editor`, seeded with xlsx
//! and xlsm files, `ods_editor`, `xls_editor` and `csv_editor` (spec §12):
//! five sets of changes, each saved by an Editor of its own, so that one that
//! the file refuses does not keep the others from the whole save.

use std::io::{self, Cursor};

use cellstream::{
    ArrayKind, CellInput, CellRange, CsvOptions, Date, DocumentProperties, EditOptions, Editor,
    Format, Result, RichText, SaveOptions, SheetOptions, Style, TextRun, Value,
};

use crate::{BUDGET, within_budget};

/// The Sheets that take the changes.
const SHEETS: usize = 8;

type Edit = fn(&mut Editor<Cursor<&[u8]>>) -> Result<()>;

/// Changes `data` with each set of changes, within the Memory Budget.
pub fn edit(data: &[u8]) {
    edit_with(data, &EditOptions::default());
}

/// [`edit`] for a csv, which is not recognised by its content.
pub fn edit_csv(data: &[u8], csv: CsvOptions) {
    edit_with(data, &EditOptions::default().format(Format::Csv).csv(csv));
}

fn edit_with(data: &[u8], options: &EditOptions) {
    for edit in [near as Edit, far, styles] {
        within_budget(|| {
            let _ = open(data, options.clone()).and_then(|mut editor| {
                every_sheet(&mut editor, edit)?;
                save(editor)
            });
        });
    }
    for change in [renamed as Edit, removed] {
        within_budget(|| {
            let _ = open(data, options.clone()).and_then(|mut editor| {
                change(&mut editor)?;
                save(editor)
            });
        });
    }
}

fn open(data: &[u8], options: EditOptions) -> Result<Editor<Cursor<&[u8]>>> {
    Editor::open(Cursor::new(data), options.memory_budget(BUDGET))
}

/// Makes the changes of `edit` in every worksheet of the first [`SHEETS`].
fn every_sheet(editor: &mut Editor<Cursor<&[u8]>>, edit: Edit) -> Result<()> {
    for sheet in 0..editor.sheets().len().min(SHEETS) {
        // Not every Sheet is a worksheet.
        if editor.select_sheet(sheet).is_ok() {
            edit(editor)?;
        }
    }
    Ok(())
}

fn save(editor: Editor<Cursor<&[u8]>>) -> Result<()> {
    // An encrypted xls, as with the default password, is saved only in clear.
    let in_clear = editor.format() == Format::Xls;
    let options = SaveOptions::default().remove_password(in_clear);
    editor.save(io::sink(), options)?;
    Ok(())
}

/// Cells where a file is likely to have its own: a merged range, a table, a
/// pivot table or an array there may refuse them.
fn near(editor: &mut Editor<Cursor<&[u8]>>) -> Result<()> {
    editor.set_cell(0, 0, CellInput::new("text"))?;
    editor.set_cell(1, 0, CellInput::new(1.5))?;
    editor.set_cell(1, 1, CellInput::new(date()))?;
    editor.set_cell(2, 2, CellInput::new(3.0).with_formula("=SUM(A1:B2)"))?;
    editor.set_cell(3, 3, CellInput::new(Value::Empty))
}

/// Cells and rows that no file is likely to have: new Shared Strings, Styles,
/// array Formulas with their Metadata, and rows at the end.
fn far(editor: &mut Editor<Cursor<&[u8]>>) -> Result<()> {
    let bold = editor.add_style(&style())?;
    let rich = RichText::new([TextRun::new("rich "), TextRun::new("text")]);
    let row = match editor.format() {
        // The grid of xls ends at row 65,536.
        Format::Xls => 60_000,
        // A csv writes every row up to the changed one.
        Format::Csv => 1_000,
        _ => 1_000_000,
    };
    editor.set_cell(row, 100, CellInput::new(Value::RichText(&rich)))?;
    editor.set_cell(
        row + 1,
        100,
        CellInput::new(Value::Empty).with_formula("=LET(x,1,x+1)"),
    )?;
    for (column, kind) in [(102, ArrayKind::Classic), (104, ArrayKind::Dynamic)] {
        let mut cell = CellInput::new(1.0)
            .with_formula("=A1:A2")
            .with_array_kind(kind);
        if let Some(range) = CellRange::new(row + 2, column, row + 3, column) {
            cell = cell.with_array_range(range);
        }
        editor.set_cell(row + 2, column, cell)?;
    }
    editor.append_row([
        (0, CellInput::new("row").with_style(bold)),
        (1, CellInput::new(date())),
        (2, CellInput::new(2.0).with_formula("=1+1")),
    ])?;
    editor.append_row([])?;
    editor.append_row([(3, CellInput::new("text"))])
}

/// Only Styles, which keep the Cached Results.
fn styles(editor: &mut Editor<Cursor<&[u8]>>) -> Result<()> {
    if let Some(range) = CellRange::new(0, 0, 40, 30) {
        editor.set_style(range, &style())?;
    }
    match CellRange::new(1, 1, 3, 3) {
        Some(range) => editor.clear_style(range),
        None => Ok(()),
    }
}

/// A Sheet added, widths, merged Cells and properties, and the first Sheet
/// renamed: what a File Format does not take yet is left out.
fn renamed(editor: &mut Editor<Cursor<&[u8]>>) -> Result<()> {
    let widths = [(1, 20.0)];
    if editor
        .add_sheet("added", SheetOptions::from(&widths).active(true))
        .is_ok()
    {
        near(editor)?;
    }
    every_sheet(editor, layout)?;
    let mut properties = DocumentProperties::default();
    properties.title = Some("title".into());
    let _ = editor.clear_properties();
    let _ = editor.set_properties(properties);
    let _ = editor.rename_sheet(0, "renamed 'Sheet");
    Ok(())
}

/// The second Sheet, or the only one that a new one replaces, removed.
fn removed(editor: &mut Editor<Cursor<&[u8]>>) -> Result<()> {
    editor.add_sheet("added", SheetOptions::default())?;
    editor.remove_sheet(usize::from(editor.sheets().len() > 2))
}

fn layout(editor: &mut Editor<Cursor<&[u8]>>) -> Result<()> {
    let _ = editor.set_column_widths(&[(0, Some(30.0)), (2, None), (100, Some(0.0))]);
    let _ = editor.set_default_column_width(Some(12.0));
    for (first, last) in [((0, 0), (1, 1)), ((1_000, 2), (1_001, 3))] {
        if let Some(range) = CellRange::new(first.0, first.1, last.0, last.1) {
            let _ = editor.unmerge_cells(range);
            let _ = editor.merge_cells(range);
        }
    }
    Ok(())
}

fn style() -> Style {
    let mut style = Style::default();
    style.font.bold = Some(true);
    style.font.name = Some("Arial".into());
    style.number_format = Some("0.000".into());
    style
}

fn date() -> Value<'static> {
    Date::new(2026, 12, 29).map_or(Value::Empty, Value::Date)
}
