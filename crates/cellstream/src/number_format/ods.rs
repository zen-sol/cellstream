//! Number Format → ods data style (spec §5.3.1; ODF 1.4 Part 3 §16.29).

use std::fmt::Write as _;

use super::lcids::LANGUAGE_TAGS;
use super::{COLORS, DEFAULT_CONDITIONS, OPERATORS, Token, is_minute};
use crate::serial::DateKind;
use crate::{Error, ErrorKind, Result};

/// `format`, a Number Format in Excel syntax, as the ods data style `name`
/// (spec §5.3.1, Q25–Q28).
///
/// # Errors
///
/// [`crate::ErrorKind::InvalidValue`] for a malformed format, or one outside
/// the subset that ods can hold.
pub(crate) fn data_style(format: &str, name: &str) -> Result<String> {
    super::check_writable(format)?;
    sections_style(format, name, false).map_err(|reason| {
        Error::new(
            ErrorKind::InvalidValue,
            format!("number format {format:?} cannot be written in ods: {reason}"),
        )
    })
}

/// [`data_style`] with [`StyleFidelity::Approximate`](crate::StyleFidelity)
/// (spec §5.3.1, D6): a colour outside the 8 named ones and a language
/// outside [MS-LCID] are dropped, if that is enough; `None` for a format
/// that stays outside the subset.
///
/// # Errors
///
/// [`crate::ErrorKind::InvalidValue`] for a malformed format.
pub(crate) fn approximate_style(format: &str, name: &str) -> Result<Option<String>> {
    super::check_writable(format)?;
    Ok(sections_style(format, name, true).ok())
}

