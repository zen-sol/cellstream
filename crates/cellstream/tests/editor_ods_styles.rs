//! The Styles, the Rich Texts and the dates that the Editor gives to the Cells
//! of an ods (spec §6, §9.6).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    Border, BorderStyle, CellInput, CellRange, Color, Date, DateTime, Duration, EditOptions,
    Editor, ErrorKind, Font, HAlign, ReadOptions, Reader, RichText, SaveOptions, Style, TextRun,
    Underline, Value,
};

use crate::editor::changed_part;
use crate::editor::files::{files, fixture};
use crate::editor_ods_cells::{ONE, cells, content, ods, ods_table, open, rows, try_save};
use crate::helpers::text_range;

/// The Style of a Cell of the first Sheet; the Reader does not give an empty
/// one with the default Style.
fn style_of(file: &[u8], row: u32, column: u16) -> Style {
    let mut cells = cells(file, 0).into_iter();
    let found = cells.find(|cell| (cell.0, cell.1) == (row, column));
    found.map_or_else(Style::default, |found| found.3)
}

/// `file` after `change`.
fn edited(file: Vec<u8>, change: impl FnOnce(&mut Editor<Cursor<Vec<u8>>>)) -> Vec<u8> {
    let mut editor = open(file);
    change(&mut editor);
    try_save(editor).unwrap()
}

/// A Style with what `set` says.
fn style(set: impl FnOnce(&mut Style)) -> Style {
    let mut style = Style::default();
    set(&mut style);
    style
}

fn row(cells: &str) -> String {
    format!("<table:table-row>{cells}</table:table-row>")
}

/// What `after` has at the end of its automatic styles that `before` has not.
fn added(before: &[u8], after: &[u8]) -> String {
    let end = "</office:automatic-styles>";
    let list = |file: &[u8]| {
        let xml = content(file);
        let from = xml.find("<office:automatic-styles").unwrap();
        xml[from..xml.find(end).unwrap()].to_owned()
    };
    let (before, after) = (list(before), list(after));
    after.strip_prefix(&before).unwrap().to_owned()
}

/// [`ods`] with one Cell of the automatic style `full`, which holds much that
/// cellstream does not read.
const FULL: &str = "<style:style style:name=\"full\" style:family=\"table-cell\" \
    style:data-style-name=\"D\" style:display-name=\"a&amp;b\"><style:table-cell-properties \
    fo:border=\"0.74pt solid #112233\" style:print-content=\"false\"><style:background-image/>\
    </style:table-cell-properties><style:text-properties fo:font-size=\"9pt\" \
    style:font-size-asian=\"8pt\" fo:text-shadow=\"none\"/><style:map \
    style:condition=\"value()&gt;1\" style:apply-style-name=\"Good\"/></style:style>";

fn full() -> Vec<u8> {
    let cell = ONE.replace("-cell ", "-cell table:style-name=\"full\" ");
    with_styles(ods(&row(&cell)), FULL)
}

/// `file` with `styles` at the end of its automatic ones.
fn with_styles(file: Vec<u8>, styles: &str) -> Vec<u8> {
    let end = "</office:automatic-styles>";
    crate::editor::changed_part(file, "content.xml", |xml| {
        xml.replace(end, &format!("{styles}{end}"))
    })
}

