//! Export of a Sheet to a data format (spec §6, #645) through the public
//! API: `export::json` on files, read back with `serde_json`.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::path::{Path, PathBuf};

use cellstream::export::{self, Database, ExportOptions};
use cellstream::{
    ArrayKind, CellInput, ConversionReport, Date, DateTime, Duration, Error, ErrorKind, ErrorValue,
    LossReason, ReadOptions, SheetOptions, SheetSelector, SheetVisibility, Style, Value,
    WriteOptions, create_path,
};
use tempfile::TempDir;

#[expect(dead_code, reason = "only `fixture` is used here")]
#[path = "common/files.rs"]
mod files;

/// The rows of a Sheet, each with its 0-based index and its Values from A.
type Rows<'a> = Vec<(u32, Vec<Value<'a>>)>;

/// A Workbook at `dir/name` of one Sheet `Data`.
fn file(dir: &TempDir, name: &str, options: WriteOptions, rows: Rows<'_>) -> PathBuf {
    let path = dir.path().join(name);
    let mut writer = create_path(&path, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    for (row, values) in rows {
        let cells = (0..).zip(values.into_iter().map(CellInput::new));
        writer.add_row(row, cells, None).unwrap();
    }
    writer.finish().unwrap();
    path
}

fn xlsx(dir: &TempDir, rows: Rows<'_>) -> PathBuf {
    file(dir, "from.xlsx", WriteOptions::default(), rows)
}

fn json(
    from: &Path,
    header_row: Option<u32>,
    options: ExportOptions,
) -> cellstream::Result<(String, ConversionReport)> {
    let to = from.with_extension("json");
    let report = export::json(from, &to, None, header_row, options)?;
    Ok((std::fs::read_to_string(to).unwrap(), report))
}

/// The rows of the only Sheet of the JSON of `from`, which loses nothing.
fn rows(from: &Path, header_row: Option<u32>) -> serde_json::Value {
    let (text, report) = json(from, header_row, ExportOptions::default()).unwrap();
    assert!(report.is_empty(), "{report:?}");
    let mut read: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(read["sheets"].as_array().unwrap().len(), 1);
    read["sheets"][0]["rows"].take()
}

/// The names of the fields for a header of `texts`, in order.
fn names(texts: &[&str]) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let header = texts.iter().map(|text| match *text {
        "" => Value::Empty,
        text => Value::String(text),
    });
    let from = xlsx(
        &dir,
        vec![
            (0, header.collect()),
            (1, vec![Value::Number(1.0); texts.len()]),
        ],
    );
    let (text, _) = json(&from, Some(0), ExportOptions::default()).unwrap();
    // serde_json sorts the keys of an object: they are taken from the text.
    let values = text.split_once("\"values\": {").unwrap().1;
    let values = values.split_once('}').unwrap().0;
    let fields = values.split(", ").map(|field| {
        let name = field.split_once(": ").unwrap().0;
        serde_json::from_str(name).unwrap()
    });
    fields.collect()
}

/// Where `error` is: its Sheet, row and column.
fn place(error: &Error) -> (Option<&str>, Option<u32>, Option<u16>) {
    let location = error.location();
    (location.sheet(), location.row(), location.column())
}

// #645: the form the user chose, one row per line.
#[test]
fn a_sheet_is_an_object_with_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let from = xlsx(
        &dir,
        vec![
            (0, vec!["Cliente".into(), "Totale".into()]),
            (1, vec!["Ada".into(), 12.5.into()]),
            (2, vec!["Bo".into(), true.into()]),
        ],
    );
    let (text, report) = json(&from, Some(0), ExportOptions::default()).unwrap();
    assert_eq!(
        text,
        r#"{"sheets": [{"name": "Data", "rows": [
  {"row": 2, "values": {"Cliente": "Ada", "Totale": 12.5}},
  {"row": 3, "values": {"Cliente": "Bo", "Totale": true}}
]}]}
"#
    );
    assert!(report.is_empty());
}

// #645: what is above the header is not exported, also when it is wider.
#[test]
fn the_rows_start_below_the_header() {
    let dir = tempfile::tempdir().unwrap();
    let from = xlsx(
        &dir,
        vec![
            (0, vec!["Report".into(), 1.0.into(), 2.0.into()]),
            (3, vec!["Name".into()]),
            (4, vec!["Ada".into()]),
        ],
    );
    let expected = serde_json::json!([{"row": 5, "values": {"Name": "Ada"}}]);
    assert_eq!(rows(&from, Some(3)), expected);
    // Past the end there is no row.
    for past in [5, u32::MAX] {
        assert_eq!(rows(&from, Some(past)), serde_json::json!([]));
    }
}

// #645: without a header the names are the letters, from the first row.
#[test]
fn without_a_header_the_names_are_the_letters() {
    let dir = tempfile::tempdir().unwrap();
    let from = xlsx(&dir, vec![(0, vec!["a".into(), Value::Empty, 1.0.into()])]);
    let expected = serde_json::json!([{"row": 1, "values": {"A": "a", "B": null, "C": 1}}]);
    assert_eq!(rows(&from, None), expected);
}

// #645: every row has the same fields, as many as the widest one, and an
// empty row is skipped.
#[test]
fn every_row_has_the_same_fields() {
    let dir = tempfile::tempdir().unwrap();
    let from = xlsx(
        &dir,
        vec![
            (0, vec!["A1".into()]),
            (1, vec![1.0.into()]),
            (2, vec![Value::Empty, Value::Empty]),
            (3, vec![Value::Empty, Value::Empty, 3.0.into()]),
        ],
    );
    let expected = serde_json::json!([
        {"row": 2, "values": {"A1": 1, "B": null, "C": null}},
        {"row": 4, "values": {"A1": null, "B": null, "C": 3}},
    ]);
    assert_eq!(rows(&from, Some(0)), expected);
}

// #645: an empty header is the letter of its column, a double one has a
// number.
#[test]
fn names_come_from_the_header() {
    assert_eq!(
        names(&["Totale", "", "Totale"]),
        ["Totale", "B", "Totale_2"]
    );
    assert_eq!(names(&["x", "x", "x"]), ["x", "x_2", "x_3"]);
    assert_eq!(names(&["a\"b", "x", "X"]), ["a\"b", "x", "X"]);
}

// User decision (#645, 2026-12-27): a name made for a double one is never
// the one of another column.
#[test]
fn a_made_name_is_not_taken() {
    assert_eq!(names(&["x", "x", "x_2"]), ["x", "x_3", "x_2"]);
    assert_eq!(names(&["B", "", "x"]), ["B", "B_2", "x"]);
}

