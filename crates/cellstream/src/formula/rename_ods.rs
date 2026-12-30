//! The Sheets that the texts of an ods cite, under other names (spec §9.6):
//! OpenFormula, the cell addresses of ODF 1.4 Part 3 §18.3 and the links to a
//! place of the Workbook. The rest of a text stays as it is.

use std::ops::Range;

use super::emit;
use super::open_formula::{bracket_end, identifier_end, quoted_end, split_range};
use super::rename::Unreadable;

/// A text while its Sheets take the names that `now` gives.
struct Rewriter<'t, F> {
    text: &'t str,
    out: String,
    /// What is in `out` of the text.
    copied: usize,
    now: F,
}

/// The text of the Sheet `name` in a reference.
fn sheet_name(name: &str) -> String {
    let mut out = String::new();
    emit::ods_sheet(&mut out, name);
    out
}

/// The text of the Sheet `name` before a defined name of its own, always
/// between apostrophes (ODF 1.4 Part 4 §5.11).
fn owner_name(name: &str) -> String {
    format!("'{}'", name.replace('\'', "''"))
}

impl<'t, 'n, F: Fn(&str) -> Option<&'n str>> Rewriter<'t, F> {
    fn new(text: &'t str, now: F) -> Self {
        Self {
            text,
            out: String::new(),
            copied: 0,
            now,
        }
    }

    /// The text from `at` on.
    fn rest(&self, at: usize) -> &'t str {
        self.text.get(at..).unwrap_or_default()
    }

    /// Meets the Sheet `name`, which is written at `at`; `write` gives the
    /// text of another name.
    fn sheet(&mut self, at: Range<usize>, name: &str, write: fn(&str) -> String) {
        if let Some(new) = (self.now)(name).filter(|new| *new != name) {
            let kept = self.text.get(self.copied..at.start);
            self.out.push_str(kept.unwrap_or_default());
            self.out.push_str(&write(new));
            self.copied = at.end;
        }
    }

    /// The new text, if a Sheet has another name.
    fn finish(mut self) -> Option<String> {
        self.out.push_str(self.rest(self.copied));
        (self.copied > 0).then_some(self.out)
    }

    /// Meets the Sheets of the addresses in `within`, separated by spaces.
    fn addresses(&mut self, within: Range<usize>) -> Result<(), Unreadable> {
        let mut pos = within.start;
        // A Sheet can be here, and it is of another document.
        let (mut starts, mut external) = (true, false);
        while let Some(here) = self.text.get(pos..within.end)
            && let Some(c) = here.chars().next()
        {
            let quoted = c == '\'';
            if quoted || starts && !c.is_whitespace() && !matches!(c, '$' | '.' | ':') {
                let (len, name) = if quoted {
                    named(here)?
                } else {
                    let ends = |c: char| c.is_whitespace() || matches!(c, '.' | ':' | '\'' | '#');
                    let len = here.find(ends).unwrap_or(here.len());
                    (len, here.get(..len).unwrap_or_default().to_owned())
                };
                let after = here.get(len..).and_then(|rest| rest.chars().next());
                if after == Some('#') {
                    external = true;
                    pos += len + 1;
                    continue;
                }
                if starts && !external && after == Some('.') {
                    self.sheet(pos..pos + len, &name, sheet_name);
                }
                pos += len;
                starts = false;
                continue;
            }
            if c.is_whitespace() {
                (starts, external) = (true, false);
            } else {
                starts = c == ':' || starts && c == '$';
            }
            pos += c.len_utf8();
        }
        Ok(())
    }

    /// Meets the Sheets of the whole text, an OpenFormula expression, where
    /// `is_name` tells the defined names.
    fn formula(&mut self, is_name: impl Fn(&str) -> bool) -> Result<(), Unreadable> {
        let mut pos = 0;
        while let Some(c) = self.rest(pos).chars().next() {
            let here = self.rest(pos);
            pos += match c {
                '"' => quoted_end(here, '"').ok_or(Unreadable)?,
                '[' => {
                    let len = bracket_end(here).ok_or(Unreadable)?;
                    self.addresses(pos + 1..pos + len - 1)?;
                    len
                }
                '\'' => {
                    let (len, name) = named(here)?;
                    let after = self.rest(pos + len);
                    if let Some(place) = after.strip_prefix('#') {
                        len + 1 + name_length(place)?
                    } else if let Some(local) = after.strip_prefix('.') {
                        self.sheet(pos..pos + len, &name, owner_name);
                        len + 1 + name_length(local)?
                    } else {
                        len
                    }
                }
                '$' if here.starts_with("$$") => name_length(here)?,
                _ if c.is_alphanumeric() || c == '_' || c == '.' => {
                    let len = identifier_end(here);
                    let word = here.get(..len).unwrap_or_default();
                    // LibreOffice writes `Data.name` too.
                    if let Some((sheet, _)) = word.split_once('.')
                        && !c.is_numeric()
                        && !self.rest(pos + len).starts_with('(')
                        && !is_name(word)
                    {
                        self.sheet(pos..pos + sheet.len(), sheet, owner_name);
                    }
                    len
                }
                _ => c.len_utf8(),
            };
        }
        Ok(())
    }
}

