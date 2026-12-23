//! ods data style → Number Format (spec §5.3.1; ODF 1.4 Part 3 §16.29).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::BufRead;

use super::lcids::LANGUAGE_TAGS;
use super::{COLORS, DEFAULT_CONDITIONS, MAX_COUNT, OPERATORS, is_minute};
use crate::Result;
use crate::memory::{Charge, MemoryBudget};
use crate::ods::{FO_NS, LOEXT_NS, NUMBER_NS, STYLE_NS, open_formula};
use crate::xml_reader::{Element, XmlEvent, XmlReader, odf_boolean};

/// The data styles of an ods by name, as the reader meets them in
/// `styles.xml` and `content.xml`, each already in Excel syntax.
#[derive(Debug, Default)]
pub(crate) struct DataStyles {
    styles: BTreeMap<String, Style>,
    /// The bytes of `styles` in the Memory Budget.
    charge: Charge,
    /// The part being read, counted from 0.
    part: u8,
}

/// One data style: its section, `None` if the translator cannot read it,
/// and its `style:map`, each the condition and the name of the style it
/// applies (ODF 1.4 Part 3 §16.3).
#[derive(Debug)]
struct Style {
    section: Option<String>,
    /// What a date or time style that cannot be read gives instead.
    fallback: Option<&'static str>,
    /// Whether its section is for the text of the Cell.
    text: bool,
    maps: Vec<Map>,
    /// The part it was read from.
    part: u8,
}

/// A `style:map`: its condition and the name of the style it applies.
type Map = (String, String);

/// Which data style it is, as far as the translation depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `number:percentage-style` (§16.29.10).
    Percentage,
    /// `number:date-style` (§16.29.11).
    Date,
    /// `number:time-style` (§16.29.19).
    Time,
    Other,
}

