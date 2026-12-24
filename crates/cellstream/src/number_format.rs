//! Validation of Number Format strings in Excel syntax, and the dates and
//! times they show when reading.
//!
//! The grammar starts from the ABNF of [MS-XLS] 2.4.126 Format, which xlsx
//! shares ([ECMA-376] Part 1 18.8.31), and accepts what Excel 16.0.20625
//! opens (spec §5.3.1, #183, #67): codes in any case and in runs of any
//! length, and as literals, like quoted text, the characters that are no
//! code.

pub(crate) mod from_ods;
mod lcids;
pub(crate) mod ods;

use crate::serial::DateKind;
use crate::{Error, ErrorKind, Result};

/// The longest Number Format a writer accepts, in UTF-16 units (spec
/// §5.3.1). [MS-XLS] 2.4.126 Format.stFormat allows 255 and [MS-OI29500]
/// 2.1.712 "less than 255", but Excel desktop refuses 128 and more: it
/// repairs an xlsx and drops the format of an xls.
const MAX_LEN: usize = 127;

/// The largest count that the ods reader takes from a data style: a Number
/// Format holds at most 255 characters ([MS-XLS] 2.4.126), so a larger one
/// has no form in Excel syntax; [`MAX_LEN`] is the writers' own limit.
pub(crate) const MAX_COUNT: usize = 255;

/// The operators of a condition (`[>=100]`, [MS-XLS] 2.4.126
/// `NFPartCompOper`), longest first, as Excel writes them and as ODF 1.4
/// Part 3 §19.472 writes them in a `style:condition`.
pub(crate) const OPERATORS: [(&str, &str); 6] = [
    ("<=", "<="),
    ("<>", "!="),
    (">=", ">="),
    ("<", "<"),
    (">", ">"),
    ("=", "="),
];

/// The conditions Excel gives to the sections before the last, by their
/// count, when the format names none: `>=0` for the first of 2, `>0` and
/// `<0` for the first two of 3, `=0` too for the third of 4.
pub(crate) const DEFAULT_CONDITIONS: [&[&str]; 4] =
    [&[], &[">=0"], &[">0", "<0"], &[">0", "<0", "=0"]];

/// The first identifier of a custom Number Format in xls and xlsx.
pub(crate) const FIRST_CUSTOM_FORMAT: u16 = 164;

/// The built-in Number Formats of a Date, a `DateTime` and a Duration written
/// without a Number Format (spec §5.1).
pub(crate) const DATE_FORMAT: u16 = 14;
pub(crate) const DATE_TIME_FORMAT: u16 = 22;
pub(crate) const DURATION_FORMAT: u16 = 46;

/// The built-in identifiers whose Number Format does not depend on the
/// locale (spec §5.3.1, ECMA-376 18.8.30). The others, 14 included, are
/// written as custom formats when a user gives them as text.
const LOCALE_INDEPENDENT_FORMATS: [u16; 15] =
    [0, 1, 2, 3, 4, 9, 10, 11, 12, 13, 45, 46, 47, 48, 49];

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
    check_writable(format)?;
    // Only for xls and xlsx: Excel reads an ods with such a condition.
    if let Some(number) = split_sections(format)
        .into_iter()
        .flatten()
        .filter_map(|section| tokenize(section).ok())
        .flatten()
        .find_map(|token| match token {
            Token::Condition { number, .. } if !excel_holds(&number) => Some(number),
            _ => None,
        })
    {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!(
                "number format {format:?} has the condition number {number}, outside what Excel holds"
            ),
        ));
    }
    Ok(LOCALE_INDEPENDENT_FORMATS
        .into_iter()
        .find(|&id| built_in_format(id) == format))
}

/// What every writer asks of a Number Format: [`validate`], and no date in
/// the codes of the Italian interface (`gg/mm/aaaa`), which Excel opens and
/// shows as `/02/giovedì`. The readers ask [`validate`] only.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] naming the problem.
pub(crate) fn check_writable(format: &str) -> Result<()> {
    validate(format)?;
    let italian = split_sections(format)
        .into_iter()
        .flatten()
        .filter_map(|section| tokenize(section).ok())
        .any(|tokens| is_italian_date(&tokens));
    if italian {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!(
                "number format {format:?} is a date in Italian codes, which Excel does not show as one: write it as dd/mm/yyyy"
            ),
        ));
    }
    Ok(())
}

