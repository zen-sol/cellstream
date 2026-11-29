//! Streaming Read of ods rows, from packages built in memory (spec §9.0,
//! §9.3).
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{Cursor, Write};

use cellstream::{ReadOptions, Row, Style, Value, ods};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

type Reader = ods::Reader<Cursor<Vec<u8>>>;

/// A package with the automatic styles `styles` and the tables `tables`
/// in `content.xml`.
fn package(styles: &str, tables: &str) -> Cursor<Vec<u8>> {
    let content = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"><office:automatic-styles>{styles}</office:automatic-styles><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"#
    );
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
        ("content.xml", content.as_str()),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    let mut file = zip.finish().unwrap();
    file.set_position(0);
    file
}

/// The Reader of `tables`, with Sheet `sheet` selected.
fn reader(styles: &str, tables: &str, sheet: usize) -> Reader {
    let mut reader = ods::Reader::open(package(styles, tables), ReadOptions::default()).unwrap();
    reader.select_sheet(sheet).unwrap();
    reader
}

/// Every row left.
fn rows(reader: &mut Reader) -> cellstream::Result<Vec<Row>> {
    let mut rows = Vec::new();
    while let Some(row) = reader.next_row()? {
        rows.push(row.to_row());
    }
    Ok(rows)
}

/// The index and the Values of `row`.
fn values(row: &Row) -> (u32, Vec<(u16, Value<'_>)>) {
    let cells = row.cells().map(|(column, cell)| (column, cell.value()));
    (row.index(), cells.collect())
}

/// A table named `name` with the rows `rows`.
fn table(name: &str, rows: &str) -> String {
    format!(r#"<table:table table:name="{name}">{rows}</table:table>"#)
}

// ODF 1.4 Part 3 §9.1.3 table:table-row, §9.1.4 table:table-cell, §19.385
// office:value-type; spec §9.3 (Q8): a float is a Number, a boolean a Bool,
// a string a String; rows and Cells come in the order of the file.
#[test]
fn rows_give_the_values_of_their_cells() {
    let tables = table(
        "S",
        r#"<table:table-row><table:table-cell office:value-type="float" office:value="1.5"><text:p>1,5</text:p></table:table-cell><table:table-cell office:value-type="string"><text:p>abc</text:p></table:table-cell><table:table-cell office:value-type="boolean" office:boolean-value="true"/></table:table-row><table:table-row><table:table-cell office:value-type="percentage" office:value="0.25"/><table:table-cell office:value-type="currency" office:currency="EUR" office:value="-3"/></table:table-row>"#,
    );
    let mut reader = reader("", &tables, 0);
    let rows = rows(&mut reader).unwrap();
    assert_eq!(
        rows.iter().map(values).collect::<Vec<_>>(),
        [
            (
                0,
                vec![
                    (0, Value::Number(1.5)),
                    (1, Value::String("abc")),
                    (2, Value::Bool(true)),
                ]
            ),
            (1, vec![(0, Value::Number(0.25)), (1, Value::Number(-3.0))]),
        ]
    );
    assert!(reader.next_row().unwrap().is_none());
}

/// A row with one String Cell `text`.
fn text_row(text: &str) -> String {
    format!(
        r#"<table:table-row><table:table-cell office:value-type="string"><text:p>{text}</text:p></table:table-cell></table:table-row>"#
    )
}

/// The text of the first Cell of each row left.
fn texts(reader: &mut Reader) -> Vec<String> {
    let rows = rows(reader).unwrap();
    let first = |row: &Row| match row.get(0).map(cellstream::Cell::value) {
        Some(Value::String(text)) => text.to_owned(),
        other => panic!("{other:?}"),
    };
    rows.iter().map(first).collect()
}

// Spec §6: next_row reads the selected Sheet, from its first row at every
// selection, in any order; before any selection it is a usage error, and
// after the last row it gives None at every call. Spec §9.3 (Q9): the
// tables that are not Sheets do not count.
#[test]
fn next_row_reads_the_selected_sheet() {
    let sub_table = r#"<table:table table:name="Sub" table:is-sub-table="true"><table:table-row><table:table-cell office:value-type="string"><text:p>sub</text:p></table:table-cell></table:table-row></table:table>"#;
    let tables = [
        table("A", &format!("{}{}", text_row("a1"), text_row("a2"))),
        sub_table.to_owned(),
        table("B", &text_row("b1")),
    ]
    .concat();
    let mut reader = ods::Reader::open(package("", &tables), ReadOptions::default()).unwrap();
    let error = reader.next_row().err().unwrap();
    assert_eq!(error.kind(), cellstream::ErrorKind::Usage);
    reader.select_sheet("B").unwrap();
    assert_eq!(texts(&mut reader), ["b1"]);
    assert!(reader.next_row().unwrap().is_none());
    reader.select_sheet(0).unwrap();
    assert_eq!(reader.next_row().unwrap().unwrap().index(), 0);
    reader.select_sheet(0).unwrap();
    assert_eq!(texts(&mut reader), ["a1", "a2"]);
    reader.select_sheet(1).unwrap();
    assert_eq!(texts(&mut reader), ["b1"]);
}

// ODF 1.4 Part 3 §19.615 table:style-name; spec §9.0: an empty Cell is
// present only with a Style that differs from the default; spec §9.3 (Q4):
// the StyleId is the style the Cell names, and one that does not exist is
// the default; a row without present Cells is skipped but counts.
#[test]
fn cells_have_the_style_they_name() {
    let styles = r#"<style:style style:name="ce1" style:family="table-cell"><style:text-properties fo:font-weight="bold"/></style:style><style:style style:name="ce0" style:family="table-cell"/>"#;
    let tables = table(
        "S",
        &format!(
            r#"<table:table-row><table:table-cell table:style-name="ce1"/><table:table-cell table:style-name="ce0"/><table:table-cell table:style-name="Missing" office:value-type="float" office:value="1"/><table:table-cell office:value-type="float" office:value="2"/></table:table-row><table:table-row><table:table-cell table:style-name="ce0"/></table:table-row>{}"#,
            text_row("x")
        ),
    );
    let mut reader = reader(styles, &tables, 0);
    let rows = rows(&mut reader).unwrap();
    let cells: Vec<_> = rows[0]
        .cells()
        .map(|(column, cell)| (column, cell.value(), cell.style()))
        .collect();
    assert_eq!(cells.len(), 3);
    let (column, value, bold) = cells[0].clone();
    assert_eq!((column, value), (0, Value::Empty));
    assert_eq!(reader.style(bold).font.bold, Some(true));
    let plain: Vec<_> = cells[1..]
        .iter()
        .map(|(column, value, style)| (*column, value.clone(), reader.style(*style).clone()))
        .collect();
    assert_eq!(
        plain,
        [
            (2, Value::Number(1.0), Style::default()),
            (3, Value::Number(2.0), Style::default()),
        ]
    );
    assert_eq!(rows.iter().map(Row::index).collect::<Vec<_>>(), [0, 2]);
}

// Spec §9.3 (Q8): a float, percentage or currency without a readable
// `office:value`, or a boolean other than true/false/1/0, is broken, at its
// Cell; spec §8.3: the error poisons the Reader.
#[test]
fn unreadable_values_are_corrupt() {
    for cell in [
        r#"office:value-type="float" office:value="x""#,
        r#"office:value-type="float""#,
        r#"office:value-type="percentage" office:value="1e999""#,
        r#"office:value-type="percentage" office:value="inf""#,
        r#"office:value-type="currency" office:value="""#,
        r#"office:value-type="boolean" office:boolean-value="yes""#,
        r#"office:value-type="boolean""#,
    ] {
        let row = format!(
            "<table:table-row><table:table-cell/></table:table-row><table:table-row><table:table-cell/><table:table-cell {cell}/></table:table-row>"
        );
        let mut reader = reader("", &table("S", &row), 0);
        let error = reader.next_row().err().unwrap();
        assert_eq!(error.kind(), cellstream::ErrorKind::Corrupt, "{cell}");
        let location = error.location();
        assert_eq!(location.sheet(), Some("S"), "{cell}");
        assert_eq!(location.part(), Some("content.xml"), "{cell}");
        assert_eq!(
            (location.row(), location.column()),
            (Some(1), Some(1)),
            "{cell}"
        );
        let again = reader.next_row().err().unwrap();
        assert_eq!(again.kind(), cellstream::ErrorKind::Usage, "{cell}");
    }
}

// Spec §6: the facade reads the rows of an ods as ods::Reader does.
#[test]
fn the_facade_reads_the_rows() {
    let source = package("", &table("S", &text_row("via the facade")));
    let mut reader = cellstream::Reader::open(source, ReadOptions::default()).unwrap();
    reader.select_sheet("S").unwrap();
    let row = reader.next_row().unwrap().unwrap();
    assert_eq!(row.get(0).unwrap().value(), Value::String("via the facade"));
    assert!(reader.next_row().unwrap().is_none());
}

// Spec §10.1: the text of a Cell counts in the Memory Budget, besides the
// XML event that holds it, which fits when opening.
#[test]
fn a_huge_cell_exceeds_the_memory_budget() {
    let text = "x".repeat(900_000);
    let tables = table("S", &text_row(&text));
    let options = ReadOptions::default().memory_budget(2 << 20);
    let mut reader = ods::Reader::open(package("", &tables), options).unwrap();
    reader.select_sheet(0).unwrap();
    let error = reader.next_row().err().unwrap();
    assert_eq!(error.kind(), cellstream::ErrorKind::MemoryBudgetExceeded);
}
