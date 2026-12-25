//! The Normal font of a Workbook: written as the options say, and the pixels
//! of the widths it decides (spec §5.4; #827 11.3c, #39). The log of the
//! fixtures `normal-font-*` holds the pixels that Excel shows.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::Cursor;

use cellstream::{
    CellInput, ColumnWidths, ErrorKind, Format, ReadOptions, Reader, SheetOptions, Style, StyleId,
    WriteOptions, Writer, open_path,
};

#[path = "common/files.rs"]
#[expect(dead_code, reason = "only the fixtures here")]
mod files;
#[path = "common/package.rs"]
mod package;

/// What Excel shows for each fixture, from the log: its name, and the pixels
/// of its first columns.
fn shown() -> Vec<(String, Vec<u16>)> {
    let log = files::fixture("generation-log-normal-font.json");
    let log = std::fs::read_to_string(log).unwrap();
    log.lines()
        .filter_map(|line| {
            let (name, widths) = line.split_once(" -\\u003e ")?;
            let (widths, _) = widths.split_once(" px")?;
            let widths = widths.trim_start_matches("A, B: ").split(", ");
            Some((
                name.trim().trim_start_matches('"').to_owned(),
                widths.map(|px| px.parse::<u16>().unwrap()).collect(),
            ))
        })
        .collect()
}

/// The widths in characters of the first columns of the fixtures.
const CHARACTERS: [f64; 10] = [0.0, 0.5, 1.0, 2.0, 8.43, 10.0, 15.5, 50.0, 100.0, 255.0];

/// The column of [`CHARACTERS`] with the default width, 8.43 characters.
const USUAL: u16 = 4;

/// The fonts of the fixtures in the table of spec §5.4.
const FONTS: [(&str, f64); 7] = [
    ("Calibri", 11.0),
    ("Calibri", 12.0),
    ("Aptos Narrow", 11.0),
    ("Aptos Narrow", 12.0),
    ("Arial", 10.0),
    ("Arial", 11.0),
    ("Verdana", 10.0),
];

const FORMATS: [Format; 3] = [Format::Xlsx, Format::Xls, Format::Ods];

/// The fixture of the font `name`, without its extension.
fn base(name: &str, size: f64) -> String {
    format!("normal-font-{}{size}", name.to_lowercase().replace(' ', ""))
}

/// A Workbook of `format` with the widths of [`CHARACTERS`] and a Cell of
/// each of `styles` in its only row, and what it reads back.
fn write(
    format: Format,
    options: WriteOptions,
    styles: &[Style],
) -> cellstream::Result<(Vec<u8>, ColumnWidths, Vec<Style>)> {
    let mut writer = Writer::create(Vec::new(), format, options)?;
    let ids: Vec<StyleId> = styles
        .iter()
        .map(|style| writer.add_style(style.clone()))
        .collect::<Result<_, _>>()?;
    let widths: Vec<(u16, f64)> = (0..).zip(CHARACTERS).collect();
    writer.start_sheet("S", &widths)?;
    let cells = ids.into_iter().map(|id| CellInput::new(1.0).with_style(id));
    writer.add_row(0, (0..).zip(cells), None)?;
    let file = writer.finish()?;
    let mut reader = Reader::open(Cursor::new(file.clone()), ReadOptions::default())?;
    reader.select_sheet(0)?;
    let widths = reader.column_widths()?;
    let mut read = Vec::new();
    if let Some(row) = reader.next_row()? {
        read.extend(row.cells().map(|(_, cell)| cell.style()));
    }
    let styles = read.into_iter().map(|id| reader.style(id).cloned());
    let styles = styles.collect::<Result<_, _>>()?;
    Ok((file, widths, styles))
}

/// The part `name` of the package `file`.
fn part(file: &[u8], name: &str) -> String {
    let parts = package::parts(file);
    parts.into_iter().find(|(part, _)| part == name).unwrap().1
}

/// The text of `xml` from `start` to `end`, both included.
fn between<'a>(xml: &'a str, start: &str, end: &str) -> &'a str {
    let from = &xml[xml.find(start).unwrap()..];
    &from[..from.find(end).unwrap() + end.len()]
}

