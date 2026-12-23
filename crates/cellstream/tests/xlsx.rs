//! Streaming Write of xlsx, read back with the `zip` crate.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use cellstream::{
    ArrayKind, CellInput, CellRange, Date, DateTime, DocumentProperties, Duration, ErrorKind,
    ErrorValue, Format, Style, Timestamp, Value, WriteOptions, Writer, xlsx,
};

#[path = "common/cells.rs"]
#[expect(dead_code, reason = "only the Cells to write here")]
mod cells;
#[path = "common/package.rs"]
mod package;
#[path = "common/soffice.rs"]
#[expect(dead_code, reason = "the profile of the user here")]
mod soffice;

use cells::cells;
use package::parts;
use soffice::Soffice;

fn part(file: &[u8], name: &str) -> String {
    parts(file)
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, text)| text)
        .expect("part missing")
}

/// The XML between `<sheetData>` and `</sheetData>`.
fn sheet_data(file: &[u8], index: usize) -> String {
    let xml = part(file, &format!("xl/worksheets/sheet{index}.xml"));
    let start = xml.find("<sheetData>").expect("no <sheetData>") + "<sheetData>".len();
    let end = xml.find("</sheetData>").expect("no </sheetData>");
    xml[start..end].to_owned()
}

fn writer() -> xlsx::Writer<Vec<u8>> {
    xlsx::Writer::create(Vec::new(), WriteOptions::default()).unwrap()
}

#[test]
fn parts_come_in_the_order_of_the_spec() {
    let mut writer = writer();
    writer.start_sheet("One", &[]).unwrap();
    writer.start_sheet("Two", &[]).unwrap();
    let file = writer.finish().unwrap();
    let names: Vec<String> = parts(&file).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names,
        [
            "xl/worksheets/sheet1.xml",
            "xl/worksheets/sheet2.xml",
            "xl/styles.xml",
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels",
            "_rels/.rels",
            "[Content_Types].xml",
        ]
    );
}

#[test]
fn values_become_cells() {
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(
            0,
            cells([
                (0, Value::Number(1.5)),
                (1, Value::Bool(true)),
                (2, Value::Error(ErrorValue::Div0)),
                (3, Value::Empty),
                (4, Value::String("")),
                (27, Value::Number(-0.0)),
            ]),
            None,
        )
        .unwrap();
    writer
        .add_row(4, cells([(0, Value::Number(1e308))]), None)
        .unwrap();
    // A row with only empty Cells writes nothing.
    writer.add_row(5, cells([(0, Value::Empty)]), None).unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        sheet_data(&file, 1),
        "<row r=\"1\"><c r=\"A1\"><v>1.5</v></c><c r=\"B1\" t=\"b\"><v>1</v></c>\
         <c r=\"C1\" t=\"e\"><v>#DIV/0!</v></c><c r=\"AB1\"><v>0</v></c></row>\
         <row r=\"5\"><c r=\"A5\"><v>1E+308</v></c></row>"
    );
}

#[test]
fn workbook_lists_the_sheets_with_their_relationships() {
    let mut writer = writer();
    writer.start_sheet("A & B", &[]).unwrap();
    writer.start_sheet("Second", &[]).unwrap();
    let file = writer.finish().unwrap();
    let workbook = part(&file, "xl/workbook.xml");
    assert!(
        workbook.contains(
            "<sheets><sheet name=\"A &amp; B\" sheetId=\"1\" r:id=\"rId1\"/>\
             <sheet name=\"Second\" sheetId=\"2\" r:id=\"rId2\"/></sheets>"
        ),
        "{workbook}"
    );
    let rels = part(&file, "xl/_rels/workbook.xml.rels");
    assert!(rels.contains("Id=\"rId2\""), "{rels}");
    assert!(rels.contains("Target=\"worksheets/sheet2.xml\""), "{rels}");
    let root = part(&file, "_rels/.rels");
    assert!(root.contains("Target=\"xl/workbook.xml\""), "{root}");
    let types = part(&file, "[Content_Types].xml");
    assert!(types.contains("/xl/worksheets/sheet2.xml"), "{types}");
}

// Spec §9.1 (#790), [MS-XLSX] 2.4.82 calcFeatures: declared as Excel does,
// after `<sheets>`, only with a call of LET or LAMBDA in a row written.
#[test]
fn a_let_or_a_lambda_declares_its_calc_features() {
    const FEATURES: &str = "</sheets><extLst><ext uri=\"{B58B0392-4F1F-4190-BB64-5DF3571DCE5F}\" \
         xmlns:xcalcf=\"http://schemas.microsoft.com/office/spreadsheetml/2018/calcfeatures\">\
         <xcalcf:calcFeatures><xcalcf:feature name=\"microsoft.com:LET_WF\"/>\
         <xcalcf:feature name=\"microsoft.com:LAMBDA_WF\"/></xcalcf:calcFeatures></ext></extLst>\
         </workbook>";
    let workbook = |formulas: &[&str]| {
        let mut writer = writer();
        writer.start_sheet("Data", &[]).unwrap();
        for (row, formula) in (0..).zip(formulas) {
            let cell = CellInput::new(1.0).with_formula(formula);
            writer.add_row(row, [(0, cell)], None).unwrap();
        }
        // A row refused whole writes no LET.
        let refused = [
            (0, CellInput::new(1.0).with_formula("=LET(x,1,x)")),
            (1, CellInput::new(1.0).with_formula("=1+")),
        ];
        writer.add_row(9, refused, None).unwrap_err();
        part(&writer.finish().unwrap(), "xl/workbook.xml")
    };
    for formulas in [
        &["=LET(x,1,x+1)", "=A1"][..],
        &["=SUM(1,-(MAP(A1:A2,LAMBDA(x,x+1))))"],
        // Called at once, or an argument of an immediate call (#203).
        &["=(LAMBDA(x,x+1))(1)"],
        &["=INDEX(A1:A2,1)(1)(LAMBDA(x,x))#"],
    ] {
        let xml = workbook(formulas);
        assert!(xml.ends_with(FEATURES), "{formulas:?}: {xml}");
    }
    let xml = workbook(&["=SUM(A1)", "=\"_xlfn.LET(\"", "=let+1"]);
    assert!(xml.ends_with("</sheets></workbook>"), "{xml}");
}

