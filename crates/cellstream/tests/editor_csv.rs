//! The Editor of csv (spec §9.6): Cells and rows at the end.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, CellRange, CsvOptions, Date, DocumentProperties, EditOptions, Editor, ErrorKind,
    Format, LineEnding, SaveOptions, SheetOptions, Style, Value,
};

type Csv = Editor<Cursor<Vec<u8>>>;

fn open_with(file: &[u8], csv: CsvOptions) -> Csv {
    let options = EditOptions::default().format(Format::Csv).csv(csv);
    Editor::open(Cursor::new(file.to_vec()), options).unwrap()
}

fn open(file: &[u8]) -> Csv {
    open_with(file, CsvOptions::default())
}

fn saved(editor: Csv) -> Vec<u8> {
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

fn set<'a>(editor: &mut Csv, row: u32, column: u16, value: impl Into<Value<'a>>) {
    editor.set_cell(row, column, CellInput::new(value)).unwrap();
}

fn append<'a, V: Into<Value<'a>>>(editor: &mut Csv, cells: impl IntoIterator<Item = (u16, V)>) {
    let cells = cells.into_iter().map(|(at, v)| (at, CellInput::new(v)));
    editor.append_row(cells).unwrap();
}

/// The saved file after `change`, as text.
#[track_caller]
fn check(file: &str, change: impl FnOnce(&mut Csv), expected: &str) {
    let mut editor = open(file.as_bytes());
    change(&mut editor);
    assert_eq!(String::from_utf8(saved(editor)).unwrap(), expected);
}

// D27: only the changed fields are written again, the others stay byte for
// byte, with their quoting and line ends.
#[test]
fn only_the_changed_fields_are_written_again() {
    let file = "\"a\",b\"x, c \r\n\"1\r\n2\",\"y\"z\n\"k\"\r";
    check(file, |_| {}, file);
    check(
        file,
        |e| set(e, 0, 1, "n,m"),
        "\"a\",\"n,m\", c \r\n\"1\r\n2\",\"y\"z\n\"k\"\r",
    );
    check(
        file,
        |e| {
            set(e, 1, 0, 1.5);
            set(e, 2, 0, true);
        },
        "\"a\",b\"x, c \r\n1.5,\"y\"z\nTRUE\r",
    );
    // The last change of a Cell wins.
    check(
        "a\n",
        |e| {
            set(e, 0, 0, "b");
            set(e, 0, 0, "c");
        },
        "c\n",
    );
}

// D27: Empty empties the field and leaves the delimiters; a Cell that is not
// there is not made (§9.6).
#[test]
fn empty_leaves_the_delimiters() {
    check("a,b,c\r\n", |e| set(e, 0, 1, Value::Empty), "a,,c\r\n");
    check(
        "a\r\n",
        |e| {
            set(e, 0, 3, Value::Empty);
            set(e, 5, 0, "");
        },
        "a\r\n",
    );
}

// D27: a row or a column that is not there is made with empty rows and fields.
#[test]
fn missing_rows_and_columns_are_made() {
    check("a\r\nb\r\n", |e| set(e, 0, 2, "c"), "a,,c\r\nb\r\n");
    check("a\n", |e| set(e, 3, 1, "d"), "a\n\n\n,d\n");
    check("", |e| set(e, 1, 0, "d"), "\r\nd\r\n");
}

// D27: new rows end as the first line of the file, or as `lineEnding` if the
// file has none; the last row gets its line end before them.
#[test]
fn new_rows_take_the_line_end_of_the_first_line() {
    check("a\rb\n", |e| append(e, [(0, "c")]), "a\rb\nc\r");
    check("a\nb", |e| append(e, [(0, "c")]), "a\nb\nc\n");
    check("a\r\nb", |e| append(e, [(0, "c")]), "a\r\nb\r\nc\r\n");
    let mut editor = open_with(b"a", CsvOptions::default().line_ending(LineEnding::Lf));
    append(&mut editor, [(1, "c")]);
    assert_eq!(saved(editor), b"a\n,c\n");
}

// D27: the added rows start after the last one with a field that is not
// empty, once the other changes are made, and fill the empty ones first.
#[test]
fn added_rows_fill_the_empty_ones_first() {
    check(
        "a\r\n,,\r\n\r\n\"\"\r\n",
        |e| {
            append(e, [(0, "b")]);
            append(e, std::iter::empty::<(u16, &str)>());
            append(e, [(1, "c")]);
        },
        "a\r\nb,,\r\n\r\n\"\",c\r\n",
    );
    // A row emptied by a change is filled, one made by a change counts.
    check(
        "a\nb\n",
        |e| {
            append(e, [(0, "c")]);
            set(e, 1, 0, Value::Empty);
        },
        "a\nc\n",
    );
    check(
        "a\n",
        |e| {
            append(e, [(0, "c")]);
            set(e, 2, 0, "b");
        },
        "a\n\nb\nc\n",
    );
    check("", |e| append(e, std::iter::empty::<(u16, &str)>()), "\r\n");
    check("", |e| append(e, [(0, "ID")]), "\"ID\"\r\n");
}