// Many equal names take time in proportion to their number.
#[test]
fn a_header_of_equal_names_is_not_quadratic() {
    let names = names(&["x"].repeat(16_384));
    assert_eq!(names.last().unwrap(), "x_16384");
}

// User decision (#645, 2026-12-27): the header has the text of a Value that
// is no String, as in a csv.
#[test]
fn a_header_can_be_a_number_or_a_date() {
    let dir = tempfile::tempdir().unwrap();
    let date = Date::new(2026, 12, 25).unwrap();
    let time = Value::DateTime(DateTime::new(date, 10, 30, 0, 0).unwrap());
    let header = vec![2026.0.into(), Value::Date(date), true.into(), time];
    let row = vec![1.0.into(), 2.0.into(), 3.0.into(), 4.0.into()];
    let from = xlsx(&dir, vec![(0, header), (1, row)]);
    let expected = serde_json::json!([
        {"row": 2, "values": {"2026": 1, "2026-12-25": 2, "TRUE": 3, "2026-12-25 10:30:00": 4}},
    ]);
    assert_eq!(rows(&from, Some(0)), expected);
}

// #645: dates in ISO 8601, durations and Numbers as in a csv.
#[test]
fn values_have_their_text() {
    let dir = tempfile::tempdir().unwrap();
    let date = Date::new(2026, 12, 25).unwrap();
    let cells: Vec<(Value<'_>, &str)> = vec![
        (Value::Date(date), r#""2026-12-25""#),
        (
            Value::DateTime(DateTime::new(date, 10, 30, 0, 0).unwrap()),
            r#""2026-12-25T10:30:00""#,
        ),
        (
            Value::DateTime(DateTime::new(date, 10, 30, 0, 500_000).unwrap()),
            r#""2026-12-25T10:30:00.5""#,
        ),
        (
            Value::Duration(Duration::from_micros(131_400_000_000)),
            r#""36:30:00""#,
        ),
        (
            Value::Number(9_007_199_254_740_994.0),
            "9.007199254740994E+15",
        ),
        (Value::Number(1e-7), "1E-07"),
        (Value::Number(-7.0), "-7"),
        (Value::Bool(false), "false"),
        (
            Value::String("a\"b\\c\nd\te\u{1}\u{7f}è😀</"),
            "\"a\\\"b\\\\c\\nd\\te\\u0001\u{7f}è😀</\"",
        ),
    ];
    let (values, texts): (Vec<_>, Vec<_>) = cells.into_iter().unzip();
    let from = xlsx(&dir, vec![(0, values)]);
    let (text, _) = json(&from, None, ExportOptions::default()).unwrap();
    for (column, expected) in ('A'..).zip(texts) {
        let field = format!("\"{column}\": {expected}");
        assert!(text.contains(&field), "{field} is not in {text}");
    }
    serde_json::from_str::<serde_json::Value>(&text).unwrap();
}

// #645: an Error Value is null and a loss, the error with `strict`.
#[test]
fn an_error_value_is_null_and_a_loss() {
    let dir = tempfile::tempdir().unwrap();
    let from = xlsx(
        &dir,
        vec![(2, vec![1.0.into(), Value::Error(ErrorValue::Na)])],
    );
    let (text, report) = json(&from, None, ExportOptions::default()).unwrap();
    assert!(text.contains(r#"{"A": 1, "B": null}"#), "{text}");
    let losses = &report.losses()[0];
    assert_eq!(
        (losses.reason(), losses.count()),
        (LossReason::ErrorValue, 1)
    );
    assert_eq!(place(&losses.first()[0]), (Some("Data"), Some(2), Some(1)));

    let to = from.with_extension("json");
    std::fs::write(&to, "old").unwrap();
    let error = json(&from, None, ExportOptions::default().strict(true)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    assert_eq!(place(&error), (Some("Data"), Some(2), Some(1)));
    // A failed export leaves the file that was there, and no other.
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "old");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

// User decision (#645, 2026-12-27): the header has the code of an Error
// Value, which is then not lost, and a Cell with a Style only counts neither
// as a row nor as a column.
#[test]
fn an_error_in_the_header_and_styled_empty_cells() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("from.xlsx");
    let mut writer = create_path(&path, WriteOptions::default()).unwrap();
    let mut style = Style::default();
    style.font.bold = Some(true);
    let bold = writer.add_style(style).unwrap();
    let styled = || CellInput::new(Value::Empty).with_style(bold);
    writer.start_sheet("Data", &[]).unwrap();
    let na = CellInput::new(Value::Error(ErrorValue::Na));
    writer.add_row(0, [(0, na), (3, styled())], None).unwrap();
    writer.add_row(1, [(0, styled())], None).unwrap();
    let one = CellInput::new(1.0);
    writer.add_row(2, [(0, one), (5, styled())], None).unwrap();
    writer.finish().unwrap();
    let expected = serde_json::json!([{"row": 3, "values": {"#N/A": 1}}]);
    assert_eq!(rows(&path, Some(0)), expected);
}

// #645: the Sheet is chosen by name or index as in the Reader, the others
// are no loss; one that is not a worksheet is an error.
#[test]
fn the_sheet_is_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from.ods");
    let mut writer = create_path(&from, WriteOptions::default()).unwrap();
    for name in ["One", "Two"] {
        writer.start_sheet(name, &[]).unwrap();
        let cell = CellInput::new(name);
        writer.add_row(0, [(0, cell)], None).unwrap();
    }
    writer.finish().unwrap();
    let to = dir.path().join("to.json");
    for sheet in [SheetSelector::Index(1), SheetSelector::Name("two")] {
        let report = export::json(&from, &to, Some(sheet), None, ExportOptions::default()).unwrap();
        assert!(report.is_empty());
        let text = std::fs::read_to_string(&to).unwrap();
        assert!(text.contains(r#""name": "Two""#), "{text}");
        assert!(!text.contains("One"), "{text}");
    }
    let three = Some("Three".into());
    let missing = export::json(&from, &to, three, None, ExportOptions::default());
    assert_eq!(missing.unwrap_err().kind(), ErrorKind::Usage);
    let same = export::json(&from, &from, None, None, ExportOptions::default());
    assert_eq!(same.unwrap_err().kind(), ErrorKind::Usage);
    let kinds = files::fixture("sheet-kinds.xls");
    let chart = Some("chart".into());
    let chart = export::json(kinds, &to, chart, None, ExportOptions::default());
    assert_eq!(chart.unwrap_err().kind(), ErrorKind::Usage);
}

// #645: without a choice every worksheet is exported, the hidden ones too,
// with the same header row for all; each has its own fields.
#[test]
fn every_sheet_is_exported() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from.xlsx");
    let mut writer = create_path(&from, WriteOptions::default()).unwrap();
    for (name, visibility, columns) in [
        ("One", SheetVisibility::Visible, 1),
        ("Two", SheetVisibility::VeryHidden, 2),
        ("Empty", SheetVisibility::Hidden, 0),
    ] {
        let options = SheetOptions::default().visibility(visibility);
        writer.start_sheet(name, options).unwrap();
        for row in 0..2 {
            let cells = (0..columns).map(|column| (column, CellInput::new(name)));
            writer.add_row(row, cells, None).unwrap();
        }
    }
    writer.finish().unwrap();
    let (text, report) = json(&from, Some(0), ExportOptions::default()).unwrap();
    assert!(report.is_empty(), "{report:?}");
    let read: serde_json::Value = serde_json::from_str(&text).unwrap();
    let expected = serde_json::json!({"sheets": [
        {"name": "One", "rows": [{"row": 2, "values": {"One": "One"}}]},
        {"name": "Two", "rows": [{"row": 2, "values": {"Two": "Two", "Two_2": "Two"}}]},
        {"name": "Empty", "rows": []},
    ]});
    assert_eq!(read, expected);
}

/// A Workbook with two Formulas in the row 2, one of them without a Cached
/// Result in the last column, and none in the row 3.
fn formulas_file(dir: &TempDir) -> PathBuf {
    let path = dir.path().join("from.xlsx");
    let mut writer = create_path(&path, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let header = ["Name", "Total"].map(CellInput::new);
    writer.add_row(0, (0..).zip(header), None).unwrap();
    let cells = [
        CellInput::new("Ada"),
        CellInput::new(12.5).with_formula("=\"1\"&B1"),
        CellInput::new(Value::Empty).with_formula("=A1"),
    ];
    writer.add_row(1, (0..).zip(cells), None).unwrap();
    let cells = ["Bo", "none"].map(CellInput::new);
    writer.add_row(2, (0..).zip(cells), None).unwrap();
    let alone = CellInput::new(Value::Empty).with_formula("=A2");
    writer.add_row(3, [(0, alone)], None).unwrap();
    writer.finish().unwrap();
    path
}

// #645: the Formulas are beside the Values, only in the rows that have one.
// User decision (2026-12-27): one without a Cached Result makes a column and
// a row.
#[test]
fn the_formulas_are_beside_the_values() {
    let dir = tempfile::tempdir().unwrap();
    let (text, report) = json(&formulas_file(&dir), Some(0), ExportOptions::default()).unwrap();
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(
        text,
        r#"{"sheets": [{"name": "Data", "rows": [
  {"row": 2, "values": {"Name": "Ada", "Total": 12.5, "C": null}, "formulas": {"Total": "=\"1\"&B1", "C": "=A1"}},
  {"row": 3, "values": {"Name": "Bo", "Total": "none", "C": null}},
  {"row": 4, "values": {"Name": null, "Total": null, "C": null}, "formulas": {"Name": "=A2"}}
]}]}
"#
    );
}

