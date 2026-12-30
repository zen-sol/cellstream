//! The Sheets that the text of a Formula of an xlsx cites, under other names
//! (spec §9.6). The rest of the text stays as it is, also what the grammar of
//! [`parser`] refuses: a list of areas of a defined name, a structured
//! reference, another Workbook.

use super::ast::Sheets;
use super::{emit, needs_quotes, parser};

/// The error of a text with a `"`, a `'` or a `[` that does not close: what
/// it cites cannot be told.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unreadable;

/// The errors with a `!`, which is not that of a prefix.
const ERRORS: [&str; 5] = ["#REF!", "#DIV/0!", "#VALUE!", "#NUM!", "#NULL!"];

/// `text`, a Formula without `=`, with the Sheets it cites under the names
/// that `now` gives; `None` if it cites none of those. A text constant stays
/// as it is, and a Sheet of another Workbook too.
pub(crate) fn rename_sheets<'a>(
    text: &str,
    now: impl Fn(&str) -> Option<&'a str>,
) -> Result<Option<String>, Unreadable> {
    let mut out = String::new();
    // What is in `out` of the text, and where the reading is.
    let (mut copied, mut pos) = (0, 0);
    // The word here is a part of a reference, not a name of a Sheet.
    let mut inside = false;
    while let Some(c) = rest(text, pos).chars().next() {
        let start = pos;
        let here = rest(text, pos);
        let mut prefix = None;
        match c {
            '"' => pos += quoted(here, '"')?,
            '#' => pos += error_length(here).unwrap_or(1),
            '\'' => {
                let end = quoted(here, '\'')?;
                pos += end;
                if rest(text, pos).starts_with('!') {
                    pos += 1;
                    let name = here.get(1..end - 1).unwrap_or_default();
                    prefix = names(&name.replace("''", "'"));
                    inside = true;
                }
            }
            // This Workbook.
            '[' if here.starts_with("[0]")
                && let Some(len) = prefix_length(rest(here, 3)) =>
            {
                pos += 3 + len + 1;
                prefix = names(here.get(..3 + len).unwrap_or_default());
                inside = true;
            }
            '[' => {
                pos += bracketed(here)?;
                // The Sheet of another Workbook.
                if let Some(len) = prefix_length(rest(text, pos)) {
                    pos += len + 1;
                }
                inside = true;
            }
            _ if is_word(c) => {
                let len = word_length(here);
                pos += len;
                if !inside {
                    if let Some(len) = prefix_length(here) {
                        pos = start + len + 1;
                        prefix = names(here.get(..len).unwrap_or_default());
                    }
                    inside = true;
                }
            }
            // `$B` of `Data!$B$2`, or of `$B$2`.
            '$' => {
                pos += 1;
                inside = true;
            }
            _ => {
                pos += c.len_utf8();
                inside = false;
            }
        }
        let Some(old) = prefix else { continue };
        let first = now(&old.first);
        let last = old.last.as_deref().and_then(&now);
        if first.is_none() && last.is_none() {
            continue;
        }
        let first = first.unwrap_or(&old.first).to_owned();
        let last = last.map(str::to_owned).or(old.last);
        // As Excel: `B2:Data!B4` would read as the Sheets from B2 to Data.
        let after_colon = text.get(..start).is_some_and(|text| text.ends_with(':'));
        let quoted = after_colon || needs_quotes(&first, last.as_deref());
        out.push_str(text.get(copied..start).unwrap_or_default());
        let new = Sheets {
            workbook: old.workbook,
            first,
            last,
            quoted,
        };
        emit::sheets(&mut out, &new);
        copied = pos;
    }
    out.push_str(rest(text, copied));
    Ok((copied > 0 && out != text).then_some(out))
}

/// `text`, a place that a link names, with its Sheet under the name that
/// `now` gives, if it does: also one without the apostrophes that a Formula
/// would want (`Dati 2027!A1`).
pub(crate) fn rename_place<'a>(
    text: &str,
    now: impl Fn(&str) -> Option<&'a str>,
) -> Option<String> {
    let (sheet, place) = text.rsplit_once('!')?;
    let quoted = sheet.strip_prefix('\'').and_then(|s| s.strip_suffix('\''));
    let name = quoted.map_or_else(|| sheet.to_owned(), |name| name.replace("''", "'"));
    let first = now(&name)?.to_owned();
    let quoted = needs_quotes(&first, None);
    let sheets = Sheets {
        workbook: None,
        first,
        last: None,
        quoted,
    };
    let mut new = String::new();
    emit::sheets(&mut new, &sheets);
    new.push_str(place);
    (new != text).then_some(new)
}

fn rest(text: &str, from: usize) -> &str {
    text.get(from..).unwrap_or_default()
}

/// A character of a name without apostrophes, of a Sheet or not.
fn is_word(c: char) -> bool {
    parser::is_name_char(c)
}

fn word_length(text: &str) -> usize {
    text.find(|c| !is_word(c)).unwrap_or(text.len())
}

/// The length of the names of Sheets without apostrophes, one or two, that
/// `text` starts with, if a `!` comes after them.
fn prefix_length(text: &str) -> Option<usize> {
    let len = word_length(text);
    let after = rest(text, len);
    if len == 0 || after.starts_with('!') {
        return (len > 0).then_some(len);
    }
    let last = word_length(after.strip_prefix(':')?);
    // `A1:Data!B2` is a range of two references: Excel quotes a Sheet `A1`.
    let is_cell = text.get(..len).is_some_and(parser::is_cell_like);
    let len = len + 1 + last;
    (last > 0 && !is_cell && rest(text, len).starts_with('!')).then_some(len)
}