// Spec §9.6 (user decision, D23): the new Style is a copy of that of the Cell,
// also in what cellstream does not read, with only the given properties
// changed; the Value stays.
#[test]
fn a_style_is_a_copy_with_only_what_is_given_changed() {
    let given = style(|s| {
        s.font.bold = Some(true);
        s.borders.bottom = Some(Border::new(BorderStyle::Double, None));
        s.h_align = Some(HAlign::Center);
        s.locked = Some(false);
    });
    let file = full();
    let saved = edited(file.clone(), |editor| {
        editor.set_style(text_range("A1"), &given).unwrap();
    });
    let line = "0.74pt solid #112233";
    let expected = format!(
        "<style:style style:name=\"cs1-1\" style:family=\"table-cell\" \
         style:data-style-name=\"D\" style:display-name=\"a&amp;b\"><style:table-cell-properties \
         style:print-content=\"false\" fo:border-top=\"{line}\" \
         fo:border-bottom=\"2.49pt double\" fo:border-left=\"{line}\" fo:border-right=\"{line}\" \
         style:text-align-source=\"fix\" style:repeat-content=\"false\" \
         style:cell-protect=\"none\"><style:background-image/></style:table-cell-properties>\
         <style:paragraph-properties fo:text-align=\"center\"/><style:text-properties \
         fo:font-size=\"9pt\" style:font-size-asian=\"8pt\" fo:text-shadow=\"none\" \
         fo:font-weight=\"bold\"/><style:map style:condition=\"value()&gt;1\" \
         style:apply-style-name=\"Good\"/></style:style>"
    );
    assert_eq!(added(&file, &saved), expected);
    let cell = ONE.replace("-cell ", "-cell table:style-name=\"cs1-1\" ");
    assert_eq!(rows(&saved), row(&cell));
    let found = style_of(&saved, 0, 0);
    assert_eq!(found.font.bold, Some(true));
    assert_eq!(found.font.size, Some(9.0));
    assert_eq!(found.number_format.as_deref(), Some("yyyy-m"));
}

// The attributes that take something away are written too: the Style of the
// Cell may inherit it.
#[test]
fn neutral_values_take_away_what_the_cell_has() {
    let all = style(|s| {
        s.font.bold = Some(true);
        s.font.underline = Some(Underline::Double);
        s.fill = Some(Color::rgb(1, 2, 3));
        s.wrap_text = Some(true);
    });
    let none = style(|s| {
        s.font.bold = Some(false);
        s.font.underline = Some(Underline::None);
        s.wrap_text = Some(false);
    });
    let saved = edited(ods(&row(ONE)), |editor| {
        editor.set_style(text_range("A1"), &all).unwrap();
    });
    assert_eq!(style_of(&saved, 0, 0), all);
    let saved = edited(saved, |editor| {
        editor.set_style(text_range("A1"), &none).unwrap();
    });
    let left = style(|s| s.fill = all.fill);
    assert_eq!(style_of(&saved, 0, 0), left);
}

fn bold() -> Style {
    style(|s| s.font.bold = Some(true))
}

fn number_format(format: &str) -> Style {
    style(|s| s.number_format = Some(format.into()))
}

/// The Style that `name` gives a Cell of [`ods`], `None` for no style.
fn cell(name: Option<&str>) -> String {
    let name = name.map(|name| format!("-cell table:style-name=\"{name}\" "));
    name.map_or_else(|| ONE.to_owned(), |name| ONE.replace("-cell ", &name))
}

// Spec §9.6 (user decisions, D9, D11): the Cells that are not there are made
// with the Style of their row or column under the new one; equal ones are
// written once, with their count.
#[test]
fn missing_cells_are_made_with_the_style() {
    let columns = "<table:table-column/><table:table-column \
        table:default-cell-style-name=\"date\" table:number-columns-repeated=\"16383\"/>";
    let table = format!(
        "{columns}<table:table-row>{ONE}</table:table-row>\
         <table:table-row table:default-cell-style-name=\"time\"><table:table-cell/></table:table-row>"
    );
    let saved = edited(ods_table(&table), |editor| {
        editor.set_style(text_range("A1:C4"), &bold()).unwrap();
    });
    let own = cell(Some("bold"));
    // Not one repeated Cell, which the Reader drops at the end of a row.
    let run = "<table:table-cell table:style-name=\"cs1-1\"/>".repeat(2);
    let timed = "<table:table-cell table:style-name=\"cs1-2\"/>".repeat(3);
    let expected = format!(
        "{columns}<table:table-row>{own}{run}</table:table-row><table:table-row \
         table:default-cell-style-name=\"time\">{timed}</table:table-row><table:table-row \
         table:number-rows-repeated=\"2\"><table:table-cell table:style-name=\"bold\"/>{run}\
         </table:table-row>"
    );
    assert!(content(&saved).contains(&expected), "{}", content(&saved));
    let found = |row, column| {
        let found = style_of(&saved, row, column);
        assert_eq!(found.font.bold, Some(true), "{row} {column}");
        found.number_format
    };
    assert_eq!(found(0, 0), None);
    assert_eq!(found(3, 2).as_deref(), Some("yyyy-m"));
    assert_eq!(found(1, 0), style_of(&saved, 1, 2).number_format);
    assert_ne!(found(1, 0), found(3, 2));
}

