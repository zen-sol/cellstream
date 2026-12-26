//! The generator of the Workbooks the writers accept, within the limits of
//! the File Formats a Workbook passes through; the pieces that belong to
//! one File Format alone are in its module.

use std::collections::BTreeMap;

use cellstream::{
    ArrayKind, Border, BorderStyle, Borders, CellRange, Color, Date, DateTime, Diagonal,
    DiagonalDirection, DocumentProperties, Duration, ErrorValue, Font, Format, HAlign,
    PageOrientation, PropertyValue, RichText, Script, SheetVisibility, Style, TextRun, Timestamp,
    Underline, VAlign,
};
use proptest::prelude::*;

use super::serial::{FORMATS, date};
use super::{Cell, Formula, Owned, Sheet, Workbook, csv, serials, xls, xlsx};

/// Names of Sheets, some of which a Formula must quote (§5.2): a space,
/// a quote, a leading digit, an R1C1 reference.
const NAMES: [&str; 8] = [
    "Sheet1",
    "Data",
    "x",
    "My Sheet",
    "2024",
    "Ünï cödé",
    "a'b",
    "R1C1",
];

/// The names of [`NAMES`] that a reference can use without quotes.
const PLAIN: [&str; 3] = ["Sheet1", "Data", "x"];

/// The Cells of a Sheet with the index of their Style, the rows with the
/// index of their Style, the widths with the default one, the merged
/// ranges, the array Formulas, the frozen rows and columns and the page
/// orientation.
type SheetParts = (
    BTreeMap<(u32, u16), (Content, Option<usize>, Option<Formula>)>,
    BTreeMap<u32, usize>,
    (BTreeMap<u16, f64>, Option<f64>),
    Vec<CellRange>,
    Vec<Array>,
    (u32, u16),
    Option<PageOrientation>,
);

/// The Value of a Cell and its runs, some of the Strings having them (§5.1).
type Content = (Owned, Option<RichText>);

/// An array Formula: its range, its kind, whether the writer gets the range,
/// the Cell of the Formula and the Values of the other Cells of the range,
/// row by row, absent where the user writes nothing.
type Array = (
    CellRange,
    ArrayKind,
    bool,
    (Content, Formula),
    Vec<Option<Owned>>,
);

/// The File Formats a Workbook of the generator passes through: one for
/// the round trip, two for a pair of the matrix (§12). The generator stays
/// within the limits of both, and a Formula carries the text it reads back
/// with after both.
#[derive(Debug, Clone, Copy)]
struct Formats(Format, Format);

impl Formats {
    fn has(self, format: Format) -> bool {
        self.0 == format || self.1 == format
    }

    /// Whether one of the two writes the dates as serials (§5.1), which
    /// start in 1900 and know no subnormal Number.
    fn serials(self) -> bool {
        serials(self.0) || serials(self.1)
    }
}

/// A Workbook of the pair `from` → `to` of the matrix (§12), within the
/// limits of both File Formats.
pub(crate) fn pair(from: Format, to: Format) -> impl Strategy<Value = Workbook> {
    workbook_in(Formats(from, to))
}

/// A Workbook that the writers accept: one to four Sheets with Cells of
/// every Value, some with a Style of their own and some in a row with a
/// Style, taken from a few Styles so that they repeat (in xls more, so that
/// their colours can pass the 56 of the palette); Formulas that cite the
/// Sheets; widths, merged ranges, Document Properties and the Normal font.
pub(crate) fn workbook(format: Format) -> impl Strategy<Value = Workbook> {
    workbook_in(Formats(format, format))
}

fn workbook_in(format: Formats) -> impl Strategy<Value = Workbook> {
    // §9.4: the csv writes one Sheet.
    let csv = format.has(Format::Csv);
    let names = names().prop_map(move |mut names| {
        if csv {
            names.truncate(1);
        }
        names
    });
    names.prop_flat_map(move |names| {
        let count = style_count(format);
        let sheets = prop::collection::vec(sheet(format, prefixes(&names, format)), names.len());
        let styles = prop::collection::vec(styles(format), count);
        let listed = visibilities(names.len()).prop_map(move |(shown, active)| {
            (names.iter().cloned().zip(shown).collect::<Vec<_>>(), active)
        });
        (listed, sheets, styles, properties(), normal_font()).prop_map(
            |((listed, active), sheets, styles, properties, normal_font)| {
                let sheets = listed
                    .into_iter()
                    .zip(sheets)
                    .map(|((name, visibility), sheet)| {
                        let (cells, row_styles, widths, merges, arrays, frozen_panes, orientation) =
                            sheet;
                        let (widths, default_width) = widths;
                        let mut cells: BTreeMap<(u32, u16), Cell> = cells
                            .into_iter()
                            .map(|(at, ((value, rich_text), style, formula))| {
                                let style = style.map(|index| styles[index].clone());
                                let cell = Cell {
                                    value,
                                    rich_text,
                                    style,
                                    formula,
                                };
                                (at, cell)
                            })
                            .collect();
                        place(&mut cells, arrays, &merges);
                        let row_styles = row_styles
                            .into_iter()
                            .map(|(row, index)| (row, styles[index].clone()))
                            .collect();
                        Sheet {
                            name,
                            visibility,
                            cells,
                            row_styles,
                            widths,
                            default_width,
                            merges,
                            frozen_panes,
                            page_orientation: orientation,
                        }
                    })
                    .collect();
                Workbook {
                    sheets,
                    active,
                    properties,
                    normal_font,
                }
            },
        )
    })
}