#[test]
fn output_is_deterministic() {
    let write = || {
        let mut writer = writer();
        writer.start_sheet("S", &[]).unwrap();
        writer
            .add_row(0, cells([(0, Value::Number(1.0))]), None)
            .unwrap();
        writer.finish().unwrap()
    };
    assert_eq!(write(), write());
}

#[test]
fn limits_are_recoverable() {
    let mut writer = writer();
    let kind = |result: cellstream::Result<()>| result.unwrap_err().kind();
    assert_eq!(
        kind(writer.add_row(0, cells([(0, Value::Number(1.0))]), None)),
        ErrorKind::Usage
    );
    assert_eq!(
        kind(writer.start_sheet("bad\u{1}name", &[])),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(writer.start_sheet("a/b", &[])),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(writer.start_sheet(&"x".repeat(32), &[])),
        ErrorKind::LimitExceeded
    );
    writer.start_sheet("Data", &[]).unwrap();
    assert_eq!(
        kind(writer.start_sheet("DATA", &[])),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(writer.add_row(1_048_576, cells([(0, Value::Number(1.0))]), None)),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(writer.add_row(0, cells([(16_384, Value::Number(1.0))]), None)),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(writer.add_row(0, cells([(0, Value::Number(f64::NAN))]), None)),
        ErrorKind::InvalidValue
    );
    // Spec §9.1: Excel reads a subnormal as 0, so it is refused as in xls.
    assert_eq!(
        kind(writer.add_row(0, cells([(0, Value::Number(5e-324))]), None)),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(writer.add_row(
            0,
            cells([(0, Value::Error(ErrorValue::Other("#SPILL!".into())))]),
            None
        )),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(writer.add_row(0, [(0, CellInput::new(1.0).with_formula("=1+"))], None)),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(writer.add_row(
            0,
            cells([(1, Value::Number(1.0)), (0, Value::Number(1.0))]),
            None
        )),
        ErrorKind::Usage
    );
    // The last row and the last column of the grid.
    writer
        .add_row(1_048_575, cells([(16_383, Value::Bool(false))]), None)
        .unwrap();
    assert_eq!(
        kind(writer.add_row(1_048_575, cells([(0, Value::Number(1.0))]), None)),
        ErrorKind::Usage
    );
    let file = writer.finish().unwrap();
    assert_eq!(
        sheet_data(&file, 1),
        "<row r=\"1048576\"><c r=\"XFD1048576\" t=\"b\"><v>0</v></c></row>"
    );
}

#[test]
fn a_rejected_row_writes_nothing() {
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    let bad = cells([(0, Value::Number(2.0)), (1, Value::Number(f64::INFINITY))]);
    assert!(writer.add_row(0, bad, None).is_err());
    writer
        .add_row(0, cells([(0, Value::Number(3.0))]), None)
        .unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        sheet_data(&file, 1),
        "<row r=\"1\"><c r=\"A1\"><v>3</v></c></row>"
    );
}

#[test]
fn finish_without_a_sheet_is_usage() {
    assert_eq!(writer().finish().unwrap_err().kind(), ErrorKind::Usage);
}

#[test]
fn strings_go_to_the_shared_strings_table() {
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(
            0,
            cells([
                (0, Value::String("a & b")),
                (1, Value::String("second")),
                (2, Value::String("a & b")),
            ]),
            None,
        )
        .unwrap();
    writer
        .add_row(1, cells([(0, Value::String(" x\u{1}_x0041_"))]), None)
        .unwrap();
    let file = writer.finish().unwrap();
    let names: Vec<String> = parts(&file).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names[..2],
        ["xl/worksheets/sheet1.xml", "xl/sharedStrings.xml"]
    );
    assert_eq!(
        sheet_data(&file, 1),
        "<row r=\"1\"><c r=\"A1\" t=\"s\"><v>0</v></c><c r=\"B1\" t=\"s\"><v>1</v></c>\
         <c r=\"C1\" t=\"s\"><v>0</v></c></row>\
         <row r=\"2\"><c r=\"A2\" t=\"s\"><v>2</v></c></row>"
    );
    let sst = part(&file, "xl/sharedStrings.xml");
    assert!(
        sst.ends_with(
            "count=\"4\" uniqueCount=\"3\"><si><t>a &amp; b</t></si><si><t>second</t></si>\
             <si><t xml:space=\"preserve\"> x_x0001__x005F_x0041_</t></si></sst>"
        ),
        "{sst}"
    );
    let rels = part(&file, "xl/_rels/workbook.xml.rels");
    assert!(rels.contains("Target=\"sharedStrings.xml\""), "{rels}");
    let types = part(&file, "[Content_Types].xml");
    assert!(types.contains("/xl/sharedStrings.xml"), "{types}");
}