// Spec §9.6: repeated Cells and rows are divided only where the Style does,
// and what they hold stays.
#[test]
fn repeated_cells_and_rows_are_divided_around_the_range() {
    let many = ONE.replace("-cell ", "-cell table:number-columns-repeated=\"5\" ");
    let rows_in =
        format!("<table:table-row table:number-rows-repeated=\"9\">{many}</table:table-row>");
    let saved = edited(ods(&rows_in), |editor| {
        editor.set_style(text_range("B3:C4"), &bold()).unwrap();
    });
    let plain =
        |n| format!("<table:table-row table:number-rows-repeated=\"{n}\">{many}</table:table-row>");
    let middle = rows(&saved);
    assert!(middle.starts_with(&plain(2)), "{middle}");
    assert!(middle.ends_with(&plain(5)), "{middle}");
    assert_eq!(middle.matches("<table:table-row").count(), 3, "{middle}");
    assert_eq!(middle.matches("\"bold\"").count(), 1, "{middle}");
    for row in 0..9 {
        for column in 0..5 {
            let there = (2..4).contains(&row) && (1..3).contains(&column);
            let expected = if there { bold() } else { Style::default() };
            assert_eq!(style_of(&saved, row, column), expected, "{row} {column}");
        }
    }
    let values = |file: &[u8]| -> Vec<_> {
        let cells = cells(file, 0).into_iter();
        cells.map(|cell| (cell.0, cell.1, cell.2)).collect()
    };
    assert_eq!(values(&saved), values(&ods(&rows_in)));
}

// Spec §9.6 (user decision, D11): clearing gives the default Style of the
// Workbook, not that of the row or of the column, and makes no Cell.
#[test]
fn a_cleared_cell_takes_the_default_of_the_workbook() {
    let columns = |style: &str| format!("<table:table-column{style}/>");
    let named = " table:default-cell-style-name=\"date\"";
    for style in ["", named] {
        let rows = row(&cell(Some("bold")));
        let saved = edited(ods_table(&format!("{}{rows}", columns(style))), |editor| {
            editor.clear_style(text_range("A1:C9")).unwrap();
        });
        assert_eq!(style_of(&saved, 0, 0), Style::default(), "{style}");
        assert_eq!(
            cells(&saved, 0)
                .iter()
                .filter(|cell| cell.2 != "Empty")
                .count(),
            1
        );
        let xml = content(&saved);
        assert_eq!(xml.matches("<table:table-row").count(), 2, "{xml}");
        // Nothing to name where nothing else gives a Style.
        assert_eq!(xml.contains(&row(ONE)), style.is_empty(), "{xml}");
    }
    // What is cleared and then given has only what was given.
    let saved = edited(ods(&row(&cell(Some("date")))), |editor| {
        editor
            .set_style(text_range("A1"), &number_format("0.00"))
            .unwrap();
        editor.clear_style(text_range("A1")).unwrap();
        editor.set_style(text_range("A1"), &bold()).unwrap();
    });
    assert_eq!(style_of(&saved, 0, 0), bold());
}

// Spec §9.6: the common style "Default" is the default of the Workbook: it is
// named where the column has another one, and a new Style is its child. The
// new styles go through the encryption too.
#[test]
fn the_common_default_is_named_and_gets_children() {
    let column = "<table:table-column table:default-cell-style-name=\"date\"/>";
    let table = ods_table(&format!("{column}{}", row(&[ONE, ONE].concat())));
    let file = changed_part(table, "styles.xml", |xml| {
        let end = "</office:styles>";
        let default = "<style:style style:name=\"Default\" style:family=\"table-cell\"/>";
        xml.replace(end, &format!("{default}{end}"))
    });
    let mut editor = open(file);
    editor.clear_style(text_range("A1")).unwrap();
    editor.set_style(text_range("B1"), &bold()).unwrap();
    let options = SaveOptions::default().password("one");
    let sealed = editor.save(Vec::new(), options).unwrap();
    let options = EditOptions::default().password("one");
    let sealed = Editor::open(Cursor::new(sealed), options).unwrap();
    let options = SaveOptions::default().remove_password(true);
    let saved = sealed.save(Vec::new(), options).unwrap();
    let xml = content(&saved);
    let child = "style:name=\"cs1-1\" style:family=\"table-cell\" \
         style:parent-style-name=\"Default\"><style:text-properties fo:font-weight=\"bold\"/>";
    assert!(xml.contains(child), "{xml}");
    let cells = [cell(Some("Default")), cell(Some("cs1-1"))].concat();
    assert!(xml.contains(&row(&cells)), "{xml}");
}

