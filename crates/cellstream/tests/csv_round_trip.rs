//! The round trip of spec §12 for the csv: what `csv::Writer` writes,
//! `csv::Reader` reads back with Type Inference as the same Values, with
//! the same options, but for the losses that spec §9.4 declares.

use std::collections::BTreeMap;

use cellstream::csv::{Reader, Writer};
use cellstream::{
    CellInput, CsvOptions, Date, DateTime, Duration, ErrorValue, LineEnding, ReadOptions, Style,
    Value, WriteOptions,
};
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

/// A Number compared bit for bit, so that `-0` and `0` differ.
#[derive(Clone, Copy)]
struct Bits(f64);

impl PartialEq for Bits {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl std::fmt::Debug for Bits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

/// A [`Value`] that owns its text.
#[derive(Debug, Clone, PartialEq)]
enum Owned {
    Empty,
    String(String),
    Number(Bits),
    Bool(bool),
    Error(ErrorValue),
    Date(Date),
    DateTime(DateTime),
    Duration(Duration),
}

impl Owned {
    fn from_value(value: &Value<'_>) -> Result<Self, String> {
        Ok(match value {
            Value::Empty => Self::Empty,
            Value::String(text) => Self::String((*text).to_owned()),
            Value::Number(number) => Self::Number(Bits(*number)),
            Value::Bool(bool) => Self::Bool(*bool),
            Value::Error(error) => Self::Error(error.clone()),
            Value::Date(date) => Self::Date(*date),
            Value::DateTime(date_time) => Self::DateTime(*date_time),
            Value::Duration(duration) => Self::Duration(*duration),
            other => return Err(format!("a Value the round trip does not know: {other:?}")),
        })
    }

    fn as_value(&self) -> Value<'_> {
        match self {
            Self::Empty => Value::Empty,
            Self::String(text) => Value::String(text),
            Self::Number(number) => Value::Number(number.0),
            Self::Bool(bool) => Value::Bool(*bool),
            Self::Error(error) => Value::Error(error.clone()),
            Self::Date(date) => Value::Date(*date),
            Self::DateTime(date_time) => Value::DateTime(*date_time),
            Self::Duration(duration) => Value::Duration(*duration),
        }
    }
}

/// The csv options of a round trip, which give the `CsvOptions` of the
/// writer and of the reader.
#[derive(Debug, Clone)]
struct Options {
    delimiter: Option<char>,
    enclosure: char,
    escape: Option<char>,
    encoding: &'static str,
    line_ending: LineEnding,
    sep_line: bool,
    bom: bool,
    decimal_separator: char,
    escape_formulas: bool,
}

impl Options {
    /// The options of the writer.
    fn write(&self) -> CsvOptions {
        let mut csv = self.read().sep_line(self.sep_line).bom(self.bom);
        csv = csv
            .line_ending(self.line_ending)
            .escape_formulas(self.escape_formulas);
        if let Some(delimiter) = self.delimiter {
            csv = csv.delimiter(delimiter);
        }
        csv
    }

    /// The options of the reader, with Type Inference; with `sepLine`
    /// the delimiter comes from the `sep=` line.
    fn read(&self) -> CsvOptions {
        let mut csv = CsvOptions::default()
            .enclosure(self.enclosure)
            .encoding(self.encoding)
            .decimal_separator(self.decimal_separator)
            .infer_types(true);
        if let Some(escape) = self.escape {
            csv = csv.escape(escape);
        }
        if let (Some(delimiter), false) = (self.delimiter, self.sep_line) {
            csv = csv.delimiter(delimiter);
        }
        csv
    }
}

/// A Cell as written: its Value or, with a Formula, its Cached Result, and
/// whether it has a Style of its own.
#[derive(Debug, Clone)]
struct Input {
    value: Owned,
    formula: bool,
    styled: bool,
}

type Cells<T> = BTreeMap<(u32, u16), T>;