#[test]
fn without_strings_there_is_no_shared_strings_part() {
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(0, cells([(0, Value::String(""))]), None)
        .unwrap();
    let file = writer.finish().unwrap();
    assert!(
        parts(&file)
            .iter()
            .all(|(name, _)| name != "xl/sharedStrings.xml")
    );
    let rels = part(&file, "xl/_rels/workbook.xml.rels");
    assert!(!rels.contains("sharedStrings"), "{rels}");
}

#[test]
fn string_length_is_counted_in_utf16_units() {
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    let longest = "x".repeat(32_767);
    writer
        .add_row(0, cells([(0, Value::String(&longest))]), None)
        .unwrap();
    // 16,384 characters outside the BMP are 32,768 units.
    let too_long = "\u{1F600}".repeat(16_384);
    let error = writer
        .add_row(1, cells([(0, Value::String(&too_long))]), None)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::LimitExceeded);
    // The Writer stays usable and the rejected row wrote nothing.
    writer
        .add_row(1, cells([(0, Value::Bool(true))]), None)
        .unwrap();
    let file = writer.finish().unwrap();
    assert!(part(&file, "xl/sharedStrings.xml").contains("uniqueCount=\"1\""));
}

#[test]
fn missing_temp_dir_is_io() {
    let dir = tempfile::tempdir().unwrap();
    let options = WriteOptions::default().temp_dir(dir.path().join("missing"));
    let error = xlsx::Writer::create(Vec::new(), options).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
}

fn bold() -> Style {
    let mut style = Style::default();
    style.font.bold = Some(true);
    style
}

#[test]
fn styles_reach_the_cells() {
    let mut writer = writer();
    let bold = writer.add_style(bold()).unwrap();
    assert_eq!(writer.add_style(self::bold()).unwrap(), bold);
    let mut percent = Style::default();
    percent.number_format = Some("0.0%".into());
    let percent = writer.add_style(percent).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(
            0,
            [
                (0, CellInput::new(1.0)),
                (1, CellInput::new(0.5).with_style(percent)),
                (2, CellInput::new(Value::Empty)),
                (3, CellInput::new("")),
            ],
            Some(bold),
        )
        .unwrap();
    // An empty Cell without a Style is not written.
    writer.add_row(1, cells([(0, Value::Empty)]), None).unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        sheet_data(&file, 1),
        "<row r=\"1\"><c r=\"A1\" s=\"1\"><v>1</v></c><c r=\"B1\" s=\"2\"><v>0.5</v></c><c r=\"C1\" s=\"1\"/><c r=\"D1\" s=\"1\"/></row>"
    );
    let styles = part(&file, "xl/styles.xml");
    assert!(
        styles.contains("<numFmt numFmtId=\"164\" formatCode=\"0.0%\"/>"),
        "{styles}"
    );
    assert!(styles.contains("<cellXfs count=\"3\">"), "{styles}");
    let rels = part(&file, "xl/_rels/workbook.xml.rels");
    assert!(rels.contains("Target=\"styles.xml\""), "{rels}");
    let types = part(&file, "[Content_Types].xml");
    assert!(types.contains("/xl/styles.xml"), "{types}");
}

#[test]
fn dates_get_serials_and_lazy_cell_formats() {
    let mut writer = writer();
    let bold = writer.add_style(bold()).unwrap();
    let mut explicit = Style::default();
    explicit.number_format = Some("yyyy-mm-dd".into());
    let explicit = writer.add_style(explicit).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let day = Date::new(2024, 2, 29).unwrap();
    let noon = DateTime::new(Date::new(1900, 1, 1).unwrap(), 12, 0, 0, 0).unwrap();
    writer
        .add_row(
            0,
            [
                (0, CellInput::new(day)),
                (1, CellInput::new(noon)),
                (2, CellInput::new(Duration::from_micros(-21_600_000_000))),
                (3, CellInput::new(day).with_style(bold)),
                (4, CellInput::new(day)),
                (5, CellInput::new(day).with_style(explicit)),
            ],
            None,
        )
        .unwrap();
    let file = writer.finish().unwrap();
    // Cell formats 0 to 2 are the default, bold and the explicit format;
    // the date formats 14, 22, 46 and bold with 14 follow, once each.
    assert_eq!(
        sheet_data(&file, 1),
        "<row r=\"1\"><c r=\"A1\" s=\"3\"><v>45351</v></c><c r=\"B1\" s=\"4\"><v>1.5</v></c><c r=\"C1\" s=\"5\"><v>-0.25</v></c><c r=\"D1\" s=\"6\"><v>45351</v></c><c r=\"E1\" s=\"3\"><v>45351</v></c><c r=\"F1\" s=\"2\"><v>45351</v></c></row>"
    );
    let styles = part(&file, "xl/styles.xml");
    for xf in [
        "<xf numFmtId=\"14\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>",
        "<xf numFmtId=\"22\" fontId=\"0\"",
        "<xf numFmtId=\"46\" fontId=\"0\"",
        "<xf numFmtId=\"14\" fontId=\"1\"",
    ] {
        assert!(
            styles.contains(xf),
            "{xf}
{styles}"
        );
    }
    assert!(styles.contains("<cellXfs count=\"7\">"), "{styles}");
}

