//! Streaming Write of ods, read back with the `zip` crate and with
//! [`ods::Reader`].
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    ArrayKind, BorderStyle, Borders, CellInput, Color, Date, DateTime, DocumentProperties,
    Duration, ErrorKind, ErrorValue, Format, HAlign, ReadOptions, SheetVisibility, Style,
    StyleFidelity, Timestamp, Value, WriteOptions, Writer, ods,
};

#[path = "common/cells.rs"]
#[expect(dead_code, reason = "only the Cells to write here")]
mod cells;
#[path = "common/package.rs"]
mod package;

use crate::helpers::range;
use cells::cells;
use package::parts;

fn writer() -> ods::Writer<Vec<u8>> {
    ods::Writer::create(Vec::new(), WriteOptions::default()).unwrap()
}

fn reader(file: Vec<u8>) -> ods::Reader<Cursor<Vec<u8>>> {
    ods::Reader::open(Cursor::new(file), ReadOptions::default()).unwrap()
}

/// A row as `read_rows` gives it: its index and its Values, as `Debug`.
type ReadRow = (u32, Vec<(u16, String)>);

/// Every row of the first Sheet of `file`.
fn read_rows(file: Vec<u8>) -> Vec<ReadRow> {
    let mut reader = reader(file);
    reader.select_sheet(0).unwrap();
    let mut rows = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let cells = row
            .cells()
            .map(|(column, cell)| (column, format!("{:?}", cell.value())))
            .collect();
        rows.push((row.index(), cells));
    }
    rows
}

/// The row `index` with `values`, as `read_rows` gives it.
fn row<'a>(index: u32, values: impl IntoIterator<Item = (u16, Value<'a>)>) -> ReadRow {
    let cells = values
        .into_iter()
        .map(|(column, value)| (column, format!("{value:?}")))
        .collect();
    (index, cells)
}

/// The `table:table` elements of `content.xml`.
fn tables(file: &[u8]) -> String {
    let (_, content) = parts(file)
        .into_iter()
        .find(|(name, _)| name == "content.xml")
        .unwrap();
    let start = content.find("<table:table ").unwrap();
    let end = content.rfind("</table:table>").unwrap() + "</table:table>".len();
    content[start..end].to_owned()
}

#[test]
fn the_package_has_the_parts_of_the_spec_in_order() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let file = writer.finish().unwrap();
    let names: Vec<String> = parts(&file).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        [
            "mimetype",
            "META-INF/manifest.xml",
            "styles.xml",
            "content.xml",
            "meta.xml"
        ]
    );
}

// Spec §9.3 (#856): without these, Excel and LibreOffice recalculate a
// criterion with `*` or `?` as plain text.
#[test]
fn the_calculation_settings_of_excel_come_before_the_sheets() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let file = writer.finish().unwrap();
    let (_, content) = parts(&file)
        .into_iter()
        .find(|(name, _)| name == "content.xml")
        .unwrap();
    assert!(
        content.contains(
            r#"<office:spreadsheet><table:calculation-settings table:case-sensitive="false" table:search-criteria-must-apply-to-whole-cell="true" table:use-wildcards="true" table:use-regular-expressions="false" table:automatic-find-labels="false"/><table:table "#
        ),
        "{content}"
    );
}