/// The visibility of each of `count` Sheets, at least one of them visible,
/// and the index of that one if it is the active Sheet.
fn visibilities(count: usize) -> impl Strategy<Value = (Vec<SheetVisibility>, Option<usize>)> {
    use SheetVisibility::{Hidden, VeryHidden, Visible};
    let one = prop::sample::select(vec![Visible, Hidden, VeryHidden]);
    let all = prop::collection::vec(one, count);
    (all, 0..count, any::<bool>()).prop_map(|(mut all, visible, active)| {
        all[visible] = Visible;
        (all, active.then_some(visible))
    })
}

/// The Normal font of the options, if any (§5.4): with digits of 8 px, of 7
/// px, and out of the table; two are fonts that a Style can name too.
fn normal_font() -> impl Strategy<Value = Option<(&'static str, f64)>> {
    prop::option::weighted(
        0.4,
        prop::sample::select(vec![("Verdana", 10.0), ("Arial", 10.0), ("X", 11.0)]),
    )
}

/// One to three names of [`NAMES`] in any order and, sometimes, a name
/// of any characters the writers accept (§9.2), unique ignoring case.
fn names() -> impl Strategy<Value = Vec<String>> {
    let known = prop::sample::subsequence(NAMES.to_vec(), 1..=3).prop_shuffle();
    let allowed = any::<char>().prop_filter("a character of a Sheet name", |&c| {
        u32::from(c) <= 0xFFFF && xml_char(c) && !"[]:*?/\\".contains(c)
    });
    let other = prop::collection::vec(allowed, 1..=31)
        .prop_map(String::from_iter)
        .prop_filter("no quote at the edges", |name| {
            !name.starts_with('\'') && !name.ends_with('\'')
        });
    (known, prop::option::of(other)).prop_map(|(known, other)| {
        let mut names: Vec<String> = known.into_iter().map(str::to_owned).collect();
        if let Some(other) = other
            && !names
                .iter()
                .any(|name| name.to_lowercase() == other.to_lowercase())
        {
            names.push(other);
        }
        names
    })
}

/// The prefixes a reference can take with the Sheets `names`, as written
/// and as `format` reads them back: none, each Sheet of [`NAMES`] quoted,
/// the plain ones also without quotes and in lowercase, and a 3D range
/// between two of them. xlsx keeps the text (§5.2). xls keeps the Sheets,
/// not the text: it reads back the name of the Sheet, quoted only when the
/// parser needs it (§9.2). ods reads back the name as written, quoted only
/// when the parser needs it (§9.3). Through both, a lowercase name reads
/// back as the Sheet's name if one of the two is xls.
fn prefixes(names: &[String], format: Formats) -> Vec<Piece> {
    let known: Vec<&String> = names
        .iter()
        .filter(|name| NAMES.contains(&name.as_str()))
        .collect();
    let escaped = |name: &str| name.replace('\'', "''");
    let plain = |name: &str| PLAIN.contains(&name);
    let bare = |name: &str| xls::BARE.contains(&name);
    let mut prefixes = vec![(String::new(), String::new())];
    for name in &known {
        let read = if bare(name) {
            format!("{name}!")
        } else {
            format!("'{}'!", escaped(name))
        };
        prefixes.push((format!("'{}'!", escaped(name)), read.clone()));
        if plain(name) {
            let lower = format!("{}!", name.to_lowercase());
            let lower_read = if format.has(Format::Ods) && !format.has(Format::Xls) {
                lower.clone()
            } else {
                read.clone()
            };
            prefixes.push((format!("{name}!"), read));
            prefixes.push((lower, lower_read));
        }
    }
    if let [first, second, ..] = known.as_slice() {
        let range = format!("{}:{}", escaped(first), escaped(second));
        let read = if bare(first) && bare(second) {
            format!("{range}!")
        } else {
            format!("'{range}'!")
        };
        prefixes.push((format!("'{range}'!"), read));
    }
    if !format.has(Format::Xls) && !format.has(Format::Ods) {
        for (written, read) in &mut prefixes {
            read.clone_from(written);
        }
    }
    prefixes
}

/// Whether XML 1.0 represents `c` (§9.0).
fn xml_char(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\r' | '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}')
        || u32::from(c) > 0xFFFF
}

/// The last row and the last column of the grid of `format` (§9.0).
fn last_cell(format: Formats) -> (u32, u16) {
    if format.has(Format::Xls) {
        (65_535, 255)
    } else {
        (1_048_575, 16_383)
    }
}

