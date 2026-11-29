//! ods data style → Number Format (spec §5.3.1; ODF 1.4 Part 3 §16.29).

use std::collections::BTreeMap;
use std::io::BufRead;

use super::ods::COLORS;
use crate::Result;
use crate::memory::{Charge, MemoryBudget};
use crate::xml_reader::{Element, XmlEvent, XmlReader};

/// The namespace of the data styles (ODF 1.4 Part 3 §16.29).
const NUMBER_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0";
/// The namespace of `style:name` and `style:map`.
const STYLE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";
/// The largest count of a data style that the translator reads: a Number
/// Format holds at most 255 characters ([MS-XLS] 2.4.126).
const MAX_COUNT: usize = 255;

/// The namespace of `fo:color`.
const FO_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0";
/// The namespace of the extensions of LibreOffice.
const LOEXT_NS: &str = "urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0";

/// The data styles of an ods by name, as the reader meets them in
/// `styles.xml` and `content.xml`, each already in Excel syntax.
#[derive(Debug, Default)]
pub(crate) struct DataStyles {
    styles: BTreeMap<String, Option<String>>,
    /// The bytes of `styles` in the Memory Budget.
    charge: Charge,
}

/// The element that opens a data style, with what the translator needs of
/// its attributes.
#[derive(Debug)]
pub(crate) struct Opening {
    name: String,
    /// Whether it is a `number:percentage-style` (§16.29.10).
    percentage: bool,
    /// Whether it is a `number:time-style` that counts past 24 hours or
    /// 60 minutes (§19.369).
    elapsed: bool,
}

impl DataStyles {
    /// The opening of a data style if `element` opens one (ODF 1.4 Part 3
    /// §16.29), `None` otherwise.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for attributes that are not well
    /// formed.
    pub(crate) fn opening(element: &Element<'_>) -> Result<Option<Opening>> {
        let percentage = element.is(NUMBER_NS, "percentage-style");
        let time = element.is(NUMBER_NS, "time-style");
        if !(percentage
            || time
            || element.is(NUMBER_NS, "number-style")
            || element.is(NUMBER_NS, "currency-style")
            || element.is(NUMBER_NS, "text-style")
            || element.is(NUMBER_NS, "date-style"))
        {
            return Ok(None);
        }
        let elapsed = time
            && element
                .attribute(Some(NUMBER_NS), "truncate-on-overflow")?
                .is_some_and(|truncate| truncate == "false");
        let name = element.attribute(Some(STYLE_NS), "name")?;
        Ok(name.map(|name| Opening {
            name: name.into_owned(),
            percentage,
            elapsed,
        }))
    }

    /// Reads the data style that `opening` opened from `xml`, up to the end
    /// of its element, which `xml` has just returned.
    ///
    /// # Errors
    ///
    /// The errors of [`XmlReader::next`], and
    /// [`crate::ErrorKind::MemoryBudgetExceeded`] if the style does not fit
    /// in `budget`.
    pub(crate) fn read<B: BufRead>(
        &mut self,
        opening: Opening,
        xml: &mut XmlReader<B>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut depth = 0_usize;
        let mut nodes = Vec::new();
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    if depth == 0 {
                        nodes.push(Node::of(&element)?);
                    } else if let (1, Some(Node::Number { embedded, .. })) =
                        (depth, nodes.last_mut())
                    {
                        // §16.29.4: text at a position within the number.
                        let position = element
                            .attribute(Some(NUMBER_NS), "position")?
                            .and_then(|position| position.parse().ok())
                            .filter(|&position| position <= MAX_COUNT);
                        match position {
                            Some(position) if element.is(NUMBER_NS, "embedded-text") => {
                                embedded.push((position, String::new()));
                            }
                            _ => {
                                if let Some(last) = nodes.last_mut() {
                                    *last = Node::Unknown;
                                }
                            }
                        }
                    }
                    depth += 1;
                }
                XmlEvent::End if depth == 0 => break,
                XmlEvent::End => depth -= 1,
                XmlEvent::Text(text) => match (depth, nodes.last_mut()) {
                    (
                        1,
                        Some(Node::Text(content) | Node::Fill(content) | Node::Currency(content)),
                    ) => {
                        content.push_str(&text);
                    }
                    (2, Some(Node::Number { embedded, .. })) => {
                        if let Some((_, content)) = embedded.last_mut() {
                            content.push_str(&text);
                        }
                    }
                    _ => {}
                },
                XmlEvent::Other | XmlEvent::Eof => {}
            }
        }
        let section = section(&nodes, &opening);
        self.charge.add(
            budget,
            opening.name.len() + section.as_ref().map_or(0, String::len),
        )?;
        self.styles.insert(opening.name, section);
        Ok(())
    }

    /// The Number Format of the data style `name`, `General` for a style
    /// that is missing or that the translator cannot read (spec §5.3.1).
    pub(crate) fn number_format(&self, name: &str) -> String {
        self.styles
            .get(name)
            .cloned()
            .flatten()
            .unwrap_or_else(|| "General".to_owned())
    }

    /// Gives back to `budget` what the styles hold.
    pub(crate) fn release(&mut self, budget: &mut MemoryBudget) {
        self.styles.clear();
        self.charge.clear(budget);
    }
}

