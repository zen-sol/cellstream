//! Validation of Number Format strings in Excel syntax.
//!
//! The grammar is the ABNF of [MS-XLS] 2.4.126 Format, which xlsx shares
//! ([ECMA-376] Part 1 18.8.31). That ABNF leaves out the characters that
//! ECMA-376 18.8.31 lets appear without quotes (`$ - + / ( ) : ! ^ & ' ~ { }
//! < > =` and the space), so the built-in formats such as `# ?/?` would not
//! parse: they are accepted here as literals, like quoted text.

use crate::{Error, ErrorKind, Result};

/// The longest Number Format a writer accepts, in UTF-16 units (spec
/// §5.3.1). [MS-XLS] 2.4.126 Format.stFormat allows 255 and [MS-OI29500]
/// 2.1.712 "less than 255", but Excel desktop refuses 128 and more: it
/// repairs an xlsx and drops the format of an xls.
const MAX_LEN: usize = 127;

/// The first identifier of a custom Number Format in xls and xlsx.
pub(crate) const FIRST_CUSTOM_FORMAT: u16 = 164;

/// The built-in Number Formats of a Date, a `DateTime` and a Duration written
/// without a Number Format (spec §5.1).
pub(crate) const DATE_FORMAT: u16 = 14;
pub(crate) const DATE_TIME_FORMAT: u16 = 22;
pub(crate) const DURATION_FORMAT: u16 = 46;

/// The Number Formats whose built-in identifier does not depend on the
/// locale (spec §5.3.1, ECMA-376 18.8.30). The others, 14 included, are
/// written as custom formats when a user gives them as text.
const BUILT_IN_FORMATS: [(&str, u16); 15] = [
    ("General", 0),
    ("0", 1),
    ("0.00", 2),
    ("#,##0", 3),
    ("#,##0.00", 4),
    ("0%", 9),
    ("0.00%", 10),
    ("0.00E+00", 11),
    ("# ?/?", 12),
    ("# ??/??", 13),
    ("mm:ss", 45),
    ("[h]:mm:ss", 46),
    ("mmss.0", 47),
    ("##0.0E+0", 48),
    ("@", 49),
];

/// Checks a Number Format given to a writer of xls or xlsx and returns the
/// built-in identifier it reuses, if any (spec §5.3.1).
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] beyond 127 characters,
/// [`ErrorKind::InvalidValue`] for a malformed or empty format.
pub(crate) fn for_writing(format: &str) -> Result<Option<u16>> {
    if format.encode_utf16().count() > MAX_LEN {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            format!("number format is longer than {MAX_LEN} characters"),
        ));
    }
    validate(format)?;
    Ok(BUILT_IN_FORMATS
        .iter()
        .find(|(built_in, _)| *built_in == format)
        .map(|&(_, id)| id))
}

/// Checks that `format` is a well-formed Number Format.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] naming the problem.
pub(crate) fn validate(format: &str) -> Result<()> {
    check(format).map_err(|reason| {
        Error::new(
            ErrorKind::InvalidValue,
            format!("number format {format:?} is not well-formed: {reason}"),
        )
    })
}

/// One token of a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    /// Quoted text, an escaped character, `*x`, `_x` or an unquoted literal
    /// character of ECMA-376 18.8.31.
    Literal,
    Color,
    Condition,
    Locale,
    /// `[h]`, `[m]` or `[s]` with the letter repeated.
    AbsoluteTime(u8),
    /// `0`, `#` or `?`.
    Placeholder(u8),
    Dot,
    Comma,
    Percent,
    /// `E+` or `E-`.
    Exponent,
    /// `1` to `9`, only in a fraction denominator.
    Digit,
    Slash,
    /// `y`, `m`, `d`, `h` or `s`.
    DateTime(u8),
    AmPm,
    At,
    General,
}

/// What a section is, once its tokens are known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Empty,
    General,
    Number,
    Fraction,
    DateTime,
    Text,
}

struct Section {
    kind: Kind,
    condition: bool,
}

