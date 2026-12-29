//! A text dump of everything the Reader gives of a Workbook, one line per
//! fact, shared by the checklist and the corpus tests (spec §12).

use std::collections::HashMap;
use std::io::{Read, Seek};
use std::path::Path;

use cellstream::{CellRef, ReadOptions, Reader, SheetKind, open_path};

/// Calls `line` with every fact of the Workbook at `path`, read with
/// `options`: see [`dump_reader`].
pub(crate) fn dump(
    path: &Path,
    options: ReadOptions,
    line: impl FnMut(String),
) -> cellstream::Result<()> {
    dump_reader(&mut open_path(path, options)?, line)
}

/// Calls `line` with every fact of the Workbook of `reader`, in order: the
/// Document Properties, then for each Sheet its name and visibility, its
/// column widths, each Cell with its Value, Formula and Style by value, and
/// its merged ranges. Stops at the first error, which it returns.
pub(crate) fn dump_reader<R: Read + Seek>(
    reader: &mut Reader<R>,
    line: impl FnMut(String),
) -> cellstream::Result<()> {
    dump_seeing(reader, |_, _, _, _, _| Some(true), line)
}

/// [`dump_reader`], with `see` called for each Cell with the index and the
/// kind of its Sheet, its row and its column. It says how the Cell goes in
/// the dump: `None` for not at all, `Some(false)` without its Value, as
/// after a change that drops the Cached Results.
pub(crate) fn dump_seeing<R: Read + Seek>(
    reader: &mut Reader<R>,
    mut see: impl FnMut(usize, SheetKind, u32, u16, CellRef<'_>) -> Option<bool>,
    mut line: impl FnMut(String),
) -> cellstream::Result<()> {
    let sheets: Vec<_> = reader
        .sheets()?
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility(), sheet.kind()))
        .collect();
    let p = reader.properties()?;
    line(format!("property title {:?}", p.title));
    line(format!("property subject {:?}", p.subject));
    line(format!("property author {:?}", p.author));
    line(format!("property keywords {:?}", p.keywords));
    line(format!("property description {:?}", p.description));
    line(format!(
        "property last_modified_by {:?}",
        p.last_modified_by
    ));
    line(format!("property created {:?}", p.created));
    line(format!("property modified {:?}", p.modified));
    // Only when set, as few files have them.
    for (name, value) in [
        ("category", p.category),
        ("manager", p.manager),
        ("company", p.company),
        ("status", p.status),
    ] {
        if value.is_some() {
            line(format!("property {name} {value:?}"));
        }
    }
    for (name, value) in p.custom {
        line(format!("property custom {name:?} {value:?}"));
    }
    // The text of each Style, made once: that of every Cell was most of the
    // time of the corpus tests.
    let mut styles = HashMap::new();
    for (at, (name, visibility, kind)) in sheets.iter().enumerate() {
        // The kind only when it is not a worksheet (spec §6).
        if *kind == cellstream::SheetKind::Worksheet {
            line(format!("sheet {at} {name} {visibility:?}"));
        } else {
            line(format!("sheet {at} {name} {visibility:?} {kind:?}"));
        }
        reader.select_sheet(at)?;
        // A run of adjacent columns as wide is one line: some files give a
        // width to all 16,384 columns.
        let mut runs: Vec<(u16, u16, _)> = Vec::new();
        let widths = reader.column_widths()?;
        if let Some(pixels) = widths.default_width_pixels() {
            line(format!("default width {at} {pixels}"));
        }
        for (column, pixels) in widths.iter_pixels() {
            match runs.last_mut() {
                Some((_, last, wide))
                    if *wide == pixels && column.checked_sub(1) == Some(*last) =>
                {
                    *last = column;
                }
                _ => runs.push((column, column, pixels)),
            }
        }
        for (first, last, pixels) in runs {
            if first == last {
                line(format!("width {at} {first} {pixels}"));
            } else {
                line(format!("width {at} {first}..={last} {pixels}"));
            }
        }
        loop {
            // The Row borrows the Reader: its Cells are taken out before
            // their Styles are asked.
            let cells: Vec<_> = {
                let Some(row) = reader.next_row()? else {
                    break;
                };
                row.cells()
                    .filter_map(|(column, cell)| {
                        let (value, rich_text) = if see(at, *kind, row.index(), column, cell)? {
                            (format!("{:?}", cell.value()), cell.rich_text())
                        } else {
                            ("Empty".to_owned(), None)
                        };
                        Some((
                            row.index(),
                            column,
                            value,
                            cell.style(),
                            cell.formula().map(std::borrow::Cow::into_owned),
                            rich_text,
                        ))
                    })
                    .collect()
            };
            for (row, column, value, style, formula, rich_text) in cells {
                let read = reader.style(style)?;
                let style = styles.entry(style).or_insert_with(|| format!("{read:?}"));
                line(format!(
                    "cell {at} {row} {column} {value} {formula:?} {style}"
                ));
                // Only when it has some, as few Cells do.
                for run in rich_text.iter().flat_map(cellstream::RichText::runs) {
                    let font = run.font.as_ref();
                    line(format!("run {at} {row} {column} {:?} {font:?}", run.text));
                }
            }
        }
        for range in reader.merged_ranges()? {
            line(format!("merge {at} {range:?}"));
        }
    }
    Ok(())
}