/// A child of a data style, with what the translator needs of it.
#[derive(Debug)]
enum Node {
    /// `<number:number>` (ODF 1.4 Part 3 §16.29.3) without
    /// `number:decimal-places`, which shows as many decimals as it needs.
    General,
    /// `<number:number>` (ODF 1.4 Part 3 §16.29.3).
    Number {
        decimal_places: usize,
        min_decimal_places: usize,
        min_integer_digits: usize,
        grouping: bool,
        /// The powers of 1000 of `number:display-factor` (§19.346).
        scale: usize,
        /// `<number:embedded-text>` (§16.29.4): the position and the text.
        embedded: Vec<(usize, String)>,
    },
    /// `<number:scientific-number>` (§16.29.6).
    Scientific {
        decimal_places: usize,
        min_decimal_places: usize,
        min_integer_digits: usize,
        exponent_interval: usize,
        min_exponent_digits: usize,
        forced_exponent_sign: bool,
    },
    /// `<number:fraction>` (§16.29.7).
    Fraction {
        /// `None` without an integer part (§19.355).
        min_integer_digits: Option<usize>,
        min_numerator_digits: usize,
        /// A fixed denominator (§19.345), which leaves out the digits.
        denominator_value: Option<u64>,
        min_denominator_digits: usize,
    },
    /// `<number:text>` (§16.29.27).
    Text(String),
    /// `<number:text-content>` (§16.29.28), the text of the Cell.
    TextContent,
    /// `<number:fill-character>` (§16.29.5).
    Fill(String),
    /// `<number:currency-symbol>` (§16.29.9).
    Currency(String),
    /// A part of a date or a time (§16.29.12–§16.29.22): `number:style`
    /// long, and `number:textual` for a month.
    Date {
        unit: Unit,
        long: bool,
        textual: bool,
        /// The decimals of the seconds (§19.343.3).
        decimals: usize,
    },
    /// `<number:am-pm>` (§16.29.23).
    AmPm,
    /// The name of the colour of `<style:text-properties>` (§16.29.29),
    /// `None` for one that none of the 8 names of Excel has.
    Color(Option<&'static str>),
    /// An element the translator cannot read.
    Unknown,
}

impl Node {
    fn of(element: &Element<'_>) -> Result<Self> {
        // A count from the file beyond MAX_COUNT makes the node unreadable.
        let too_big = std::cell::Cell::new(false);
        let node = Self::read_element(element, &|local| {
            let count = element
                .attribute(Some(NUMBER_NS), local)?
                .and_then(|value| value.parse::<usize>().ok());
            too_big.set(too_big.get() || count.is_some_and(|count| count > MAX_COUNT));
            Ok(count)
        })?;
        Ok(if too_big.get() { Self::Unknown } else { node })
    }

    fn read_element(
        element: &Element<'_>,
        count: &dyn Fn(&str) -> Result<Option<usize>>,
    ) -> Result<Self> {
        let flag = |local: &str| -> Result<bool> {
            Ok(element
                .attribute(Some(NUMBER_NS), local)?
                .is_some_and(|value| value == "true"))
        };
        let grouping = flag("grouping")?;
        Ok(if element.is(NUMBER_NS, "number") {
            let Some(decimal_places) = count("decimal-places")? else {
                return Ok(Self::General);
            };
            // §19.356.2: without a minimum, an empty replacement shows no
            // decimals for an integer, any other all of them.
            let replaced = element
                .attribute(Some(NUMBER_NS), "decimal-replacement")?
                .is_some_and(|value| value.is_empty());
            let factor = element.attribute(Some(NUMBER_NS), "display-factor")?;
            let Some(scale) = factor.as_deref().map_or(Some(0), thousands) else {
                return Ok(Self::Unknown);
            };
            // The `?` of LibreOffice (spec §5.3.1).
            let blank = element
                .attribute(Some(LOEXT_NS), "max-blank-integer-digits")?
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            Self::Number {
                decimal_places,
                min_decimal_places: count("min-decimal-places")?.unwrap_or(if replaced {
                    0
                } else {
                    decimal_places
                }),
                min_integer_digits: count("min-integer-digits")?
                    .unwrap_or(0)
                    .saturating_sub(blank),
                grouping,
                scale,
                embedded: Vec::new(),
            }
        } else if element.is(NUMBER_NS, "scientific-number") {
            // Excel groups no scientific number.
            let Some(decimal_places) = count("decimal-places")?.filter(|_| !grouping) else {
                return Ok(Self::Unknown);
            };
            Self::Scientific {
                decimal_places,
                min_decimal_places: count("min-decimal-places")?.unwrap_or(decimal_places),
                min_integer_digits: count("min-integer-digits")?.unwrap_or(0),
                exponent_interval: count("exponent-interval")?.unwrap_or(1),
                min_exponent_digits: count("min-exponent-digits")?.unwrap_or(1),
                forced_exponent_sign: element
                    .attribute(Some(NUMBER_NS), "forced-exponent-sign")?
                    .is_none_or(|value| value == "true"),
            }
        } else if element.is(NUMBER_NS, "fraction") {
            let value = element.attribute(Some(NUMBER_NS), "denominator-value")?;
            // Excel groups no fraction.
            let denominator_value = match value.map(|value| value.parse::<u64>()) {
                _ if grouping => return Ok(Self::Unknown),
                None => None,
                Some(Ok(value)) if value > 0 => Some(value),
                Some(_) => return Ok(Self::Unknown),
            };
            Self::Fraction {
                min_integer_digits: count("min-integer-digits")?,
                min_numerator_digits: count("min-numerator-digits")?.unwrap_or(1),
                denominator_value,
                min_denominator_digits: count("min-denominator-digits")?.unwrap_or(1),
            }
        } else if element.is(NUMBER_NS, "text") {
            Self::Text(String::new())
        } else if element.is(NUMBER_NS, "text-content") {
            Self::TextContent
        } else if element.is(NUMBER_NS, "fill-character") {
            Self::Fill(String::new())
        } else if element.is(NUMBER_NS, "currency-symbol") {
            Self::Currency(String::new())
        } else if let Some(&(_, unit)) =
            UNITS.iter().find(|(local, _)| element.is(NUMBER_NS, local))
        {
            // §19.341: Excel has no calendar but the Gregorian one here.
            if element.attribute(Some(NUMBER_NS), "calendar")?.is_some() {
                return Ok(Self::Unknown);
            }
            let long = element
                .attribute(Some(NUMBER_NS), "style")?
                .is_some_and(|style| style == "long");
            Self::Date {
                unit,
                long,
                textual: flag("textual")?,
                decimals: count("decimal-places")?.unwrap_or(0),
            }
        } else if element.is(NUMBER_NS, "am-pm") {
            Self::AmPm
        } else if element.is(STYLE_NS, "text-properties") {
            let color = element.attribute(Some(FO_NS), "color")?;
            Self::Color(color.and_then(|color| {
                COLORS
                    .iter()
                    .find(|(_, rgb)| rgb.eq_ignore_ascii_case(&color))
                    .map(|&(name, _)| name)
            }))
        } else {
            Self::Unknown
        })
    }
}

/// A part of a date or a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Year,
    Month,
    Day,
    DayOfWeek,
    Hours,
    Minutes,
    Seconds,
}