/// The Styles of a Workbook of `format`: in xls enough, half of them full
/// of colours, to pass the 56 slots of the palette (§5.3).
fn style_count(format: Formats) -> usize {
    if format.has(Format::Xls) { 24 } else { 4 }
}

/// A Style of `format`: in xls half of them with six colours, so that the
/// Workbook passes the 56 slots of the palette.
fn styles(format: Formats) -> impl Strategy<Value = Style> {
    let colorful = (style(), prop::collection::vec(color(), 6)).prop_map(|(mut style, colors)| {
        style.font.color = Some(colors[0]);
        style.fill = Some(colors[1]);
        let sides = [
            &mut style.borders.top,
            &mut style.borders.right,
            &mut style.borders.bottom,
            &mut style.borders.left,
        ];
        for (side, &color) in sides.into_iter().zip(&colors[2..]) {
            *side = Some(Border::new(BorderStyle::Thin, Some(color)));
        }
        style
    });
    let colorful_weight = u32::from(format.has(Format::Xls));
    prop_oneof![1 => style(), colorful_weight => colorful]
}

/// The parts of a Sheet of `format` whose Formulas cite the Sheets with
/// `prefixes`.
fn sheet(format: Formats, prefixes: Vec<Piece>) -> impl Strategy<Value = SheetParts> {
    let (last_row, last_column) = last_cell(format);
    let row = move || prop_oneof![4 => 0_u32..30, 1 => Just(last_row)];
    let column = move || prop_oneof![4 => 0_u16..20, 1 => Just(last_column)];
    let count = style_count(format);
    let cell = (
        content(format),
        prop::option::of(0..count),
        prop::option::weighted(0.3, formula(format, prefixes.clone())),
    );
    let csv = format.has(Format::Csv);
    let cells = prop::collection::btree_map((row(), column()), cell, 0..30).prop_filter(
        "§9.4: a csv does not start with U+FEFF, which would read back as its BOM",
        move |cells| {
            let first = cells.get(&(0, 0)).map(|((value, _), ..)| value);
            !(csv && matches!(first, Some(Owned::String(text)) if text.starts_with('\u{FEFF}')))
        },
    );
    let row_styles = prop::collection::btree_map(row(), 0..count, 0..5);
    let width = || {
        prop_oneof![
            prop::sample::select(vec![0.0, 0.5, 1.0, 8.43, 15.5, 255.0]),
            0.0_f64..=255.0,
        ]
    };
    let widths = (
        prop::collection::btree_map(column(), width(), 0..6),
        prop::option::weighted(0.4, width()),
    );
    (
        cells,
        row_styles,
        widths,
        merges(format),
        arrays(format, prefixes),
        prop_oneof![Just((0, 0)), (row(), column())],
        prop::option::of(prop::sample::select(vec![
            PageOrientation::Portrait,
            PageOrientation::Landscape,
        ])),
    )
}

/// Array Formulas of both kinds, with Values and Error Values in the other
/// Cells of their ranges (§5.2).
fn arrays(format: Formats, prefixes: Vec<Piece>) -> impl Strategy<Value = Vec<Array>> {
    let covered = prop_oneof![
        2 => value(format),
        1 => prop::sample::select(vec!["#N/A", "#DIV/0!", "#REF!"])
            .prop_map(|code| Owned::Error(ErrorValue::from_code(code))),
    ];
    let array = (
        range(format),
        prop::sample::select(vec![ArrayKind::Dynamic, ArrayKind::Classic]),
        any::<bool>(),
        (content(format), formula(format, prefixes)),
        prop::collection::vec(prop::option::of(covered), 8),
    );
    // §9.4: a csv drops the Formulas, so it takes none.
    let most = if format.has(Format::Csv) { 1 } else { 4 };
    prop::collection::vec(array, 0..most)
}

/// Writes `arrays` in `cells`, skipping those that share a Cell with one
/// before or with `merges`; in their ranges no other Formula stays.
fn place(cells: &mut BTreeMap<(u32, u16), Cell>, arrays: Vec<Array>, merges: &[CellRange]) {
    let mut taken = merges.to_vec();
    for (range, kind, ranged, ((value, rich_text), mut formula), covered) in arrays {
        // A Cell alone needs no range.
        let first = (range.first_row(), range.first_column());
        let ranged = ranged.then_some(range);
        let range = ranged
            .or_else(|| CellRange::new(first.0, first.1, first.0, first.1))
            .filter(|&range| !taken.iter().any(|&other| overlap(range, other)));
        let Some(range) = range else {
            continue;
        };
        taken.push(range);
        formula.array = Some((kind, ranged));
        let style = cells.get(&first).and_then(|cell| cell.style.clone());
        let top = Cell {
            value,
            rich_text,
            style,
            formula: Some(formula),
        };
        cells.insert(first, top);
        for (at, value) in super::positions(range).skip(1).zip(covered) {
            match value {
                Some(value) => {
                    let style = cells.get(&at).and_then(|cell| cell.style.clone());
                    let cell = Cell {
                        value,
                        rich_text: None,
                        style,
                        formula: None,
                    };
                    cells.insert(at, cell);
                }
                None => {
                    if let Some(cell) = cells.get_mut(&at) {
                        cell.formula = None;
                    }
                }
            }
        }
    }
}