// Spec §9.6 (user decision, D23): a common style is not changed nor copied;
// the new one is its child.
#[test]
fn a_named_style_gets_a_child() {
    let file = changed_part(ods(&row(&cell(Some("Good_20_one")))), "styles.xml", |xml| {
        let end = "</office:styles>";
        let good = "<style:style style:name=\"Good_20_one\" style:display-name=\"Good one\" \
            style:family=\"table-cell\"><style:text-properties fo:font-style=\"italic\" \
            fo:font-size=\"20pt\"/></style:style>";
        assert!(xml.contains(end));
        xml.replace(end, &format!("{good}{end}"))
    });
    let saved = edited(file.clone(), |editor| {
        editor.set_style(text_range("A1"), &bold()).unwrap();
    });
    assert_eq!(
        added(&file, &saved),
        "<style:style style:name=\"cs1-1\" style:family=\"table-cell\" \
         style:parent-style-name=\"Good_20_one\"><style:text-properties \
         fo:font-weight=\"bold\"/></style:style>"
    );
    let found = style_of(&saved, 0, 0).font;
    assert_eq!(found.bold, Some(true));
    assert_eq!(found.italic, Some(true));
    assert_eq!(found.size, Some(20.0));
}

// Spec §9.6: a Style that the file has is used again, so that saving many
// times does not make it grow.
#[test]
fn equal_styles_are_not_added_again() {
    let file = ods(&row(&[ONE, ONE, &cell(Some("bold"))].concat()));
    let change = |editor: &mut Editor<Cursor<Vec<u8>>>, bold_too: Option<bool>| {
        let given = style(|s| {
            s.font.bold = bold_too;
            s.number_format = Some("0.0;[Red]-0.0".into());
        });
        editor.set_style(text_range("A1:B1"), &given).unwrap();
    };
    let once = edited(file.clone(), |editor| change(editor, Some(true)));
    assert_eq!(added(&file, &once).matches("<style:style ").count(), 1);
    let other = edited(once.clone(), |editor| change(editor, Some(false)));
    assert!(added(&once, &other).contains("style:name=\"cs2-1\""));
    assert!(!added(&once, &other).contains("<number:"));
    let again = edited(other.clone(), |editor| change(editor, Some(true)));
    assert_eq!(added(&other, &again), "");
    assert_eq!(rows(&again), rows(&once));
}

// Of a rotation and a vertical text the last given wins, as in xlsx.
#[test]
fn a_rotation_and_a_vertical_text_replace_each_other() {
    let turned = style(|s| s.rotation = Some(45));
    let vertical = style(|s| s.vertical_text = Some(true));
    let mut file = ods(&row(ONE));
    for given in [&turned, &vertical, &turned] {
        file = edited(file, |editor| {
            editor.set_style(text_range("A1"), given).unwrap();
        });
        assert_eq!(style_of(&file, 0, 0), *given);
    }
}