/// The elements of the parts of a date or a time.
const UNITS: [(&str, Unit); 7] = [
    ("year", Unit::Year),
    ("month", Unit::Month),
    ("day", Unit::Day),
    ("day-of-week", Unit::DayOfWeek),
    ("hours", Unit::Hours),
    ("minutes", Unit::Minutes),
    ("seconds", Unit::Seconds),
];

/// The powers of 1000 that make `factor`, a `number:display-factor`, or
/// `None` if it is not one: Excel divides only by 1000 for each trailing
/// comma.
fn thousands(factor: &str) -> Option<usize> {
    let factor: f64 = factor.parse().ok()?;
    let mut power = 1.0;
    for scale in 0..=7 {
        // Powers of 1000 up to 10^21 are exact in an f64.
        #[expect(clippy::float_cmp, reason = "exact powers of 1000")]
        if factor == power {
            return Some(scale);
        }
        power *= 1000.0;
    }
    None
}

/// The section in Excel syntax of the data style `opening` with `nodes`,
/// `None` if the translator cannot read one of them. In a percentage
/// style, `%` is the percent sign.
fn section(nodes: &[Node], opening: &Opening) -> Option<String> {
    let units: Vec<Unit> = nodes
        .iter()
        .filter_map(|node| match node {
            Node::Date { unit, .. } => Some(*unit),
            _ => None,
        })
        .collect();
    let mut code = 0;
    let mut out = String::new();
    let mut text = String::new();
    let flush = |out: &mut String, text: &mut String| {
        if opening.percentage {
            let mut pieces = text.split('%').map(str::to_owned).peekable();
            while let Some(mut piece) = pieces.next() {
                push_text(out, &mut piece);
                if pieces.peek().is_some() {
                    out.push('%');
                }
            }
            text.clear();
        } else {
            push_text(out, text);
        }
    };
    for node in nodes {
        if let Node::Text(content) = node {
            text.push_str(content);
            continue;
        }
        flush(&mut out, &mut text);
        match node {
            Node::Text(_) | Node::Color(None) => {}
            // Excel names the colour first.
            Node::Color(Some(name)) => out.insert_str(0, &format!("[{name}]")),
            Node::Fill(content) => {
                if let Some(c) = content.chars().next() {
                    out.push('*');
                    out.push(c);
                }
            }
            Node::TextContent => out.push('@'),
            // An empty symbol is the default of the language (user
            // decision, 6.8); `[$...]` ends a symbol at `-` or `]`.
            Node::Currency(symbol) => {
                if symbol.trim().is_empty() || symbol.contains(['-', ']']) {
                    return None;
                }
                out.push_str("[$");
                out.push_str(symbol);
                out.push(']');
            }
            Node::Date { .. } => {
                push_date(&mut out, node, &units, code, opening.elapsed)?;
                code += 1;
            }
            Node::AmPm => out.push_str("AM/PM"),
            Node::General => out.push_str("General"),
            Node::Number { .. } | Node::Scientific { .. } | Node::Fraction { .. } => {
                push_digits(&mut out, node);
            }
            Node::Unknown => return None,
        }
    }
    flush(&mut out, &mut text);
    Some(out)
}

/// The code of `node`, the part `code` of a date or time with `units`;
/// the first of an `elapsed` time between brackets. Excel reads `m` as
/// the minute right after an hour or right before a second, as the month
/// elsewhere ([ECMA-376] Part 1 §18.8.31): `None` for a minute or a month
/// that it would read as the other, and for an elapsed time with a date.
fn push_date(
    out: &mut String,
    node: &Node,
    units: &[Unit],
    code: usize,
    elapsed: bool,
) -> Option<()> {
    let Node::Date {
        unit,
        long,
        textual,
        decimals,
    } = node
    else {
        return None;
    };
    let minute = code
        .checked_sub(1)
        .and_then(|before| units.get(before))
        .is_some_and(|&before| before == Unit::Hours)
        || units.get(code + 1) == Some(&Unit::Seconds);
    let date = |unit: &Unit| matches!(unit, Unit::Year | Unit::Month | Unit::Day | Unit::DayOfWeek);
    let bracket = elapsed && code == 0;
    if (elapsed && units.iter().any(date))
        || (*unit == Unit::Minutes && !minute && !bracket)
        || (*unit == Unit::Month && minute)
    {
        return None;
    }
    let codes = match (unit, long, textual) {
        (Unit::Year, false, _) => "yy",
        (Unit::Year, true, _) => "yyyy",
        (Unit::Month, false, false) | (Unit::Minutes, false, _) => "m",
        (Unit::Month, true, false) | (Unit::Minutes, true, _) => "mm",
        (Unit::Month, false, true) => "mmm",
        (Unit::Month, true, true) => "mmmm",
        (Unit::Day, false, _) => "d",
        (Unit::Day, true, _) => "dd",
        (Unit::DayOfWeek, false, _) => "ddd",
        (Unit::DayOfWeek, true, _) => "dddd",
        (Unit::Hours, false, _) => "h",
        (Unit::Hours, true, _) => "hh",
        (Unit::Seconds, false, _) => "s",
        (Unit::Seconds, true, _) => "ss",
    };
    if bracket {
        out.push('[');
        out.push_str(codes);
        out.push(']');
    } else {
        out.push_str(codes);
    }
    if *unit == Unit::Seconds && *decimals > 0 {
        out.push('.');
        out.push_str(&"0".repeat(*decimals));
    }
    Some(())
}