/// Writes `cells` with `options`, in a Sheet with a name and widths that
/// the csv drops, and reads back the Values of the present Cells.
fn round_trip(options: &Options, cells: &Cells<Input>) -> Result<Cells<Owned>, TestCaseError> {
    let fail =
        |step: &str, error: cellstream::Error| TestCaseError::fail(format!("{step}: {error}"));
    let write = WriteOptions::default().csv(options.write());
    let mut writer = Writer::create(Vec::new(), write).map_err(|e| fail("create", e))?;
    writer
        .start_sheet("Data", &[(0, 20.0)])
        .map_err(|e| fail("start_sheet", e))?;
    let mut bold = Style::default();
    bold.font.bold = Some(true);
    let style = writer.add_style(bold).map_err(|e| fail("add_style", e))?;
    let mut rows: BTreeMap<u32, Vec<(u16, CellInput<'_>)>> = BTreeMap::new();
    for (&(row, column), cell) in cells {
        let mut input = CellInput::new(cell.value.as_value());
        if cell.formula {
            input = input.with_formula("SUM(A1:B2)");
        }
        if cell.styled {
            input = input.with_style(style);
        }
        rows.entry(row).or_default().push((column, input));
    }
    for (row, cells) in rows {
        writer
            .add_row(row, cells, None)
            .map_err(|e| fail("add_row", e))?;
    }
    let bytes = writer.finish().map_err(|e| fail("finish", e))?;

    let read = ReadOptions::default().csv(options.read());
    let mut reader = Reader::open(bytes.as_slice(), read).map_err(|e| fail("open", e))?;
    reader
        .select_sheet(0)
        .map_err(|e| fail("select_sheet", e))?;
    let mut out = BTreeMap::new();
    while let Some(row) = reader.next_row().map_err(|e| fail("next_row", e))? {
        for (column, cell) in row.cells() {
            let value = Owned::from_value(&cell.value()).map_err(TestCaseError::fail)?;
            out.insert((row.index(), column), value);
        }
    }
    Ok(out)
}

/// What the reader gives back of `cells` (spec §9.4): the Value, or the
/// Cached Result of a Formula, without Style; a String with `'` in front
/// where `escapeFormulas` puts it; no Cell for an Empty Value or an empty
/// String.
fn normalize(options: &Options, cells: &Cells<Input>) -> Cells<Owned> {
    cells
        .iter()
        .filter_map(|(&at, cell)| {
            let value = match &cell.value {
                Owned::Empty => return None,
                Owned::String(text) if text.is_empty() => return None,
                Owned::String(text)
                    if options.escape_formulas
                        && text.starts_with(['=', '+', '-', '@', '\t', '\r']) =>
                {
                    Owned::String(format!("'{text}"))
                }
                value => value.clone(),
            };
            Some((at, value))
        })
        .collect()
}

/// The encodings of the round trip: whether they are Unicode, so that
/// they represent any character and take a BOM.
const ENCODINGS: [(&str, bool); 7] = [
    ("UTF-8", true),
    ("UTF-16LE", true),
    ("UTF-16BE", true),
    ("utf-32le", true),
    ("utf-32be", true),
    ("windows-1252", false),
    ("Shift_JIS", false),
];

/// Valid options (spec §9.4): delimiter, enclosure and escape always
/// differ, a BOM only with a Unicode encoding.
fn options() -> impl Strategy<Value = (Options, bool)> {
    let delimiter = prop::sample::select(vec![None, Some(','), Some(';'), Some('\t'), Some('|')]);
    let line_ending = prop::sample::select(vec![LineEnding::CrLf, LineEnding::Lf, LineEnding::Cr]);
    (
        delimiter,
        prop::sample::select(vec!['"', '\'']),
        prop::sample::select(vec![None, Some('\\')]),
        prop::sample::select(ENCODINGS.to_vec()),
        line_ending,
        any::<[bool; 3]>(),
        prop::sample::select(vec!['.', ',']),
    )
        .prop_map(
            |(delimiter, enclosure, escape, (encoding, unicode), line_ending, flags, decimal)| {
                let [sep_line, bom, escape_formulas] = flags;
                let options = Options {
                    delimiter,
                    enclosure,
                    escape,
                    encoding,
                    line_ending,
                    sep_line,
                    bom: bom && unicode,
                    decimal_separator: decimal,
                    escape_formulas,
                };
                (options, unicode)
            },
        )
}

/// The first characters of the forms that Type Inference recognises
/// (spec §9.4), and the BOM, that the writer refuses at the start of the
/// file.
const INFERABLE_START: &str = "0123456789-tTfF#\u{FEFF}";

/// A String that reads back as a String: one that does not start like a
/// form that Type Inference recognises, or one with a space in front,
/// which prevents it (spec §9.4). With the characters that the writer
/// quotes or escapes more likely than chance; outside Unicode, ASCII only.
fn text(unicode: bool) -> impl Strategy<Value = String> {
    let any_char = if unicode {
        any::<char>().boxed()
    } else {
        (0_u8..=0x7F).prop_map(char::from).boxed()
    };
    let special = prop::sample::select(vec![
        ',', ';', '\t', '|', '"', '\'', '\\', '\r', '\n', ' ', '=', '+', '@', '-', '.', 'E', ':',
    ]);
    let chars =
        prop::collection::vec(prop_oneof![any_char, special], 0..12).prop_map(String::from_iter);
    let known = prop::sample::select(vec![
        "", "ID", "ID;x", "sep=;", "SEP=,", "sep=", "a\"b", "=1+2", "@x", "\r\n", "x ",
    ])
    .prop_map(str::to_owned);
    let plain = prop_oneof![3 => chars, 1 => known]
        .prop_filter("a String that is not inferred", |text| {
            !text.starts_with(|c| INFERABLE_START.contains(c))
        });
    let spaced = prop::collection::vec(any::<char>(), 0..8).prop_map(move |chars| {
        let text: String = chars.into_iter().collect();
        format!(" {text}")
    });
    let spaced = spaced.prop_map(move |text| {
        if unicode {
            text
        } else {
            text.chars().filter(char::is_ascii).collect()
        }
    });
    prop_oneof![4 => plain, 1 => spaced]
}

/// Any finite Number, subnormals too (spec §9.4).
fn number() -> impl Strategy<Value = f64> {
    prop_oneof![
        (-1_000_000_i32..1_000_000).prop_map(f64::from),
        prop::num::f64::POSITIVE
            | prop::num::f64::NEGATIVE
            | prop::num::f64::NORMAL
            | prop::num::f64::SUBNORMAL
            | prop::num::f64::ZERO,
        prop::sample::select(vec![
            -0.0,
            f64::MAX,
            f64::MIN,
            f64::MIN_POSITIVE,
            5e-324,
            1e21,
            1e-7,
            9_007_199_254_740_992.0,
            9_007_199_254_740_994.0,
        ]),
    ]
}

/// The known Error Values of §5.1.
fn error() -> impl Strategy<Value = ErrorValue> {
    let codes = vec![
        "#NULL!",
        "#DIV/0!",
        "#VALUE!",
        "#REF!",
        "#NAME?",
        "#NUM!",
        "#N/A",
        "#GETTING_DATA",
    ];
    prop::sample::select(codes).prop_map(ErrorValue::from_code)
}

/// A date of the model, from 0001-01-01 to 9999-12-31 (spec §9.4 Q15).
fn a_date() -> impl Strategy<Value = Date> {
    (1_u16..=9999, 1_u8..=12, 1_u8..=31)
        .prop_filter_map("a valid date", |(y, m, d)| Date::new(y, m, d))
}

fn date_time() -> impl Strategy<Value = DateTime> {
    let time = prop_oneof![
        4 => (0_u8..24, 0_u8..60, 0_u8..60, 0_u32..1_000_000),
        1 => prop::sample::select(vec![(0, 0, 0, 0), (0, 0, 0, 1), (23, 59, 59, 999_999)]),
    ];
    (a_date(), time).prop_filter_map("a valid time", |(date, (h, m, s, us))| {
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

fn value(unicode: bool) -> impl Strategy<Value = Owned> {
    prop_oneof![
        Just(Owned::Empty),
        text(unicode).prop_map(Owned::String),
        number().prop_map(|number| Owned::Number(Bits(number))),
        any::<bool>().prop_map(Owned::Bool),
        error().prop_map(Owned::Error),
        a_date().prop_map(Owned::Date),
        date_time().prop_map(Owned::DateTime),
        duration().prop_map(Owned::Duration),
    ]
}

/// Valid options and the Cells of a Sheet, some with a Formula or a Style,
/// in sparse rows and columns.
fn case() -> impl Strategy<Value = (Options, Cells<Input>)> {
    options().prop_flat_map(|(options, unicode)| {
        let input = (value(unicode), prop::bool::weighted(0.2), any::<bool>()).prop_map(
            |(value, formula, styled)| Input {
                value,
                formula,
                styled,
            },
        );
        let cells = prop::collection::btree_map((0_u32..30, 0_u16..20), input, 0..40);
        (Just(options), cells)
    })
}

proptest! {
    // Spec §12, round trip, and §9.4: a csv written by `csv::Writer`
    // reads back with Type Inference as the Values it wrote, with any
    // valid options: delimiter (also from the `sep=` line), enclosure,
    // escape, encoding and BOM, line ending, decimal separator. The losses
    // are those of §9.4: an empty String is no Cell, `escapeFormulas` puts
    // `'` in the value, a Formula reads back as its Cached Result, Styles
    // are dropped. Strings that look like another type are left out here.
    #[test]
    fn a_csv_reads_back_what_it_wrote((options, cells) in case()) {
        let read = round_trip(&options, &cells)?;
        prop_assert_eq!(normalize(&options, &cells), read, "options {:?}", options);
    }
}

/// What a String in A1 reads back as through the round trip, with the
/// default options.
fn string_reads_back(text: &str) -> Result<Cells<Owned>, TestCaseError> {
    let options = Options {
        delimiter: None,
        enclosure: '"',
        escape: None,
        encoding: "UTF-8",
        line_ending: LineEnding::CrLf,
        sep_line: false,
        bom: false,
        decimal_separator: '.',
        escape_formulas: false,
    };
    let cell = Input {
        value: Owned::String(text.to_owned()),
        formula: false,
        styled: false,
    };
    round_trip(&options, &BTreeMap::from([((0, 0), cell)]))
}

/// A1 holding `value`.
fn a1(value: Owned) -> Cells<Owned> {
    BTreeMap::from([((0, 0), value)])
}

// Spec §9.4, §15 Fase 5: the loss that the round trip allows and
// documents. A String that has the form of another Value reads back as
// that Value with Type Inference.
#[test]
fn a_string_that_looks_like_another_value_reads_back_as_it() {
    let date = Date::new(2024, 3, 1).unwrap();
    let cases = [
        ("1", Owned::Number(Bits(1.0))),
        ("-0", Owned::Number(Bits(-0.0))),
        ("1e3", Owned::Number(Bits(1000.0))),
        ("true", Owned::Bool(true)),
        ("FALSE", Owned::Bool(false)),
        ("#n/a", Owned::Error(ErrorValue::from_code("#N/A"))),
        ("2024-03-01", Owned::Date(date)),
        (
            "2024-03-01T13:45:00",
            Owned::DateTime(DateTime::new(date, 13, 45, 0, 0).unwrap()),
        ),
        (
            "0:30:00",
            Owned::Duration(Duration::from_micros(1_800_000_000)),
        ),
    ];
    for (text, expected) in cases {
        assert_eq!(string_reads_back(text).unwrap(), a1(expected), "{text:?}");
    }
}

// Spec §9.4: the Strings just outside those forms stay Strings: leading
// zeros, an unknown error code, a time without seconds, a space around.
#[test]
fn a_string_outside_the_forms_reads_back_as_a_string() {
    for text in ["01", "#FOO", "12:30", " 1", "TRUE ", "2024-03-01Z"] {
        let expected = a1(Owned::String(text.to_owned()));
        assert_eq!(string_reads_back(text).unwrap(), expected, "{text:?}");
    }
}