// #856: `use-wildcards` is what an ods of Excel says, and with it Excel
// recalculates our `COUNTIF` and `MATCH` of `Ind*`, written with a Cached Result
// of 99, to 2 and 2 (`wildcards-written-resaved.xlsx`).
#[test]
fn excel_reads_the_wildcards_we_write() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files/excel");
    let excel = std::fs::read(format!("{folder}/values.ods")).unwrap();
    let (_, content) = parts(&excel)
        .into_iter()
        .find(|(name, _)| name == "content.xml")
        .unwrap();
    assert!(content.contains(r#"table:use-wildcards="true""#));
    let resaved = format!("{folder}/wildcards-written-resaved.xlsx");
    let mut reader = cellstream::open_path(resaved, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let first = reader.next_row().unwrap().unwrap();
    let values: Vec<_> = first
        .cells()
        .skip(1)
        .map(|(_, cell)| cell.value())
        .collect();
    assert_eq!(values, [Value::Number(2.0), Value::Number(2.0)]);
}

// Spec §9.3 (#850): LibreOffice throws away a Cached Result beside an empty
// `<text:p/>` and recalculates, which is why the Writer gives a zero Cached
// Result its text. `source.ods` holds `="a"` three times with `zz` in cache:
// with its text, with no paragraph and with an empty one.
#[test]
fn libreoffice_recalculates_a_cached_result_beside_an_empty_paragraph() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files/libreoffice");
    let converted = format!("{folder}/empty-paragraph/source.xlsx");
    let mut reader = cellstream::open_path(converted, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let first = reader.next_row().unwrap().unwrap();
    let values: Vec<_> = first.cells().map(|(_, cell)| cell.value()).collect();
    assert_eq!(values, ["zz", "zz", "a"].map(Value::from));
}

// Spec §9.3 (#850): PhpSpreadsheet refuses an ods without `meta.xml`, so it is
// there, and in the manifest, without properties too.
#[test]
fn meta_xml_is_written_without_properties_too() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let file = writer.finish().unwrap();
    let parts = parts(&file);
    assert!(
        parts[1].1.ends_with(
            r#"<manifest:file-entry manifest:full-path="meta.xml" manifest:media-type="text/xml"/></manifest:manifest>"#
        ),
        "{}",
        parts[1].1
    );
    let (_, meta) = parts.iter().find(|(name, _)| name == "meta.xml").unwrap();
    assert!(
        meta.ends_with("<office:meta></office:meta></office:document-meta>"),
        "{meta}"
    );
    assert_eq!(
        reader(file).properties().unwrap(),
        DocumentProperties::default()
    );
}

// Spec §9.3 (#850): PhpSpreadsheet skips a Cell without a `<text:p>`, so a
// Value that is not a String has an empty one, and reads back the same.
#[test]
fn values_that_are_not_strings_have_an_empty_paragraph() {
    let day = Date::new(2024, 2, 29).unwrap();
    let values = || {
        (0..).zip([
            Value::Number(1.5),
            Value::Bool(true),
            Value::Date(day),
            Value::DateTime(DateTime::new(day, 13, 45, 0, 0).unwrap()),
            Value::Duration(Duration::from_micros(90_000_000)),
        ])
    };
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    writer.add_row(0, cells(values()), None).unwrap();
    let file = writer.finish().unwrap();
    let tables = tables(&file);
    for attribute in [
        r#"office:value="1.5""#,
        r#"office:boolean-value="true""#,
        r#"office:date-value="2024-02-29""#,
        r#"office:date-value="2024-02-29T13:45:00""#,
        r#"office:time-value="PT00H01M30S""#,
    ] {
        let cell = format!("{attribute}><text:p/></table:table-cell>");
        assert!(tables.contains(&cell), "{cell} in {tables}");
    }
    assert_eq!(read_rows(file), [row(0, values())]);
}

// Spec §9.3 (#850): with an empty paragraph LibreOffice drops a Cached Result
// that is zero and calculates the Formula again.
#[test]
fn a_zero_cached_result_has_its_text() {
    let values = [
        (Value::Number(0.0), r#"office:value="0"><text:p>0</text:p>"#),
        (
            Value::Bool(false),
            r#"office:boolean-value="false"><text:p>false</text:p>"#,
        ),
        (
            Value::Duration(Duration::from_micros(0)),
            r#"office:time-value="PT00H00M00S"><text:p>PT00H00M00S</text:p>"#,
        ),
        (Value::Number(2.0), r#"office:value="2"><text:p/>"#),
    ];
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let row = (0..)
        .zip(&values)
        .map(|(column, (value, _))| (column, CellInput::new(value.clone()).with_formula("=A9")));
    writer.add_row(0, row, None).unwrap();
    let tables = tables(&writer.finish().unwrap());
    for (_, xml) in values {
        assert!(tables.contains(xml), "{xml} in {tables}");
    }
}

#[test]
fn the_mimetype_is_at_the_fixed_positions_of_odf() {
    // ODF 1.4 Part 2 §3.3: first, not compressed, without an extra field.
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let file = writer.finish().unwrap();
    let media_type = b"application/vnd.oasis.opendocument.spreadsheet";
    assert_eq!(&file[..2], b"PK");
    // LibreOffice cannot open a stored entry with a data descriptor.
    assert_eq!(file[6] & 0x08, 0, "general purpose flag: data descriptor");
    assert_eq!(&file[8..10], &[0, 0], "compression method: stored");
    assert_eq!(&file[28..30], &[0, 0], "extra field length");
    assert_eq!(&file[30..38], b"mimetype");
    assert_eq!(&file[38..38 + media_type.len()], media_type);
}

#[test]
fn the_sheets_are_read_back_in_order() {
    let mut writer = writer();
    for name in [
        "One",
        "Two & <three>",
        "A name longer than the thirty-one characters of Excel",
    ] {
        writer.start_sheet(name, &[]).unwrap();
    }
    let mut reader = reader(writer.finish().unwrap());
    let sheets: Vec<(String, SheetVisibility)> = reader
        .sheets()
        .unwrap()
        .iter()
        .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
        .collect();
    assert_eq!(
        sheets,
        [
            ("One".to_owned(), SheetVisibility::Visible),
            ("Two & <three>".to_owned(), SheetVisibility::Visible),
            (
                "A name longer than the thirty-one characters of Excel".to_owned(),
                SheetVisibility::Visible
            ),
        ]
    );
    reader.select_sheet(1).unwrap();
    assert!(reader.next_row().unwrap().is_none());
}

#[test]
fn sheet_names_must_be_unique_and_not_empty() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    for name in ["", "DATA", "a\u{1}b"] {
        let error = writer.start_sheet(name, &[]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{name:?}: {error}");
    }
    // The Writer stays usable, and the characters Excel refuses are fine.
    writer
        .start_sheet("[Other]: * ? / \\ 'quoted'", &[])
        .unwrap();
    let mut reader = reader(writer.finish().unwrap());
    assert_eq!(reader.sheets().unwrap().len(), 2);
}

#[test]
fn finish_without_a_sheet_is_a_usage_error() {
    let error = writer().finish().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §9.3: a Number is a `float`, a Bool a `boolean`; skipped rows and
// Cells come back as gaps.
#[test]
fn numbers_and_bools_are_read_back_in_their_places() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let first = [(0, Value::Number(1.5)), (3, Value::Bool(true))];
    let second = [
        (1, Value::Number(-0.000_001)),
        (2, Value::Number(1e300)),
        (16_383, Value::Bool(false)),
    ];
    writer.add_row(1, cells(first.clone()), None).unwrap();
    writer.add_row(5, cells(second.clone()), None).unwrap();
    assert_eq!(
        read_rows(writer.finish().unwrap()),
        [row(1, first), row(5, second)]
    );
}

// Spec §5.1, §9.3 (Q23): the 7 codes of OpenFormula (ODF 1.4 Part 4
// §5.12) read back as the same Error Values.
#[test]
fn error_values_read_back() {
    let codes = [
        ErrorValue::Null,
        ErrorValue::Div0,
        ErrorValue::Value,
        ErrorValue::Ref,
        ErrorValue::Name,
        ErrorValue::Num,
        ErrorValue::Na,
    ];
    let values: Vec<(u16, Value<'_>)> = (0..)
        .zip(codes)
        .map(|(column, code)| (column, Value::Error(code)))
        .collect();
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    writer.add_row(0, cells(values.clone()), None).unwrap();
    assert_eq!(read_rows(writer.finish().unwrap()), [row(0, values)]);
}

// Spec §9.3 (Q23, user decision 6.18 with the oracle of LibreOffice, which
// reads an error only as the result of a formula): an Error Value is a
// `table:formula` of its code, as Excel writes it, and reads back as the
// constant (#792 10.2f).
#[test]
fn an_error_value_is_the_formula_of_its_code() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(0, cells([(0, Value::Error(ErrorValue::Na))]), None)
        .unwrap();
    let file = writer.finish().unwrap();
    assert!(
        tables(&file).contains(
            "<table:table-cell table:formula=\"of:=#N/A\" office:value-type=\"error\" \
             office:string-value=\"#N/A\"><text:p>#N/A</text:p></table:table-cell>"
        ),
        "{}",
        tables(&file)
    );
    let mut reader = reader(file);
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    let (_, cell) = row.cells().next().unwrap();
    assert_eq!(cell.value(), Value::Error(ErrorValue::Na));
    assert!(!cell.has_formula());
}

// Spec §9.3 (#176): the other Cells of an array have their Value only, an
// Error Value too. The XML is checked, because the Reader drops the Formula
// of an error (#792 10.9 R1).
#[test]
fn an_error_value_in_an_array_has_no_formula() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let na = || Value::Error(ErrorValue::Na);
    let anchor = CellInput::new(1.0)
        .with_formula("=B1:B3")
        .with_array_kind(ArrayKind::Classic)
        .with_array_range("A1:A3".parse().unwrap());
    writer.add_row(0, [(0, anchor)], None).unwrap();
    writer
        .add_row(1, cells([(0, na()), (1, na())]), None)
        .unwrap();
    writer.add_row(3, cells([(0, na())]), None).unwrap();
    let tables = tables(&writer.finish().unwrap());
    let formulas: Vec<bool> = tables
        .split("<table:table-cell")
        .filter(|cell| cell.contains("office:value-type=\"error\""))
        .map(|cell| cell.contains("table:formula=\"of:=#N/A\""))
        .collect();
    assert_eq!(formulas, [false, true, true], "{tables}");
}

/// Every Cell of the first Sheet of `file` with a Formula: its place, its
/// Formula and its Cached Result, as `Debug`.
fn read_formulas(file: Vec<u8>) -> Vec<(u32, u16, Option<String>, String)> {
    let mut reader = reader(file);
    reader.select_sheet(0).unwrap();
    let mut formulas = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells().filter(|(_, cell)| cell.has_formula()) {
            formulas.push((
                row.index(),
                column,
                cell.formula().map(String::from),
                format!("{:?}", cell.value()),
            ));
        }
    }
    formulas
}

// Spec §5.2, §9.3 (Q21): a Formula is `table:formula` in OpenFormula after
// `of:=`, with its Cached Result as the Value of the Cell.
#[test]
fn formulas_read_back_with_their_cached_result() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let input = CellInput::new(Value::Number(3.0)).with_formula("=SUM(A1:A2,1)");
    writer.add_row(2, [(1, input)], None).unwrap();
    assert_eq!(
        read_formulas(writer.finish().unwrap()),
        [(
            2,
            1,
            Some("=SUM(A1:A2,1)".to_owned()),
            format!("{:?}", Value::Number(3.0))
        )]
    );
}

// Spec §5.2, §9.3 (#176): the first Cell of an array Formula has its size as
// `table:number-matrix-*-spanned`, also of one Cell; a dynamic array is a
// classic one.
#[test]
fn an_array_formula_has_its_size() {
    for kind in [ArrayKind::Classic, ArrayKind::Dynamic] {
        let mut writer = writer();
        writer.start_sheet("Data", &[]).unwrap();
        let array = |text| CellInput::new(1.0).with_formula(text).with_array_kind(kind);
        let cells = [
            (0, array("=SUM(C1:C4)")),
            (
                1,
                array("=C1:C4*2").with_array_range("B1:D4".parse().unwrap()),
            ),
        ];
        writer.add_row(0, cells, None).unwrap();
        let tables = tables(&writer.finish().unwrap());
        let spans: Vec<&str> = tables
            .split("<table:table-cell")
            .filter_map(|cell| cell.split_once(" table:number-matrix-"))
            .map(|(_, rest)| rest.split_once(" table:formula").unwrap().0)
            .collect();
        assert_eq!(
            spans,
            [
                "columns-spanned=\"1\" table:number-matrix-rows-spanned=\"1\"",
                "columns-spanned=\"3\" table:number-matrix-rows-spanned=\"4\"",
            ],
            "{kind:?}"
        );
    }
}

// Spec §5.2: without a Cached Result the Formula is written alone, even
// without a Style; an empty String stays an empty String, as in xlsx (user
// decision 6.18).
#[test]
fn an_empty_cached_result_is_not_an_empty_string() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let cells = [
        (0, CellInput::new(Value::Empty).with_formula("=A2")),
        (1, CellInput::new(Value::String("")).with_formula("=\"\"")),
    ];
    writer.add_row(0, cells, None).unwrap();
    assert_eq!(
        read_formulas(writer.finish().unwrap()),
        [
            (0, 0, Some("=A2".to_owned()), format!("{:?}", Value::Empty)),
            (
                0,
                1,
                Some("=\"\"".to_owned()),
                format!("{:?}", Value::String(""))
            ),
        ]
    );
}

// Spec §5.2: a Cached Result is written as the Value of a Cell: an Error
// Value keeps the Formula of the user, a Date takes the default data style
// of spec §5.3.1.
#[test]
fn cached_results_are_written_as_values() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let date = Date::new(2024, 2, 29).unwrap();
    let cells = [
        (
            0,
            CellInput::new(Value::Error(ErrorValue::Div0)).with_formula("=1/0"),
        ),
        (
            1,
            CellInput::new(Value::Date(date)).with_formula("=TODAY()"),
        ),
    ];
    writer.add_row(0, cells, None).unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        read_formulas(file.clone()),
        [
            (
                0,
                0,
                Some("=1/0".to_owned()),
                format!("{:?}", Value::Error(ErrorValue::Div0))
            ),
            (
                0,
                1,
                Some("=TODAY()".to_owned()),
                format!("{:?}", Value::Date(date))
            ),
        ]
    );
    let formats: Vec<_> = read_styles(file)
        .into_iter()
        .map(|(_, column, style)| (column, style.number_format))
        .collect();
    assert_eq!(formats, [(0, None), (1, Some("m/d/yyyy".into()))]);
}