// Spec §6: a Formula that cannot be read is a loss as in a conversion, and
// its Cell keeps the Value; with `values_only` (user decision, 2026-12-27) no
// Formula is written, and none is a loss.
#[test]
fn a_formula_that_cannot_be_read_is_a_loss() {
    let dir = tempfile::tempdir().unwrap();
    let from = files::fixture("external-links.xlsx");
    let to = dir.path().join("to.json");
    let export = |options| {
        let report = export::json(&from, &to, Some(0.into()), None, options)?;
        Ok::<_, Error>((std::fs::read_to_string(&to).unwrap(), report))
    };
    let (text, report) = export(ExportOptions::default()).unwrap();
    let losses = &report.losses()[0];
    assert_eq!((losses.reason(), losses.count()), (LossReason::Formula, 3));
    assert_eq!(losses.first()[0].location().row(), Some(0));
    assert_eq!(losses.first()[2].location().column(), Some(2));
    assert!(text.contains(r#""A": 42, "B": 42, "C": 42"#), "{text}");
    assert!(!text.contains("formulas"), "{text}");
    let error = export(ExportOptions::default().strict(true)).unwrap_err();
    assert_eq!(error.location().column(), Some(0));

    let values = ExportOptions::default().values_only(true);
    let (_, report) = export(values.clone().strict(true)).unwrap();
    assert!(report.losses().is_empty(), "{report:?}");
    let (text, _) = json(&formulas_file(&dir), Some(0), values).unwrap();
    assert!(
        text.contains("12.5") && !text.contains("formulas"),
        "{text}"
    );
}

// #645: the Sheets that are not worksheets are left out, a loss as in a
// conversion (spec §6).
#[test]
fn a_chart_is_not_exported() {
    let dir = tempfile::tempdir().unwrap();
    let from = files::fixture("sheet-kinds.xls");
    let to = dir.path().join("to.json");
    let report = export::json(&from, &to, None, None, ExportOptions::default()).unwrap();
    let losses = &report.losses()[0];
    assert_eq!((losses.reason(), losses.count()), (LossReason::Sheet, 3));
    assert_eq!(place(&losses.first()[0]), (Some("chart"), None, None));
    let text = std::fs::read_to_string(&to).unwrap();
    let read: serde_json::Value = serde_json::from_str(&text).unwrap();
    let sheets = read["sheets"].as_array().unwrap().iter();
    let names: Vec<_> = sheets.map(|sheet| &sheet["name"]).collect();
    assert_eq!(names, ["work1", "work2"]);
    let strict = ExportOptions::default().strict(true);
    let error = export::json(&from, &to, None, None, strict).unwrap_err();
    assert_eq!(place(&error), (Some("chart"), None, None));
}

// User decision (#645, 2026-12-27): without a worksheet there is nothing to
// export, an error as in a conversion.
#[test]
fn a_workbook_of_charts_only_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = std::fs::read(files::fixture("sheet-kinds.xls")).unwrap();
    for name in [b"\x05\x00work1", b"\x05\x00work2"] {
        // BoundSheet8, [MS-XLS] 2.4.28: the type is before the name, 2 a chart.
        let at = bytes.windows(name.len()).position(|found| found == name);
        bytes[at.unwrap() - 1] = 2;
    }
    let from = dir.path().join("from.xls");
    std::fs::write(&from, bytes).unwrap();
    for strict in [false, true] {
        let options = ExportOptions::default().strict(strict);
        let error = json(&from, None, options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage, "{error}");
        assert!(!from.with_extension("json").exists());
    }
}

// User decision (#645, 2026-12-27): an array Formula has its text as the
// others, and its kind and range are no loss.
#[test]
fn an_array_formula_is_its_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("from.xlsx");
    let mut writer = create_path(&path, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let array = |kind| {
        CellInput::new(6.0)
            .with_formula("=SUM(D1:D3*E1:E3)")
            .with_array_kind(kind)
    };
    let cells = [array(ArrayKind::Classic), array(ArrayKind::Dynamic)];
    writer.add_row(0, (0..).zip(cells), None).unwrap();
    writer.finish().unwrap();
    let (text, report) = json(&path, None, ExportOptions::default().strict(true)).unwrap();
    assert!(report.is_empty(), "{report:?}");
    let formulas = r#""formulas": {"A": "=SUM(D1:D3*E1:E3)", "B": "=SUM(D1:D3*E1:E3)"}"#;
    assert!(text.contains(formulas), "{text}");
}

// User decision (#645, 2026-12-27): a Formula in the header gives the name of
// the field with its Value, and is no loss.
#[test]
fn a_formula_in_the_header_is_a_name() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("from.xlsx");
    let mut writer = create_path(&path, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    let title = CellInput::new("Total 2026").with_formula("=\"Total \"&2026");
    writer.add_row(0, [(0, title)], None).unwrap();
    writer.add_row(1, [(0, CellInput::new(1.0))], None).unwrap();
    writer.finish().unwrap();
    let strict = ExportOptions::default().strict(true);
    let (text, report) = json(&path, Some(0), strict).unwrap();
    assert!(report.is_empty(), "{report:?}");
    let row = r#"{"row": 2, "values": {"Total 2026": 1}}"#;
    assert!(text.contains(row), "{text}");
}

// Spec §9.5: as in a conversion, a file with a password is exported only
// on purpose.
#[test]
fn a_password_is_removed_only_on_purpose() {
    let dir = tempfile::tempdir().unwrap();
    let protected = WriteOptions::default().password("secret");
    let from = file(&dir, "from.xlsx", protected, vec![(0, vec![1.0.into()])]);
    let read = |password: &str| {
        let read = ReadOptions::default().password(password);
        ExportOptions::default().read(read)
    };
    let error = json(&from, None, read("secret")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    let error = json(&from, None, read("wrong").remove_password(true)).unwrap_err();
    assert!(error.is_wrong_password());
    assert!(!from.with_extension("json").exists());
    let (text, _) = json(&from, None, read("secret").remove_password(true)).unwrap();
    assert!(text.contains(r#"{"A": 1}"#), "{text}");
}

/// An export of one Sheet: `export::json_lines` or `export::tsv`.
type OneSheet = fn(
    PathBuf,
    PathBuf,
    SheetSelector<'static>,
    Option<u32>,
    ExportOptions,
) -> cellstream::Result<ConversionReport>;

/// The text of the export of the first Sheet of `from`.
fn one_sheet(
    export: OneSheet,
    from: &Path,
    header_row: Option<u32>,
    options: ExportOptions,
) -> cellstream::Result<(String, ConversionReport)> {
    let to = from.with_extension("out");
    let report = export(
        from.into(),
        to.clone(),
        SheetSelector::Index(0),
        header_row,
        options,
    )?;
    Ok((std::fs::read_to_string(to).unwrap(), report))
}

const JSON_LINES: OneSheet = export::json_lines;

// #645: one object for each row, on its own line.
#[test]
fn json_lines_is_an_object_for_each_row() {
    let dir = tempfile::tempdir().unwrap();
    let from = xlsx(
        &dir,
        vec![
            (0, vec!["Cliente".into(), "Totale".into()]),
            (1, vec!["Ada".into(), 12.5.into()]),
            (3, vec!["Bo".into()]),
        ],
    );
    let (text, report) = one_sheet(JSON_LINES, &from, Some(0), ExportOptions::default()).unwrap();
    assert_eq!(
        text,
        "{\"Cliente\": \"Ada\", \"Totale\": 12.5}\n{\"Cliente\": \"Bo\", \"Totale\": null}\n"
    );
    assert!(report.is_empty(), "{report:?}");
    let (text, _) = one_sheet(JSON_LINES, &from, Some(9), ExportOptions::default()).unwrap();
    assert_eq!(text, "");
}

const TSV: OneSheet = export::tsv;

// #645: the names, then the rows; a tab, a line end and, as in a csv, an
// enclosure or a space at an end put the field between quotes.
#[test]
fn tsv_is_a_line_for_each_row() {
    let dir = tempfile::tempdir().unwrap();
    let date = Date::new(2026, 12, 25).unwrap();
    let time = DateTime::new(date, 10, 30, 0, 0).unwrap();
    let from = xlsx(
        &dir,
        vec![
            (0, vec!["ID".into(), "a\tb".into(), "c".into()]),
            (
                1,
                vec![true.into(), Value::DateTime(time), "x\ny, \"z\"".into()],
            ),
            (3, vec![Value::Error(ErrorValue::Na), " s".into()]),
        ],
    );
    let (text, report) = one_sheet(TSV, &from, Some(0), ExportOptions::default()).unwrap();
    assert_eq!(
        text,
        "\"ID\"\t\"a\tb\"\tc\r\n\
         TRUE\t2026-12-25T10:30:00\t\"x\ny, \"\"z\"\"\"\r\n\
         \t\" s\"\t\r\n"
    );
    let losses = &report.losses()[0];
    assert_eq!(
        (losses.reason(), losses.count()),
        (LossReason::ErrorValue, 1)
    );
}

// User decision (#645, 2026-12-27): without a header there are the data only,
// not the letters. With one and no row below, the names are there.
#[test]
fn tsv_has_the_names_of_a_header_only() {
    let dir = tempfile::tempdir().unwrap();
    let from = xlsx(&dir, vec![(0, vec!["a".into(), Value::Empty, 1.5.into()])]);
    let text = |header_row| {
        let options = ExportOptions::default().strict(true);
        one_sheet(TSV, &from, header_row, options).unwrap().0
    };
    assert_eq!(text(None), "a\t\t1.5\r\n");
    assert_eq!(text(Some(0)), "a\tB\t1.5\r\n");
    assert_eq!(text(Some(9)), "");
}

// User decision (11.11 R6, 2026-12-27): a reader takes U+FEFF at the start of a
// file for a BOM, so there it is a `Character` loss: U+FFFD in a name, and no
// Value. Anywhere else, and between quotes, the file keeps it.
#[test]
fn tsv_cannot_start_with_a_bom() {
    let dir = tempfile::tempdir().unwrap();
    let bom = Value::String("\u{FEFF}Nome");
    let other = Value::String("\u{FEFF}Totale");
    let from = xlsx(&dir, vec![(0, vec![bom.clone(), other]), (1, vec![bom])]);
    for (header_row, text) in [
        (
            Some(0),
            "\u{FFFD}Nome\t\u{FEFF}Totale\r\n\u{FEFF}Nome\t\r\n",
        ),
        (None, "\t\u{FEFF}Totale\r\n\u{FEFF}Nome\t\r\n"),
    ] {
        let (written, report) =
            one_sheet(TSV, &from, header_row, ExportOptions::default()).unwrap();
        assert_eq!(written, text);
        let losses = &report.losses()[0];
        assert_eq!(
            (losses.reason(), losses.count()),
            (LossReason::Character, 1)
        );
        assert_eq!(place(&losses.first()[0]).1, Some(0));
        assert_eq!(place(&losses.first()[0]).2, Some(0));
        let strict = ExportOptions::default().strict(true);
        let error = one_sheet(TSV, &from, header_row, strict).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
    }
    let from = xlsx(&dir, vec![(0, vec!["\u{FEFF}a ".into()])]);
    let strict = ExportOptions::default().strict(true);
    let (written, _) = one_sheet(TSV, &from, Some(0), strict).unwrap();
    assert_eq!(written, "\"\u{FEFF}a \"\r\n");
}

// User decision (11.10h, 2026-12-27): `escape_formulas` is the rule of the csv
// (§9.4), an apostrophe before a String only, off by default.
#[test]
fn tsv_escapes_the_strings_that_look_like_formulas() {
    let dir = tempfile::tempdir().unwrap();
    let from = xlsx(
        &dir,
        vec![
            (0, vec!["=x".into(), "b".into(), "c".into(), "d".into()]),
            (
                1,
                vec!["=1+1".into(), "+x".into(), "-x".into(), "@x".into()],
            ),
            (2, vec!["\tx".into(), "\rx".into(), (-1.5).into()]),
            (3, vec!["a=1".into(), "'=1".into(), " =1".into()]),
        ],
    );
    let text = |options| one_sheet(TSV, &from, Some(0), options).unwrap().0;
    assert_eq!(
        text(ExportOptions::default().escape_formulas(true)),
        "'=x\tb\tc\td\r\n\
         '=1+1\t'+x\t'-x\t'@x\r\n\
         \"'\tx\"\t\"'\rx\"\t-1.5\t\r\n\
         a=1\t'=1\t\" =1\"\t\r\n"
    );
    assert!(text(ExportOptions::default()).starts_with("=x\tb\tc\td\r\n=1+1\t+x\t-x\t@x\r\n"));
}

// User decision (11.10h, 2026-12-27): the name of a Number header stays as it
// is, and two names that the apostrophe makes the same are numbered.
#[test]
fn tsv_escapes_the_names_that_come_from_strings_and_numbers_the_same_ones() {
    let dir = tempfile::tempdir().unwrap();
    let header = vec![(-5.0).into(), "=x".into(), "'=x".into(), "-5".into()];
    let from = xlsx(&dir, vec![(0, header)]);
    let options = ExportOptions::default().escape_formulas(true);
    let written = one_sheet(TSV, &from, Some(0), options).unwrap().0;
    assert_eq!(written, "-5\t'=x\t'=x_2\t'-5\r\n");
}

// Spec §6: where there is no place for a Formula, each one below the header is
// a loss, but with `values_only`; the one of the header is not (#645).
#[test]
fn a_format_of_values_loses_the_formulas() {
    let dir = tempfile::tempdir().unwrap();
    let from = formulas_file(&dir);
    for export in [JSON_LINES, TSV, MARKDOWN, SQL] {
        let (text, report) = one_sheet(export, &from, Some(0), ExportOptions::default()).unwrap();
        assert!(text.contains("12.5") && !text.contains('='), "{text}");
        let losses = &report.losses()[0];
        assert_eq!((losses.reason(), losses.count()), (LossReason::Formula, 3));
        assert_eq!(place(&losses.first()[0]), (Some("Data"), Some(1), Some(1)));
        let strict = ExportOptions::default().strict(true);
        let error = one_sheet(export, &from, Some(0), strict.clone()).unwrap_err();
        assert_eq!(place(&error), (Some("Data"), Some(1), Some(1)));
        // The Formula of the row 2 is now the header.
        let values = strict.values_only(true);
        let (_, report) = one_sheet(export, &from, Some(1), values).unwrap();
        assert!(report.is_empty(), "{report:?}");
        let (_, report) = one_sheet(export, &from, Some(1), ExportOptions::default()).unwrap();
        assert_eq!(report.losses()[0].count(), 1);
    }
}

const MARKDOWN: OneSheet =
    |from, to, sheet, header, options| export::markdown(from, to, Some(sheet), header, options);

// #645: a table with the names, `<br>` for a line end, booleans as in a csv,
// and an empty field for an empty Cell or an Error Value.
#[test]
fn markdown_is_a_table_under_the_name_of_the_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let date = Date::new(2026, 12, 25).unwrap();
    let time = DateTime::new(date, 10, 30, 0, 0).unwrap();
    let from = xlsx(
        &dir,
        vec![
            (
                0,
                vec!["a|b".into(), "c".into(), Value::Error(ErrorValue::Na)],
            ),
            (1, vec![true.into(), Value::DateTime(time), (-1.5).into()]),
            (3, vec![Value::Error(ErrorValue::Na), "x\r\ny\nz\r".into()]),
        ],
    );
    let (text, report) = one_sheet(MARKDOWN, &from, Some(0), ExportOptions::default()).unwrap();
    assert_eq!(
        text,
        "## Data\n\
         \n\
         | a\\|b | c | #N/A |\n\
         | --- | --- | --- |\n\
         | TRUE | 2026-12-25T10:30:00 | -1.5 |\n\
         |  | x<br>y<br>z<br> |  |\n"
    );
    let losses = &report.losses()[0];
    assert_eq!(
        (losses.reason(), losses.count()),
        (LossReason::ErrorValue, 1)
    );
}

// #645: the special characters have `\` before them, so that the text is seen
// as it is in the Cell; a `_` inside a word is not one.
#[test]
fn markdown_shows_a_text_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let from = xlsx(
        &dir,
        vec![(0, vec![r"\`*[]<&~| # _a_ b_2 é_è a__b -1. $".into()])],
    );
    let (text, _) = one_sheet(MARKDOWN, &from, None, ExportOptions::default()).unwrap();
    assert_eq!(
        text,
        "## Data\n\n| A |\n| --- |\n\
         | \\\\\\`\\*\\[\\]\\<\\&\\~\\| # \\_a\\_ b_2 é_è a\\_\\_b -1. $ |\n"
    );
}

// User decisions (#645, 2026-12-27): every worksheet has its title, also one
// without rows, and its table with the header only if it has columns.
#[test]
fn markdown_has_a_title_for_every_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from.xlsx");
    let mut writer = create_path(&from, WriteOptions::default()).unwrap();
    for (name, header) in [("C# _1_ #", Some("h")), ("Empty", None), ("Two", Some("x"))] {
        writer.start_sheet(name, &[]).unwrap();
        if let Some(header) = header {
            writer
                .add_row(0, [(0, CellInput::new(header))], None)
                .unwrap();
        }
    }
    writer.finish().unwrap();
    let to = dir.path().join("to.md");
    let report = export::markdown(&from, &to, None, Some(0), ExportOptions::default()).unwrap();
    assert!(report.is_empty(), "{report:?}");
    assert_eq!(
        std::fs::read_to_string(to).unwrap(),
        "## C\\# \\_1\\_ \\#\n\n| h |\n| --- |\n\
         \n## Empty\n\
         \n## Two\n\n| x |\n| --- |\n"
    );
}

// A csv, which only its extension names, and its rows without a type.
#[test]
fn a_csv_is_exported() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from.csv");
    std::fs::write(&from, "Name,Total\r\nAda,12.5\r\n").unwrap();
    let expected = serde_json::json!([{"row": 2, "values": {"Name": "Ada", "Total": "12.5"}}]);
    assert_eq!(rows(&from, Some(0)), expected);
}