/// Whether two ranges share a Cell.
fn overlap(a: CellRange, b: CellRange) -> bool {
    a.first_row() <= b.last_row()
        && b.first_row() <= a.last_row()
        && a.first_column() <= b.last_column()
        && b.first_column() <= a.last_column()
}

/// A range of up to 3 × 3 Cells, sometimes at the corner of the grid of
/// `format`.
fn range(format: Formats) -> impl Strategy<Value = CellRange> {
    let (last_row, last_column) = last_cell(format);
    prop_oneof![
        5 => (0_u32..30, 0_u16..20, 0_u32..3, 0_u16..3),
        1 => Just((last_row - 1, last_column - 1, 1, 1)),
    ]
    .prop_filter_map("a range", |(row, column, height, width)| {
        CellRange::new(row, column, row + height, column + width)
    })
}

/// Merged ranges of two Cells or more that do not overlap, one of them
/// sometimes at the corner of the grid of `format` (§5.5).
fn merges(format: Formats) -> impl Strategy<Value = Vec<CellRange>> {
    prop::collection::vec(range(format), 0..6).prop_map(|ranges| {
        let mut kept: Vec<CellRange> = Vec::new();
        for range in ranges {
            let single = range.first_row() == range.last_row()
                && range.first_column() == range.last_column();
            if !single && !kept.iter().any(|&other| overlap(range, other)) {
                kept.push(range);
            }
        }
        kept
    })
}

/// Document Properties that the writers accept (§5.6): any text XML
/// represents, dates from 1601 to 9999.
fn properties() -> impl Strategy<Value = DocumentProperties> {
    let text = || prop::option::of(property_text());
    let time = || {
        prop::option::of(
            prop_oneof![
                -11_644_473_600_i64..=253_402_300_799,
                prop::sample::select(vec![-11_644_473_600, 0, 253_402_300_799]),
            ]
            .prop_map(Timestamp::from_unix_seconds),
        )
    };
    (
        text(),
        text(),
        text(),
        text(),
        text(),
        text(),
        time(),
        time(),
        (text(), text(), text(), text()),
        prop::collection::vec((property_text(), property_value()), 0..5),
    )
        .prop_map(
            |(
                title,
                subject,
                author,
                keywords,
                description,
                last_modified_by,
                created,
                modified,
                (category, manager, company, status),
                custom,
            )| {
                let mut properties = DocumentProperties::default();
                properties.title = title;
                properties.subject = subject;
                properties.author = author;
                properties.keywords = keywords;
                properties.description = description;
                properties.last_modified_by = last_modified_by;
                properties.created = created;
                properties.modified = modified;
                properties.category = category;
                properties.manager = manager;
                properties.company = company;
                properties.status = status;
                // §5.6: the number in front makes each name different from
                // the others, and never empty.
                properties.custom = custom
                    .into_iter()
                    .enumerate()
                    .map(|(at, (name, value))| (format!("{at}{name}"), value))
                    .collect();
                properties
            },
        )
}

/// The value of a custom property that the writers accept (§5.6).
fn property_value() -> impl Strategy<Value = PropertyValue> {
    let time = -11_644_473_600_i64..=253_402_300_799;
    prop_oneof![
        property_text().prop_map(PropertyValue::String),
        any::<f64>()
            .prop_filter("finite", |number| number.is_finite())
            .prop_map(PropertyValue::Number),
        any::<i32>().prop_map(|number| PropertyValue::Number(number.into())),
        any::<bool>().prop_map(PropertyValue::Bool),
        time.prop_map(|at| PropertyValue::Timestamp(Timestamp::from_unix_seconds(at))),
    ]
}

/// Text of a Document Property: characters XML represents, with the ones
/// the writers escape more likely than chance.
fn property_text() -> impl Strategy<Value = String> {
    let special = prop::sample::select(vec!['\r', '\n', '\t', ' ', '<', '&', '_', 'x', '0']);
    let chars = prop::collection::vec(
        prop_oneof![any::<char>().prop_filter("XML", |&c| xml_char(c)), special],
        0..20,
    )
    .prop_map(String::from_iter);
    prop_oneof![
        4 => chars,
        1 => prop::sample::select(vec!["", " edge ", "_x000D_", "a\r\nb"]).prop_map(str::to_owned),
    ]
}

/// A piece of a Formula: the text written and the text it reads back with.
pub(super) type Piece = (String, String);