// Spec §9.6: a font has its face, and one of the file with the same name but
// another font is left alone.
#[test]
fn a_font_name_gets_its_face() {
    let face = "<style:font-face style:name=\"Arial\" svg:font-family=\"Other\"/>";
    let file = changed_part(ods(&row(&[ONE, ONE].concat())), "content.xml", |xml| {
        let start = xml.find("<office:automatic-styles").unwrap();
        assert!(!xml.contains("font-face-decls>"));
        let list = format!("<office:font-face-decls>{face}</office:font-face-decls>");
        let head = xml[..start].replace("<office:font-face-decls/>", "");
        format!("{head}{list}{}", &xml[start..])
    });
    let named = |name: &str| style(|s| s.font.name = Some(name.into()));
    let saved = edited(file, |editor| {
        editor.set_style(text_range("A1"), &named("Arial")).unwrap();
        editor.set_style(text_range("B1"), &named("A & B")).unwrap();
    });
    let xml = content(&saved);
    let new = "style:name=\"cs1-F1\" svg:font-family=\"Arial\"";
    assert!(
        xml.contains(&format!("{face}<style:font-face {new}")),
        "{xml}"
    );
    assert_eq!(style_of(&saved, 0, 0), named("Arial"));
    assert_eq!(style_of(&saved, 0, 1), named("A & B"));
}

// Namespaces in XML: a part without lists of styles and with its own prefixes
// gets them, with their declarations.
#[test]
fn a_part_without_lists_gets_them() {
    let office = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
    let table = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
    let given = style(|s| {
        s.font.name = Some("Arial".into());
        s.number_format = Some("0.0".into());
        s.fill = Some(Color::rgb(1, 2, 3));
    });
    for lists in [
        "",
        "<o:automatic-styles/>",
        "<o:font-face-decls/><o:automatic-styles/>",
    ] {
        let file = changed_part(ods(""), "content.xml", |_| {
            format!(
                "<o:document-content xmlns:o=\"{office}\">{lists}<o:body><o:spreadsheet><t:table \
                 t:name=\"Data\" xmlns:t=\"{table}\"><t:table-row><t:table-cell \
                 o:value-type=\"float\" o:value=\"1\"/></t:table-row></t:table>\
                 </o:spreadsheet></o:body></o:document-content>"
            )
        });
        let saved = edited(file, |editor| {
            editor.set_style(text_range("A1:B2"), &given).unwrap();
        });
        for (row, column) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let found = style_of(&saved, row, column);
            assert_eq!(found, given, "{row} {column} {}", content(&saved));
        }
        let xml = content(&saved);
        assert_eq!(xml.matches("font-face-decls").count(), 2, "{xml}");
        assert_eq!(xml.matches("automatic-styles").count(), 2, "{xml}");
    }
}

// Spec §9.6: a Style goes also on the Cells that take no Value yet, and the
// comment and the merge of a Cell stay.
#[test]
fn covered_and_array_cells_take_a_style() {
    let cells_in = "<table:table-cell table:number-columns-spanned=\"2\" \
        table:number-rows-spanned=\"1\"><office:annotation><text:p>note</text:p>\
        </office:annotation></table:table-cell><table:covered-table-cell/>\
        <table:table-cell table:formula=\"of:=1\" table:number-matrix-columns-spanned=\"1\" \
        table:number-matrix-rows-spanned=\"1\" office:value-type=\"float\" office:value=\"1\"/>";
    let saved = edited(ods(&row(cells_in)), |editor| {
        editor.set_style(text_range("A1:C1"), &bold()).unwrap();
    });
    // An equal Style is in the file.
    let named = |name: &str| format!("<table:{name} table:style-name=\"bold\"");
    let expected = cells_in
        .replace("<table:table-cell", &named("table-cell"))
        .replace("<table:covered-table-cell", &named("covered-table-cell"));
    assert_eq!(rows(&saved), row(&expected));
}