/// Whether `tokens` have a day `g` or `gg`, a month `m` or `mm` and a year
/// `aa` or `aaaa` in a row, in any order, with only separators between. The
/// East Asian `ggge` and `aaaa` alone are not.
fn is_italian_date(tokens: &[Token]) -> bool {
    let mut parts: Vec<(char, usize)> = Vec::new();
    let mut separated = true;
    for token in tokens {
        let part = match token {
            Token::Calendar(c @ ('g' | 'a'), len) => (*c, *len),
            Token::DateTime('m', len) => ('m', *len),
            // `aa` is no code: two letters.
            Token::Literal(text) if text.eq_ignore_ascii_case("a") => ('a', 1),
            Token::Literal(text) if text.chars().any(char::is_alphanumeric) => {
                parts.push(('?', 0));
                continue;
            }
            Token::Literal(_) | Token::Slash | Token::Dot | Token::Comma => {
                separated = true;
                continue;
            }
            _ => ('?', 0),
        };
        match parts.last_mut() {
            Some(('a', len)) if !separated && part == ('a', 1) => *len += 1,
            _ => parts.push(part),
        }
        separated = false;
    }
    parts.windows(3).any(|three| {
        ['g', 'm', 'a'].iter().all(|&unit| {
            three.iter().any(|&(c, len)| {
                c == unit
                    && match unit {
                        'a' => len == 2 || len >= 3,
                        _ => len <= 2,
                    }
            })
        })
    })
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

/// One token of a section, with what it holds: [`check`] looks at the
/// tokens, the ods data style (`ods.rs`) at what they hold too.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// Text shown as it is: quoted, after `\`, or an unquoted literal
    /// character of ECMA-376 18.8.31. `_x`, the room of a character, is a
    /// space (Q26).
    Literal(String),
    /// `*x`, the character that fills the width of the Cell (Q26).
    Fill(char),
    /// `[Red]` or `[Color7]`: the text inside the brackets.
    Color(String),
    /// `[>100]`: the operator as Excel writes it and the number.
    Condition {
        operator: &'static str,
        number: String,
    },
    /// `[$symbol-LCID]`: the text after `$`, never empty.
    Locale(String),
    /// `[DBNum1]` to `[DBNum4]`, in any case: East Asian digits.
    DbNum,
    /// `[h]`, `[mm]`, `[ss]`...: an elapsed time, its unit and its length.
    Elapsed(char, usize),
    /// `0`, `#` or `?`.
    Placeholder(char),
    Dot,
    Comma,
    Percent,
    /// `E+` or `E-`, with its sign.
    Exponent(char),
    /// `1` to `9`: part of a fraction, otherwise shown as it is.
    Digit(char),
    Slash,
    /// A run of `y`, `m`, `d`, `h` or `s`: the unit and the length Excel
    /// gives it (`yyy` is `yyyy`, `hhh` is `hh`).
    DateTime(char, usize),
    /// The codes of other calendars and languages: the eras `e` and `g`, the
    /// Buddhist year `b`, `B1` and `B2`, the day names `aaa` and `aaaa`.
    Calendar(char, usize),
    /// `AM/PM`, or `A/P` in any case (`short`).
    AmPm {
        short: bool,
    },
    /// `@`, the text of the Cell.
    At,
    General,
}

/// The 8 colours a Number Format names ([MS-XLS] 2.4.126 `NFPartColor`),
/// with the `#RRGGBB` Excel writes for them in `number-formats.ods`.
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

/// The characters beyond ASCII that Excel refuses without quotes or `\`:
/// from U+00A1 to U+024F and from U+1E00 to U+1EFF, the letters it takes for
/// a variant of one of its codes, such as `é`, `ñ` and `ý`. The other blocks
/// are not measured, and are accepted.
const REFUSED: &str = "\
ÈÉÊËÐÑÝèéêëðñýÿĎďĐđĒēĔĕĖėĘęĚěĜĝĞğĠġĢģĤĥĦħŃńŅņŇňŉŚśŜŝŞşŠšŶŷŸƀƁƂƃƄ\
ƅƊƋƌƍƎƏƓƔƜƝƞƧƨƩƪƳƴǝǤǥǦǧǴǵǸǹȄȅȆȇȘșȞȟȠȨȩȲȳȿɃɆɇɎɏḂḃḄḅḆḇḊḋḌḍḎḏḐḑḒḓḔḕ\
ḖḗḘḙḚḛḜḝḠḡḢḣḤḥḦḧḨḩḪḫḾḿṀṁṂṃṄṅṆṇṈṉṊṋṠṡṢṣṤṥṦṧṨṩẎẏẖẙẸẹẺẻẼẽẾếỀềỂểỄễỆệ\
ỲỳỴỵỶỷỸỹỾỿ";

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
        let condition_allowed = count <= 2 || i < 2;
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

/// A piece of a format whose characters are not codes.
#[derive(Clone, Copy)]
enum Piece {
    /// Closed, of this many characters.
    Closed(usize),
    /// Never closed.
    Open,
}

impl Piece {
    /// The characters of a closed piece.
    fn closed_len(self) -> Option<usize> {
        match self {
            Self::Closed(len) => Some(len),
            Self::Open => None,
        }
    }
}

/// The piece at the start of `rest` whose characters are not codes
/// ([MS-XLS] 2.4.126): a quoted text, the character after `\`, `*` or `_`,
/// or a `[...]`; `None` when `rest` starts no such piece. The writer's
/// check, the reader's date codes and the split into sections share it.
fn hidden_piece(rest: &[char]) -> Option<Piece> {
    let close = |end: char| {
        rest[1..]
            .iter()
            .position(|&c| c == end)
            .map_or(Piece::Open, |at| Piece::Closed(at + 2))
    };
    match rest.first()? {
        '"' => Some(close('"')),
        '[' => Some(close(']')),
        '\\' | '*' | '_' if rest.len() >= 2 => Some(Piece::Closed(2)),
        '\\' | '*' | '_' => Some(Piece::Open),
        _ => None,
    }
}

/// The error of a piece of [`hidden_piece`] never closed, starting with `c`.
fn never_closed(c: char) -> String {
    match c {
        '"' => "a quote is never closed".into(),
        '[' => "a square bracket is never closed".into(),
        _ => format!("{c:?} ends the format without a character after it"),
    }
}