// Spec §9.3: the Formula is escaped in its attribute and its CR LF are LF
// (ODF 1.4 Part 4 §5.14), read back as CR LF; a character that XML 1.0
// cannot hold is outside the grammar of spec §5.2.
#[test]
fn formula_text_survives_the_attribute() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let text = "=\"<&>\"\"\"&\r\n\"\tx\"";
    writer
        .add_row(
            0,
            [(0, CellInput::new(Value::Empty).with_formula(text))],
            None,
        )
        .unwrap();
    for text in ["=\"a\u{1}\"", "=\"\u{FFFE}\""] {
        let error = writer
            .add_row(
                1,
                [(2, CellInput::new(Value::Empty).with_formula(text))],
                None,
            )
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{text:?}: {error}");
        assert_eq!(error.location().column(), Some(2));
    }
    assert_eq!(
        read_formulas(writer.finish().unwrap()),
        [(0, 0, Some(text.to_owned()), format!("{:?}", Value::Empty))]
    );
}

// Spec §5.2: a Formula may cite a Sheet started later, ignoring case; a
// Sheet that never exists is `InvalidValue` at `finish`, with the first
// Cell that cites it.
#[test]
fn cited_sheets_are_checked_at_finish() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let later = CellInput::new(Value::Empty).with_formula("=summary!A1+'Other Sheet'!B2");
    writer.add_row(0, [(0, later)], None).unwrap();
    writer.start_sheet("Summary", &[]).unwrap();
    writer.start_sheet("Other Sheet", &[]).unwrap();
    assert!(writer.finish().is_ok());

    let mut other = self::writer();
    other.start_sheet("Data", &[]).unwrap();
    let missing = CellInput::new(Value::Empty).with_formula("=Missing!A1");
    other.add_row(3, [(4, missing)], None).unwrap();
    let error = other.finish().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue, "{error}");
    assert_eq!(error.location().sheet(), Some("Data"));
    assert_eq!(error.location().row(), Some(3));
    assert_eq!(error.location().column(), Some(4));
}

// Spec §5.2, §9.3 (user decision 6.18): a Formula outside the grammar, or
// with the constant `#GETTING_DATA`, which ODF 1.4 Part 4 §5.12 does not
// have, is `InvalidValue`; so is a Cached Result that is not a Value of ods.
// So are `#` and `@` (#575 Q2), also as `_xlfn.SINGLE`.
#[test]
fn formula_errors() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    for (text, value) in [
        ("=SUM(", Value::Empty),
        ("SUM(1)", Value::Empty),
        ("=IF(A1,#GETTING_DATA)", Value::Empty),
        ("={1,#GETTING_DATA}", Value::Empty),
        ("=SUM(F2#)", Value::Empty),
        ("=@A1:A2", Value::Empty),
        ("=_xlfn.SINGLE(H)", Value::Empty),
        ("=A1", Value::Error(ErrorValue::Spill)),
        ("=A1", Value::Number(f64::NAN)),
    ] {
        let input = CellInput::new(value).with_formula(text);
        let error = writer.add_row(0, [(1, input)], None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{text:?}: {error}");
        assert_eq!(error.location().column(), Some(1));
    }
}

// Spec §5.1: the other codes, `#GETTING_DATA` too, which the grammar of
// ODF 1.4 Part 4 §5.12 rejects, would not read back the same.
#[test]
fn other_error_values_are_invalid() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    for code in ["#GETTING_DATA", "#SPILL!", "#CALC!", "#MINE!"] {
        let value = Value::Error(ErrorValue::from_code(code));
        let error = writer
            .add_row(0, cells([(1, Value::Number(1.0)), (2, value)]), None)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{code}: {error}");
        assert_eq!(error.location().column(), Some(2));
    }
    // The rejected rows wrote nothing.
    writer
        .add_row(0, cells([(0, Value::Number(2.0))]), None)
        .unwrap();
    assert_eq!(
        read_rows(writer.finish().unwrap()),
        [row(0, [(0, Value::Number(2.0))])]
    );
}

// Spec §9.3 (Q6): LF opens a new `<text:p>`, TAB is `<text:tab/>`, the
// spaces that ODF white space handling would drop are `<text:s/>`
// (ODF 1.4 Part 3 §6.1.2).
#[test]
fn strings_read_back_with_their_white_space() {
    let texts = [
        "plain & <marked>",
        "  two leading, two  inside, two trailing  ",
        " ",
        "one\ntwo\n\nfour\n",
        "\ttab\t \tand space",
        "a    b",
        "😀 ünïcode",
    ];
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let values = texts
        .iter()
        .zip(0..)
        .map(|(&text, column)| (column, Value::String(text)));
    writer.add_row(0, cells(values.clone()), None).unwrap();
    let file = writer.finish().unwrap();
    let xml = tables(&file);
    for text in [
        r#"<table:table-cell office:value-type="string"><text:p>plain &amp; &lt;marked&gt;</text:p>"#,
        r#"<text:p><text:s text:c="2"/>two leading, two <text:s/>inside, two trailing<text:s text:c="2"/></text:p>"#,
        "<text:p>one</text:p><text:p>two</text:p><text:p/><text:p>four</text:p><text:p/>",
        "<text:p><text:tab/>tab<text:tab/><text:s/><text:tab/>and space</text:p>",
        r#"<text:p>a <text:s text:c="3"/>b</text:p>"#,
    ] {
        assert!(xml.contains(text), "{text} in {xml}");
    }
    assert_eq!(read_rows(file), [row(0, values)]);
}

// Spec §9.3 (Q6): CR LF and a lone CR are a line break, read back as LF; a
// character that XML 1.0 cannot hold is InvalidValue, since ods has no
// escape for it.
#[test]
fn carriage_returns_are_line_breaks_and_control_characters_are_invalid() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    for text in ["a\u{1}b", "\u{FFFE}"] {
        let error = writer
            .add_row(0, cells([(0, Value::String(text))]), None)
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{text:?}: {error}");
        assert_eq!(error.location().column(), Some(0));
    }
    writer
        .add_row(0, cells([(0, Value::String("a\r\nb\rc\r"))]), None)
        .unwrap();
    assert_eq!(
        read_rows(writer.finish().unwrap()),
        [row(0, [(0, Value::String("a\nb\nc\n"))])]
    );
}

// Spec §9.3 (Q12): a Date and a DateTime are a `date`, with the fraction of
// a second only when it is not zero, and every year from 1 to 9999; a
// Duration is a `time`, with hours beyond a day, and in days if negative.
#[test]
fn dates_and_durations_read_back() {
    let date = |y, m, d| Date::new(y, m, d).unwrap();
    let moment = |d, h, m, s, us| DateTime::new(d, h, m, s, us).unwrap();
    let values = [
        Value::Date(date(2024, 2, 29)),
        Value::Date(date(1, 1, 1)),
        Value::Date(date(9999, 12, 31)),
        Value::DateTime(moment(date(1899, 12, 30), 13, 5, 9, 0)),
        Value::DateTime(moment(date(2024, 3, 1), 0, 0, 0, 0)),
        Value::DateTime(moment(date(2024, 3, 1), 23, 59, 59, 120_000)),
        Value::DateTime(moment(date(9999, 12, 31), 0, 0, 0, 1)),
        Value::Duration(Duration::from_micros(0)),
        Value::Duration(Duration::from_micros(-90_000_000)),
        Value::Duration(Duration::from_micros(
            ((36 * 60 + 30) * 60 + 5) * 1_000_000 + 7,
        )),
        Value::Duration(Duration::from_micros(i64::MAX)),
        Value::Duration(Duration::from_micros(i64::MIN)),
    ];
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let values = values
        .into_iter()
        .zip(0..)
        .map(|(value, column)| (column, value));
    writer.add_row(0, cells(values.clone()), None).unwrap();
    let file = writer.finish().unwrap();
    let xml = tables(&file);
    for text in [
        r#"office:value-type="date" office:date-value="2024-02-29""#,
        r#"office:date-value="0001-01-01""#,
        r#"office:date-value="2024-03-01T00:00:00""#,
        r#"office:date-value="2024-03-01T23:59:59.12""#,
        r#"office:date-value="9999-12-31T00:00:00.000001""#,
        r#"office:value-type="time" office:time-value="PT00H00M00S""#,
        r#"office:time-value="PT36H30M05.000007S""#,
    ] {
        assert!(xml.contains(text), "{text} in {xml}");
    }
    assert_eq!(read_rows(file), [row(0, values)]);
}

