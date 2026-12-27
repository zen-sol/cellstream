//! Streaming Read of ods rows, from packages built in memory (spec §9.0,
//! §9.3).
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{Cursor, Write};

use cellstream::{
    CellInput, CellRange, Date, DateTime, DocumentProperties, Duration, ErrorValue, ReadOptions,
    Row, Style, Timestamp, Value, WriteOptions, ods,
};
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::helpers::range;

type Reader = ods::Reader<Cursor<Vec<u8>>>;

/// A package with the automatic styles `styles` and the tables `tables`
/// in `content.xml`.
fn package(styles: &str, tables: &str) -> Cursor<Vec<u8>> {
    package_with(styles, tables, &[])
}

/// A package like [`package`] with the other parts `parts`, by name.
fn package_with(styles: &str, tables: &str, parts: &[(&str, &str)]) -> Cursor<Vec<u8>> {
    let content = format!(
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:of="urn:oasis:names:tc:opendocument:xmlns:of:1.2"><office:automatic-styles>{styles}</office:automatic-styles><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"#
    );
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in [
        ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
        ("content.xml", content.as_str()),
    ]
    .iter()
    .chain(parts)
    {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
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

// ODF 1.4 Part 3 §9.1.3 table:table-row, §9.1.4 table:table-cell, §19.389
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

// ODF 1.4 Part 3 §19.730 table:style-name; spec §9.0: an empty Cell is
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
    assert_eq!(reader.style(bold).unwrap().font.bold, Some(true));
    let plain: Vec<_> = cells[1..]
        .iter()
        .map(|(column, value, style)| {
            let style = reader.style(*style).unwrap().clone();
            (*column, value.clone(), style)
        })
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

// Spec §9.3 (user decision in 6.15): the data styles of the
// `office:automatic-styles` of `styles.xml` count too, as LibreOffice cites
// them from `content.xml`; one of `content.xml` with the same name wins.
#[test]
fn data_styles_of_the_automatic_styles_of_styles_xml_count() {
    let data_style = |name: &str, places: u8| {
        format!(
            r#"<number:number-style xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" style:name="{name}"><number:number number:decimal-places="{places}" number:min-integer-digits="1"/></number:number-style>"#
        )
    };
    let part = format!(
        r#"<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"><office:styles/><office:automatic-styles>{}{}</office:automatic-styles></office:document-styles>"#,
        data_style("N2", 2),
        data_style("N3", 3)
    );
    let automatic = format!(
        r#"{}<style:style style:name="ce1" style:family="table-cell" style:data-style-name="N2"/><style:style style:name="ce2" style:family="table-cell" style:data-style-name="N3"/>"#,
        data_style("N3", 1)
    );
    let tables = table(
        "S",
        r#"<table:table-row><table:table-cell table:style-name="ce1" office:value-type="float" office:value="1"/><table:table-cell table:style-name="ce2" office:value-type="float" office:value="1"/></table:table-row>"#,
    );
    let file = package_with(&automatic, &tables, &[("styles.xml", &part)]);
    let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let styles: Vec<_> = rows(&mut reader).unwrap()[0]
        .cells()
        .map(|(_, cell)| cell.style())
        .collect();
    let formats: Vec<_> = styles
        .into_iter()
        .map(|style| reader.style(style).unwrap().number_format.clone())
        .collect();
    assert_eq!(formats, [Some("0.00".to_owned()), Some("0.0".to_owned())]);
}

// ODF 1.4 Part 3 §20.190 fo:font-size; spec §9.3 (user decision in 6.25):
// a size that is not a length above 0, nor a percentage, is broken when
// opening, in the part of its style, used or not, as `sz` of xlsx (§9.1).
#[test]
fn a_font_size_that_cannot_be_read_is_corrupt() {
    let style = r#"<style:style style:name="ce1" style:family="table-cell"><style:text-properties fo:font-size="0pt"/></style:style>"#;
    let tables = table("S", &text_row("x"));
    let error = ods::Reader::open(package(style, &tables), ReadOptions::default())
        .err()
        .unwrap();
    assert_eq!(error.kind(), cellstream::ErrorKind::Corrupt);
    assert_eq!(error.location().part(), Some("content.xml"));
    let part = format!(
        r#"<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"><office:styles>{}</office:styles></office:document-styles>"#,
        style.replace("ce1", "Named").replace("0pt", "big")
    );
    let file = package_with("", &tables, &[("styles.xml", &part)]);
    let error = ods::Reader::open(file, ReadOptions::default())
        .err()
        .unwrap();
    assert_eq!(error.kind(), cellstream::ErrorKind::Corrupt);
    assert_eq!(error.location().part(), Some("styles.xml"));
    let file = package_with(
        &style.replace("0pt", "120%"),
        &tables,
        &[("styles.xml", &part.replace("big", "10pt"))],
    );
    assert!(ods::Reader::open(file, ReadOptions::default()).is_ok());
}

// ODF 1.4 Part 3 §19.502.2: one name per family. Spec §9.3 (user decision
// in 6.25): of two styles of a file with one name the first wins, for the
// default style of the cells, the automatic cell styles and the data
// styles; a data style of `content.xml` still wins over one of `styles.xml`.
#[test]
fn of_two_styles_with_one_name_the_first_wins() {
    let data_style = |name: &str, places: u8| {
        format!(
            r#"<number:number-style xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0" style:name="{name}"><number:number number:decimal-places="{places}" number:min-integer-digits="1"/></number:number-style>"#
        )
    };
    let part = format!(
        r#"<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"><office:styles><style:default-style style:family="table-cell"><style:text-properties fo:font-style="italic"/></style:default-style><style:default-style style:family="table-cell"><style:text-properties fo:font-weight="bold"/></style:default-style>{}{}</office:styles></office:document-styles>"#,
        data_style("N1", 1),
        data_style("N1", 3)
    );
    let automatic = format!(
        r#"{}{}<style:style style:name="ce1" style:family="table-cell" style:data-style-name="N2"><style:text-properties fo:font-weight="bold"/></style:style><style:style style:name="ce1" style:family="table-cell" style:data-style-name="N1"><style:text-properties fo:font-weight="normal"/></style:style><style:style style:name="ce2" style:family="table-cell" style:data-style-name="N1"/>"#,
        data_style("N2", 2),
        data_style("N2", 4)
    );
    let tables = table(
        "S",
        r#"<table:table-row><table:table-cell table:style-name="ce1" office:value-type="float" office:value="1"/><table:table-cell table:style-name="ce2" office:value-type="float" office:value="1"/><table:table-cell office:value-type="float" office:value="1"/></table:table-row>"#,
    );
    let file = package_with(&automatic, &tables, &[("styles.xml", &part)]);
    let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let styles: Vec<_> = rows(&mut reader).unwrap()[0]
        .cells()
        .map(|(_, cell)| cell.style())
        .collect();
    // A Style holds what differs from the default of the Workbook, the first
    // default style (italic): with the second one too, `ce1` would not be bold.
    let read: Vec<_> = styles
        .into_iter()
        .map(|id| {
            let style = reader.style(id).unwrap();
            (style.number_format.clone(), style.font.bold)
        })
        .collect();
    assert_eq!(
        read,
        [
            (Some("0.00".to_owned()), Some(true)),
            (Some("0.0".to_owned()), None),
            (None, None),
        ]
    );
}

// Spec §9.3 (user decision in 6.15): `fo:wrap-option` of the
// `style:default-style` of the cells does not count: LibreOffice writes
// `wrap` there, but does not wrap a Cell without a style of its own.
#[test]
fn the_wrap_option_of_the_default_style_does_not_count() {
    let part = r#"<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"><office:styles><style:default-style style:family="table-cell"><style:table-cell-properties fo:wrap-option="wrap"/></style:default-style></office:styles></office:document-styles>"#;
    let automatic = r#"<style:style style:name="wrap" style:family="table-cell"><style:table-cell-properties fo:wrap-option="wrap"/></style:style><style:style style:name="no-wrap" style:family="table-cell"><style:table-cell-properties fo:wrap-option="no-wrap"/></style:style>"#;
    let tables = table(
        "S",
        r#"<table:table-row><table:table-cell table:style-name="wrap" office:value-type="float" office:value="1"/><table:table-cell table:style-name="no-wrap" office:value-type="float" office:value="1"/><table:table-cell office:value-type="float" office:value="1"/></table:table-row>"#,
    );
    let file = package_with(automatic, &tables, &[("styles.xml", part)]);
    let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let styles: Vec<_> = rows(&mut reader).unwrap()[0]
        .cells()
        .map(|(_, cell)| cell.style())
        .collect();
    let wraps: Vec<_> = styles
        .into_iter()
        .map(|style| reader.style(style).unwrap().wrap_text)
        .collect();
    // Spec §5.3 (Q12): `no-wrap` is the neutral value.
    assert_eq!(wraps, [Some(true), None, None]);
}

// Spec §5.3 (Phase 9 grilling, Q12, #392): what the default of the
// Workbook does not say has its neutral value, and an explicit neutral
// value is absent, as LibreOffice writes them in every style; in ods an
// explicit bottom is not neutral (absent is `automatic`).
#[test]
fn explicit_neutral_values_are_absent() {
    let automatic = r#"<style:style style:name="neutral" style:family="table-cell"><style:table-cell-properties style:text-align-source="value-type" fo:wrap-option="no-wrap" style:shrink-to-fit="false" style:rotation-angle="0" style:direction="ltr" style:cell-protect="protected"/><style:text-properties fo:font-weight="normal" fo:font-style="normal" style:text-underline-style="none" style:text-line-through-style="none"/></style:style><style:style style:name="bottom" style:family="table-cell"><style:table-cell-properties style:vertical-align="bottom"/></style:style>"#;
    let tables = table(
        "S",
        r#"<table:table-row><table:table-cell table:style-name="neutral" office:value-type="float" office:value="1"/><table:table-cell table:style-name="bottom" office:value-type="float" office:value="1"/></table:table-row>"#,
    );
    let mut reader =
        ods::Reader::open(package(automatic, &tables), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let styles: Vec<_> = rows(&mut reader).unwrap()[0]
        .cells()
        .map(|(_, cell)| reader.style(cell.style()).unwrap().clone())
        .collect();
    let mut bottom = Style::default();
    bottom.v_align = Some(cellstream::VAlign::Bottom);
    assert_eq!(styles, [Style::default(), bottom]);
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

/// Every row of `rows`, a table without styles.
fn read_rows(rows: &str) -> cellstream::Result<Vec<Row>> {
    let mut reader = reader("", &table("S", rows), 0);
    self::rows(&mut reader)
}

/// A Cell with the Number `n`, with the attributes `more`.
fn number(n: u32, more: &str) -> String {
    format!(r#"<table:table-cell office:value-type="float" office:value="{n}" {more}/>"#)
}

// ODF 1.4 Part 3 §19.683, §19.684; spec §5.2, §9.3 (user decisions, #792
// 10.7c): a missing span is 1; a span that is not a positive integer, a
// range past the grid and a Cell without a Formula give no array Formula.
#[test]
fn a_matrix_range_that_cannot_be_used_is_dropped() {
    let cell = |spans: &str| {
        let row = format!(
            r#"<table:table-row><table:table-cell table:formula="of:=1" office:value-type="float" office:value="1" {spans}/></table:table-row>"#
        );
        let rows = read_rows(&row).unwrap();
        let cell = rows[0].get(0).unwrap();
        assert_eq!(cell.formula(), Some("=1"), "{spans}");
        assert_eq!(cell.array_kind().is_some(), cell.array_range().is_some());
        cell.array_range().map(|range| range.to_string())
    };
    let columns = |n: &str| format!(r#"table:number-matrix-columns-spanned="{n}""#);
    let rows = |n: &str| format!(r#"table:number-matrix-rows-spanned="{n}""#);
    assert_eq!(cell(&columns("2")).as_deref(), Some("A1:B1"));
    assert_eq!(cell(&rows("3")).as_deref(), Some("A1:A3"));
    for bad in [
        String::new(),
        columns("0"),
        rows("x"),
        format!("{} {}", columns("2"), rows("-1")),
        columns("16385"),
        rows("1048577"),
    ] {
        assert_eq!(cell(&bad), None, "{bad}");
    }
    let value = number(1, &columns("2"));
    let rows = read_rows(&format!("<table:table-row>{value}</table:table-row>")).unwrap();
    assert_eq!(rows[0].get(0).unwrap().array_range(), None);
}

// ODF 1.4 Part 3 §19.679 table:number-columns-repeated; spec §9.0: a
// repeated Cell with a Value is expanded, an empty one moves the next
// Cells along.
#[test]
fn repeated_cells_with_a_value_are_expanded() {
    let row = format!(
        r#"<table:table-row>{}<table:table-cell table:number-columns-repeated="2"/>{}</table:table-row>"#,
        number(1, r#"table:number-columns-repeated="3""#),
        number(2, ""),
    );
    let rows = read_rows(&row).unwrap();
    assert_eq!(
        rows.iter().map(values).collect::<Vec<_>>(),
        [(
            0,
            vec![
                (0, Value::Number(1.0)),
                (1, Value::Number(1.0)),
                (2, Value::Number(1.0)),
                (5, Value::Number(2.0)),
            ]
        )]
    );
}

// ODF 1.4 Part 3 §19.681 table:number-rows-repeated; spec §9.0: a repeated
// row with present Cells is expanded, one without moves the next rows
// along.
#[test]
fn repeated_rows_with_cells_are_expanded() {
    let rows = format!(
        r#"<table:table-row table:number-rows-repeated="3">{}</table:table-row><table:table-row table:number-rows-repeated="5"><table:table-cell table:number-columns-repeated="1024"/></table:table-row><table:table-row>{}</table:table-row>"#,
        number(1, ""),
        number(2, ""),
    );
    let rows = read_rows(&rows).unwrap();
    assert_eq!(
        rows.iter().map(values).collect::<Vec<_>>(),
        [
            (0, vec![(0, Value::Number(1.0))]),
            (1, vec![(0, Value::Number(1.0))]),
            (2, vec![(0, Value::Number(1.0))]),
            (8, vec![(0, Value::Number(2.0))]),
        ]
    );
}

/// An array `={1;2}` with the attributes `value` and `more`.
fn matrix_cell(value: &str, more: &str) -> String {
    format!(r#"<table:table-cell table:formula="of:={{1;2}}" {value} {more}/>"#)
}

/// Each present Cell of `rows` as its reference, with its array range, or
/// `=` for a Formula without one.
fn ranges(rows: &[Row]) -> Vec<String> {
    let mut found = Vec::new();
    for row in rows {
        for (column, cell) in row.cells() {
            let at = CellRange::new(row.index(), column, row.index(), column).unwrap();
            let at = at.to_string();
            let at = at.split(':').next().unwrap();
            found.push(match cell.array_range() {
                Some(range) => format!("{at} {range}"),
                None if cell.has_formula() => format!("{at} ="),
                None => at.to_owned(),
            });
        }
    }
    found
}

/// Copies `rows` into an ods, a Cell for a Cell.
fn write_back(rows: &[Row]) -> cellstream::Result<Vec<u8>> {
    let mut writer = ods::Writer::create(Vec::new(), WriteOptions::default())?;
    writer.start_sheet("S", &[])?;
    for row in rows {
        let cells = row.cells().map(|(column, cell)| {
            let mut input = CellInput::new(cell.value());
            if let Some(formula) = cell.formula() {
                input = input.with_formula(formula);
            }
            if let (Some(kind), Some(range)) = (cell.array_kind(), cell.array_range()) {
                input = input.with_array_kind(kind).with_array_range(range);
            }
            (column, input)
        });
        writer.add_row(row.index(), cells, None)?;
    }
    writer.finish()
}

// Spec §9.3 (#176; user decision, #792 10.9 R2): in repeated rows and Cells
// each copy of an array Formula has its own range; a copy inside the range
// of one before it gives its Value only. So the Cells write back.
#[test]
fn repeated_array_formulas_move_their_range_with_each_copy() {
    let one = r#"office:value-type="float" office:value="1""#;
    let repeated_rows = |cell: String| {
        format!(r#"<table:table-row table:number-rows-repeated="4">{cell}</table:table-row>"#)
    };
    let repeated_columns = |cell: String| format!("<table:table-row>{cell}</table:table-row>");
    let rows = r#"table:number-matrix-rows-spanned="2""#;
    let columns = r#"table:number-matrix-columns-spanned="2""#;
    let four = r#"table:number-columns-repeated="4""#;
    for (table, expected) in [
        (
            repeated_rows(matrix_cell(one, rows)),
            &["A1 A1:A2", "A2", "A3 A3:A4", "A4"][..],
        ),
        (
            repeated_columns(matrix_cell(one, &format!("{columns} {four}"))),
            &["A1 A1:B1", "B1", "C1 C1:D1", "D1"],
        ),
        // A repeated array of one Cell is one in each.
        (
            repeated_rows(matrix_cell(one, r#"table:number-matrix-rows-spanned="1""#)),
            &["A1 A1:A1", "A2 A2:A2", "A3 A3:A3", "A4 A4:A4"],
        ),
        // Without a Value the covered copies are not present, nor a row
        // left without Cells.
        (
            repeated_rows(matrix_cell("", rows)),
            &["A1 A1:A2", "A3 A3:A4"],
        ),
        (
            repeated_columns(matrix_cell("", &format!("{columns} {four}"))),
            &["A1 A1:B1", "C1 C1:D1"],
        ),
        // Without a range there is nothing to cover.
        (
            repeated_columns(matrix_cell(
                one,
                &format!(r#"table:number-matrix-columns-spanned="16385" {four}"#),
            )),
            &["A1 =", "B1 =", "C1 =", "D1 ="],
        ),
    ] {
        let read = read_rows(&table).unwrap();
        assert_eq!(ranges(&read), expected, "{table}");
        assert!(
            read.iter().all(|row| row.cells().next().is_some()),
            "{table}"
        );
        write_back(&read).unwrap();
    }
}

// Spec §9.0 (user decision in 6.12): repeated empty Cells with a Style are
// dropped at the end of their row, and expanded before a present Cell; a
// single one at the end stays; a repeated row left without present Cells
// is not expanded.
#[test]
fn repeated_empty_cells_with_a_style_count_only_inside_the_row() {
    let bold = r#"<style:style style:name="ce1" style:family="table-cell"><style:text-properties fo:font-weight="bold"/></style:style>"#;
    let styled = |repeat: u32| {
        format!(
            r#"<table:table-cell table:style-name="ce1" table:number-columns-repeated="{repeat}"/>"#
        )
    };
    let rows = format!(
        r#"<table:table-row>{}{}{}{}{}</table:table-row><table:table-row>{}{}</table:table-row><table:table-row table:number-rows-repeated="1000">{}</table:table-row><table:table-row>{}</table:table-row>"#,
        number(1, ""),
        styled(2),
        number(2, ""),
        styled(2),
        styled(3),
        number(3, ""),
        styled(1),
        styled(16384),
        number(4, ""),
    );
    let mut reader = reader(bold, &table("S", &rows), 0);
    let rows = self::rows(&mut reader).unwrap();
    let shape: Vec<(u32, Vec<(u16, bool)>)> = rows
        .iter()
        .map(|row| {
            let cells = row
                .cells()
                .map(|(column, cell)| (column, cell.value() == Value::Empty));
            (row.index(), cells.collect())
        })
        .collect();
    assert_eq!(
        shape,
        [
            (0, vec![(0, false), (1, true), (2, true), (3, false)]),
            (1, vec![(0, false), (1, true)]),
            (1002, vec![(0, false)]),
        ]
    );
    let empty = rows[0].get(1).unwrap();
    assert_eq!(reader.style(empty.style()).unwrap().font.bold, Some(true));
}

/// The kind of the error that reading every row of `rows` gives, and its
/// row.
fn read_error(rows: &str) -> (cellstream::ErrorKind, Option<u32>) {
    let error = read_rows(rows).err().unwrap();
    (error.kind(), error.location().row())
}

/// `count` empty rows.
fn empty_rows(count: u32) -> String {
    format!(
        r#"<table:table-row table:number-rows-repeated="{count}"><table:table-cell/></table:table-row>"#
    )
}

// Spec §9.0: the grid is 1,048,576 rows by 16,384 columns; a present Cell
// past it is broken, empty content without a Style past it is ignored.
#[test]
fn present_cells_past_the_grid_are_corrupt() {
    use cellstream::ErrorKind::Corrupt;
    let row = |cells: &str| format!("<table:table-row>{cells}</table:table-row>");
    let past = format!(
        r#"<table:table-cell table:number-columns-repeated="16384"/>{}"#,
        number(1, "")
    );
    assert_eq!(read_error(&row(&past)), (Corrupt, Some(0)));
    let crossing = format!(
        r#"<table:table-cell table:number-columns-repeated="16383"/>{}"#,
        number(1, r#"table:number-columns-repeated="2""#)
    );
    assert_eq!(read_error(&row(&crossing)), (Corrupt, Some(0)));
    let below = format!("{}{}", empty_rows(1_048_576), row(&number(1, "")));
    assert_eq!(read_error(&below), (Corrupt, Some(1_048_576)));
    let last = format!(
        "{}<table:table-row table:number-rows-repeated=\"2\">{}</table:table-row>",
        empty_rows(1_048_575),
        number(1, "")
    );
    let mut reader = reader("", &table("S", &last), 0);
    assert_eq!(reader.next_row().unwrap().unwrap().index(), 1_048_575);
    let error = reader.next_row().err().unwrap();
    assert_eq!(error.kind(), Corrupt);
    // Empty content past the grid.
    let wide = format!(
        r#"{}<table:table-cell table:number-columns-repeated="100000"/>"#,
        number(1, "")
    );
    let tall = format!("{}{}{}", row(&wide), empty_rows(2_000_000), empty_rows(5));
    let rows = read_rows(&tall).unwrap();
    assert_eq!(
        rows.iter().map(values).collect::<Vec<_>>(),
        [(0, vec![(0, Value::Number(1.0))])]
    );
}

// ODF 1.4 Part 3 §19.679, §19.681: a repetition is a positiveInteger;
// spec §9.0 (user decision in 6.12): another one is broken.
#[test]
fn repetitions_that_are_not_positive_integers_are_corrupt() {
    for count in ["0", "-1", "abc", "", "1.5"] {
        let cell = format!(
            r#"<table:table-row><table:table-cell table:number-columns-repeated="{count}"/></table:table-row>"#
        );
        assert_eq!(
            read_error(&cell),
            (cellstream::ErrorKind::Corrupt, Some(0)),
            "{count:?}"
        );
        let row = format!(
            r#"{}<table:table-row table:number-rows-repeated="{count}"><table:table-cell/></table:table-row>"#,
            empty_rows(3)
        );
        assert_eq!(
            read_error(&row),
            (cellstream::ErrorKind::Corrupt, Some(3)),
            "{count:?}"
        );
    }
}

// Spec §10.1: the repeated empty Cells with a Style that wait for a present
// Cell count in the Memory Budget.
#[test]
fn waiting_empty_cells_count_in_the_memory_budget() {
    let bold = r#"<style:style style:name="ce1" style:family="table-cell"><style:text-properties fo:font-weight="bold"/></style:style>"#;
    let cells = r#"<table:table-cell table:style-name="ce1" table:number-columns-repeated="2"/><table:table-cell/>"#
        .repeat(50_000);
    let tables = table("S", &format!("<table:table-row>{cells}</table:table-row>"));
    let options = ReadOptions::default().memory_budget(1 << 20);
    let mut reader = ods::Reader::open(package(bold, &tables), options).unwrap();
    reader.select_sheet(0).unwrap();
    let error = reader.next_row().err().unwrap();
    assert_eq!(error.kind(), cellstream::ErrorKind::MemoryBudgetExceeded);
}

// ODF 1.4 Part 3 §9.1.5 table:covered-table-cell, §9.1.7–§9.1.12; spec
// §9.3: row groups, header rows and columns are crossed like plain rows
// and columns, a covered Cell with a Value is a plain Cell, and a table
// nested in a Cell is not part of the Sheet.
#[test]
fn groups_and_covered_cells_are_crossed() {
    let nested = format!(
        r#"<table:table-cell office:value-type="string"><text:p>outer</text:p><table:table table:name="Inner">{}</table:table></table:table-cell>"#,
        text_row("inner")
    );
    let rows = format!(
        r#"<table:table-column-group><table:table-header-columns><table:table-column/></table:table-header-columns></table:table-column-group><table:table-columns><table:table-column table:number-columns-repeated="3"/></table:table-columns><table:table-header-rows>{}</table:table-header-rows><table:table-row-group><table:table-row-group><table:table-row><table:covered-table-cell/>{}<table:covered-table-cell table:number-columns-repeated="2"/>{}</table:table-row></table:table-row-group></table:table-row-group><table:table-rows><table:table-row>{nested}</table:table-row></table:table-rows>"#,
        text_row("head"),
        number(1, ""),
        r#"<table:covered-table-cell office:value-type="float" office:value="2"/>"#,
    );
    let rows = read_rows(&rows).unwrap();
    assert_eq!(
        rows.iter().map(values).collect::<Vec<_>>(),
        [
            (0, vec![(0, Value::String("head"))]),
            (1, vec![(1, Value::Number(1.0)), (4, Value::Number(2.0))]),
            (2, vec![(0, Value::String("outer"))]),
        ]
    );
}

/// The String of a Cell whose content is `content`, with the attributes
/// `attributes`.
fn cell_text(attributes: &str, content: &str) -> cellstream::Result<Option<String>> {
    let row = format!(
        "<table:table-row><table:table-cell {attributes}>{content}</table:table-cell></table:table-row>"
    );
    let rows = read_rows(&row)?;
    Ok(rows.first().and_then(|row| match row.get(0)?.value() {
        Value::String(text) => Some(text.to_owned()),
        other => panic!("{other:?}"),
    }))
}

// ODF 1.4 Part 3 §6.1.2–§6.1.5; spec §9.3 (Q5): literal CR, LF and TAB are
// a space, spaces at the edges of a paragraph go and repeated ones become
// one; text:s, text:tab and text:line-break are kept as they are.
#[test]
fn white_space_follows_the_odf_rules() {
    let cases = [
        ("<text:p>  a \t\r\n b  </text:p>", "a b"),
        ("<text:p>a<text:s/>b</text:p>", "a b"),
        (r#"<text:p>a <text:s text:c="3"/>b</text:p>"#, "a    b"),
        (r#"<text:p><text:s text:c="2"/>a<text:s/></text:p>"#, "  a "),
        (r#"<text:p> <text:s text:c="0"/> a</text:p>"#, " a"),
        ("<text:p>a <text:tab/> b</text:p>", "a \t b"),
        ("<text:p>a<text:line-break/>b</text:p>", "a\nb"),
        ("<text:p> a </text:p><text:p> b </text:p>", "a\nb"),
        ("<text:p/><text:p>b</text:p>", "\nb"),
        // Spec §9.3 (user decision in 6.25): a heading (§5.1.2) is a
        // paragraph too; the paragraphs of a list (§5.3) do not count.
        (
            r#"<text:h text:outline-level="1"> a </text:h><text:p>b</text:p>"#,
            "a\nb",
        ),
        (
            "<text:list><text:list-item><text:p>x</text:p></text:list-item></text:list><text:p>b</text:p>",
            "b",
        ),
    ];
    for (content, text) in cases {
        let read = cell_text(r#"office:value-type="string""#, content).unwrap();
        assert_eq!(read.as_deref(), Some(text), "{content}");
    }
}

// Spec §9.3 (Q5, user decisions in 6.12): the text of spans, links and
// fields stays; an annotation, a note and the ruby text go; the
// `office:string-value` wins over the paragraphs; a Cell without a value
// type is a String with text and Empty without.
#[test]
fn the_text_of_a_cell_keeps_what_it_shows() {
    let string = r#"office:value-type="string""#;
    let cases = [
        (
            string,
            r#"<office:annotation><text:p>comment</text:p></office:annotation><text:p>a <text:span text:style-name="T1">b <text:a xlink:href="x">c</text:a></text:span> d</text:p>"#,
            Some("a b c d"),
        ),
        (
            string,
            "<text:p>Sheet <text:sheet-name>S1</text:sheet-name>, <text:date>2026-11-29</text:date></text:p>",
            Some("Sheet S1, 2026-11-29"),
        ),
        (
            string,
            "<text:p>x<text:note><text:note-citation>1</text:note-citation><text:note-body><text:p>note</text:p></text:note-body></text:note><text:ruby><text:ruby-base>y</text:ruby-base><text:ruby-text>z</text:ruby-text></text:ruby></text:p>",
            Some("xy"),
        ),
        (
            r#"office:value-type="string" office:string-value="from the attribute""#,
            "<text:p>shown</text:p>",
            Some("from the attribute"),
        ),
        ("", "<text:p>untyped</text:p>", Some("untyped")),
        ("", "<text:p> </text:p>", None),
        ("", "", None),
    ];
    for (attributes, content, text) in cases {
        let read = cell_text(attributes, content).unwrap();
        assert_eq!(read.as_deref(), text, "{content}");
    }
}

/// The runs of the Cells of `row`, a line each: the text of a run, then what
/// it says of its Font in braces. No runs is an empty line.
fn run_lines(row: &Row) -> Vec<String> {
    let runs = |rich: &cellstream::RichText| {
        let runs = rich.runs().iter().map(|run| {
            let Some(font) = run.font.as_ref() else {
                return run.text.clone();
            };
            let mut said = Vec::new();
            said.extend(font.name.clone());
            said.extend(font.size.map(|size| size.to_string()));
            said.extend(font.bold.map(|on| format!("bold {on}")));
            said.extend(font.italic.map(|on| format!("italic {on}")));
            said.extend(font.underline.map(|line| format!("line {line:?}")));
            said.extend(font.strikethrough.map(|on| format!("struck {on}")));
            said.extend(
                font.color
                    .map(|c| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())),
            );
            said.extend(font.script.map(|script| format!("{script:?}")));
            format!("{}{{{}}}", run.text, said.join(", "))
        });
        runs.collect::<Vec<_>>().join("|")
    };
    row.cells()
        .map(|(_, cell)| cell.rich_text().map_or_default(runs))
        .collect()
}

// Spec §9.3 (user decision, #827 11.11): the `fo:color` of a style wins over
// the `style:use-window-font-color` of its parent, and in one style the
// automatic colour wins, as LibreOffice reads `source.ods` in its
// `source.xlsx` (`scripts/window_color_probes.py`).
#[test]
fn a_colour_wins_over_the_inherited_colour_of_the_window() {
    let colours = |name: &str| {
        let path = format!(
            "{}/tests/files/libreoffice/window-color/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut reader = cellstream::open_path(path, ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let row = reader.next_row().unwrap().unwrap();
        let colour = |(_, cell): (u16, cellstream::CellRef<'_>)| {
            let rich = cell.rich_text().unwrap();
            rich.runs()[1].font.as_ref().and_then(|font| font.color)
        };
        row.cells().map(colour).collect::<Vec<_>>()
    };
    let green = Some(cellstream::Color::rgb(0, 255, 0));
    // The automatic colour, as each format reads it in a red Cell.
    let automatic = Some(cellstream::Color::rgb(0, 0, 0));
    // C1 of the xlsx has no colour of its own: the red of the Cell.
    assert_eq!(colours("source.xlsx"), [green, automatic, None]);
    // C1, where only the parent says it: the automatic colour as ODF
    // inherits, not the red of LibreOffice (user decision, #827 11.11).
    assert_eq!(colours("source.ods"), [green, automatic, automatic]);
}

/// The runs of a Cell in bold red of 20 points for each of `contents`, with
/// the text styles of the test; `attributes` are those of the Cells.
fn span_runs(attributes: &str, contents: &[&str]) -> Vec<String> {
    let style = |name: &str, more: &str, properties: &str| {
        format!(
            r#"<style:style style:name="{name}" {more}><style:text-properties {properties}/></style:style>"#
        )
    };
    let text = |name, properties| style(name, r#"style:family="text""#, properties);
    let child = r#"style:family="text" style:parent-style-name="Common""#;
    let automatic = [
        style(
            "ce1",
            r#"style:family="table-cell""#,
            r##"fo:font-size="20pt" fo:font-weight="bold" fo:color="#ff0000""##,
        ),
        style(
            "ce2",
            r#"style:family="table-cell""#,
            r#"style:text-position="super 58%" style:text-underline-style="solid""#,
        ),
        text("I", r#"fo:font-style="italic""#),
        text("I", r#"fo:font-weight="normal""#),
        text("N", r#"fo:font-weight="normal""#),
        text("U", r#"style:text-underline-style="solid""#),
        text("NU", r#"style:text-underline-style="none""#),
        text("Line", r#"style:text-position="0% 100%""#),
        text("Sub", r#"style:text-position="sub 58%""#),
        text("Window", r##"style:use-window-font-color="true" fo:color="#00ff00""##),
        text("Green", r##"fo:color="#00ff00""##),
        style("Child", child, r#"fo:font-style="italic""#),
        text("Bad", r#"fo:font-size="big" fo:font-weight="heavy" fo:color="reddish" style:text-position="weird" fo:font-style="italic""#),
        style("P", r#"style:family="paragraph""#, r#"fo:font-style="italic""#),
    ]
    .concat();
    let part = format!(
        r#"<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0"><office:styles>{}{}</office:styles></office:document-styles>"#,
        text("Common", r##"fo:font-weight="normal" fo:color="#0000ff""##),
        text("I", r#"fo:font-size="7pt""#),
    );
    let cell =
        |content: &&str| format!("<table:table-cell {attributes}>{content}</table:table-cell>");
    let cells: Vec<_> = contents.iter().map(cell).collect();
    let row = format!("<table:table-row>{}</table:table-row>", cells.concat());
    let tables = table("S", &row);
    let file = package_with(&automatic, &tables, &[("styles.xml", &part)]);
    let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    run_lines(&rows(&mut reader).unwrap()[0])
}

/// The attributes of a Cell of [`span_runs`].
const RED: &str = r#"table:style-name="ce1" office:value-type="string""#;

// ODF 1.4 Part 3 §6.1.7 text:span, §16.29.29; spec §9.3 (#827 11.9d): what
// the style of a span does not say is of its Cell, or of the span around it.
#[test]
fn the_spans_of_a_cell_are_runs() {
    let cases = [
        (
            r#"<text:p>ab<text:span text:style-name="I">cd</text:span>ef</text:p>"#,
            "ab|cd{italic true}|ef",
        ),
        (
            r#"<text:p>ab<text:span text:style-name="N">cd</text:span></text:p>"#,
            "ab|cd{bold false}",
        ),
        // A common style of `styles.xml`, alone and as a parent.
        (
            r#"<text:p>ab<text:span text:style-name="Common">cd</text:span></text:p>"#,
            "ab|cd{bold false, #0000ff}",
        ),
        (
            r#"<text:p>ab<text:span text:style-name="Child">cd</text:span></text:p>"#,
            "ab|cd{bold false, italic true, #0000ff}",
        ),
        // A span that says nothing.
        (
            r#"<text:p>ab<text:span text:style-name="Nope">cd</text:span></text:p>"#,
            "",
        ),
        (r"<text:p>ab<text:span>cd</text:span></text:p>", ""),
        // One inside another.
        (
            r#"<text:p><text:span text:style-name="I">cd<text:span text:style-name="U">ef</text:span>gh</text:span>ij</text:p>"#,
            "cd{italic true}|ef{italic true, line Single}|gh{italic true}|ij",
        ),
        (
            r#"<text:p><text:span text:style-name="I">cd<text:span text:style-name="Nope">ef</text:span></text:span>gh</text:p>"#,
            "cdef{italic true}|gh",
        ),
        // A link and the style of a paragraph are not runs.
        (
            r#"<text:p text:style-name="P">ab<text:a xlink:href="x" text:style-name="I">cd</text:a></text:p>"#,
            "",
        ),
        (
            r#"<text:p>ab<text:a xlink:href="x"><text:span text:style-name="I">cd</text:span></text:a></text:p>"#,
            "ab|cd{italic true}",
        ),
        // §20.395: the automatic colour.
        (
            r#"<text:p>ab<text:span text:style-name="Window">cd</text:span></text:p>"#,
            "ab|cd{#000000}",
        ),
        (
            r#"<text:p><text:span text:style-name="Window"><text:span text:style-name="I">a</text:span><text:span text:style-name="Green">b</text:span></text:span></text:p>"#,
            "a{italic true, #000000}|b{#00ff00}",
        ),
        // What cannot be read is not said.
        (
            r#"<text:p>ab<text:span text:style-name="Bad">cd</text:span></text:p>"#,
            "ab|cd{italic true}",
        ),
        // The ones next to each other that say the same are one.
        (
            r#"<text:p><text:span text:style-name="I">ab</text:span><text:span text:style-name="I"/><text:span text:style-name="I">cd</text:span></text:p>"#,
            "abcd{italic true}",
        ),
        (
            r#"<text:p>ab<text:span text:style-name="I"/>cd</text:p>"#,
            "",
        ),
    ];
    let contents = cases.map(|(content, _)| content);
    for ((content, expected), read) in cases.iter().zip(span_runs(RED, &contents)) {
        assert_eq!(read, *expected, "{content}");
    }
    let raised = r#"table:style-name="ce2" office:value-type="string""#;
    let contents = [
        r#"<text:p>ab<text:span text:style-name="Line">cd</text:span></text:p>"#,
        r#"<text:p>ab<text:span text:style-name="Sub">cd</text:span></text:p>"#,
        r#"<text:p>ab<text:span text:style-name="NU">cd</text:span></text:p>"#,
    ];
    assert_eq!(
        span_runs(raised, &contents),
        ["ab|cd{Baseline}", "ab|cd{Subscript}", "ab|cd{line None}"]
    );
}

// ODF 1.4 Part 3 §6.1.2; spec §9.3 (#827 11.9d): white space across the edge
// of a span has the Font of its first character, the LF between two
// paragraphs that of what comes before it.
#[test]
fn white_space_is_in_the_run_where_it_begins() {
    let cases = [
        (
            r#"<text:p>ab<text:span text:style-name="I"> cd </text:span> ef</text:p>"#,
            "ab| cd {italic true}|ef",
        ),
        (
            r#"<text:p>ab <text:span text:style-name="I"> cd</text:span></text:p>"#,
            "ab |cd{italic true}",
        ),
        (
            r#"<text:p>ab<text:span text:style-name="I"> </text:span>ef</text:p>"#,
            "ab| {italic true}|ef",
        ),
        (
            r#"<text:p>ab<text:span text:style-name="I"> </text:span></text:p>"#,
            "",
        ),
        (
            r#"<text:p>ab<text:span text:style-name="I"><text:s text:c="3"/><text:tab/>c</text:span></text:p>"#,
            "ab|   \tc{italic true}",
        ),
        (
            r#"<text:p>ab<text:span text:style-name="I">c<text:line-break/></text:span>d</text:p>"#,
            "ab|c\n{italic true}|d",
        ),
        (
            r#"<text:p>x<text:span text:style-name="I">ab</text:span></text:p><text:p>cd</text:p>"#,
            "x|ab\n{italic true}|cd",
        ),
        (
            r#"<text:p>ab</text:p><text:p><text:span text:style-name="I">cd</text:span></text:p>"#,
            "ab\n|cd{italic true}",
        ),
        (
            r#"<text:p/><text:p><text:span text:style-name="I">cd</text:span></text:p>"#,
            "\n|cd{italic true}",
        ),
        (
            r#"<text:p>x<text:span text:style-name="I">ab</text:span></text:p><text:p/><text:p>cd</text:p>"#,
            "x|ab\n\n{italic true}|cd",
        ),
    ];
    let contents = cases.map(|(content, _)| content);
    for ((content, expected), read) in cases.iter().zip(span_runs(RED, &contents)) {
        assert_eq!(read, *expected, "{content}");
    }
}

// Spec §5.1, §9.3 (#827 11.9d): only a String that is the text of its
// paragraphs has runs, as in Excel and LibreOffice; each copy of a repeated
// Cell has them.
#[test]
fn only_the_text_of_the_paragraphs_has_runs() {
    let content = r#"<text:p>ab<text:span text:style-name="I">cd</text:span></text:p>"#;
    for (attributes, expected) in [
        ("", vec!["ab|cd{italic true}"]),
        (
            r#"office:value-type="string" table:number-columns-repeated="3""#,
            vec!["ab|cd{italic true}"; 3],
        ),
        (
            r#"office:value-type="string" office:string-value="abcd""#,
            vec![""],
        ),
        (r#"office:value-type="float" office:value="1""#, vec![""]),
        (
            r#"office:value-type="string" table:formula="of:=[.A9]""#,
            vec![""],
        ),
    ] {
        assert_eq!(span_runs(attributes, &[content]), expected, "{attributes}");
    }
}

// Spec §10.1: the runs of a Cell and the styles of the spans one inside the
// other count in the Memory Budget.
#[test]
fn the_runs_of_a_cell_count_in_the_memory_budget() {
    let span = r#"<style:style style:name="T1" style:family="text"><style:text-properties fo:font-style="italic"/></style:style>"#;
    let open = r#"<text:span text:style-name="T1">"#;
    let one = format!("{open}a</text:span>b").repeat(40_000);
    let nested = format!(
        "{open}{}</text:span>",
        format!("{open}</text:span>").repeat(40_000)
    );
    for content in [one, nested] {
        let tables = table("S", &text_row(&content));
        let options = ReadOptions::default().memory_budget(1 << 20);
        let mut reader = ods::Reader::open(package(span, &tables), options).unwrap();
        reader.select_sheet(0).unwrap();
        let error = reader.next_row().err().unwrap();
        assert_eq!(error.kind(), cellstream::ErrorKind::MemoryBudgetExceeded);
    }
}

// ODF 1.4 Part 3 §19.768: text:c is a nonNegativeInteger; spec §9.3 (user
// decision in 6.12): another one is broken, at its Cell.
#[test]
fn a_space_count_that_is_not_a_number_is_corrupt() {
    for count in ["-1", "abc", "", "1.5"] {
        let content = format!(r#"<text:p>a<text:s text:c="{count}"/></text:p>"#);
        let error = cell_text(r#"office:value-type="string""#, &content).unwrap_err();
        assert_eq!(error.kind(), cellstream::ErrorKind::Corrupt, "{count:?}");
        assert_eq!(error.location().column(), Some(0), "{count:?}");
    }
    // Spec §10.1: the spaces count in the Memory Budget.
    let content = r#"<text:p>a<text:s text:c="18446744073709551615"/></text:p>"#;
    let error = cell_text(r#"office:value-type="string""#, content).unwrap_err();
    assert_eq!(error.kind(), cellstream::ErrorKind::MemoryBudgetExceeded);
}

/// The Value of the Cell with the attributes `attributes`, or the kind of
/// the error it gives.
fn cell_value(attributes: &str) -> Result<String, cellstream::ErrorKind> {
    let row = format!(
        "<table:table-row><table:table-cell {attributes}><text:p>shown</text:p></table:table-cell></table:table-row>"
    );
    let rows = read_rows(&row).map_err(|error| error.kind())?;
    Ok(format!("{:?}", rows[0].get(0).unwrap().value()))
}

// ODF 1.4 Part 3 §19.374 office:date-value; spec §9.3 (Q8): with the time a
// DateTime, without a Date; the fraction is cut at the microsecond; a `Z`
// after a time goes, another zone is broken; a year outside 1–9999 is
// broken.
#[test]
fn dates_are_dates_or_date_times() {
    let date = |value: &str| {
        cell_value(&format!(
            r#"office:value-type="date" office:date-value="{value}""#
        ))
    };
    let datetime = |y, mo, d, h, mi, s, us| {
        let date = Date::new(y, mo, d).unwrap();
        format!(
            "{:?}",
            Value::DateTime(DateTime::new(date, h, mi, s, us).unwrap())
        )
    };
    assert_eq!(
        date("2024-03-01"),
        Ok(format!("{:?}", Value::Date(Date::new(2024, 3, 1).unwrap())))
    );
    assert_eq!(
        date("2026-11-29T14:24:46.14289"),
        Ok(datetime(2026, 11, 29, 14, 24, 46, 142_890))
    );
    assert_eq!(
        date("1896-08-12T10:22:22.0812345"),
        Ok(datetime(1896, 8, 12, 10, 22, 22, 81_234))
    );
    assert_eq!(
        date("2025-01-21T12:00:00Z"),
        Ok(datetime(2025, 1, 21, 12, 0, 0, 0))
    );
    assert_eq!(
        date("0001-01-01T00:00:00"),
        Ok(datetime(1, 1, 1, 0, 0, 0, 0))
    );
    // Spec §9.3 (user decision in 6.25): XML Schema collapses the white
    // space of a date.
    assert_eq!(
        date(" 2024-03-01 "),
        Ok(format!("{:?}", Value::Date(Date::new(2024, 3, 1).unwrap())))
    );
    assert_eq!(
        date("\n2025-01-21T12:00:00Z "),
        Ok(datetime(2025, 1, 21, 12, 0, 0, 0))
    );
    for broken in [
        "2025-01-21T12:00:00+01:00",
        "2025-01-21Z",
        "0000-01-01",
        "-0001-01-01",
        "10000-01-01",
        "2025-02-30",
        "2025-01-21T24:00:00",
        "2025-01-21 12:00:00",
        "",
    ] {
        assert_eq!(
            date(broken),
            Err(cellstream::ErrorKind::Corrupt),
            "{broken}"
        );
    }
    let missing = cell_value(r#"office:value-type="date""#);
    assert_eq!(missing, Err(cellstream::ErrorKind::Corrupt));
}

// Spec §9.3 (user decision in 6.15): a date at midnight with a Number Format
// of a date without time is a Date, as Excel writes each Date with
// `T00:00:00`; with a time, with another Number Format or without a Style it
// stays a DateTime. A Cell takes the style of its column too.
#[test]
fn dates_at_midnight_with_a_date_format_are_dates() {
    let number = r#"xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0""#;
    let automatic = format!(
        r#"<number:date-style {number} style:name="D"><number:day/><number:text>/</number:text><number:month/><number:text>/</number:text><number:year number:style="long"/></number:date-style><number:date-style {number} style:name="DT"><number:day/><number:text>/</number:text><number:month/><number:text> </number:text><number:hours/></number:date-style><style:style style:name="date" style:family="table-cell" style:data-style-name="D"/><style:style style:name="date-time" style:family="table-cell" style:data-style-name="DT"/>"#
    );
    let cell = |style: &str, value: &str| {
        format!(
            r#"<table:table-cell{style} office:value-type="date" office:date-value="{value}"/>"#
        )
    };
    let cells = [
        cell(r#" table:style-name="date""#, "2025-01-21T00:00:00"),
        cell(r#" table:style-name="date""#, "2025-01-21T00:00:00.5"),
        cell(r#" table:style-name="date""#, "2025-01-21T12:00:00"),
        cell(r#" table:style-name="date-time""#, "2025-01-21T00:00:00"),
        cell("", "2025-01-21T00:00:00"),
        cell("", "2025-01-21T00:00:00"),
    ]
    .concat();
    let tables = format!(
        r#"<table:table table:name="S"><table:table-column table:number-columns-repeated="5"/><table:table-column table:default-cell-style-name="date"/><table:table-row>{cells}</table:table-row></table:table>"#
    );
    let mut reader = reader(&automatic, &tables, 0);
    let date = Date::new(2025, 1, 21).unwrap();
    let at = |h, us| Value::DateTime(DateTime::new(date, h, 0, 0, us).unwrap());
    let rows = rows(&mut reader).unwrap();
    let (_, values) = values(&rows[0]);
    assert_eq!(
        values,
        [
            (0, Value::Date(date)),
            (1, at(0, 500_000)),
            (2, at(12, 0)),
            (3, at(0, 0)),
            (4, at(0, 0)),
            (5, Value::Date(date)),
        ]
    );
}

// Spec §9.3 (user decisions in #792 10.2c): Excel writes a negative Duration
// as a `float` in days, so a negative Number with the Number Format of a
// time is a Duration, elapsed or not, with the style of its column too; a
// positive one, one with another Number Format or without a Style, and one
// past the microseconds of an `i64` stay Numbers.
#[test]
fn negative_numbers_with_a_time_format_are_durations() {
    let number = r#"xmlns:number="urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0""#;
    let automatic = format!(
        r#"<number:time-style {number} style:name="T"><number:hours/><number:text>:</number:text><number:minutes number:style="long"/></number:time-style><number:time-style {number} style:name="E" number:truncate-on-overflow="false"><number:hours/></number:time-style><number:date-style {number} style:name="D"><number:day/></number:date-style><style:style style:name="time" style:family="table-cell" style:data-style-name="T"/><style:style style:name="elapsed" style:family="table-cell" style:data-style-name="E"/><style:style style:name="date" style:family="table-cell" style:data-style-name="D"/>"#
    );
    let cell = |style: &str, value: &str| {
        format!(r#"<table:table-cell{style} office:value-type="float" office:value="{value}"/>"#)
    };
    let cells = [
        cell(r#" table:style-name="time""#, "-0.041666666666666664"),
        cell(r#" table:style-name="elapsed""#, "-1.5"),
        cell(r#" table:style-name="elapsed""#, "1.5"),
        cell(r#" table:style-name="elapsed""#, "0"),
        cell(r#" table:style-name="elapsed""#, "-200000000"),
        cell(r#" table:style-name="date""#, "-1.5"),
        cell("", "-1.5"),
        cell("", "-1.5"),
    ]
    .concat();
    let tables = format!(
        r#"<table:table table:name="S"><table:table-column table:number-columns-repeated="7"/><table:table-column table:default-cell-style-name="time"/><table:table-row>{cells}</table:table-row></table:table>"#
    );
    let mut reader = reader(&automatic, &tables, 0);
    let hours = |n: i64| Value::Duration(Duration::from_micros(n * 3_600_000_000));
    let rows = rows(&mut reader).unwrap();
    let (_, values) = values(&rows[0]);
    assert_eq!(
        values,
        [
            (0, hours(-1)),
            (1, hours(-36)),
            (2, Value::Number(1.5)),
            (3, Value::Number(0.0)),
            (4, Value::Number(-200_000_000.0)),
            (5, Value::Number(-1.5)),
            (6, Value::Number(-1.5)),
            (7, hours(-36)),
        ]
    );
}

// ODF 1.4 Part 3 §19.386 office:time-value; spec §9.3 (Q8): an ISO 8601
// duration `[-]PnDTnHnMnS` is a Duration, with the fraction of a second cut
// at the microsecond; years, months and a Duration past the i64 of
// microseconds are broken.
#[test]
fn times_are_durations() {
    let time = |value: &str| {
        cell_value(&format!(
            r#"office:value-type="time" office:time-value="{value}""#
        ))
    };
    let micros = |n: i64| Ok(format!("{:?}", Value::Duration(Duration::from_micros(n))));
    let hour = 3_600_000_000_i64;
    assert_eq!(time("PT1H1M1S"), micros(hour + 61_000_000));
    assert_eq!(time("PT01H01M01S"), micros(hour + 61_000_000));
    assert_eq!(time("-PT29628H00M00S"), micros(-29_628 * hour));
    assert_eq!(time("PT1088448H00M00S"), micros(1_088_448 * hour));
    assert_eq!(time("P2DT3H"), micros(51 * hour));
    assert_eq!(time("P1D"), micros(24 * hour));
    assert_eq!(time("PT0.1234567S"), micros(123_456));
    assert_eq!(time("PT90M"), micros(90 * 60_000_000));
    assert_eq!(time("PT0S"), micros(0));
    // Spec §9.3 (user decision in 6.25): XML Schema collapses the white
    // space of a duration.
    assert_eq!(time(" PT1H\t"), micros(hour));
    for broken in [
        "P1Y",
        "P1M",
        "P1Y2M3DT4H",
        "PT",
        "P",
        "",
        "PT1H1M1",
        "PT1.5H",
        "PT1S1M",
        "T1H",
        "+PT1H",
        "PT-1H",
        "PT9223372036855S",
        "P99999999999999999999D",
        "12:00:00",
    ] {
        assert_eq!(
            time(broken),
            Err(cellstream::ErrorKind::Corrupt),
            "{broken}"
        );
    }
    let missing = cell_value(r#"office:value-type="time""#);
    assert_eq!(missing, Err(cellstream::ErrorKind::Corrupt));
}

/// The Value of the Cell with the attributes `attributes` and the paragraph
/// `shown`, as its Debug text.
fn error_cell(attributes: &str, shown: &str) -> String {
    let row = format!(
        "<table:table-row><table:table-cell {attributes}><text:p>{shown}</text:p></table:table-cell></table:table-row>"
    );
    let rows = read_rows(&row).unwrap();
    format!("{:?}", rows[0].get(0).unwrap().value())
}

// ODF 1.4 Part 3 §19.389 office:value-type "error"; spec §9.3 (Q8, Q23):
// the error type of ODF 1.4 and the calcext:value-type of LibreOffice are
// Error Values; the code comes from office:string-value, otherwise from the
// text of the Cell, and an unknown one is Other.
#[test]
fn error_cells_are_error_values() {
    let error = |value: ErrorValue| format!("{:?}", Value::Error(value));
    let calcext = r#"xmlns:calcext="urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0" office:value-type="string" calcext:value-type="error""#;
    // Excel: the code in office:string-value, the localized text shown.
    let excel = r##"office:value-type="error" office:string-value="#N/A""##;
    assert_eq!(error_cell(excel, "#N/D"), error(ErrorValue::Na));
    let excel = r##"office:value-type="error" office:string-value="#DIV/0!""##;
    assert_eq!(error_cell(excel, "#DIV/0!"), error(ErrorValue::Div0));
    // LibreOffice: an empty office:string-value and the code shown.
    let libreoffice = format!(r#"{calcext} office:string-value="""#);
    assert_eq!(error_cell(&libreoffice, "#NULL!"), error(ErrorValue::Null));
    assert_eq!(
        error_cell(&libreoffice, "Err:509"),
        error(ErrorValue::Other("Err:509".to_owned()))
    );
    assert_eq!(error_cell(calcext, "#REF!"), error(ErrorValue::Ref));
    let bare = r#"office:value-type="error""#;
    assert_eq!(error_cell(bare, "#NAME?"), error(ErrorValue::Name));
}

// Spec §9.3 (#800): a code of the interface language of LibreOffice is its
// Error Value, and only where the Cell is an error. The file is LibreOffice
// 26.8.3.1 in German converting one constant per row.
#[test]
fn the_localized_error_codes_of_libreoffice_read() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/files/libreoffice/written/localized-errors-de.ods"
    );
    let file = std::io::Cursor::new(std::fs::read(path).unwrap());
    let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let rows = self::rows(&mut reader).unwrap();
    let expected = [
        ErrorValue::Num, // =10^1000, shown #ZAHL!
        ErrorValue::Num,
        ErrorValue::Null,
        ErrorValue::Na,  // #NV
        ErrorValue::Ref, // #BEZUG!
        ErrorValue::Name,
        ErrorValue::Value, // #WERT!
        ErrorValue::Div0,
        ErrorValue::Spill, // #ÜBERLAUF!
    ];
    for (row, expected) in rows.iter().zip(&expected) {
        let cell = row.get(0).unwrap();
        assert_eq!(cell.value(), Value::Error(expected.clone()));
        // The constants have no Formula, as those of Excel.
        assert_eq!(cell.formula().is_some(), row.index() == 0);
    }

    let error = |value: ErrorValue| format!("{:?}", Value::Error(value));
    let calcext = r#"xmlns:calcext="urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0" office:value-type="string" calcext:value-type="error" office:string-value="""#;
    for (shown, value) in [
        ("#VALORE!", ErrorValue::Value),
        ("#RÉF\u{a0}!", ErrorValue::Ref),
        ("#NOM ?", ErrorValue::Name),
        ("#¡DIV/0!", ErrorValue::Div0),
        ("#ЧИСЛО!", ErrorValue::Num),
        ("#BOŞ!", ErrorValue::Null),
    ] {
        assert_eq!(error_cell(calcext, shown), error(value), "{shown}");
    }
    // The errors of LibreOffice alone are localized and stay as written.
    assert_eq!(
        error_cell(calcext, "Fehler:509"),
        error(ErrorValue::Other("Fehler:509".to_owned()))
    );
    assert_eq!(
        error_cell(r#"office:value-type="string""#, "#WERT!"),
        format!("{:?}", Value::String("#WERT!"))
    );
}

// Spec §9.3 (user decision in #792 10.2f): a Formula that is only the
// constant of the Error Value of its Cell is that constant.
#[test]
fn a_formula_of_its_own_error_code_is_a_constant() {
    let formula = |formula: &str, code: &str| {
        let row = format!(
            "<table:table-row><table:table-cell table:formula=\"{formula}\" office:value-type=\"error\" office:string-value=\"{code}\"/></table:table-row>"
        );
        let rows = read_rows(&row).unwrap();
        let cell = rows[0].get(0).unwrap();
        cell.formula().map(String::from)
    };
    assert_eq!(formula("of:=#N/A", "#N/A"), None);
    assert_eq!(formula("of:==#DIV/0!", "#DIV/0!"), None);
    // Excel saves a `#REF!` constant as a reference.
    assert_eq!(formula("of:=[.#REF!]", "#REF!"), None);
    assert_eq!(formula("of:=NA()", "#N/A").as_deref(), Some("=NA()"));
    assert_eq!(formula("of:=(#N/A)", "#N/A").as_deref(), Some("=(#N/A)"));
    assert_eq!(formula("of:=#N/A", "#REF!").as_deref(), Some("=#N/A"));
}

// Spec §9.3: every row of every Sheet of the ods of Excel and LibreOffice
// reads, and so do their Formulas.
#[test]
fn the_rows_of_excel_and_libreoffice_read() {
    let files = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files");
    let mut cells = 0_usize;
    let mut formulas = 0_usize;
    let mut untranslated = Vec::new();
    for folder in ["excel", "libreoffice"] {
        for entry in std::fs::read_dir(format!("{files}/{folder}")).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "ods") {
                continue;
            }
            let file = std::fs::File::open(&path).unwrap();
            let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
            for index in 0..reader.sheets().unwrap().len() {
                reader.select_sheet(index).unwrap();
                loop {
                    match reader.next_row() {
                        Ok(Some(row)) => {
                            cells += row.cells().count();
                            for (column, cell) in row.cells().filter(|(_, cell)| cell.has_formula())
                            {
                                formulas += 1;
                                let name = path.file_name().unwrap().to_string_lossy();
                                // The immediate calls are pinned one by one
                                // (`reader.rs`, the `ods_oracle` snapshots).
                                if cell.formula().is_none() && !name.starts_with("immediate-calls")
                                {
                                    untranslated
                                        .push(format!("{folder}/{name} {} {column}", row.index()));
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(error) => panic!("{}: {error}", path.display()),
                    }
                }
            }
        }
    }
    assert!(cells > 10_000, "{cells}");
    // Spec §9.3: every Formula translates but the one past the 64 levels of
    // the parser (§5.2), the immediate call `LAMBDA(x,x+1)(1)` and the
    // references to another Workbook (#174).
    assert!(formulas > 1_000, "{formulas}");
    untranslated.sort();
    assert_eq!(
        untranslated,
        [
            "excel/external-links-resaved.ods 0 0",
            "excel/external-links-resaved.ods 0 1",
            "excel/external-links-resaved.ods 0 2",
            "libreoffice/excel-13-formula-65-levels.ods 0 1",
            "libreoffice/external-links-cache.ods 0 0",
            "libreoffice/external-links-cache.ods 0 1",
            "libreoffice/external-links-cache.ods 0 2",
            "libreoffice/external-links-resaved.ods 0 0",
            "libreoffice/external-links-resaved.ods 0 1",
            "libreoffice/external-links-resaved.ods 0 2",
            "libreoffice/external-links.ods 0 0",
            "libreoffice/external-links.ods 0 1",
            "libreoffice/external-links.ods 0 2",
            "libreoffice/ods-formulas.ods 49 2",
            // The immediate calls that LibreOffice writes.
            "libreoffice/optional-parameters-written.ods 0 2",
            "libreoffice/optional-parameters-written.ods 1 2",
            "libreoffice/optional-parameters-written.ods 2 2",
            "libreoffice/optional-parameters-written.ods 5 2",
            "libreoffice/optional-parameters.ods 0 2",
            "libreoffice/optional-parameters.ods 1 2",
            "libreoffice/optional-parameters.ods 2 2",
            "libreoffice/optional-parameters.ods 5 2",
        ]
    );
}

// ODF 1.4 Part 3 §19.389, Table 14; spec §9.3 (user decision in 6.12): a
// void Cell is Empty even with text, and a value type outside the table is
// broken.
#[test]
fn void_cells_are_empty_and_unknown_types_corrupt() {
    let row = r#"<table:table-row><table:table-cell office:value-type="void"><text:p>shown</text:p></table:table-cell><table:table-cell office:value-type="float" office:value="1"/></table:table-row>"#;
    let rows = read_rows(row).unwrap();
    assert_eq!(
        rows.iter().map(values).collect::<Vec<_>>(),
        [(0, vec![(1, Value::Number(1.0))])]
    );
    let unknown = cell_value(r#"office:value-type="xyz""#);
    assert_eq!(unknown, Err(cellstream::ErrorKind::Corrupt));
}

// ODF 1.4 Part 3 §19.619 table:default-cell-style-name; spec §9.3 (user
// decision in 6.11): a Cell without table:style-name has the default cell
// style of its row, otherwise of its column, otherwise the default; an
// empty Cell is present when that style differs from the default (§9.0).
#[test]
fn cells_without_a_style_take_the_one_of_their_row_or_column() {
    let styles = r#"<style:style style:name="ce1" style:family="table-cell"><style:text-properties fo:font-weight="bold"/></style:style><style:style style:name="ce2" style:family="table-cell"><style:text-properties fo:font-style="italic"/></style:style><style:style style:name="ce0" style:family="table-cell"/>"#;
    let columns = r#"<table:table-column table:default-cell-style-name="ce1"/><table:table-columns><table:table-column table:number-columns-repeated="2"/></table:table-columns><table:table-column table:default-cell-style-name="ce2" table:number-columns-repeated="3"/>"#;
    let rows = format!(
        r#"<table:table-row>{}{}<table:table-cell/>{}<table:table-cell/><table:table-cell table:number-columns-repeated="5"/></table:table-row><table:table-row>{}</table:table-row><table:table-row table:default-cell-style-name="ce2">{}<table:table-cell table:style-name="ce1"/>{}</table:table-row>"#,
        number(1, ""),
        number(2, ""),
        number(3, r#"table:style-name="ce0""#),
        number(5, r#"table:number-columns-repeated="6""#),
        number(7, ""),
        number(8, r#"table:style-name="Missing""#),
    );
    let mut reader = reader(styles, &table("S", &format!("{columns}{rows}")), 0);
    let rows = self::rows(&mut reader).unwrap();
    // Each Cell as its column, whether it is Empty, and its style: B for
    // bold, I for italic, - for the default.
    let shape: Vec<Vec<(u16, bool, char)>> = rows
        .iter()
        .map(|row| {
            row.cells()
                .map(|(column, cell)| {
                    let font = &reader.style(cell.style()).unwrap().font;
                    let style = match (font.bold, font.italic) {
                        (Some(true), _) => 'B',
                        (_, Some(true)) => 'I',
                        _ => '-',
                    };
                    (column, cell.value() == Value::Empty, style)
                })
                .collect()
        })
        .collect();
    assert_eq!(
        shape,
        [
            vec![
                (0, false, 'B'),
                (1, false, '-'),
                (3, false, '-'),
                (4, true, 'I')
            ],
            vec![
                (0, false, 'B'),
                (1, false, '-'),
                (2, false, '-'),
                (3, false, 'I'),
                (4, false, 'I'),
                (5, false, 'I'),
            ],
            vec![(0, false, 'I'), (1, true, 'B'), (2, false, '-')],
        ]
    );
}

/// Each Cell of `rows` as its row, column, whether it has a Formula and the
/// Formula.
fn formulas(rows: &[Row]) -> Vec<(u32, u16, bool, Option<String>)> {
    rows.iter()
        .flat_map(|row| {
            row.cells().map(|(column, cell)| {
                let formula = cell.formula().map(str::to_owned);
                (row.index(), column, cell.has_formula(), formula)
            })
        })
        .collect()
}

// ODF 1.4 Part 3 §19.646 table:formula; spec §9.3 (Q20), §5.2: an `of:`
// Formula reads in Canonical Formula Syntax, and a Cell with a Formula is
// present even when its Cached Result is Empty (§9.0).
#[test]
fn of_formulas_read_in_canonical_syntax() {
    let row = r#"<table:table-row><table:table-cell table:formula="of:=SUM([.B1:.C1];1)" office:value-type="float" office:value="3"/><table:table-cell table:formula="of:=[.A1]&amp;&quot;x&quot;"/></table:table-row>"#;
    let rows = read_rows(row).unwrap();
    assert_eq!(
        formulas(&rows),
        [
            (0, 0, true, Some("=SUM(B1:C1,1)".to_owned())),
            (0, 1, true, Some("=A1&\"x\"".to_owned())),
        ]
    );
    assert_eq!(
        rows[0].cells().next().unwrap().1.value(),
        Value::Number(3.0)
    );
}

// ODF 1.4 Part 3 §19.646: the namespace bound to the prefix, not the prefix,
// says the syntax, and without a prefix it is OpenFormula. Spec §9.3 (user
// decisions in 6.13): the prefix is resolved by URI; another namespace, an
// undeclared prefix and `msoxl:`, whose URI no public source gives, keep the
// Formula without its text.
#[test]
fn the_namespace_of_the_prefix_says_the_syntax() {
    let cell = |attributes: &str| format!("<table:table-cell {attributes}/>");
    let row = [
        cell(r#"table:formula="=[.B1]*2""#),
        cell(r#"xmlns:f="urn:oasis:names:tc:opendocument:xmlns:of:1.2" table:formula="f:=[.B1]*3""#),
        cell(r#"xmlns:of="urn:example:other" table:formula="of:=[.B1]*4""#),
        cell(r#"table:formula="oooc:=[.B1]*5""#),
        cell(r#"xmlns:msoxl="http://schemas.microsoft.com/office/excel/formula" table:formula="msoxl:=B1*6""#),
    ]
    .concat();
    let rows = read_rows(&format!("<table:table-row>{row}</table:table-row>")).unwrap();
    assert_eq!(
        formulas(&rows),
        [
            (0, 0, true, Some("=B1*2".to_owned())),
            (0, 1, true, Some("=B1*3".to_owned())),
            (0, 2, true, None),
            (0, 3, true, None),
            (0, 4, true, None),
        ]
    );
}

// Spec §9.3, §5.2: the Cells of a matrix read as `t="array"` of xlsx, the
// Formula only in the anchor, which has number-matrix-columns-spanned and
// -rows-spanned (§19.683, §19.684); LibreOffice wrote the fixture.
#[test]
fn the_formula_of_a_matrix_is_only_in_its_anchor() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/files/libreoffice/array-formulas.ods"
    );
    let file = std::fs::File::open(path).unwrap();
    let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let mut rows = Vec::new();
    while let Some(row) = reader.next_row().unwrap() {
        rows.push(row.to_row());
    }
    // The matrix =A1:B3*2 fills K1:L3.
    let matrix: Vec<_> = formulas(&rows)
        .into_iter()
        .filter(|&(row, column, ..)| row < 3 && (10..=11).contains(&column))
        .collect();
    assert_eq!(
        matrix,
        [
            (0, 10, true, Some("=A1:B3*2".to_owned())),
            (0, 11, false, None),
            (1, 10, false, None),
            (1, 11, false, None),
            (2, 10, false, None),
            (2, 11, false, None),
        ]
    );
}

/// A column style named `name` of width `width`, for `office:styles` or
/// `office:automatic-styles`.
fn column_style(name: &str, width: &str) -> String {
    format!(
        r#"<style:style style:name="{name}" style:family="table-column"><style:table-column-properties style:column-width="{width}"/></style:style>"#
    )
}

/// The widths in pixels of the columns `columns` of the first Sheet of
/// the package `file`, right after `select_sheet`.
fn widths_of(file: Cursor<Vec<u8>>, columns: &[u16]) -> cellstream::Result<Vec<Option<u16>>> {
    let mut reader = ods::Reader::open(file, ReadOptions::default())?;
    reader.select_sheet(0)?;
    let widths = reader.column_widths()?;
    Ok(columns
        .iter()
        .map(|&column| widths.get_pixels(column))
        .collect())
}

// Spec §9.3 (Q11): each `table:table-column` (ODF 1.4 Part 3 §9.1.6) with a
// style that has `style:column-width` (§20.254) gives its width, in pixels
// at 96 DPI rounded to the pixel, for all the columns it repeats up to the
// end of the grid; `table:visibility="collapse"` (§19.754) is 0; a column
// without a width, or with a style that does not exist, has none.
#[test]
fn column_widths_come_from_the_styles_of_the_columns() {
    let styles = [
        ("co1", "1in"),
        ("co2", "1.69333333333333cm"),
        ("co3", "72pt"),
        ("co4", "25.4mm"),
        ("co5", "6pc"),
        ("co6", "100px"),
        ("co7", "0.6075in"),
    ]
    .map(|(name, width)| column_style(name, width))
    .concat()
        + r#"<style:style style:name="co8" style:family="table-column"><style:table-column-properties fo:break-before="auto"/></style:style>"#;
    let column = |style: &str, more: &str| {
        format!(r#"<table:table-column table:style-name="{style}" {more}/>"#)
    };
    let columns = [
        column("co1", r#"table:number-columns-repeated="2""#),
        "<table:table-column/>".to_owned(),
        column("co2", ""),
        column("co3", r#"table:visibility="collapse""#),
        column("co4", ""),
        column("co5", r#"table:visibility="filter""#),
        column("co6", ""),
        column("co7", ""),
        column("co8", ""),
        column("nope", ""),
        column("co1", r#"table:number-columns-repeated="20000""#),
    ]
    .concat();
    let rows = format!("<table:table-row>{}</table:table-row>", number(1, ""));
    let file = package(&styles, &table("A", &format!("{columns}{rows}")));
    assert_eq!(
        widths_of(file, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 16_383]).unwrap(),
        [
            Some(96),
            Some(96),
            None,
            Some(64),
            Some(0),
            Some(96),
            Some(0),
            Some(100),
            Some(58),
            None,
            None,
            Some(96),
            Some(96),
        ]
    );
}

// Spec §9.0: a repetition is a positiveInteger with no upper bound; the
// widths stop at the end of the grid even for the largest u64.
#[test]
fn the_largest_column_repetition_stops_at_the_grid() {
    let columns = format!(
        r#"<table:table-column table:style-name="co1"/><table:table-column table:style-name="co1" table:number-columns-repeated="{}"/>"#,
        u64::MAX
    );
    let rows = format!("<table:table-row>{}</table:table-row>", number(1, ""));
    let file = package(
        &column_style("co1", "1in"),
        &table("A", &format!("{columns}{rows}")),
    );
    assert_eq!(
        widths_of(file, &[0, 1, 16_383]).unwrap(),
        [Some(96), Some(96), Some(96)]
    );
}

// Spec §9.3 (user decision in 6.14): the column styles follow the rules of
// the cell styles: the common ones of `styles.xml` with their parents, the
// chain stopping at a parent that does not exist or already met; an
// automatic style has a common parent, and wins over a common style with
// its name.
#[test]
fn column_styles_inherit_their_width() {
    let style = |name: &str, parent: &str, properties: &str| {
        format!(
            r#"<style:style style:name="{name}" style:family="table-column" style:parent-style-name="{parent}">{properties}</style:style>"#
        )
    };
    let wide = r#"<style:table-column-properties style:column-width="1in"/>"#;
    let common = [
        style("base", "", wide),
        style("child", "base", ""),
        style("grandchild", "child", ""),
        style("orphan", "missing", ""),
        style("a", "b", ""),
        style("b", "a", ""),
        style("shadowed", "", wide),
    ]
    .concat();
    let part = format!(
        r#"<office:document-styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0"><office:styles><style:default-style style:family="table-column"><style:table-column-properties style:column-width="2in"/></style:default-style>{common}</office:styles></office:document-styles>"#
    );
    let automatic = [
        style("auto", "grandchild", ""),
        style("shadowed", "", ""),
        column_style("own", "50px").replace(
            "table-column\"",
            "table-column\" style:parent-style-name=\"base\"",
        ),
    ]
    .concat();
    let names = [
        "base",
        "child",
        "grandchild",
        "orphan",
        "a",
        "auto",
        "shadowed",
        "own",
    ];
    let columns = names
        .map(|name| format!(r#"<table:table-column table:style-name="{name}"/>"#))
        .concat();
    let file = package_with(&automatic, &table("A", &columns), &[("styles.xml", &part)]);
    assert_eq!(
        widths_of(file, &[0, 1, 2, 3, 4, 5, 6, 7]).unwrap(),
        [
            Some(96),
            Some(96),
            Some(96),
            None,
            None,
            Some(96),
            None,
            Some(50),
        ]
    );
}

// Spec §9.3 (user decision in 6.14): a column width that cannot be read is
// Corrupt from select_sheet, for a column that uses it; spec §5.4: a
// column after the rows is Corrupt from next_row, and the widths need a
// Sheet.
#[test]
fn column_widths_that_cannot_be_read_are_corrupt() {
    let styles = column_style("bad", "1em") + &column_style("good", "1in");
    let column = |style: &str| format!(r#"<table:table-column table:style-name="{style}"/>"#);
    let row = "<table:table-row><table:table-cell/></table:table-row>";
    let file = package(&styles, &table("A", &format!("{}{row}", column("good"))));
    assert_eq!(widths_of(file, &[0]).unwrap(), [Some(96)]);
    let file = package(&styles, &table("A", &format!("{}{row}", column("bad"))));
    let error = widths_of(file, &[0]).unwrap_err();
    assert_eq!(error.kind(), cellstream::ErrorKind::Corrupt);
    assert_eq!(error.location().sheet(), Some("A"));
    assert!(error.to_string().contains("\"1em\""), "{error}");

    let file = package(&styles, &table("A", &format!("{row}{}", column("good"))));
    let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
    assert_eq!(
        reader.column_widths().unwrap_err().kind(),
        cellstream::ErrorKind::Usage
    );
    reader.select_sheet(0).unwrap();
    assert_eq!(reader.column_widths().unwrap().iter().count(), 0);
    let error = rows(&mut reader).unwrap_err();
    assert_eq!(error.kind(), cellstream::ErrorKind::Corrupt);
}

// Spec §5.4, §9.3: the widths of A–J of the fixture `column-widths-*`, in
// pixels as Excel shows them (tests/files/excel/README.md), from the ods of
// Excel; LibreOffice converts them to other lengths when it opens the xlsx
// (`0.1319in` for 12 px), read as written.
#[test]
fn the_column_widths_of_excel_and_libreoffice_read() {
    for (folder, expected) in [
        ("excel", [0, 6, 12, 19, 64, 75, 114, 355, 705, 1790]),
        ("libreoffice", [0, 6, 13, 20, 64, 79, 121, 375, 745, 1790]),
    ] {
        let path = format!(
            "{}/tests/files/{folder}/column-widths-calibri11.ods",
            env!("CARGO_MANIFEST_DIR")
        );
        let file = std::fs::File::open(path).unwrap();
        let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        let widths = reader.column_widths().unwrap();
        let pixels: Vec<_> = (0..10).map(|column| widths.get_pixels(column)).collect();
        assert_eq!(pixels, expected.map(Some), "{folder}");
    }
}

/// The merged ranges of the Sheet `rows`, after its rows.
fn merges_of(rows: &str) -> cellstream::Result<Vec<CellRange>> {
    let mut reader = reader("", &table("A", rows), 0);
    self::rows(&mut reader)?;
    Ok(reader.merged_ranges()?.to_vec())
}

// Spec §9.3 (Q10): the merged ranges come from `table:number-columns-spanned`
// (ODF 1.4 Part 3 §19.680) and `table:number-rows-spanned` (§19.682) while
// the rows are read, also on Cells that are not present; a 1×1 span goes;
// a repeated Cell or row gives a range per repetition (user decision in
// 6.14). Spec §5.5: merged_ranges() comes after the last row.
#[test]
fn merged_ranges_are_collected_with_the_rows() {
    let rows = r#"<table:table-row>
        <table:table-cell office:value-type="string" table:number-columns-spanned="3"><text:p>a</text:p></table:table-cell>
        <table:covered-table-cell table:number-columns-repeated="2"/>
        <table:table-cell table:number-columns-spanned="1" table:number-rows-spanned="1"/>
        <table:table-cell table:number-rows-spanned="2"/>
      </table:table-row>
      <table:table-row table:number-rows-repeated="2"><table:table-cell table:number-columns-spanned="2"/></table:table-row>
      <table:table-row><table:table-cell table:number-columns-repeated="2" table:number-rows-spanned="2"/></table:table-row>"#;
    let mut reader = reader("", &table("A", rows), 0);
    assert_eq!(
        reader.merged_ranges().unwrap_err().kind(),
        cellstream::ErrorKind::Usage
    );
    self::rows(&mut reader).unwrap();
    let expected = [
        range(0, 0, 0, 2),
        range(0, 4, 1, 4),
        range(1, 0, 1, 1),
        range(2, 0, 2, 1),
        range(3, 0, 4, 0),
        range(3, 1, 4, 1),
    ];
    assert_eq!(reader.merged_ranges().unwrap(), expected);
    assert_eq!(reader.merged_ranges().unwrap(), expected);
}

// Spec §9.0: the cost follows the output and the size of the file, never a
// repetition: a huge repeated row without spans gives no merged range at
// once.
#[test]
fn a_huge_repeated_row_without_spans_is_read_at_once() {
    let rows = format!(
        r#"<table:table-row>{}</table:table-row><table:table-row table:number-rows-repeated="1000000000000"><table:table-cell/></table:table-row>"#,
        number(1, "")
    );
    assert_eq!(merges_of(&rows).unwrap(), []);
}

// Spec §9.3 (Q10): a span past the grid is Corrupt, also from a repetition
// of its row or Cell (user decision in 6.14); a span that is not a positive
// integer is Corrupt like a repetition; two overlapping spans are reported
// as written.
#[test]
fn spans_past_the_grid_or_unreadable_are_corrupt() {
    let row = |attributes: &str, cell: &str| {
        format!("<table:table-row {attributes}><table:table-cell {cell}/></table:table-row>")
    };
    let corrupt = [
        empty_rows(1_048_575) + &row("", r#"table:number-rows-spanned="2""#),
        row(
            "",
            r#"table:number-columns-repeated="16383"/><table:table-cell table:number-columns-spanned="2""#,
        ),
        row(
            "",
            r#"table:number-columns-repeated="16383" table:number-columns-spanned="3""#,
        ),
        format!(
            "{}{}",
            empty_rows(1_048_574),
            row(
                r#"table:number-rows-repeated="3""#,
                r#"table:number-columns-spanned="2""#
            )
        ),
        row("", r#"table:number-columns-spanned="0""#),
        row("", r#"table:number-rows-spanned="x""#),
    ];
    for (rows, why) in corrupt.iter().zip([
        "merged range is past the grid",
        "merged range is past the grid",
        "merged range is past the grid",
        "merged range is past the grid",
        "number-columns-spanned \"0\"",
        "number-rows-spanned \"x\"",
    ]) {
        let error = merges_of(rows).unwrap_err();
        assert_eq!(error.kind(), cellstream::ErrorKind::Corrupt, "{error}");
        assert!(error.to_string().contains(why), "{error}");
    }
    let overlapping = row("", r#"table:number-columns-spanned="2""#).replace(
        "</table:table-row>",
        r#"<table:table-cell table:number-rows-spanned="2"/></table:table-row>"#,
    );
    assert_eq!(
        merges_of(&overlapping).unwrap(),
        [range(0, 0, 0, 1), range(0, 1, 1, 1)]
    );
}

// Spec §9.3 (Q10): the merged ranges of the fixture `merged`, saved as ods
// by Excel and converted by LibreOffice: A1:C1, A3:A6, C3:E5, A10:Z2000, as
// in `merged.xlsx`.
#[test]
fn the_merged_ranges_of_excel_and_libreoffice_read() {
    for folder in ["excel", "libreoffice"] {
        let path = format!(
            "{}/tests/files/{folder}/merged.ods",
            env!("CARGO_MANIFEST_DIR")
        );
        let file = std::fs::File::open(path).unwrap();
        let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
        reader.select_sheet(0).unwrap();
        while reader.next_row().unwrap().is_some() {}
        assert_eq!(
            reader.merged_ranges().unwrap(),
            [
                range(0, 0, 0, 2),
                range(2, 0, 5, 0),
                range(2, 2, 4, 4),
                range(9, 0, 1999, 25),
            ],
            "{folder}"
        );
    }
}

/// The Document Properties of a package whose `meta.xml` has `meta` in
/// `office:meta`.
fn properties(meta: &str) -> cellstream::Result<DocumentProperties> {
    let part = format!(
        r#"<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:meta="urn:oasis:names:tc:opendocument:xmlns:meta:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><office:meta>{meta}</office:meta></office:document-meta>"#
    );
    let file = package_with("", &table("A", ""), &[("meta.xml", &part)]);
    ods::Reader::open(file, ReadOptions::default())?.properties()
}

// Spec §5.6: the eight properties come from `meta.xml`, the author from
// `meta:initial-creator` and the last author from `dc:creator`; the
// keywords join with ", " after trimming each, and the empty ones go (user
// decision in 6.14); dates without a time zone are UTC, with one converted.
#[test]
fn properties_come_from_meta_xml() {
    let read = properties(
        "<meta:generator>x</meta:generator><dc:title>Titolo</dc:title>\
         <dc:subject>Oggetto</dc:subject><meta:initial-creator>Anna</meta:initial-creator>\
         <meta:keyword>uno</meta:keyword><meta:keyword> due </meta:keyword>\
         <meta:keyword> </meta:keyword><meta:keyword> tre</meta:keyword>\
         <dc:description>Su\ndue righe</dc:description><dc:creator>Bruno</dc:creator>\
         <meta:creation-date>2026-11-18T20:51:06</meta:creation-date>\
         <dc:date>2026-11-18T22:51:06.5+02:00</dc:date>",
    )
    .unwrap();
    let mut expected = DocumentProperties::default();
    expected.title = Some("Titolo".to_owned());
    expected.subject = Some("Oggetto".to_owned());
    expected.author = Some("Anna".to_owned());
    expected.keywords = Some("uno, due, tre".to_owned());
    expected.description = Some("Su\ndue righe".to_owned());
    expected.last_modified_by = Some("Bruno".to_owned());
    expected.created = Some(Timestamp::from_unix_seconds(1_795_035_066));
    expected.modified = Some(Timestamp::from_unix_seconds(1_795_035_066));
    assert_eq!(read, expected);
}

// Spec §5.6, as in xlsx (user decision in 6.14): of a repeated property
// the first counts, an empty one is the empty string (a date `None`), the
// text of its children joins its own; empty keywords alone give the empty
// string; a date that cannot be read is `None`.
#[test]
fn properties_read_like_the_ones_of_xlsx() {
    let read = properties(
        "<dc:title>Primo</dc:title><dc:title>Secondo</dc:title><dc:subject/>\
         <dc:description>a<text:span xmlns:text=\"t\">b</text:span>c</dc:description>\
         <meta:keyword> </meta:keyword><meta:creation-date/><dc:date>ieri</dc:date>",
    )
    .unwrap();
    let mut expected = DocumentProperties::default();
    expected.title = Some("Primo".to_owned());
    expected.subject = Some(String::new());
    expected.description = Some("abc".to_owned());
    expected.keywords = Some(String::new());
    assert_eq!(read, expected);
}

// Spec §5.6: without `meta.xml` every property is `None`; a broken part is
// Corrupt only from properties(), and the Reader goes on.
#[test]
fn a_missing_meta_xml_is_empty_and_a_broken_one_corrupt() {
    let file = package("", &table("A", ""));
    let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
    assert_eq!(reader.properties().unwrap(), DocumentProperties::default());
    for broken in ["<office:document-meta", "<other/>"] {
        let file = package_with("", &table("A", ""), &[("meta.xml", broken)]);
        let mut reader = ods::Reader::open(file, ReadOptions::default()).unwrap();
        let error = reader.properties().unwrap_err();
        assert_eq!(error.kind(), cellstream::ErrorKind::Corrupt, "{broken}");
        assert_eq!(error.location().part(), Some("meta.xml"), "{broken}");
        reader.select_sheet(0).unwrap();
    }
}

// ODF 1.4 Part 3 §3.3: the properties are the children of office:meta; one
// in another element of office:document-meta is skipped.
#[test]
fn only_the_properties_in_office_meta_read() {
    let part = r#"<office:document-meta xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><office:other><dc:title>No</dc:title></office:other><dc:subject>No</dc:subject><office:meta><office:meta><dc:creator>No</dc:creator></office:meta><dc:title>Yes</dc:title></office:meta></office:document-meta>"#;
    let file = package_with("", &table("A", ""), &[("meta.xml", part)]);
    let read = ods::Reader::open(file, ReadOptions::default())
        .unwrap()
        .properties()
        .unwrap();
    let mut expected = DocumentProperties::default();
    expected.title = Some("Yes".to_owned());
    assert_eq!(read, expected);
}

// Spec §5.6: the properties of the fixtures of Excel and LibreOffice; Excel
// writes the keywords after the first with a space before, and the authors
// empty.
#[test]
fn the_properties_of_excel_and_libreoffice_read() {
    for (folder, author) in [("excel", Some(String::new())), ("libreoffice", None)] {
        let path = format!(
            "{}/tests/files/{folder}/properties.ods",
            env!("CARGO_MANIFEST_DIR")
        );
        let file = std::fs::File::open(path).unwrap();
        let read = ods::Reader::open(file, ReadOptions::default())
            .unwrap()
            .properties()
            .unwrap();
        let mut expected = DocumentProperties::default();
        expected.title = Some("Titolo è € 日本語 😀".to_owned());
        expected.subject = Some("Oggetto àèìòù".to_owned());
        expected.author.clone_from(&author);
        expected.keywords = Some("uno, due, tre".to_owned());
        expected.description = Some("Descrizione su\ndue righe".to_owned());
        expected.last_modified_by = author;
        expected.created = Some(Timestamp::from_unix_seconds(1_795_035_066));
        expected.modified = Some(Timestamp::from_unix_seconds(1_795_035_066));
        // LibreOffice keeps the version of `docProps/app.xml` there.
        if folder == "libreoffice" {
            let version = cellstream::PropertyValue::String("16.0300".to_owned());
            expected.custom = vec![("AppVersion".to_owned(), version)];
        }
        assert_eq!(read, expected, "{folder}");
    }
}
