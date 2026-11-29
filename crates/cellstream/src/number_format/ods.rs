//! Number Format → ods data style (spec §5.3.1; ODF 1.4 Part 3 §16.29).

use std::fmt::Write as _;

use super::lcids::LANGUAGE_TAGS;
use crate::serial::DateKind;
use crate::{Error, ErrorKind, Result};

/// `format`, a Number Format in Excel syntax, as the ods data style `name`
/// (spec §5.3.1, Q25–Q28).
///
/// # Errors
///
/// [`crate::ErrorKind::InvalidValue`] for a malformed format, or one outside
/// the subset that ods can hold.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the ods Writer from 6.17")
)]
pub(super) fn data_style(format: &str, name: &str) -> Result<String> {
    super::validate(format)?;
    sections_style(format, name).map_err(|reason| {
        Error::new(
            ErrorKind::InvalidValue,
            format!("number format {format:?} cannot be written in ods: {reason}"),
        )
    })
}

/// The data style `name` of a Value written without a Number Format (spec
/// §5.3.1, Q28): for a Date and a `DateTime`, the built-in formats 14 and 22
/// with `number:automatic-order="true"` (ODF 1.4 Part 3 §19.340), so that
/// the application shows them in the order of the user's language, as Excel
/// does with the built-in identifiers; for a Duration, `[h]:mm:ss`; for a
/// Bool (`None`), a `number:boolean-style`.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the ods Writer from 6.17")
)]
pub(super) fn default_style(kind: Option<DateKind>, name: &str) -> String {
    let (format, automatic_order) = match kind {
        None => {
            return format!(
                r#"<number:boolean-style style:name="{name}"><number:boolean/></number:boolean-style>"#
            );
        }
        Some(DateKind::Date) => (super::built_in_format(super::DATE_FORMAT), true),
        Some(DateKind::DateTime) => (super::built_in_format(super::DATE_TIME_FORMAT), true),
        Some(DateKind::Duration) => (super::built_in_format(super::DURATION_FORMAT), false),
    };
    let style = parts(format)
        .and_then(|parts| section_style(&parts, name, ""))
        .unwrap_or_default();
    if automatic_order {
        style.replacen(
            &format!(r#"style:name="{name}""#),
            &format!(r#"style:name="{name}" number:automatic-order="true""#),
            1,
        )
    } else {
        style
    }
}

/// The data styles of the sections of `format`: one per section but the
/// last, named `{name}P0`, `{name}P1`..., then the style `name` of the last
/// section, which applies them with a `style:map` each (ODF 1.4 Part 3
/// §16.3), as Excel writes them: `value()>=0` for the first of 2 sections,
/// `value()>0` and `value()<0` for the first two of 3, `value()=0` too for
/// the third of 4; a condition (`[>100]`) replaces them on the first of 2,
/// or on both the first two of 3. The other combinations of conditions
/// have no form Excel shows (user decision, 6.7).
fn sections_style(format: &str, name: &str) -> std::result::Result<String, String> {
    let sections = super::split_sections(format)?
        .into_iter()
        .map(parts)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let conditions: Vec<Option<&str>> = sections
        .iter()
        .map(|parts| {
            parts.iter().find_map(|p| match p {
                Part::Condition(condition) => Some(condition.as_str()),
                _ => None,
            })
        })
        .collect();
    let defaults: &[&str] = match sections.len() {
        1 => &[],
        2 => &[">=0"],
        3 => &[">0", "<0"],
        _ => &[">0", "<0", "=0"],
    };
    let mapped = sections.len() - 1;
    let explicit = conditions[..mapped].iter().all(Option::is_some) && mapped <= 2;
    if conditions[mapped].is_some() || !(explicit || conditions.iter().all(Option::is_none)) {
        return Err("its conditions have no form Excel shows in ods (#350)".into());
    }
    let mut out = String::new();
    let mut maps = String::new();
    for (k, parts) in sections[..mapped].iter().enumerate() {
        out.push_str(&section_style(parts, &format!("{name}P{k}"), "")?);
        maps.push_str(r#"<style:map style:condition="value()"#);
        crate::xml::push_attribute(&mut maps, conditions[k].unwrap_or(defaults[k]));
        let _ = write!(maps, r#"" style:apply-style-name="{name}P{k}"/>"#);
    }
    out.push_str(&section_style(&sections[mapped], name, &maps)?);
    Ok(out)
}

/// `<element attributes>children</element>`, or `<element attributes/>`
/// without children, as Excel writes an empty section.
fn element(element: &str, attributes: &str, children: &str) -> String {
    if children.is_empty() {
        format!("<{element}{attributes}/>")
    } else {
        format!("<{element}{attributes}>{children}</{element}>")
    }
}

/// `true` for a part of a number.
fn is_number(part: &Part) -> bool {
    matches!(
        part,
        Part::Placeholder(_)
            | Part::Digit(_)
            | Part::Dot
            | Part::Comma
            | Part::Slash
            | Part::General
            | Part::Exponent(_)
    )
}

/// The data style `name` of one section, ending with `maps`, or why ods
/// cannot hold it. A section with neither digits nor `@` is a text-style,
/// as Excel writes `"zero"`.
fn section_style(parts: &[Part], name: &str, maps: &str) -> std::result::Result<String, String> {
    let (symbol, language) = parts
        .iter()
        .find_map(|p| match p {
            Part::Locale { symbol, language } => Some((symbol.as_str(), language.as_str())),
            _ => None,
        })
        .unwrap_or_default();
    if parts
        .iter()
        .any(|p| matches!(p, Part::Date(..) | Part::Elapsed(..)))
    {
        return date_style(parts, name, language, maps);
    }
    let element_name = if parts.contains(&Part::At) || !parts.iter().any(is_number) {
        "number:text-style"
    } else if parts.contains(&Part::Percent) {
        "number:percentage-style"
    } else if !symbol.is_empty() {
        "number:currency-style"
    } else {
        "number:number-style"
    };
    if parts.iter().filter(|p| matches!(p, Part::Fill(_))).count() > 1 {
        return Err("ods has room for one fill character".into());
    }
    let mut out = String::new();
    push_color(&mut out, parts);
    let mut text = String::new();
    let number = parts.iter().position(is_number).map(|first| {
        let mut end = parts.iter().rposition(is_number).unwrap_or(first) + 1;
        // Excel puts the text after an integer without decimals inside the
        // number, at position 0.
        let integer = !parts[first..end].iter().any(|p| {
            matches!(
                p,
                Part::Dot | Part::Slash | Part::General | Part::Exponent(_)
            )
        });
        if integer {
            end += parts[end..]
                .iter()
                .take_while(|p| matches!(p, Part::Literal(_)))
                .count();
        }
        first..end
    });
    for (i, part) in parts.iter().enumerate() {
        match number.clone() {
            Some(number) if i == number.start => {
                push_text(&mut out, &mut text);
                push_number(&mut out, &parts[number])?;
            }
            Some(number) if number.contains(&i) => {}
            _ if *part == Part::At => {
                push_text(&mut out, &mut text);
                out.push_str("<number:text-content/>");
            }
            _ => match part {
                // ODF 1.4 Part 3 §16.29.9; a percentage or a text style
                // has no symbol, only text.
                Part::Locale { symbol, .. } if element_name == "number:currency-style" => {
                    push_text(&mut out, &mut text);
                    let _ = write!(out, "<number:currency-symbol{language}>");
                    crate::xml::push_text(&mut out, symbol);
                    out.push_str("</number:currency-symbol>");
                }
                Part::Locale { symbol, .. } => text.push_str(symbol),
                Part::Fill(c) => {
                    push_text(&mut out, &mut text);
                    push_fill(&mut out, *c);
                }
                _ => text.push_str(part.text()),
            },
        }
    }
    push_text(&mut out, &mut text);
    out.push_str(maps);
    Ok(element(
        element_name,
        &format!(r#" style:name="{name}"{language}"#),
        &out,
    ))
}

/// The colour of `parts`, if any, which comes first in a data style (ODF
/// 1.4 Part 3 §16.29.29).
fn push_color(out: &mut String, parts: &[Part]) {
    if let Some(rgb) = parts.iter().find_map(|p| match p {
        Part::Color(rgb) => Some(rgb),
        _ => None,
    }) {
        let _ = write!(out, r#"<style:text-properties fo:color="{rgb}"/>"#);
    }
}

/// The date or time style `name` of a section with date or time codes
/// (ODF 1.4 Part 3 §16.29.11, §16.29.19): a date-style with a year, a
/// month or a day, otherwise a time-style. `m` is the minute right after
/// an hour or right before a second ([ECMA-376] Part 1 18.8.31), the
/// month elsewhere; one code is short, two long, and `mmm`/`mmmm`,
/// `ddd`/`dddd` are the names. It ends with `maps`.
fn date_style(
    parts: &[Part],
    name: &str,
    language: &str,
    maps: &str,
) -> std::result::Result<String, String> {
    let codes: Vec<(usize, char)> = parts
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match p {
            Part::Date(unit, _) | Part::Elapsed(unit, _) => Some((i, *unit)),
            _ => None,
        })
        .collect();
    let unit_at = |k: Option<usize>| k.and_then(|k| codes.get(k)).map(|&(_, unit)| unit);
    let elapsed = parts.iter().any(|p| matches!(p, Part::Elapsed(..)));
    let minute = |k: usize| {
        codes[k].1 == 'm'
            && (matches!(parts[codes[k].0], Part::Elapsed(..))
                || unit_at(k.checked_sub(1)) == Some('h')
                || unit_at(Some(k + 1)) == Some('s'))
    };
    let date = (0..codes.len()).any(|k| matches!(codes[k].1, 'y' | 'd' | 'm') && !minute(k));
    if date && elapsed {
        return Err("a date-style has no elapsed time".into());
    }
    if parts.contains(&Part::General) {
        return Err("a date or time has no General in ods".into());
    }
    let element_name = if date {
        "number:date-style"
    } else {
        "number:time-style"
    };
    // ODF 1.4 Part 3 §19.369: an elapsed time keeps counting past 24 hours
    // or 60 minutes.
    let truncate = if elapsed {
        r#" number:truncate-on-overflow="false""#
    } else {
        ""
    };
    let mut out = String::new();
    push_color(&mut out, parts);
    let mut text = String::new();
    let mut code = 0;
    let mut i = 0;
    while let Some(part) = parts.get(i) {
        i += 1;
        let (unit, len) = match part {
            Part::Date(unit, len) | Part::Elapsed(unit, len) => (*unit, *len),
            Part::AmPm => {
                push_text(&mut out, &mut text);
                out.push_str("<number:am-pm/>");
                continue;
            }
            Part::Fill(c) => {
                push_text(&mut out, &mut text);
                push_fill(&mut out, *c);
                continue;
            }
            _ => {
                text.push_str(part.text());
                continue;
            }
        };
        push_text(&mut out, &mut text);
        let (element, attributes) = match (unit, len) {
            ('y', 2) => ("year", ""),
            ('y', _) => ("year", r#" number:style="long""#),
            ('m', 1) if minute(code) => ("minutes", ""),
            ('m', _) if minute(code) => ("minutes", r#" number:style="long""#),
            ('m', 1) => ("month", ""),
            ('m', 2) => ("month", r#" number:style="long""#),
            ('m', 3) => ("month", r#" number:textual="true""#),
            ('m', 4) => ("month", r#" number:style="long" number:textual="true""#),
            ('d', 1) => ("day", ""),
            ('d', 2) => ("day", r#" number:style="long""#),
            ('d', 3) => ("day-of-week", ""),
            ('d', _) => ("day-of-week", r#" number:style="long""#),
            ('h', 1) => ("hours", ""),
            ('h', _) => ("hours", r#" number:style="long""#),
            ('s', 1) => ("seconds", ""),
            ('s', _) => ("seconds", r#" number:style="long""#),
            _ => return Err(format!("{len} {unit:?} in a row has no ods form")),
        };
        code += 1;
        let _ = write!(out, "<number:{element}{attributes}");
        // The sub-seconds, `.0` to `.000` after the seconds (§16.29.22).
        if unit == 's' && parts.get(i) == Some(&Part::Dot) {
            let zeros = parts[i + 1..]
                .iter()
                .take_while(|p| **p == Part::Placeholder('0'))
                .count();
            let _ = write!(out, r#" number:decimal-places="{zeros}""#);
            i += 1 + zeros;
        }
        out.push_str("/>");
    }
    push_text(&mut out, &mut text);
    out.push_str(maps);
    Ok(element(
        element_name,
        &format!(r#" style:name="{name}"{language}{truncate}"#),
        &out,
    ))
}

/// `<number:fill-character>` for `*c` (Q26).
fn push_fill(out: &mut String, c: char) {
    out.push_str("<number:fill-character>");
    crate::xml::push_text(out, &c.to_string());
    out.push_str("</number:fill-character>");
}

/// Writes the text gathered so far as one `<number:text>`, since two in a
/// row are not allowed (ODF 1.4 Part 3 §16.29.1), and empties it.
fn push_text(out: &mut String, text: &mut String) {
    if !text.is_empty() {
        out.push_str("<number:text>");
        crate::xml::push_text(out, text);
        out.push_str("</number:text>");
        text.clear();
    }
}

/// One part of a section, with what the data style needs of it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    /// `0`, `#` or `?`.
    Placeholder(char),
    /// `1` to `9`, in the denominator of a fraction.
    Digit(char),
    Dot,
    Comma,
    Slash,
    General,
    Percent,
    /// `@`, the text of the Cell.
    At,
    /// `E+` or `E-`, with its sign.
    Exponent(char),
    /// Text shown as it is: quoted, after `\`, an unquoted literal
    /// character, or the space of `_x` (Q26).
    Literal(String),
    /// `*x`, the character that fills the width of the Cell (Q26).
    Fill(char),
    /// One of the 8 named colours, as `#RRGGBB`.
    Color(&'static str),
    /// `[$symbol-LCID]`: the currency symbol, maybe empty, and the
    /// attributes of the language, empty without an LCID.
    Locale {
        symbol: String,
        language: String,
    },
    /// A run of `y`, `m`, `d`, `h` or `s`, and its length.
    Date(char, usize),
    /// `[h]`, `[mm]`, `[ss]`...: the unit and the length.
    Elapsed(char, usize),
    /// `AM/PM`.
    AmPm,
    /// `[>100]`, as the operator and the number of a `style:condition`
    /// after `value()`: `>100`.
    Condition(String),
}

/// The 8 colours a Number Format names ([MS-XLS] 2.4.126 `NFPartColor`),
/// as Excel writes them in `number-formats.ods`.
pub(super) const COLORS: [(&str, &str); 8] = [
    ("Black", "#000000"),
    ("Blue", "#0000FF"),
    ("Cyan", "#00FFFF"),
    ("Green", "#00FF00"),
    ("Magenta", "#FF00FF"),
    ("Red", "#FF0000"),
    ("White", "#FFFFFF"),
    ("Yellow", "#FFFF00"),
];

/// The part of `[inside]`.
fn bracket(inside: &str) -> std::result::Result<Part, String> {
    if let Some(&(_, rgb)) = COLORS.iter().find(|(color, _)| *color == inside) {
        return Ok(Part::Color(rgb));
    }
    if let Some(unit) = inside.chars().next()
        && matches!(unit, 'h' | 'm' | 's')
        && inside.chars().all(|c| c == unit)
    {
        return Ok(Part::Elapsed(unit, inside.len()));
    }
    // [MS-XLS] 2.4.126 `NFPartLocaleID`: `$`, the symbol, then `-` and the
    // LCID in hexadecimal.
    if let Some(locale) = inside.strip_prefix('$') {
        let (symbol, lcid) = match locale.rsplit_once('-') {
            Some((symbol, lcid)) => (symbol, Some(lcid)),
            None => (locale, None),
        };
        let language = match lcid {
            None => String::new(),
            Some(lcid) => u32::from_str_radix(lcid, 16)
                .ok()
                .and_then(language_attributes)
                .ok_or_else(|| format!("the LCID of [{inside}] is not in [MS-LCID]"))?,
        };
        return Ok(Part::Locale {
            symbol: symbol.into(),
            language,
        });
    }
    // [MS-XLS] 2.4.126 `NFPartCond`; ODF 1.4 Part 3 §19.472 writes `<>` as
    // `!=`.
    for (excel, odf) in [
        ("<=", "<="),
        ("<>", "!="),
        (">=", ">="),
        ("<", "<"),
        (">", ">"),
        ("=", "="),
    ] {
        if let Some(number) = inside.strip_prefix(excel) {
            return Ok(Part::Condition(format!("{odf}{number}")));
        }
    }
    Err(format!("[{inside}] is outside the subset that ods holds"))
}

impl Part {
    /// What the part shows as text, outside a number.
    fn text(&self) -> &str {
        match self {
            Self::Percent => "%",
            Self::Slash => "/",
            Self::Literal(text) => text,
            _ => "",
        }
    }
}

/// The parts of a well-formed section ([MS-XLS] 2.4.126).
fn parts(section: &str) -> std::result::Result<Vec<Part>, String> {
    let chars: Vec<char> = section.chars().collect();
    let mut parts = Vec::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let rest = &chars[i..];
        let mut len = 1;
        let part = match c {
            '0' | '#' | '?' => Part::Placeholder(c),
            '1'..='9' => Part::Digit(c),
            '.' => Part::Dot,
            ',' => Part::Comma,
            '/' => Part::Slash,
            '[' => {
                let end = rest.iter().position(|&c| c == ']').unwrap_or(rest.len());
                len = end + 1;
                bracket(&rest[1..end].iter().collect::<String>())?
            }
            '%' => Part::Percent,
            '@' => Part::At,
            'y' | 'm' | 'd' | 'h' | 's' => {
                len = rest.iter().take_while(|&&r| r == c).count();
                Part::Date(c, len)
            }
            'A' if rest.starts_with(&['A', 'M', '/', 'P', 'M']) => {
                len = "AM/PM".len();
                Part::AmPm
            }
            'A' | 'a' if rest.get(1) == Some(&'/') => {
                return Err("A/P is outside the subset that ods holds".into());
            }
            'E' => {
                len = 2;
                Part::Exponent(rest.get(1).copied().unwrap_or('+'))
            }
            'G' => {
                len = "General".len();
                Part::General
            }
            '"' => {
                let end = rest[1..]
                    .iter()
                    .position(|&c| c == '"')
                    .map_or(rest.len(), |at| at + 2);
                len = end;
                Part::Literal(rest[1..end.saturating_sub(1).max(1)].iter().collect())
            }
            '\\' => {
                len = 2;
                Part::Literal(rest.get(1).map_or_else(String::new, char::to_string))
            }
            // Q26: the room of a character becomes a space.
            '_' => {
                len = 2;
                Part::Literal(" ".into())
            }
            '*' => {
                len = 2;
                Part::Fill(rest.get(1).copied().unwrap_or(' '))
            }
            other => Part::Literal(other.to_string()),
        };
        parts.push(part);
        i += len;
    }
    Ok(parts)
}

/// The digit placeholders of `parts`.
fn placeholders(parts: &[Part]) -> Vec<char> {
    parts
        .iter()
        .filter_map(|p| match p {
            Part::Placeholder(c) => Some(*c),
            _ => None,
        })
        .collect()
}

/// The digits shown at least for `placeholders` of an integer part: those
/// from the first `0`.
fn min_integer_digits(placeholders: &[char]) -> usize {
    placeholders
        .iter()
        .position(|&c| c == '0')
        .map_or(0, |first| placeholders.len() - first)
}

/// `<number:fraction>` (ODF 1.4 Part 3 §16.29.7) for the placeholders
/// before and after the slash. Before it, a run of placeholders, then
/// the space that Excel shows between them, is the integer part; the
/// placeholders of the numerator and of the denominator each count as a
/// digit (`?` too, as Excel writes them), and a denominator in digits is
/// fixed. ODF has no text inside a fraction, nor a denominator both fixed
/// and in digits.
fn push_fraction(
    out: &mut String,
    before: &[Part],
    after: &[Part],
) -> std::result::Result<(), String> {
    let spaces = |p: &Part| match p {
        Part::Literal(text) => text.chars().all(|c| c == ' '),
        _ => true,
    };
    if !before.iter().all(spaces) || after.iter().any(|p| matches!(p, Part::Literal(_))) {
        return Err("a fraction has text among its digits".into());
    }
    // A fixed denominator starts with 1 to 9; its zeros are digits.
    let fixed = after.iter().any(|p| matches!(p, Part::Digit(_)));
    let mixed = !matches!(after.first(), Some(Part::Digit(_)))
        || after
            .iter()
            .any(|p| matches!(p, Part::Placeholder('#' | '?')));
    if fixed && mixed {
        return Err("a denominator mixes digits and placeholders".into());
    }
    let numerator_start = before
        .iter()
        .rposition(|p| !matches!(p, Part::Placeholder(_)))
        .map_or(0, |at| at + 1);
    let (integer, numerator) = before.split_at(numerator_start);
    out.push_str("<number:fraction");
    if !integer.is_empty() {
        let _ = write!(
            out,
            r#" number:min-integer-digits="{}""#,
            min_integer_digits(&placeholders(integer))
        );
    }
    let _ = write!(
        out,
        r#" number:min-numerator-digits="{}""#,
        placeholders(numerator).len()
    );
    let denominator: String = after
        .iter()
        .filter_map(|p| match p {
            Part::Digit(c) | Part::Placeholder(c) => Some(*c),
            _ => None,
        })
        .collect();
    if fixed {
        let _ = write!(out, r#" number:denominator-value="{denominator}""#);
    } else {
        let digits = denominator.len();
        let _ = write!(
            out,
            r#" number:min-denominator-digits="{digits}" number:max-denominator-value="{}""#,
            "9".repeat(digits)
        );
    }
    out.push_str("/>");
    Ok(())
}

/// `<number:number>` for the digit placeholders of `parts` (ODF 1.4 Part 3
/// §16.29.3): a `0` shows its digit, so the digits from the first `0` of
/// the integer part, and up to the last `0` of the decimals, are the
/// minimum; a comma followed by an integer placeholder groups thousands,
/// any other divides by 1000 (`number:display-factor`). Without a minimum
/// of decimals, an integer shows no separator (`number:decimal-replacement`
/// empty, as Excel writes `#.##`). `General` has no decimals set, as Excel
/// writes it.
///
/// Text among the integer digits, or after them without decimals, is
/// embedded at its position counted from the decimal separator (§16.29.4);
/// elsewhere in a number it has no place, but the space before the
/// numerator of a fraction.
fn push_number(out: &mut String, parts: &[Part]) -> std::result::Result<(), String> {
    if parts.contains(&Part::General) {
        out.push_str(r#"<number:number number:min-integer-digits="1"/>"#);
        return Ok(());
    }
    if let Some(slash) = parts.iter().position(|p| *p == Part::Slash) {
        return push_fraction(out, &parts[..slash], &parts[slash + 1..]);
    }
    let exponent = parts.iter().position(|p| matches!(p, Part::Exponent(_)));
    let (parts, exponent) = match exponent {
        Some(at) => (&parts[..at], Some(&parts[at..])),
        None => (parts, None),
    };
    if exponent.is_some()
        && parts
            .iter()
            .chain(exponent.into_iter().flatten())
            .any(|p| matches!(p, Part::Literal(_)))
    {
        return Err("a scientific number has text among its digits".into());
    }
    let dot = parts
        .iter()
        .position(|p| *p == Part::Dot)
        .unwrap_or(parts.len());
    let (integer, decimals) = parts.split_at(dot);
    let (integer_digits, decimal_digits) = (placeholders(integer), placeholders(decimals));
    let min_integer = min_integer_digits(&integer_digits);
    let min_decimals = decimal_digits
        .iter()
        .rposition(|&c| c == '0')
        .map_or(0, |last| last + 1);
    let common = format!(
        r#" number:decimal-places="{}" number:min-decimal-places="{min_decimals}" number:min-integer-digits="{min_integer}""#,
        decimal_digits.len()
    );
    // ODF 1.4 Part 3 §16.29.6: the integer placeholders are the interval
    // of the exponent (3 for engineering notation, `##0.0E+0`).
    if let Some(exponent) = exponent {
        let forced = exponent.first() == Some(&Part::Exponent('+'));
        let _ = write!(
            out,
            r#"<number:scientific-number{common} number:min-exponent-digits="{}" number:exponent-interval="{}" number:forced-exponent-sign="{forced}"/>"#,
            placeholders(exponent).len(),
            integer_digits.len()
        );
        return Ok(());
    }
    if decimals.iter().any(|p| matches!(p, Part::Literal(_))) {
        return Err("text among the decimals has no place in ods".into());
    }
    // (position, text), from the left; texts at the same position merge.
    let mut embedded: Vec<(usize, String)> = Vec::new();
    for (i, part) in integer.iter().enumerate() {
        if let Part::Literal(text) = part {
            let position = placeholders(&integer[i..]).len();
            match embedded.last_mut() {
                Some((last, merged)) if *last == position => merged.push_str(text),
                _ => embedded.push((position, text.clone())),
            }
        }
    }
    let groups = |i: usize| {
        integer[i..]
            .iter()
            .any(|p| matches!(p, Part::Placeholder(_)))
    };
    let grouping = (0..integer.len()).any(|i| integer[i] == Part::Comma && groups(i));
    let scale = (0..parts.len())
        .filter(|&i| parts[i] == Part::Comma && !(i < dot && groups(i)))
        .count();
    let _ = write!(out, "<number:number{common}");
    if grouping {
        out.push_str(r#" number:grouping="true""#);
    }
    if scale > 0 {
        let _ = write!(out, r#" number:display-factor="1{}""#, "000".repeat(scale));
    }
    if !decimal_digits.is_empty() && min_decimals == 0 {
        out.push_str(r#" number:decimal-replacement="""#);
    }
    if embedded.is_empty() {
        out.push_str("/>");
        return Ok(());
    }
    out.push('>');
    for (position, text) in embedded {
        let _ = write!(
            out,
            r#"<number:embedded-text number:position="{position}">"#
        );
        crate::xml::push_text(out, &text);
        out.push_str("</number:embedded-text>");
    }
    out.push_str("</number:number>");
    Ok(())
}

/// The attributes of the language of `[$-LCID]` on a data style or a
/// `number:currency-symbol`, with a space before each: `number:language`,
/// `number:script` and `number:country` (ODF 1.4 Part 3 §19.351, §19.361,
/// §19.342), from the tag of [MS-LCID] 2.2 without its sort suffix
/// (`es-ES_tradnl`). A tag with other subtags (`ca-ES-valencia`) adds
/// `number:rfc-language-tag` (§19.360). `None` for an LCID outside the
/// table, bits beyond the 16 of the Language ID included (spec §5.3.1, Q27).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the data styles from 6.7b")
)]
pub(super) fn language_attributes(lcid: u32) -> Option<String> {
    let lcid = u16::try_from(lcid).ok()?;
    let at = LANGUAGE_TAGS
        .binary_search_by_key(&lcid, |&(id, _)| id)
        .ok()?;
    let tag = LANGUAGE_TAGS[at].1;
    let tag = tag.split_once('_').map_or(tag, |(tag, _sort)| tag);
    let mut subtags = tag.split('-');
    let language = subtags.next()?;
    let (mut script, mut country, mut other) = (None, None, false);
    for subtag in subtags {
        let letters = subtag.bytes().all(|b| b.is_ascii_alphabetic());
        let digits = subtag.bytes().all(|b| b.is_ascii_digit());
        match subtag.len() {
            4 if letters && script.is_none() && country.is_none() => script = Some(subtag),
            2 if letters && country.is_none() => country = Some(subtag),
            3 if digits && country.is_none() => country = Some(subtag),
            _ => other = true,
        }
    }
    let mut attributes = format!(r#" number:language="{language}""#);
    // Writing to a String does not fail.
    if let Some(script) = script {
        let _ = write!(attributes, r#" number:script="{script}""#);
    }
    if let Some(country) = country {
        let _ = write!(attributes, r#" number:country="{country}""#);
    }
    if other {
        let _ = write!(attributes, r#" number:rfc-language-tag="{tag}""#);
    }
    Some(attributes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `format` written as the data style `N1`.
    fn n1(format: &str) -> String {
        data_style(format, "N1").unwrap_or_else(|error| panic!("{format:?}: {error}"))
    }

    /// The data styles Excel writes in `number-formats.ods` for the rows
    /// `int`, `dec2`, `thousands` and `thousands-dec2`.
    #[test]
    fn digit_placeholders_give_a_number() {
        assert_eq!(
            n1("0"),
            r#"<number:number-style style:name="N1"><number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1"/></number:number-style>"#
        );
        assert_eq!(
            n1("0.00"),
            r#"<number:number-style style:name="N1"><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"/></number:number-style>"#
        );
        assert_eq!(
            n1("#,##0.00"),
            r#"<number:number-style style:name="N1"><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:grouping="true"/></number:number-style>"#
        );
    }

    /// The rows `general`, `hash`, `hash-dec`, `leading-zeros`,
    /// `scale-thousands`, `scale-millions`, `question-dec` and
    /// `question-int` of `number-formats.ods`: `?` outside a fraction is
    /// `#` (Q26), `#.##` shows no separator for an integer.
    #[test]
    fn placeholders_scale_and_general() {
        let number = |attributes: &str| {
            format!(
                r#"<number:number-style style:name="N1"><number:number {attributes}/></number:number-style>"#
            )
        };
        for (format, attributes) in [
            ("General", r#"number:min-integer-digits="1""#),
            (
                "#",
                r#"number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="0""#,
            ),
            (
                "#.##",
                r#"number:decimal-places="2" number:min-decimal-places="0" number:min-integer-digits="0" number:decimal-replacement="""#,
            ),
            (
                "000.0",
                r#"number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="3""#,
            ),
            (
                "#,##0,",
                r#"number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1" number:grouping="true" number:display-factor="1000""#,
            ),
            (
                "0.0,,",
                r#"number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="1" number:display-factor="1000000""#,
            ),
            (
                "0.0??",
                r#"number:decimal-places="3" number:min-decimal-places="1" number:min-integer-digits="1""#,
            ),
            (
                "??0.0",
                r#"number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="1""#,
            ),
        ] {
            assert_eq!(n1(format), number(attributes), "{format}");
        }
    }

    /// The rows `sci`, `sci-engineering` and `sci-minus` of
    /// `number-formats.ods`: the integer placeholders are the interval of
    /// the exponent, `E-` shows no `+`.
    #[test]
    fn an_exponent_gives_a_scientific_number() {
        let scientific = |attributes: &str| {
            format!(
                r#"<number:number-style style:name="N1"><number:scientific-number {attributes}/></number:number-style>"#
            )
        };
        for (format, attributes) in [
            (
                "0.00E+00",
                r#"number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:min-exponent-digits="2" number:exponent-interval="1" number:forced-exponent-sign="true""#,
            ),
            (
                "##0.0E+0",
                r#"number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="1" number:min-exponent-digits="1" number:exponent-interval="3" number:forced-exponent-sign="true""#,
            ),
            (
                "0.00E-00",
                r#"number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:min-exponent-digits="2" number:exponent-interval="1" number:forced-exponent-sign="false""#,
            ),
        ] {
            assert_eq!(n1(format), scientific(attributes), "{format}");
        }
    }

    /// The rows `fraction-1`, `fraction-2`, `fraction-quarters`,
    /// `fraction-hundredths` and `fraction-improper` of
    /// `number-formats.ods`.
    #[test]
    fn a_slash_gives_a_fraction() {
        let fraction = |attributes: &str| {
            format!(
                r#"<number:number-style style:name="N1"><number:fraction {attributes}/></number:number-style>"#
            )
        };
        for (format, attributes) in [
            (
                "# ?/?",
                r#"number:min-integer-digits="0" number:min-numerator-digits="1" number:min-denominator-digits="1" number:max-denominator-value="9""#,
            ),
            (
                "# ??/??",
                r#"number:min-integer-digits="0" number:min-numerator-digits="2" number:min-denominator-digits="2" number:max-denominator-value="99""#,
            ),
            (
                "# ?/4",
                r#"number:min-integer-digits="0" number:min-numerator-digits="1" number:denominator-value="4""#,
            ),
            (
                "# ??/100",
                r#"number:min-integer-digits="0" number:min-numerator-digits="2" number:denominator-value="100""#,
            ),
            (
                "?/?",
                r#"number:min-numerator-digits="1" number:min-denominator-digits="1" number:max-denominator-value="9""#,
            ),
        ] {
            assert_eq!(n1(format), fraction(attributes), "{format}");
        }
    }

    /// The rows `literal-quoted`, `literal-backslash`, `literal-unit`,
    /// `condition-scale` (its first section), `sections-2-paren` and
    /// `pad-underscore` (their positive sections) of `number-formats.ods`:
    /// Excel puts the text after an integer without decimals inside the
    /// number, at position 0.
    #[test]
    fn literal_text_goes_around_or_inside_the_number() {
        let style = |body: &str| {
            format!(r#"<number:number-style style:name="N1">{body}</number:number-style>"#)
        };
        let dec2 = r#"<number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"/>"#;
        let int = r#"number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1""#;
        for (format, body) in [
            (r#""EUR "0.00"#, format!("<number:text>EUR </number:text>{dec2}")),
            (r"\$0.00", format!("<number:text>$</number:text>{dec2}")),
            (r#"0.00" kg""#, format!("{dec2}<number:text> kg</number:text>")),
            (
                r#"#,##0,"K""#,
                r#"<number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1" number:grouping="true" number:display-factor="1000"><number:embedded-text number:position="0">K</number:embedded-text></number:number>"#.into(),
            ),
            (
                r"\(0\)",
                format!(
                    r#"<number:text>(</number:text><number:number {int}><number:embedded-text number:position="0">)</number:embedded-text></number:number>"#
                ),
            ),
            (
                "0_)",
                format!(
                    r#"<number:number {int}><number:embedded-text number:position="0"> </number:embedded-text></number:number>"#
                ),
            ),
        ] {
            assert_eq!(n1(format), style(&body), "{format}");
        }
    }

    /// Text among the integer digits is embedded where it is, counted
    /// from the decimal separator (ODF 1.4 Part 3 §16.29.4); among the
    /// decimals ODF has no place for it.
    #[test]
    fn text_among_the_digits() {
        assert_eq!(
            n1(r#"0"-"00.0"#),
            r#"<number:number-style style:name="N1"><number:number number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="3"><number:embedded-text number:position="2">-</number:embedded-text></number:number></number:number-style>"#
        );
        let error = data_style(r#"0.0"-"0"#, "N1").unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidValue);
    }

    /// The rows `text`, `text-literal` and `text-suffix` of
    /// `number-formats.ods`.
    #[test]
    fn an_at_sign_gives_a_text_style() {
        let style = |body: &str| {
            format!(r#"<number:text-style style:name="N1">{body}</number:text-style>"#)
        };
        for (format, body) in [
            ("@", "<number:text-content/>"),
            (
                r#""text: "@"#,
                "<number:text>text: </number:text><number:text-content/>",
            ),
            (
                r#"@" suffix""#,
                "<number:text-content/><number:text> suffix</number:text>",
            ),
        ] {
            assert_eq!(n1(format), style(body), "{format}");
        }
    }

    /// The rows `fill-before` and `fill-after` of `number-formats.ods`
    /// (Q26). ODF 1.4 Part 3 §16.29.1 allows one fill character.
    #[test]
    fn an_asterisk_gives_a_fill_character() {
        let int = r#"<number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1"/>"#;
        let style = |body: String| {
            format!(r#"<number:number-style style:name="N1">{body}</number:number-style>"#)
        };
        assert_eq!(
            n1("*-0"),
            style(format!(
                "<number:fill-character>-</number:fill-character>{int}"
            ))
        );
        assert_eq!(
            n1("0*."),
            style(format!(
                "{int}<number:fill-character>.</number:fill-character>"
            ))
        );
        let error = data_style("*-0*.", "N1").unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidValue);
    }

    /// The rows `color-only`, `colors-4` and `colors-other` of
    /// `number-formats.ods`; `[ColorN]` is outside the subset (Q25).
    #[test]
    fn a_named_colour_gives_text_properties() {
        for (colour, rgb) in [
            ("Black", "#000000"),
            ("Blue", "#0000FF"),
            ("Cyan", "#00FFFF"),
            ("Green", "#00FF00"),
            ("Magenta", "#FF00FF"),
            ("Red", "#FF0000"),
            ("White", "#FFFFFF"),
            ("Yellow", "#FFFF00"),
        ] {
            assert_eq!(
                n1(&format!("[{colour}]0.00")),
                format!(
                    r#"<number:number-style style:name="N1"><style:text-properties fo:color="{rgb}"/><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"/></number:number-style>"#
                )
            );
        }
        let error = data_style("[Color5]0", "N1").unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::InvalidValue);
    }

    /// The rows `currency-euro-it`, `currency-dollar-us` and
    /// `currency-pound-gb` of `number-formats.ods`, and the euro after the
    /// number of `styles.ods`: the language goes on the style and on the
    /// symbol. `[$€]` has no language: Excel writes its own, cellstream none.
    #[test]
    fn a_currency_gives_a_currency_style() {
        let amount = r#"<number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1" number:grouping="true"/>"#;
        let it = r#" number:language="it" number:country="IT""#;
        let style = |attributes: &str, body: String| {
            format!(
                r#"<number:currency-style style:name="N1"{attributes}>{body}</number:currency-style>"#
            )
        };
        let symbol = |attributes: &str, symbol: &str| {
            format!(r"<number:currency-symbol{attributes}>{symbol}</number:currency-symbol>")
        };
        for (format, expected) in [
            (
                r"[$€-410]\ #,##0.00",
                style(
                    it,
                    format!("{}<number:text> </number:text>{amount}", symbol(it, "€")),
                ),
            ),
            (
                r"#,##0.00\ [$€-410]",
                style(
                    it,
                    format!("{amount}<number:text> </number:text>{}", symbol(it, "€")),
                ),
            ),
            ("[$$-409]#,##0.00", {
                let us = r#" number:language="en" number:country="US""#;
                style(us, format!("{}{amount}", symbol(us, "$")))
            }),
            ("[$£-809]#,##0.00", {
                let gb = r#" number:language="en" number:country="GB""#;
                style(gb, format!("{}{amount}", symbol(gb, "£")))
            }),
            (
                "[$€]#,##0.00",
                style("", format!("{}{amount}", symbol("", "€"))),
            ),
        ] {
            assert_eq!(n1(format), expected, "{format}");
        }
    }

    /// The row `lang-unknown` of `number-formats.ods` (`[$-1FFF]`, which
    /// Excel writes in its own language), `[$-F800]` of `out-sysdate`, and
    /// a language on a number.
    #[test]
    fn a_language_goes_on_the_style() {
        assert_eq!(
            n1("[$-410]0.00"),
            r#"<number:number-style style:name="N1" number:language="it" number:country="IT"><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"/></number:number-style>"#
        );
        for format in ["[$-1FFF]0.00", "[$-F800]0", "[$€-1FFF]0"] {
            let error = data_style(format, "N1").unwrap_err();
            assert_eq!(error.kind(), crate::ErrorKind::InvalidValue, "{format}");
        }
    }

    /// A denominator is either fixed or a number of digits (ODF 1.4 Part 3
    /// §16.29.7), never both; ODF has no text inside a fraction.
    #[test]
    fn a_fraction_outside_odf() {
        for format in ["?/1?", "# ?\"x\"/?", "?/?\" \"?"] {
            let error = data_style(format, "N1").unwrap_err();
            assert_eq!(error.kind(), crate::ErrorKind::InvalidValue, "{format}");
        }
    }

    /// The rows `date-dmy`, `date-dmy-short`, `date-iso`, `date-mmm`,
    /// `date-long`, `date-ddd`, `date-mmm-yy`, `date-mmmm`, `date-yy` and
    /// `date-default` of `number-formats.ods`, with the formats Excel
    /// keeps in `number-formats.xlsx`.
    #[test]
    fn date_codes_give_a_date_style() {
        let style = |body: &str| {
            format!(r#"<number:date-style style:name="N1">{body}</number:date-style>"#)
        };
        for (format, body) in [
            (
                "d/m/yyyy",
                r#"<number:day/><number:text>/</number:text><number:month/><number:text>/</number:text><number:year number:style="long"/>"#,
            ),
            (
                "dd/mm/yy",
                r#"<number:day number:style="long"/><number:text>/</number:text><number:month number:style="long"/><number:text>/</number:text><number:year/>"#,
            ),
            (
                r"yyyy\-mm\-dd",
                r#"<number:year number:style="long"/><number:text>-</number:text><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/>"#,
            ),
            (
                r"d\ mmm\ yyyy",
                r#"<number:day/><number:text> </number:text><number:month number:textual="true"/><number:text> </number:text><number:year number:style="long"/>"#,
            ),
            (
                r"dddd\ d\ mmmm\ yyyy",
                r#"<number:day-of-week number:style="long"/><number:text> </number:text><number:day/><number:text> </number:text><number:month number:style="long" number:textual="true"/><number:text> </number:text><number:year number:style="long"/>"#,
            ),
            ("ddd", "<number:day-of-week/>"),
            (
                "mmm-yy",
                r#"<number:month number:textual="true"/><number:text>-</number:text><number:year/>"#,
            ),
            (
                "mmmm",
                r#"<number:month number:style="long" number:textual="true"/>"#,
            ),
            ("yy", "<number:year/>"),
            (
                r"mm\-dd\-yy",
                r#"<number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/><number:text>-</number:text><number:year/>"#,
            ),
        ] {
            assert_eq!(n1(format), style(body), "{format}");
        }
    }

    /// The rows `datetime-default`, `datetime-iso`, `datetime-ms`,
    /// `time-hms`, `time-ampm`, `time-tenths`, `time-ms` and
    /// `time-ms-minutes` of `number-formats.ods`. `time-hm` is `h:mm`,
    /// which Excel writes with long hours, as it shows its built-in format
    /// 20 in Italian; cellstream writes what the format says.
    #[test]
    fn time_codes_give_hours_minutes_and_seconds() {
        let time = |body: &str| {
            format!(r#"<number:time-style style:name="N1">{body}</number:time-style>"#)
        };
        let date = |body: &str| {
            format!(r#"<number:date-style style:name="N1">{body}</number:date-style>"#)
        };
        let hms = r#"<number:hours number:style="long"/><number:text>:</number:text><number:minutes number:style="long"/><number:text>:</number:text>"#;
        for (format, expected) in [
            (
                r"m/d/yy\ h:mm",
                date(
                    r#"<number:month/><number:text>/</number:text><number:day/><number:text>/</number:text><number:year/><number:text> </number:text><number:hours/><number:text>:</number:text><number:minutes number:style="long"/>"#,
                ),
            ),
            (
                r"yyyy\-mm\-dd\ hh:mm:ss",
                date(&format!(
                    r#"<number:year number:style="long"/><number:text>-</number:text><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/><number:text> </number:text>{hms}<number:seconds number:style="long"/>"#
                )),
            ),
            (
                r"d/m/yyyy\ h:mm:ss.000",
                date(
                    r#"<number:day/><number:text>/</number:text><number:month/><number:text>/</number:text><number:year number:style="long"/><number:text> </number:text><number:hours/><number:text>:</number:text><number:minutes number:style="long"/><number:text>:</number:text><number:seconds number:style="long" number:decimal-places="3"/>"#,
                ),
            ),
            (
                "h:mm",
                time(
                    r#"<number:hours/><number:text>:</number:text><number:minutes number:style="long"/>"#,
                ),
            ),
            (
                "hh:mm:ss",
                time(&format!(r#"{hms}<number:seconds number:style="long"/>"#)),
            ),
            (
                r"h:mm\ AM/PM",
                time(
                    r#"<number:hours/><number:text>:</number:text><number:minutes number:style="long"/><number:text> </number:text><number:am-pm/>"#,
                ),
            ),
            (
                "hh:mm:ss.0",
                time(&format!(
                    r#"{hms}<number:seconds number:style="long" number:decimal-places="1"/>"#
                )),
            ),
            (
                "mm:ss.00",
                time(
                    r#"<number:minutes number:style="long"/><number:text>:</number:text><number:seconds number:style="long" number:decimal-places="2"/>"#,
                ),
            ),
        ] {
            assert_eq!(n1(format), expected, "{format}");
        }
    }

    /// The rows `elapsed-h`, `elapsed-h-short`, `elapsed-m`, `elapsed-s` and
    /// `elapsed-ms` of `number-formats.ods`, and `[m]` alone.
    #[test]
    fn an_elapsed_time_does_not_truncate() {
        let time = |body: &str| {
            format!(
                r#"<number:time-style style:name="N1" number:truncate-on-overflow="false">{body}</number:time-style>"#
            )
        };
        let hm =
            r#"<number:hours/><number:text>:</number:text><number:minutes number:style="long"/>"#;
        for (format, body) in [
            (
                "[h]:mm:ss",
                format!(
                    r#"{hm}<number:text>:</number:text><number:seconds number:style="long"/>"#
                ),
            ),
            ("[h]:mm", hm.to_string()),
            (
                "[mm]:ss",
                r#"<number:minutes number:style="long"/><number:text>:</number:text><number:seconds number:style="long"/>"#.into(),
            ),
            ("[ss]", r#"<number:seconds number:style="long"/>"#.into()),
            ("[m]", "<number:minutes/>".into()),
            (
                "[h]:mm:ss.00",
                format!(
                    r#"{hm}<number:text>:</number:text><number:seconds number:style="long" number:decimal-places="2"/>"#
                ),
            ),
        ] {
            assert_eq!(n1(format), time(&body), "{format}");
        }
    }

    /// The rows `lang-it-date`, `lang-us-date` and `lang-ja-date` of
    /// `number-formats.ods`, with the formats of `number-formats.xlsx`.
    #[test]
    fn a_date_in_a_language() {
        let date = |language: &str, body: &str| {
            format!(r#"<number:date-style style:name="N1"{language}>{body}</number:date-style>"#)
        };
        for (format, expected) in [
            (
                r"[$-410]dddd\ d\ mmmm\ yyyy",
                date(
                    r#" number:language="it" number:country="IT""#,
                    r#"<number:day-of-week number:style="long"/><number:text> </number:text><number:day/><number:text> </number:text><number:month number:style="long" number:textual="true"/><number:text> </number:text><number:year number:style="long"/>"#,
                ),
            ),
            (
                r"[$-409]mmmm\ d\,\ yyyy",
                date(
                    r#" number:language="en" number:country="US""#,
                    r#"<number:month number:style="long" number:textual="true"/><number:text> </number:text><number:day/><number:text>, </number:text><number:year number:style="long"/>"#,
                ),
            ),
            (
                r#"[$-411]yyyy"年"m"月"d"日""#,
                date(
                    r#" number:language="ja" number:country="JP""#,
                    r#"<number:year number:style="long"/><number:text>年</number:text><number:month/><number:text>月</number:text><number:day/><number:text>日</number:text>"#,
                ),
            ),
        ] {
            assert_eq!(n1(format), expected, "{format}");
        }
    }

    /// The rows `out-mmmmm` and `out-ap` of `number-formats.ods` (#350),
    /// an elapsed time in a date, which a time-style alone can hold, and
    /// General in a date.
    #[test]
    fn dates_outside_the_subset() {
        for format in ["mmmmm", r"h:mm\ A/P", "h:mm a/p", "d/m [h]", "d/m General"] {
            let error = data_style(format, "N1").unwrap_err();
            assert_eq!(error.kind(), crate::ErrorKind::InvalidValue, "{format}");
        }
    }

    /// The rows `sections-2`, `sections-3`, `sections-4` and
    /// `sections-hide-all` of `number-formats.ods`: the last section is the
    /// style, the others its `style:map`, with the conditions of Excel for
    /// 2, 3 and 4 sections; a section without digits is a text-style.
    #[test]
    fn sections_map_on_the_sign() {
        let int = r#"<number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1"/>"#;
        let positive =
            format!(r#"<number:number-style style:name="N1P0">{int}</number:number-style>"#);
        let negative = format!(
            r#"<number:number-style style:name="N1P1"><number:text>-</number:text>{int}</number:number-style>"#
        );
        let map = |condition: &str, k: u8| {
            format!(
                r#"<style:map style:condition="value(){condition}" style:apply-style-name="N1P{k}"/>"#
            )
        };
        assert_eq!(
            n1(r"0;\-0"),
            format!(
                r#"{positive}<number:number-style style:name="N1"><number:text>-</number:text>{int}{}</number:number-style>"#,
                map("&gt;=0", 0)
            )
        );
        assert_eq!(
            n1(r#"0;\-0;"zero""#),
            format!(
                r#"{positive}{negative}<number:text-style style:name="N1"><number:text>zero</number:text>{}{}</number:text-style>"#,
                map("&gt;0", 0),
                map("&lt;0", 1)
            )
        );
        assert_eq!(
            n1(r#"0;\-0;"zero";"text "@"#),
            format!(
                r#"{positive}{negative}<number:text-style style:name="N1P2"><number:text>zero</number:text></number:text-style><number:text-style style:name="N1"><number:text>text </number:text><number:text-content/>{}{}{}</number:text-style>"#,
                map("&gt;0", 0),
                map("&lt;0", 1),
                map("=0", 2)
            )
        );
        assert_eq!(
            n1(";;;"),
            format!(
                r#"<number:text-style style:name="N1P0"/><number:text-style style:name="N1P1"/><number:text-style style:name="N1P2"/><number:text-style style:name="N1">{}{}{}</number:text-style>"#,
                map("&gt;0", 0),
                map("&lt;0", 1),
                map("=0", 2)
            )
        );
    }

    /// The row `condition-2` of `number-formats.ods`, and `<>` as `!=`
    /// (ODF 1.4 Part 3 §19.472); the combinations of conditions Excel does
    /// not show give `InvalidValue` (user decision, 6.7).
    #[test]
    fn conditions_replace_the_sign() {
        assert_eq!(
            n1(r"[>100]0.00;[<=-100]\-0.0;0"),
            concat!(
                r#"<number:number-style style:name="N1P0"><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"/></number:number-style>"#,
                r#"<number:number-style style:name="N1P1"><number:text>-</number:text><number:number number:decimal-places="1" number:min-decimal-places="1" number:min-integer-digits="1"/></number:number-style>"#,
                r#"<number:number-style style:name="N1"><number:number number:decimal-places="0" number:min-decimal-places="0" number:min-integer-digits="1"/><style:map style:condition="value()&gt;100" style:apply-style-name="N1P0"/><style:map style:condition="value()&lt;=-100" style:apply-style-name="N1P1"/></number:number-style>"#,
            )
        );
        assert!(n1("[<>0]0;0.0").contains(r#"style:condition="value()!=0""#));
        for format in [
            r"0;[<0]\-0.0",
            "[>100]0;[<-100]0.0",
            "[>100]0;0.0;0.00",
            "[>100]0;[<0]0.0;0;@",
            "[>100]General",
        ] {
            let error = data_style(format, "N1").unwrap_err();
            assert_eq!(error.kind(), crate::ErrorKind::InvalidValue, "{format}");
        }
    }

    /// The rows of `number-formats.ods` that Excel writes differently, and
    /// why.
    const DIFFERENCES: [(&str, &str); 3] = [
        (
            "time-hm",
            "Excel shows its built-in format 20 with long hours in Italian",
        ),
        (
            "pad-accounting",
            "Excel writes its built-in format 40 in Italian, with - for the parentheses",
        ),
        ("currency-no-lcid", "Excel gives [$€] its own language"),
    ];

    /// The rows outside the subset: `out-…` (#350), and `lang-unknown`,
    /// whose `[$-1FFF]` Excel keeps as `[$]`.
    fn outside(id: &str) -> bool {
        id.starts_with("out-") || id == "lang-unknown"
    }

    /// The oracle: each Number Format of the fixture `number-formats`
    /// against the data style Excel writes for it in the ods
    /// (`number-formats-dump.txt`, from `scripts/number_formats_dump.py`).
    #[test]
    fn data_styles_match_excel() {
        let dump = include_str!("../../tests/files/excel/number-formats-dump.txt");
        let mut differences = Vec::new();
        for line in dump.lines() {
            let mut fields = line.split('\t');
            let (Some(id), Some(format), Some(excel)) =
                (fields.next(), fields.next(), fields.next())
            else {
                panic!("a line of the dump has fewer than 3 fields: {line}");
            };
            let ours = data_style(format, "N");
            if outside(id) {
                assert_eq!(
                    ours.map_err(|error| error.kind()),
                    Err(crate::ErrorKind::InvalidValue),
                    "{id}: {format}"
                );
                continue;
            }
            let ours = ours.unwrap_or_else(|error| panic!("{id}: {error}"));
            if DIFFERENCES.iter().any(|(different, _)| *different == id) {
                assert_ne!(ours, excel, "{id} is no longer a difference");
                differences.push(id);
            } else {
                assert_eq!(ours, excel, "{id}: {format}");
            }
        }
        assert_eq!(differences.len(), DIFFERENCES.len(), "{differences:?}");
    }

    /// Q28: a Date or a `DateTime` without a Number Format shows in the
    /// order of the user's language, as Excel shows its built-in 14 and
    /// 22; a Duration counts past 24 hours; a Bool shows as a Bool.
    #[test]
    fn default_data_styles() {
        assert_eq!(
            default_style(Some(DateKind::Date), "N1"),
            r#"<number:date-style style:name="N1" number:automatic-order="true"><number:month number:style="long"/><number:text>-</number:text><number:day number:style="long"/><number:text>-</number:text><number:year/></number:date-style>"#
        );
        assert_eq!(
            default_style(Some(DateKind::DateTime), "N1"),
            r#"<number:date-style style:name="N1" number:automatic-order="true"><number:month/><number:text>/</number:text><number:day/><number:text>/</number:text><number:year/><number:text> </number:text><number:hours/><number:text>:</number:text><number:minutes number:style="long"/></number:date-style>"#
        );
        assert_eq!(
            default_style(Some(DateKind::Duration), "N1"),
            r#"<number:time-style style:name="N1" number:truncate-on-overflow="false"><number:hours/><number:text>:</number:text><number:minutes number:style="long"/><number:text>:</number:text><number:seconds number:style="long"/></number:time-style>"#
        );
        assert_eq!(
            default_style(None, "N1"),
            r#"<number:boolean-style style:name="N1"><number:boolean/></number:boolean-style>"#
        );
    }

    /// The row `percent-dec2` of `number-formats.ods`.
    #[test]
    fn a_percent_sign_gives_a_percentage_style() {
        assert_eq!(
            n1("0.00%"),
            r#"<number:percentage-style style:name="N1"><number:number number:decimal-places="2" number:min-decimal-places="2" number:min-integer-digits="1"/><number:text>%</number:text></number:percentage-style>"#
        );
    }

    /// The attributes Excel writes in `number-formats.ods` for `[$-410]`,
    /// `[$-409]`, `[$-407]`, `[$-411]` and `[$£-809]`.
    #[test]
    fn an_lcid_gives_language_and_country() {
        for (lcid, attributes) in [
            (0x0410, r#" number:language="it" number:country="IT""#),
            (0x0409, r#" number:language="en" number:country="US""#),
            (0x0407, r#" number:language="de" number:country="DE""#),
            (0x0411, r#" number:language="ja" number:country="JP""#),
            (0x0809, r#" number:language="en" number:country="GB""#),
        ] {
            assert_eq!(
                language_attributes(lcid).as_deref(),
                Some(attributes),
                "{lcid:X}"
            );
        }
    }

    /// `[$-1FFF]` is not in [MS-LCID]; `[$-1010409]` carries a calendar
    /// beyond the 16 bits of the Language ID; 0x0C00 has no tag.
    #[test]
    fn an_lcid_outside_the_table_has_no_language() {
        for lcid in [0x1FFF, 0x0101_0409, 0x0001_0407, 0x0C00, 0] {
            assert_eq!(language_attributes(lcid), None, "{lcid:X}");
        }
    }

    /// A neutral tag has no country; a script goes in `number:script`
    /// (ODF 1.4 Part 3 §19.361); the sort suffix of `es-ES_tradnl` is not
    /// part of the language.
    #[test]
    fn a_tag_splits_into_language_script_and_country() {
        for (lcid, attributes) in [
            (0x0010, r#" number:language="it""#),
            (0x7C04, r#" number:language="zh" number:script="Hant""#),
            (
                0x0C1A,
                r#" number:language="sr" number:script="Cyrl" number:country="CS""#,
            ),
            (0x580A, r#" number:language="es" number:country="419""#),
            (0x040A, r#" number:language="es" number:country="ES""#),
        ] {
            assert_eq!(
                language_attributes(lcid).as_deref(),
                Some(attributes),
                "{lcid:X}"
            );
        }
    }

    /// A tag that the three attributes cannot hold goes in
    /// `number:rfc-language-tag`, with the language as close as possible
    /// (ODF 1.4 Part 3 §19.360).
    #[test]
    fn a_tag_with_a_variant_or_an_extension_is_an_rfc_language_tag() {
        for (lcid, attributes) in [
            (
                0x0803,
                r#" number:language="ca" number:country="ES" number:rfc-language-tag="ca-ES-valencia""#,
            ),
            (
                0x048E,
                r#" number:language="zh" number:country="HK" number:rfc-language-tag="zh-yue-HK""#,
            ),
        ] {
            assert_eq!(
                language_attributes(lcid).as_deref(),
                Some(attributes),
                "{lcid:X}"
            );
        }
    }

    proptest::proptest! {
        // No Number Format makes the translation panic.
        #[test]
        fn data_style_never_panics(format in "[0-9#?.,%E+\\-/@;\\[\\]$hmsdyAPMGeneral\"\\\\_*<>= €]{0,30}") {
            let _ = data_style(&format, "N1");
        }
    }
}