#[test]
fn style_errors() {
    let mut writer = writer();
    let mut long_name = Style::default();
    long_name.font.name = Some("x".repeat(32));
    assert_eq!(
        writer.add_style(long_name).unwrap_err().kind(),
        ErrorKind::LimitExceeded
    );
    let mut rotated = Style::default();
    rotated.rotation = Some(91);
    assert_eq!(
        writer.add_style(rotated).unwrap_err().kind(),
        ErrorKind::InvalidValue
    );
    let mut other = xlsx::Writer::create(Vec::new(), WriteOptions::default()).unwrap();
    let foreign = other.add_style(bold()).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let error = writer
        .add_row(0, [(0, CellInput::new(1.0).with_style(foreign))], None)
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    let before = Date::new(1899, 12, 31).unwrap();
    assert_eq!(
        writer
            .add_row(0, [(0, CellInput::new(before))], None)
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidValue
    );
}

/// The XML of the Sheet before `<sheetData>`, after the root element.
fn sheet_head(file: &[u8], index: usize) -> String {
    let xml = part(file, &format!("xl/worksheets/sheet{index}.xml"));
    let start = xml.find("\">").expect("no root element") + 2;
    let end = xml.find("<sheetData>").expect("no <sheetData>");
    xml[start..end].to_owned()
}

/// The XML of the Sheet after `</sheetData>`.
fn sheet_tail(file: &[u8], index: usize) -> String {
    let xml = part(file, &format!("xl/worksheets/sheet{index}.xml"));
    let start = xml.find("</sheetData>").expect("no </sheetData>") + "</sheetData>".len();
    xml[start..].to_owned()
}

// The widths measured in the Excel fixtures (tests/files/excel/README.md).
#[test]
fn widths_become_cols_as_excel_writes_them() {
    let mut writer = writer();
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
    writer.start_sheet("Widths", &widths).unwrap();
    writer.start_sheet("Plain", &[]).unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        sheet_head(&file, 1),
        "<cols><col min=\"1\" max=\"1\" width=\"0\" hidden=\"1\" customWidth=\"1\"/>\
         <col min=\"2\" max=\"2\" width=\"0.85546875\" customWidth=\"1\"/>\
         <col min=\"3\" max=\"3\" width=\"1.7109375\" customWidth=\"1\"/>\
         <col min=\"4\" max=\"4\" width=\"2.7109375\" customWidth=\"1\"/>\
         <col min=\"6\" max=\"6\" width=\"10.7109375\" customWidth=\"1\"/>\
         <col min=\"7\" max=\"7\" width=\"16.28515625\" customWidth=\"1\"/>\
         <col min=\"8\" max=\"8\" width=\"50.7109375\" customWidth=\"1\"/>\
         <col min=\"9\" max=\"9\" width=\"100.7109375\" customWidth=\"1\"/>\
         <col min=\"10\" max=\"11\" width=\"255.7109375\" customWidth=\"1\"/></cols>"
    );
    assert_eq!(sheet_head(&file, 2), "");
}

#[test]
fn width_errors_are_recoverable() {
    let mut writer = writer();
    let kind = |result: cellstream::Result<()>| result.unwrap_err().kind();
    assert_eq!(
        kind(writer.start_sheet("S", &[(16_384, 1.0)])),
        ErrorKind::LimitExceeded
    );
    assert_eq!(
        kind(writer.start_sheet("S", &[(0, 255.5)])),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(writer.start_sheet("S", &[(3, 1.0), (3, 2.0)])),
        ErrorKind::Usage
    );
    writer.start_sheet("S", &[(16_383, 1.0)]).unwrap();
    writer.finish().unwrap();
}

#[test]
fn merged_ranges_follow_sheet_data() {
    let range = |r0, c0, r1, c1| CellRange::new(r0, c0, r1, c1).unwrap();
    let mut writer = writer();
    writer.start_sheet("Merged", &[]).unwrap();
    writer.merge_cells(range(0, 0, 0, 2)).unwrap();
    writer.merge_cells(range(9, 0, 1999, 25)).unwrap();
    writer
        .add_row(0, cells([(0, Value::Number(1.0))]), None)
        .unwrap();
    writer
        .merge_cells(range(1_048_574, 16_382, 1_048_575, 16_383))
        .unwrap();
    writer.start_sheet("Plain", &[]).unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        sheet_tail(&file, 1),
        "<mergeCells count=\"3\"><mergeCell ref=\"A1:C1\"/><mergeCell ref=\"A10:Z2000\"/>\
         <mergeCell ref=\"XFC1048575:XFD1048576\"/></mergeCells></worksheet>"
    );
    assert_eq!(sheet_tail(&file, 2), "</worksheet>");
}

#[test]
fn merge_errors_are_recoverable() {
    let range = |r0, c0, r1, c1| CellRange::new(r0, c0, r1, c1).unwrap();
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
    let file = writer.finish().unwrap();
    assert!(sheet_tail(&file, 1).starts_with("<mergeCells count=\"2\">"));
}

#[test]
fn the_facade_writes_xlsx() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    let bold = writer.add_style(bold()).unwrap();
    writer.start_sheet("S", &[(0, 10.0)]).unwrap();
    writer
        .merge_cells(CellRange::new(0, 0, 0, 1).unwrap())
        .unwrap();
    writer
        .add_row(0, [(0, CellInput::new("total"))], Some(bold))
        .unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        sheet_data(&file, 1),
        "<row r=\"1\"><c r=\"A1\" s=\"1\" t=\"s\"><v>0</v></c></row>"
    );
}