// §9.4: the fields are written as the Writer writes them.
#[test]
fn new_fields_follow_the_rules_of_the_writer() {
    let csv = CsvOptions::default()
        .decimal_separator(',')
        .escape_formulas(true);
    let mut editor = open_with(b"=1,x,y\r\n", csv);
    set(&mut editor, 0, 1, "=2");
    set(&mut editor, 0, 2, Date::new(2024, 3, 1).unwrap());
    set(&mut editor, 1, 0, 2.5);
    append(&mut editor, [(0, " \u{FEFF}"), (1, "-a")]);
    assert_eq!(
        String::from_utf8(saved(editor)).unwrap(),
        "=1,'=2,2024-03-01\r\n\"2,5\"\r\n\" \u{FEFF}\",'-a\r\n"
    );
    // The first field of the file.
    check("a\n", |e| set(e, 0, 0, "ID"), "\"ID\"\n");
    // A Formula writes its Cached Result.
    check(
        "a\n",
        |e| {
            let cell = CellInput::new(3.0).with_formula("1+2");
            e.set_cell(0, 0, cell).unwrap();
        },
        "3\n",
    );
}

// §9.4: the delimiter of the file, also from a `sep=` line, which stays.
#[test]
fn the_sep_line_stays_and_gives_the_delimiter() {
    check(
        "sep=;\r\na;b\r\n",
        |e| set(e, 0, 2, "c,d;"),
        "sep=;\r\na;b;\"c,d;\"\r\n",
    );
    check("sep=;", |e| set(e, 0, 0, "a"), "sep=;\r\na\r\n");
    check("sep=|\n", |e| append(e, [(1, "a")]), "sep=|\n|a\n");
}