/// The placeholders of a number, a scientific number or a fraction.
fn push_digits(out: &mut String, node: &Node) {
    match node {
        Node::Number {
            decimal_places,
            min_decimal_places,
            min_integer_digits,
            grouping,
            scale,
            embedded,
        } => {
            push_integer(out, *min_integer_digits, *grouping, embedded);
            // The text at position 0 follows the integer digits: before
            // the decimals, after the scale without them.
            let mut last = embedded
                .iter()
                .filter(|(position, _)| *position == 0)
                .map(|(_, content)| content.as_str())
                .collect::<String>();
            if *decimal_places > 0 {
                push_text(out, &mut last);
            }
            push_decimals(out, *decimal_places, *min_decimal_places);
            out.push_str(&",".repeat(*scale));
            push_text(out, &mut last);
        }
        Node::Scientific {
            decimal_places,
            min_decimal_places,
            min_integer_digits,
            exponent_interval,
            min_exponent_digits,
            forced_exponent_sign,
        } => {
            // §19.347: the integer placeholders are the interval.
            let len = (*exponent_interval).max(*min_integer_digits).max(1);
            out.push_str(&"#".repeat(len - min_integer_digits));
            out.push_str(&"0".repeat(*min_integer_digits));
            push_decimals(out, *decimal_places, *min_decimal_places);
            out.push_str(if *forced_exponent_sign { "E+" } else { "E-" });
            out.push_str(&"0".repeat((*min_exponent_digits).max(1)));
        }
        Node::Fraction {
            min_integer_digits,
            min_numerator_digits,
            denominator_value,
            min_denominator_digits,
        } => {
            match min_integer_digits {
                None => {}
                Some(0) => out.push_str("# "),
                Some(min) => {
                    out.push_str(&"0".repeat(*min));
                    out.push(' ');
                }
            }
            out.push_str(&"?".repeat((*min_numerator_digits).max(1)));
            out.push('/');
            match denominator_value {
                Some(value) => out.push_str(&value.to_string()),
                None => out.push_str(&"?".repeat((*min_denominator_digits).max(1))),
            }
        }
        _ => {}
    }
}

/// The decimals: `0` up to `min`, then `#` up to `places`, after the
/// separator if there are any.
fn push_decimals(out: &mut String, places: usize, min: usize) {
    if places > 0 {
        out.push('.');
        let zeros = min.min(places);
        out.push_str(&"0".repeat(zeros));
        out.push_str(&"#".repeat(places - zeros));
    }
}

/// The characters that ECMA-376 Part 1 §18.8.31 shows without quotes in a
/// Number Format, which are never a code.
const BARE: &str = "$-+/():!^&'~{}<>= ";

/// Appends `text` in its canonical form and empties it (user decision,
/// 6.8): bare if all its characters are [`BARE`], after `\` if it is one
/// character, quoted otherwise; with a `"`, which quotes cannot hold,
/// each character after `\`.
fn push_text(out: &mut String, text: &mut String) {
    if text.chars().all(|c| BARE.contains(c)) {
        out.push_str(text);
    } else if text.chars().count() == 1 || text.contains('"') {
        for c in text.chars() {
            out.push('\\');
            out.push(c);
        }
    } else {
        out.push('"');
        out.push_str(text);
        out.push('"');
    }
    text.clear();
}

