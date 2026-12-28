//! The Strings and Rich Texts that the Editor writes in the Shared Strings
//! Table of an xlsx (spec §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{Cursor, Read, Write};

use cellstream::{
    CellInput, EditOptions, Editor, ErrorKind, Font, Format, ReadOptions, Reader, RichText,
    SaveOptions, Style, TextRun, Value, WriteOptions, Writer,
};

const TABLE: &str = "xl/sharedStrings.xml";

/// An xlsx of two Sheets: "alpha", "shared" and "solo" on the first, "shared"
/// on the second. The table holds them in this order.
fn strings() -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    writer.start_sheet("One", &[]).unwrap();
    let cells = (0..).zip(["alpha", "shared", "solo"].map(CellInput::new));
    writer.add_row(0, cells, None).unwrap();
    writer.start_sheet("Two", &[]).unwrap();
    writer
        .add_row(0, [(0, CellInput::new("shared"))], None)
        .unwrap();
    writer.finish().unwrap()
}

fn open(file: Vec<u8>) -> Editor<Cursor<Vec<u8>>> {
    Editor::open(Cursor::new(file), EditOptions::default()).unwrap()
}

fn save(editor: Editor<Cursor<Vec<u8>>>) -> Vec<u8> {
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

fn part(file: &[u8], name: &str) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut text = String::new();
    zip.by_name(name)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

/// `file` with the content of the part `name` changed.
fn changed(file: &[u8], name: &str, change: impl Fn(&str) -> String) -> Vec<u8> {
    let mut source = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut target = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for i in 0..source.len() {
        let mut entry = source.by_index(i).unwrap();
        let entry_name = entry.name().unwrap().into_owned();
        let mut data = String::new();
        entry.read_to_string(&mut data).unwrap();
        if entry_name == name {
            data = change(&data);
        }
        target
            .start_file(entry_name, zip::write::SimpleFileOptions::DEFAULT)
            .unwrap();
        target.write_all(data.as_bytes()).unwrap();
    }
    target.finish().unwrap().into_inner()
}

/// The Strings of the first row of the Sheet `sheet`, "" for another Value.
fn first_row(file: &[u8], sheet: usize) -> Vec<String> {
    let mut reader = Reader::open(Cursor::new(file), ReadOptions::default()).unwrap();
    reader.select_sheet(sheet).unwrap();
    let row = reader.next_row().unwrap().unwrap().to_row();
    row.cells()
        .map(|(_, cell)| match cell.value() {
            Value::String(text) => text.to_owned(),
            _ => String::new(),
        })
        .collect()
}

// Spec §9.6: the new Strings go after those of the table, once each; the text
// of a changed Cell that no other Cell uses is emptied where it is (user
// decision, D10).
#[test]
fn new_strings_follow_the_table_and_the_unused_ones_are_emptied() {
    let mut editor = open(strings());
    let odd = " a<b>&_x0041_ ";
    editor.set_cell(0, 0, CellInput::new("new")).unwrap();
    editor.set_cell(0, 1, CellInput::new(1.0)).unwrap();
    editor.set_cell(0, 2, CellInput::new("new")).unwrap();
    editor.set_cell(0, 3, CellInput::new("dropped")).unwrap();
    editor.set_cell(0, 3, CellInput::new(odd)).unwrap();
    let file = save(editor);
    assert_eq!(first_row(&file, 0), ["new", "", "new", odd]);
    assert_eq!(first_row(&file, 1), ["shared"]);
    let table = part(&file, TABLE);
    assert!(
        table.ends_with(
            "<si><t></t></si><si><t>shared</t></si><si><t></t></si><si><t>new</t></si>\
             <si><t xml:space=\"preserve\"> a&lt;b&gt;&amp;_x005F_x0041_ </t></si></sst>"
        ),
        "{table}"
    );
    assert!(table.contains("uniqueCount=\"5\""), "{table}");
    assert!(!table.contains(" count="), "{table}");
}

// Spec §9.6: a String that another Cell still uses stays, and a table that
// nothing changes is copied.
#[test]
fn a_table_that_nothing_changes_is_copied() {
    let file = strings();
    let mut editor = open(file.clone());
    editor.set_cell(0, 1, CellInput::new(1.0)).unwrap();
    let saved = save(editor);
    assert_eq!(part(&saved, TABLE), part(&file, TABLE));
    assert_eq!(first_row(&saved, 1), ["shared"]);
}

// Spec §9.6 (user decision, D10): an emptied Cell leaves nothing of its text in
// the table, neither the runs of a Rich Text nor its phonetic ones; a text that
// another Cell of the same Sheet uses stays.
#[test]
fn an_emptied_cell_leaves_no_text_in_the_table() {
    let file = changed(&strings(), TABLE, |table| {
        table.replace(
            "<si><t>alpha</t></si>",
            "<si><r><t>al</t></r><r><rPr><b/></rPr><t>pha</t></r>\
             <rPh sb=\"0\" eb=\"2\"><t>ruby</t></rPh><phoneticPr fontId=\"0\"/></si>",
        )
    });
    // C1 takes the "shared" of B1 instead of "solo".
    let file = changed(&file, "xl/worksheets/sheet1.xml", |sheet| {
        sheet.replace("<v>2</v>", "<v>1</v>")
    });
    let file = changed(&file, "xl/worksheets/sheet2.xml", |sheet| {
        sheet.replace("<v>1</v>", "<v>2</v>")
    });
    let mut editor = open(file);
    editor.set_cell(0, 0, CellInput::new(Value::Empty)).unwrap();
    editor.set_cell(0, 1, CellInput::new(Value::Empty)).unwrap();
    let saved = save(editor);
    assert_eq!(first_row(&saved, 0), ["shared"]);
    assert_eq!(first_row(&saved, 1), ["solo"]);
    let table = part(&saved, TABLE);
    assert!(
        table.ends_with("<si><t></t></si><si><t>shared</t></si><si><t>solo</t></si></sst>"),
        "{table}"
    );
}

// Spec §9.6: a file without the table takes it, with its relationship and its
// content type.
#[test]
fn a_workbook_without_a_table_takes_one() {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.add_row(0, [(0, CellInput::new(1.0))], None).unwrap();
    let mut editor = open(writer.finish().unwrap());
    editor.set_cell(0, 0, CellInput::new("x")).unwrap();
    editor.set_cell(0, 1, CellInput::new("x")).unwrap();
    let file = save(editor);
    assert_eq!(first_row(&file, 0), ["x", "x"]);
    assert!(part(&file, TABLE).ends_with("uniqueCount=\"1\"><si><t>x</t></si></sst>"));
    let rels = part(&file, "xl/_rels/workbook.xml.rels");
    assert!(rels.contains("relationships/sharedStrings\" Target=\"/xl/sharedStrings.xml\""));
    assert!(part(&file, "[Content_Types].xml").contains(
        "<Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/>"
    ));
}

// Spec §9.6: new entries have the prefix of the table and come before its
// `extLst`; an empty `<si/>` and other attributes stay.
#[test]
fn a_table_with_a_prefix_keeps_it() {
    let table = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <x:sst xmlns:x=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" count=\"4\">\
         <x:si><x:t>alpha</x:t></x:si><x:si><x:t>shared</x:t></x:si>\
         <x:si><x:t>solo</x:t></x:si><x:si/><x:extLst/></x:sst>";
    let file = changed(&strings(), TABLE, |_| table.to_owned());
    let mut editor = open(file);
    editor.set_cell(0, 0, CellInput::new("new")).unwrap();
    let saved = save(editor);
    assert_eq!(first_row(&saved, 0), ["new", "shared", "solo"]);
    assert_eq!(
        part(&saved, TABLE),
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <x:sst xmlns:x=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" uniqueCount=\"5\">\
         <x:si><x:t></x:t></x:si><x:si><x:t>shared</x:t></x:si>\
         <x:si><x:t>solo</x:t></x:si><x:si/><x:si><x:t>new</x:t></x:si><x:extLst/></x:sst>"
    );
}

/// An xlsx with one Cell of a bold Style holding `value`.
fn bold_cell(value: CellInput<'_>) -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    let bold = writer.add_style(bold).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer
        .add_row(0, [(0, value.with_style(bold))], None)
        .unwrap();
    writer.finish().unwrap()
}

// Spec §9.1, §9.6: the runs of a Rich Text take what they do not say from the
// Font of the Style that the Cell keeps, as the Writer does.
#[test]
fn a_rich_text_takes_the_font_of_its_cell() {
    let mut font = Font::default();
    font.italic = Some(true);
    let rich = RichText::new([TextRun::new("a"), TextRun::new("b").with_font(font)]);
    let mut editor = open(bold_cell(CellInput::new(1.0)));
    editor.set_cell(0, 0, CellInput::new(&rich)).unwrap();
    let file = save(editor);
    assert_eq!(
        part(&file, TABLE).split_once("<si>").unwrap().1,
        part(&bold_cell(CellInput::new(&rich)), TABLE)
            .split_once("<si>")
            .unwrap()
            .1
    );
}

// Spec §9.6: what is wrong in the value comes at once; a Cell that points past
// the table would take a new String, so the file is refused.
#[test]
fn strings_that_cannot_be_written_are_refused() {
    let mut editor = open(strings());
    let long = "a".repeat(32_768);
    let mut huge = Font::default();
    huge.size = Some(500.0);
    let rich = RichText::new([TextRun::new("a").with_font(huge)]);
    for cell in [CellInput::new(long.as_str()), CellInput::new(&rich)] {
        let error = editor.set_cell(0, 0, cell).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{error}");
    }

    let file = changed(&strings(), "xl/worksheets/sheet2.xml", |sheet| {
        sheet.replace("<v>1</v>", "<v>3</v>")
    });
    let mut editor = open(file);
    editor.set_cell(0, 0, CellInput::new("new")).unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
    assert_eq!(error.location().sheet(), Some("Two"));
}