// Spec §9.6 (user decision, D8): a date takes the default Number Format of
// its type where that of the Cell does not show it; one given by the caller
// always wins, and one of another type shows a Number (spec §9.3).
#[test]
fn a_date_takes_a_number_format_that_shows_it() {
    let date = Date::new(2026, 12, 29).unwrap();
    let day = Value::Date(date);
    let moment = Value::DateTime(DateTime::new(date, 1, 2, 3, 0).unwrap());
    let span = Value::Duration(Duration::from_micros(5_400_000_000));
    let text = |value: &Value<'_>| format!("{value:?}");
    let try_one = |name: Option<&str>, value: &Value<'_>, given: Option<&str>| {
        let saved = edited(ods(&row(&cell(name))), |editor| {
            let mut input = CellInput::new(value.clone());
            if let Some(given) = given {
                let id = editor.add_style(&number_format(given)).unwrap();
                input = input.with_style(id);
            }
            editor.set_cell(0, 0, input).unwrap();
        });
        let (.., value, style) = cells(&saved, 0).remove(0);
        (
            value,
            style.number_format.unwrap_or_default(),
            style.font.bold,
        )
    };
    let kept = |value: &Value<'_>, format: &str| (text(value), format.to_owned(), None);
    assert_eq!(try_one(Some("date"), &day, None), kept(&day, "yyyy-m"));
    assert_eq!(
        try_one(Some("date"), &moment, None),
        kept(&moment, "yyyy-m")
    );
    assert_eq!(try_one(Some("time"), &span, None), kept(&span, "[h]:mm"));
    let dates = try_one(None, &day, None);
    assert_eq!(dates, kept(&day, &dates.1));
    assert!(dates.1.contains("yy"), "{dates:?}");
    let spans = try_one(None, &span, None);
    assert_eq!(spans, kept(&span, &spans.1));
    assert!(spans.1.contains("[h]"), "{spans:?}");
    assert_eq!(try_one(Some("time"), &day, None), dates);
    assert_eq!(try_one(Some("date"), &span, None), spans);
    let (value, format, bold) = try_one(Some("bold"), &day, None);
    assert_eq!(
        (value, format, bold),
        (text(&day), dates.1.clone(), Some(true))
    );
    // Those of the caller.
    assert_eq!(
        try_one(Some("date"), &day, Some("d/m/yy")),
        kept(&day, "d/m/yy")
    );
    let serial = Value::Number(46_385.0);
    assert_eq!(
        try_one(Some("date"), &day, Some("0.0")),
        kept(&serial, "0.0")
    );
}

// Spec §9.6: the runs of a new Rich Text take what they do not say from the
// Font that the Cell ends with; those of one that is there stay.
#[test]
fn a_new_rich_text_follows_the_style_of_its_cell() {
    let run = |text: &str, set: &dyn Fn(&mut Font)| {
        let mut font = Font::default();
        set(&mut font);
        TextRun::new(text).with_font(font)
    };
    let rich = RichText::new([
        run("a", &|font| font.color = Some(Color::rgb(1, 2, 3))),
        run("b\nc", &|font| font.name = Some("Courier New".into())),
        TextRun::new("d"),
    ]);
    let saved = edited(ods(&row(ONE)), |editor| {
        editor.set_cell(0, 0, CellInput::new(&rich)).unwrap();
        editor.set_style(text_range("A1"), &bold()).unwrap();
    });
    assert_eq!(style_of(&saved, 0, 0), bold());
    let file = Cursor::new(saved.clone());
    let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    let first = reader.next_row().unwrap().unwrap();
    let (_, found) = first.cells().next().unwrap();
    assert_eq!(found.rich_text(), Some(rich.clone()));
    let xml = content(&saved);
    // Each run has the whole Font.
    let spans = xml.matches("style:name=\"cs1-T").count();
    assert_eq!(spans, 2, "{xml}");
    let small = style(|s| s.font.size = Some(8.0));
    let again = edited(saved.clone(), |editor| {
        editor.set_style(text_range("A1"), &small).unwrap();
    });
    let inside = |file: &[u8]| rows(file).split_once("<text:p>").unwrap().1.to_owned();
    assert_eq!(inside(&again), inside(&saved));
}

// Spec §9.6: errors on the Style and the range come at once.
#[test]
fn what_cannot_be_set_is_refused_at_once() {
    let file = ods(&row(ONE));
    let mut editor = open(file.clone());
    let a1 = text_range("A1");
    for given in [
        style(|s| s.rotation = Some(91)),
        number_format("["),
        number_format("\"\u{1}\""),
        style(|s| s.font.name = Some(String::new())),
        style(|s| s.font.size = Some(0.0)),
    ] {
        let kind = ErrorKind::InvalidValue;
        assert_eq!(editor.set_style(a1, &given).unwrap_err().kind(), kind);
        assert_eq!(editor.add_style(&given).unwrap_err().kind(), kind);
    }
    for range in ["A1:A1048577", "A1:XFE1"] {
        let range = text_range(range);
        for error in [
            editor.set_style(range, &bold()).unwrap_err(),
            editor.clear_style(range).unwrap_err(),
        ] {
            assert_eq!(error.kind(), ErrorKind::LimitExceeded);
            assert_eq!(error.location().sheet(), Some("Data"));
        }
    }
    assert!(crate::editor::same(&try_save(editor).unwrap(), &file));
}