#[test]
fn create_path_writes_xlsx_through_a_sibling() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.XLSX");
    let mut writer = cellstream::create_path(&path, WriteOptions::default()).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(0, cells([(0, Value::Number(1.0))]), None)
        .unwrap();
    writer.finish().unwrap();
    let file = std::fs::read(&path).unwrap();
    assert_eq!(
        sheet_data(&file, 1),
        "<row r=\"1\"><c r=\"A1\"><v>1</v></c></row>"
    );
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["out.XLSX"]);

    // Dropped without finish: nothing is left and the old file stays.
    let mut writer = cellstream::create_path(&path, WriteOptions::default()).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    drop(writer);
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["out.XLSX"]);
    assert_eq!(std::fs::read(&path).unwrap(), file);
}

#[test]
fn properties_go_to_core_xml() {
    let mut properties = DocumentProperties::default();
    properties.title = Some("Titolo è € 日本語 😀".into());
    properties.keywords = Some("uno, due, tre".into());
    properties.created = Some(Timestamp::from_unix_seconds(1_779_137_466));
    let options = WriteOptions::default().properties(properties);
    let mut writer = xlsx::Writer::create(Vec::new(), options).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let file = writer.finish().unwrap();
    let names: Vec<String> = parts(&file).into_iter().map(|(name, _)| name).collect();
    assert_eq!(
        names[names.len() - 4..],
        [
            "xl/_rels/workbook.xml.rels",
            "docProps/core.xml",
            "_rels/.rels",
            "[Content_Types].xml"
        ]
    );
    let core = part(&file, "docProps/core.xml");
    assert!(
        core.ends_with(
            "<dc:title>Titolo è € 日本語 😀</dc:title><cp:keywords>uno, due, tre</cp:keywords>\
             <dcterms:created xsi:type=\"dcterms:W3CDTF\">2026-05-18T20:51:06Z</dcterms:created>\
             </cp:coreProperties>"
        ),
        "{core}"
    );
    let root = part(&file, "_rels/.rels");
    assert!(
        root.contains("relationships/metadata/core-properties"),
        "{root}"
    );
    assert!(root.contains("Target=\"docProps/core.xml\""), "{root}");
    let types = part(&file, "[Content_Types].xml");
    assert!(
        types.contains(
            "<Override PartName=\"/docProps/core.xml\" \
             ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>"
        ),
        "{types}"
    );
}

#[test]
fn without_properties_there_is_no_core_xml() {
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    let file = writer.finish().unwrap();
    assert!(
        parts(&file)
            .iter()
            .all(|(name, _)| !name.starts_with("docProps"))
    );
    assert!(!part(&file, "_rels/.rels").contains("core-properties"));
    assert!(!part(&file, "[Content_Types].xml").contains("core-properties"));
}

#[test]
fn properties_with_characters_outside_xml_are_invalid() {
    let mut properties = DocumentProperties::default();
    properties.author = Some("a\u{1}b".into());
    let options = WriteOptions::default().properties(properties);
    let error = xlsx::Writer::create(Vec::new(), options).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
}

/// Every part of `file`, in order, with its name before its text.
fn dump(file: &[u8]) -> String {
    let mut out = String::new();
    for (name, text) in parts(file) {
        out.push_str("== ");
        out.push_str(&name);
        out.push('\n');
        out.push_str(&text);
        out.push('\n');
    }
    out
}

#[test]
fn structure_snapshot() {
    let mut properties = DocumentProperties::default();
    properties.title = Some("Snapshot".into());
    properties.modified = Some(Timestamp::from_unix_seconds(1_700_000_000));
    let options = WriteOptions::default().properties(properties);
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, options).unwrap();
    let bold = writer
        .add_style({
            let mut s = Style::default();
            s.font.bold = Some(true);
            s.number_format = Some("0.000".into());
            s
        })
        .unwrap();
    writer.start_sheet("First", &[(0, 20.0), (1, 0.0)]).unwrap();
    writer
        .merge_cells(CellRange::new(0, 0, 0, 1).unwrap())
        .unwrap();
    writer
        .add_row(0, [(0, CellInput::new("title").with_style(bold))], None)
        .unwrap();
    writer
        .add_row(
            40,
            [
                (2, CellInput::new(2.0)),
                (3, CellInput::new(Date::new(2024, 2, 29).unwrap())),
            ],
            None,
        )
        .unwrap();
    writer.start_sheet("Second", &[]).unwrap();
    insta::assert_snapshot!(dump(&writer.finish().unwrap()));
}

