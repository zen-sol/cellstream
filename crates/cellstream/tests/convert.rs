//! Conversion of a Workbook from a File Format to another (spec §6, #473)
//! through the public API: `convert_path` on files, read back with
//! `open_path`.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Write as _;
use std::path::{Path, PathBuf};

use cellstream::{
    ArrayKind, BorderStyle, Borders, CellInput, CellRange, ConversionReport, ConvertOptions,
    CsvOptions, DocumentProperties, Error, ErrorKind, ErrorValue, Font, Format, FormulaErrorReason,
    LossReason, PageOrientation, PropertyValue, ReadOptions, RichText, SheetInfo, SheetKind,
    SheetOptions, SheetVisibility, Style, StyleFidelity, TextRun, Timestamp, UnreadContent, Value,
    WriteOptions, convert_path, create_path, open_path,
};
use tempfile::TempDir;

#[expect(dead_code, reason = "only `fixture` is used here")]
#[path = "common/files.rs"]
mod files;
#[path = "common/package.rs"]
mod package;

const WORKBOOKS: [Format; 3] = [Format::Xls, Format::Xlsx, Format::Ods];

fn extension(format: Format) -> &'static str {
    match format {
        Format::Xls => "xls",
        Format::Xlsx => "xlsx",
        Format::Ods => "ods",
        _ => "csv",
    }
}

fn range(text: &str) -> CellRange {
    text.parse().unwrap()
}

fn styled(change: impl FnOnce(&mut Style)) -> Style {
    let mut style = Style::default();
    change(&mut style);
    style
}