// Spec §9.3: the shortest `office:value` that reads back identical, `-0` as
// `0`; subnormals are written, since LibreOffice reads them exactly (6.16).
#[test]
fn numbers_read_back_identical() {
    let numbers = [
        0.1,
        1.0 / 3.0,
        f64::MAX,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        -1e-310,
        123_456_789_012_345_680_000.0,
        1e21,
    ];
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let values = numbers
        .iter()
        .zip(0..)
        .map(|(&n, column)| (column, Value::Number(n)));
    writer.add_row(0, cells(values.clone()), None).unwrap();
    writer
        .add_row(1, cells([(0, Value::Number(-0.0))]), None)
        .unwrap();
    let file = writer.finish().unwrap();
    assert!(tables(&file).contains(r#"office:value="0""#), "-0 as 0");
    assert_eq!(
        read_rows(file),
        [row(0, values), row(1, [(0, Value::Number(0.0))])]
    );
}

// Spec §9.3 (6.16): the columns cover the grid; skipped rows and Cells are
// repetitions, with nothing up to the end of the grid; a row of empty Cells
// without a Style writes nothing.
#[test]
fn skipped_rows_and_cells_are_repetitions() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let one = || cells([(1, Value::Number(1.0))]);
    writer.add_row(1, one(), None).unwrap();
    writer.add_row(2, one(), None).unwrap();
    let empty = [(0, Value::Empty), (1, Value::String(""))];
    writer.add_row(3, cells(empty), None).unwrap();
    writer
        .add_row(
            6,
            cells([(0, Value::Bool(false)), (4, Value::Number(2.0))]),
            None,
        )
        .unwrap();
    let error = writer.add_row(3, one(), None).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage, "the empty row 3 counts");
    let number = r#"<table:table-cell office:value-type="float" office:value="1"><text:p/></table:table-cell>"#;
    assert_eq!(
        tables(&writer.finish().unwrap()),
        [
            r#"<table:table table:name="Data" table:style-name="ta1">"#,
            r#"<table:table-column table:number-columns-repeated="16384"/>"#,
            "<table:table-row><table:table-cell/></table:table-row>",
            "<table:table-row><table:table-cell/>",
            number,
            "</table:table-row><table:table-row><table:table-cell/>",
            number,
            "</table:table-row>",
            r#"<table:table-row table:number-rows-repeated="3"><table:table-cell/></table:table-row>"#,
            r#"<table:table-row><table:table-cell table:style-name="ce0-boolean" office:value-type="boolean" office:boolean-value="false"><text:p/></table:table-cell>"#,
            r#"<table:table-cell table:number-columns-repeated="3"/>"#,
            r#"<table:table-cell office:value-type="float" office:value="2"><text:p/></table:table-cell>"#,
            "</table:table-row></table:table>",
        ]
        .concat()
    );
}

// Spec §9.0 grid, §8: a row with an error writes nothing, and the Writer
// stays usable.
#[test]
fn rows_outside_the_rules_write_nothing() {
    let mut writer = writer();
    let one = || cells([(0, Value::Number(1.0))]);
    assert_eq!(
        writer.add_row(0, one(), None).unwrap_err().kind(),
        ErrorKind::Usage,
        "no Sheet"
    );
    writer.start_sheet("Data", &[]).unwrap();
    let cases = [
        (
            1_048_576,
            cells([(0, Value::Number(1.0))]),
            ErrorKind::LimitExceeded,
        ),
        (
            0,
            cells([(16_384, Value::Number(1.0))]),
            ErrorKind::LimitExceeded,
        ),
        (
            0,
            cells([(1, Value::Number(1.0)), (1, Value::Number(2.0))]),
            ErrorKind::Usage,
        ),
        (
            0,
            cells([(0, Value::Number(1.0)), (1, Value::Number(f64::NAN))]),
            ErrorKind::InvalidValue,
        ),
        (
            0,
            cells([(0, Value::Number(f64::INFINITY))]),
            ErrorKind::InvalidValue,
        ),
    ];
    for (index, row_cells, kind) in cases {
        let error = writer.add_row(index, row_cells, None).unwrap_err();
        assert_eq!(error.kind(), kind, "{error}");
    }
    writer
        .add_row(1_048_575, cells([(16_383, Value::Number(3.0))]), None)
        .unwrap();
    assert_eq!(
        read_rows(writer.finish().unwrap()),
        [row(1_048_575, [(16_383, Value::Number(3.0))])]
    );
}

// The schema of `table:table` asks for one column and one row.
#[test]
fn a_sheet_without_rows_has_one_empty_row() {
    let mut writer = writer();
    writer.start_sheet("Empty", &[]).unwrap();
    writer.add_row(0, cells([(2, Value::Empty)]), None).unwrap();
    assert_eq!(
        tables(&writer.finish().unwrap()),
        [
            r#"<table:table table:name="Empty" table:style-name="ta1">"#,
            r#"<table:table-column table:number-columns-repeated="16384"/>"#,
            "<table:table-row><table:table-cell/></table:table-row></table:table>",
        ]
        .concat()
    );
}

/// The `office:automatic-styles` of `content.xml`.
fn automatic_styles(file: &[u8]) -> String {
    let (_, content) = parts(file)
        .into_iter()
        .find(|(name, _)| name == "content.xml")
        .unwrap();
    let start = content.find("<office:automatic-styles").unwrap();
    let end = content.find("</office:automatic-styles>").unwrap() + 26;
    content[start..end].to_owned()
}