// Spec §5.4: written with each font of the table, the widths have the pixels
// that Excel shows, and in xlsx the `<cols>` is the one Excel writes.
#[test]
fn the_written_widths_are_the_ones_excel_gives_to_the_font() {
    let shown = shown();
    for (name, size) in FONTS {
        let base = base(name, size);
        let (_, pixels) = shown.iter().find(|(shown, _)| *shown == base).unwrap();
        for format in FORMATS {
            let options = WriteOptions::default().normal_font(name, size);
            let (file, widths, _) = write(format, options, &[]).unwrap();
            for (column, &px) in (0..).zip(pixels) {
                // The default is not written.
                let expected = (column != USUAL).then_some(px);
                assert_eq!(widths.get_pixels(column), expected, "{format:?}, {base}");
            }
            if format == Format::Xlsx {
                let excel = std::fs::read(files::fixture(&format!("{base}.xlsx"))).unwrap();
                let sheet = "xl/worksheets/sheet1.xml";
                let cols = |file| between(&part(file, sheet), "<cols>", "</cols>").to_owned();
                assert_eq!(cols(&file), cols(&excel), "{base}");
            }
        }
    }
}

// Spec §5.4: the Normal font is the one of a Style that names none, and what
// a Reader takes as the default; the one of the File Format is then a font as
// another.
#[test]
fn a_style_without_a_font_has_the_normal_one() {
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    let mut same = Style::default();
    same.font.name = Some("Verdana".into());
    same.font.size = Some(10.0);
    for (format, name, size) in [
        (Format::Xlsx, "Calibri", 11.0),
        (Format::Xls, "Arial", 10.0),
        (Format::Ods, "Liberation Sans", 10.0),
    ] {
        let mut usual = Style::default();
        usual.font.name = Some(name.into());
        usual.font.size = Some(size);
        let styles = [Style::default(), bold.clone(), same.clone(), usual.clone()];
        let options = WriteOptions::default().normal_font("Verdana", 10.0);
        let (_, _, read) = write(format, options, &styles).unwrap();
        // What equals the Normal font reads as absent (spec §5.3).
        usual.font.size = usual.font.size.filter(|&size| size > 10.0);
        let expected = [Style::default(), bold.clone(), Style::default(), usual];
        assert_eq!(read, expected, "{format:?}");
    }
}

// Spec §9.1 (user decision, #827 11.3c): with a Normal font of the options
// `<sheetFormatPr>` is always there, for Excel to take the height of the
// empty rows from the font; without, the file is the one of before.
#[test]
fn the_normal_font_is_written_where_excel_reads_it() {
    let log = files::fixture("generation-log-normal-font.json");
    let log = std::fs::read_to_string(log).unwrap();
    for (name, height) in [("upper-case", "12.75"), ("no-row-height", "15")] {
        let line = log.lines().find(|line| line.contains(name)).unwrap();
        assert!(line.contains(&format!("row 5 {height} pt")), "{line}");
    }
    let write = |format, options| write(format, options, &[]).unwrap().0;
    let options = || WriteOptions::default().normal_font("Aptos & Co", 10.5);
    let xlsx = write(Format::Xlsx, options());
    let sheet = part(&xlsx, "xl/worksheets/sheet1.xml");
    assert!(
        sheet.contains("<sheetFormatPr defaultRowHeight=\"15\"/><cols>"),
        "{sheet}"
    );
    let styles = part(&xlsx, "xl/styles.xml");
    let font = "<fonts count=\"1\"><font><sz val=\"10.5\"/><name val=\"Aptos &amp; Co\"/></font>";
    assert!(styles.contains(font), "{styles}");
    let usual = write(Format::Xlsx, WriteOptions::default());
    assert!(!part(&usual, "xl/worksheets/sheet1.xml").contains("sheetFormatPr"));
    let styles = part(&write(Format::Ods, options()), "styles.xml");
    for expected in [
        "<style:font-face style:name=\"Aptos &amp; Co\" svg:font-family=\"&quot;Aptos &amp; Co&quot;\"/>",
        "<style:text-properties style:font-name=\"Aptos &amp; Co\" fo:font-size=\"10.5pt\"/>",
        "style:column-width=\"1.69333333333333cm\"",
    ] {
        assert!(styles.contains(expected), "{expected}, {styles}");
    }
    // 72 px, the default width with digits of 8 px.
    let wide = WriteOptions::default().normal_font("Verdana", 10.0);
    let styles = part(&write(Format::Ods, wide), "styles.xml");
    assert!(
        styles.contains("style:column-width=\"1.905cm\""),
        "{styles}"
    );
}

// Spec §5.4: the default width of a Sheet in the digits of the font.
#[test]
fn the_default_width_of_a_sheet_follows_the_font() {
    for format in FORMATS {
        for (chars, pixels) in [
            (0.0, Some(0)),
            (8.43, None),
            (10.0, Some(85)),
            (255.0, Some(2045)),
        ] {
            let options = WriteOptions::default().normal_font("Verdana", 10.0);
            let mut writer = Writer::create(Vec::new(), format, options).unwrap();
            let options = SheetOptions::default().default_column_width(chars);
            writer.start_sheet("S", options).unwrap();
            let file = Cursor::new(writer.finish().unwrap());
            let mut reader = Reader::open(file, ReadOptions::default()).unwrap();
            reader.select_sheet(0).unwrap();
            let widths = reader.column_widths().unwrap();
            assert_eq!(widths.default_width_pixels(), pixels, "{format:?}, {chars}");
        }
    }
}