/// The data style `name` of a Value written without a Number Format (spec
/// §5.3.1, Q28): for a Date and a `DateTime`, the built-in formats 14 and 22
/// with `number:automatic-order="true"` (ODF 1.4 Part 3 §19.340), so that
/// the application shows them in the order of the user's language, as Excel
/// does with the built-in identifiers; for a Duration, `[h]:mm:ss`.
pub(crate) fn default_style(kind: DateKind, name: &str) -> String {
    let (id, attributes) = match kind {
        DateKind::Date => (super::DATE_FORMAT, r#" number:automatic-order="true""#),
        DateKind::DateTime => (super::DATE_TIME_FORMAT, r#" number:automatic-order="true""#),
        DateKind::Duration => (super::DURATION_FORMAT, ""),
    };
    super::tokenize(super::built_in_format(id))
        .and_then(|tokens| date_style(&tokens, name, attributes, ""))
        .unwrap_or_else(|reason| unreachable!("the built-in format {id} is a date style: {reason}"))
}

/// The data style `name` of a Bool written without a Number Format (spec
/// §5.3.1, Q28).
pub(crate) fn boolean_style(name: &str) -> String {
    format!(r#"<number:boolean-style style:name="{name}"><number:boolean/></number:boolean-style>"#)
}

/// The data styles of the sections of `format`: one per section but the
/// last, named `{name}P0`, `{name}P1`..., then the style `name` of the last
/// section, which applies them with a `style:map` each (ODF 1.4 Part 3
/// §16.3), as Excel writes them: `value()>=0` for the first of 2 sections,
/// `value()>0` and `value()<0` for the first two of 3, `value()=0` too for
/// the third of 4; a condition (`[>100]`) replaces them on the first of 2,
/// or on both the first two of 3. The other combinations of conditions
/// have no form Excel shows (user decision, 6.7).
fn sections_style(
    format: &str,
    name: &str,
    approximate: bool,
) -> std::result::Result<String, String> {
    let sections = super::split_sections(format)?
        .into_iter()
        .map(|section| {
            let mut tokens = super::tokenize(section)?;
            if approximate {
                drop_unknown(&mut tokens);
            }
            // Outside a fraction a digit is text.
            if !tokens.contains(&Token::Slash) {
                for token in &mut tokens {
                    if let Token::Digit(c) = *token {
                        *token = Token::Literal(c.to_string());
                    }
                }
            }
            in_subset(&tokens)?;
            Ok(tokens)
        })
        .collect::<std::result::Result<Vec<_>, String>>()?;
    let conditions: Vec<Option<String>> = sections
        .iter()
        .map(|parts| {
            parts.iter().find_map(|p| match p {
                // ODF 1.4 Part 3 §19.472 writes `<>` as `!=`.
                Token::Condition { operator, number } => {
                    let operator = OPERATORS
                        .iter()
                        .find(|(excel, _)| excel == operator)
                        .map_or(*operator, |&(_, odf)| odf);
                    Some(format!("{operator}{number}"))
                }
                _ => None,
            })
        })
        .collect();
    let mapped = sections.len() - 1;
    let defaults = DEFAULT_CONDITIONS[mapped.min(3)];
    let explicit = conditions[..mapped].iter().all(Option::is_some) && mapped <= 2;
    if conditions[mapped].is_some() || !(explicit || conditions.iter().all(Option::is_none)) {
        return Err("its conditions have no form Excel shows in ods (#350)".into());
    }
    let mut out = String::new();
    let mut maps = String::new();
    for (k, parts) in sections[..mapped].iter().enumerate() {
        out.push_str(&section_style(parts, &format!("{name}P{k}"), "")?);
        maps.push_str(r#"<style:map style:condition="value()"#);
        crate::xml::push_attribute(&mut maps, conditions[k].as_deref().unwrap_or(defaults[k]));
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
fn is_number(part: &Token) -> bool {
    matches!(
        part,
        Token::Placeholder(_)
            | Token::Digit(_)
            | Token::Dot
            | Token::Comma
            | Token::Slash
            | Token::General
            | Token::Exponent(_)
    )
}

/// The data style `name` of one section, ending with `maps`, or why ods
/// cannot hold it. A section with neither digits nor `@` is a text-style,
/// as Excel writes `"zero"`.
fn section_style(parts: &[Token], name: &str, maps: &str) -> std::result::Result<String, String> {
    let locale = parts.iter().find_map(|p| match p {
        Token::Locale(locale) => Some(locale.as_str()),
        _ => None,
    });
    let symbol = locale.map_or("", symbol_of);
    let language = locale.map(language_of).transpose()?.unwrap_or_default();
    if parts
        .iter()
        .any(|p| matches!(p, Token::DateTime(..) | Token::Elapsed(..)))
    {
        return date_style(parts, name, &language, maps);
    }
    let text_style = parts.contains(&Token::At) || !parts.iter().any(is_number);
    let percentage = !text_style && parts.contains(&Token::Percent);
    // A percentage or a text style has no symbol, only text.
    let currency = !text_style && !percentage && !symbol.is_empty();
    let element_name = match (text_style, percentage, currency) {
        (true, ..) => "number:text-style",
        (_, true, _) => "number:percentage-style",
        (.., true) => "number:currency-style",
        _ => "number:number-style",
    };
    if parts.iter().filter(|p| matches!(p, Token::Fill(_))).count() > 1 {
        return Err("ods has room for one fill character".into());
    }
    let mut out = String::new();
    push_color(&mut out, parts);
    let mut text = String::new();
    // A text style has no number, and its `/` is text.
    let number = parts
        .iter()
        .position(is_number)
        .filter(|_| !text_style)
        .map(|first| {
            let mut end = parts.iter().rposition(is_number).unwrap_or(first) + 1;
            // Excel puts the text after an integer without decimals inside the
            // number, at position 0.
            let integer = !parts[first..end].iter().any(|p| {
                matches!(
                    p,
                    Token::Dot | Token::Slash | Token::General | Token::Exponent(_)
                )
            });
            if integer {
                end += parts[end..]
                    .iter()
                    .take_while(|p| matches!(p, Token::Literal(_)))
                    .count();
            }
            first..end
        });
    for (i, part) in parts.iter().enumerate() {
        match number.clone() {
            Some(number) if i == number.start => {
                push_number_text(&mut out, &mut text);
                push_number(&mut out, &parts[number])?;
            }
            Some(number) if number.contains(&i) => {}
            _ if *part == Token::At => {
                push_number_text(&mut out, &mut text);
                out.push_str("<number:text-content/>");
            }
            _ => match part {
                // ODF 1.4 Part 3 §16.29.9.
                Token::Locale(_) if currency => {
                    push_number_text(&mut out, &mut text);
                    let _ = write!(out, "<number:currency-symbol{language}>");
                    crate::xml::push_text(&mut out, symbol);
                    out.push_str("</number:currency-symbol>");
                }
                Token::Locale(_) => text.push_str(symbol),
                Token::Fill(c) => {
                    push_number_text(&mut out, &mut text);
                    push_fill(&mut out, *c);
                }
                _ => text.push_str(shown(part)?),
            },
        }
    }
    push_number_text(&mut out, &mut text);
    out.push_str(maps);
    Ok(element(
        element_name,
        &format!(r#" style:name="{name}"{language}"#),
        &out,
    ))
}

/// The colour of `parts`, if any, which comes first in a data style (ODF
/// 1.4 Part 3 §16.29.29).
fn push_color(out: &mut String, parts: &[Token]) {
    if let Some(rgb) = parts.iter().find_map(|p| match p {
        Token::Color(color) => rgb(color),
        _ => None,
    }) {
        let _ = write!(out, r#"<style:text-properties fo:color="{rgb}"/>"#);
    }
}

/// The date or time style `name` of a section with date or time codes
/// (ODF 1.4 Part 3 §16.29.11, §16.29.19): a date-style with a year, a
/// month or a day, otherwise a time-style. `m` is the minute or the month
/// as [`is_minute`] says, and always the minute between brackets; one code
/// is short, two long, and `mmm`/`mmmm`, `ddd`/`dddd` are the names. Its
/// element has `attributes` after the name, and it ends with `maps`.
fn date_style(
    parts: &[Token],
    name: &str,
    attributes: &str,
    maps: &str,
) -> std::result::Result<String, String> {
    let codes: Vec<(usize, char, usize)> = parts
        .iter()
        .enumerate()
        .filter_map(|(i, p)| match p {
            Token::DateTime(unit, len) | Token::Elapsed(unit, len) => Some((i, *unit, *len)),
            _ => None,
        })
        .collect();
    let unit_at = |k: Option<usize>| k.and_then(|k| codes.get(k)).map(|&(_, unit, _)| unit);
    let elapsed = parts.iter().any(|p| matches!(p, Token::Elapsed(..)));
    let minute = |k: usize| {
        let (i, unit, len) = codes[k];
        unit == 'm'
            && (matches!(parts[i], Token::Elapsed(..))
                || is_minute(len, unit_at(k.checked_sub(1)), unit_at(Some(k + 1))))
    };
    let date = (0..codes.len()).any(|k| matches!(codes[k].1, 'y' | 'd' | 'm') && !minute(k));
    if date && elapsed {
        return Err("a date-style has no elapsed time".into());
    }
    if parts.contains(&Token::General) {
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
            Token::DateTime(unit, len) | Token::Elapsed(unit, len) => (*unit, *len),
            Token::AmPm { .. } => {
                push_number_text(&mut out, &mut text);
                out.push_str("<number:am-pm/>");
                continue;
            }
            Token::Fill(c) => {
                push_number_text(&mut out, &mut text);
                push_fill(&mut out, *c);
                continue;
            }
            // A date-style has no currency symbol: it is text.
            Token::Locale(locale) => {
                text.push_str(symbol_of(locale));
                continue;
            }
            _ => {
                text.push_str(shown(part)?);
                continue;
            }
        };
        push_number_text(&mut out, &mut text);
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
        if unit == 's' && parts.get(i) == Some(&Token::Dot) {
            let zeros = parts[i + 1..]
                .iter()
                .take_while(|p| **p == Token::Placeholder('0'))
                .count();
            let _ = write!(out, r#" number:decimal-places="{zeros}""#);
            i += 1 + zeros;
        }
        out.push_str("/>");
    }
    push_number_text(&mut out, &mut text);
    out.push_str(maps);
    Ok(element(
        element_name,
        &format!(r#" style:name="{name}"{attributes}{truncate}"#),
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
fn push_number_text(out: &mut String, text: &mut String) {
    if !text.is_empty() {
        out.push_str("<number:text>");
        crate::xml::push_text(out, text);
        out.push_str("</number:text>");
        text.clear();
    }
}

/// Removes the colours outside the 8 named ones and the languages outside
/// [MS-LCID] from `tokens`, keeping the currency symbol.
fn drop_unknown(tokens: &mut Vec<Token>) {
    tokens.retain(|token| !matches!(token, Token::Color(color) if rgb(color).is_none()));
    for token in tokens.iter_mut() {
        if let Token::Locale(locale) = token
            && language_of(locale).is_err()
        {
            // A symbol holds no `-` ([MS-XLS] 2.4.126); `-x-sysdate` does.
            let symbol = locale
                .split_once('-')
                .map_or(locale.len(), |(s, _)| s.len());
            locale.truncate(symbol);
        }
    }
    tokens.retain(|token| !matches!(token, Token::Locale(locale) if locale.is_empty()));
}

/// Why the tokens of a section are outside the subset that ods holds, at
/// the first token that is: `A/P`, `AM/PM` without a date or a time,
/// `[ColorN]`, an LCID outside [MS-LCID] (Q25, Q27).
fn in_subset(tokens: &[Token]) -> std::result::Result<(), String> {
    let date = tokens
        .iter()
        .any(|t| matches!(t, Token::DateTime(..) | Token::Elapsed(..)));
    for token in tokens {
        match token {
            Token::AmPm { short: true } => {
                return Err("A/P is outside the subset that ods holds".into());
            }
            Token::AmPm { short: false } if !date => {
                return Err("AM/PM without a date or a time has no ods form".into());
            }
            Token::DbNum => {
                return Err("[DBNum] is outside the subset that ods holds".into());
            }
            Token::Calendar(..) => {
                return Err("eras, other calendars and `aaa` are outside what ods holds".into());
            }
            Token::Color(color) if rgb(color).is_none() => {
                return Err(format!("[{color}] is outside the subset that ods holds"));
            }
            // What Excel keeps of a language it does not know.
            Token::Locale(locale) if locale.is_empty() => {
                return Err("[$] has no language".into());
            }
            Token::Locale(locale) => {
                language_of(locale)?;
            }
            _ => {}
        }
    }
    let has = |f: fn(&Token) -> bool| tokens.iter().any(f);
    if !date && !has(|t| *t == Token::At) {
        let dots = tokens.iter().filter(|t| **t == Token::Dot).count();
        if dots > 1 {
            return Err("ods has room for one decimal separator".into());
        }
        if has(|t| *t == Token::General) {
            if has(|t| *t == Token::Comma) {
                return Err("General with a comma has no ods form".into());
            }
        } else if (dots > 0 || has(|t| *t == Token::Comma))
            && !has(|t| matches!(t, Token::Placeholder(_)))
        {
            return Err("a separator without a digit has no ods form".into());
        }
    }
    Ok(())
}

/// The `#RRGGBB` of one of the 8 named colours.
fn rgb(color: &str) -> Option<&'static str> {
    COLORS
        .iter()
        .find(|&&(name, _)| name == color)
        .map(|&(_, rgb)| rgb)
}

/// The currency symbol of `[$symbol-LCID]`, maybe empty, from the text after
/// `$` ([MS-XLS] 2.4.126 `NFPartLocaleID`: the LCID follows the last `-`).
fn symbol_of(locale: &str) -> &str {
    locale.rsplit_once('-').map_or(locale, |(symbol, _)| symbol)
}

/// The attributes of the language of `[$symbol-LCID]`, from the text after
/// `$`: empty without an LCID, [`language_attributes`] of the hexadecimal
/// LCID otherwise, or why it is not in [MS-LCID].
fn language_of(locale: &str) -> std::result::Result<String, String> {
    let Some((_, lcid)) = locale.rsplit_once('-') else {
        return Ok(String::new());
    };
    crate::hex::parse(lcid)
        .and_then(language_attributes)
        .ok_or_else(|| format!("the LCID of [${locale}] is not in [MS-LCID]"))
}

/// What `token` shows as text, outside a number: nothing for a colour, a
/// condition or a locale, which the style holds elsewhere; any other token
/// has no place there in ods (`h.0`).
fn shown(token: &Token) -> std::result::Result<&str, String> {
    match token {
        Token::Percent => Ok("%"),
        Token::Slash => Ok("/"),
        // Outside a number: in a date or a text.
        Token::Dot => Ok("."),
        Token::Comma => Ok(","),
        Token::Literal(text) => Ok(text),
        Token::Color(_) | Token::Condition { .. } | Token::Locale(_) => Ok(""),
        _ => Err(format!("{token:?} has no place there in ods")),
    }
}

/// The digit placeholders of `parts`.
fn placeholders(parts: &[Token]) -> Vec<char> {
    parts
        .iter()
        .filter_map(|p| match p {
            Token::Placeholder(c) => Some(*c),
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
    before: &[Token],
    after: &[Token],
) -> std::result::Result<(), String> {
    let spaces = |p: &Token| match p {
        Token::Literal(text) => text.chars().all(|c| c == ' '),
        _ => true,
    };
    if !before.iter().all(spaces) || after.iter().any(|p| matches!(p, Token::Literal(_))) {
        return Err("a fraction has text among its digits".into());
    }
    if before.iter().any(|p| matches!(p, Token::Digit(_)))
        || after
            .iter()
            .any(|p| !matches!(p, Token::Digit(_) | Token::Placeholder(_)))
    {
        return Err("a fraction has a part with no place in ods".into());
    }
    // A fixed denominator starts with 1 to 9; its zeros are digits.
    let fixed = after.iter().any(|p| matches!(p, Token::Digit(_)));
    let mixed = !matches!(after.first(), Some(Token::Digit(_)))
        || after
            .iter()
            .any(|p| matches!(p, Token::Placeholder('#' | '?')));
    if fixed && mixed {
        return Err("a denominator mixes digits and placeholders".into());
    }
    let numerator_start = before
        .iter()
        .rposition(|p| !matches!(p, Token::Placeholder(_)))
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
            Token::Digit(c) | Token::Placeholder(c) => Some(*c),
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
fn push_number(out: &mut String, parts: &[Token]) -> std::result::Result<(), String> {
    if parts.contains(&Token::General) {
        out.push_str(r#"<number:number number:min-integer-digits="1"/>"#);
        return Ok(());
    }
    if let Some(slash) = parts.iter().position(|p| *p == Token::Slash) {
        return push_fraction(out, &parts[..slash], &parts[slash + 1..]);
    }
    let exponent = parts.iter().position(|p| matches!(p, Token::Exponent(_)));
    let (parts, exponent) = match exponent {
        Some(at) => (&parts[..at], Some(&parts[at..])),
        None => (parts, None),
    };
    if exponent.is_some()
        && parts
            .iter()
            .chain(exponent.into_iter().flatten())
            .any(|p| matches!(p, Token::Literal(_)))
    {
        return Err("a scientific number has text among its digits".into());
    }
    let dot = parts
        .iter()
        .position(|p| *p == Token::Dot)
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
        let forced = exponent.first() == Some(&Token::Exponent('+'));
        let _ = write!(
            out,
            r#"<number:scientific-number{common} number:min-exponent-digits="{}" number:exponent-interval="{}" number:forced-exponent-sign="{forced}"/>"#,
            placeholders(exponent).len(),
            integer_digits.len()
        );
        return Ok(());
    }
    if decimals.iter().any(|p| matches!(p, Token::Literal(_))) {
        return Err("text among the decimals has no place in ods".into());
    }
    // (position, text), from the left; texts at the same position merge.
    // Counted down from the total, or each text would count again the
    // placeholders after it: quadratic on the format of the user.
    let mut position = integer_digits.len();
    let mut embedded: Vec<(usize, String)> = Vec::new();
    for part in integer {
        match part {
            Token::Placeholder(_) => position -= 1,
            Token::Literal(text) => match embedded.last_mut() {
                Some((last, merged)) if *last == position => merged.push_str(text),
                _ => embedded.push((position, text.clone())),
            },
            _ => {}
        }
    }
    let last_placeholder = integer
        .iter()
        .rposition(|p| matches!(p, Token::Placeholder(_)));
    let groups = |i: usize| last_placeholder.is_some_and(|last| i < last);
    let grouping = (0..integer.len()).any(|i| integer[i] == Token::Comma && groups(i));
    let scale = (0..parts.len())
        .filter(|&i| parts[i] == Token::Comma && !(i < dot && groups(i)))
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
    /// `int`, `dec2`, `thousands` and `thousands-dec2` (ODF 1.4 Part 3
    /// §16.29.3).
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

    /// Spec §8: the format of the user, which ods does not cap at 127
    /// characters, is written in linear time. Each `-` is an
    /// `number:embedded-text` at the placeholders after it (ODF 1.4 Part 3
    /// §16.29.4), each `,` before a placeholder the grouping.
    #[test]
    fn a_long_format_is_written_in_linear_time() {
        let n = 1 << 19;
        let style = n1(&format!("{}0", "#,-".repeat(n)));
        assert!(style.contains(r#" number:grouping="true""#));
        assert!(style.contains(&format!(r#"number:position="{n}">-<"#)));
        assert!(style.contains(r#"number:position="1">-<"#));
    }

    /// The rows `general`, `hash`, `hash-dec`, `leading-zeros`,
    /// `scale-thousands`, `scale-millions`, `question-dec` and
    /// `question-int` of `number-formats.ods`: `?` outside a fraction is
    /// `#` (Q26), `#.##` shows no separator for an integer (ODF 1.4 Part 3
    /// §16.29.3).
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
    /// the exponent, `E-` shows no `+` (ODF 1.4 Part 3 §16.29.6).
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
    /// `number-formats.ods` (ODF 1.4 Part 3 §16.29.7).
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
    /// number, at position 0 (ODF 1.4 Part 3 §16.29.4).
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
    /// `number-formats.ods` (ODF 1.4 Part 3 §16.29.26, §16.29.28).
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
            // Outside a fraction `/` is text (user decision, 8.17e).
            (
                "@ / @",
                "<number:text-content/><number:text> / </number:text><number:text-content/>",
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
    /// `number-formats.ods`, a `fo:color` (ODF 1.4 Part 3 §16.29.29);
    /// `[ColorN]` is outside the subset (Q25).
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
    /// symbol (ODF 1.4 Part 3 §16.29.8, §16.29.9). `[$€]` has no language:
    /// Excel writes its own, cellstream none.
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
    /// a language on a number (ODF 1.4 Part 3 §16.29.2).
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
    /// keeps in `number-formats.xlsx` (ODF 1.4 Part 3 §16.29.11-§16.29.16).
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
    /// 20 in Italian; cellstream writes what the format says (ODF 1.4
    /// Part 3 §16.29.19-§16.29.23).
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

    /// Only `m` or `mm` right after an hour or right before a second is the
    /// minute ([ECMA-376] Part 1 18.8.31): `mmm` and `mmmm` stay the month.
    #[test]
    fn a_month_name_next_to_an_hour_is_the_month() {
        let date = |body: &str| {
            format!(r#"<number:date-style style:name="N1">{body}</number:date-style>"#)
        };
        assert_eq!(
            n1("h mmm"),
            date(
                r#"<number:hours/><number:text> </number:text><number:month number:textual="true"/>"#
            )
        );
        assert_eq!(
            n1("mmmm:ss"),
            date(
                r#"<number:month number:style="long" number:textual="true"/><number:text>:</number:text><number:seconds number:style="long"/>"#
            )
        );
    }

    /// The rows `elapsed-h`, `elapsed-h-short`, `elapsed-m`, `elapsed-s` and
    /// `elapsed-ms` of `number-formats.ods`, and `[m]` alone: a
    /// `number:truncate-on-overflow` of false (ODF 1.4 Part 3 §16.29.19).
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
    /// `number-formats.ods`, with the formats of `number-formats.xlsx`
    /// (ODF 1.4 Part 3 §16.29.11).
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
            // A currency symbol in a date is text (8.17e, 2).
            (
                "[$Kr-41D]yyyy",
                date(
                    r#" number:language="sv" number:country="SE""#,
                    r#"<number:text>Kr</number:text><number:year number:style="long"/>"#,
                ),
            ),
        ] {
            assert_eq!(n1(format), expected, "{format}");
        }
    }

    /// The rows `out-mmmmm` and `out-ap` of `number-formats.ods` (#350),
    /// an elapsed time in a date, which a time-style alone can hold, and
    /// General in a date: ODF 1.4 Part 3 §16.29.13 and §16.29.23 have no
    /// such codes.
    #[test]
    fn dates_outside_the_subset() {
        for format in ["mmmmm", r"h:mm\ A/P", "h:mm a/p", "d/m [h]", "d/m General"] {
            let error = data_style(format, "N1").unwrap_err();
            assert_eq!(error.kind(), crate::ErrorKind::InvalidValue, "{format}");
        }
    }

    /// Sub-seconds after a code that is not the second, and `AM/PM` without
    /// a date or a time, have no ods form: they are not dropped (spec
    /// §5.3.1).
    #[test]
    fn tokens_without_an_ods_place_are_refused() {
        for format in ["h.0", "h:mm.00", "0 AM/PM", "# ?/? AM/PM"] {
            assert!(super::super::validate(format).is_ok(), "{format}");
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

    /// `@` in the last of 2 or 3 sections (spec §5.3.1, #631) is for text:
    /// the numbers take the sections before it. With two of them
    /// `value()>0` leaves 0 to the first, as Excel shows it in
    /// `text-sections-by-sign.xlsx`.
    #[test]
    fn a_text_section_takes_no_number() {
        let condition = |format: &str| -> Vec<String> {
            n1(format)
                .split(r#"style:condition=""#)
                .skip(1)
                .map(|rest| rest.split('"').next().unwrap_or_default().to_owned())
                .collect()
        };
        assert_eq!(condition("0.00;@"), ["value()&gt;=0"]);
        assert_eq!(
            condition(r"0.00;\-0.00;@"),
            ["value()&gt;0", "value()&lt;0"]
        );
        assert!(
            n1("0.00;@").contains(r#"<number:text-style style:name="N1"><number:text-content/>"#)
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
            default_style(DateKind::Date, "N1"),
            r#"<number:date-style style:name="N1" number:automatic-order="true"><number:month/><number:text>/</number:text><number:day/><number:text>/</number:text><number:year number:style="long"/></number:date-style>"#
        );
        assert_eq!(
            default_style(DateKind::DateTime, "N1"),
            r#"<number:date-style style:name="N1" number:automatic-order="true"><number:month/><number:text>/</number:text><number:day/><number:text>/</number:text><number:year number:style="long"/><number:text> </number:text><number:hours/><number:text>:</number:text><number:minutes number:style="long"/></number:date-style>"#
        );
        assert_eq!(
            default_style(DateKind::Duration, "N1"),
            r#"<number:time-style style:name="N1" number:truncate-on-overflow="false"><number:hours/><number:text>:</number:text><number:minutes number:style="long"/><number:text>:</number:text><number:seconds number:style="long"/></number:time-style>"#
        );
        assert_eq!(
            boolean_style("N1"),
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