// Spec §9.3: every table has the automatic table style `ta1`, shown, as
// LibreOffice writes it; OpenSpout 4.33 does not read a table without one.
#[test]
fn every_table_has_a_shown_table_style() {
    let mut writer = writer();
    writer.start_sheet("First", &[]).unwrap();
    writer.start_sheet("Second", &[]).unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        automatic_styles(&file),
        [
            "<office:automatic-styles>",
            r#"<style:style style:name="ta1" style:family="table">"#,
            r#"<style:table-properties table:display="true"/></style:style>"#,
            "</office:automatic-styles>",
        ]
        .concat()
    );
    let tables = tables(&file);
    assert!(tables.starts_with(r#"<table:table table:name="First" table:style-name="ta1">"#));
    assert!(tables.contains(r#"<table:table table:name="Second" table:style-name="ta1">"#));
}

// Spec §5.4, §9.3 (Q29): the widths of the fixture `column-widths-calibri11`
// become automatic column styles with the `style:column-width` Excel wrote
// in its ods; the default width is not written, a hidden column is only
// collapsed, without a width (#531), and the widths read back in the pixels
// of Excel.
#[test]
fn widths_become_column_styles_as_excel_writes_them() {
    let widths = [
        (0, 0.0),
        (1, 0.5),
        (2, 1.0),
        (3, 2.0),
        (4, 8.43),
        (5, 10.0),
        (6, 15.5),
        (7, 50.0),
        (8, 100.0),
        (9, 255.0),
        (10, 255.0),
    ];
    let mut writer = writer();
    writer.start_sheet("Widths", &widths).unwrap();
    writer.start_sheet("Again", &[(2, 15.5), (5, 1.0)]).unwrap();
    let file = writer.finish().unwrap();
    let column = |name: &str, width: &str| {
        format!(
            r#"<style:style style:name="{name}" style:family="table-column"><style:table-column-properties style:column-width="{width}"/></style:style>"#
        )
    };
    assert_eq!(
        automatic_styles(&file),
        [
            "<office:automatic-styles>".to_owned(),
            column("co1", "0.15875cm"),
            column("co2", "0.3175cm"),
            column("co3", "0.502708333333333cm"),
            column("co4", "1.984375cm"),
            column("co5", "3.01625cm"),
            column("co6", "9.39270833333333cm"),
            column("co7", "18.653125cm"),
            column("co8", "47.3604166666667cm"),
            r#"<style:style style:name="ta1" style:family="table"><style:table-properties table:display="true"/></style:style>"#.to_owned(),
            "</office:automatic-styles>".to_owned(),
        ]
        .concat()
    );
    assert_eq!(
        tables(&file),
        [
            r#"<table:table table:name="Widths" table:style-name="ta1">"#,
            r#"<table:table-column table:visibility="collapse"/>"#,
            r#"<table:table-column table:style-name="co1"/>"#,
            r#"<table:table-column table:style-name="co2"/>"#,
            r#"<table:table-column table:style-name="co3"/>"#,
            "<table:table-column/>",
            r#"<table:table-column table:style-name="co4"/>"#,
            r#"<table:table-column table:style-name="co5"/>"#,
            r#"<table:table-column table:style-name="co6"/>"#,
            r#"<table:table-column table:style-name="co7"/>"#,
            r#"<table:table-column table:style-name="co8" table:number-columns-repeated="2"/>"#,
            r#"<table:table-column table:number-columns-repeated="16373"/>"#,
            "<table:table-row><table:table-cell/></table:table-row></table:table>",
            r#"<table:table table:name="Again" table:style-name="ta1">"#,
            r#"<table:table-column table:number-columns-repeated="2"/>"#,
            r#"<table:table-column table:style-name="co5"/>"#,
            r#"<table:table-column table:number-columns-repeated="2"/>"#,
            r#"<table:table-column table:style-name="co2"/>"#,
            r#"<table:table-column table:number-columns-repeated="16378"/>"#,
            "<table:table-row><table:table-cell/></table:table-row></table:table>",
        ]
        .concat()
    );
    let mut reader = reader(file);
    reader.select_sheet(0).unwrap();
    let pixels: Vec<(u16, u16)> = reader.column_widths().unwrap().iter_pixels().collect();
    assert_eq!(
        pixels,
        [
            (0, 0),
            (1, 6),
            (2, 12),
            (3, 19),
            (5, 75),
            (6, 114),
            (7, 355),
            (8, 705),
            (9, 1790),
            (10, 1790)
        ]
    );
}

// Spec §5.4: the checks of the widths, shared with the other writers; the
// Writer stays usable.
#[test]
fn width_errors_are_recoverable() {
    let mut writer = writer();
    let kind = |result: cellstream::Result<()>| result.unwrap_err().kind();
    assert_eq!(
        kind(writer.start_sheet("S", &[(16_384, 1.0)])),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(writer.start_sheet("S", &[(0, f64::NAN)])),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(writer.start_sheet("S", &[(1, 2.0), (1, 3.0)])),
        ErrorKind::Usage
    );
    writer.start_sheet("S", &[(16_383, 2.0)]).unwrap();
    writer.finish().unwrap();
}

// Spec §5.6, §9.3: the properties go to `meta.xml`, the last part, in the
// order and with the elements of the fixture `properties.ods` of Excel, one
// `meta:keyword`, the dates in UTC; they read back as written.
#[test]
fn properties_go_to_meta_xml_and_read_back() {
    let mut properties = DocumentProperties::default();
    properties.title = Some("Titolo è € 日本語 😀".into());
    properties.subject = Some("Oggetto <&>".into());
    properties.author = Some("Ada".into());
    properties.keywords = Some("uno, due, tre".into());
    properties.description = Some("Descrizione su\ndue righe".into());
    properties.last_modified_by = Some(String::new());
    properties.created = Some(Timestamp::from_unix_seconds(1_779_137_466));
    properties.modified = Some(Timestamp::from_unix_seconds(-11_644_473_600));
    let options = WriteOptions::default().properties(properties.clone());
    let mut writer = ods::Writer::create(Vec::new(), options).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let file = writer.finish().unwrap();
    let parts = parts(&file);
    let names: Vec<&str> = parts.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "mimetype",
            "META-INF/manifest.xml",
            "styles.xml",
            "content.xml",
            "meta.xml"
        ]
    );
    assert!(
        parts[1].1.contains(
            r#"<manifest:file-entry manifest:full-path="meta.xml" manifest:media-type="text/xml"/></manifest:manifest>"#
        ),
        "{}",
        parts[1].1
    );
    assert_eq!(
        parts[4].1,
        [
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            "\n",
            r#"<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0""#,
            r#" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0""#,
            r#" xmlns:dc="http://purl.org/dc/elements/1.1/" office:version="1.4"><office:meta>"#,
            "<dc:title>Titolo è € 日本語 😀</dc:title>",
            "<dc:description>Descrizione su\ndue righe</dc:description>",
            "<dc:subject>Oggetto &lt;&amp;&gt;</dc:subject>",
            "<meta:keyword>uno, due, tre</meta:keyword>",
            "<meta:initial-creator>Ada</meta:initial-creator>",
            "<dc:creator></dc:creator>",
            "<meta:creation-date>2026-05-18T20:51:06Z</meta:creation-date>",
            "<dc:date>1601-01-01T00:00:00Z</dc:date>",
            "</office:meta></office:document-meta>",
        ]
        .concat()
    );
    assert_eq!(reader(file).properties().unwrap(), properties);
}

// Spec §5.6: only the properties set are written.
#[test]
fn only_the_properties_set_are_written() {
    let mut properties = DocumentProperties::default();
    properties.title = Some(String::new());
    let options = WriteOptions::default().properties(properties);
    let mut writer = ods::Writer::create(Vec::new(), options).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let parts = parts(&writer.finish().unwrap());
    assert!(
        parts[4]
            .1
            .ends_with("<office:meta><dc:title></dc:title></office:meta></office:document-meta>"),
        "{}",
        parts[4].1
    );
}

// Spec §5.6, §9.0: the properties are checked by `create`.
#[test]
fn properties_outside_the_limits_are_refused_by_create() {
    let kind = |properties: DocumentProperties| {
        let options = WriteOptions::default().properties(properties);
        ods::Writer::create(Vec::new(), options).unwrap_err().kind()
    };
    let mut properties = DocumentProperties::default();
    properties.keywords = Some("a\u{1}b".into());
    assert_eq!(kind(properties), ErrorKind::InvalidValue);
    let mut properties = DocumentProperties::default();
    properties.last_modified_by = Some("x".repeat(32_768));
    assert_eq!(kind(properties), ErrorKind::LimitExceeded);
    let mut properties = DocumentProperties::default();
    properties.created = Some(Timestamp::from_unix_seconds(-11_644_473_601));
    assert_eq!(kind(properties), ErrorKind::InvalidValue);
}

// Spec §6 (Q1): the facade writes ods, and `create_path` picks it from
// `.ods` in any case, renaming the sibling file at `finish`.
#[test]
fn the_facade_and_create_path_write_ods() {
    let mut writer = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(0, cells([(0, Value::String("hello"))]), None)
        .unwrap();
    assert_eq!(
        read_rows(writer.finish().unwrap()),
        [row(0, [(0, Value::String("hello"))])]
    );

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.ODS");
    let mut writer = cellstream::create_path(&path, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(2, cells([(1, Value::Number(4.0))]), None)
        .unwrap();
    assert!(!path.exists(), "nothing at the path before finish");
    writer.finish().unwrap();
    let mut reader = cellstream::open_path(&path, ReadOptions::default()).unwrap();
    assert_eq!(reader.format(), Format::Ods);
    reader.select_sheet(0).unwrap();
    let read = reader.next_row().unwrap().unwrap();
    assert_eq!(read.index(), 2);
    assert_eq!(read.get(1).unwrap().value(), Value::Number(4.0));
}

/// Every Cell of the first Sheet of `file`: row, column and Style.
fn read_styles(file: Vec<u8>) -> Vec<(u32, u16, Style)> {
    let mut reader = reader(file);
    reader.select_sheet(0).unwrap();
    let mut cells = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        let index = row.index();
        let ids: Vec<_> = row.cells().map(|(c, cell)| (c, cell.style())).collect();
        for (column, id) in ids {
            cells.push((index, column, id));
        }
    }
    cells
        .into_iter()
        .map(|(row, column, id)| (row, column, reader.style(id).unwrap().clone()))
        .collect()
}

fn bold() -> Style {
    let mut style = Style::default();
    style.font.bold = Some(true);
    style
}

// Spec §5.3, §9.3: a registered Style reaches the Cells that cite it, or
// whose row cites it, empty Cells included; equal Styles share one id.
#[test]
fn styles_read_back_on_their_cells() {
    let mut writer = writer();
    let bold = writer.add_style(bold()).unwrap();
    assert_eq!(writer.add_style(self::bold()).unwrap(), bold);
    let mut framed = Style::default();
    framed.font.name = Some("Aptos Narrow".into());
    framed.font.color = Some(Color::rgb(0xC0, 0, 0));
    framed.fill = Some(Color::rgb(0xFF, 0xFF, 0));
    framed.borders = Borders::all(BorderStyle::Thin, Some(Color::rgb(0, 0, 0xFF)));
    framed.h_align = Some(HAlign::Center);
    framed.wrap_text = Some(true);
    let framed_id = writer.add_style(framed.clone()).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(
            0,
            [
                (0, CellInput::new(1.0)),
                (1, CellInput::new("x").with_style(framed_id)),
                (2, CellInput::new(Value::Empty)),
            ],
            Some(bold),
        )
        .unwrap();
    // An empty Cell without a Style is not written.
    writer.add_row(1, cells([(0, Value::Empty)]), None).unwrap();
    writer
        .add_row(2, cells([(1, Value::Number(2.0))]), None)
        .unwrap();
    assert_eq!(
        read_styles(writer.finish().unwrap()),
        [
            (0, 0, self::bold()),
            (0, 1, framed),
            (0, 2, self::bold()),
            (2, 1, Style::default()),
        ]
    );
}

fn formatted(format: &str) -> Style {
    let mut style = Style::default();
    style.number_format = Some(format.into());
    style
}

// Spec §5.3.1 (D6, #792 10.5b): with `Approximate`, a Number Format ods
// cannot hold loses its language or its colour, if they are all that is in
// the way, or becomes `General`; a date keeps its type with the default
// data style if the format was of that type, and is otherwise a `float`.
// With `Strict` it is `InvalidValue`, and malformed it is with any.
#[test]
fn an_untranslatable_number_format_is_approximated_unless_strict() {
    let day = Date::new(2024, 5, 17).unwrap();
    let noon = DateTime::new(day, 12, 0, 0, 0).unwrap();
    let time = Duration::from_micros(3_600_000_000);
    // The format, the Value, then the format and the Value read back.
    let cases: [(&str, Value<'_>, &str, Value<'_>); 13] = [
        // `[DBNum1]` is neither a language nor a colour (#810).
        (
            "[DBNum1][$-804]0",
            Value::Number(2.0),
            "General",
            Value::Number(2.0),
        ),
        ("[DBNum1]yyyy-mm-dd", day.into(), "m/d/yyyy", day.into()),
        ("mmmmm", day.into(), "m/d/yyyy", day.into()),
        ("mmmmm", noon.into(), "m/d/yyyy h:mm", noon.into()),
        ("h:mm A/P", time.into(), "[h]:mm:ss", time.into()),
        ("h:mm A/P", day.into(), "General", Value::Number(45429.0)),
        ("0 AM/PM", day.into(), "General", Value::Number(45429.0)),
        ("mmmmm", Value::Number(2.0), "General", Value::Number(2.0)),
        ("[$-F800]yyyy-mm-dd", day.into(), "yyyy-mm-dd", day.into()),
        (
            "[$-x-sysdate]yyyy-mm-dd",
            day.into(),
            "yyyy-mm-dd",
            day.into(),
        ),
        (
            "[$€-1FFF] 0",
            Value::Number(2.0),
            "[$€] 0",
            Value::Number(2.0),
        ),
        (
            "[Color10]0.00",
            Value::Number(2.0),
            "0.00",
            Value::Number(2.0),
        ),
        (
            "[Color10]0;[<0]-0",
            Value::Number(2.0),
            "General",
            Value::Number(2.0),
        ),
    ];
    let options = WriteOptions::default().style_fidelity(StyleFidelity::Strict);
    let mut strict = ods::Writer::create(Vec::new(), options).unwrap();
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    for ((format, value, ..), at) in cases.iter().zip(0..) {
        assert_eq!(
            strict.add_style(formatted(format)).unwrap_err().kind(),
            ErrorKind::InvalidValue,
            "{format}"
        );
        let id = writer.add_style(formatted(format)).unwrap();
        let cell = CellInput::new(value.clone()).with_style(id);
        writer.add_row(at, [(0, cell)], None).unwrap();
    }
    for format in ["0;0;0;0;0", "\"open", "[DBNum5]0"] {
        assert_eq!(
            writer.add_style(formatted(format)).unwrap_err().kind(),
            ErrorKind::InvalidValue,
            "{format}"
        );
    }
    let file = writer.finish().unwrap();
    let formats: Vec<_> = read_styles(file.clone())
        .into_iter()
        .map(|(_, _, style)| style.number_format.unwrap_or_else(|| "General".into()))
        .collect();
    assert_eq!(formats, cases.each_ref().map(|case| case.2));
    let expected: Vec<_> = cases
        .into_iter()
        .zip(0..)
        .map(|((_, _, _, read), at)| row(at, [(0, read)]))
        .collect();
    assert_eq!(read_rows(file), expected);
}

// Spec §5.3.1: the Number Format of a Style is a data style of its own,
// read back in the canonical form.
#[test]
fn number_formats_read_back() {
    let mut writer = writer();
    let mut bold_percent = formatted("0.0%");
    bold_percent.font.bold = Some(true);
    let formats = [
        bold_percent,
        formatted("#,##0.00;[Red]-#,##0.00"),
        formatted("yyyy-mm-dd hh:mm"),
        formatted("@"),
    ];
    let ids: Vec<_> = formats
        .iter()
        .map(|style| writer.add_style(style.clone()).unwrap())
        .collect();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(
            0,
            ids.iter()
                .zip(0..)
                .map(|(&id, column)| (column, CellInput::new(Value::Empty).with_style(id))),
            None,
        )
        .unwrap();
    let read: Vec<_> = read_styles(writer.finish().unwrap())
        .into_iter()
        .map(|(_, _, style)| style)
        .collect();
    assert_eq!(read, formats);
}

// Spec §5.3.1 (Q28): a date or a Bool whose Style has no Number Format
// gets the default data style of its kind, read back in the canonical form
// (a Bool as General), with the other attributes of its Style; a DateTime
// at midnight stays a DateTime; an explicit Number Format wins.
#[test]
fn dates_and_bools_get_default_data_styles() {
    let mut writer = writer();
    let bold = writer.add_style(bold()).unwrap();
    let explicit = writer.add_style(formatted("yyyy-mm-dd")).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let day = Date::new(2024, 2, 29).unwrap();
    let midnight = DateTime::new(day, 0, 0, 0, 0).unwrap();
    let values = [
        (0, CellInput::new(day)),
        (1, CellInput::new(midnight)),
        (2, CellInput::new(Duration::from_micros(-90_000_000))),
        (3, CellInput::new(true)),
        (4, CellInput::new(day).with_style(bold)),
        (5, CellInput::new(day)),
        (6, CellInput::new(day).with_style(explicit)),
    ];
    writer.add_row(0, values, None).unwrap();
    let file = writer.finish().unwrap();
    let with = |mut style: Style, format: &str| {
        style.number_format = Some(format.into());
        style
    };
    let read: Vec<_> = read_styles(file.clone())
        .into_iter()
        .map(|(_, column, style)| (column, style))
        .collect();
    assert_eq!(
        read,
        [
            (0, formatted("m/d/yyyy")),
            (1, formatted("m/d/yyyy h:mm")),
            (2, formatted("[h]:mm:ss")),
            (3, Style::default()),
            (4, with(self::bold(), "m/d/yyyy")),
            (5, formatted("m/d/yyyy")),
            (6, formatted("yyyy-mm-dd")),
        ]
    );
    assert_eq!(
        read_rows(file),
        [row(
            0,
            [
                (0, Value::Date(day)),
                (1, Value::DateTime(midnight)),
                (2, Value::Duration(Duration::from_micros(-90_000_000))),
                (3, Value::Bool(true)),
                (4, Value::Date(day)),
                (5, Value::Date(day)),
                (6, Value::Date(day)),
            ]
        )]
    );
}

// Spec §9.3 (#433, #792 10.2c): Excel reads a negative `time` as an error,
// so a negative Duration is a `float` in days with the data style of its
// Number Format, the default one without it, and reads back as a Duration.
// The days are those Excel writes in `excel/ods-probes.ods`.
#[test]
fn a_negative_duration_is_its_days() {
    let minus_hour = Duration::from_micros(-3_600_000_000);
    let mut writer = writer();
    let styles = [
        bold(),
        formatted("h:mm:ss"),
        formatted("[h]:mm:ss"),
        formatted("[mm]:ss"),
        // Its data style is that of the last section, a number.
        formatted("[h]:mm;0.00"),
    ];
    let styles = styles.map(|style| writer.add_style(style).unwrap());
    writer.start_sheet("S", &[]).unwrap();
    let mut expected = vec![row(0, [(0, Value::Duration(minus_hour))])];
    writer
        .add_row(0, [(0, CellInput::new(minus_hour))], None)
        .unwrap();
    for (id, at) in styles.into_iter().zip(0..) {
        // With the Style of the Cell, then with that of the row, as the
        // Cached Result of a Formula.
        let own = CellInput::new(minus_hour).with_style(id);
        writer.add_row(2 * at + 1, [(0, own)], None).unwrap();
        let result = CellInput::new(minus_hour).with_formula("=A1");
        writer.add_row(2 * at + 2, [(0, result)], Some(id)).unwrap();
        expected.push(row(2 * at + 1, [(0, Value::Duration(minus_hour))]));
        expected.push(row(2 * at + 2, [(0, Value::Duration(minus_hour))]));
    }
    let file = writer.finish().unwrap();
    let xml = tables(&file);
    let days = r#"office:value-type="float" office:value="-0.041666666666666664""#;
    assert_eq!(xml.matches(days).count(), 11, "{xml}");
    assert!(!xml.contains("office:time-value"), "{xml}");
    let formats: Vec<_> = read_styles(file.clone())
        .into_iter()
        .map(|(_, _, style)| style.number_format.unwrap())
        .collect();
    assert_eq!(formats[0], "[h]:mm:ss");
    assert_eq!(formats[1], "[h]:mm:ss");
    assert_eq!(formats[3], "h:mm:ss");
    assert_eq!(read_rows(file), expected);
}

// Spec §9.3 (#435, #792 10.2b): Excel ignores the Number Format of a `date`
// that is not a date and of a `time` that is not a time, so those Cells are
// a `float` with the serial of Excel, read back as a Number; before 1900
// there is no serial, and the Cell stays a `date`. The serials are those of
// Excel in `excel/generation-log-ods-probes.json`.
#[test]
fn a_date_or_duration_with_the_format_of_another_type_is_its_serial() {
    let date = |y, m, d| Date::new(y, m, d).unwrap();
    let noon = |date| DateTime::new(date, 12, 0, 0, 0).unwrap();
    let day = date(2024, 3, 1);
    let hours = |n: i64| Duration::from_micros(n * 3_600_000_000);
    // The Value, its Number Format and, if it changes, the Number it reads
    // back as.
    let cases: [(Value<'_>, &str, Option<f64>); 21] = [
        (day.into(), "0.00", Some(45352.0)),
        (day.into(), "General", Some(45352.0)),
        (day.into(), "@", Some(45352.0)),
        (day.into(), "[h]:mm:ss", Some(45352.0)),
        (noon(day).into(), "0%", Some(45352.5)),
        (noon(day).into(), "hh:mm", Some(45352.5)),
        (date(1900, 3, 1).into(), "0.00", Some(61.0)),
        (date(1900, 2, 28).into(), "0.00", Some(59.0)),
        (date(1900, 1, 1).into(), "0.00", Some(1.0)),
        (date(1899, 12, 31).into(), "0.00", None),
        (noon(date(1899, 12, 31)).into(), "0.00", None),
        (date(1850, 1, 1).into(), "[h]:mm:ss", None),
        (day.into(), "yyyy-mm-dd", None),
        (day.into(), "yyyy-mm-dd hh:mm", None),
        (noon(day).into(), "yyyy-mm-dd", None),
        (hours(36).into(), "0.00", Some(1.5)),
        (hours(36).into(), "yyyy-mm-dd", Some(1.5)),
        (hours(-36).into(), "General", Some(-1.5)),
        (hours(36).into(), "yyyy-mm-dd hh:mm", Some(1.5)),
        (hours(36).into(), "hh:mm", None),
        (hours(36).into(), "[h]:mm:ss", None),
    ];
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    let mut expected = Vec::new();
    for ((value, format, serial), at) in cases.into_iter().zip(0..) {
        let id = writer.add_style(formatted(format)).unwrap();
        // With the Style of the Cell, then with that of the row, as the
        // Cached Result of a Formula.
        let own = CellInput::new(value.clone()).with_style(id);
        writer.add_row(2 * at, [(0, own)], None).unwrap();
        let result = CellInput::new(value.clone()).with_formula("=A1");
        writer.add_row(2 * at + 1, [(0, result)], Some(id)).unwrap();
        let read = serial.map_or(value, Value::Number);
        expected.push(row(2 * at, [(0, read.clone())]));
        expected.push(row(2 * at + 1, [(0, read)]));
    }
    let file = writer.finish().unwrap();
    assert!(tables(&file).contains(r#"office:value-type="float" office:value="45352.5""#));
    assert_eq!(read_rows(file), expected);
}

// Spec §5.3: an empty font name (user decision in 6.17, as xlsx and xls)
// and an attribute ods only approximates with `Strict` are `InvalidValue`
// in `add_style`; a StyleId of another Writer is a usage error.
#[test]
fn style_errors() {
    let mut writer = writer();
    let mut empty_font = Style::default();
    empty_font.font.name = Some(String::new());
    assert_eq!(
        writer.add_style(empty_font).unwrap_err().kind(),
        ErrorKind::InvalidValue
    );
    let mut hair = Style::default();
    hair.borders = Borders::all(BorderStyle::Hair, None);
    assert!(writer.add_style(hair.clone()).is_ok(), "approximated");
    let options = WriteOptions::default().style_fidelity(StyleFidelity::Strict);
    let mut strict = ods::Writer::create(Vec::new(), options).unwrap();
    assert_eq!(
        strict.add_style(hair).unwrap_err().kind(),
        ErrorKind::InvalidValue
    );
    // `writer` has one Style besides the default, `strict` two.
    strict.add_style(bold()).unwrap();
    let mut italic = Style::default();
    italic.font.italic = Some(true);
    let foreign = strict.add_style(italic).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let error = writer
        .add_row(0, [(0, CellInput::new(1.0).with_style(foreign))], None)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
}

// Spec §9.3: the automatic styles and the fonts they name come before the
// body of `content.xml`, and a Cell names its style.
#[test]
fn automatic_styles_precede_the_body() {
    let mut writer = writer();
    let mut arial = bold();
    arial.font.name = Some("Arial".into());
    let arial = writer.add_style(arial).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(
            0,
            [(1, CellInput::new(Value::Empty).with_style(arial))],
            None,
        )
        .unwrap();
    let file = writer.finish().unwrap();
    let (_, content) = parts(&file)
        .into_iter()
        .find(|(name, _)| name == "content.xml")
        .unwrap();
    let head = &content[..content.find("<office:body>").unwrap()];
    assert!(
        head.ends_with(
            r#"<office:font-face-decls><style:font-face style:name="Arial" svg:font-family="Arial"/></office:font-face-decls><office:automatic-styles><style:style style:name="ce1" style:family="table-cell"><style:text-properties style:font-name="Arial" fo:font-weight="bold"/></style:style><style:style style:name="ta1" style:family="table"><style:table-properties table:display="true"/></style:style></office:automatic-styles>"#
        ),
        "{head}"
    );
    assert!(
        tables(&file).contains(
            r#"<table:table-row><table:table-cell/><table:table-cell table:style-name="ce1"/></table:table-row>"#
        ),
        "{}",
        tables(&file)
    );
}

// Spec §5.5, §9.3 (Q30), ODF 1.4 Part 3 §9.1.5, §19.681, §19.683: the
// merged ranges of the fixture `merged.ods` of Excel, in the rows the user
// writes: each anchor has both spans, each covered Cell is a
// `covered-table-cell`, with the Value the user wrote in it.
#[test]
fn merged_ranges_are_inline_as_excel_writes_them() {
    let mut writer = writer();
    writer.start_sheet("Merged", &[]).unwrap();
    writer.merge_cells(range(0, 0, 0, 2)).unwrap();
    writer.merge_cells(range(2, 2, 4, 4)).unwrap();
    writer.merge_cells(range(2, 0, 5, 0)).unwrap();
    writer
        .add_row(0, cells([(0, Value::String("A1:C1"))]), None)
        .unwrap();
    writer
        .add_row(
            2,
            cells([(0, Value::String("A3:A6")), (2, Value::String("C3:E5"))]),
            None,
        )
        .unwrap();
    writer
        .add_row(3, cells([(3, Value::Number(4.0))]), None)
        .unwrap();
    writer.add_row(4, cells([]), None).unwrap();
    writer.add_row(5, cells([]), None).unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        tables(&file),
        [
            r#"<table:table table:name="Merged" table:style-name="ta1">"#,
            r#"<table:table-column table:number-columns-repeated="16384"/>"#,
            r#"<table:table-row><table:table-cell table:number-columns-spanned="3" table:number-rows-spanned="1" office:value-type="string"><text:p>A1:C1</text:p></table:table-cell>"#,
            r#"<table:covered-table-cell table:number-columns-repeated="2"/></table:table-row>"#,
            "<table:table-row><table:table-cell/></table:table-row>",
            r#"<table:table-row><table:table-cell table:number-columns-spanned="1" table:number-rows-spanned="4" office:value-type="string"><text:p>A3:A6</text:p></table:table-cell>"#,
            "<table:table-cell/>",
            r#"<table:table-cell table:number-columns-spanned="3" table:number-rows-spanned="3" office:value-type="string"><text:p>C3:E5</text:p></table:table-cell>"#,
            r#"<table:covered-table-cell table:number-columns-repeated="2"/></table:table-row>"#,
            "<table:table-row><table:covered-table-cell/><table:table-cell/><table:covered-table-cell/>",
            r#"<table:covered-table-cell office:value-type="float" office:value="4"><text:p/></table:covered-table-cell>"#,
            "<table:covered-table-cell/></table:table-row>",
            "<table:table-row><table:covered-table-cell/><table:table-cell/>",
            r#"<table:covered-table-cell table:number-columns-repeated="3"/></table:table-row>"#,
            "<table:table-row><table:covered-table-cell/></table:table-row>",
            "</table:table>",
        ]
        .concat()
    );
    let mut reader = reader(file);
    reader.select_sheet(0).unwrap();
    let mut values = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        for (column, cell) in row.cells() {
            values.push((row.index(), column, format!("{:?}", cell.value())));
        }
    }
    assert_eq!(
        values,
        [
            (0, 0, format!("{:?}", Value::String("A1:C1"))),
            (2, 0, format!("{:?}", Value::String("A3:A6"))),
            (2, 2, format!("{:?}", Value::String("C3:E5"))),
            (3, 3, format!("{:?}", Value::Number(4.0))),
        ]
    );
    assert_eq!(
        reader.merged_ranges().unwrap(),
        [range(0, 0, 0, 2), range(2, 0, 5, 0), range(2, 2, 4, 4)]
    );
}

// Spec §5.5, §9.3 (Q30): every covered Cell is a `covered-table-cell`,
// also in the rows the user does not write, as in the fixture `merged.ods`
// of Excel, which writes only the anchors; equal rows are one row with
// `table:number-rows-repeated`.
#[test]
fn rows_not_written_hold_their_covered_cells() {
    let mut writer = writer();
    writer.start_sheet("Merged", &[]).unwrap();
    writer.merge_cells(range(0, 0, 0, 2)).unwrap();
    writer.merge_cells(range(2, 0, 5, 0)).unwrap();
    writer.merge_cells(range(2, 2, 4, 4)).unwrap();
    writer.merge_cells(range(9, 0, 1999, 25)).unwrap();
    writer
        .add_row(0, cells([(0, Value::String("A1:C1"))]), None)
        .unwrap();
    writer
        .add_row(
            2,
            cells([(0, Value::String("A3:A6")), (2, Value::String("C3:E5"))]),
            None,
        )
        .unwrap();
    writer
        .add_row(9, cells([(0, Value::String("A10:Z2000"))]), None)
        .unwrap();
    writer
        .add_row(1500, cells([(1, Value::Number(7.0))]), None)
        .unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        tables(&file),
        [
            r#"<table:table table:name="Merged" table:style-name="ta1">"#,
            r#"<table:table-column table:number-columns-repeated="16384"/>"#,
            r#"<table:table-row><table:table-cell table:number-columns-spanned="3" table:number-rows-spanned="1" office:value-type="string"><text:p>A1:C1</text:p></table:table-cell>"#,
            r#"<table:covered-table-cell table:number-columns-repeated="2"/></table:table-row>"#,
            "<table:table-row><table:table-cell/></table:table-row>",
            r#"<table:table-row><table:table-cell table:number-columns-spanned="1" table:number-rows-spanned="4" office:value-type="string"><text:p>A3:A6</text:p></table:table-cell>"#,
            "<table:table-cell/>",
            r#"<table:table-cell table:number-columns-spanned="3" table:number-rows-spanned="3" office:value-type="string"><text:p>C3:E5</text:p></table:table-cell>"#,
            r#"<table:covered-table-cell table:number-columns-repeated="2"/></table:table-row>"#,
            r#"<table:table-row table:number-rows-repeated="2"><table:covered-table-cell/><table:table-cell/>"#,
            r#"<table:covered-table-cell table:number-columns-repeated="3"/></table:table-row>"#,
            "<table:table-row><table:covered-table-cell/></table:table-row>",
            r#"<table:table-row table:number-rows-repeated="3"><table:table-cell/></table:table-row>"#,
            r#"<table:table-row><table:table-cell table:number-columns-spanned="26" table:number-rows-spanned="1991" office:value-type="string"><text:p>A10:Z2000</text:p></table:table-cell>"#,
            r#"<table:covered-table-cell table:number-columns-repeated="25"/></table:table-row>"#,
            r#"<table:table-row table:number-rows-repeated="1490"><table:covered-table-cell table:number-columns-repeated="26"/></table:table-row>"#,
            r#"<table:table-row><table:covered-table-cell/><table:covered-table-cell office:value-type="float" office:value="7"><text:p/></table:covered-table-cell>"#,
            r#"<table:covered-table-cell table:number-columns-repeated="24"/></table:table-row>"#,
            r#"<table:table-row table:number-rows-repeated="499"><table:covered-table-cell table:number-columns-repeated="26"/></table:table-row>"#,
            "</table:table>",
        ]
        .concat()
    );
    let mut reader = reader(file);
    reader.select_sheet(0).unwrap();
    while reader.next_row().unwrap().is_some() {}
    assert_eq!(
        reader.merged_ranges().unwrap(),
        [
            range(0, 0, 0, 2),
            range(2, 0, 5, 0),
            range(2, 2, 4, 4),
            range(9, 0, 1999, 25)
        ]
    );
}

// Spec §5.5, §9.3: a merged range without rows written still has its
// anchor, empty, and its covered Cells.
#[test]
fn a_merged_range_without_rows_is_written() {
    let mut writer = writer();
    writer.start_sheet("Merged", &[]).unwrap();
    writer.merge_cells(range(1, 1, 2, 2)).unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        tables(&file),
        [
            r#"<table:table table:name="Merged" table:style-name="ta1">"#,
            r#"<table:table-column table:number-columns-repeated="16384"/>"#,
            "<table:table-row><table:table-cell/></table:table-row>",
            r#"<table:table-row><table:table-cell/><table:table-cell table:number-columns-spanned="2" table:number-rows-spanned="2"/><table:covered-table-cell/></table:table-row>"#,
            r#"<table:table-row><table:table-cell/><table:covered-table-cell table:number-columns-repeated="2"/></table:table-row>"#,
            "</table:table>",
        ]
        .concat()
    );
    let mut reader = reader(file);
    reader.select_sheet(0).unwrap();
    while reader.next_row().unwrap().is_some() {}
    assert_eq!(reader.merged_ranges().unwrap(), [range(1, 1, 2, 2)]);
}