/// The integer placeholders: `min` zeros after enough `#` for one digit,
/// for four with `grouping`, whose comma goes before the last three
/// (`#,##0`), and for one more than the position of each `embedded` text
/// but those at position 0, each with that many digits on its right (ODF
/// 1.4 Part 3 §19.358).
fn push_integer(out: &mut String, min: usize, grouping: bool, embedded: &[(usize, String)]) {
    let len = embedded
        .iter()
        .map(|(position, _)| position.saturating_add(1))
        .fold(min.max(if grouping { 4 } else { 1 }), usize::max);
    for i in 0..len {
        if grouping && i + 3 == len {
            out.push(',');
        }
        let mut text: String = embedded
            .iter()
            .filter(|(position, _)| *position == len - i)
            .map(|(_, content)| content.as_str())
            .collect();
        push_text(out, &mut text);
        out.push(if i < len - min { '#' } else { '0' });
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;

    /// The Number Format of the style `N` among `styles`, the XML of data
    /// styles as an ods holds them.
    fn format_of(styles: &str) -> String {
        let part = format!(
            r#"<office:styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:number="{NUMBER_NS}" xmlns:style="{STYLE_NS}" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0" xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0">{styles}</office:styles>"#
        );
        let mut budget = MemoryBudget::new(MemoryBudget::MIN).unwrap();
        let mut xml = XmlReader::new(part.as_bytes(), "styles.xml");
        let mut data_styles = DataStyles::default();
        loop {
            let opening = match xml.next(&mut budget).unwrap() {
                XmlEvent::Start(element) => DataStyles::opening(&element).unwrap(),
                XmlEvent::Eof => break,
                _ => None,
            };
            if let Some(opening) = opening {
                data_styles.read(opening, &mut xml, &mut budget).unwrap();
            }
        }
        data_styles.number_format("N")
    }

    /// The row `dec2` of `number-formats.ods` (ODF 1.4 Part 3 §16.29.3).
    #[test]
    fn a_number_gives_its_digits() {
        assert_eq!(
            format_of(
                r#"<number:number-style style:name="N"><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"/></number:number-style>"#
            ),
            "0.00"
        );
    }

    /// The rows `general`, `hash`, `hash-dec`, `leading-zeros`,
    /// `thousands`, `scale-thousands`, `scale-millions` and `question-dec`
    /// of `number-formats.ods`, and the defaults of ODF 1.4 Part 3
    /// §19.356.2 for a missing `number:min-decimal-places`.
    #[test]
    fn placeholders_grouping_and_scale() {
        for (attributes, format) in [
            (r#"number:min-integer-digits="1""#, "General"),
            (
                r#"number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="0""#,
                "#",
            ),
            (
                r#"number:decimal-places="2" number:min-decimal-places="0" number:min-integer-digits="0" number:decimal-replacement="""#,
                "#.##",
            ),
            (
                r#"number:decimal-places="2" number:min-integer-digits="0" number:decimal-replacement="""#,
                "#.##",
            ),
            (
                r#"number:decimal-places="2" number:min-integer-digits="1""#,
                "0.00",
            ),
            (
                r#"number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="3""#,
                "000.0",
            ),
            (
                r#"number:decimal-places="3" number:min-decimal-places="1" number:min-integer-digits="1""#,
                "0.0##",
            ),
            (
                r#"number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1" number:grouping="true""#,
                "#,##0",
            ),
            (
                r#"number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="5" number:grouping="true""#,
                "00,000.00",
            ),
            (
                r#"number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1" number:grouping="true" number:display-factor="1000""#,
                "#,##0,",
            ),
            (
                r#"number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="1" number:display-factor="1000000""#,
                "0.0,,",
            ),
            (
                r#"number:decimal-places="0" number:min-integer-digits="1" number:display-factor="100""#,
                "General",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:number-style style:name="N"><number:number {attributes}/></number:number-style>"#
                )),
                format,
                "{attributes}"
            );
        }
    }

    /// The rows `literal-quoted`, `literal-backslash` and `literal-unit` of
    /// `number-formats.ods`. Text is bare if ECMA-376 Part 1 §18.8.31 shows
    /// all its characters without quotes, after `\` if it is one character,
    /// quoted otherwise (user decision, 6.8).
    #[test]
    fn text_in_its_canonical_form() {
        let number = r#"<number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"/>"#;
        for (text, format) in [
            ("EUR ", r#""EUR "0.00"#),
            ("$", "$0.00"),
            ("€", r"\€0.00"),
            ("- (", "- (0.00"),
            ("0", r"\00.00"),
            ("a\"b", r#"\a\"\b0.00"#),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:number-style style:name="N"><number:text>{text}</number:text>{number}</number:number-style>"#
                )),
                format,
                "{text}"
            );
        }
        assert_eq!(
            format_of(&format!(
                r#"<number:number-style style:name="N">{number}<number:text> kg</number:text></number:number-style>"#
            )),
            r#"0.00" kg""#
        );
    }

    /// The rows `sections-2-paren`, `pad-underscore` and `condition-scale`
    /// of `number-formats.ods`: an embedded text has as many integer
    /// digits on its right as its position says (ODF 1.4 Part 3 §19.358).
    /// LibreOffice writes the `??` of the format 44 with
    /// `loext:max-blank-integer-digits`, which leaves those digits out of
    /// the minimum, as Excel writes `"-"??`.
    #[test]
    fn embedded_text_and_blank_digits() {
        let integer = r#"number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1""#;
        for (children, format) in [
            (
                format!(
                    r#"<number:text>(</number:text><number:number {integer}><number:embedded-text number:position="0">)</number:embedded-text></number:number>"#
                ),
                "(0)",
            ),
            (
                format!(
                    r#"<number:number {integer}><number:embedded-text number:position="0"> </number:embedded-text></number:number>"#
                ),
                "0 ",
            ),
            (
                format!(
                    r#"<number:number {integer} number:grouping="true" number:display-factor="1000"><number:embedded-text number:position="0">K</number:embedded-text></number:number>"#
                ),
                r"#,##0,\K",
            ),
            (
                format!(
                    r#"<number:number {integer}><number:embedded-text number:position="2">x</number:embedded-text></number:number>"#
                ),
                r"#\x#0",
            ),
            (
                r#"<number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"><number:embedded-text number:position="0">x</number:embedded-text></number:number>"#.to_owned(),
                r"0\x.00",
            ),
            (
                r#"<number:text>-</number:text><number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="2" loext:max-blank-integer-digits="2"/>"#.to_owned(),
                "-#",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:number-style style:name="N">{children}</number:number-style>"#
                )),
                format,
                "{children}"
            );
        }
    }

    /// The rows `sci`, `sci-engineering` and `sci-minus` of
    /// `number-formats.ods` (ODF 1.4 Part 3 §16.29.6), and the defaults of
    /// §19.347, §19.349 and §19.356.3.
    #[test]
    fn scientific_numbers() {
        for (attributes, format) in [
            (
                r#"number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:min-exponent-digits="2" number:exponent-interval="1" number:forced-exponent-sign="true""#,
                "0.00E+00",
            ),
            (
                r#"number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="1" number:min-exponent-digits="1" number:exponent-interval="3" number:forced-exponent-sign="true""#,
                "##0.0E+0",
            ),
            (
                r#"number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:min-exponent-digits="2" number:exponent-interval="1" number:forced-exponent-sign="false""#,
                "0.00E-00",
            ),
            (
                r#"number:decimal-places="3" number:min-decimal-places="1" number:min-integer-digits="2" number:min-exponent-digits="3""#,
                "00.0##E+000",
            ),
            (
                r#"number:decimal-places="2" number:min-integer-digits="1" number:min-exponent-digits="1""#,
                "0.00E+0",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:number-style style:name="N"><number:scientific-number {attributes}/></number:number-style>"#
                )),
                format,
                "{attributes}"
            );
        }
    }

    /// The rows `fraction-1`, `fraction-2`, `fraction-quarters`,
    /// `fraction-hundredths` and `fraction-improper` of
    /// `number-formats.ods` (ODF 1.4 Part 3 §16.29.7); a fraction without
    /// `number:min-integer-digits` has no integer part (§19.355).
    #[test]
    fn fractions() {
        for (attributes, format) in [
            (
                r#"number:min-integer-digits="0" number:min-numerator-digits="1" number:min-denominator-digits="1" number:max-denominator-value="9""#,
                "# ?/?",
            ),
            (
                r#"number:min-integer-digits="0" number:min-numerator-digits="2" loext:max-numerator-digits="2" number:min-denominator-digits="2" number:max-denominator-value="99""#,
                "# ??/??",
            ),
            (
                r#"number:min-integer-digits="0" number:min-numerator-digits="1" number:denominator-value="4""#,
                "# ?/4",
            ),
            (
                r#"number:min-integer-digits="1" number:min-numerator-digits="2" number:denominator-value="100""#,
                "0 ??/100",
            ),
            (
                r#"number:min-numerator-digits="1" number:min-denominator-digits="1" number:max-denominator-value="9""#,
                "?/?",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:number-style style:name="N"><number:fraction {attributes}/></number:number-style>"#
                )),
                format,
                "{attributes}"
            );
        }
    }

    /// The rows `fill-before`, `fill-after` and `color-only` of
    /// `number-formats.ods`, a colour as LibreOffice writes it, and one
    /// that none of the 8 names has, which is left out (user decision,
    /// 6.8; ODF 1.4 Part 3 §16.29.5, §16.29.29).
    #[test]
    fn fill_characters_and_colors() {
        let integer = r#"<number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1"/>"#;
        for (children, format) in [
            (
                format!("<number:fill-character>-</number:fill-character>{integer}"),
                "*-0",
            ),
            (
                format!("{integer}<number:fill-character>.</number:fill-character>"),
                "0*.",
            ),
            (
                format!(r##"<style:text-properties fo:color="#FF0000"/>{integer}"##),
                "[Red]0",
            ),
            (
                format!(r##"<style:text-properties fo:color="#00ffff"/>{integer}"##),
                "[Cyan]0",
            ),
            (
                format!(r##"<style:text-properties fo:color="#123456"/>{integer}"##),
                "0",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:number-style style:name="N">{children}</number:number-style>"#
                )),
                format,
                "{children}"
            );
        }
    }

    /// The rows `percent` and `percent-dec2` of `number-formats.ods`: in a
    /// percentage style `%` is the percent sign (ODF 1.4 Part 3 §16.29.10),
    /// elsewhere text.
    #[test]
    fn percent_signs() {
        let number = |decimals: usize| {
            format!(
                r#"<number:number number:decimal-places="{decimals}" number:min-decimal-places="{decimals}" number:min-integer-digits="1"/>"#
            )
        };
        for (style, children, format) in [
            (
                "percentage-style",
                format!("{}<number:text>%</number:text>", number(0)),
                "0%",
            ),
            (
                "percentage-style",
                format!("{}<number:text> %</number:text>", number(2)),
                "0.00 %",
            ),
            (
                "percentage-style",
                format!("{}<number:text>%x</number:text>", number(0)),
                r"0%\x",
            ),
            (
                "number-style",
                format!("{}<number:text>%</number:text>", number(0)),
                r"0\%",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:{style} style:name="N">{children}</number:{style}>"#
                )),
                format,
                "{style} {children}"
            );
        }
    }

    /// The rows `text`, `text-literal` and `text-suffix` of
    /// `number-formats.ods`, and a text style without the text of the Cell,
    /// as Excel writes `"zero"` (ODF 1.4 Part 3 §16.29.26, §16.29.28).
    #[test]
    fn text_styles() {
        for (children, format) in [
            ("<number:text-content/>", "@"),
            (
                "<number:text>text: </number:text><number:text-content/>",
                r#""text: "@"#,
            ),
            (
                "<number:text-content/><number:text> suffix</number:text>",
                r#"@" suffix""#,
            ),
            ("<number:text>zero</number:text>", r#""zero""#),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:text-style style:name="N">{children}</number:text-style>"#
                )),
                format,
                "{children}"
            );
        }
    }

    /// A currency symbol is `[$symbol]` (ODF 1.4 Part 3 §16.29.9); an
    /// empty one, the default symbol of the language, gives `General`
    /// (user decision, 6.8), as a symbol that `[$...]` cannot hold does.
    #[test]
    fn currency_symbols() {
        let number = r#"<number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:grouping="true"/>"#;
        for (symbol, format) in [
            (
                "<number:currency-symbol>€</number:currency-symbol>",
                "[$€]#,##0.00",
            ),
            ("<number:currency-symbol/>", "General"),
            (
                "<number:currency-symbol> </number:currency-symbol>",
                "General",
            ),
            (
                "<number:currency-symbol>US-$</number:currency-symbol>",
                "General",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:currency-style style:name="N">{symbol}{number}</number:currency-style>"#
                )),
                format,
                "{symbol}"
            );
        }
    }

    /// What the translator cannot read gives `General` (spec §5.3.1): a
    /// boolean style, an element it does not know, a missing style.
    #[test]
    fn untranslatable_styles_give_general() {
        for styles in [
            r#"<number:boolean-style style:name="N"><number:boolean/></number:boolean-style>"#,
            r#"<number:number-style style:name="N"><number:quarter/></number:number-style>"#,
            r#"<number:number-style style:name="M"><number:text>x</number:text></number:number-style>"#,
        ] {
            assert_eq!(format_of(styles), "General", "{styles}");
        }
    }

    /// The rows `date-dmy`, `date-dmy-short`, `date-iso`, `date-mmm`,
    /// `date-long`, `date-ddd`, `date-mmm-yy`, `date-mmmm` and `date-yy` of
    /// `number-formats.ods` (ODF 1.4 Part 3 §16.29.11–§16.29.16), and the
    /// default data style of a Date, which reads back as the built-in
    /// format 14 (spec §5.3.1, Q28).
    #[test]
    fn dates() {
        for (children, format) in [
            (
                r#"<number:day/><number:text>/</number:text><number:month/><number:text>/</number:text><number:year number:style="long"/>"#,
                "d/m/yyyy",
            ),
            (
                r#"<number:day number:style="long"/><number:text>/</number:text><number:month number:style="long"/><number:text>/</number:text><number:year/>"#,
                "dd/mm/yy",
            ),
            (
                r#"<number:year number:style="long"/><number:text>-</number:text><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/>"#,
                "yyyy-mm-dd",
            ),
            (
                r#"<number:day/><number:text> </number:text><number:month number:textual="true"/><number:text> </number:text><number:year number:style="long"/>"#,
                "d mmm yyyy",
            ),
            (
                r#"<number:day-of-week number:style="long"/><number:text> </number:text><number:day/><number:text> </number:text><number:month number:style="long" number:textual="true"/><number:text>, </number:text><number:year number:style="long"/>"#,
                r#"dddd d mmmm", "yyyy"#,
            ),
            ("<number:day-of-week/>", "ddd"),
            (
                r#"<number:month number:textual="true"/><number:text>-</number:text><number:year/>"#,
                "mmm-yy",
            ),
            (
                r#"<number:month number:style="long" number:textual="true"/>"#,
                "mmmm",
            ),
            ("<number:year/>", "yy"),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:date-style style:name="N">{children}</number:date-style>"#
                )),
                format,
                "{children}"
            );
        }
        assert_eq!(
            format_of(
                r#"<number:date-style style:name="N" number:automatic-order="true"><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/><number:text>-</number:text><number:year/></number:date-style>"#
            ),
            super::super::built_in_format(super::super::DATE_FORMAT)
        );
    }

    /// The rows `time-hms`, `time-ampm`, `time-ms`, `time-ms-minutes`,
    /// `elapsed-h`, `elapsed-m`, `elapsed-s`, `elapsed-ms` and
    /// `datetime-iso` of `number-formats.ods` (ODF 1.4 Part 3
    /// §16.29.19–§16.29.23, §19.369), and the default data style of a
    /// `DateTime`, which reads back as the built-in format 22 (Q28).
    #[test]
    fn times() {
        let long = r#" number:style="long""#;
        for (style, children, format) in [
            (
                "time-style",
                format!(
                    "<number:hours{long}/><number:text>:</number:text><number:minutes{long}/><number:text>:</number:text><number:seconds{long}/>"
                ),
                "hh:mm:ss",
            ),
            (
                "time-style",
                format!(
                    "<number:hours/><number:text>:</number:text><number:minutes{long}/><number:text> </number:text><number:am-pm/>"
                ),
                "h:mm AM/PM",
            ),
            (
                "time-style",
                format!(
                    r#"<number:hours{long}/><number:text>:</number:text><number:minutes{long}/><number:text>:</number:text><number:seconds{long} number:decimal-places="3"/>"#
                ),
                "hh:mm:ss.000",
            ),
            (
                "time-style",
                format!(
                    r#"<number:minutes{long}/><number:text>:</number:text><number:seconds{long} number:decimal-places="2"/>"#
                ),
                "mm:ss.00",
            ),
            (
                r#"time-style number:truncate-on-overflow="false""#,
                format!(
                    "<number:hours/><number:text>:</number:text><number:minutes{long}/><number:text>:</number:text><number:seconds{long}/>"
                ),
                "[h]:mm:ss",
            ),
            (
                r#"time-style number:truncate-on-overflow="false""#,
                format!(
                    "<number:minutes{long}/><number:text>:</number:text><number:seconds{long}/>"
                ),
                "[mm]:ss",
            ),
            (
                r#"time-style number:truncate-on-overflow="false""#,
                format!("<number:seconds{long}/>"),
                "[ss]",
            ),
            (
                r#"time-style number:truncate-on-overflow="false""#,
                format!(
                    r#"<number:hours/><number:text>:</number:text><number:minutes{long}/><number:text>:</number:text><number:seconds{long} number:decimal-places="2"/>"#
                ),
                "[h]:mm:ss.00",
            ),
            (
                "date-style",
                format!(
                    "<number:year{long}/><number:text>-</number:text><number:month{long}/><number:text>-</number:text><number:day{long}/><number:text> </number:text><number:hours{long}/><number:text>:</number:text><number:minutes{long}/><number:text>:</number:text><number:seconds{long}/>"
                ),
                "yyyy-mm-dd hh:mm:ss",
            ),
            (
                r#"date-style number:automatic-order="true""#,
                format!(
                    "<number:month/><number:text>/</number:text><number:day/><number:text>/</number:text><number:year/><number:text> </number:text><number:hours/><number:text>:</number:text><number:minutes{long}/>"
                ),
                super::super::built_in_format(super::super::DATE_TIME_FORMAT),
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:{style} style:name="N">{children}</number:{}>"#,
                    style.split(' ').next().unwrap_or_default()
                )),
                format,
                "{children}"
            );
        }
    }

    /// Excel reads `m` as the minute right after an hour or right before a
    /// second, as the month elsewhere ([ECMA-376] Part 1 §18.8.31): a
    /// minute or a month that it would read as the other gives `General`.
    #[test]
    fn minutes_and_months_excel_would_mistake_give_general() {
        for (style, children) in [
            ("time-style", "<number:minutes/>"),
            (
                "date-style",
                "<number:day/><number:text> </number:text><number:minutes/>",
            ),
            (
                "date-style",
                "<number:hours/><number:text>:</number:text><number:month/>",
            ),
            (
                "date-style",
                "<number:month/><number:text>:</number:text><number:seconds/>",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:{style} style:name="N">{children}</number:{style}>"#
                )),
                "General",
                "{children}"
            );
        }
    }

    /// The counts of a data style come from the file: one beyond what a
    /// Number Format can hold gives `General`, without building it.
    #[test]
    fn huge_counts_give_general() {
        for attributes in [
            r#"number:decimal-places="0" number:min-integer-digits="18446744073709551615""#,
            r#"number:decimal-places="4294967296" number:min-integer-digits="1""#,
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:number-style style:name="N"><number:number {attributes}/></number:number-style>"#
                )),
                "General",
                "{attributes}"
            );
        }
        assert_eq!(
            format_of(
                r#"<number:number-style style:name="N"><number:number number:decimal-places="0" number:min-integer-digits="1"><number:embedded-text number:position="18446744073709551615">x</number:embedded-text></number:number></number:number-style>"#
            ),
            "General"
        );
    }

    /// Every data style that Excel writes in `number-formats.ods` with one
    /// section and no language reads back as a Number Format that the
    /// writer turns into the same XML (6.8c covers the others); those with
    /// a calendar give `General`.
    #[test]
    fn excel_data_styles_read_back_alike() {
        let dump = include_str!("../../tests/files/excel/number-formats-dump.txt");
        let mut read = 0;
        for line in dump.lines() {
            let mut fields = line.split('\t');
            let (Some(id), Some(_), Some(excel)) = (fields.next(), fields.next(), fields.next())
            else {
                panic!("a line of the dump has fewer than 3 fields: {line}");
            };
            if ["NP0", "number:language"]
                .iter()
                .any(|skip| excel.contains(skip))
            {
                continue;
            }
            let format = format_of(excel);
            if excel.contains("number:calendar") {
                assert_eq!(format, "General", "{id}");
                continue;
            }
            let written = super::super::ods::data_style(&format, "N")
                .unwrap_or_else(|error| panic!("{id}: {format}: {error}"));
            assert_eq!(written, excel, "{id}: {format}");
            read += 1;
        }
        assert_eq!(read, 58);
    }

    /// The styles give back to the Memory Budget what they held.
    #[test]
    fn release_gives_back_the_budget() {
        let mut budget = MemoryBudget::new(MemoryBudget::MIN).unwrap();
        let part = format!(
            r#"<office:styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:number="{NUMBER_NS}" xmlns:style="{STYLE_NS}"><number:number-style style:name="N"><number:text>x</number:text></number:number-style></office:styles>"#
        );
        let mut xml = XmlReader::new(part.as_bytes(), "styles.xml");
        let mut data_styles = DataStyles::default();
        loop {
            let opening = match xml.next(&mut budget).unwrap() {
                XmlEvent::Start(element) => DataStyles::opening(&element).unwrap(),
                XmlEvent::Eof => break,
                _ => None,
            };
            if let Some(opening) = opening {
                data_styles.read(opening, &mut xml, &mut budget).unwrap();
            }
        }
        xml.release(&mut budget);
        assert!(budget.used() > 0);
        assert_eq!(data_styles.number_format("N"), r"\x");
        data_styles.release(&mut budget);
        assert_eq!(budget.used(), 0);
        assert_eq!(data_styles.number_format("N"), "General");
    }

    proptest::proptest! {
        // No data style makes the translation panic.
        #[test]
        fn number_format_never_panics(
            style in "(number|percentage|currency|text)-style",
            element in "number|scientific-number|fraction",
            counts in proptest::collection::vec("[0-9]{0,22}", 9),
            text in "[%\"\\\\ a€$-]{0,4}",
        ) {
            let attributes = [
                "decimal-places",
                "min-decimal-places",
                "min-integer-digits",
                "exponent-interval",
                "min-exponent-digits",
                "min-numerator-digits",
                "min-denominator-digits",
                "denominator-value",
                "display-factor",
            ]
            .iter()
            .zip(&counts)
            .fold(String::new(), |mut attributes, (name, count)| {
                let _ = write!(attributes, r#" number:{name}="{count}""#);
                attributes
            });
            let _ = format_of(&format!(
                r#"<number:{style} style:name="N"><number:text>{text}</number:text><number:{element}{attributes}><number:embedded-text number:position="{}">{text}</number:embedded-text></number:{element}><number:currency-symbol>{text}</number:currency-symbol></number:{style}>"#,
                counts[0]
            ));
        }
    }
}