#[test]
fn unique_strings_do_not_exhaust_the_memory_budget() {
    let options = WriteOptions::default().memory_budget(1 << 20);
    let mut writer = xlsx::Writer::create(Vec::new(), options).unwrap();
    writer.start_sheet("S", &[]).unwrap();
    let text = |row: u32, column: u16| format!("{row:06}-{column}-{}", "x".repeat(40));
    for row in 0..20_000 {
        let strings = [text(row, 0), text(row, 1)];
        writer
            .add_row(
                row,
                [
                    (0, CellInput::new(strings[0].as_str())),
                    (1, CellInput::new(strings[1].as_str())),
                ],
                None,
            )
            .unwrap();
    }
    // Cached before the freeze: the same index as row 0.
    let first = text(0, 0);
    writer
        .add_row(20_000, [(0, CellInput::new(first.as_str()))], None)
        .unwrap();
    let file = writer.finish().unwrap();
    let data = sheet_data(&file, 1);
    assert!(
        data.ends_with("<row r=\"20001\"><c r=\"A20001\" t=\"s\"><v>0</v></c></row>"),
        "{}",
        &data[data.len() - 200..]
    );
    let sst = part(&file, "xl/sharedStrings.xml");
    assert!(sst.contains("count=\"40001\" uniqueCount=\"40000\""));
    assert!(sst.contains(&text(19_999, 1)));
}

/// `LibreOffice` as a black-box oracle: it converts our file to csv. Runs only
/// with `CELLSTREAM_SOFFICE` set to the path of `soffice`.
#[test]
fn libreoffice_reads_the_values() {
    let Some(soffice) = Soffice::from_env() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("oracle.xlsx");
    let mut writer = cellstream::create_path(&path, WriteOptions::default()).unwrap();
    let percent = writer
        .add_style({
            let mut s = Style::default();
            s.number_format = Some("0.0%".into());
            s
        })
        .unwrap();
    writer.start_sheet("Oracle", &[(0, 20.0)]).unwrap();
    writer
        .add_row(
            0,
            cells([
                (0, Value::String("text & <markup>")),
                (1, Value::Number(1.25)),
                (2, Value::Bool(true)),
            ])
            .into_iter()
            .chain([(3, CellInput::new(2.5).with_formula("=B1 * 2"))]),
            None,
        )
        .unwrap();
    writer
        .add_row(
            1,
            [
                (0, CellInput::new("è€日本 _x0041_")),
                (1, CellInput::new(ErrorValue::Na)),
                (2, CellInput::new(0.125).with_style(percent)),
                (3, CellInput::new("ab").with_formula("=CONCAT(\"a\",\"b\")")),
            ],
            None,
        )
        .unwrap();
    for row in 2..100 {
        writer
            .add_row(row, cells([(0, Value::Number(f64::from(row)))]), None)
            .unwrap();
    }
    writer.finish().unwrap();
    soffice.convert(
        "csv:Text - txt - csv (StarCalc):44,34,76",
        &path,
        dir.path(),
    );
    let csv = std::fs::read_to_string(dir.path().join("oracle.csv")).unwrap();
    // The csv follows the locale of LibreOffice: fields are compared without
    // quotes and with the decimal comma read as a point.
    let fields = |line: &str| -> Vec<String> {
        let mut out = vec![String::new()];
        let mut quoted = false;
        for c in line.chars() {
            match c {
                '"' => quoted = !quoted,
                ',' if !quoted => out.push(String::new()),
                c => out.last_mut().unwrap().push(c),
            }
        }
        out.into_iter()
            .map(|f| {
                if f.replace(',', ".").parse::<f64>().is_ok() {
                    f.replace(',', ".")
                } else {
                    f
                }
            })
            .collect()
    };
    let lines: Vec<Vec<String>> = csv.lines().map(fields).collect();
    assert_eq!(lines[0][0], "text & <markup>");
    assert_eq!(lines[0][1], "1.25");
    // A Bool is TRUE, or VERO in Italian.
    assert!(
        ["TRUE", "VERO", "1"].contains(&lines[0][2].as_str()),
        "{}",
        lines[0][2]
    );
    assert_eq!(lines[1][0], "è€日本 _x0041_");
    assert!(
        ["#N/A", "#N/D"].contains(&lines[1][1].as_str()),
        "{}",
        lines[1][1]
    );
    assert_eq!(lines[1][2].replace(['.', ','], ""), "125%");
    // Spec §9.1: LibreOffice shows the Cached Result of a Formula without
    // recalculating, `_xlfn.` included. It does not decode `_xHHHH_` in the
    // `<v>` of a `t="str"` Cell, as [ECMA-376-1] §22.9.2.19 asks: the
    // checklist of phase 3 tells what Excel does.
    assert_eq!(lines[0][3], "2.5");
    assert_eq!(lines[1][3], "ab");
    assert_eq!(lines[99], ["99", "", "", ""]);
}

/// The `<c>` element of a Cell with `formula` and `value` in A1.
fn formula_cell(formula: &str, value: Value<'_>) -> String {
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(0, [(0, CellInput::new(value).with_formula(formula))], None)
        .unwrap();
    let data = sheet_data(&writer.finish().unwrap(), 1);
    data.strip_prefix("<row r=\"1\">")
        .and_then(|rest| rest.strip_suffix("</row>"))
        .expect("one row")
        .to_owned()
}

