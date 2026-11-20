//! Streaming Write of xlsx, read back with the `zip` crate.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{Cursor, Read};

use cellstream::{
    CellInput, Date, DateTime, Duration, ErrorKind, ErrorValue, Style, Value, WriteOptions, xlsx,
};

/// The parts of `file`, in the order of the archive.
fn parts(file: &[u8]) -> Vec<(String, String)> {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    (0..zip.len())
        .map(|i| {
            let mut entry = zip.by_index(i).unwrap();
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            (entry.name().unwrap().into_owned(), text)
        })
        .collect()
}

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

fn cells<'a>(values: impl IntoIterator<Item = (u16, Value<'a>)>) -> Vec<(u16, CellInput<'a>)> {
    values
        .into_iter()
        .map(|(column, value)| (column, CellInput::new(value)))
        .collect()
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
    assert_eq!(
        kind(writer.add_row(
            0,
            cells([(0, Value::Error(ErrorValue::Other("#SPILL!".into())))]),
            None
        )),
        ErrorKind::InvalidValue
    );
    assert_eq!(
        kind(writer.add_row(0, [(0, CellInput::new(1.0).with_formula("=1"))], None)),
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