/// The length of the name between apostrophes that `text` starts with, and the
/// name.
fn named(text: &str) -> Result<(usize, String), Unreadable> {
    let len = quoted_end(text, '\'').ok_or(Unreadable)?;
    let name = text.get(1..len - 1).unwrap_or_default();
    Ok((len, name.replace("''", "'")))
}

/// The length of the name that `text` starts with, with its `$` and the
/// Sheet that it is of: `$$'a.b'`, `'Sheet'.name`.
fn name_length(text: &str) -> Result<usize, Unreadable> {
    let mut len = 0;
    loop {
        let rest = text.get(len..).unwrap_or_default();
        len += match rest.chars().next() {
            Some('$') => 1,
            Some('\'') => quoted_end(rest, '\'').ok_or(Unreadable)?,
            _ => match identifier_end(rest) {
                0 => return Ok(len),
                word => word,
            },
        };
    }
}

/// `text`, an OpenFormula expression, also a condition of ODF, whose Sheets
/// have the names that `now` gives; `None` if it stays as it is. `is_name`
/// tells the defined names, which can look as one of a Sheet: `Data.x`.
pub(crate) fn rename_open_formula<'n>(
    text: &str,
    now: impl Fn(&str) -> Option<&'n str>,
    is_name: impl Fn(&str) -> bool,
) -> Result<Option<String>, Unreadable> {
    let mut rewriter = Rewriter::new(text, now);
    rewriter.formula(is_name)?;
    Ok(rewriter.finish())
}

/// The same for `text`, a list of cell addresses separated by spaces (ODF 1.4
/// Part 3 §18.3).
pub(crate) fn rename_addresses<'n>(
    text: &str,
    now: impl Fn(&str) -> Option<&'n str>,
) -> Result<Option<String>, Unreadable> {
    let mut rewriter = Rewriter::new(text, now);
    rewriter.addresses(0..text.len())?;
    Ok(rewriter.finish())
}

