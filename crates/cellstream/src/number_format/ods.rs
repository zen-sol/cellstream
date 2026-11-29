//! Number Format → ods data style (spec §5.3.1; ODF 1.4 Part 3 §16.29).

use std::fmt::Write as _;

use super::lcids::LANGUAGE_TAGS;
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
    parts(format)
        .and_then(|parts| section_style(&parts, name))
        .map_err(|reason| {
            Error::new(
                ErrorKind::InvalidValue,
                format!("number format {format:?} cannot be written in ods: {reason}"),
            )
        })
}

/// The data style `name` of one section, or why ods cannot hold it.
fn section_style(parts: &[Part], name: &str) -> std::result::Result<String, String> {
    let (symbol, language) = parts
        .iter()
        .find_map(|p| match p {
            Part::Locale { symbol, language } => Some((symbol.as_str(), language.as_str())),
            _ => None,
        })
        .unwrap_or_default();
    let element = if parts.contains(&Part::At) {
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
    let _ = write!(out, r#"<{element} style:name="{name}"{language}>"#);
    // ODF 1.4 Part 3 §16.29.29: the colour comes first.
    if let Some(rgb) = parts.iter().find_map(|p| match p {
        Part::Color(rgb) => Some(rgb),
        _ => None,
    }) {
        let _ = write!(out, r#"<style:text-properties fo:color="{rgb}"/>"#);
    }
    let mut text = String::new();
    let is_number = |p: &Part| {
        matches!(
            p,
            Part::Placeholder(_)
                | Part::Digit(_)
                | Part::Dot
                | Part::Comma
                | Part::Slash
                | Part::General
                | Part::Exponent(_)
        )
    };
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
                Part::Locale { symbol, .. } if element == "number:currency-style" => {
                    push_text(&mut out, &mut text);
                    let _ = write!(out, "<number:currency-symbol{language}>");
                    crate::xml::push_text(&mut out, symbol);
                    out.push_str("</number:currency-symbol>");
                }
                Part::Locale { symbol, .. } => text.push_str(symbol),
                Part::Fill(c) => {
                    push_text(&mut out, &mut text);
                    out.push_str("<number:fill-character>");
                    crate::xml::push_text(&mut out, &c.to_string());
                    out.push_str("</number:fill-character>");
                }
                _ => text.push_str(part.text()),
            },
        }
    }
    push_text(&mut out, &mut text);
    let _ = write!(out, "</{element}>");
    Ok(out)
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
}

/// The 8 colours a Number Format names ([MS-XLS] 2.4.126 `NFPartColor`),
/// as Excel writes them in `number-formats.ods`.
const COLORS: [(&str, &str); 8] = [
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
    Err(format!("[{inside}] is outside the subset that ods holds"))
}

impl Part {
    /// What the part shows as text, outside a number.
    fn text(&self) -> &str {
        match self {
            Self::Percent => "%",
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
}