/// A Workbook at `dir/name` of one Sheet `Data`, with `cells` in row 1.
fn row_file(dir: &TempDir, name: &str, cells: Vec<CellInput<'_>>) -> PathBuf {
    let path = dir.path().join(name);
    let mut writer = create_path(&path, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.add_row(0, (0..).zip(cells), None).unwrap();
    writer.finish().unwrap();
    path
}

/// The Cells of row 1 of the first Sheet: the Value as Debug and the Formula.
fn row_of(path: &Path) -> Vec<(u16, String, Option<String>)> {
    let mut reader = open_path(path, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    row.cells()
        .map(|(column, cell)| {
            let formula = cell.formula().map(std::borrow::Cow::into_owned);
            (column, format!("{:?}", cell.value()), formula)
        })
        .collect()
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// The reasons of `report` with their counts.
fn counts(report: &ConversionReport) -> Vec<(LossReason, u64)> {
    let losses = report.losses().iter();
    losses.map(|loss| (loss.reason(), loss.count())).collect()
}

/// Where `error` is: its Sheet, row and column.
fn place(error: &Error) -> (Option<&str>, Option<u32>, Option<u16>) {
    let location = error.location();
    (location.sheet(), location.row(), location.column())
}

fn convert(from: &Path, to: &Path) -> cellstream::Result<ConversionReport> {
    convert_path(from, to, ConvertOptions::default())
}

// User decision (#74, 11.11 R6, 2026-12-27): an empty String is written as an
// Empty Cell, and that is no loss, also with `strict`. In `empty-string`, saved
// by Excel desktop, it is in A1.
#[test]
fn an_empty_string_becomes_empty_without_a_loss() {
    let dir = tempfile::tempdir().unwrap();
    let from = files::fixture("empty-string.xlsx");
    for name in ["to.xlsx", "to.xls", "to.ods", "to.csv"] {
        let to = dir.path().join(name);
        let report = convert_path(&from, &to, ConvertOptions::default().strict(true)).unwrap();
        assert_eq!(counts(&report), [], "{name}");
        if name == "to.csv" {
            assert!(text(&to).starts_with(','), "{}", text(&to));
        } else {
            assert!(row_of(&to).iter().all(|cell| cell.0 != 0), "{name}");
        }
    }
}

/// The names of the files in `dir`, sorted.
fn names(dir: &TempDir) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

// #827 11.7b: every pair of File Formats keeps Values, Formulas, Styles,
// widths, merged ranges and Document Properties; the report is empty.
#[test]
fn a_workbook_keeps_its_content_in_every_pair_of_formats() {
    let bold = styled(|style| style.font.bold = Some(true));
    let percent = styled(|style| style.number_format = Some("0.00%".into()));
    for from in WORKBOOKS {
        for to in WORKBOOKS {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join(format!("from.{}", extension(from)));
            let target = dir.path().join(format!("to.{}", extension(to)));
            let mut properties = DocumentProperties::default();
            properties.title = Some("Report".into());
            let options = WriteOptions::default().properties(properties.clone());
            let mut writer = create_path(&source, options).unwrap();
            let bold_id = writer.add_style(bold.clone()).unwrap();
            let percent_id = writer.add_style(percent.clone()).unwrap();
            writer.start_sheet("One", &[(1, 20.0)]).unwrap();
            writer.merge_cells(range("A1:B1")).unwrap();
            let title = CellInput::new("Title").with_style(bold_id);
            writer.add_row(0, [(0, title)], None).unwrap();
            let cells = [
                (0, CellInput::new(2.0)),
                (1, CellInput::new(0.5).with_style(percent_id)),
                (2, CellInput::new(1.0).with_formula("=A3*B3")),
                (3, CellInput::new(true)),
            ];
            writer.add_row(2, cells, None).unwrap();
            writer.start_sheet("Two", &[]).unwrap();
            let sum = CellInput::new(2.0)
                .with_formula("=SUM(One!A3:A4*1)")
                .with_array_kind(ArrayKind::Classic)
                .with_array_range(range("B2:B3"));
            writer.add_row(1, [(1, sum)], None).unwrap();
            writer.finish().unwrap();

            let report = convert(&source, &target).unwrap();
            assert!(report.is_empty(), "{from:?} {to:?} {report:?}");

            let mut reader = open_path(&target, ReadOptions::default()).unwrap();
            assert_eq!(reader.format(), to);
            assert_eq!(reader.properties().unwrap(), properties);
            let sheets = reader.sheets().unwrap().iter();
            let sheets: Vec<_> = sheets.map(|sheet| sheet.name().to_owned()).collect();
            assert_eq!(sheets, ["One", "Two"]);
            reader.select_sheet(0).unwrap();
            assert_eq!(reader.column_widths().unwrap().get_pixels(1), Some(145));
            let row = reader.next_row().unwrap().unwrap();
            let cell = row.get(0).unwrap();
            assert_eq!((row.index(), cell.value()), (0, Value::String("Title")));
            let style = cell.style();
            assert_eq!(reader.style(style).unwrap().font.bold, Some(true));
            let row = reader.next_row().unwrap().unwrap();
            assert_eq!(row.index(), 2);
            assert_eq!(row.get(0).unwrap().value(), Value::Number(2.0));
            assert_eq!(row.get(2).unwrap().formula().unwrap(), "=A3*B3");
            assert_eq!(row.get(2).unwrap().value(), Value::Number(1.0));
            assert_eq!(row.get(3).unwrap().value(), Value::Bool(true));
            let style = row.get(1).unwrap().style();
            let style = reader.style(style).unwrap();
            assert_eq!(style.number_format.as_deref(), Some("0.00%"));
            assert!(reader.next_row().unwrap().is_none());
            assert_eq!(reader.merged_ranges().unwrap(), [range("A1:B1")]);
            reader.select_sheet(1).unwrap();
            let row = reader.next_row().unwrap().unwrap();
            let cell = row.get(1).unwrap();
            assert_eq!(cell.formula().unwrap(), "=SUM(One!A3:A4*1)");
            assert_eq!(cell.array_kind(), Some(ArrayKind::Classic));
            assert_eq!(cell.array_range(), Some(range("B2:B3")));
        }
    }
}

// #827 11.7b: a Formula the target cannot hold leaves its Value, and the
// report says where and why; the other Formulas of the row stay.
#[test]
fn a_refused_formula_leaves_its_value_and_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let source = row_file(
        &dir,
        "from.xlsx",
        vec![
            CellInput::new(7.0).with_formula("=RANDBETWEEN(1,9)"),
            CellInput::new(8.0).with_formula("=A1+1"),
            CellInput::new("x").with_formula("=TEXTJOIN(\"\",TRUE,A1)"),
            CellInput::new(9.0).with_formula("=FORMULATEXT(B1)"),
        ],
    );
    let target = dir.path().join("to.xls");
    let report = convert(&source, &target).unwrap();
    assert_eq!(counts(&report), [(LossReason::Formula, 3)]);
    let first = report.losses()[0].first();
    let columns: Vec<_> = first.iter().map(place).collect();
    let at = |column| (Some("Data"), Some(0), Some(column));
    assert_eq!(columns, [at(0), at(2), at(3)]);
    assert_eq!(
        first[0].formula().unwrap().reason(),
        FormulaErrorReason::UnavailableFunction
    );
    assert!(first[0].to_string().contains("RANDBETWEEN"), "{}", first[0]);
    let number = |n: &str| format!("Number({n})");
    assert_eq!(
        row_of(&target),
        [
            (0, number("7.0"), None),
            (1, number("8.0"), Some("=A1+1".to_owned())),
            (2, "String(\"x\")".to_owned(), None),
            (3, number("9.0"), None),
        ]
    );
}

// #827 11.7b: the same in ods, where the later Formulas of a row are checked
// together after the first one refused.
#[test]
fn a_row_of_refused_formulas_keeps_the_good_ones_in_ods() {
    let dir = tempfile::tempdir().unwrap();
    let cells = (0..6).map(|column| {
        let formula = if column % 2 == 0 { "=@A5:A9" } else { "=A5+1" };
        CellInput::new(f64::from(column)).with_formula(formula)
    });
    let source = row_file(&dir, "from.xlsx", cells.collect());
    let target = dir.path().join("to.ods");
    let report = convert(&source, &target).unwrap();
    assert_eq!(counts(&report), [(LossReason::Formula, 3)]);
    let columns: Vec<_> = report.losses()[0].first().iter().map(place).collect();
    let at = |column| (Some("Data"), Some(0), Some(column));
    assert_eq!(columns, [at(0), at(2), at(4)]);
    let formulas: Vec<_> = row_of(&target).into_iter().map(|cell| cell.2).collect();
    let kept = Some("=A5+1".to_owned());
    let expected = [None, kept.clone(), None, kept.clone(), None, kept];
    assert_eq!(formulas, expected);
}

// #827 11.7b: with `strict` the first loss is the error, and an existing
// file at the target stays as it was.
#[test]
fn strict_stops_at_the_first_loss() {
    let dir = tempfile::tempdir().unwrap();
    let refused = CellInput::new(7.0).with_formula("=RANDBETWEEN(1,9)");
    let source = row_file(&dir, "from.xlsx", vec![CellInput::new(1.0), refused]);
    let target = dir.path().join("to.xls");
    std::fs::write(&target, "old").unwrap();
    let strict = ConvertOptions::default().strict(true);
    let error = convert_path(&source, &target, strict.clone()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    assert_eq!(place(&error), (Some("Data"), Some(0), Some(1)));
    assert_eq!(text(&target), "old");
    assert_eq!(names(&dir), ["from.xlsx", "to.xls"]);
    // Without a loss it converts.
    let report = convert_path(&source, dir.path().join("to.ods"), strict).unwrap();
    assert!(report.is_empty());
}

// #827 11.7b: the Cached Results in place of the Formulas are what the
// caller asked, not a loss.
#[test]
fn values_only_writes_the_cached_results() {
    let dir = tempfile::tempdir().unwrap();
    let source = row_file(
        &dir,
        "from.xlsx",
        vec![
            CellInput::new(7.0).with_formula("=RANDBETWEEN(1,9)"),
            CellInput::new("a").with_formula("=\"a\""),
        ],
    );
    let target = dir.path().join("to.xls");
    let options = ConvertOptions::default().values_only(true).strict(true);
    let report = convert_path(&source, &target, options).unwrap();
    assert!(report.is_empty());
    let expected = [
        (0, "Number(7.0)".to_owned(), None),
        (1, "String(\"a\")".to_owned(), None),
    ];
    assert_eq!(row_of(&target), expected);
}

// #827 11.7b: the report counts every loss and keeps the first 10 of each
// reason, also in the smallest Memory Budget.
#[test]
fn the_report_keeps_the_first_cases_of_each_reason() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    let mut writer = create_path(&source, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for row in 0..500 {
        let cell = CellInput::new(1.0).with_formula("=RANDBETWEEN(1,9)");
        writer.add_row(row, [(0, cell)], None).unwrap();
    }
    writer.finish().unwrap();
    let budget = cellstream::MIN_MEMORY_BUDGET;
    let options = ConvertOptions::default()
        .read(ReadOptions::default().memory_budget(budget))
        .write(WriteOptions::default().memory_budget(budget));
    let report = convert_path(&source, dir.path().join("to.xls"), options).unwrap();
    assert_eq!(counts(&report), [(LossReason::Formula, 500)]);
    let rows: Vec<_> = report.losses()[0].first().iter().map(place).collect();
    let expected = (0..10).map(|row| (Some("Data"), Some(row), Some(0)));
    assert_eq!(rows, expected.collect::<Vec<_>>());
}

// #827 11.7b: a csv takes the first visible Sheet, or the one asked by name
// or index; the Sheets left out are in the report only if the caller did not
// choose.
#[test]
fn a_csv_takes_one_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let source = files::fixture("sheets.xlsx");
    let target = dir.path().join("to.csv");
    let report = convert(&source, &target).unwrap();
    assert_eq!(counts(&report), [(LossReason::Sheet, 6)]);
    let first = report.losses()[0].first();
    assert_eq!(first[0].location().sheet(), Some("Foglio con spazi"));
    let by_default = text(&target);
    let mut reader = open_path(&source, ReadOptions::default()).unwrap();
    for (options, expected) in [
        (ConvertOptions::default().csv_sheet(0), "first"),
        (ConvertOptions::default().csv_sheet("HIDDEN"), "hidden"),
    ] {
        let report = convert_path(&source, &target, options.strict(true)).unwrap();
        assert!(report.is_empty(), "{expected}");
        reader.select_sheet(expected).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        let (_, cell) = row.cells().next().unwrap();
        let Value::String(content) = cell.value() else {
            panic!("{expected}: {:?}", cell.value());
        };
        assert!(text(&target).contains(content), "{expected}");
        assert_eq!(text(&target) == by_default, expected == "first");
    }
    let missing = ConvertOptions::default().csv_sheet("nothing");
    let error = convert_path(&source, &target, missing).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// #827 11.7a: a hidden Sheet stays hidden.
#[test]
fn the_visibility_of_the_sheets_is_kept() {
    let visibilities = [SheetVisibility::Hidden, SheetVisibility::Visible];
    for from in WORKBOOKS {
        for to in WORKBOOKS {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join(format!("from.{}", extension(from)));
            let target = dir.path().join(format!("to.{}", extension(to)));
            let mut writer = create_path(&source, WriteOptions::default()).unwrap();
            for (name, visibility) in ["One", "Two"].into_iter().zip(visibilities) {
                let options = SheetOptions::default().visibility(visibility);
                writer.start_sheet(name, options).unwrap();
            }
            writer.finish().unwrap();
            assert!(convert(&source, &target).unwrap().is_empty());
            let mut reader = open_path(&target, ReadOptions::default()).unwrap();
            let sheets = reader.sheets().unwrap().iter();
            let read: Vec<_> = sheets.map(SheetInfo::visibility).collect();
            assert_eq!(read, visibilities, "{from:?} {to:?}");
        }
    }
}

/// An xlsx at `dir/name` with a Sheet of each of `visibilities`, named by its
/// position.
fn sheets_file(dir: &TempDir, name: &str, visibilities: &[SheetVisibility]) -> PathBuf {
    let path = dir.path().join(name);
    let mut writer = create_path(&path, WriteOptions::default()).unwrap();
    for (at, &visibility) in visibilities.iter().enumerate() {
        let options = SheetOptions::default().visibility(visibility);
        writer.start_sheet(&format!("S{at}"), options).unwrap();
    }
    writer.finish().unwrap();
    path
}

fn visibilities_of(path: &Path) -> Vec<SheetVisibility> {
    let mut reader = open_path(path, ReadOptions::default()).unwrap();
    let sheets = reader.sheets().unwrap().iter();
    sheets.map(SheetInfo::visibility).collect()
}

// #827 11.7a: the copy of a Workbook without a visible worksheet shows the
// first one, which is a loss; a csv has no visibility to lose.
#[test]
fn the_first_sheet_is_shown_if_none_is() {
    use SheetVisibility::{Hidden, VeryHidden, Visible};
    let dir = tempfile::tempdir().unwrap();
    let source = sheets_file(&dir, "from.xlsx", &[VeryHidden, Hidden, Visible]);
    let last = "<sheet name=\"S2\" sheetId=\"3\"";
    let hidden = format!("{last} state=\"hidden\"");
    patch(&source, "xl/workbook.xml", (last, &hidden));
    for to in WORKBOOKS {
        let target = dir.path().join(format!("to.{}", extension(to)));
        let strict = ConvertOptions::default().strict(true);
        let error = convert_path(&source, &target, strict).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert_eq!(place(&error), (Some("S0"), None, None));
        assert!(!target.exists());

        let report = convert(&source, &target).unwrap();
        assert_eq!(counts(&report), [(LossReason::Visibility, 1)], "{to:?}");
        assert_eq!(
            place(&report.losses()[0].first()[0]),
            (Some("S0"), None, None)
        );
        assert_eq!(visibilities_of(&target), [Visible, Hidden, Hidden]);
    }
    let report = convert(&source, &dir.path().join("to.csv")).unwrap();
    assert_eq!(counts(&report), [(LossReason::Sheet, 2)]);
}

// #827 11.7a: a chartsheet, which is not copied, is not a visible Sheet of
// the copy.
#[test]
fn a_visible_sheet_that_is_not_copied_does_not_count() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    std::fs::copy(files::fixture("sheet-kinds.xlsx"), &source).unwrap();
    let mut reader = open_path(&source, ReadOptions::default()).unwrap();
    let worksheets: Vec<String> = reader
        .sheets()
        .unwrap()
        .iter()
        .filter(|sheet| sheet.kind() == SheetKind::Worksheet)
        .map(|sheet| sheet.name().to_owned())
        .collect();
    drop(reader);
    for name in &worksheets {
        let old = format!("<sheet name=\"{name}\"");
        let new = format!("{old} state=\"hidden\"");
        patch(&source, "xl/workbook.xml", (&old, &new));
    }
    let target = dir.path().join("to.xlsx");
    let report = convert(&source, &target).unwrap();
    assert!(counts(&report).contains(&(LossReason::Visibility, 1)));
    assert_eq!(visibilities_of(&target)[0], SheetVisibility::Visible);
}

fn active_of(path: &Path) -> usize {
    let mut reader = open_path(path, ReadOptions::default()).unwrap();
    reader.active_sheet().unwrap()
}

// User decision (#827 11.12a): the active Sheet stays the same, and if it is
// hidden the first visible one is active.
#[test]
fn the_active_sheet_is_kept_unless_it_is_hidden() {
    use SheetVisibility::{Hidden, Visible};
    for from in WORKBOOKS {
        for to in WORKBOOKS {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join(format!("from.{}", extension(from)));
            let target = dir.path().join(format!("to.{}", extension(to)));
            let mut writer = create_path(&source, WriteOptions::default()).unwrap();
            for name in ["One", "Two", "Three"] {
                let options = SheetOptions::default().active(name == "Three");
                writer.start_sheet(name, options).unwrap();
            }
            writer.finish().unwrap();
            assert!(convert(&source, &target).unwrap().is_empty());
            assert_eq!(active_of(&target), 2, "{from:?} {to:?}");
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let source = sheets_file(&dir, "from.xlsx", &[Hidden, Visible, Hidden, Visible]);
    let views = ("activeTab=\"1\"", "activeTab=\"2\"");
    patch(&source, "xl/workbook.xml", views);
    assert_eq!(active_of(&source), 2);
    for to in WORKBOOKS {
        let target = dir.path().join(format!("to.{}", extension(to)));
        assert!(convert(&source, &target).unwrap().is_empty());
        assert_eq!(active_of(&target), 1, "{to:?}");
    }
}

// #827 11.12b.
#[test]
fn the_frozen_panes_are_copied() {
    for from in WORKBOOKS {
        for to in WORKBOOKS {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join(format!("from.{}", extension(from)));
            let target = dir.path().join(format!("to.{}", extension(to)));
            let panes = [(1, 0), (0, 0), (2, 3)];
            let mut writer = create_path(&source, WriteOptions::default()).unwrap();
            for (name, (rows, columns)) in ["One", "Two", "Three"].into_iter().zip(panes) {
                let options = SheetOptions::default().frozen_panes(rows, columns);
                writer.start_sheet(name, options).unwrap();
                writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
            }
            writer.finish().unwrap();
            assert!(convert(&source, &target).unwrap().is_empty());
            let mut reader = open_path(&target, ReadOptions::default()).unwrap();
            for (index, expected) in panes.into_iter().enumerate() {
                reader.select_sheet(index).unwrap();
                while reader.next_row().unwrap().is_some() {}
                assert_eq!(reader.frozen_panes().unwrap(), expected, "{from:?} {to:?}");
            }
        }
    }
}

// #827 11.12d: also towards a csv, which has none, nothing is lost.
#[test]
fn the_page_orientation_is_copied() {
    let sheets = [
        ("One", Some(PageOrientation::Landscape)),
        ("Two", None),
        ("Three", Some(PageOrientation::Portrait)),
    ];
    for from in WORKBOOKS {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join(format!("from.{}", extension(from)));
        let mut writer = create_path(&source, WriteOptions::default()).unwrap();
        for (name, orientation) in sheets {
            let options = SheetOptions::default();
            let options = orientation.map_or(options, |one| options.page_orientation(one));
            writer.start_sheet(name, options).unwrap();
            writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
        }
        writer.finish().unwrap();
        for to in WORKBOOKS {
            let target = dir.path().join(format!("to.{}", extension(to)));
            assert!(convert(&source, &target).unwrap().is_empty());
            let mut reader = open_path(&target, ReadOptions::default()).unwrap();
            for (index, (_, expected)) in sheets.into_iter().enumerate() {
                reader.select_sheet(index).unwrap();
                while reader.next_row().unwrap().is_some() {}
                let found = reader.page_orientation().unwrap();
                assert_eq!(found, expected, "{from:?} {to:?}");
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    let mut writer = create_path(&source, WriteOptions::default()).unwrap();
    let options = SheetOptions::default().page_orientation(PageOrientation::Landscape);
    writer.start_sheet("One", options).unwrap();
    writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    writer.finish().unwrap();
    let losses = convert(&source, &dir.path().join("to.csv")).unwrap();
    assert!(losses.is_empty());
}

// User decision (#827 11.12b): no data is lost, so it is not a loss.
#[test]
fn frozen_panes_that_the_target_cannot_hold_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    let mut writer = create_path(&source, WriteOptions::default()).unwrap();
    for (name, rows, columns) in [("rows", 65_536, 1), ("columns", 1, 256)] {
        let options = SheetOptions::default().frozen_panes(rows, columns);
        writer.start_sheet(name, options).unwrap();
    }
    writer.finish().unwrap();
    let target = dir.path().join("to.xls");
    assert!(convert(&source, &target).unwrap().is_empty());
    let mut reader = open_path(&target, ReadOptions::default()).unwrap();
    for index in 0..2 {
        reader.select_sheet(index).unwrap();
        assert!(reader.next_row().unwrap().is_none());
        assert_eq!(reader.frozen_panes().unwrap(), (0, 0), "{index}");
    }
}

// User decision (#827 11.12a): when the active Sheet is a chartsheet, which is
// not copied, the first visible one is active, and only the skipped Sheets are
// losses.
#[test]
fn an_active_chartsheet_leaves_the_first_visible_sheet_active() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    std::fs::copy(files::fixture("sheet-kinds.xlsx"), &source).unwrap();
    let views = ("<workbookView ", "<workbookView activeTab=\"1\" ");
    patch(&source, "xl/workbook.xml", views);
    assert_eq!(active_of(&source), 1);
    for to in WORKBOOKS {
        let target = dir.path().join(format!("to.{}", extension(to)));
        let report = convert(&source, &target).unwrap();
        assert_eq!(counts(&report), [(LossReason::Sheet, 2)], "{to:?}");
        assert_eq!(active_of(&target), 0, "{to:?}");
    }
}

// #827 11.7a: ods has no very hidden Sheet: it is hidden, which the user can
// show again.
#[test]
fn a_very_hidden_sheet_is_a_loss_in_ods() {
    use SheetVisibility::{Hidden, VeryHidden, Visible};
    let dir = tempfile::tempdir().unwrap();
    let source = sheets_file(&dir, "from.xlsx", &[Visible, VeryHidden, Hidden]);
    let target = dir.path().join("to.ods");
    let report = convert(&source, &target).unwrap();
    assert_eq!(counts(&report), [(LossReason::Visibility, 1)]);
    assert_eq!(
        place(&report.losses()[0].first()[0]),
        (Some("S1"), None, None)
    );
    assert_eq!(visibilities_of(&target), [Visible, Hidden, Hidden]);

    let target = dir.path().join("to.xls");
    assert!(convert(&source, &target).unwrap().is_empty());
    assert_eq!(visibilities_of(&target), [Visible, VeryHidden, Hidden]);
}

// #827 11.7b: the Sheets that are not worksheets are skipped and reported;
// a csv never takes one.
#[test]
fn only_worksheets_are_converted() {
    let dir = tempfile::tempdir().unwrap();
    let source = files::fixture("sheet-kinds.xls");
    let target = dir.path().join("to.xlsx");
    let report = convert(&source, &target).unwrap();
    assert_eq!(counts(&report), [(LossReason::Sheet, 3)]);
    let mut reader = open_path(&target, ReadOptions::default()).unwrap();
    let sheets = reader.sheets().unwrap().iter();
    let sheets: Vec<_> = sheets.map(|sheet| sheet.name().to_owned()).collect();
    assert_eq!(sheets, ["work1", "work2"]);
    let chart = ConvertOptions::default().csv_sheet("chart");
    let error = convert_path(&source, dir.path().join("to.csv"), chart).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §6: a Workbook without worksheets is `Usage`, with `strict` too.
#[test]
fn a_workbook_of_charts_only_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = std::fs::read(files::fixture("sheet-kinds.xls")).unwrap();
    for name in [b"\x05\x00work1", b"\x05\x00work2"] {
        // BoundSheet8, [MS-XLS] 2.4.28: the type is before the name, 2 a chart.
        let at = bytes.windows(name.len()).position(|found| found == name);
        bytes[at.unwrap() - 1] = 2;
    }
    let source = dir.path().join("from.xls");
    std::fs::write(&source, bytes).unwrap();
    for (to, strict) in ["to.xlsx", "to.csv"]
        .into_iter()
        .flat_map(|to| [(to, false), (to, true)])
    {
        let target = dir.path().join(to);
        let options = ConvertOptions::default().strict(strict);
        let error = convert_path(&source, &target, options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{to} {strict}: {error}");
        assert!(!target.exists());
    }
}

// #827 11.7b: in a csv the Formulas, the Styles, the widths and the merged
// ranges are never there, so they are not losses.
#[test]
fn what_no_csv_holds_is_not_a_loss() {
    let dir = tempfile::tempdir().unwrap();
    let formula = CellInput::new(3.0).with_formula("=1+2");
    let source = row_file(&dir, "from.ods", vec![CellInput::new("a;b"), formula]);
    let target = dir.path().join("to.csv");
    let csv = CsvOptions::default().delimiter(';');
    let options = ConvertOptions::default()
        .write(WriteOptions::default().csv(csv))
        .strict(true);
    let report = convert_path(&source, &target, options).unwrap();
    assert!(report.is_empty());
    assert_eq!(text(&target), "\"a;b\";3\r\n");
}

// #827 11.11 R2: a csv takes no field and no row for a Cell with a Style
// only, and leaving it out is not a loss.
#[test]
fn a_csv_takes_nothing_for_a_cell_with_a_style_only() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    let target = dir.path().join("to.csv");
    let mut writer = create_path(&source, WriteOptions::default()).unwrap();
    let bold = writer
        .add_style(styled(|style| style.font.bold = Some(true)))
        .unwrap();
    let empty = CellInput::new(Value::Empty).with_style(bold);
    writer.start_sheet("Data", &[]).unwrap();
    let cells = [(0, CellInput::new(1.0)), (3, empty.clone())];
    writer.add_row(0, cells, None).unwrap();
    writer.add_row(4, [(0, empty)], None).unwrap();
    writer.finish().unwrap();

    let options = ConvertOptions::default().strict(true);
    let report = convert_path(&source, &target, options).unwrap();
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(text(&target), "1\r\n");
}

// #827 11.7b: the extension names a csv whose content names no File Format;
// the content still wins, and the csv options apply.
#[test]
fn a_csv_is_read_by_its_extension() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.CSV");
    std::fs::write(&source, "name;1,5\r\n").unwrap();
    let target = dir.path().join("to.xlsx");
    let csv = CsvOptions::default()
        .delimiter(';')
        .decimal_separator(',')
        .infer_types(true);
    let options = ConvertOptions::default().read(ReadOptions::default().csv(csv));
    convert_path(&source, &target, options).unwrap();
    let expected = [
        (0, "String(\"name\")".to_owned(), None),
        (1, "Number(1.5)".to_owned(), None),
    ];
    assert_eq!(row_of(&target), expected);

    let misnamed = dir.path().join("misnamed.csv");
    std::fs::copy(&target, &misnamed).unwrap();
    let again = dir.path().join("again.ods");
    convert(&misnamed, &again).unwrap();
    assert_eq!(row_of(&again), expected);

    let unknown = dir.path().join("from.txt");
    std::fs::write(&unknown, "a,b").unwrap();
    let error = convert(&unknown, &target).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
}

// #827 11.7b: the same file as source and target is a misuse, however its
// path is written.
#[test]
fn the_source_cannot_be_the_target() {
    let dir = tempfile::tempdir().unwrap();
    let source = row_file(&dir, "from.xlsx", vec![CellInput::new(1.0)]);
    let before = std::fs::read(&source).unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    for target in [source.clone(), dir.path().join("sub/../from.xlsx")] {
        let error = convert(&source, &target).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
    }
    assert_eq!(std::fs::read(&source).unwrap(), before);
}

/// An empty Workbook at `dir/name` with `properties`.
fn properties_file(dir: &TempDir, name: &str, properties: DocumentProperties) -> PathBuf {
    let path = dir.path().join(name);
    let options = WriteOptions::default().properties(properties);
    let mut writer = create_path(&path, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.finish().unwrap();
    path
}

fn properties_of(path: &Path) -> DocumentProperties {
    let mut reader = open_path(path, ReadOptions::default()).unwrap();
    reader.properties().unwrap()
}

// #827 11.7b, answer 1B: each Document Property given for writing replaces
// the one of the source, an empty text too; the others stay.
#[test]
fn a_given_document_property_replaces_that_of_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let mut properties = DocumentProperties::default();
    properties.title = Some("Old".into());
    properties.subject = Some("Costs".into());
    properties.author = Some("Ada".into());
    properties.created = Some(Timestamp::from_unix_seconds(1_000));
    properties.modified = Some(Timestamp::from_unix_seconds(2_000));
    properties.company = Some("Rossi".into());
    let custom = |name: &str, value| (name.to_owned(), PropertyValue::Number(value));
    properties.custom = vec![custom("Client", 1.0), custom("Order", 2.0)];
    let source = properties_file(&dir, "from.xlsx", properties);
    let mut given = DocumentProperties::default();
    given.custom = vec![custom("CLIENT", 3.0)];
    given.title = Some("New".into());
    given.author = Some(String::new());
    given.keywords = Some("a, b".into());
    given.modified = Some(Timestamp::from_unix_seconds(3_000));
    for name in ["to.xls", "to.xlsx", "to.ods"] {
        let target = dir.path().join(name);
        let write = WriteOptions::default().properties(given.clone());
        let options = ConvertOptions::default().write(write).strict(true);
        assert!(convert_path(&source, &target, options).unwrap().is_empty());
        let mut expected = DocumentProperties::default();
        expected.title = Some("New".into());
        expected.subject = Some("Costs".into());
        expected.author = Some(String::new());
        expected.keywords = Some("a, b".into());
        expected.created = Some(Timestamp::from_unix_seconds(1_000));
        expected.modified = Some(Timestamp::from_unix_seconds(3_000));
        expected.company = Some("Rossi".into());
        expected.custom = vec![custom("CLIENT", 3.0), custom("Order", 2.0)];
        assert_eq!(properties_of(&target), expected, "{name}");
    }
}

// #827 11.7b: the Document Properties of the source that the target refuses
// are a loss, and only the given ones are written; given ones that it refuses
// are an error.
#[test]
fn refused_document_properties_are_a_loss() {
    let dir = tempfile::tempdir().unwrap();
    let mut properties = DocumentProperties::default();
    properties.title = Some("bell \u{7}".into());
    let source = properties_file(&dir, "from.xls", properties.clone());
    let target = dir.path().join("to.xlsx");
    let with = |given: &DocumentProperties| {
        let write = WriteOptions::default().properties(given.clone());
        ConvertOptions::default().write(write)
    };
    let mut given = DocumentProperties::default();
    for author in [None, Some("me".to_owned())] {
        given.author = author;
        let report = convert_path(&source, &target, with(&given)).unwrap();
        assert_eq!(counts(&report), [(LossReason::DocumentProperties, 1)]);
        assert_eq!(properties_of(&target), given);
        let error = convert_path(&source, &target, with(&given).strict(true)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
    }
    // The refused one is replaced: nothing is lost.
    given.title = Some("Bell".into());
    let report = convert_path(&source, &target, with(&given).strict(true)).unwrap();
    assert!(report.is_empty());
    assert_eq!(properties_of(&target), given);

    let error = convert_path(&source, &target, with(&properties)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
}

/// A Workbook at `path` with the Normal font `font`, a column A 20 characters
/// wide and the others 12.
fn normal_font_file(path: &Path, (name, size): (&str, f64)) {
    let options = WriteOptions::default().normal_font(name, size);
    let mut writer = create_path(path, options).unwrap();
    let sheet = SheetOptions::default()
        .column_widths(&[(0, 20.0)])
        .default_column_width(12.0);
    writer.start_sheet("Data", sheet).unwrap();
    writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    writer.finish().unwrap();
}

/// The width of column A of the first Sheet, and the default one, in pixels.
fn widths_of(path: &Path) -> (Option<u16>, Option<u16>) {
    let mut reader = open_path(path, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    while reader.next_row().unwrap().is_some() {}
    let widths = reader.column_widths().unwrap();
    (widths.get_pixels(0), widths.default_width_pixels())
}

/// The part with the Normal font of the xlsx or ods at `path`.
fn styles_part(path: &Path) -> String {
    let parts = package::parts(&std::fs::read(path).unwrap());
    let is_styles = |name: &str| name == "xl/styles.xml" || name == "styles.xml";
    let part = parts.into_iter().find(|(name, _)| is_styles(name));
    part.unwrap().1
}

// #827 11.7b, answer 5A of 11.3c: the target has the Normal font of the
// source, unless the caller chooses one, and the widths keep their pixels:
// with Verdana 10, whose digits are 8 px wide, 20 characters are 165 px and
// 12 are 101.
#[test]
fn the_normal_font_and_the_default_width_are_kept() {
    for from in WORKBOOKS {
        for to in WORKBOOKS {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join(format!("from.{}", extension(from)));
            let target = dir.path().join(format!("to.{}", extension(to)));
            normal_font_file(&source, ("Verdana", 10.0));
            assert!(convert(&source, &target).unwrap().is_empty());
            assert_eq!(
                widths_of(&target),
                (Some(165), Some(101)),
                "{from:?} {to:?}"
            );

            // The name and the size, also through `to` and back to xml.
            normal_font_file(&source, ("Georgia", 13.0));
            convert(&source, &target).unwrap();
            let xlsx = dir.path().join("back.xlsx");
            convert(&target, &xlsx).unwrap();
            let styles = styles_part(&xlsx);
            assert!(styles.contains("<sz val=\"13\"/>"), "{styles}");
            assert!(styles.contains("<name val=\"Georgia\"/>"), "{styles}");
            let ods = dir.path().join("back.ods");
            convert(&target, &ods).unwrap();
            let styles = styles_part(&ods);
            assert!(styles.contains("fo:font-size=\"13pt\""), "{styles}");
            assert!(styles.contains("Georgia"), "{styles}");

            let write = WriteOptions::default().normal_font("Arial", 11.0);
            let options = ConvertOptions::default().write(write);
            convert_path(&source, &xlsx, options).unwrap();
            let styles = styles_part(&xlsx);
            assert!(styles.contains("<name val=\"Arial\"/>"), "{styles}");
            assert!(!styles.contains("Georgia"), "{styles}");
        }
    }
}

// #827 11.11 R5, user decision: the part of the Normal font that the caller
// does not give, its name or its size, is that of the source.
#[test]
fn half_a_normal_font_keeps_the_other_half_of_the_source() {
    for from in WORKBOOKS {
        for to in WORKBOOKS {
            for (name, size, expected) in [
                (None, Some(12.0), ("Aptos Narrow", "12")),
                (Some("Arial"), None, ("Arial", "11")),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let source = dir.path().join(format!("from.{}", extension(from)));
                let target = dir.path().join(format!("to.{}", extension(to)));
                normal_font_file(&source, ("Aptos Narrow", 11.0));
                let write = WriteOptions::default().normal_font_parts(name.map(Into::into), size);
                let options = ConvertOptions::default().write(write);
                assert!(convert_path(&source, &target, options).unwrap().is_empty());
                let xlsx = dir.path().join("back.xlsx");
                convert(&target, &xlsx).unwrap();
                let styles = styles_part(&xlsx);
                let (name, size) = expected;
                assert!(
                    styles.contains(&format!("<name val=\"{name}\"/>"))
                        && styles.contains(&format!("<sz val=\"{size}\"/>")),
                    "{from:?} {to:?}: {styles}"
                );
            }
        }
    }
}

/// The xlsx at `path` with `old` replaced by `new` in the part `name`.
fn patch(path: &Path, name: &str, (old, new): (&str, &str)) {
    let parts = package::parts(&std::fs::read(path).unwrap());
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for (part, text) in parts {
        let options = zip::write::SimpleFileOptions::DEFAULT;
        zip.start_file(part.as_str(), options).unwrap();
        let patched = part == name;
        assert!(!patched || text.contains(old), "{text}");
        let text = if patched {
            text.replace(old, new)
        } else {
            text
        };
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

// Spec §6 (user decision, #827 11.7f): a broken part of what is not read
// does not stop the conversion, not even with `strict`; the report says that
// the count is incomplete.
#[test]
fn a_broken_unread_part_makes_the_count_incomplete() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    std::fs::copy(files::fixture("strict-transitional.xlsx"), &source).unwrap();
    let target = dir.path().join("to.xls");
    let report = convert(&source, &target).unwrap();
    assert_eq!(report.unread_contents(), [(UnreadContent::Chart, 1)]);
    assert!(!report.unread_contents_incomplete());

    patch(&source, "xl/drawings/drawing1.xml", ("</xdr:wsDr>", ""));
    let report = convert(&source, &target).unwrap();
    assert_eq!(report.unread_contents(), [(UnreadContent::Chart, 1)]);
    assert!(report.unread_contents_incomplete());

    // Nothing is lost and nothing counted, but without the manifest there may
    // be a chart.
    let source = row_file(&dir, "from.ods", vec![CellInput::new(1.0)]);
    let parts = package::parts(&std::fs::read(&source).unwrap());
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&source).unwrap());
    for (part, text) in parts {
        if part != "META-INF/manifest.xml" {
            let options = zip::write::SimpleFileOptions::DEFAULT;
            zip.start_file(part.as_str(), options).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
    }
    zip.finish().unwrap();
    let strict = ConvertOptions::default().strict(true);
    let report = convert_path(&source, &target, strict).unwrap();
    assert!(report.losses().is_empty());
    assert_eq!(report.unread_contents(), []);
    assert!(report.unread_contents_incomplete());
    assert!(!report.is_empty());
}

// #827 11.7b: a Style the target refuses loses its Number Format and keeps
// the rest; with `StyleFidelity::Strict` it is an error.
#[test]
fn a_refused_style_keeps_what_it_can() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    let mut writer = create_path(&source, WriteOptions::default()).unwrap();
    let style = writer
        .add_style(styled(|style| {
            style.font.bold = Some(true);
            style.number_format = Some("0.000".into());
        }))
        .unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for row in 0..2 {
        let cell = CellInput::new(1.0).with_style(style);
        writer.add_row(row, [(2, cell)], None).unwrap();
    }
    writer.finish().unwrap();
    patch(&source, "xl/styles.xml", ("0.000", "gg/mm/aaaa"));
    let target = dir.path().join("to.ods");
    let report = convert(&source, &target).unwrap();
    // One Style of two Cells, at the first of them.
    assert_eq!(counts(&report), [(LossReason::Style, 1)]);
    let first = &report.losses()[0].first()[0];
    assert_eq!(place(first), (Some("Data"), Some(0), Some(2)));
    let mut reader = open_path(&target, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let style = reader.next_row().unwrap().unwrap().get(2).unwrap().style();
    // The source reads a date there, which gets the default Number Format of
    // a date.
    let expected = styled(|style| {
        style.font.bold = Some(true);
        style.number_format = Some("m/d/yyyy".into());
    });
    assert_eq!(*reader.style(style).unwrap(), expected);

    let write = WriteOptions::default().style_fidelity(StyleFidelity::Strict);
    let options = ConvertOptions::default().write(write);
    let error = convert_path(&source, &target, options).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
}

// #827 11.7b: `strict` asks for faithful Styles too: a hair border,
// which ods does not tell from a thin one, is approximated without it.
#[test]
fn strict_refuses_an_approximated_style() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    let mut writer = create_path(&source, WriteOptions::default()).unwrap();
    let style = writer
        .add_style(styled(|style| {
            style.borders = Borders::all(BorderStyle::Hair, None);
        }))
        .unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cell = CellInput::new(1.0).with_style(style);
    writer.add_row(0, [(0, cell)], None).unwrap();
    writer.finish().unwrap();
    let target = dir.path().join("to.ods");
    assert!(convert(&source, &target).unwrap().is_empty());
    let strict = ConvertOptions::default().strict(true);
    let error = convert_path(&source, &target, strict).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    assert_eq!(place(&error), (Some("Data"), Some(0), Some(0)));
}

// #827 11.7b: a merged range past the grid of the target, with no Cell
// there, is dropped and reported.
#[test]
fn a_refused_merged_range_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    let mut writer = create_path(&source, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.merge_cells(range("A1:B2")).unwrap();
    writer.merge_cells(range("XFA3:XFB3")).unwrap();
    writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    writer.finish().unwrap();
    let target = dir.path().join("to.xls");
    let report = convert(&source, &target).unwrap();
    assert_eq!(counts(&report), [(LossReason::MergedRange, 1)]);
    let first = &report.losses()[0].first()[0];
    assert_eq!(place(first), (Some("Data"), Some(2), Some(16_380)));
    let mut reader = open_path(&target, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    while reader.next_row().unwrap().is_some() {}
    assert_eq!(reader.merged_ranges().unwrap(), [range("A1:B2")]);
}

// #827 11.7b: a Cell past the grid of the target stops the conversion: data
// is never cut. A Formula without a Cached Result is data too.
#[test]
fn a_cell_past_the_grid_is_an_error() {
    let formula = || CellInput::new(Value::Empty).with_formula("=1+1");
    for (row, column, cell) in [
        (0, 256, CellInput::new(1.0)),
        (0, 256, formula()),
        (65_536, 0, CellInput::new(1.0)),
        (65_536, 0, formula()),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("from.xlsx");
        let mut writer = create_path(&source, WriteOptions::default()).unwrap();
        writer.start_sheet("Data", &[]).unwrap();
        writer.add_row(row, [(column, cell)], None).unwrap();
        writer.finish().unwrap();
        let error = convert(&source, &dir.path().join("to.xls")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{row} {column}");
        assert_eq!(names(&dir), ["from.xlsx"]);
    }
}

// #827 11.11 R1: a Cell with a Style only past the grid of an xls is left
// out and is not a loss, whatever its Style; the ones inside stay.
#[test]
fn a_style_only_past_the_grid_is_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    let target = dir.path().join("to.xls");
    let mut writer = create_path(&source, WriteOptions::default()).unwrap();
    let bold = writer
        .add_style(styled(|style| style.font.bold = Some(true)))
        .unwrap();
    let refused = writer
        .add_style(styled(|style| style.number_format = Some("0.000".into())))
        .unwrap();
    let empty = |style| CellInput::new(Value::Empty).with_style(style);
    writer.start_sheet("Data", &[]).unwrap();
    let cells = [
        (0, CellInput::new(1.0)),
        (255, empty(bold)),
        (256, empty(bold)),
        (257, empty(refused)),
    ];
    writer.add_row(0, cells, None).unwrap();
    writer.add_row(1, [(256, empty(bold))], None).unwrap();
    writer.add_row(65_535, [(0, empty(bold))], None).unwrap();
    writer.add_row(65_536, [(0, empty(bold))], None).unwrap();
    writer.finish().unwrap();
    patch(&source, "xl/styles.xml", ("0.000", "gg/mm/aaaa"));

    let options = ConvertOptions::default().strict(true);
    let report = convert_path(&source, &target, options).unwrap();
    assert!(report.is_empty(), "{report:?}");
    let mut reader = open_path(&target, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut present = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        present.extend(row.cells().map(|(column, _)| (row.index(), column)));
    }
    assert_eq!(present, [(0, 0), (0, 255), (65_535, 0)]);
}

// #827 11.7c: an Error Value the target cannot store becomes `#VALUE!`, as
// Excel writes for older versions, and is in the report; the others stay.
#[test]
fn an_error_value_the_target_refuses_becomes_value() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.csv");
    std::fs::write(&source, "#CALC!,#GETTING_DATA,#N/A,#SPILL!\r\n").unwrap();
    let options = || {
        let csv = CsvOptions::default().infer_types(true);
        ConvertOptions::default().read(ReadOptions::default().csv(csv))
    };
    let codes = |codes: [&str; 4]| {
        let cells = (0..).zip(codes);
        let cells = cells.map(|(column, code)| (column, format!("Error({code})"), None));
        cells.collect::<Vec<_>>()
    };
    let classic = codes(["Value", "GettingData", "Na", "Value"]);
    let ods = codes(["Value", "Value", "Na", "Value"]);
    for (name, expected, refused) in [
        ("to.xls", &classic, vec![0, 3]),
        ("to.xlsx", &classic, vec![0, 3]),
        ("to.ods", &ods, vec![0, 1, 3]),
    ] {
        let target = dir.path().join(name);
        let report = convert_path(&source, &target, options()).unwrap();
        assert_eq!(row_of(&target), *expected, "{name}");
        let count = refused.len() as u64;
        assert_eq!(counts(&report), [(LossReason::ErrorValue, count)]);
        let first = report.losses()[0].first();
        assert!(first[0].to_string().contains("#CALC!"), "{}", first[0]);
        let columns: Vec<_> = first.iter().map(|loss| place(loss).2.unwrap()).collect();
        assert_eq!(columns, refused, "{name}");
        let error = convert_path(&source, &target, options().strict(true)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert_eq!(place(&error).2, Some(0));
    }
    // A csv holds every code.
    let target = dir.path().join("to.csv");
    convert_path(&source, &target, options().strict(true)).unwrap();
    assert_eq!(text(&target), text(&source));
}

// #827 11.7c: the same for a Cached Result, whose Formula stays: the
// `#SPILL!` and `#CALC!` of Excel desktop, two with a Formula and two without.
#[test]
fn a_formula_stays_when_its_error_value_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("to.xlsx");
    let report = convert(&files::fixture("rich-errors.xlsx"), &target).unwrap();
    assert_eq!(counts(&report), [(LossReason::ErrorValue, 4)]);
    let mut reader = open_path(&target, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut errors = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        if [1, 3, 5, 6].contains(&row.index()) {
            let cell = row.get(1).unwrap();
            assert_eq!(cell.value(), Value::Error(ErrorValue::Value));
            errors.push(cell.formula().map(std::borrow::Cow::into_owned));
        }
    }
    let formula = |text: &str| Some(text.to_owned());
    let expected = [
        formula("=SEQUENCE(1,2)"),
        formula("=FILTER(D2:D4,D2:D4>100)"),
        None,
        None,
    ];
    assert_eq!(errors, expected);
}

// #827 11.7c: a Formula with a defined name, which no Writer writes, leaves
// its Value; a parameter of LET in its scope is no defined name.
#[test]
fn a_formula_with_a_defined_name_leaves_its_value() {
    let dir = tempfile::tempdir().unwrap();
    let formulas = [
        "=1+Rate",
        "=LET(x,1,x)",
        "=SUM(Data!Local)",
        "=A5+1",
        "=LET(x,1,Rate)",
        "=LET(x,x,1)",
    ];
    let cells = formulas.map(|formula| CellInput::new(7.0).with_formula(formula));
    let source = row_file(&dir, "from.xlsx", cells.to_vec());
    for to in WORKBOOKS {
        let target = dir.path().join(format!("to.{}", extension(to)));
        let report = convert(&source, &target).unwrap();
        // xls has no LET.
        let kept: &[usize] = if to == Format::Xls { &[3] } else { &[1, 3] };
        let written = row_of(&target);
        for (index, (_, value, formula)) in written.iter().enumerate() {
            assert_eq!(value, "Number(7.0)");
            let expected = kept.contains(&index).then_some(formulas[index]);
            assert_eq!(formula.as_deref(), expected, "{to:?}");
        }
        let lost = (formulas.len() - kept.len()) as u64;
        assert_eq!(counts(&report), [(LossReason::Formula, lost)]);
        let first = &report.losses()[0].first()[0];
        assert_eq!(place(first), (Some("Data"), Some(0), Some(0)));
        let formula = first.formula().unwrap();
        assert_eq!(formula.reason(), FormulaErrorReason::UnsupportedReference);
        assert_eq!(formula.position(), Some(3));
        assert!(first.to_string().contains("Rate"), "{first}");
    }
}

// #827 11.7c, user decision: a call of a name that is no known function, such
// as a LAMBDA with a name or a function of a macro, leaves its Value; a call
// of a parameter in its scope stays, and so do `#`, `@` and a long text. So
// does a function newer than the table of Microsoft, which a file marks with
// `_xlfn.`; an xls has none of those.
#[test]
fn a_formula_that_calls_an_unknown_name_leaves_its_value() {
    let dir = tempfile::tempdir().unwrap();
    let long = format!("=\"{}\"", "a".repeat(300));
    let formulas = [
        "=1+MyFunction(A5)",
        "=SUM(A5,A6)",
        "=LET(f,LAMBDA(x,x+1),f(1))",
        "=LET(f,LAMBDA(x,x+1),f(1))+f(1)",
        "=SUM(A5#)",
        "=SUM(@A5:A6)",
        &long,
        "=_xlfn.XMATCH(A5,A6:A9)",
        "=_xlfn.XMATCH(A5,A6:A9)+MyFunction(A5)",
    ];
    let cells = formulas.map(|formula| CellInput::new(7.0).with_formula(formula));
    let source = row_file(&dir, "from.xlsx", cells.to_vec());
    for (to, kept) in [
        // What xls and ods do not have is a loss for itself.
        (Format::Xls, &[1][..]),
        (Format::Xlsx, &[1, 2, 4, 5, 6, 7]),
        (Format::Ods, &[1, 2, 7]),
    ] {
        let target = dir.path().join(format!("to.{}", extension(to)));
        let report = convert(&source, &target).unwrap();
        for (index, (_, value, formula)) in row_of(&target).iter().enumerate() {
            assert_eq!(value, "Number(7.0)");
            let expected = kept.contains(&index).then_some(formulas[index]);
            assert_eq!(formula.as_deref(), expected, "{to:?}");
        }
        let lost = (formulas.len() - kept.len()) as u64;
        assert_eq!(counts(&report), [(LossReason::Formula, lost)]);
        let first = &report.losses()[0].first()[0];
        assert_eq!(place(first), (Some("Data"), Some(0), Some(0)));
        let formula = first.formula().unwrap();
        assert_eq!(formula.reason(), FormulaErrorReason::UnavailableFunction);
        assert_eq!(formula.position(), Some(3));
        assert!(first.to_string().contains("MyFunction"), "{first}");
        let options = ConvertOptions::default().strict(true);
        convert_path(&source, &target, options).unwrap_err();
    }
}

// #827 11.7c, user decision: ods has `COM.MICROSOFT.` where the other File
// Formats have `_xlfn.`, so such a function comes back from an ods too.
#[test]
fn a_function_newer_than_the_table_goes_to_ods_and_back() {
    let dir = tempfile::tempdir().unwrap();
    let formula = "=_xlfn.XMATCH(A5,A6:A9)";
    let cell = CellInput::new(7.0).with_formula(formula);
    let source = row_file(&dir, "from.xlsx", vec![cell]);
    let ods = dir.path().join("to.ods");
    let back = dir.path().join("back.xlsx");
    assert_eq!(counts(&convert(&source, &ods).unwrap()), []);
    let parts = package::parts(&std::fs::read(&ods).unwrap());
    let content = parts.iter().find(|(name, _)| *name == "content.xml");
    let written = "\"of:=COM.MICROSOFT.XMATCH([.A5];[.A6:.A9])\"";
    assert!(content.unwrap().1.contains(written));
    assert_eq!(counts(&convert(&ods, &back).unwrap()), []);
    assert_eq!(row_of(&back)[0].2.as_deref(), Some(formula));
}

// #827 11.7c: a Formula that cites a Sheet the target does not have, such as
// a chart sheet left out, leaves its Value instead of failing at the end; one
// that cites a later Sheet, in any case, stays.
#[test]
fn a_formula_that_cites_a_sheet_not_written_leaves_its_value() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.xlsx");
    let mut writer = create_path(&source, WriteOptions::default()).unwrap();
    writer.start_sheet("One", &[]).unwrap();
    let formulas = ["=LATER!A1+1", "=1+Gone!A1", "=SUM(One:Gone!A1)"];
    let cells = formulas.map(|formula| CellInput::new(7.0).with_formula(formula));
    writer.add_row(0, (0..).zip(cells), None).unwrap();
    writer.start_sheet("Later", &[]).unwrap();
    writer.start_sheet("Gone", &[]).unwrap();
    writer.finish().unwrap();
    let renamed = ("name=\"Gone\"", "name=\"New\"");
    patch(&source, "xl/workbook.xml", renamed);
    for to in WORKBOOKS {
        let target = dir.path().join(format!("to.{}", extension(to)));
        let report = convert(&source, &target).unwrap();
        assert_eq!(counts(&report), [(LossReason::Formula, 2)], "{to:?}");
        let first = &report.losses()[0].first()[0];
        assert_eq!(place(first), (Some("One"), Some(0), Some(1)));
        let formula = first.formula().unwrap();
        assert_eq!(formula.reason(), FormulaErrorReason::MissingSheet);
        assert_eq!(formula.position(), Some(3));
        let written = row_of(&target);
        let kept = written[0].2.as_deref().unwrap();
        assert!(kept.eq_ignore_ascii_case("=LATER!A1+1"), "{to:?} {kept}");
        assert_eq!((&written[1].2, &written[2].2), (&None, &None), "{to:?}");
    }
}

// #827 11.7c, user decision: a Normal font of the source that the target
// refuses is a loss among the Styles, and the target has its own; it is an
// error where a refused Style is one, and when the caller asked for it.
#[test]
fn a_refused_normal_font_is_a_loss() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("from.ods");
    let long = "A font whose name is 32 letters.";
    for (font, size) in [("Verdana", 500.0), (long, 10.0)] {
        normal_font_file(&source, (font, size));
        for name in ["to.xls", "to.xlsx"] {
            let target = dir.path().join(name);
            let report = convert(&source, &target).unwrap();
            assert_eq!(counts(&report), [(LossReason::Style, 1)], "{font}");
            let first = &report.losses()[0].first()[0];
            assert_eq!(place(first), (None, None, None));
            let own = dir.path().join("own.ods");
            assert!(convert(&target, &own).unwrap().is_empty());
            assert!(!styles_part(&own).contains(font));

            let asked = WriteOptions::default().normal_font(font, size);
            let faithful = WriteOptions::default().style_fidelity(StyleFidelity::Strict);
            for options in [
                ConvertOptions::default().strict(true),
                ConvertOptions::default().write(faithful),
                ConvertOptions::default().write(asked),
            ] {
                convert_path(&source, &target, options).unwrap_err();
            }
            let given = WriteOptions::default().normal_font("Arial", 11.0);
            let options = ConvertOptions::default().write(given).strict(true);
            assert!(convert_path(&source, &target, options).unwrap().is_empty());

            // #827 11.11 R5, user decision: with the other part given by the
            // caller, that stays and the refused one is the format's: a loss.
            let (name_given, size_given, kept) = if font == long {
                (None, Some(12.0), "<sz val=\"12\"/>")
            } else {
                (Some("Arial".to_owned()), None, "<name val=\"Arial\"/>")
            };
            let half = WriteOptions::default().normal_font_parts(name_given, size_given);
            let options = ConvertOptions::default().write(half.clone());
            let report = convert_path(&source, &target, options).unwrap();
            assert_eq!(counts(&report), [(LossReason::Style, 1)], "{font}");
            let back = dir.path().join("back.xlsx");
            convert(&target, &back).unwrap();
            let styles = styles_part(&back);
            assert!(styles.contains(kept) && !styles.contains(font), "{styles}");
            assert!(!styles.contains("<sz val=\"500\"/>"), "{styles}");
            let options = ConvertOptions::default().write(half).strict(true);
            convert_path(&source, &target, options).unwrap_err();
        }
    }
}

// #827 11.9e: the runs of a Rich Text go with their Cell to every Workbook,
// also next to a Formula refused; a csv has the text.
#[test]
fn the_runs_of_a_rich_text_are_copied() {
    let mut bold = Font::default();
    bold.bold = Some(true);
    let rich = RichText::new([TextRun::new("Total "), TextRun::new("due").with_font(bold)]);
    let runs = |path: &Path| {
        let mut reader = open_path(path, ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        [0, 2].map(|column| row.get(column).unwrap().rich_text())
    };
    for from in WORKBOOKS {
        let dir = tempfile::tempdir().unwrap();
        // xls has no TEXTJOIN: its row is written twice.
        let formula = if from == Format::Xls {
            "=1+0"
        } else {
            "=TEXTJOIN(\"\",TRUE,A1)"
        };
        let source = row_file(
            &dir,
            &format!("from.{}", extension(from)),
            vec![
                CellInput::new(&rich),
                CellInput::new(1.0).with_formula(formula),
                CellInput::new(&rich),
            ],
        );
        for to in WORKBOOKS {
            let target = dir.path().join(format!("to.{}", extension(to)));
            let report = convert(&source, &target).unwrap();
            let lost = from != Format::Xls && to == Format::Xls;
            let expected = [(LossReason::Formula, 1)];
            assert_eq!(
                counts(&report),
                expected[..usize::from(lost)],
                "{from:?} {to:?}"
            );
            assert_eq!(runs(&target), runs(&source), "{from:?} {to:?}");
            assert!(runs(&target).iter().all(Option::is_some));
        }
        let csv = dir.path().join("to.csv");
        assert!(convert(&source, &csv).unwrap().is_empty());
        assert_eq!(text(&csv), "Total due,1,Total due\r\n");
    }
}

// #827 11.9e: the Font of a run that the target refuses costs the Cell all
// its runs, a loss of a Style for each such Cell; the others keep theirs.
#[test]
fn a_cell_whose_run_font_is_refused_keeps_the_text() {
    let mut long = Font::default();
    long.name = Some("A font name longer than 31 characters".to_owned());
    let mut bold = Font::default();
    bold.bold = Some(true);
    let refused = RichText::new([TextRun::new("a "), TextRun::new("b").with_font(long)]);
    let taken = RichText::new([TextRun::new("c "), TextRun::new("d").with_font(bold)]);
    let dir = tempfile::tempdir().unwrap();
    let cells = [&refused, &taken, &refused].map(CellInput::new);
    let source = row_file(&dir, "from.ods", cells.to_vec());
    for to in [Format::Xls, Format::Xlsx] {
        let target = dir.path().join(format!("to.{}", extension(to)));
        let report = convert(&source, &target).unwrap();
        assert_eq!(counts(&report), [(LossReason::Style, 2)], "{to:?}");
        let first = report.losses()[0].first();
        let columns: Vec<_> = first.iter().map(place).collect();
        let at = |column| (Some("Data"), Some(0), Some(column));
        assert_eq!(columns, [at(0), at(2)]);
        let mut reader = open_path(&target, ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        let cells: Vec<_> = row
            .cells()
            .map(|(_, cell)| (format!("{:?}", cell.value()), cell.rich_text().is_some()))
            .collect();
        let plain = ("String(\"a b\")".to_owned(), false);
        let rich = ("String(\"c d\")".to_owned(), true);
        assert_eq!(cells, [plain.clone(), rich, plain], "{to:?}");

        let faithful = WriteOptions::default().style_fidelity(StyleFidelity::Strict);
        for options in [
            ConvertOptions::default().strict(true),
            ConvertOptions::default().write(faithful),
        ] {
            let error = convert_path(&source, &target, options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{to:?}");
        }
    }
}

const PASSWORD: &str = "pàss€1";

/// A Workbook with a password in every File Format, and that password.
fn encrypted_sources(dir: &TempDir) -> [(PathBuf, &'static str); 3] {
    let ods = dir.path().join("from.ods");
    let mut writer = create_path(&ods, WriteOptions::default().password(PASSWORD)).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let cell = CellInput::new("encrypted");
    writer.add_row(0, [(0, cell)], None).unwrap();
    writer.finish().unwrap();
    [
        (files::fixture("protection-encrypted.xls"), "cellstream"),
        (files::fixture("protection-encrypted.xlsx"), "cellstream"),
        (ods, PASSWORD),
    ]
}

fn read_with(password: &str) -> ConvertOptions<'static> {
    ConvertOptions::default().read(ReadOptions::default().password(password))
}

// #827 11.8h, user decision: a protected file never becomes readable by a
// conversion, and what was at the target stays.
#[test]
fn an_encrypted_workbook_does_not_convert_in_clear() {
    let dir = tempfile::tempdir().unwrap();
    for (source, password) in encrypted_sources(&dir) {
        for to in ["csv", "xls", "xlsx", "ods"] {
            let target = dir.path().join(format!("to.{to}"));
            std::fs::write(&target, "before").unwrap();
            let error = convert_path(&source, &target, read_with(password)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{source:?} -> {to}");
            assert_eq!(
                error.to_string(),
                "the source has a password and the target would have none: give the target \
                 one, or choose to remove the password"
            );

            // Whoever does not know the password is told that first.
            let error = convert_path(&source, &target, read_with("wrong")).unwrap_err();
            assert!(error.is_wrong_password(), "{error}");
            let error = convert(&source, &target).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Encrypted);
            assert!(!error.is_wrong_password(), "{error}");
            assert_eq!(text(&target), "before");
        }
    }
}

// #827 11.8h, user decision: only on purpose, to csv and xls too, which hold
// no password; the target opens without one.
#[test]
fn a_password_is_removed_only_on_purpose() {
    let dir = tempfile::tempdir().unwrap();
    for (source, password) in encrypted_sources(&dir) {
        for to in ["csv", "xls", "xlsx", "ods"] {
            let target = dir.path().join(format!("to.{to}"));
            let options = read_with(password).remove_password(true);
            convert_path(&source, &target, options).unwrap();
            if to == "csv" {
                assert_eq!(text(&target), "encrypted\r\n");
            } else {
                assert_eq!(row_of(&target)[0].1, "String(\"encrypted\")", "{to}");
            }
        }
        // It is not a way in.
        let options = read_with("wrong").remove_password(true);
        let error = convert_path(&source, dir.path().join("to.xlsx"), options).unwrap_err();
        assert!(error.is_wrong_password(), "{error}");
    }
}

// #827 11.8h: a password for the target keeps it encrypted, with that one;
// csv and xls cannot hold it, and refuse it as a Writer does.
#[test]
fn an_encrypted_workbook_converts_to_one_with_a_password() {
    let dir = tempfile::tempdir().unwrap();
    for (source, password) in encrypted_sources(&dir) {
        for to in ["csv", "xls", "xlsx", "ods"] {
            let target = dir.path().join(format!("to.{to}"));
            let options = read_with(password).write(WriteOptions::default().password("new"));
            let converted = convert_path(&source, &target, options);
            if matches!(to, "csv" | "xls") {
                assert_eq!(converted.unwrap_err().kind(), ErrorKind::Usage, "{to}");
                assert!(!target.exists());
                continue;
            }
            converted.unwrap();
            let open =
                |password: &str| open_path(&target, ReadOptions::default().password(password));
            assert!(open(password).unwrap_err().is_wrong_password(), "{to}");
            let mut reader = open("new").unwrap();
            reader.select_sheet(0).unwrap();
            let row = reader.next_row().unwrap().unwrap();
            assert_eq!(row.get(0).unwrap().value(), Value::String("encrypted"));
        }
    }
}

// #827 11.8h, user decision: the two contradict each other, for a source
// with a password and for one without.
#[test]
fn removing_the_password_and_giving_one_is_usage() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("to.xlsx");
    for source in ["protection-encrypted.xlsx", "values.xlsx"] {
        let options = read_with("cellstream")
            .write(WriteOptions::default().password("new"))
            .remove_password(true);
        let error = convert_path(files::fixture(source), &target, options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{source}");
        assert_eq!(
            error.to_string(),
            "a password for the target and the removal of the password exclude each other"
        );
        assert!(!target.exists());
    }
}

// #827 11.8h: a source that opens without a password has none to protect,
// whatever password is given: one in clear, and one with the password that
// Excel tries by itself (spec §9.5).
#[test]
fn a_workbook_that_opens_without_a_password_converts_in_clear() {
    let dir = tempfile::tempdir().unwrap();
    let read_only = dir.path().join("read-only.xlsx");
    let write = WriteOptions::default().password("VelvetSweatshop");
    let mut writer = create_path(&read_only, write).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    writer.finish().unwrap();
    let clear = row_file(&dir, "clear.ods", vec![CellInput::new(1.0)]);
    let target = dir.path().join("to.xls");
    for source in [read_only, clear] {
        for options in [
            ConvertOptions::default(),
            ConvertOptions::default().remove_password(true),
            read_with("another"),
        ] {
            convert_path(&source, &target, options).unwrap();
            assert_eq!(row_of(&target)[0].1, "Number(1.0)", "{source:?}");
        }
    }
}
