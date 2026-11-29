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
        r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0" xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:xlink="http://www.w3.org/1999/xlink"><office:automatic-styles>{styles}</office:automatic-styles><office:body><office:spreadsheet>{tables}</office:spreadsheet></office:body></office:document-content>"#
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

/// Every row of `rows`, a table without styles.
fn read_rows(rows: &str) -> cellstream::Result<Vec<Row>> {
    let mut reader = reader("", &table("S", rows), 0);
    self::rows(&mut reader)
}

/// A Cell with the Number `n`, with the attributes `more`.
fn number(n: u32, more: &str) -> String {
    format!(r#"<table:table-cell office:value-type="float" office:value="{n}" {more}/>"#)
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
    assert_eq!(reader.style(empty.style()).font.bold, Some(true));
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