// Spec §9.6 (approximation, as `ods::Writer` by default): a Number Format
// that ods cannot hold becomes General, or the default one of a date.
#[test]
fn a_number_format_that_ods_cannot_hold_is_approximated() {
    let given = number_format("[DBNum1]0");
    let saved = edited(ods(&row(&cell(Some("date")))), |editor| {
        editor.set_style(text_range("A1"), &given).unwrap();
    });
    assert_eq!(style_of(&saved, 0, 0), Style::default());
}

// Spec §9.6, §10: a range is kept as such, and equal rows are written once.
#[test]
fn a_long_range_takes_no_memory() {
    let options = EditOptions::default().memory_budget(1 << 20);
    let file = Cursor::new(ods(&row(ONE)));
    let mut editor = Editor::open(file, options).unwrap();
    editor
        .set_style(text_range("A1:XFD1048576"), &bold())
        .unwrap();
    editor.set_cell(500_000, 3, CellInput::new(2.0)).unwrap();
    let saved = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    let xml = rows(&saved);
    assert_eq!(xml.matches("<table:table-row").count(), 4);
    assert_eq!(xml.matches("<table:table-cell").count(), 4 * 16_384);
}

// A repeated empty Cell, as LibreOffice fills a row with, is divided for its
// new Style, and clearing one divides nothing.
#[test]
fn the_empty_cells_at_the_end_of_a_row_take_a_style() {
    let last = "<table:table-cell table:number-columns-repeated=\"16383\"/>";
    let file = ods(&row(&format!("{ONE}{last}")));
    let saved = edited(file.clone(), |editor| {
        editor.set_style(text_range("B1:C1"), &bold()).unwrap();
        editor.clear_style(text_range("D1:XFD1")).unwrap();
    });
    let two = "<table:table-cell table:style-name=\"bold\"/>".repeat(2);
    let rest = last.replace("16383", "16381");
    assert_eq!(rows(&saved), row(&format!("{ONE}{two}{rest}")));
    assert_eq!(style_of(&saved, 0, 2), bold());
}

// Spec §9.6: in the files of Excel and of LibreOffice one Cell takes the
// Style, and every other one stays as it is.
#[test]
fn the_other_cells_of_real_files_stay_as_they_are() {
    let color = Color::rgb(0x12, 0x34, 0x56);
    let filled = style(|s| s.fill = Some(color));
    let mut tried = 0;
    let dirs = [fixture(""), fixture("../libreoffice")];
    for path in dirs.iter().flat_map(|dir| files(dir, &["ods"])) {
        let file = std::fs::read(&path).unwrap();
        let Ok(editor) = Editor::open(Cursor::new(file.clone()), EditOptions::default()) else {
            continue;
        };
        for sheet in 0..editor.sheets().len() {
            let before = cells(&file, sheet);
            let Some(middle) = before.get(before.len() / 2) else {
                continue;
            };
            let at = (middle.0, middle.1);
            let mut editor = open(file.clone());
            editor.select_sheet(sheet).unwrap();
            let range = CellRange::new(at.0, at.1, at.0, at.1).unwrap();
            editor.set_style(range, &filled).unwrap();
            let after = cells(&try_save(editor).unwrap(), sheet);
            let expected: Vec<_> = before
                .into_iter()
                .map(|mut cell| {
                    if (cell.0, cell.1) == at {
                        cell.3.fill = Some(color);
                    }
                    cell
                })
                .collect();
            let differs = after.iter().zip(&expected).find(|(a, b)| a != b);
            assert!(after == expected, "{} {sheet} {differs:?}", path.display());
            tried += 1;
        }
    }
    assert!(tried > 60, "{tried}");
}