/// The element that opens a data style, with what the translator needs of
/// its attributes.
#[derive(Debug)]
pub(crate) struct Opening {
    name: String,
    kind: Kind,
    /// Whether it is a `number:time-style` that counts past 24 hours or
    /// 60 minutes (§19.369).
    elapsed: bool,
    /// The LCID of its language, if the table has it.
    language: Option<u16>,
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
        let kind = if element.is(NUMBER_NS, "percentage-style") {
            Kind::Percentage
        } else if element.is(NUMBER_NS, "date-style") {
            Kind::Date
        } else if element.is(NUMBER_NS, "time-style") {
            Kind::Time
        } else if element.is(NUMBER_NS, "number-style")
            || element.is(NUMBER_NS, "currency-style")
            || element.is(NUMBER_NS, "text-style")
        {
            Kind::Other
        } else {
            return Ok(None);
        };
        let elapsed = kind == Kind::Time
            && element
                .attribute(Some(NUMBER_NS), "truncate-on-overflow")?
                .and_then(|truncate| odf_boolean(&truncate))
                == Some(false);
        let language = lcid_of(element)?;
        let name = element.attribute(Some(STYLE_NS), "name")?;
        Ok(name.map(|name| Opening {
            name: name.into_owned(),
            kind,
            elapsed,
            language,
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
        let mut held: [Charge; 5] = Default::default();
        let children = children(xml, budget, &mut held);
        for charge in &mut held {
            charge.clear(budget);
        }
        let (nodes, maps) = children?;
        // ODF 1.4 Part 3 §19.502.2: one name per family. Within a part the
        // first wins; a part read later wins over an earlier one (spec §9.3,
        // user decisions in 6.15 and 6.25).
        if self
            .styles
            .get(&opening.name)
            .is_some_and(|style| style.part == self.part)
        {
            return Ok(());
        }
        let section = section(&nodes, &opening);
        let fallback = fallback(&nodes, opening.kind);
        let text = nodes.iter().any(|node| matches!(node, Node::TextContent));
        let bytes = maps
            .iter()
            .map(|(condition, apply)| condition.len() + apply.len())
            .sum::<usize>()
            + opening.name.len()
            + section.as_ref().map_or(0, String::len);
        self.charge.add(budget, bytes)?;
        let part = self.part;
        self.styles.insert(
            opening.name,
            Style {
                section,
                fallback,
                text,
                maps,
                part,
            },
        );
        Ok(())
    }

    /// Starts the data styles of the next part: they win over those read
    /// so far.
    pub(crate) fn next_part(&mut self) {
        self.part = self.part.saturating_add(1);
    }

    /// The Number Format of the data style `name`, `General` for a style
    /// that is missing or that the translator cannot read, but a built-in
    /// date or time for such a date or time style (spec §5.3.1).
    /// The styles its `style:map` apply come before its own section, as
    /// Excel writes them: `value()>=0` for the first of 2 sections,
    /// `value()>0` and `value()<0` for the first two of 3, `value()=0`
    /// too for the third of 4; one or two other conditions go in the
    /// sections they apply (`[>100]`).
    pub(crate) fn number_format(&self, name: &str) -> String {
        self.sections(name)
            .filter(|format| super::validate(format).is_ok())
            .unwrap_or_else(|| {
                let fallback = self.styles.get(name).and_then(|style| style.fallback);
                fallback.unwrap_or("General").to_owned()
            })
    }

    fn sections(&self, name: &str) -> Option<String> {
        let style = self.styles.get(name)?;
        let base = style.section.as_deref().or(style.fallback)?;
        if style.maps.is_empty() {
            return Some(base.to_owned());
        }
        let defaults = DEFAULT_CONDITIONS.get(style.maps.len()).copied()?;
        let conditions = style
            .maps
            .iter()
            .map(|(condition, _)| condition_of(condition))
            .collect::<Option<Vec<_>>>()?;
        // Before a section of text, the condition of LibreOffice that every
        // Number meets and the two of Excel are none (#353).
        let excel = conditions.iter().zip(defaults).all(|(c, d)| c == d)
            || (style.text
                && (conditions == ["<=1.7976931348623157E+308"] || conditions == [">=0", "<0"]));
        let held =
            |condition: &String| super::excel_holds(condition.trim_start_matches(['<', '>', '=']));
        if !excel && (conditions.len() > 2 || !conditions.iter().all(held)) {
            return None;
        }
        let mut format = String::new();
        for ((_, apply), condition) in style.maps.iter().zip(&conditions) {
            let mapped = self.styles.get(apply)?;
            if !mapped.maps.is_empty() {
                return None;
            }
            if !excel {
                format.push('[');
                format.push_str(condition);
                format.push(']');
            }
            format.push_str(mapped.section.as_deref().or(mapped.fallback)?);
            format.push(';');
        }
        format.push_str(base);
        Some(format)
    }

    /// Gives back to `budget` what the styles hold.
    pub(crate) fn release(&mut self, budget: &mut MemoryBudget) {
        self.styles.clear();
        self.charge.clear(budget);
    }
}

/// The children and the `style:map` of the data style whose start `xml`
/// has just returned, up to its end, counted in `held` while they are read
/// (spec §10.1): the buffers done, then those that grow (the nodes, the
/// maps, the embedded texts of the last node and the last text).
fn children<B: BufRead>(
    xml: &mut XmlReader<B>,
    budget: &mut MemoryBudget,
    held: &mut [Charge; 5],
) -> Result<(Vec<Node>, Vec<Map>)> {
    let [
        done,
        nodes_charge,
        maps_charge,
        embedded_charge,
        text_charge,
    ] = held;
    let mut depth = 0_usize;
    let mut nodes = Vec::new();
    let mut maps = Vec::new();
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                if depth == 0 && element.is(STYLE_NS, "map") {
                    let condition = element.attribute(Some(STYLE_NS), "condition")?;
                    let apply = element.attribute(Some(STYLE_NS), "apply-style-name")?;
                    // In another syntax the condition is empty, which
                    // `condition_of` refuses.
                    let condition = condition
                        .and_then(|condition| Some(open_formula(&element, &condition)?.to_owned()))
                        .unwrap_or_default();
                    let apply = apply.unwrap_or_default().into_owned();
                    done.add(budget, condition.capacity() + apply.capacity())?;
                    maps_charge.push(&mut maps, (condition, apply), budget)?;
                } else if depth == 0 {
                    done.absorb(embedded_charge);
                    done.absorb(text_charge);
                    nodes_charge.push(&mut nodes, Node::of(&element)?, budget)?;
                } else if let (1, Some(Node::Digits(Digits::Number { embedded, .. }))) =
                    (depth, nodes.last_mut())
                {
                    // §16.29.4: text at a position within the number.
                    let position = element
                        .attribute(Some(NUMBER_NS), "position")?
                        .and_then(|position| position.trim().parse().ok())
                        .filter(|&position| position <= MAX_COUNT);
                    match position {
                        Some(position) if element.is(NUMBER_NS, "embedded-text") => {
                            done.absorb(text_charge);
                            embedded_charge.push(embedded, (position, String::new()), budget)?;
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
            XmlEvent::Text(text) => {
                let content = match (depth, nodes.last_mut()) {
                    (
                        1,
                        Some(
                            Node::Text(content) | Node::Fill(content) | Node::Currency(content, _),
                        ),
                    ) => Some(content),
                    (2, Some(Node::Digits(Digits::Number { embedded, .. }))) => {
                        embedded.last_mut().map(|(_, content)| content)
                    }
                    _ => None,
                };
                if let Some(content) = content {
                    text_charge.push_str(content, &text, budget)?;
                }
            }
            XmlEvent::Other | XmlEvent::Eof => {}
        }
    }
    Ok((nodes, maps))
}

/// A child of a data style, with what the translator needs of it.
#[derive(Debug)]
enum Node {
    /// `<number:number>` (ODF 1.4 Part 3 §16.29.3) without
    /// `number:decimal-places`, which shows as many decimals as it needs.
    General,
    /// The digits of a number, a scientific number or a fraction.
    Digits(Digits),
    /// `<number:text>` (§16.29.27).
    Text(String),
    /// `<number:text-content>` (§16.29.28), the text of the Cell.
    TextContent,
    /// `<number:fill-character>` (§16.29.5).
    Fill(String),
    /// `<number:currency-symbol>` (§16.29.9), with the LCID of its own
    /// language.
    Currency(String, Option<u16>),
    /// A part of a date or a time.
    Date(DatePart),
    /// `<number:am-pm>` (§16.29.23).
    AmPm,
    /// The name of the colour of `<style:text-properties>` (§16.29.29),
    /// `None` for one that none of the 8 names of Excel has.
    Color(Option<&'static str>),
    /// An element the translator cannot read.
    Unknown,
}

/// A child of a data style that shows digits.
#[derive(Debug)]
enum Digits {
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
}

/// A part of a date or a time (ODF 1.4 Part 3 §16.29.12–§16.29.22):
/// `number:style` long, and `number:textual` for a month.
#[derive(Debug)]
struct DatePart {
    unit: Unit,
    long: bool,
    textual: bool,
    /// The decimals of the seconds (§19.343.3).
    decimals: usize,
    /// Whether it counts in a calendar other than the Gregorian one, the
    /// only one of Excel (§19.341).
    foreign: bool,
}

impl Node {
    #[expect(
        clippy::too_many_lines,
        reason = "one branch per child of a data style, all reading counts with the same check"
    )]
    fn of(element: &Element<'_>) -> Result<Self> {
        // A count from the file beyond MAX_COUNT makes the node unreadable.
        let mut too_big = false;
        let mut count = |local: &str| -> Result<Option<usize>> {
            let count = element
                .attribute(Some(NUMBER_NS), local)?
                .and_then(|value| value.trim().parse::<usize>().ok());
            too_big |= count.is_some_and(|count| count > MAX_COUNT);
            Ok(count)
        };
        let flag = |local: &str| -> Result<Option<bool>> {
            Ok(element
                .attribute(Some(NUMBER_NS), local)?
                .and_then(|value| odf_boolean(&value)))
        };
        let grouping = flag("grouping")?.unwrap_or(false);
        let node = if element.is(NUMBER_NS, "number") {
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
            Self::Digits(Digits::Number {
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
            })
        } else if element.is(NUMBER_NS, "scientific-number") {
            // Excel groups no scientific number.
            let Some(decimal_places) = count("decimal-places")?.filter(|_| !grouping) else {
                return Ok(Self::Unknown);
            };
            Self::Digits(Digits::Scientific {
                decimal_places,
                min_decimal_places: count("min-decimal-places")?.unwrap_or(decimal_places),
                min_integer_digits: count("min-integer-digits")?.unwrap_or(0),
                exponent_interval: count("exponent-interval")?.unwrap_or(1),
                min_exponent_digits: count("min-exponent-digits")?.unwrap_or(1),
                forced_exponent_sign: flag("forced-exponent-sign")?.unwrap_or(true),
            })
        } else if element.is(NUMBER_NS, "fraction") {
            let value = element.attribute(Some(NUMBER_NS), "denominator-value")?;
            // Excel groups no fraction.
            let denominator_value = match value.map(|value| value.parse::<u64>()) {
                _ if grouping => return Ok(Self::Unknown),
                None => None,
                Some(Ok(value)) if value > 0 => Some(value),
                Some(_) => return Ok(Self::Unknown),
            };
            Self::Digits(Digits::Fraction {
                min_integer_digits: count("min-integer-digits")?,
                min_numerator_digits: count("min-numerator-digits")?.unwrap_or(1),
                denominator_value,
                min_denominator_digits: count("min-denominator-digits")?.unwrap_or(1),
            })
        } else if element.is(NUMBER_NS, "text") {
            Self::Text(String::new())
        } else if element.is(NUMBER_NS, "text-content") {
            Self::TextContent
        } else if element.is(NUMBER_NS, "fill-character") {
            Self::Fill(String::new())
        } else if element.is(NUMBER_NS, "currency-symbol") {
            Self::Currency(String::new(), lcid_of(element)?)
        } else if let Some(&(_, unit)) =
            UNITS.iter().find(|(local, _)| element.is(NUMBER_NS, local))
        {
            let foreign = element
                .attribute(Some(NUMBER_NS), "calendar")?
                .is_some_and(|calendar| calendar.trim() != "gregorian");
            let long = element
                .attribute(Some(NUMBER_NS), "style")?
                .is_some_and(|style| style.trim() == "long");
            Self::Date(DatePart {
                unit,
                long,
                textual: flag("textual")?.unwrap_or(false),
                decimals: count("decimal-places")?.unwrap_or(0),
                foreign,
            })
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
        };
        Ok(if too_big { Self::Unknown } else { node })
    }
}

/// The LCID of the language that `element` names with `number:language`,
/// `number:script` and `number:country`, or with the whole tag in
/// `number:rfc-language-tag` (ODF 1.4 Part 3 §19.351, §19.360, §19.361,
/// §19.342), from the table of [MS-LCID] 2.2: a tag as it is there before
/// one without its sort suffix, so that `es-ES` is 0x0C0A and not
/// 0x040A, `es-ES_tradnl`. `None` without a language, or for one outside
/// the table (spec §5.3.1, Q27).
fn lcid_of(element: &Element<'_>) -> Result<Option<u16>> {
    let attribute = |local: &str| element.attribute(Some(NUMBER_NS), local);
    let tag = if let Some(tag) = attribute("rfc-language-tag")? {
        tag.into_owned()
    } else {
        let Some(language) = attribute("language")? else {
            return Ok(None);
        };
        let mut tag = language.into_owned();
        for local in ["script", "country"] {
            if let Some(subtag) = attribute(local)? {
                tag.push('-');
                tag.push_str(&subtag);
            }
        }
        tag
    };
    let find = |unsorted: bool| {
        LANGUAGE_TAGS.iter().find(|(_, known)| {
            let known = if unsorted {
                known.split('_').next().unwrap_or(known)
            } else {
                known
            };
            known.eq_ignore_ascii_case(&tag)
        })
    };
    Ok(find(false).or_else(|| find(true)).map(|&(lcid, _)| lcid))
}

/// The condition of a Number Format (`>=0`) for `condition`, the
/// `style:condition` of a `style:map` (ODF 1.4 Part 3 §19.472): `value()`,
/// an operator and a number that [MS-XLS] 2.4.126 `NFPartCondNum` holds;
/// `!=` is `<>`. `None` for any other condition. A prefix bound to
/// OpenFormula is already off (spec §5.3.1). Spaces go only between the
/// tokens, not inside the operator or the number (spec §9.3).
fn condition_of(condition: &str) -> Option<String> {
    let rest = condition.trim_start().strip_prefix("value")?;
    let rest = rest.trim_start().strip_prefix('(')?;
    let rest = rest.trim_start().strip_prefix(')')?.trim_start();
    let (operator, number) = OPERATORS
        .iter()
        .find_map(|&(excel, odf)| Some((excel, rest.strip_prefix(odf)?.trim())))?;
    if !super::is_condition_number(number) {
        return None;
    }
    Some(format!("{operator}{number}"))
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
    let factor: f64 = factor.trim().parse().ok()?;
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
            Node::Date(part) => Some(part.unit),
            _ => None,
        })
        .collect();
    let mut code = 0;
    let mut color = None;
    let mut symbol = false;
    let mut out = String::new();
    let mut text = String::new();
    let flush = |out: &mut String, text: &mut String| {
        if opening.kind == Kind::Percentage {
            let mut pieces = text.split('%').map(str::to_owned).peekable();
            while let Some(mut piece) = pieces.next() {
                push_quoted_literal(out, &mut piece, false);
                if pieces.peek().is_some() {
                    out.push('%');
                }
            }
            text.clear();
        } else {
            push_quoted_literal(out, text, !units.is_empty());
        }
    };
    for node in nodes {
        if !matches!(node, Node::Text(_)) {
            flush(&mut out, &mut text);
        }
        match node {
            Node::Text(content) => text.push_str(content),
            Node::Color(name) => color = *name,
            Node::Fill(content) => {
                if let Some(c) = content.chars().next() {
                    out.push('*');
                    out.push(c);
                }
            }
            Node::TextContent => out.push('@'),
            // An empty symbol is the default of the language (user
            // decision, 6.8), one of spaces is a symbol (8.17e); `[$...]` ends a symbol at `-` or `]`. Its
            // language is its own, or else the style's.
            Node::Currency(text_of_symbol, language) => {
                if text_of_symbol.is_empty() || text_of_symbol.contains(['-', ']']) {
                    return None;
                }
                symbol = true;
                out.push_str("[$");
                out.push_str(text_of_symbol);
                if let Some(lcid) = language.or(opening.language) {
                    let _ = write!(out, "-{lcid:03X}");
                }
                out.push(']');
            }
            Node::Date(part) => {
                if part.foreign {
                    return None;
                }
                push_date(&mut out, part, &units, code, opening.elapsed)?;
                code += 1;
            }
            Node::AmPm => out.push_str("AM/PM"),
            Node::General => out.push_str("General"),
            Node::Digits(digits) => push_digits(&mut out, digits),
            Node::Unknown => return None,
        }
    }
    flush(&mut out, &mut text);
    // Excel names the colour, then the language, unless a currency symbol
    // has it: a section holds one `[$...]` ([MS-XLS] 2.4.126), and the
    // symbol's language wins (user decision, 6.8). The LCID has 3 to 8
    // hexadecimal digits.
    let mut prefix = String::new();
    if let Some(name) = color {
        let _ = write!(prefix, "[{name}]");
    }
    if let Some(lcid) = opening.language.filter(|_| !symbol) {
        let _ = write!(prefix, "[$-{lcid:03X}]");
    }
    out.insert_str(0, &prefix);
    Some(out)
}