// Spec §9.1: `<f>` without `=`, the Cached Result with its type; a String
// result goes in `<v>` as `t="str"`, never in the Shared Strings Table.
#[test]
fn formulas_become_f_elements_with_their_cached_result() {
    assert_eq!(
        formula_cell("=SUM(1,2)", Value::Number(3.0)),
        "<c r=\"A1\"><f>SUM(1,2)</f><v>3</v></c>"
    );
    assert_eq!(
        formula_cell("=\"a\"&\"b\"", Value::String("ab")),
        "<c r=\"A1\" t=\"str\"><f>\"a\"&amp;\"b\"</f><v>ab</v></c>"
    );
    assert_eq!(
        formula_cell("=1<2", Value::Bool(true)),
        "<c r=\"A1\" t=\"b\"><f>1&lt;2</f><v>1</v></c>"
    );
    assert_eq!(
        formula_cell("=1/0", Value::Error(ErrorValue::Div0)),
        "<c r=\"A1\" t=\"e\"><f>1/0</f><v>#DIV/0!</v></c>"
    );
    // Spec §5.2: Empty and the empty String differ.
    assert_eq!(
        formula_cell("=A2", Value::Empty),
        "<c r=\"A1\"><f>A2</f></c>"
    );
    assert_eq!(
        formula_cell("=\"\"", Value::String("")),
        "<c r=\"A1\" t=\"str\"><f>\"\"</f><v></v></c>"
    );
    // Prefixes, whitespace, CR LF and `_xHHHH_` protection.
    assert_eq!(
        formula_cell("=xlookup(1,A:A,B:B)", Value::Empty),
        "<c r=\"A1\"><f>_xlfn.XLOOKUP(1,A:A,B:B)</f></c>"
    );
    // `#` and `@` as Excel writes them, without dynamic array metadata
    // (spec §5.2, #575 Q2).
    assert_eq!(
        formula_cell("=SUM(F2#)+@A1:A2", Value::Empty),
        "<c r=\"A1\"><f>SUM(_xlfn.ANCHORARRAY(F2))+_xlfn.SINGLE(A1:A2)</f></c>"
    );
    assert_eq!(
        formula_cell("= 1 +\r\n2", Value::Number(3.0)),
        "<c r=\"A1\"><f> 1 +&#13;\n2</f><v>3</v></c>"
    );
    assert_eq!(
        formula_cell("=\"_x0041_\"", Value::String("_x0041_")),
        "<c r=\"A1\" t=\"str\"><f>\"_x005F_x0041_\"</f><v>_x005F_x0041_</v></c>"
    );
    // A date result keeps its serial and the lazy date cell format.
    let date = formula_cell(
        "=DATE(2024,1,2)",
        Value::Date(Date::new(2024, 1, 2).unwrap()),
    );
    assert!(
        date.starts_with("<c r=\"A1\" s=\"1\"><f>DATE(2024,1,2)</f><v>45293</v>"),
        "{date}"
    );
    // No Shared Strings Table for a String result.
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    writer
        .add_row(0, [(0, CellInput::new("x").with_formula("=\"x\""))], None)
        .unwrap();
    let file = writer.finish().unwrap();
    assert!(
        !parts(&file)
            .iter()
            .any(|(name, _)| name == "xl/sharedStrings.xml")
    );
}

// Spec §5.2, §9.1: what a Formula cannot be, each refusing the whole row
// and leaving the Writer usable.
#[test]
fn formula_errors_are_recoverable() {
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    let mut kind = |formula: &str, value: Value<'_>| {
        writer
            .add_row(
                0,
                [
                    (0, CellInput::new(1.0)),
                    (1, CellInput::new(value).with_formula(formula)),
                ],
                None,
            )
            .unwrap_err()
            .kind()
    };
    let invalid = ErrorKind::InvalidValue;
    let limit = ErrorKind::LimitExceeded;
    assert_eq!(kind("SUM(1)", Value::Empty), invalid);
    assert_eq!(kind("=SUM(1", Value::Empty), invalid);
    assert_eq!(kind("=[1]Sheet1!A1", Value::Empty), invalid);
    assert_eq!(kind("=[1]!Tax", Value::Empty), invalid);
    assert_eq!(kind("=Table1[Col]", Value::Empty), invalid);
    assert_eq!(kind("=1", Value::Number(5e-324)), invalid);
    assert_eq!(kind("=1", Value::Error(ErrorValue::Spill)), invalid);
    let long = format!("={}", "1+".repeat(4_096));
    assert_eq!(kind(&format!("{long}1"), Value::Empty), limit);
    let args = |n: usize| format!("=SUM({})", vec!["1"; n].join(","));
    assert_eq!(kind(&args(256), Value::Empty), limit);
    // #575 Q3: `_xlfn._LONGTEXT` beyond 255, but not in an array constant.
    let text = |n: usize| format!("=\"{}\"", "x".repeat(n));
    assert_eq!(
        kind(&format!("={{{}}}", &text(256)[1..]), Value::Empty),
        limit
    );
    let nested = |n: usize| format!("={}1{}", "ABS(".repeat(n), ")".repeat(n));
    assert_eq!(kind(&nested(65), Value::Empty), limit);
    // At the limits the row goes through.
    for (row, formula) in (0..).zip([
        format!("{}1", &long[..long.len() - 2]),
        args(255),
        text(255),
        text(256),
        nested(64),
    ]) {
        writer
            .add_row(
                row,
                [(0, CellInput::new(Value::Empty).with_formula(&formula))],
                None,
            )
            .unwrap();
    }
    let data = sheet_data(&writer.finish().unwrap(), 1);
    assert!(
        data.starts_with("<row r=\"1\"><c r=\"A1\"><f>1+1+"),
        "{}",
        &data[..40]
    );
}