// Spec §5.4 (user decision, #827 11.3c): the rules and the errors of the font
// of a Style in that File Format, at once in `create`; a csv takes any.
#[test]
fn a_normal_font_is_refused_as_the_one_of_a_style() {
    let long = "n".repeat(32);
    for format in FORMATS {
        for (name, size) in [
            ("", 10.0),
            ("a\u{0}b", 10.0),
            (long.as_str(), 10.0),
            ("Arial", 0.0),
            ("Arial", f64::NAN),
            ("Arial", 0.5),
            ("Arial", 410.0),
            ("Arial", 409.0),
        ] {
            let mut style = Style::default();
            style.font.name = Some(name.into());
            style.font.size = Some(size);
            let of_style = Writer::create(Vec::new(), format, WriteOptions::default())
                .unwrap()
                .add_style(style)
                .map(drop)
                .map_err(|error| error.kind());
            let options = WriteOptions::default().normal_font(name, size);
            let normal = Writer::create(Vec::new(), format, options)
                .map(drop)
                .map_err(|error| error.kind());
            assert_eq!(normal, of_style, "{format:?}, {name:?}, {size}");
        }
        let options = WriteOptions::default().normal_font("", 10.0);
        let error = Writer::create(Vec::new(), format, options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
    }
    let options = WriteOptions::default().normal_font("", f64::NAN);
    Writer::create(Vec::new(), Format::Csv, options).unwrap();
}

fn read(name: &str) -> ColumnWidths {
    let mut reader = open_path(files::fixture(name), ReadOptions::default()).unwrap();
    reader.select_sheet(0).unwrap();
    reader.column_widths().unwrap()
}

// Spec §5.4: with the fonts of the table the widths are the ones Excel shows,
// in pixels and in characters.
#[test]
fn the_widths_of_the_measured_fonts_are_the_ones_excel_shows() {
    let shown = shown();
    let xlsx = FONTS.map(|(name, size)| base(name, size) + ".xlsx");
    let others = ["xls", "ods"].map(|format| base("Verdana", 10.0) + "." + format);
    for name in xlsx.iter().chain(&others) {
        let (base, format) = name.split_once('.').unwrap();
        let (_, pixels) = shown.iter().find(|(name, _)| name == base).unwrap();
        let widths = read(name);
        assert_eq!(widths.default_width(), None, "{name}");
        for ((column, chars), &px) in (0..).zip(CHARACTERS).zip(pixels) {
            // Excel does not write a column as wide as the default, but in
            // ods, where it gives every column its width.
            let read = widths.get_pixels(column);
            if column != USUAL || format == "ods" {
                assert_eq!(read, Some(px), "{name}, {chars}");
                assert!((widths.get(column).unwrap() - chars).abs() < 0.08, "{name}");
            } else {
                assert_eq!(read, None, "{name}");
            }
        }
    }
    // Spec §5.4: 7 px for a font out of the table, here 14 in Excel.
    let widths = read("normal-font-calibri20.xlsx");
    assert_eq!(widths.get_pixels(5), Some(74));
    assert!((widths.get(5).unwrap() - 10.0).abs() < 0.2);
}

// Spec §5.4: the font that counts is the first one of the file in xlsx and
// xls, whatever the Style Normal says, and the default of the Cells in ods;
// its name in any case.
#[test]
fn the_font_that_counts_is_the_one_excel_measures() {
    let shown = shown();
    let written: Vec<_> = shown
        .iter()
        .filter(|(name, _)| name.contains('.'))
        // A size that is missing is out of the table: Excel takes one of its
        // own.
        .filter(|(name, _)| name != "normal-font-no-size.xlsx")
        .collect();
    assert_eq!(written.len(), 10);
    for (name, pixels) in written {
        let widths = read(name);
        // Column A has no width, and in xls and ods neither the Sheet, or
        // the one Excel gives by itself: 64 or 72 px, which read as none.
        let default = Some(pixels[0]).filter(|px| ![64, 72].contains(px));
        assert_eq!(widths.default_width_pixels(), default, "{name}");
        assert_eq!(widths.get_pixels(1), Some(pixels[1]), "{name}");
    }
    let widths = read("normal-font-no-size.xlsx");
    assert_eq!(widths.get_pixels(1), Some(75));
}