const XML: OneSheet = export::xml;

// #645: the form the user chose, with the Formula beside the Value.
#[test]
fn xml_is_an_element_for_each_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("from.xlsx");
    let mut writer = create_path(&path, WriteOptions::default()).unwrap();
    writer.start_sheet("A<\"B\">&", &[]).unwrap();
    let header = ["Cliente", "Totale", "Note"].map(CellInput::new);
    writer.add_row(0, (0..).zip(header), None).unwrap();
    let cells = [
        CellInput::new("a<&>\"\r\n\tb"),
        CellInput::new(12.5).with_formula("=\"<\"&B1"),
    ];
    writer.add_row(1, (0..).zip(cells), None).unwrap();
    writer.finish().unwrap();
    let (text, report) = one_sheet(XML, &path, Some(0), ExportOptions::default()).unwrap();
    assert_eq!(
        text,
        "<sheet name=\"A&lt;&quot;B&quot;&gt;&amp;\">\n\
         <row number=\"2\"><value name=\"Cliente\" type=\"string\">a&lt;&amp;&gt;\"&#13;\n\tb</value>\
         <value name=\"Totale\" type=\"number\" formula=\"=&quot;&lt;&quot;&amp;B1\">12.5</value>\
         <value name=\"Note\" type=\"null\"/></row>\n\
         </sheet>\n"
    );
    assert!(report.is_empty(), "{report:?}");
    let values = ExportOptions::default().values_only(true).strict(true);
    let (text, _) = one_sheet(XML, &path, Some(0), values).unwrap();
    assert!(!text.contains("formula"), "{text}");
}