/// The same for `text`, a place that a link names: a Sheet, a defined name,
/// which hides a Sheet, or an address, also with the `!` of Excel and with a
/// Sheet without the apostrophes that it would want, as `LibreOffice` follows
/// them (#889 12.8m).
pub(crate) fn rename_ods_place<'n>(
    text: &str,
    now: impl Fn(&str) -> Option<&'n str>,
    is_name: impl Fn(&str) -> bool,
) -> Option<String> {
    if is_name(text) {
        return None;
    }
    let mut rewriter = Rewriter::new(text, now);
    rewriter.sheet(0..text.len(), text, str::to_owned);
    if rewriter.copied == 0 {
        let (first, last) = split_range(text)?;
        for (start, part) in [(0, Some(first)), (first.len() + 1, last)] {
            let part = part.unwrap_or_default();
            let sheet = part.strip_prefix('$').unwrap_or(part);
            let start = start + part.len() - sheet.len();
            let (len, name) = if sheet.starts_with('\'') {
                named(sheet).ok()?
            } else if let Some((name, _)) = sheet.rsplit_once(['.', '!']) {
                (name.len(), name.to_owned())
            } else {
                continue;
            };
            rewriter.sheet(start..start + len, &name, sheet_name);
        }
    }
    rewriter.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now(name: &str) -> Option<&'static str> {
        match name.to_lowercase().as_str() {
            "data" => Some("Dati 2027"),
            "it's" => Some("Its"),
            "one" => Some("Uno"),
            "v1.2" => Some("v2"),
            "1" => Some("x"),
            _ => None,
        }
    }

    fn is_name(name: &str) -> bool {
        matches!(name, "one.rate" | "total")
    }

    // ODF 1.4 Part 4 §5.8, §5.11, and what LibreOffice and Excel write.
    #[test]
    fn a_formula_cites_the_new_names() {
        for (text, expected) in [
            ("=[$data.B2]*2", "=[$'Dati 2027'.B2]*2"),
            (
                "=SUM([$DATA.B2:$one.B2])",
                "=SUM([$'Dati 2027'.B2:$Uno.B2])",
            ),
            ("=SUM(['it''s'.$A$2:.$A$5])", "=SUM([Its.$A$2:.$A$5])"),
            (
                "=[$'v1.2'.$A:.$A];[$one.$1:.$1]",
                "=[$v2.$A:.$A];[$Uno.$1:.$1]",
            ),
            ("=[$one.#REF!]", "=[$Uno.#REF!]"),
            ("=data.own+'one'.$$'a.b'", "='Dati 2027'.own+'Uno'.$$'a.b'"),
            ("=$'one'.own", "=$'Uno'.own"),
            ("=\"[data.A1]\"\"\"&[one.A1]", "=\"[data.A1]\"\"\"&[Uno.A1]"),
            (
                "is-true-formula([$one.A1]=\"\")",
                "is-true-formula([$Uno.A1]=\"\")",
            ),
        ] {
            let new = rename_open_formula(text, now, is_name).unwrap();
            assert_eq!(new.as_deref().unwrap_or(text), expected, "{text}");
        }
    }

    #[test]
    fn a_formula_that_cites_no_renamed_sheet_stays() {
        for text in [
            "",
            "=1.5+.5+1.2E3",
            "=[.A1:.B2]+[$two.A1]+[#REF!]",
            "=data+one.rate+$$one.rate+one.x(1)",
            "=INDIRECT(\"data.A1\")",
            "=['file:///C:/x%20y.ods'#$data.A1:.B2]",
            "=['file:///C:/x.ods'#data.A1:data.B2]",
            "='file:///C:/x.ods'#$$one.own+'file:///C:/x.ods'#'data'.own",
            "='data'",
        ] {
            assert_eq!(rename_open_formula(text, now, is_name), Ok(None), "{text}");
        }
    }

    #[test]
    fn what_does_not_close_is_unreadable() {
        for text in ["=\"data", "='data", "=[data.A1", "=['data.A1]", "=$$'a"] {
            let new = rename_open_formula(text, now, is_name);
            assert_eq!(new, Err(Unreadable), "{text}");
        }
        assert_eq!(rename_addresses("'data.A1", now), Err(Unreadable));
    }

    // ODF 1.4 Part 3 §18.3.
    #[test]
    fn addresses_have_the_new_names() {
        for (text, expected) in [
            ("data.A1", "'Dati 2027'.A1"),
            (
                "data.A2:data.A4 one.B1 $'v1.2'.$B$2:.$B$4",
                "'Dati 2027'.A2:'Dati 2027'.A4 Uno.B1 $v2.$B$2:.$B$4",
            ),
            ("two.A1:'it''s'.B1", "two.A1:Its.B1"),
            (
                "'file:///x'#data.A1:data.B2 one.A1",
                "'file:///x'#data.A1:data.B2 Uno.A1",
            ),
            (".A1 data A1", ".A1 data A1"),
            ("'one two'.A1", "'one two'.A1"),
        ] {
            let new = rename_addresses(text, now).unwrap();
            assert_eq!(new.as_deref().unwrap_or(text), expected, "{text}");
        }
    }

    // What LibreOffice 26.8 writes and follows.
    #[test]
    fn a_link_leads_to_the_new_name() {
        for (text, expected) in [
            ("data", "Dati 2027"),
            ("data.B2", "'Dati 2027'.B2"),
            ("data!B2", "'Dati 2027'!B2"),
            ("$'data'.B2:.C3", "$'Dati 2027'.B2:.C3"),
            ("one.A1:one.B2", "Uno.A1:Uno.B2"),
            ("v1.2", "v2"),
            ("v1.2.B2", "v2.B2"),
            ("one.rate", "one.rate"),
            ("total", "total"),
            ("it's 100%", "it's 100%"),
            ("two.B2", "two.B2"),
        ] {
            let new = rename_ods_place(text, now, is_name);
            assert_eq!(new.as_deref().unwrap_or(text), expected, "{text}");
        }
    }
}