/// A Formula that the writers of `format` accept (§5.2), with the canonical
/// text it reads back with: function names, references, booleans and error
/// codes in uppercase, Numbers in their shortest form, the rest as written.
/// Its references take the prefixes `prefixes`. In xls (§9.2) only the
/// functions of BIFF8 with their number of arguments, no names, and the text
/// reads back with the ranges turned around.
fn formula(format: Formats, prefixes: Vec<Piece>) -> impl Strategy<Value = Formula> {
    let xls = format.has(Format::Xls);
    let constants = vec!["\"a\"\"b\"", "\"\"", "\"some text\"", "{1,2;3,4}"];
    let constant =
        prop::sample::select(constants).prop_map(|text| (text.to_owned(), text.to_owned()));
    let names = prop::sample::select(vec!["my_name", "Rate", "_total", "Name.With.Dots"])
        .prop_map(|name| (name.to_owned(), name.to_owned()));
    // §9.2: xls writes no names.
    let names_weight = u32::from(!xls);
    // §9.3: OpenFormula has no logical constants, so in ods a Bool is a
    // call and reads back as one.
    let ods = format.has(Format::Ods);
    let booleans = cased(&["TRUE", "FALSE"]).prop_map(move |(text, upper)| {
        let canonical = if ods { format!("{upper}()") } else { upper };
        (text, canonical)
    });
    let leaf = prop_oneof![
        1 => number_text(),
        1 => constant,
        1 => booleans,
        1 => cased(&["#N/A", "#DIV/0!", "#REF!"]),
        1 => reference(format, prefixes),
        names_weight => names,
    ];
    let expression = leaf.prop_recursive(3, 16, 4, move |inner| {
        let separator = prop::sample::select(vec![",", ", "]);
        let call = if xls {
            xls::call(inner.clone(), separator).boxed()
        } else {
            xlsx::call(inner.clone(), separator).boxed()
        };
        let operator = prop::sample::select(vec![
            "+", "-", "*", "/", "^", "&", "=", "<>", "<", ">", "<=", ">=",
        ]);
        let space = prop::sample::select(vec!["", " ", "\r\n"]);
        let binary = (inner.clone(), operator, space, inner.clone()).prop_map(
            |((a, a_upper), operator, space, (b, b_upper))| {
                (
                    format!("{a}{space}{operator}{space}{b}"),
                    format!("{a_upper}{space}{operator}{space}{b_upper}"),
                )
            },
        );
        prop_oneof![
            call,
            binary,
            inner
                .clone()
                .prop_map(|(text, upper)| (format!("-{text}"), format!("-{upper}"))),
            inner
                .clone()
                .prop_map(|(text, upper)| (format!("{text}%"), format!("{upper}%"))),
            inner.prop_map(|(text, upper)| (format!("({text})"), format!("({upper})"))),
        ]
    });
    expression.prop_map(move |(text, mut canonical)| {
        // §9.2: xls shows no whitespace before a `#REF!` without a Sheet.
        while xls && (canonical.contains(" #REF!") || canonical.contains("\r\n#REF!")) {
            canonical = canonical
                .replace(" #REF!", "#REF!")
                .replace("\r\n#REF!", "#REF!");
        }
        Formula {
            text: format!("={text}"),
            canonical: format!("={canonical}"),
            array: None,
        }
    })
}

/// `word` with each letter in lowercase where `bits` has a 1.
pub(super) fn with_case(word: &str, bits: u64) -> String {
    word.chars()
        .enumerate()
        .map(|(at, c)| {
            if bits >> (at % 64) & 1 == 1 {
                c.to_ascii_lowercase()
            } else {
                c
            }
        })
        .collect()
}

