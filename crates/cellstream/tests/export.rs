//! Export of a Sheet to a data format (spec §6, #645) through the public
//! API: `export::json` on files, read back with `serde_json`.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::path::{Path, PathBuf};

use cellstream::export::{self, ExportOptions};
use cellstream::{
    CellInput, ConversionReport, Date, DateTime, Duration, Error, ErrorKind, ErrorValue,
    LossReason, ReadOptions, SheetSelector, Style, Value, WriteOptions, create_path,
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
    let report = export::json(from, &to, 0, header_row, options)?;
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
    let header = vec![2026.0.into(), Value::Date(date), true.into()];
    let row = vec![1.0.into(), 2.0.into(), 3.0.into()];
    let from = xlsx(&dir, vec![(0, header), (1, row)]);
    let expected = serde_json::json!([
        {"row": 2, "values": {"2026": 1, "2026-12-25": 2, "TRUE": 3}},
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
        let report = export::json(&from, &to, sheet, None, ExportOptions::default()).unwrap();
        assert!(report.is_empty());
        let text = std::fs::read_to_string(&to).unwrap();
        assert!(text.contains(r#""name": "Two""#), "{text}");
        assert!(!text.contains("One"), "{text}");
    }
    let missing = export::json(&from, &to, "Three", None, ExportOptions::default());
    assert_eq!(missing.unwrap_err().kind(), ErrorKind::Usage);
    let same = export::json(&from, &from, 0, None, ExportOptions::default());
    assert_eq!(same.unwrap_err().kind(), ErrorKind::Usage);
    let kinds = files::fixture("sheet-kinds.xls");
    let chart = export::json(kinds, &to, "chart", None, ExportOptions::default());
    assert_eq!(chart.unwrap_err().kind(), ErrorKind::Usage);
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

// A csv, which only its extension names, and its rows without a type.
#[test]
fn a_csv_is_exported() {
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("from.csv");
    std::fs::write(&from, "Name,Total\r\nAda,12.5\r\n").unwrap();
    let expected = serde_json::json!([{"row": 2, "values": {"Name": "Ada", "Total": "12.5"}}]);
    assert_eq!(rows(&from, Some(0)), expected);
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