/// The reason why `format` is not well-formed, if it is not.
fn check(format: &str) -> std::result::Result<(), String> {
    if format.is_empty() {
        return Err("it is empty".into());
    }
    let sections = split_sections(format)?;
    if sections.len() > 4 {
        return Err("it has more than 4 sections".into());
    }
    let sections = sections
        .iter()
        .map(|section| classify(&tokenize(section)?))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    // [MS-XLS] 2.4.126, rule All: where text and conditions may appear.
    let count = sections.len();
    for (i, section) in sections.iter().enumerate() {
        let last = i + 1 == count;
        if section.kind == Kind::Text && !last {
            return Err(format!(
                "section {} is a text section but not the last one",
                i + 1
            ));
        }
        let condition_allowed = match count {
            1 => section.kind == Kind::General,
            2 => true,
            _ => i < 2,
        };
        if section.condition && !condition_allowed {
            return Err(format!("section {} cannot have a condition", i + 1));
        }
        if count == 4 && i == 2 && section.kind == Kind::Text {
            return Err("section 3 of 4 cannot be a text section".into());
        }
        if count == 4 && last && !matches!(section.kind, Kind::Text | Kind::General | Kind::Empty) {
            return Err("section 4 can only hold text or General".into());
        }
    }
    Ok(())
}