// D27: the encoding and the BOM stay those of the file, and a character the
// encoding does not have is InvalidValue.
#[test]
fn the_encoding_and_the_bom_stay() {
    let utf_16: Vec<u8> = "\u{FEFF}a,b\r\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let mut editor = open(&utf_16);
    set(&mut editor, 0, 1, "è€");
    append(&mut editor, [(0, "c")]);
    let expected: Vec<u8> = "\u{FEFF}a,è€\r\nc\r\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(saved(editor), expected);

    let latin = CsvOptions::default().encoding("windows-1252").bom(true);
    let mut editor = open_with(b"caf\xE9,b\n", latin);
    let error = editor.set_cell(0, 1, CellInput::new("表")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    assert_eq!(error.location().column(), Some(1));
    let cell = CellInput::new("表");
    let error = editor.append_row([(0, cell)]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
    set(&mut editor, 0, 1, "é");
    assert_eq!(saved(editor), b"caf\xE9,\xE9\n");

    // A multi-byte encoding with escape sequences: the other fields stay.
    let jis = CsvOptions::default().encoding("iso-2022-jp");
    let mut editor = open_with(b"\x1B$BI=\x1B(B,a\r\n", jis);
    set(&mut editor, 0, 1, "b");
    assert_eq!(saved(editor), b"\x1B$BI=\x1B(B,b\r\n");

    // Without a BOM the first bytes must not read as one (§9.4).
    let mut editor = open(b"a\n");
    set(&mut editor, 0, 0, "\u{FEFF}");
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidValue);
}

// A change does not make the bytes around it read otherwise: a record that an
// LF would join to a CR before it, or that would be a `sep=` line, has `""`.
#[test]
fn an_emptied_record_is_still_a_record() {
    check("a\rb\nc\n", |e| set(e, 1, 0, Value::Empty), "a\r\"\"\nc\n");
    check("a\nb\r", |e| set(e, 3, 0, "c"), "a\nb\r\"\"\nc\n");
    let quoted = CsvOptions::default().enclosure('\'');
    let mut editor = open_with(b"a\rb\n", quoted);
    set(&mut editor, 1, 0, Value::Empty);
    assert_eq!(saved(editor), b"a\r''\n");
    check(
        "sep=,x\n1\n",
        |e| set(e, 0, 1, Value::Empty),
        "sep=,\"\"\n1\n",
    );
    let file = "sep=,x\n1\n";
    let mut editor = open_with(file.as_bytes(), CsvOptions::default().delimiter(';'));
    set(&mut editor, 1, 0, "2");
    assert_eq!(saved(editor), b"sep=,x\n2\n");
    check(
        "\"sep=\",x\n1\n",
        |e| set(e, 0, 1, Value::Empty),
        "\"sep=\",\n1\n",
    );
    check(
        " sep=,x\n1\n",
        |e| set(e, 0, 1, Value::Empty),
        " sep=,\"\"\n1\n",
    );
}

// ISO-2022-JP returns to ASCII before the end of the text (RFC 1468): what is
// added after a last row that does not must still read as it was given.
#[test]
fn what_is_added_after_an_iso_2022_jp_shift_reads_as_given() {
    let jis = CsvOptions::default().encoding("iso-2022-jp");
    for file in [&b"\x1B$BI="[..], b"\x1B$BI=\x1B(B"] {
        let mut editor = open_with(file, jis.clone());
        set(&mut editor, 0, 1, "b");
        append(&mut editor, [(0, "c")]);
        assert_eq!(saved(editor), b"\x1B$BI=\x1B(B,b\r\nc\r\n");
        let mut editor = open_with(file, jis.clone());
        append(&mut editor, [(0, "c")]);
        assert_eq!(saved(editor), b"\x1B$BI=\x1B(B\r\nc\r\n");
    }
    // With nothing added, the bytes of the file stay.
    let mut editor = open_with(b"a,\x1B$BI=", jis);
    set(&mut editor, 0, 0, "b");
    assert_eq!(saved(editor), b"b,\x1B$BI=");
}

// §9.4: one Sheet; Styles are ignored.
#[test]
fn a_csv_has_one_sheet_and_no_styles() {
    let mut editor = open(b"a\n");
    assert_eq!(editor.format(), Format::Csv);
    assert_eq!(editor.sheets()[0].name(), "Sheet1");
    assert_eq!(editor.select_sheet("sheet1").unwrap(), 0);
    let error = editor.select_sheet(1).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    let id = editor.add_style(&Style::default()).unwrap();
    let range: CellRange = "A1:B2".parse().unwrap();
    editor.set_style(range, &Style::default()).unwrap();
    editor.clear_style(range).unwrap();
    let cell = CellInput::new("b").with_style(id);
    editor.set_cell(0, 0, cell).unwrap();
    let error = editor
        .append_row([(1, CellInput::new(1.0)), (1, CellInput::new(2.0))])
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    assert_eq!(saved(editor), b"b\n");
}

// E11: what a csv does not have is accepted without validation and discarded,
// as by its Writer.
#[test]
fn sheet_names_widths_merges_and_properties_are_discarded() {
    let file = "a,b\r\n1,2\r\n";
    check(
        file,
        |e| {
            e.rename_sheet(0, "no [valid] name?").unwrap();
            e.rename_sheet("sheet1", "").unwrap();
            assert_eq!(e.sheets()[0].name(), "Sheet1");
            e.set_column_widths(&[(u16::MAX, Some(f64::NAN))]).unwrap();
            e.set_default_column_width(Some(-1.0)).unwrap();
            let cell = CellRange::new(1, 0, 1, 0).unwrap();
            e.merge_cells(cell).unwrap();
            e.merge_cells(CellRange::new(0, 0, 1, 1).unwrap()).unwrap();
            e.unmerge_cells(cell).unwrap();
            let mut properties = DocumentProperties::default();
            properties.title = Some("title".into());
            e.set_properties(properties).unwrap();
            e.clear_properties().unwrap();
        },
        file,
    );
}

// E11: a csv has one Sheet, which stays.
#[test]
fn no_sheet_is_added_or_removed() {
    let mut editor = open(b"a\n");
    let added = editor.add_sheet("two", SheetOptions::default());
    assert_eq!(added.unwrap_err().kind(), ErrorKind::Usage);
    assert_eq!(editor.remove_sheet(0).unwrap_err().kind(), ErrorKind::Usage);
    assert_eq!(
        editor.remove_sheet("Sheet1").unwrap_err().kind(),
        ErrorKind::Usage
    );
    assert_eq!(
        editor.remove_sheet("two").unwrap_err().kind(),
        ErrorKind::Usage
    );
    assert_eq!(
        editor.rename_sheet(1, "x").unwrap_err().kind(),
        ErrorKind::Usage
    );
    assert_eq!(editor.sheets().len(), 1);
    assert_eq!(saved(editor), b"a\n");
}

#[test]
fn saving_errors() {
    let editor = open(b"a\n");
    let password = SaveOptions::default().password("x");
    let error = editor.save(Vec::new(), password).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);

    let mut editor = open(b"a\n\"b");
    set(&mut editor, 0, 0, "c");
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.csv");
    std::fs::write(&path, "a\n").unwrap();
    let options = EditOptions::default().format(Format::Csv);
    let editor = cellstream::edit_path(&path, options.clone()).unwrap();
    let error = editor
        .save_path(dir.path().join("a.xlsx"), SaveOptions::default())
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Usage);
    let mut editor = cellstream::edit_path(&path, options).unwrap();
    editor.append_row([(0, CellInput::new("b"))]).unwrap();
    editor.save_path(&path, SaveOptions::default()).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"a\nb\n");
}