// Spec §5.2: the Sheets a Formula cites are checked at `finish`, so a
// summary can cite Sheets created after it; names ignore case.
#[test]
fn cited_sheets_are_checked_at_finish() {
    let write = |formulas: &[&str], sheets: &[&str]| {
        let mut writer = writer();
        writer.start_sheet("Summary", &[]).unwrap();
        for (row, formula) in (0..).zip(formulas) {
            writer
                .add_row(
                    row,
                    [(1, CellInput::new(Value::Empty).with_formula(formula))],
                    None,
                )
                .unwrap();
        }
        for sheet in sheets {
            writer.start_sheet(sheet, &[]).unwrap();
        }
        writer.finish()
    };
    let ok = [
        "=Data!A1",
        "=data!A1+'My Sheet'!B2",
        "=SUM(Data:'My Sheet'!A1)",
        "=Summary!A2",
        "='My Sheet'!Tax",
    ];
    write(&ok, &["Data", "My Sheet"]).unwrap();
    let error = write(&["=1", "=Data!A1", "=SUM(Data:Missing!A1)"], &["Data"]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    assert!(error.to_string().contains("\"Missing\""), "{error}");
    assert_eq!(error.location().sheet(), Some("Summary"));
    assert_eq!(error.location().row(), Some(2));
    assert_eq!(error.location().column(), Some(1));
    let error = write(&["=Gone!Tax"], &[]).unwrap_err();
    assert!(error.to_string().contains("\"Gone\""), "{error}");
    // A row refused for another reason cites nothing.
    let mut writer = writer();
    writer.start_sheet("S", &[]).unwrap();
    let refused = writer.add_row(
        0,
        [
            (0, CellInput::new(Value::Empty).with_formula("=Missing!A1")),
            (1, CellInput::new(f64::NAN)),
        ],
        None,
    );
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::InvalidValue);
    writer.finish().unwrap();
}

// Spec §9.1 (#176), the markup of the fixtures `array-kinds*.xlsx`: an array
// Formula is `t="array"` with its `ref`, and a dynamic one has `cm="1"`.
#[test]
fn an_array_formula_has_its_ref_and_a_dynamic_one_its_cm() {
    let formula = || CellInput::new(1.0).with_formula("=SORT(A1:A3)");
    let range = |text: &str| text.parse::<CellRange>().unwrap();
    let mut writer = writer();
    writer.start_sheet("Data", &[]).unwrap();
    let cells = [
        (0, formula().with_array_kind(ArrayKind::Dynamic)),
        (
            1,
            formula()
                .with_array_kind(ArrayKind::Dynamic)
                .with_array_range(range("B1:B3")),
        ),
        (2, formula().with_array_kind(ArrayKind::Classic)),
        (
            3,
            CellInput::new("a")
                .with_formula("=A1:A3")
                .with_array_kind(ArrayKind::Classic)
                .with_array_range(range("D1:E2")),
        ),
        (5, formula()),
    ];
    writer.add_row(0, cells, None).unwrap();
    let file = writer.finish().unwrap();
    assert_eq!(
        sheet_data(&file, 1),
        "<row r=\"1\">\
         <c r=\"A1\" cm=\"1\"><f t=\"array\" ref=\"A1\">_xlfn._xlws.SORT(A1:A3)</f><v>1</v></c>\
         <c r=\"B1\" cm=\"1\"><f t=\"array\" ref=\"B1:B3\">_xlfn._xlws.SORT(A1:A3)</f><v>1</v></c>\
         <c r=\"C1\"><f t=\"array\" ref=\"C1\">_xlfn._xlws.SORT(A1:A3)</f><v>1</v></c>\
         <c r=\"D1\" t=\"str\"><f t=\"array\" ref=\"D1:E2\">A1:A3</f><v>a</v></c>\
         <c r=\"F1\"><f>_xlfn._xlws.SORT(A1:A3)</f><v>1</v></c></row>"
    );
}

// Spec §9.1 (#176): the Metadata part that `cm="1"` points to, as Excel
// writes it (`array-kinds.xlsx`), only in a Workbook with a dynamic array.
#[test]
fn a_dynamic_array_adds_the_metadata_part() {
    let file = |kind| {
        let mut writer = writer();
        writer.start_sheet("Data", &[]).unwrap();
        let cell = CellInput::new(1.0).with_formula("=A1:A3");
        writer
            .add_row(0, [(0, cell.clone().with_array_kind(kind))], None)
            .unwrap();
        // A row refused whole writes no dynamic array.
        let refused = [
            (0, cell.with_array_kind(ArrayKind::Dynamic)),
            (1, CellInput::new(1.0).with_formula("=1+")),
        ];
        writer.add_row(9, refused, None).unwrap_err();
        writer.finish().unwrap()
    };
    for (name, xml) in parts(&file(ArrayKind::Classic)) {
        assert!(!xml.contains("metadata"), "{name}: {xml}");
    }
    let dynamic = file(ArrayKind::Dynamic);
    let excel = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/files/excel/array-kinds.xlsx"
    ))
    .unwrap();
    // Excel ends its declaration with CRLF, the Writer with LF.
    assert_eq!(
        part(&dynamic, "xl/metadata.xml"),
        part(&excel, "xl/metadata.xml").replace("\r\n", "\n")
    );
    let rels = part(&dynamic, "xl/_rels/workbook.xml.rels");
    assert!(
        rels.contains("relationships/sheetMetadata\" Target=\"metadata.xml\"/>"),
        "{rels}"
    );
    let types = part(&dynamic, "[Content_Types].xml");
    assert!(
        types.contains(
            "<Override PartName=\"/xl/metadata.xml\" \
             ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheetMetadata+xml\"/>"
        ),
        "{types}"
    );
}