// User decision (#645, 2026-12-27): the types; an Error Value is null.
#[test]
fn xml_says_the_type_of_each_value() {
    let dir = tempfile::tempdir().unwrap();
    let date = Date::new(2026, 12, 25).unwrap();
    let cells = vec![
        Value::Bool(true),
        Value::Date(date),
        Value::DateTime(DateTime::new(date, 10, 30, 0, 0).unwrap()),
        Value::Duration(Duration::from_micros(131_400_000_000)),
        Value::Error(ErrorValue::Na),
    ];
    let from = xlsx(&dir, vec![(0, cells)]);
    let (text, report) = one_sheet(XML, &from, None, ExportOptions::default()).unwrap();
    for element in [
        r#"<value name="A" type="boolean">true</value>"#,
        r#"<value name="B" type="date">2026-12-25</value>"#,
        r#"<value name="C" type="datetime">2026-12-25T10:30:00</value>"#,
        r#"<value name="D" type="duration">36:30:00</value>"#,
        r#"<value name="E" type="null"/>"#,
    ] {
        assert!(text.contains(element), "{element} is not in {text}");
    }
    let losses = &report.losses()[0];
    assert_eq!(losses.reason(), LossReason::ErrorValue);
    let (text, _) = one_sheet(XML, &from, Some(9), ExportOptions::default()).unwrap();
    assert_eq!(text, "<sheet name=\"Data\">\n</sheet>\n");
}