/// The Sheets of `prefix`, without apostrophes and `!`; `None` for another
/// Workbook.
fn names(prefix: &str) -> Option<Sheets> {
    let own = prefix.strip_prefix("[0]");
    let names = own.unwrap_or(prefix);
    if names.contains(['[', ']', '\\', '/']) {
        return None;
    }
    let (first, last) = match names.split_once(':') {
        Some((first, last)) => (first, Some(last.to_owned())),
        None => (names, None),
    };
    Some(Sheets {
        workbook: own.map(|_| 0),
        first: first.to_owned(),
        last,
        quoted: false,
    })
}

/// The length of the text between two `quote` that `text` starts with; two
/// of them together are one of the text.
fn quoted(text: &str, quote: char) -> Result<usize, Unreadable> {
    let mut at = 1;
    loop {
        at += rest(text, at).find(quote).ok_or(Unreadable)? + 1;
        if !rest(text, at).starts_with(quote) {
            return Ok(at);
        }
        at += 1;
    }
}

/// The length of the brackets that `text` starts with, those inside them
/// included; a `'` there makes of the next character one of the name
/// ([MS-XLSX] 2.2.2, `escape-column-character`).
fn bracketed(text: &str) -> Result<usize, Unreadable> {
    let mut depth = 0_usize;
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\'' => drop(chars.next()),
            '[' => depth += 1,
            ']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Ok(at + 1);
                }
            }
            _ => {}
        }
    }
    Err(Unreadable)
}

fn error_length(text: &str) -> Option<usize> {
    let is_it = |error: &&&str| {
        text.get(..error.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(error))
    };
    ERRORS.iter().find(is_it).map(|error| error.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now(name: &str) -> Option<&'static str> {
        match name.to_lowercase().as_str() {
            "data" => Some("Dati 2027"),
            "it's" => Some("Its"),
            "one" => Some("Uno"),
            _ => None,
        }
    }

    // The forms of the prefix ([MS-XLSX] 2.2.2) and, for `:`, what Excel wrote
    // in `rename-sheets-excel.xlsx`.
    #[test]
    fn only_the_sheets_of_this_workbook_take_the_new_name() {
        for (text, expected) in [
            ("data!A1", "'Dati 2027'!A1"),
            ("DATA!$A$1+'data'!B2", "'Dati 2027'!$A$1+'Dati 2027'!B2"),
            ("'it''s'!A1&'one'!A1", "Its!A1&Uno!A1"),
            ("SUM(one:Two!A1)", "SUM(Uno:Two!A1)"),
            ("SUM(Two:data!A1)", "SUM('Two:Dati 2027'!A1)"),
            ("SUM('one:it''s'!A1)", "SUM(Uno:Its!A1)"),
            ("SUM(data!B2:data!B4)", "SUM('Dati 2027'!B2:'Dati 2027'!B4)"),
            ("SUM(one!B2:one!B4)", "SUM(Uno!B2:'Uno'!B4)"),
            ("SUM(A1:one!B4)", "SUM(A1:'Uno'!B4)"),
            ("SUM($A$1:one!$B$4)", "SUM($A$1:'Uno'!$B$4)"),
            ("one!$A:$A,one!$1:$1", "Uno!$A:$A,Uno!$1:$1"),
            ("one!#REF!+one!name", "Uno!#REF!+Uno!name"),
            ("#REF!+one!A1", "#REF!+Uno!A1"),
            ("one!A1#", "Uno!A1#"),
            ("[0]one!A1+'[0]data'!A1", "[0]Uno!A1+'[0]Dati 2027'!A1"),
            ("T[[#All],['[one!]]+one!A1", "T[[#All],['[one!]]+Uno!A1"),
            (
                "one!A1&\"one!A1 \"\"\"&one!A1",
                "Uno!A1&\"one!A1 \"\"\"&Uno!A1",
            ),
        ] {
            assert_eq!(
                rename_sheets(text, now),
                Ok(Some(expected.into())),
                "{text}"
            );
        }
    }

    #[test]
    fn what_cites_no_renamed_sheet_stays() {
        for text in [
            "",
            "INDIRECT(\"data!A1\")",
            "[1]data!A1+[1]!name",
            "[1]one:data!A1",
            "'[1]data'!A1+'C:\\[Book.xlsx]data'!A1",
            "Data1!A1+mydata!A1",
            "data+one",
            "T[data]",
            "[0]!name",
        ] {
            assert_eq!(rename_sheets(text, now), Ok(None), "{text}");
        }
    }

    #[test]
    fn a_text_that_does_not_close_is_unreadable() {
        for text in ["\"one!A1", "'one!A1", "T[one!A1"] {
            assert_eq!(rename_sheets(text, now), Err(Unreadable), "{text}");
        }
    }

    #[test]
    fn a_place_can_lack_the_apostrophes() {
        let place = |text| rename_place(text, now);
        assert_eq!(place("data!A1").as_deref(), Some("'Dati 2027'!A1"));
        assert_eq!(place("it's!A1").as_deref(), Some("Its!A1"));
        assert_eq!(place("'it''s'!A1:B2").as_deref(), Some("Its!A1:B2"));
        assert_eq!(place("name"), None);
        assert_eq!(place("other!A1"), None);
    }
}