// Spec §5.5: the checks of the merged ranges, shared with xlsx and xls; the
// Writer stays usable.
#[test]
fn merge_errors_are_recoverable() {
    let mut writer = writer();
    let kind = |result: cellstream::Result<()>| result.unwrap_err().kind();
    assert_eq!(
        kind(writer.merge_cells(range(0, 0, 0, 1))),
        ErrorKind::Usage
    );
    writer.start_sheet("S", &[]).unwrap();
    writer.merge_cells(range(2, 2, 4, 4)).unwrap();
    assert_eq!(
        kind(writer.merge_cells(range(4, 4, 5, 5))),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(writer.merge_cells(range(7, 7, 7, 7))),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(writer.merge_cells(range(0, 16_383, 0, 16_384))),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(writer.merge_cells(range(1_048_575, 0, 1_048_576, 0))),
        ErrorKind::LimitExceeded
    );
    writer
        .add_row(6, cells([(0, Value::Number(1.0))]), None)
        .unwrap();
    assert_eq!(
        kind(writer.merge_cells(range(6, 1, 7, 1))),
        ErrorKind::Usage
    );
    writer.merge_cells(range(7, 1, 8, 1)).unwrap();
    writer.finish().unwrap();
}

// Spec §5.5: the merged ranges belong to their Sheet.
#[test]
fn merged_ranges_belong_to_their_sheet() {
    let mut facade = Writer::create(Vec::new(), Format::Ods, WriteOptions::default()).unwrap();
    facade.start_sheet("A", &[]).unwrap();
    facade.merge_cells(range(0, 0, 1, 1)).unwrap();
    facade.start_sheet("B", &[]).unwrap();
    facade.merge_cells(range(0, 0, 1, 1)).unwrap();
    facade
        .add_row(0, [(0, CellInput::new(Value::Number(1.0)))], None)
        .unwrap();
    facade
        .add_row(1, [(2, CellInput::new(Value::Number(2.0)))], None)
        .unwrap();
    let file = facade.finish().unwrap();
    let mut reader = reader(file);
    reader.select_sheet(1).unwrap();
    while reader.next_row().unwrap().is_some() {}
    assert_eq!(reader.merged_ranges().unwrap(), [range(0, 0, 1, 1)]);
}