/// One of `words`, each letter in either case, and the word in uppercase.
pub(super) fn cased(words: &[&'static str]) -> impl Strategy<Value = Piece> + use<> {
    (prop::sample::select(words.to_vec()), any::<u64>())
        .prop_map(|(word, bits)| (with_case(word, bits), word.to_owned()))
}

/// A Number as written, and in its shortest form.
fn number_text() -> impl Strategy<Value = Piece> {
    prop::sample::select(vec![
        ("1", "1"),
        ("2.5", "2.5"),
        ("100", "100"),
        ("1E+21", "1E+21"),
        ("1E-7", "1E-7"),
        ("1.50", "1.5"),
        (".5", "0.5"),
        ("1e3", "1000"),
        ("007", "7"),
    ])
    .prop_map(|(text, canonical)| (text.to_owned(), canonical.to_owned()))
}

/// A Cell of a reference: `$` of the column, the column as written and in
/// uppercase, `$` of the row, the row.
type CellParts = (
    &'static str,
    String,
    &'static str,
    &'static str,
    &'static str,
);

/// A reference to a Cell, an area, columns or rows of the grid of `format`,
/// with or without `$` and one of `prefixes`. xlsx keeps the prefix as
/// written (§5.2); xls reads back the Sheet's own name and turns the
/// ranges written backwards around, each end of a dimension with its `$`
/// (§9.2).
fn reference(format: Formats, prefixes: Vec<Piece>) -> impl Strategy<Value = Piece> {
    let xls = format.has(Format::Xls);
    let (columns, rows) = if xls {
        (["A", "B", "Z", "AA", "IV"], ["1", "2", "10", "65536"])
    } else {
        (["A", "B", "Z", "AA", "XFD"], ["1", "2", "10", "1048576"])
    };
    // The column as written, in either case, and its word in uppercase.
    let column = move || {
        (prop::sample::select(columns.to_vec()), any::<u64>())
            .prop_map(|(word, bits)| (with_case(word, bits), word))
    };
    let row = move || prop::sample::select(rows.to_vec());
    let dollar = || prop::sample::select(vec!["", "$"]);
    let cell = move || {
        (dollar(), column(), dollar(), row())
            .prop_map(|(d1, (c, c_upper), d2, r)| (d1, c, d2, r, c_upper))
    };
    let text = |(d1, c, d2, r, _): &CellParts| format!("{d1}{c}{d2}{r}");
    let upper = |(d1, _, d2, r, c): &CellParts| format!("{d1}{c}{d2}{r}");
    let area = prop_oneof![
        cell().prop_map(move |a| (text(&a), upper(&a))),
        (cell(), cell()).prop_map(move |(a, b)| {
            let written = format!("{}:{}", text(&a), text(&b));
            if !xls {
                return (written, format!("{}:{}", upper(&a), upper(&b)));
            }
            // §9.2: each dimension from its lower end, with its `$`.
            let (c1, c2) = xls::ordered((a.4, a.0), (b.4, b.0), xls::column_index);
            let (r1, r2) = xls::ordered((a.3, a.2), (b.3, b.2), xls::row_index);
            (written, xls::area(c1, c2, r1, r2))
        }),
        (column(), column()).prop_map(move |((a, a_upper), (b, b_upper))| {
            let written = format!("{a}:{b}");
            if !xls {
                return (written, format!("{a_upper}:{b_upper}"));
            }
            // Whole columns are rows 1 to 65,536, absolute.
            let (c1, c2) = xls::ordered((a_upper, ""), (b_upper, ""), xls::column_index);
            (written, xls::area(c1, c2, ("1", "$"), ("65536", "$")))
        }),
        (row(), row()).prop_map(move |(a, b)| {
            let written = format!("{a}:{b}");
            if !xls {
                return (written.clone(), written);
            }
            // Whole rows are columns A to IV, absolute.
            let (r1, r2) = xls::ordered((a, ""), (b, ""), xls::row_index);
            (written, xls::area(("A", "$"), ("IV", "$"), r1, r2))
        }),
    ];
    let sheet = prop::sample::select(prefixes);
    let ods = format.has(Format::Ods);
    (sheet, area).prop_map(move |((written, read), (text, upper))| {
        // §9.3: in ods a 3D reference to one Cell reads back with the Cell
        // once.
        let three_d = read.contains(':');
        let upper = match upper.split_once(':') {
            Some((first, last)) if ods && three_d && first == last && is_cell(first) => {
                first.to_owned()
            }
            _ => upper,
        };
        (format!("{written}{text}"), format!("{read}{upper}"))
    })
}

/// Whether `address` is one Cell, with a column and a row (`$A$1`), not a
/// whole column or row.
fn is_cell(address: &str) -> bool {
    address.contains(|c: char| c.is_ascii_alphabetic())
        && address.contains(|c: char| c.is_ascii_digit())
}

/// A Style that the writers accept (§5.3, §9.1, §9.3), every attribute
/// present or absent.
fn style() -> impl Strategy<Value = Style> {
    let alignment = (
        prop::option::of(prop::sample::select(vec![
            HAlign::General,
            HAlign::Left,
            HAlign::Center,
            HAlign::Right,
            HAlign::Fill,
            HAlign::Justify,
            HAlign::CenterContinuous,
            HAlign::Distributed,
        ])),
        prop::option::of(prop::sample::select(vec![
            VAlign::Top,
            VAlign::Center,
            VAlign::Bottom,
            VAlign::Justify,
            VAlign::Distributed,
        ])),
        prop::option::of(any::<bool>()),
        prop::option::of(any::<bool>()),
        // §5.3: vertical text only without a rotation.
        (
            prop::option::of(-90_i16..=90),
            prop::option::of(any::<bool>()),
        )
            .prop_filter("vertical text with a rotation", |(rotation, vertical)| {
                *vertical != Some(true) || rotation.unwrap_or(0) == 0
            }),
        // §5.3: xls holds up to 15 levels in the XF record.
        prop::option::of(prop_oneof![0_u8..=16, 0_u8..=250]),
    );
    let protection = (
        prop::option::of(any::<bool>()),
        prop::option::of(any::<bool>()),
    );
    let format = prop::option::of(prop::sample::select(FORMATS.to_vec()));
    (
        font(),
        prop::option::of(color()),
        borders(),
        alignment,
        protection,
        format,
    )
        .prop_map(
            |(
                font,
                fill,
                borders,
                (h, v, wrap, shrink, (rotation, vertical), indent),
                (locked, hidden),
                format,
            )| {
                let mut style = Style::default();
                style.font = font;
                style.fill = fill;
                style.borders = borders;
                style.h_align = h;
                style.v_align = v;
                style.wrap_text = wrap;
                style.shrink_to_fit = shrink;
                style.rotation = rotation;
                style.vertical_text = vertical;
                style.indent = indent;
                style.locked = locked;
                style.hidden = hidden;
                style.number_format = format.map(|(format, _)| format.to_owned());
                style
            },
        )
}

/// A font of 1 to 31 characters and 1 to 409 points (§9.1).
fn font() -> impl Strategy<Value = Font> {
    let name = prop::sample::select(vec![
        "Calibri",
        "Arial",
        "Aptos Narrow",
        "Times New Roman",
        "X",
        "ABCDEFGHIJKLMNOPQRSTUVWXYZabcde",
        "Ünïcödé €",
    ]);
    let size = prop_oneof![
        prop::sample::select(vec![1.0, 8.0, 10.0, 10.3, 11.0, 409.0]),
        1.0_f64..=409.0,
    ];
    (
        prop::option::of(name),
        prop::option::of(size),
        prop::option::of(any::<bool>()),
        prop::option::of(any::<bool>()),
        prop::option::of(prop::sample::select(vec![
            Underline::None,
            Underline::Single,
            Underline::Double,
            Underline::SingleAccounting,
            Underline::DoubleAccounting,
        ])),
        prop::option::of(any::<bool>()),
        prop::option::of(color()),
        prop::option::of(prop::sample::select(vec![
            Script::Baseline,
            Script::Superscript,
            Script::Subscript,
        ])),
    )
        .prop_map(
            |(name, size, bold, italic, underline, strikethrough, color, script)| {
                let mut font = Font::default();
                font.name = name.map(str::to_owned);
                font.size = size;
                font.bold = bold;
                font.italic = italic;
                font.underline = underline;
                font.strikethrough = strikethrough;
                font.color = color;
                font.script = script;
                font
            },
        )
}

fn color() -> impl Strategy<Value = Color> {
    any::<(u8, u8, u8)>().prop_map(|(r, g, b)| Color::rgb(r, g, b))
}

fn borders() -> impl Strategy<Value = Borders> {
    let border = || {
        let style = prop::sample::select(vec![
            BorderStyle::Thin,
            BorderStyle::Medium,
            BorderStyle::Dashed,
            BorderStyle::Dotted,
            BorderStyle::Thick,
            BorderStyle::Double,
            BorderStyle::Hair,
            BorderStyle::MediumDashed,
            BorderStyle::DashDot,
            BorderStyle::MediumDashDot,
            BorderStyle::DashDotDot,
            BorderStyle::MediumDashDotDot,
            BorderStyle::SlantDashDot,
        ]);
        prop::option::of(
            (style, prop::option::of(color())).prop_map(|(style, color)| Border::new(style, color)),
        )
    };
    let direction = prop::sample::select(vec![
        DiagonalDirection::Up,
        DiagonalDirection::Down,
        DiagonalDirection::Both,
    ]);
    (border(), border(), border(), border(), direction, border()).prop_map(
        |(top, right, bottom, left, direction, diagonal)| {
            let mut borders = Borders::default();
            borders.top = top;
            borders.right = right;
            borders.bottom = bottom;
            borders.left = left;
            borders.diagonal = diagonal.map(|border| Diagonal::new(direction, border));
            borders
        },
    )
}

/// A Value the writer of `format` accepts, a String in some Cells with up to
/// 4 runs, also empty ones (§5.1).
fn content(format: Formats) -> impl Strategy<Value = Content> {
    let run = (0_usize..6, prop::option::of(font()));
    let runs = prop::option::weighted(0.3, prop::collection::vec(run, 1..5));
    (value(format), runs).prop_map(|(value, runs)| {
        let (Owned::String(text), Some(runs)) = (&value, runs) else {
            return (value, None);
        };
        let mut rest = text.chars();
        let last = runs.len() - 1;
        let rich_text =
            RichText::new(runs.into_iter().enumerate().map(|(index, (count, font))| {
                let count = if index == last { usize::MAX } else { count };
                let mut run = TextRun::new(rest.by_ref().take(count).collect::<String>());
                run.font = font;
                run
            }));
        (value, Some(rich_text))
    })
}

/// A Value the writer of `format` accepts.
fn value(format: Formats) -> impl Strategy<Value = Owned> {
    prop_oneof![
        Just(Owned::Empty),
        text(format).prop_map(Owned::String),
        number(format).prop_map(Owned::Number),
        any::<bool>().prop_map(Owned::Bool),
        error(format).prop_map(Owned::Error),
        a_date(format).prop_map(Owned::Date),
        date_time(format).prop_map(Owned::DateTime),
        duration().prop_map(Owned::Duration),
    ]
}

/// Any text within the limits, with the characters that the writers
/// escape (§9.1) more likely than chance; in ods only the characters of
/// XML 1.0, which has no escape for the others (§9.3).
fn text(format: Formats) -> impl Strategy<Value = String> {
    let special = prop::sample::select(vec![
        '_', 'x', '0', 'D', '\r', '\n', '\t', ' ', '\u{0}', '\u{1}', '\u{FFFE}', '<', '&', '"',
    ]);
    let ods = format.has(Format::Ods);
    let chars = prop::collection::vec(prop_oneof![any::<char>(), special], 0..20)
        .prop_map(String::from_iter)
        .prop_map(move |text| {
            if ods {
                text.chars().filter(|&c| xml_char(c)).collect()
            } else {
                text
            }
        });
    let csv_weight = u32::from(format.has(Format::Csv));
    let mut look_alikes = csv::LOOK_ALIKES.to_vec();
    if !format.serials() {
        look_alikes.extend(["5e-324", "0001-01-01", "1899-12-31 23:59:59"]);
    }
    // §9.3: the Error Value it reads back as is not one of the 7 of ods.
    if !format.has(Format::Ods) {
        look_alikes.push("#GETTING_DATA");
    }
    prop_oneof![
        4 => chars,
        1 => prop::sample::select(vec!["", "_x000D_", "_x005F_x0041_", " edge ", "\r\n", "a\rb"])
            .prop_map(str::to_owned),
        csv_weight => prop::sample::select(look_alikes).prop_map(str::to_owned),
    ]
}

/// Any finite Number: in xlsx and xls not subnormal (§9.1, §9.2), in ods
/// also subnormal (§9.3).
fn number(format: Formats) -> impl Strategy<Value = f64> {
    let subnormal_weight = u32::from(!format.serials());
    prop_oneof![
        4 => (-1_000_000_i32..1_000_000).prop_map(f64::from),
        4 => prop::num::f64::POSITIVE
            | prop::num::f64::NEGATIVE
            | prop::num::f64::NORMAL
            | prop::num::f64::ZERO,
        4 => prop::sample::select(vec![
            -0.0,
            f64::MAX,
            f64::MIN,
            f64::MIN_POSITIVE,
            1e21,
            1e-7
        ]),
        subnormal_weight => prop::num::f64::POSITIVE
            | prop::num::f64::NEGATIVE
            | prop::num::f64::SUBNORMAL,
    ]
}

/// The codes the writer of `format` writes (§5.1), also as `Other`: in
/// ods only the 7 codes of §5.1 (§9.3).
fn error(format: Formats) -> impl Strategy<Value = ErrorValue> {
    let mut codes = vec![
        "#NULL!", "#DIV/0!", "#VALUE!", "#REF!", "#NAME?", "#NUM!", "#N/A",
    ];
    if !format.has(Format::Ods) {
        codes.push("#GETTING_DATA");
    }
    (prop::sample::select(codes), any::<bool>()).prop_map(|(code, other)| {
        if other {
            ErrorValue::Other(code.to_owned())
        } else {
            ErrorValue::from_code(code)
        }
    })
}

/// A date of the 1900 Date System, from 1900-01-01 to 9999-12-31 (§5.1),
/// with its edges more likely than chance; in ods any date of the model,
/// from the year 1 (§9.3).
fn a_date(format: Formats) -> impl Strategy<Value = Date> {
    let first = if format.serials() { 1900 } else { 1 };
    let mut edges = vec![
        date(1900, 1, 1),
        date(1900, 2, 28),
        date(1900, 3, 1),
        date(2079, 6, 6),
        date(9999, 12, 31),
    ];
    if !format.serials() {
        edges.extend([date(1, 1, 1), date(1899, 12, 31), date(1600, 2, 29)]);
    }
    prop_oneof![
        4 => (first..=9999_u16, 1_u8..=12, 1_u8..=31)
            .prop_filter_map("a valid date", |(y, m, d)| Date::new(y, m, d)),
        1 => prop::sample::select(edges),
    ]
}

fn date_time(format: Formats) -> impl Strategy<Value = DateTime> {
    let time = prop_oneof![
        4 => (0_u8..24, 0_u8..60, 0_u8..60, 0_u32..1_000_000),
        1 => prop::sample::select(vec![(0, 0, 0, 0), (0, 0, 0, 1), (23, 59, 59, 999_999)]),
    ];
    (a_date(format), time).prop_filter_map("a valid time", |(date, (h, m, s, us))| {
        DateTime::new(date, h, m, s, us)
    })
}

fn duration() -> impl Strategy<Value = Duration> {
    prop_oneof![
        4 => (-1_000_000_000_000_i64..1_000_000_000_000).prop_map(Duration::from_micros),
        1 => any::<i64>().prop_map(Duration::from_micros),
        1 => prop::sample::select(vec![0, 1, -1, i64::MAX, i64::MIN]).prop_map(Duration::from_micros),
    ]
}