// User decision (#645, 2026-12-27): a Value with a character XML cannot hold
// is null, in a name it is U+FFFD; each is a loss, the error with `strict`.
#[test]
fn xml_has_no_characters_it_cannot_hold() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from.csv");
    std::fs::write(&from, "a\u{1},a\u{2}\r\nx\u{B}y,ok\r\nz\u{FFFF},ok\r\n").unwrap();
    let (text, report) = one_sheet(XML, &from, Some(0), ExportOptions::default()).unwrap();
    // The two names are still told apart.
    let row = "<value name=\"a\u{FFFD}\" type=\"null\"/>\
               <value name=\"a\u{FFFD}_2\" type=\"string\">ok</value>";
    assert_eq!(text.matches(row).count(), 2, "{text}");
    let losses = &report.losses()[0];
    assert_eq!(
        (losses.reason(), losses.count()),
        (LossReason::Character, 4)
    );
    assert_eq!(place(&losses.first()[1]).2, Some(1));
    assert_eq!(place(&losses.first()[2]).1, Some(1));
    let strict = ExportOptions::default().strict(true);
    let error = one_sheet(XML, &from, Some(0), strict.clone()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    let error = one_sheet(XML, &from, None, strict).unwrap_err();
    assert_eq!(place(&error).1, Some(0));
}