/// What a date or time style with `nodes` gives if [`section`] or its maps
/// cannot: a built-in date, with the time if it shows one, or a duration
/// for a time style, never `General` (#353).
fn fallback(nodes: &[Node], kind: Kind) -> Option<&'static str> {
    let time = |node: &Node| {
        matches!(node, Node::Date(part)
            if matches!(part.unit, Unit::Hours | Unit::Minutes | Unit::Seconds))
    };
    let id = match kind {
        Kind::Date if nodes.iter().any(time) => super::DATE_TIME_FORMAT,
        Kind::Date => super::DATE_FORMAT,
        Kind::Time => super::DURATION_FORMAT,
        Kind::Percentage | Kind::Other => return None,
    };
    Some(super::built_in_format(id))
}

/// The code of `part`, the part `code` of a date or time with `units`;
/// the first of an `elapsed` time between brackets. Excel reads `m` as
/// the minute or the month as [`is_minute`] says: `None` for a minute or
/// a month that it would read as the other, and for an elapsed time with a date.
fn push_date(
    out: &mut String,
    part: &DatePart,
    units: &[Unit],
    code: usize,
    elapsed: bool,
) -> Option<()> {
    let DatePart {
        unit,
        long,
        textual,
        decimals,
        foreign: _,
    } = part;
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
    let unit_at = |k: Option<usize>| match k.and_then(|k| units.get(k)) {
        Some(Unit::Hours) => Some('h'),
        Some(Unit::Seconds) => Some('s'),
        _ => None,
    };
    let minute = is_minute(
        codes.len(),
        unit_at(code.checked_sub(1)),
        unit_at(Some(code + 1)),
    );
    let date = |unit: &Unit| matches!(unit, Unit::Year | Unit::Month | Unit::Day | Unit::DayOfWeek);
    let bracket = elapsed && code == 0;
    if (elapsed && units.iter().any(date))
        || (*unit == Unit::Minutes && !minute && !bracket)
        || (*unit == Unit::Month && minute)
    {
        return None;
    }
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
fn push_digits(out: &mut String, digits: &Digits) {
    match digits {
        Digits::Number {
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
                push_quoted_literal(out, &mut last, false);
            }
            push_decimals(out, *decimal_places, *min_decimal_places);
            out.push_str(&",".repeat(*scale));
            push_quoted_literal(out, &mut last, false);
        }
        Digits::Scientific {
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
        Digits::Fraction {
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
/// each character after `\`. Outside a `date` section `/` is not bare,
/// since it would make a fraction (user decision, 8.17e).
fn push_quoted_literal(out: &mut String, text: &mut String, date: bool) {
    if text.chars().all(|c| BARE.contains(c) && (date || c != '/')) {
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
        push_quoted_literal(out, &mut text, false);
        out.push(if i < len - min { '#' } else { '0' });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The data styles among `styles`, the XML of data styles as an ods
    /// holds them, read in a Memory Budget of 1 MiB.
    fn read_styles(styles: &str) -> Result<DataStyles> {
        let part = format!(
            r#"<office:styles xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:number="{NUMBER_NS}" xmlns:style="{STYLE_NS}" xmlns:fo="{FO_NS}" xmlns:loext="{LOEXT_NS}">{styles}</office:styles>"#
        );
        let mut budget = crate::memory::budget();
        let mut xml = XmlReader::new(part.as_bytes(), "styles.xml");
        let mut data_styles = DataStyles::default();
        loop {
            let opening = match xml.next(&mut budget)? {
                XmlEvent::Start(element) => DataStyles::opening(&element)?,
                XmlEvent::Eof => break,
                _ => None,
            };
            if let Some(opening) = opening {
                data_styles.read(opening, &mut xml, &mut budget)?;
            }
        }
        Ok(data_styles)
    }

    /// The Number Format of the style `N` among `styles`.
    fn format_of(styles: &str) -> String {
        read_styles(styles).unwrap().number_format("N")
    }

    /// The children of a data style count in the Memory Budget while they
    /// are read (spec §10.1): many `<number:text>` do not fit in 1 MiB.
    #[test]
    fn many_children_exceed_the_budget() {
        let error = read_styles(&format!(
            r#"<number:number-style style:name="N">{}</number:number-style>"#,
            "<number:text>x</number:text>".repeat(100_000)
        ))
        .unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::MemoryBudgetExceeded);
    }

    /// The children count with the capacity of their buffers (spec §10.1),
    /// not twice each: 8.192 `<number:text>` of one byte are 8.192 nodes
    /// and 8.192 bytes, which fit in 1 MiB.
    #[test]
    fn the_children_count_their_capacity() {
        let styles = read_styles(&format!(
            r#"<number:number-style style:name="N">{}</number:number-style>"#,
            "<number:text>x</number:text>".repeat(8_192)
        ));
        assert!(styles.is_ok(), "{styles:?}");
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
            // Outside a fraction `/` is quoted, outside the dates too
            // (user decision, 8.17e).
            ("/", r"\/0.00"),
            ("1/", r#""1/"0.00"#),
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
                format!(
                    r#"<number:number {integer}><number:embedded-text number:position="1">/</number:embedded-text></number:number>"#
                ),
                r"#\/0",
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
            // Spec §9.3 (user decision in 8.17m): a boolean is trimmed, and
            // one that is not `true` or `false` is not there.
            (
                r#"number:decimal-places="0" number:min-integer-digits="1" number:min-exponent-digits="1" number:forced-exponent-sign=" false ""#,
                "0E-0",
            ),
            (
                r#"number:decimal-places="0" number:min-integer-digits="1" number:min-exponent-digits="1" number:forced-exponent-sign="0""#,
                "0E+0",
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
            (
                "<number:text-content/><number:text> / </number:text>",
                r#"@" / ""#,
            ),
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
    /// (user decision, 6.8), as a symbol that `[$...]` cannot hold does;
    /// one of spaces only is a symbol (user decision, 8.17e).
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
                "[$ ]#,##0.00",
            ),
            (
                r#"<number:currency-symbol number:language="it" number:country="IT">  </number:currency-symbol>"#,
                "[$  -410]#,##0.00",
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

    /// A date or time style that the translator cannot read gives a built-in
    /// date or time, never `General` (spec §5.3.1, #353): `m/d/yyyy`, with
    /// the time if it shows one, `[h]:mm:ss` for a time style. So does one
    /// whose maps Excel cannot hold, or a date style applied by another.
    #[test]
    fn untranslatable_dates_and_times_stay_dates_and_times() {
        for (styles, format) in [
            (
                r#"<number:date-style style:name="N"><number:quarter/><number:year/></number:date-style>"#,
                "m/d/yyyy",
            ),
            (
                r#"<number:date-style style:name="N"><number:week-of-year/></number:date-style>"#,
                "m/d/yyyy",
            ),
            (
                r#"<number:date-style style:name="N"><number:era/><number:year/></number:date-style>"#,
                "m/d/yyyy",
            ),
            (
                r#"<number:date-style style:name="N"><number:year number:calendar="buddhist"/></number:date-style>"#,
                "m/d/yyyy",
            ),
            (
                r#"<number:date-style style:name="N"><number:quarter/><number:hours/></number:date-style>"#,
                "m/d/yyyy h:mm",
            ),
            (r#"<number:date-style style:name="N"/>"#, "m/d/yyyy"),
            (
                r#"<number:time-style style:name="N"><number:hours/><number:week-of-year/></number:time-style>"#,
                "[h]:mm:ss",
            ),
            (
                r#"<number:date-style style:name="N"><number:year/><style:map style:condition="value()&gt;=0" style:apply-style-name="gone"/></number:date-style>"#,
                "m/d/yyyy",
            ),
            (
                r#"<number:date-style style:name="Q"><number:quarter/></number:date-style><number:text-style style:name="N"><number:text-content/><style:map style:condition="value()&gt;=0" style:apply-style-name="Q"/></number:text-style>"#,
                "m/d/yyyy;@",
            ),
        ] {
            assert_eq!(format_of(styles), format, "{styles}");
        }
    }

    /// The Gregorian calendar is the one Excel has, and the numerals of
    /// another script (ODF 1.4 Part 3 §19.366) are dropped (#353).
    #[test]
    fn gregorian_calendar_and_transliteration_are_ignored() {
        for (styles, format) in [
            (
                r#"<number:date-style style:name="N"><number:year number:calendar="gregorian" number:style="long"/></number:date-style>"#,
                "yyyy",
            ),
            (
                r#"<number:number-style style:name="N" number:transliteration-format="1"><number:number number:decimal-places="0" number:min-integer-digits="1"/></number:number-style>"#,
                "0",
            ),
        ] {
            assert_eq!(format_of(styles), format, "{styles}");
        }
    }

    /// Before a section of text, LibreOffice's `value()<=` the largest f64
    /// is no condition, and Excel's `>=0` and `<0` are the signs; a
    /// condition that Excel cannot hold gives `General` (#353).
    #[test]
    fn conditions_before_a_text_section() {
        let style = |maps: &[(&str, &str)], last: &str| {
            let mut styles = String::new();
            let mut applied = String::new();
            for (k, (condition, text)) in maps.iter().enumerate() {
                let _ = write!(
                    styles,
                    r#"<number:text-style style:name="P{k}"><number:text>{text}</number:text></number:text-style>"#
                );
                let _ = write!(
                    applied,
                    r#"<style:map style:condition="value(){condition}" style:apply-style-name="P{k}"/>"#
                );
            }
            format!(
                r#"{styles}<number:text-style style:name="N">{last}{applied}</number:text-style>"#
            )
        };
        let text = "<number:text-content/>";
        let max = "&lt;=1.7976931348623157E+308";
        for (maps, last, format) in [
            (&[(max, "a")][..], text, r"\a;@"),
            (&[("&gt;=0", "a"), ("&lt;0", "b")], text, r"\a;\b;@"),
            (&[(max, "a")], "<number:text>y</number:text>", "General"),
            (&[("&lt;=1E+308", "a")], text, "General"),
            (&[("&lt;=1E+307", "a")], text, r"[<=1E+307]\a;@"),
        ] {
            assert_eq!(format_of(&style(maps, last)), format, "{maps:?} {last}");
        }
    }

    /// What the translator cannot read in another style gives `General`
    /// (spec §5.3.1): a boolean style, an element it does not know, a
    /// missing style.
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
                r#"<number:date-style style:name="N" number:automatic-order="true"><number:month/><number:text>/</number:text><number:day/><number:text>/</number:text><number:year number:style="long"/></number:date-style>"#
            ),
            "m/d/yyyy"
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
                    "<number:month/><number:text>/</number:text><number:day/><number:text>/</number:text><number:year{long}/><number:text> </number:text><number:hours/><number:text>:</number:text><number:minutes{long}/>"
                ),
                "m/d/yyyy h:mm",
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
    /// minute or a month that it would read as the other cannot be read.
    #[test]
    fn minutes_and_months_excel_would_mistake_are_not_read() {
        for (style, children, format) in [
            ("time-style", "<number:minutes/>", "[h]:mm:ss"),
            (
                "date-style",
                "<number:day/><number:text> </number:text><number:minutes/>",
                "m/d/yyyy h:mm",
            ),
            (
                "date-style",
                "<number:hours/><number:text>:</number:text><number:month/>",
                "m/d/yyyy h:mm",
            ),
            (
                "date-style",
                "<number:month/><number:text>:</number:text><number:seconds/>",
                "m/d/yyyy h:mm",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:{style} style:name="N">{children}</number:{style}>"#
                )),
                format,
                "{children}"
            );
        }
    }

    /// Only `m` or `mm` right after an hour or right before a second is the
    /// minute ([ECMA-376] Part 1 §18.8.31): a textual month there is still
    /// the month.
    #[test]
    fn a_textual_month_next_to_an_hour_is_the_month() {
        for (children, expected) in [
            (
                r#"<number:hours/><number:text> </number:text><number:month number:textual="true"/>"#,
                "h mmm",
            ),
            (
                r#"<number:month number:style="long" number:textual="true"/><number:text>:</number:text><number:seconds/>"#,
                "mmmm:s",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:date-style style:name="N">{children}</number:date-style>"#
                )),
                expected,
                "{children}"
            );
        }
    }

    /// The data styles that Excel writes in `number-formats.ods` for the
    /// row `id` of the dump.
    fn excel(id: &str) -> &'static str {
        include_str!("../../tests/files/excel/number-formats-dump.txt")
            .lines()
            .find_map(|line| line.strip_prefix(id)?.strip_prefix('\t'))
            .and_then(|fields| fields.split('\t').nth(1))
            .unwrap_or_else(|| panic!("no row {id} in the dump"))
    }

    /// The rows `sections-2`, `sections-2-red`, `sections-3`,
    /// `sections-4`, `sections-hide-all`, `sections-empty-neg` and
    /// `colors-4` of `number-formats.ods`: the last section applies the
    /// others with `style:map`, as Excel writes 2, 3 or 4 sections (ODF
    /// 1.4 Part 3 §16.3).
    #[test]
    fn sections_from_maps() {
        for (id, format) in [
            ("sections-2", "0;-0"),
            ("sections-2-red", "0.00;[Red]-0.00"),
            ("sections-3", r#"0;-0;"zero""#),
            ("sections-4", r#"0;-0;"zero";"text "@"#),
            ("sections-hide-all", ";;;"),
            ("sections-empty-neg", "0;;0"),
            ("colors-4", "[Blue]0;[Red]-0;[Green]0;[Magenta]@"),
        ] {
            assert_eq!(format_of(excel(id)), format, "{id}");
        }
    }

    /// The rows `condition-2`, `condition-scale` and `condition-text` of
    /// `number-formats.ods`: other conditions go in the sections they
    /// apply, `!=` as `<>` (ODF 1.4 Part 3 §19.472).
    #[test]
    fn conditions() {
        for (id, format) in [
            ("condition-2", "[>100]0.00;[<=-100]-0.0;0"),
            ("condition-scale", r"[>=1000]#,##0,\K;0"),
            ("condition-text", r#"[<0]"neg";[=0]"zero";0"#),
        ] {
            assert_eq!(format_of(excel(id)), format, "{id}");
        }
        assert_eq!(
            format_of(
                r#"<number:text-style style:name="NP0"><number:text>x</number:text></number:text-style><number:number-style style:name="N"><number:text>y</number:text><style:map style:condition="value() != 1.5" style:apply-style-name="NP0"/></number:number-style>"#
            ),
            r"[<>1.5]\x;\y"
        );
        // Spec §9.3 (user decision in 8.18): spaces only between the
        // tokens, not inside the operator or the number.
        for (condition, format) in [
            ("\tvalue ( ) >= 10 ", r"[>=10]\x;\y"),
            ("value()>=1 0", "General"),
            ("value()> =10", "General"),
            ("val ue()>=10", "General"),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:text-style style:name="NP0"><number:text>x</number:text></number:text-style><number:number-style style:name="N"><number:text>y</number:text><style:map style:condition="{condition}" style:apply-style-name="NP0"/></number:number-style>"#
                )),
                format,
                "{condition}"
            );
        }
        // A prefix counts if it is bound to OpenFormula, as in a Formula
        // (spec §5.3.1, user decision in 8.17e).
        let of = "urn:oasis:names:tc:opendocument:xmlns:of:1.2";
        for (declaration, condition, format) in [
            (
                format!(r#"xmlns:of="{of}""#),
                "of:value() != 1.5",
                r"[<>1.5]\x;\y",
            ),
            (format!(r#"xmlns:o="{of}""#), "o:value()>=0", r"\x;\y"),
            (String::new(), "of:value()>=0", "General"),
            (
                r#"xmlns:msoxl="urn:x""#.to_owned(),
                "msoxl:value()>=0",
                "General",
            ),
        ] {
            assert_eq!(
                format_of(&format!(
                    r#"<number:text-style style:name="NP0"><number:text>x</number:text></number:text-style><number:number-style style:name="N" {declaration}><number:text>y</number:text><style:map style:condition="{condition}" style:apply-style-name="NP0"/></number:number-style>"#
                )),
                format,
                "{condition}"
            );
        }
    }

    /// The rows `lang-it-date`, `lang-us-date`, `lang-de-day`,
    /// `lang-ja-date`, `lang-unknown`, `currency-euro-it`,
    /// `currency-dollar-us` and `currency-pound-gb` of
    /// `number-formats.ods`: the language is `[$-LCID]`, and on a currency
    /// symbol `[$symbol-LCID]` (spec §5.3.1, Q27).
    #[test]
    fn languages() {
        for (id, format) in [
            ("lang-it-date", "[$-410]dddd d mmmm yyyy"),
            ("lang-us-date", r#"[$-409]mmmm d", "yyyy"#),
            ("lang-de-day", "[$-407]dddd"),
            ("lang-ja-date", r"[$-411]yyyy\年m\月d\日"),
            ("lang-unknown", "[$-410]0.00"),
            ("currency-euro-it", "[$€-410] #,##0.00"),
            ("currency-dollar-us", "[$$-409]#,##0.00"),
            ("currency-pound-gb", "[$£-809]#,##0.00"),
        ] {
            assert_eq!(format_of(excel(id)), format, "{id}");
        }
    }

    /// The language of a currency symbol is its own, or else the one of
    /// its style, and a section holds one `[$...]` ([MS-XLS] 2.4.126): the
    /// symbol's wins (user decision, 6.8). A language outside the table of
    /// [MS-LCID] is left out; `es-ES` is 0x0C0A, not the traditional sort
    /// 0x040A; `number:rfc-language-tag` names the whole tag (ODF 1.4 Part
    /// 3 §19.360).
    #[test]
    fn languages_of_symbols_and_styles() {
        let number = r#"<number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1"/>"#;
        for (style, symbol, format) in [
            (
                r#"number:language="it" number:country="IT""#,
                "<number:currency-symbol>€</number:currency-symbol>",
                "[$€-410]0",
            ),
            (
                r#"number:language="de" number:country="DE""#,
                r#"<number:currency-symbol number:language="it" number:country="IT">€</number:currency-symbol>"#,
                "[$€-410]0",
            ),
            (r#"number:language="en""#, "", "[$-009]0"),
            (
                "",
                r#"<number:currency-symbol number:language="xx" number:country="XX">€</number:currency-symbol>"#,
                "[$€]0",
            ),
            (r#"number:language="xx""#, "", "0"),
            (
                r#"number:language="es" number:country="ES""#,
                "",
                "[$-C0A]0",
            ),
            (
                r#"number:language="ca" number:country="ES" number:rfc-language-tag="ca-ES-valencia""#,
                "",
                "[$-803]0",
            ),
            (
                r#"number:language="sr" number:script="Latn" number:country="RS""#,
                "",
                "[$-241A]0",
            ),
        ] {
            let element = if symbol.is_empty() {
                "number-style"
            } else {
                "currency-style"
            };
            assert_eq!(
                format_of(&format!(
                    r#"<number:{element} style:name="N" {style}>{symbol}{number}</number:{element}>"#
                )),
                format,
                "{style} {symbol}"
            );
        }
    }

    /// Every LCID of the table reads back as one with the same language
    /// attributes (spec §5.3.1, Q27).
    #[test]
    fn every_language_reads_back() {
        for &(lcid, _) in LANGUAGE_TAGS {
            let attributes = super::super::ods::language_attributes(lcid.into())
                .unwrap_or_else(|| panic!("{lcid:#X}"));
            let format = format_of(&format!(
                r#"<number:number-style style:name="N"{attributes}><number:number number:decimal-places="0" number:min-integer-digits="1"/></number:number-style>"#
            ));
            let read = format
                .strip_prefix("[$-")
                .and_then(|rest| rest.split_once(']'))
                .and_then(|(hex, _)| crate::hex::parse(hex))
                .unwrap_or_else(|| panic!("{lcid:#X}: {format}"));
            assert_eq!(
                super::super::ods::language_attributes(read).as_deref(),
                Some(attributes.as_str()),
                "{lcid:#X}"
            );
        }
    }

    /// Maps that no Number Format holds give `General` (spec §5.3.1): three
    /// conditions but Excel's, more than three maps, a condition on
    /// something else than `value()`, a missing style, a style that maps
    /// further.
    #[test]
    fn maps_excel_cannot_hold_give_general() {
        let p = |k: usize| {
            format!(
                r#"<number:text-style style:name="NP{k}"><number:text>x</number:text></number:text-style>"#
            )
        };
        let map = |condition: &str, k: usize| {
            format!(r#"<style:map style:condition="{condition}" style:apply-style-name="NP{k}"/>"#)
        };
        let base = |maps: &str| {
            format!(
                r#"<number:text-style style:name="N"><number:text>y</number:text>{maps}</number:text-style>"#
            )
        };
        for styles in [
            format!(
                "{}{}{}{}",
                p(0),
                p(1),
                p(2),
                base(
                    &[
                        map("value()&gt;1", 0),
                        map("value()&lt;0", 1),
                        map("value()=0", 2)
                    ]
                    .concat()
                )
            ),
            format!(
                "{}{}{}{}{}",
                p(0),
                p(1),
                p(2),
                p(3),
                base(
                    &[
                        map("value()&gt;0", 0),
                        map("value()&lt;0", 1),
                        map("value()=0", 2),
                        map("value()=1", 3)
                    ]
                    .concat()
                )
            ),
            format!("{}{}", p(0), base(&map("is-true()", 0))),
            format!("{}{}", p(0), base(&map("value()&gt;=x", 0))),
            base(&map("value()&gt;=0", 0)),
            format!(
                r#"<number:text-style style:name="NP0"><number:text>x</number:text>{}</number:text-style>{}{}"#,
                map("value()&gt;=0", 1),
                p(1),
                base(&map("value()&gt;=0", 0))
            ),
        ] {
            assert_eq!(format_of(&styles), "General", "{styles}");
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

    /// Spec §9.3 (user decision in 8.18): the integer counts,
    /// `number:style` and `number:display-factor` are read trimmed, as the
    /// tokens of the schema; a value still malformed is not there.
    #[test]
    fn attributes_are_trimmed() {
        let integer = r#"number:decimal-places=" 0 " number:min-decimal-places="0" number:min-integer-digits="&#9;1&#10;""#;
        for (children, format) in [
            (
                r#"<number:number number:decimal-places=" 2" number:min-decimal-places="2 " number:min-integer-digits=" 3 "/>"#.to_owned(),
                "000.00",
            ),
            (
                format!(
                    r#"<number:number {integer} number:display-factor=" 1000 "/>"#
                ),
                "0,",
            ),
            (
                format!(
                    r#"<number:number {integer}><number:embedded-text number:position=" 1 ">/</number:embedded-text></number:number>"#
                ),
                r"#\/0",
            ),
            (
                r#"<number:hours number:style=" long "/><number:text>:</number:text><number:minutes number:style="long"/><number:text>:</number:text><number:seconds number:style="long" number:decimal-places=" 2 "/>"#.to_owned(),
                "hh:mm:ss.00",
            ),
            (
                r#"<number:number number:decimal-places="1 0" number:min-integer-digits="1"/>"#.to_owned(),
                "General",
            ),
            (
                format!(
                    r#"<number:number {integer} number:display-factor="1 000"/>"#
                ),
                "General",
            ),
            (
                r#"<number:hours number:style="lo ng"/><number:text>:</number:text><number:minutes number:style="long"/>"#.to_owned(),
                "h:mm",
            ),
        ] {
            let style = if children.contains("hours") {
                "time-style"
            } else {
                "number-style"
            };
            assert_eq!(
                format_of(&format!(
                    r#"<number:{style} style:name="N">{children}</number:{style}>"#
                )),
                format,
                "{children}"
            );
        }
    }

    /// Every data style that Excel writes in `number-formats.ods` reads
    /// back as a Number Format that the writer turns into the same XML, but
    /// those with an era or another calendar, which give `m/d/yyyy`, and
    /// the one with another script, which is dropped. The data styles of our writer read back alike too, the
    /// ones that differ from Excel's included.
    #[test]
    fn excel_data_styles_read_back_alike() {
        let dump = include_str!("../../tests/files/excel/number-formats-dump.txt");
        let mut read = 0;
        for line in dump.lines() {
            let mut fields = line.split('\t');
            let (Some(id), Some(source), Some(excel)) =
                (fields.next(), fields.next(), fields.next())
            else {
                panic!("a line of the dump has fewer than 3 fields: {line}");
            };
            let format = format_of(excel);
            if ["number:era", r#"calendar="buddhist""#]
                .iter()
                .any(|outside| excel.contains(outside))
            {
                assert_eq!(format, "m/d/yyyy", "{id}");
            } else if excel.contains("number:transliteration") {
                assert_eq!(format, "[$-409]d/m/yyyy", "{id}");
            } else {
                let written = super::super::ods::data_style(&format, "N")
                    .unwrap_or_else(|error| panic!("{id}: {format}: {error}"));
                assert_eq!(written, excel, "{id}: {format}");
                read += 1;
            }
            if let Ok(ours) = super::super::ods::data_style(source, "N") {
                let again = super::super::ods::data_style(&format_of(&ours), "N");
                assert_eq!(again.ok().as_deref(), Some(ours.as_str()), "{id}: {source}");
            }
        }
        assert_eq!(read, 85);
    }

    /// The styles give back to the Memory Budget what they held.
    #[test]
    fn release_gives_back_the_budget() {
        let mut budget = crate::memory::budget();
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