/// Splits on `;` outside quotes, brackets and escapes.
fn split_sections(format: &str) -> std::result::Result<Vec<&str>, String> {
    let chars: Vec<(usize, char)> = format.char_indices().collect();
    let only: Vec<char> = chars.iter().map(|&(_, c)| c).collect();
    let mut sections = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while let Some(&(at, c)) = chars.get(i) {
        if let Some(piece) = hidden_piece(&only[i..]) {
            i += piece.closed_len().ok_or_else(|| never_closed(c))?;
            continue;
        }
        if c == ';' {
            sections.push(&format[start..at]);
            start = at + 1;
        }
        i += 1;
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
        let hidden = || {
            hidden_piece(rest)
                .and_then(Piece::closed_len)
                .ok_or_else(|| never_closed(c))
        };
        let (token, len) = match c {
            '"' => {
                let len = hidden()?;
                (Token::Literal(rest[1..len - 1].iter().collect()), len)
            }
            '\\' | '*' | '_' => {
                let len = hidden()?;
                let token = match c {
                    '\\' => Token::Literal(rest[1].to_string()),
                    '*' => Token::Fill(rest[1]),
                    _ => Token::Literal(" ".into()),
                };
                (token, len)
            }
            '[' => {
                let len = hidden()?;
                let inside: String = rest[1..len - 1].iter().collect();
                (bracket(&inside)?, len)
            }
            'E' => match rest.get(1) {
                Some(&sign @ ('+' | '-')) => (Token::Exponent(sign), 2),
                _ => return Err("E must be followed by + or -".into()),
            },
            'G' | 'g' if starts_with(rest, "General", char::eq_ignore_ascii_case) => {
                (Token::General, 7)
            }
            'A' | 'a' if starts_with(rest, "AM/PM", char::eq_ignore_ascii_case) => {
                (Token::AmPm { short: false }, 5)
            }
            'A' | 'a' if starts_with(rest, "A/P", char::eq_ignore_ascii_case) => {
                (Token::AmPm { short: true }, 3)
            }
            'A' | 'a' => match run(rest) {
                len @ 3.. => (Token::Calendar('a', len.min(4)), len),
                _ => (Token::Literal(c.to_string()), 1),
            },
            // The Gregorian and the Hijri calendar, only at the start.
            'B' | 'b' if i == 0 && matches!(rest.get(1), Some('1' | '2')) => {
                (Token::Calendar('b', 2), 2)
            }
            // Excel refuses a section that ends with a single `B`.
            'B' if rest.len() == 1 && chars.get(i.wrapping_sub(1)) != Some(&'B') => {
                return Err("'B' must be quoted or escaped".into());
            }
            'B' | 'b' | 'e' | 'G' | 'g' => {
                let len = run(rest);
                (Token::Calendar(c.to_ascii_lowercase(), len), len)
            }
            '0' | '#' | '?' => (Token::Placeholder(c), 1),
            '1'..='9' => (Token::Digit(c), 1),
            '.' => (Token::Dot, 1),
            ',' => (Token::Comma, 1),
            '%' => (Token::Percent, 1),
            '/' => (Token::Slash, 1),
            '@' => (Token::At, 1),
            'Y' | 'y' | 'M' | 'm' | 'D' | 'd' | 'H' | 'h' | 'S' | 's' => {
                let unit = c.to_ascii_lowercase();
                let len = run(rest);
                let shown = match unit {
                    'y' if len <= 2 => 2,
                    'y' => 4,
                    'm' if len == 5 => 5,
                    'm' | 'd' => len.min(4),
                    _ => len.min(2),
                };
                (Token::DateTime(unit, shown), len)
            }
            // The others are shown as they are, but `n` and the variants of
            // a code, and the controls XML cannot hold.
            'n' | 'N' => return Err(format!("{c:?} must be quoted or escaped")),
            other
                if REFUSED.contains(other)
                    || (other < ' ' && !matches!(other, '\t' | '\n' | '\r')) =>
            {
                return Err(format!("{other:?} must be quoted or escaped"));
            }
            other => (Token::Literal(other.to_string()), 1),
        };
        tokens.push(token);
        i += len;
    }
    Ok(tokens)
}

/// The length of the run of the first letter of `rest`, in any case.
fn run(rest: &[char]) -> usize {
    rest.iter()
        .take_while(|c| c.eq_ignore_ascii_case(&rest[0]))
        .count()
}

/// Whether `chars` starts with `text`, each character compared with `eq`.
fn starts_with(chars: &[char], text: &str, eq: fn(&char, &char) -> bool) -> bool {
    text.chars().count() <= chars.len() && text.chars().zip(chars).all(|(a, b)| eq(&a, b))
}