// User decision (#645, 2026-12-27): a Formula with such a character is not
// written, and counted; so is the name of the Sheet. Only an xls can hold
// them, patched into what was written.
#[test]
fn xml_leaves_out_a_formula_it_cannot_hold() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("from.xls");
    let mut writer = create_path(&path, WriteOptions::default()).unwrap();
    writer.start_sheet("Data#", &[]).unwrap();
    let cell = CellInput::new(1.0).with_formula("=LEN(\"q#\")");
    writer.add_row(0, [(0, cell)], None).unwrap();
    writer.finish().unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    // The name of the Sheet is in UTF-16, the string of the Formula is not.
    for name in [b"D\0a\0t\0a\0#".as_slice(), b"q#"] {
        let ends: Vec<usize> = (0..bytes.len())
            .filter(|&at| bytes[at..].starts_with(name))
            .map(|at| at + name.len() - 1)
            .collect();
        assert_ne!(ends, [] as [usize; 0]);
        for end in ends {
            bytes[end] = 1;
        }
    }
    std::fs::write(&path, bytes).unwrap();
    let (text, report) = one_sheet(XML, &path, None, ExportOptions::default()).unwrap();
    assert_eq!(
        text,
        "<sheet name=\"Data\u{FFFD}\">\n\
         <row number=\"1\"><value name=\"A\" type=\"number\">1</value></row>\n\
         </sheet>\n"
    );
    let counts: Vec<_> = report
        .losses()
        .iter()
        .map(|losses| (losses.reason(), losses.count()))
        .collect();
    assert_eq!(
        counts,
        [(LossReason::Character, 1), (LossReason::Formula, 1)]
    );
}

const SQL: OneSheet = |from, to, sheet, header, options| {
    export::sql(from, to, sheet, header, Database::Sqlite, "t", options)
};

/// `export::sql` of the first Sheet of `from` to the table `t` of `database`.
fn sql(
    database: Database,
    from: &Path,
    header_row: Option<u32>,
    options: ExportOptions,
) -> cellstream::Result<(String, ConversionReport)> {
    let to = from.with_extension("sql");
    let report = export::sql(from, &to, 0.into(), header_row, database, "t", options)?;
    Ok((std::fs::read_to_string(to).unwrap(), report))
}

// #645: an INSERT for each row, in one transaction, after what makes a session
// read the texts as they are written; each database has its quotes for names.
#[test]
fn sql_is_an_insert_for_each_row() {
    let dir = tempfile::tempdir().unwrap();
    let date = Date::new(2026, 12, 25).unwrap();
    let time = DateTime::new(date, 10, 30, 0, 0).unwrap();
    let from = xlsx(
        &dir,
        vec![
            (0, vec!["Name".into(), "a`b\"c".into()]),
            (1, vec!["Ada".into(), 12.5.into(), true.into()]),
            (3, vec![Value::DateTime(time), Value::Date(date)]),
            (
                4,
                vec![
                    Value::Error(ErrorValue::Na),
                    Value::Duration(Duration::from_micros(131_400_000_000)),
                    false.into(),
                ],
            ),
        ],
    );
    let values = [
        "('Ada', 12.5, TRUE)",
        "('2026-12-25T10:30:00', '2026-12-25', NULL)",
        "(NULL, '36:30:00', FALSE)",
    ];
    let cases = [
        (
            Database::MySql,
            "SET NAMES utf8mb4;\n\
             SET sql_mode = REPLACE(@@sql_mode, 'NO_BACKSLASH_ESCAPES', '');\n\
             SET @`あ` = NULL /*` needs --default-character-set=utf8mb4; \\q */;\n\
             SET @`み` = NULL /*` needs --default-character-set=utf8mb4; \\q */;\n",
            "`t` (`Name`, `a``b\"c`, `C`)",
        ),
        (
            Database::PostgreSql,
            "SET client_encoding = 'UTF8';\nSET standard_conforming_strings = on;\n",
            "\"t\" (\"Name\", \"a`b\"\"c\", \"C\")",
        ),
        (
            Database::Sqlite,
            "",
            "\"t\" (\"Name\", \"a`b\"\"c\", \"C\")",
        ),
    ];
    for (database, session, table) in cases {
        let (text, report) = sql(database, &from, Some(0), ExportOptions::default()).unwrap();
        let [ada, dates, last] = values.map(|row| format!("INSERT INTO {table} VALUES {row};\n"));
        assert_eq!(
            text,
            format!("{session}BEGIN;\n{ada}{dates}{last}COMMIT;\n")
        );
        let losses = &report.losses()[0];
        assert_eq!(
            (losses.reason(), losses.count()),
            (LossReason::ErrorValue, 1)
        );
    }
}

/// The only row of `export::sql` of a csv with `text` in its only Cell, and the
/// number of the reasons of a loss.
fn sql_text(database: Database, text: &str) -> (String, usize) {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from.csv");
    std::fs::write(&from, format!("\"{}\"", text.replace('"', "\"\""))).unwrap();
    let (text, report) = sql(database, &from, None, ExportOptions::default()).unwrap();
    let row = text.split_once("BEGIN;\n").unwrap().1;
    let row = row.strip_suffix(";\nCOMMIT;\n").unwrap();
    (row.to_owned(), report.losses().len())
}

// #645: no text ends its quotes. The clients of MySQL and SQLite make a LF of
// a CR LF inside a text, so for them a CR is not written as it is.
#[test]
fn sql_quotes_a_hostile_text() {
    let mysql = |text| sql_text(Database::MySql, text).0;
    let postgresql = |text| sql_text(Database::PostgreSql, text).0;
    let sqlite = |text| sql_text(Database::Sqlite, text).0;

    let quotes = "\\'); DROP TABLE t; -- \"`";
    assert_eq!(
        mysql(quotes),
        "INSERT INTO `t` VALUES ('\\\\''); DROP TABLE t; -- \"`')"
    );
    let plain = "INSERT INTO \"t\" VALUES ('\\''); DROP TABLE t; -- \"`')";
    assert_eq!(postgresql(quotes), plain);
    assert_eq!(sqlite(quotes), plain);

    let lines = "a\\r\r\nb\u{1A}";
    assert_eq!(mysql(lines), "INSERT INTO `t` VALUES ('a\\\\r\\r\\nb\\Z')");
    assert_eq!(
        postgresql(lines),
        "INSERT INTO \"t\" VALUES ('a\\r\r\nb\u{1A}')"
    );
    assert_eq!(
        sqlite(lines),
        "INSERT INTO \"t\" VALUES (replace(replace(replace('a\\-r\\r\nb\u{1A}', \
         '\\r', char(13)), '\\0', char(0)), '\\-', '\\'))"
    );
}