/// A Workbook with every kind of output of the ods Writer: properties,
/// Styles with a Number Format, widths and a hidden column, a merged range
/// over a row not written, skipped rows and cells, every Value type, a
/// Formula and an Error Value, and a second Sheet without rows.
fn every_kind() -> Vec<u8> {
    let mut properties = DocumentProperties::default();
    properties.title = Some("Snapshot".into());
    properties.modified = Some(Timestamp::from_unix_seconds(1_700_000_000));
    let options = WriteOptions::default().properties(properties);
    let mut writer = Writer::create(Vec::new(), Format::Ods, options).unwrap();
    let style = writer
        .add_style({
            let mut s = bold();
            s.number_format = Some("0.000".into());
            s
        })
        .unwrap();
    writer.start_sheet("First", &[(0, 20.0), (1, 0.0)]).unwrap();
    writer.merge_cells(range(0, 0, 1, 1)).unwrap();
    writer
        .add_row(
            0,
            [(0, CellInput::new("title & <more>").with_style(style))],
            None,
        )
        .unwrap();
    writer
        .add_row(
            3,
            [
                (0, CellInput::new(2.5)),
                (1, CellInput::new(true)),
                (3, CellInput::new(Date::new(2024, 2, 29).unwrap())),
                (4, CellInput::new(5.0).with_formula("=A4*2")),
                (5, CellInput::new(ErrorValue::Na)),
            ],
            None,
        )
        .unwrap();
    writer.start_sheet("Second", &[]).unwrap();
    writer.finish().unwrap()
}

// Spec §12: the XML parts of the output, never the bytes of the ZIP.
#[test]
fn structure_snapshot() {
    let mut out = String::new();
    for (name, text) in parts(&every_kind()) {
        out.push_str("== ");
        out.push_str(&name);
        out.push('\n');
        out.push_str(&text);
        out.push('\n');
    }
    insta::assert_snapshot!(out);
}

// Spec §12: two writes, the same bytes.
#[test]
fn output_is_deterministic() {
    assert_eq!(every_kind(), every_kind());
}