/// The token of a `[...]` part: colour, condition, locale or absolute time.
fn bracket(inside: &str) -> std::result::Result<Token, String> {
    // Excel opens a colour in any case, with spaces after it, and `[Color 3]`.
    let trimmed = inside.trim_end_matches(' ');
    if let Some(&(name, _)) = COLORS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(trimmed))
    {
        return Ok(Token::Color(name.into()));
    }
    if let Some((word, n)) = trimmed.split_at_checked(5)
        && word.eq_ignore_ascii_case("Color")
    {
        let n = n.trim_start_matches(' ');
        return match n.parse::<u8>() {
            Ok(number @ 1..=56) if n.bytes().all(|b| b.is_ascii_digit()) => {
                Ok(Token::Color(format!("Color{number}")))
            }
            _ => Err(format!("[{inside}] is not a colour from Color1 to Color56")),
        };
    }
    if let Some(locale) = inside.strip_prefix('$') {
        return Ok(Token::Locale(locale.into()));
    }
    // Not in the ABNF of [MS-XLS] 2.4.126; Excel opens them (#810).
    if let Some((name, n)) = inside.split_at_checked(5)
        && name.eq_ignore_ascii_case("DBNum")
        && matches!(n, "1" | "2" | "3" | "4")
    {
        return Ok(Token::DbNum);
    }
    if let Some(first) = inside.chars().next().map(|c| c.to_ascii_lowercase())
        && matches!(first, 'h' | 'm' | 's')
        && inside.chars().all(|c| c.eq_ignore_ascii_case(&first))
    {
        return Ok(Token::Elapsed(first, inside.len().min(2)));
    }
    let condition = OPERATORS
        .into_iter()
        .map(|(operator, _)| operator)
        .find_map(|operator| Some((operator, inside.strip_prefix(operator)?)));
    match condition {
        Some((operator, number)) if is_condition_number(number) => Ok(Token::Condition {
            operator,
            number: number.into(),
        }),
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

/// Whether Excel opens a file with `number`, an `NFPartCondNum`, in a
/// condition (Excel 16.0.20625): the decimal exponent of its first digit
/// but zeros is in -309..=307, up to 308 for a zero, which has the one
/// written.
pub(crate) fn excel_holds(number: &str) -> bool {
    let number = number.strip_prefix('-').unwrap_or(number);
    let (mantissa, exponent) = number.split_once('E').unwrap_or((number, "0"));
    let Ok(exponent) = exponent.parse::<isize>() else {
        return false;
    };
    let integer = mantissa.find('.').unwrap_or(mantissa.len());
    match mantissa
        .chars()
        .filter(|&c| c != '.')
        .position(|c| c != '0')
    {
        Some(first) => {
            let place = integer.cast_signed() - 1 - first.cast_signed();
            (-309..=307).contains(&exponent.saturating_add(place))
        }
        None => (-309..=308).contains(&exponent),
    }
}

/// Checks the order of the tokens of one section and says what it is.
fn classify(tokens: &[Token]) -> std::result::Result<Section, String> {
    let mut color = false;
    let mut condition = false;
    let mut locale = false;
    let mut db_num = false;
    let mut content = Vec::new();
    for token in tokens {
        match token {
            Token::Literal(_) | Token::Fill(_) => {}
            Token::Locale(_) if locale => return Err("a section has two locales".into()),
            Token::Locale(_) => locale = true,
            Token::DbNum if db_num => return Err("a section has two [DBNum]".into()),
            Token::DbNum => db_num = true,
            // Excel moves a colour or a condition found anywhere to the front.
            Token::Color(_) if color => return Err("a section has two colours".into()),
            Token::Color(_) => color = true,
            Token::Condition { .. } if condition => {
                return Err("a section has two conditions".into());
            }
            Token::Condition { .. } => condition = true,
            other => content.push(other.clone()),
        }
    }
    let has = |f: fn(&Token) -> bool| content.iter().any(f);
    let kind = if content.is_empty() {
        Kind::Empty
    } else if has(|t| *t == Token::At) {
        if has(|t| {
            !matches!(
                t,
                Token::At | Token::AmPm { .. } | Token::Slash | Token::Comma
            )
        }) {
            return Err("@ is mixed with number or date parts".into());
        }
        // Excel takes a bare `/` only after an AM/PM.
        if content
            .iter()
            .take_while(|t| !matches!(t, Token::AmPm { .. }))
            .any(|t| *t == Token::Slash)
        {
            return Err("'/' must be quoted or escaped in a text section".into());
        }
        Kind::Text
    } else if has(|t| {
        matches!(
            t,
            Token::DateTime(..) | Token::Elapsed(..) | Token::Calendar(..)
        )
    }) {
        check_date_time(&content)?;
        Kind::DateTime
    } else if has(|t| *t == Token::General) {
        let others = |t: &&Token| !matches!(t, Token::AmPm { .. } | Token::Comma | Token::Percent);
        if content.iter().filter(others).count() > 1 {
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

/// `NFDateTime` with an optional General: no number parts but dots, commas
/// and the sub-seconds (up to `.000`), and at most one absolute time.
fn check_date_time(content: &[Token]) -> std::result::Result<(), String> {
    let mut absolute = false;
    let mut i = 0;
    while i < content.len() {
        match &content[i] {
            Token::DateTime(..)
            | Token::Calendar(..)
            | Token::AmPm { .. }
            | Token::Slash
            | Token::Comma
            | Token::General => {}
            Token::Elapsed(..) => {
                if absolute {
                    return Err("a date or time has two absolute times".into());
                }
                absolute = true;
            }
            Token::Dot => {
                let zeros = content[i + 1..]
                    .iter()
                    .take_while(|t| **t == Token::Placeholder('0'))
                    .count();
                if zeros > 3 {
                    return Err("fractions of a second take up to 3 zeros".into());
                }
                i += zeros;
            }
            other => return Err(format!("{other:?} does not belong in a date or time")),
        }
        i += 1;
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
    let digit = |t: &Token| matches!(t, Token::Placeholder(_) | Token::Digit(_));
    if !before.last().is_some_and(digit) {
        return Err("a fraction needs a numerator before the slash".into());
    }
    if before.iter().any(|t| !digit(t) && *t != Token::Comma) {
        return Err("only digit placeholders can come before a fraction".into());
    }
    if !after.first().is_some_and(digit) {
        return Err("a fraction needs a denominator after the slash".into());
    }
    if after
        .iter()
        .any(|t| !digit(t) && !matches!(t, Token::AmPm { .. } | Token::Comma | Token::Percent))
    {
        return Err("a fraction has a part that cannot follow it".into());
    }
    Ok(())
}

/// `NFNumber`: placeholders, digits, separators and percent signs, with at
/// most one exponent, between placeholders or digits.
fn check_number(content: &[Token]) -> std::result::Result<(), String> {
    let mut exponent = None;
    for (i, token) in content.iter().enumerate() {
        match token {
            Token::Placeholder(_)
            | Token::Digit(_)
            | Token::Dot
            | Token::Comma
            | Token::Percent
            | Token::AmPm { .. } => {}
            Token::Exponent(_) => {
                if exponent.replace(i).is_some() {
                    return Err("a number has two exponents".into());
                }
            }
            other => return Err(format!("{other:?} does not belong in a number")),
        }
    }
    if let Some(i) = exponent {
        let around = |part: &[Token]| {
            part.iter()
                .any(|t| matches!(t, Token::Placeholder(_) | Token::Digit(_)))
        };
        if !around(&content[..i]) || !around(&content[i + 1..]) {
            return Err("an exponent needs digit placeholders on both sides".into());
        }
    }
    Ok(())
}

/// A date or time code of a Number Format, for [`date_kind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DateCode {
    /// A run of `y`, `m`, `d`, `h` or `s`, in lowercase, and its length.
    Part(char, usize),
    /// `[h]`, `[m]` or `[s]`, in lowercase: an elapsed time.
    Elapsed(char),
}

/// What the first section of `format` shows of a serial, or `None` if it
/// is not a date or a time (spec §5.1).
///
/// The section follows [MS-XLS] 2.4.126, read with tolerance: the codes
/// ignore case, and what the grammar does not know counts as text. Quoted
/// text, escaped characters, colours, conditions and locale tags do not
/// count; a digit placeholder (but the sub-seconds) or `@` means it is not a
/// date. `m` is the minute or the month as [`is_minute`] says.
pub(crate) fn date_kind(format: &str) -> Option<DateKind> {
    let codes = date_codes(format)?;
    let unit = |i: Option<usize>| {
        i.and_then(|i| codes.get(i)).map(|code| match code {
            DateCode::Part(c, _) | DateCode::Elapsed(c) => *c,
        })
    };
    let (mut date, mut time) = (false, false);
    for (i, code) in codes.iter().enumerate() {
        match code {
            DateCode::Part('m', len)
                if is_minute(*len, unit(i.checked_sub(1)), unit(i.checked_add(1))) =>
            {
                time = true;
            }
            DateCode::Part('y' | 'm' | 'd', _) => date = true,
            DateCode::Part(..) | DateCode::Elapsed(_) => time = true,
        }
    }
    match (date, time) {
        (true, true) => Some(DateKind::DateTime),
        (true, false) => Some(DateKind::Date),
        (false, true) => Some(DateKind::Duration),
        (false, false) => None,
    }
}

/// Whether a run of `len` `m` between the codes `before` and `after`
/// (`'h'` for an hour, `'s'` for a second, elapsed or not) is the minute:
/// only `m` or `mm` right after an hour or right before a second
/// ([ECMA-376] Part 1 18.8.31), otherwise the month.
pub(crate) fn is_minute(len: usize, before: Option<char>, after: Option<char>) -> bool {
    len <= 2 && (before == Some('h') || after == Some('s'))
}

/// The date and time codes of the first section of `format`, or `None` if
/// the section has a digit placeholder outside the sub-seconds or `@`.
fn date_codes(format: &str) -> Option<Vec<DateCode>> {
    let chars: Vec<char> = format.chars().collect();
    let mut codes = Vec::new();
    // `.` right after a code starts the sub-seconds, `.0` to `.000`.
    let mut after_code = false;
    let mut sub_seconds = false;
    let mut bracket_open = false;
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let rest = &chars[i..];
        let mut len = 1;
        let mut code = None;
        match c.to_ascii_lowercase() {
            ';' => break,
            // A quote never closed runs to the end, a bracket never closed
            // is a character.
            '"' | '\\' | '*' | '_' => {
                len = hidden_piece(rest)
                    .and_then(Piece::closed_len)
                    .unwrap_or(rest.len());
            }
            // After a bracket never closed no `]` follows: the search stops
            // there, or a format of `[` takes quadratic time.
            '[' if !bracket_open => match hidden_piece(rest).and_then(Piece::closed_len) {
                Some(end) => {
                    len = end;
                    code = elapsed(&rest[1..end - 1]);
                }
                None => bracket_open = true,
            },
            'a' if starts_with(rest, "am/pm", char::eq_ignore_ascii_case) => len = 5,
            'a' if starts_with(rest, "a/p", char::eq_ignore_ascii_case) => len = 3,
            '@' | '#' | '?' => return None,
            // The zeros of the sub-seconds are the only digit placeholders
            // of a date; the others are text.
            '0' if !sub_seconds => return None,
            unit @ ('y' | 'm' | 'd' | 'h' | 's') => {
                len = rest
                    .iter()
                    .take_while(|c| c.to_ascii_lowercase() == unit)
                    .count();
                code = Some(DateCode::Part(unit, len));
            }
            _ => {}
        }
        sub_seconds = match c {
            '.' => after_code,
            '0' => sub_seconds,
            _ => false,
        };
        after_code = code.is_some();
        codes.extend(code);
        i += len;
    }
    Some(codes)
}

/// `[h]`, `[mm]`, `[sss]`... in any case: an elapsed time.
fn elapsed(inside: &[char]) -> Option<DateCode> {
    let unit = inside.first()?.to_ascii_lowercase();
    let same = inside.iter().all(|c| c.to_ascii_lowercase() == unit);
    (same && matches!(unit, 'h' | 'm' | 's')).then_some(DateCode::Elapsed(unit))
}

/// The string of a built-in Number Format, from the "All Languages" table of
/// [ECMA-376] Part 1 18.8.30 numFmt with the strings Excel defines in another
/// way ([MS-OI29500] 2.1.712 a); `General` for an identifier the table does
/// not list (spec §5.3.1).
pub(crate) fn built_in_format(id: u16) -> &'static str {
    match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "m/d/yyyy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yyyy h:mm",
        37 => "#,##0_);(#,##0)",
        38 => "#,##0_);[Red](#,##0)",
        39 => "#,##0.00_);(#,##0.00)",
        40 => "#,##0.00_);[Red](#,##0.00)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => "General",
    }
}

/// What an East Asian built-in Number Format shows, for the identifiers
/// whose string depends on the language and is not in the file (spec
/// §5.3.1); `None` for the other identifiers.
///
/// In the tables of [ECMA-376] Part 1 18.8.30 for zh-TW, zh-CN, ja-JP and
/// ko-KR, 32 and 33 are times in every language; 34, 35, 52, 53, 55 and 56
/// are times in some and dates in others, and count as dates, so a time
/// alone stays a Number.
pub(crate) fn built_in_date_kind(id: u16) -> Option<DateKind> {
    match id {
        32 | 33 => Some(DateKind::Duration),
        27..=36 | 50..=58 => Some(DateKind::Date),
        _ => None,
    }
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
        assert_eq!(for_writing("m/d/yyyy").unwrap(), None);
        assert_eq!(for_writing("#,##0_);(#,##0)").unwrap(), None);
        assert_eq!(for_writing("mm:ss.0").unwrap(), Some(47));
        assert_eq!(for_writing("mmss.0").unwrap(), None);
        assert_eq!(for_writing("0.000").unwrap(), None);
    }

    /// What Excel 16.0.20625 opens of `[DBNum]`, in xlsx and in xls: 1 to 4,
    /// with any locale or none, anywhere in a section, once (spec §5.3, #810).
    #[test]
    fn for_writing_accepts_dbnum1_to_dbnum4() {
        for format in [
            "[DBNum1]0",
            "[DBNum2][$-804]0",
            "[DBNum3][$-409]0",
            "[DBNum4][$-411]0",
            "[$-804][DBNum1]0",
            "[dbnum1]0",
            "[DBNUM1]0",
            "[DBNum1][Red]0",
            "[Red][DBNum1]0",
            "[>5][DBNum1]0;0",
            "0[DBNum1]",
            "[DBNum1]",
            "[DBNum1]General",
            "[DBNum1]@",
            "[DBNum1]yyyy\"年\"m\"月\"",
            "0;0;0;[DBNum1]@",
        ] {
            assert!(for_writing(format).is_ok(), "{format}");
        }
        for format in [
            "[DBNum0]0",
            "[DBNum5]0",
            "[DBNum01]0",
            "[DBNum]0",
            "[DBNum1][DBNum2]0",
        ] {
            assert_eq!(
                for_writing(format).unwrap_err().kind(),
                ErrorKind::InvalidValue,
                "{format}"
            );
        }
    }

    /// Excel 16.0.20625 refuses the whole xlsx, and drops the format of an
    /// xls, if the number of a condition is not zero or in 1E-309 … 1E+308
    /// (spec §5.3.1, #353).
    #[test]
    fn for_writing_refuses_condition_numbers_excel_cannot_hold() {
        for (number, held) in [
            ("9.99999999999999999E+307", true),
            ("-9.99999999999999E+307", true),
            ("1E+308", false),
            ("-1E+308", false),
            ("0.1E+309", false),
            ("0.1E+308", true),
            ("10E+307", false),
            ("0.00000000000000000000001E+330", true),
            ("1E-309", true),
            ("10E-310", true),
            ("1E-310", false),
            ("0E+308", true),
            ("0E+309", false),
            ("0E-308", true),
            ("0E-310", false),
            ("1E+00000000000000000000001", true),
            ("1E+999999999999999999999", false),
        ] {
            let result = for_writing(&format!("[<={number}]0;0"));
            assert_eq!(result.is_ok(), held, "{number}");
            if let Err(error) = result {
                assert_eq!(error.kind(), ErrorKind::InvalidValue, "{number}");
            }
        }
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

    // The built-in formats of ECMA-376 18.8.30, and the ones Excel defines in
    // another way ([MS-OI29500] 2.1.712 a).
    #[test]
    fn built_in_formats_are_valid() {
        for format in [
            "m/d/yyyy",
            "m/d/yyyy h:mm",
            "#,##0_);(#,##0)",
            "#,##0_);[Red](#,##0)",
            "#,##0.00_);(#,##0.00)",
            "#,##0.00_);[Red](#,##0.00)",
            "mm:ss.0",
            "yyyy/mm/dd",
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

    // Formats users write, all in the ABNF of [MS-XLS] 2.4.126.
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

    // Spec §5.3.1, user decision (8.17e): tolerated beyond the ABNF of
    // [MS-XLS] 2.4.126.
    #[test]
    fn tolerances_beyond_the_abnf_are_valid() {
        for format in ["0;0;0;[Red]@", "#,##0 ?/?"] {
            valid(format);
        }
    }

    // [MS-XLS] 2.4.126: INTL-AMPM ends with the quoted string "A/P", which
    // ignores case (RFC 5234 §2.3); the other letters are %x values and keep
    // theirs.
    #[test]
    fn a_p_ignores_case() {
        for format in ["a/p h", "A/p h", "a/P h", "am/pm h", "YYYY", "general"] {
            valid(format);
        }
        // `e` is the year of an era, which a number cannot hold.
        invalid("0.00e+00");
    }

    // Formats outside the ABNF of [MS-XLS] 2.4.126.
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
            "@;0",
            "0;@;0",
            "0;0;[<1]0",
            "0.00E",
            "0.00E5",
            "0\\",
            "0*",
            "0_",
            "0 @",
            "[$-410][$-409]0",
            "[Red][Blue]0",
        ] {
            invalid(format);
        }
    }

    // Spec §5.1, ECMA-376 18.8.30: the built-in formats with a string.
    #[test]
    fn built_in_formats_classify_as_dates_times_or_neither() {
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
            "#,##0_);(#,##0)",
            "#,##0_);[Red](#,##0)",
            "#,##0.00_);(#,##0.00)",
            "#,##0.00_);[Red](#,##0.00)",
            "##0.0E+0",
            "@",
        ] {
            assert_eq!(date_kind(format), None, "{format}");
        }
        for format in ["m/d/yyyy", "d-mmm-yy", "d-mmm", "mmm-yy"] {
            assert_eq!(date_kind(format), Some(DateKind::Date), "{format}");
        }
        assert_eq!(date_kind("m/d/yyyy h:mm"), Some(DateKind::DateTime));
        for format in [
            "h:mm AM/PM",
            "h:mm:ss AM/PM",
            "h:mm",
            "h:mm:ss",
            "mm:ss",
            "[h]:mm:ss",
            "mm:ss.0",
        ] {
            assert_eq!(date_kind(format), Some(DateKind::Duration), "{format}");
        }
    }

    // Spec §5.1: only the first section counts, and quoted text, escaped
    // characters, colours, conditions and locale tags do not.
    #[test]
    fn only_the_codes_of_the_first_section_count() {
        assert_eq!(date_kind("0;dd/mm/yyyy"), None);
        assert_eq!(date_kind("dd/mm/yyyy;0"), Some(DateKind::Date));
        assert_eq!(date_kind("0 \"days\""), None);
        assert_eq!(date_kind(r"0 \d\a\y"), None);
        assert_eq!(date_kind("0 _h *m"), None);
        assert_eq!(date_kind("[Red][<=100]0;[Blue]0"), None);
        assert_eq!(date_kind("[$-410]dd mmmm yyyy"), Some(DateKind::Date));
        assert_eq!(
            date_kind("[$-F800]dddd, mmmm dd, yyyy"),
            Some(DateKind::Date)
        );
        assert_eq!(date_kind("[$-409]d-mmm-yy;@"), Some(DateKind::Date));
        assert_eq!(
            date_kind("[Color10]yyyy \"at\" hh:mm"),
            Some(DateKind::DateTime)
        );
        assert_eq!(date_kind("\"d;m\";yyyy"), None);
        assert_eq!(date_kind("@"), None);
        assert_eq!(date_kind("dd/mm \"@\""), Some(DateKind::Date));
        assert_eq!(date_kind(""), None);
    }

    // Spec §5.1: elapsed times are Durations, alone or with other time parts;
    // with a date part they are DateTimes.
    #[test]
    fn elapsed_times_are_durations() {
        for format in [
            "[h]",
            "[m]",
            "[ss]",
            "[hh]:mm",
            "[mm]:ss.000",
            "[h]:mm AM/PM",
        ] {
            assert_eq!(date_kind(format), Some(DateKind::Duration), "{format}");
        }
        assert_eq!(date_kind("d [h]"), Some(DateKind::DateTime));
    }

    // Spec §5.1, ECMA-376 18.8.31: m is the minute right after an hour or
    // right before a second, otherwise the month.
    #[test]
    fn m_is_a_minute_next_to_hours_or_seconds() {
        assert_eq!(date_kind("m"), Some(DateKind::Date));
        assert_eq!(date_kind("mmmm"), Some(DateKind::Date));
        assert_eq!(date_kind("h \"h\" m \"min\""), Some(DateKind::Duration));
        assert_eq!(date_kind("m:ss"), Some(DateKind::Duration));
        assert_eq!(date_kind("[h] m"), Some(DateKind::Duration));
        assert_eq!(date_kind("m [s]"), Some(DateKind::Duration));
        assert_eq!(date_kind("hh d m"), Some(DateKind::DateTime));
        assert_eq!(date_kind("m hh"), Some(DateKind::DateTime));
        // Only `m` or `mm` is the minute: `mmm` and `mmmm` stay the month.
        assert_eq!(date_kind("h mmm"), Some(DateKind::DateTime));
        assert_eq!(date_kind("hh:mmmm"), Some(DateKind::DateTime));
        assert_eq!(date_kind("mmm:ss"), Some(DateKind::DateTime));
    }

    // Spec §5.1: on reading, the date codes ignore case, and what the ABNF
    // does not know counts as text.
    #[test]
    fn reading_tolerates_what_the_abnf_refuses() {
        assert_eq!(date_kind("DD/MM/YYYY"), Some(DateKind::Date));
        assert_eq!(date_kind("yyyy-mm-ddThh:mm:ss"), Some(DateKind::DateTime));
        assert_eq!(date_kind("HH:MM am/pm"), Some(DateKind::Duration));
        assert_eq!(date_kind("[DBNum1]yyyy"), Some(DateKind::Date));
        assert_eq!(date_kind("B2yyyy/mm/dd"), Some(DateKind::Date));
        assert_eq!(date_kind("[H]:MM"), Some(DateKind::Duration));
        assert_eq!(date_kind("dd \"never closed"), Some(DateKind::Date));
        assert_eq!(date_kind("AM/PM"), None);
        assert_eq!(date_kind("0.00 h"), None);
        assert_eq!(date_kind("# h"), None);
    }

    // Spec §5.1: a `[` never closed is a character and reading goes on;
    // spec §8: a format of the file of 1 MB is read in linear time.
    #[test]
    fn many_brackets_never_closed_are_read_in_linear_time() {
        let format = format!("{}yyyy", "[".repeat(1 << 20));
        assert_eq!(date_kind(&format), Some(DateKind::Date));
    }

    proptest::proptest! {
        // Spec §8: a Number Format comes from the file, so any text is
        // classified without a panic.
        #[test]
        fn date_kind_never_panics(
            format in r"\PC*",
            codes in r#"[ymdhsAMP/\[\]"\\.0#@;_*]{0,12}"#,
        ) {
            let _ = date_kind(&format);
            let _ = date_kind(&codes);
        }
    }

    // Spec §5.3.1, ECMA-376 18.8.30: the built-in formats with a string, as
    // the "All Languages" table lists them, except the ones Excel defines in
    // another way ([MS-OI29500] 2.1.712 a).
    #[test]
    fn built_in_identifiers_have_the_strings_of_the_table() {
        let table = [
            (0, "General"),
            (1, "0"),
            (2, "0.00"),
            (3, "#,##0"),
            (4, "#,##0.00"),
            (9, "0%"),
            (10, "0.00%"),
            (11, "0.00E+00"),
            (12, "# ?/?"),
            (13, "# ??/??"),
            (14, "m/d/yyyy"),
            (15, "d-mmm-yy"),
            (16, "d-mmm"),
            (17, "mmm-yy"),
            (18, "h:mm AM/PM"),
            (19, "h:mm:ss AM/PM"),
            (20, "h:mm"),
            (21, "h:mm:ss"),
            (22, "m/d/yyyy h:mm"),
            (37, "#,##0_);(#,##0)"),
            (38, "#,##0_);[Red](#,##0)"),
            (39, "#,##0.00_);(#,##0.00)"),
            (40, "#,##0.00_);[Red](#,##0.00)"),
            (45, "mm:ss"),
            (46, "[h]:mm:ss"),
            (47, "mm:ss.0"),
            (48, "##0.0E+0"),
            (49, "@"),
        ];
        for id in 0..=u16::MAX {
            let expected = table
                .iter()
                .find(|(i, _)| *i == id)
                .map_or("General", |(_, s)| *s);
            assert_eq!(built_in_format(id), expected, "{id}");
        }
    }

    // Spec §5.3.1: the East Asian identifiers without a string are dates;
    // 32 and 33 are times in every language, and the ones that are a time in
    // some languages and a date in others count as dates.
    #[test]
    fn east_asian_identifiers_are_dates_or_times() {
        for id in [32, 33] {
            assert_eq!(built_in_date_kind(id), Some(DateKind::Duration), "{id}");
        }
        for id in [27, 31, 34, 36, 50, 55, 58] {
            assert_eq!(built_in_date_kind(id), Some(DateKind::Date), "{id}");
        }
        // The identifiers with a string are classified by their string.
        for id in [0, 14, 22, 26, 37, 46, 49, 59, 164] {
            assert_eq!(built_in_date_kind(id), None, "{id}");
        }
    }
}