// #645: PostgreSQL cannot hold a NUL, which makes the Value null; the others
// can. No name can have one, and in MySQL no character above U+FFFF.
#[test]
fn sql_has_no_characters_the_database_cannot_hold() {
    assert_eq!(
        sql_text(Database::MySql, "a\0b"),
        ("INSERT INTO `t` VALUES ('a\\0b')".into(), 0)
    );
    let (sqlite, losses) = sql_text(Database::Sqlite, "a\0b");
    assert!(sqlite.contains("'a\\0b'") && losses == 0, "{sqlite}");
    assert_eq!(
        sql_text(Database::PostgreSql, "a\0b"),
        ("INSERT INTO \"t\" VALUES (NULL)".into(), 1)
    );

    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from.csv");
    std::fs::write(&from, "a\0,\u{1F600}\r\n1,\u{1F600}\r\n").unwrap();
    let cases = [
        (Database::MySql, "(`a\u{FFFD}`, `\u{FFFD}`)", 2),
        (Database::PostgreSql, "(\"a\u{FFFD}\", \"\u{1F600}\")", 1),
        (Database::Sqlite, "(\"a\u{FFFD}\", \"\u{1F600}\")", 1),
    ];
    for (database, names, count) in cases {
        let (text, report) = sql(database, &from, Some(0), ExportOptions::default()).unwrap();
        let row = format!("{names} VALUES ('1', '\u{1F600}');");
        assert!(text.contains(&row), "{row} is not in {text}");
        let losses = &report.losses()[0];
        assert_eq!(
            (losses.reason(), losses.count()),
            (LossReason::Character, count)
        );
        let strict = ExportOptions::default().strict(true);
        let error = sql(database, &from, Some(0), strict).unwrap_err();
        assert_eq!(place(&error).2, Some(0));
    }
}

// User decision (#645, 2026-12-27): double names are found regardless of case,
// and a title of the file never changes.
#[test]
fn sql_names_differ_by_more_than_their_case() {
    let dir = tempfile::tempdir().unwrap();
    let header = ["Totale", "totale", "x", "X", "x_2"].map(Value::String);
    let from = xlsx(&dir, vec![(0, header.to_vec()), (1, vec![1.0.into()])]);
    let (text, _) = sql(Database::Sqlite, &from, Some(0), ExportOptions::default()).unwrap();
    let names = r#"("Totale", "totale_2", "x", "X_3", "x_2")"#;
    assert!(text.contains(names), "{text}");
}

// User decision (#645, 2026-12-27): a table with a dot is one name. One that no
// database can have is an error, and nothing is written.
#[test]
fn sql_quotes_the_name_of_the_table() {
    let dir = tempfile::tempdir().unwrap();
    let from = xlsx(&dir, vec![(0, vec![1.0.into()])]);
    let to = dir.path().join("to.sql");
    let export = |table: &str, database| {
        let options = ExportOptions::default();
        export::sql(&from, &to, 0.into(), None, database, table, options)
    };
    for (database, table) in [
        (Database::MySql, ""),
        (Database::Sqlite, "a\0"),
        (Database::MySql, "\u{1F600}"),
    ] {
        let error = export(table, database).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
        assert!(!to.exists());
    }
    export("vendite.\"ordini", Database::PostgreSql).unwrap();
    let text = std::fs::read_to_string(&to).unwrap();
    let row = "\nINSERT INTO \"vendite.\"\"ordini\" VALUES (1);\n";
    assert!(text.contains(row), "{text}");
}

// Spec §10.1: the names of the fields count in the Memory Budget.
#[test]
fn the_names_are_in_the_memory_budget() {
    let dir = tempfile::tempdir().unwrap();
    let long: Vec<String> = (0..200)
        .map(|n| format!("{n}{}", "x".repeat(9_000)))
        .collect();
    let header = long.iter().map(|name| Value::String(name)).collect();
    let from = xlsx(&dir, vec![(0, header), (1, vec![1.0.into()])]);
    let small = ReadOptions::default().memory_budget(cellstream::MIN_MEMORY_BUDGET);
    let error = json(&from, Some(0), ExportOptions::default().read(small)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
}

// Spec §10.1 (#827 11.11 R14): U+FFFD takes 3 bytes for a character of one,
// and the name that grows stays in the Memory Budget.
#[test]
fn the_names_that_grow_with_u_fffd_are_in_the_memory_budget() {
    let dir = tempfile::tempdir().unwrap();
    let export = |character: &str, prefix: fn(u32) -> u32| {
        let names: Vec<String> = (0..10)
            .map(|n| format!("{}{}", prefix(n), character.repeat(32_766)))
            .collect();
        let header = names.iter().map(|name| Value::String(name)).collect();
        let from = xlsx(&dir, vec![(0, header)]);
        let small = ReadOptions::default().memory_budget(cellstream::MIN_MEMORY_BUDGET);
        let options = ExportOptions::default().read(small);
        export::xml(&from, dir.path().join("to.xml"), 0.into(), Some(0), options)
            .map(drop)
            .map_err(|error| error.kind())
    };
    let different = |n| n;
    assert_eq!(export("x", different), Ok(()));
    assert_eq!(
        export("\u{1}", different),
        Err(ErrorKind::MemoryBudgetExceeded)
    );
    // A numbered name takes the place of the text: it is not counted twice.
    assert_eq!(export("x", |_| 0), Ok(()));
}

// Spec §10.1: those of a Sheet are given back before the next one.
#[test]
fn the_names_of_one_sheet_at_a_time_are_in_the_memory_budget() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from.xlsx");
    let mut writer = create_path(&from, WriteOptions::default()).unwrap();
    // Counted twice, 600 KB of names for each Sheet.
    let long: Vec<String> = (0..60)
        .map(|n| format!("{n}{}", "x".repeat(5_000)))
        .collect();
    for sheet in ["One", "Two", "Three"] {
        writer.start_sheet(sheet, &[]).unwrap();
        let header = (0..).zip(long.iter().map(|name| CellInput::new(name.as_str())));
        writer.add_row(0, header, None).unwrap();
    }
    writer.finish().unwrap();
    let small = ReadOptions::default().memory_budget(cellstream::MIN_MEMORY_BUDGET);
    json(&from, Some(0), ExportOptions::default().read(small)).unwrap();
}