/// Splits on `;` outside quotes, brackets and escapes.
fn split_sections(format: &str) -> std::result::Result<Vec<&str>, String> {
    let mut sections = Vec::new();
    let mut start = 0;
    let mut chars = format.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => {
                if !chars.by_ref().any(|(_, c)| c == '"') {
                    return Err("a quote is never closed".into());
                }
            }
            '[' => {
                if !chars.by_ref().any(|(_, c)| c == ']') {
                    return Err("a square bracket is never closed".into());
                }
            }
            '\\' | '*' | '_' => {
                if chars.next().is_none() {
                    return Err(format!(
                        "{c:?} ends the format without a character after it"
                    ));
                }
            }
            ';' => {
                sections.push(&format[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    sections.push(&format[start..]);
    Ok(sections)
}

/// The tokens of one section ([MS-XLS] 2.4.126 terminals).
fn tokenize(section: &str) -> std::result::Result<Vec<Token>, String> {
    let chars: Vec<char> = section.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest = &chars[i..];
        let (token, len) = match c {
            '"' => {
                // LITERAL-STRING: at least one character between the quotes.
                let len = rest[1..]
                    .iter()
                    .position(|&c| c == '"')
                    .ok_or("a quote is never closed")?;
                if len == 0 {
                    return Err("a quoted text is empty".into());
                }
                (Token::Literal, len + 2)
            }
            '\\' | '*' | '_' => (Token::Literal, 2),
            '[' => {
                let len = rest
                    .iter()
                    .position(|&c| c == ']')
                    .ok_or("a square bracket is never closed")?;
                let inside: String = rest[1..len].iter().collect();
                (bracket(&inside)?, len + 1)
            }
            'E' => match rest.get(1) {
                Some('+' | '-') => (Token::Exponent, 2),
                _ => return Err("E must be followed by + or -".into()),
            },
            'G' if starts_with(rest, "General") => (Token::General, 7),
            'A' if starts_with(rest, "AM/PM") => (Token::AmPm, 5),
            // INTL-AMPM: "A/P" is a quoted ABNF string, so any case.
            'A' | 'a'
                if rest.len() >= 3 && rest[1] == '/' && rest[2].eq_ignore_ascii_case(&'P') =>
            {
                (Token::AmPm, 3)
            }
            '0' | '#' | '?' => (Token::Placeholder(c as u8), 1),
            '1'..='9' => (Token::Digit, 1),
            '.' => (Token::Dot, 1),
            ',' => (Token::Comma, 1),
            '%' => (Token::Percent, 1),
            '/' => (Token::Slash, 1),
            '@' => (Token::At, 1),
            'y' | 'm' | 'd' | 'h' | 's' => {
                let len = rest.iter().take_while(|&&r| r == c).count();
                let allowed = match c {
                    'y' => len == 2 || len == 4,
                    'm' => len <= 5,
                    'd' => len <= 4,
                    _ => len <= 2,
                };
                if !allowed {
                    return Err(format!("{len} {c:?} in a row is not a date or time part"));
                }
                (Token::DateTime(c as u8), len)
            }
            // ECMA-376 18.8.31: shown as they are, without quotes.
            '$' | '-' | '+' | '(' | ')' | ':' | '!' | '^' | '&' | '\'' | '~' | '{' | '}' | '<'
            | '>' | '=' | ' ' => (Token::Literal, 1),
            other => return Err(format!("{other:?} must be quoted or escaped")),
        };
        tokens.push(token);
        i += len;
    }
    Ok(tokens)
}

fn starts_with(chars: &[char], text: &str) -> bool {
    text.chars().count() <= chars.len() && text.chars().zip(chars).all(|(a, &b)| a == b)
}

/// The token of a `[...]` part: colour, condition, locale or absolute time.
fn bracket(inside: &str) -> std::result::Result<Token, String> {
    const COLORS: [&str; 8] = [
        "Black", "Blue", "Cyan", "Green", "Magenta", "Red", "White", "Yellow",
    ];
    if COLORS.contains(&inside) {
        return Ok(Token::Color);
    }
    if let Some(n) = inside.strip_prefix("Color") {
        // NFPart1To56: 1 to 56 without leading zeros.
        let valid = !n.starts_with('0')
            && n.parse::<u8>().is_ok_and(|n| (1..=56).contains(&n))
            && n.chars().all(|c| c.is_ascii_digit());
        return if valid {
            Ok(Token::Color)
        } else {
            Err(format!("[{inside}] is not a colour from Color1 to Color56"))
        };
    }
    if let Some(locale) = inside.strip_prefix('$') {
        return if locale.is_empty() {
            Err("[$] has no locale".into())
        } else {
            Ok(Token::Locale)
        };
    }
    if let Some(first) = inside.chars().next()
        && matches!(first, 'h' | 'm' | 's')
        && inside.chars().all(|c| c == first)
    {
        return Ok(Token::AbsoluteTime(first as u8));
    }
    let number = ["<=", "<>", ">=", "<", ">", "="]
        .iter()
        .find_map(|op| inside.strip_prefix(op));
    match number {
        Some(number) if is_condition_number(number) => Ok(Token::Condition),
        Some(_) => Err(format!("[{inside}] has no valid number in its condition")),
        None => Err(format!(
            "[{inside}] is not a colour, a condition, a locale or a time"
        )),
    }
}

/// `NFPartCondNum`: `[-] digits [. digits] [E sign digits]`.
fn is_condition_number(text: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let text = text.strip_prefix('-').unwrap_or(text);
    let (mantissa, exponent) = match text.split_once('E') {
        Some((m, e)) => (m, Some(e)),
        None => (text, None),
    };
    let mantissa_ok = match mantissa.split_once('.') {
        Some((int, frac)) => digits(int) && digits(frac),
        None => digits(mantissa),
    };
    let exponent_ok = exponent.is_none_or(|e| e.strip_prefix(['+', '-']).is_some_and(digits));
    mantissa_ok && exponent_ok
}

/// Checks the order of the tokens of one section and says what it is.
fn classify(tokens: &[Token]) -> std::result::Result<Section, String> {
    let mut color = false;
    let mut condition = false;
    let mut locale = false;
    let mut started = false;
    let mut content = Vec::new();
    for &token in tokens {
        match token {
            Token::Literal => {}
            Token::Locale if locale => return Err("a section has two locales".into()),
            Token::Locale => locale = true,
            Token::Color | Token::Condition if started => {
                return Err("a colour or a condition comes after the content".into());
            }
            Token::Color if color || condition => {
                return Err("a section has two colours, or a colour after a condition".into());
            }
            Token::Color => color = true,
            Token::Condition if condition => return Err("a section has two conditions".into()),
            Token::Condition => condition = true,
            other => {
                started = true;
                content.push(other);
            }
        }
    }
    let has = |f: fn(&Token) -> bool| content.iter().any(f);
    let kind = if content.is_empty() {
        Kind::Empty
    } else if has(|t| *t == Token::At) {
        if has(|t| !matches!(t, Token::At | Token::AmPm)) {
            return Err("@ is mixed with number or date parts".into());
        }
        Kind::Text
    } else if has(|t| matches!(t, Token::DateTime(_) | Token::AbsoluteTime(_))) {
        check_date_time(&content)?;
        Kind::DateTime
    } else if has(|t| *t == Token::General) {
        if content.iter().any(|t| *t != Token::General) || content.len() > 1 {
            return Err("General is mixed with other parts".into());
        }
        Kind::General
    } else if has(|t| *t == Token::Slash) {
        check_fraction(&content)?;
        Kind::Fraction
    } else {
        check_number(&content)?;
        Kind::Number
    };
    Ok(Section { kind, condition })
}

/// `NFDateTime` with an optional General: no number parts but the
/// sub-seconds (`.0` to `.000`), at most one absolute time, never next to
/// the plain token of the same unit.
fn check_date_time(content: &[Token]) -> std::result::Result<(), String> {
    let mut absolute = None;
    let mut i = 0;
    while i < content.len() {
        match content[i] {
            Token::DateTime(_) | Token::AmPm | Token::Slash | Token::General => {}
            Token::AbsoluteTime(unit) => {
                if absolute.replace(unit).is_some() {
                    return Err("a date or time has two absolute times".into());
                }
            }
            Token::Dot => {
                let zeros = content[i + 1..]
                    .iter()
                    .take_while(|t| **t == Token::Placeholder(b'0'))
                    .count();
                if !(1..=3).contains(&zeros) {
                    return Err("fractions of a second take 1 to 3 zeros".into());
                }
                i += zeros;
            }
            other => return Err(format!("{other:?} does not belong in a date or time")),
        }
        i += 1;
    }
    if let Some(unit) = absolute
        && content.contains(&Token::DateTime(unit))
    {
        return Err("an absolute time is next to the plain one of the same unit".into());
    }
    Ok(())
}

/// `NFFraction`: placeholders, `/`, then placeholders or digits.
fn check_fraction(content: &[Token]) -> std::result::Result<(), String> {
    let slash = content.iter().position(|t| *t == Token::Slash).unwrap_or(0);
    let (before, after) = (&content[..slash], &content[slash + 1..]);
    if after.contains(&Token::Slash) {
        return Err("a fraction has two slashes".into());
    }
    if !matches!(before.last(), Some(Token::Placeholder(_))) {
        return Err("a fraction needs a numerator before the slash".into());
    }
    if before
        .iter()
        .any(|t| !matches!(t, Token::Placeholder(_) | Token::Comma))
    {
        return Err("only digit placeholders can come before a fraction".into());
    }
    let denominator = after
        .iter()
        .take_while(|t| matches!(t, Token::Placeholder(_) | Token::Digit))
        .count();
    if denominator == 0 {
        return Err("a fraction needs a denominator after the slash".into());
    }
    if after[denominator..].iter().any(|t| *t != Token::AmPm) {
        return Err("only AM/PM can follow a fraction".into());
    }
    Ok(())
}

/// `NFNumber`: placeholders, separators and percent signs, with at most one
/// exponent followed by placeholders.
fn check_number(content: &[Token]) -> std::result::Result<(), String> {
    let mut exponent = None;
    for (i, token) in content.iter().enumerate() {
        match token {
            Token::Placeholder(_) | Token::Dot | Token::Comma | Token::Percent | Token::AmPm => {}
            Token::Exponent => {
                if exponent.replace(i).is_some() {
                    return Err("a number has two exponents".into());
                }
            }
            other => return Err(format!("{other:?} does not belong in a number")),
        }
    }
    if !content.iter().any(|t| matches!(t, Token::Placeholder(_))) {
        return Err("a number needs a digit placeholder".into());
    }
    if let Some(i) = exponent {
        let around = |part: &[Token]| part.iter().any(|t| matches!(t, Token::Placeholder(_)));
        if !around(&content[..i]) || !around(&content[i + 1..]) {
            return Err("an exponent needs digit placeholders on both sides".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Spec §5.3.1: only the locale-independent identifiers are reused.
    #[test]
    fn for_writing_reuses_locale_independent_identifiers() {
        assert_eq!(for_writing("General").unwrap(), Some(0));
        assert_eq!(for_writing("0.00%").unwrap(), Some(10));
        assert_eq!(for_writing("[h]:mm:ss").unwrap(), Some(DURATION_FORMAT));
        assert_eq!(for_writing("@").unwrap(), Some(49));
        assert_eq!(for_writing("mm-dd-yy").unwrap(), None);
        assert_eq!(for_writing("0.000").unwrap(), None);
    }

    // Spec §5.3.1: at most 127 UTF-16 units, then the grammar.
    #[test]
    fn for_writing_checks_length_then_grammar() {
        let longest = format!("\"{}\"", "x".repeat(125));
        assert_eq!(for_writing(&longest).unwrap(), None);
        let too_long = format!("\"{}\"", "x".repeat(126));
        assert_eq!(
            for_writing(&too_long).unwrap_err().kind(),
            ErrorKind::LimitExceeded
        );
        assert_eq!(
            for_writing("0.0.0\"").unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
    }

    fn valid(format: &str) {
        assert!(
            validate(format).is_ok(),
            "{format:?} should be valid: {:?}",
            validate(format)
        );
    }

    fn invalid(format: &str) {
        let error = validate(format).expect_err(format);
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{format:?}");
    }

    // The built-in formats of ECMA-376 18.8.30.
    #[test]
    fn built_in_formats_are_valid() {
        for format in [
            "General",
            "0",
            "0.00",
            "#,##0",
            "#,##0.00",
            "0%",
            "0.00%",
            "0.00E+00",
            "# ?/?",
            "# ??/??",
            "mm-dd-yy",
            "d-mmm-yy",
            "d-mmm",
            "mmm-yy",
            "h:mm AM/PM",
            "h:mm:ss AM/PM",
            "h:mm",
            "h:mm:ss",
            "m/d/yy h:mm",
            "#,##0 ;(#,##0)",
            "#,##0 ;[Red](#,##0)",
            "#,##0.00;(#,##0.00)",
            "#,##0.00;[Red](#,##0.00)",
            "mm:ss",
            "[h]:mm:ss",
            "mmss.0",
            "##0.0E+0",
            "@",
        ] {
            valid(format);
        }
    }

    // The formats Excel desktop wrote in the fixtures (tests/files/excel).
    #[test]
    fn formats_saved_by_excel_are_valid() {
        for format in [
            "#,##0.00\\ [$€-410]",
            "yyyy\\-mm\\-dd",
            "[$-410]dddd\\ d\\ mmmm\\ yyyy",
            "yyyy\\-mm\\-dd\\ hh:mm:ss",
            "#,##0.00;[Red]\\-#,##0.00;\"zero\";\"text: \"@",
            "hh:mm:ss",
            "[mm]:ss",
            "0.0%",
            // The Format records of the xls fixtures (Excel in Italian).
            "#,##0.00\\ \"€\";[Red]\\-#,##0.00\\ \"€\"",
            "#,##0.00\\ \"€\";\\-#,##0.00\\ \"€\"",
            "#,##0\\ \"€\";[Red]\\-#,##0\\ \"€\"",
            "#,##0\\ \"€\";\\-#,##0\\ \"€\"",
            "_-* #,##0.00\\ \"€\"_-;\\-* #,##0.00\\ \"€\"_-;_-* \"-\"??\\ \"€\"_-;_-@_-",
            "_-* #,##0.00_-;\\-* #,##0.00_-;_-* \"-\"??_-;_-@_-",
            "_-* #,##0\\ \"€\"_-;\\-* #,##0\\ \"€\"_-;_-* \"-\"\\ \"€\"_-;_-@_-",
            "_-* #,##0_-;\\-* #,##0_-;_-* \"-\"_-;_-@_-",
        ] {
            valid(format);
        }
    }

    // The 8 Format records cellstream always writes (spec §9.2).
    #[test]
    fn currency_free_built_ins_are_valid() {
        for format in [
            "#,##0_);\\(#,##0\\)",
            "#,##0_);[Red]\\(#,##0\\)",
            "#,##0.00_);\\(#,##0.00\\)",
            "#,##0.00_);[Red]\\(#,##0.00\\)",
            "_(* #,##0_);_(* \\(#,##0\\);_(* \"-\"_);_(@_)",
            "_(* #,##0.00_);_(* \\(#,##0.00\\);_(* \"-\"??_);_(@_)",
        ] {
            valid(format);
        }
    }

    #[test]
    fn common_user_formats_are_valid() {
        for format in [
            "0.000",
            "#,##0.00 \"€\"",
            "[Blue]0;[Red]-0;0",
            "[Color12]0.00",
            "[>=100]0;[<0]-0.0;0.00",
            "[<=99999]000-0000;000-000-0000",
            "0;;",
            ";;;",
            "dd/mm/yyyy hh:mm:ss.000",
            "[h]:mm",
            "[ss]",
            "yy",
            "mmmmm",
            "d \"of\" mmmm",
            "0.00E-00",
            "?/8",
            "# ?/100",
            "0 0/0",
            "#,##0,,\"M\"",
            "\\@0",
            "*-0",
            "General;General;General;@",
            "[Red]General",
            "[$€-410] #,##0.00",
            "A/P h",
        ] {
            valid(format);
        }
    }

    // [MS-XLS] 2.4.126: INTL-AMPM ends with the quoted string "A/P", which
    // ignores case (RFC 5234 §2.3); the other letters are %x values and keep
    // theirs.
    #[test]
    fn a_p_ignores_case() {
        for format in ["a/p h", "A/p h", "a/P h"] {
            valid(format);
        }
        for format in ["am/pm h", "YYYY", "0.00e+00", "general"] {
            invalid(format);
        }
    }

    #[test]
    fn malformed_formats_are_invalid() {
        for format in [
            "",
            "0;0;0;0;0",
            "\"open",
            "[Red",
            "[Purple]0",
            "[Color0]0",
            "[Color57]0",
            "[=]0",
            "[>=abc]0",
            "[h]:mm:[s]",
            "[h]:hh",
            "@;0",
            "0;@;0",
            "0;0;[<1]0",
            "[>1]0",
            "0.00E",
            "0.00E5",
            "0\\",
            "0*",
            "0_",
            "yyy",
            "dddddd",
            "mmmmmm",
            "hhh",
            "sss",
            "0 @",
            "[$-410][$-409]0",
            "[Red][Blue]0",
            "0[Red]",
            "Generall",
            "q",
            "\"\"0",
        ] {
            invalid(format);
        }
    }
}
