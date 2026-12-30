//! The Sheets that the texts of an ods cite, under other names (spec §9.6):
//! OpenFormula, the cell addresses of ODF 1.4 Part 3 §18.3 and the links to a
//! place of the Workbook. The rest of a text stays as it is.

use std::ops::Range;

use super::emit;
use super::open_formula::{bracket_end, identifier_end, quoted_end, split_range};
use super::rename::Unreadable;
use crate::sheet_name::{Cited, Renames};

/// What a text is read with.
#[derive(Clone, Copy)]
pub(crate) struct Renamed<'r> {
    pub(crate) renames: &'r Renames,
    /// How many of them it knows.
    pub(crate) known: usize,
    /// The number of the Sheet that it is of, if that is known.
    pub(crate) sheet: Option<usize>,
}

/// A text while its Sheets take the names that they have now.
#[expect(
    clippy::struct_excessive_bools,
    reason = "what a text cites, one thing apart from the other"
)]
struct Rewriter<'t, 'r> {
    text: &'t str,
    out: String,
    /// What is in `out` of the text.
    copied: usize,
    of: Renamed<'r>,
    /// It cites a removed Sheet, or one that is there.
    gone: bool,
    others: bool,
    /// It uses a name that goes with a removed Sheet.
    gone_name: bool,
    /// The one that took the place of a removed Sheet will do.
    near: bool,
}

/// A Sheet where a text cites it.
struct Mention {
    at: Range<usize>,
    name: String,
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

impl<'t, 'r> Rewriter<'t, 'r> {
    fn new(text: &'t str, of: Renamed<'r>) -> Self {
        Self {
            text,
            out: String::new(),
            copied: 0,
            of,
            gone: false,
            others: false,
            gone_name: false,
            near: false,
        }
    }

    /// The text from `at` on.
    fn rest(&self, at: usize) -> &'t str {
        self.text.get(at..).unwrap_or_default()
    }

    /// Meets the Sheet `first`, or those from `first` to `last`; `write` gives
    /// the text of another name.
    fn sheets(&mut self, first: &Mention, last: Option<&Mention>, write: fn(&str) -> String) {
        let last_name = last.map(|last| last.name.as_str());
        let Renamed { renames, known, .. } = self.of;
        let near = || renames.near(&first.name, known).filter(|_| self.near);
        let (new, new_last) = match renames.cited(&first.name, last_name, known) {
            Cited::Gone if let Some(near) = near() => (near.to_owned(), None),
            Cited::Gone => {
                self.gone = true;
                return;
            }
            Cited::Same => {
                self.others = true;
                return;
            }
            Cited::New(new) => new,
        };
        self.others = true;
        self.put(first, &new, write);
        if let Some(last) = last {
            // One Sheet alone is at both ends, as LibreOffice writes it.
            self.put(last, new_last.as_ref().unwrap_or(&new), write);
        }
    }

    /// Writes the name `new` over `old`.
    fn put(&mut self, old: &Mention, new: &str, write: fn(&str) -> String) {
        if new != old.name {
            let kept = self.text.get(self.copied..old.at.start);
            self.out.push_str(kept.unwrap_or_default());
            self.out.push_str(&write(new));
            self.copied = old.at.end;
        }
    }

    /// Meets the defined name `text`, with its `$` and apostrophes, of the
    /// Sheet numbered `sheet`, if that is known.
    fn defined_name(&mut self, text: &str, sheet: Option<usize>) {
        let names = &self.of.renames.gone_names;
        if names.is_empty() {
            return;
        }
        let name = text.trim_start_matches('$');
        let quoted = Some(name).filter(|name| name.starts_with('\''));
        self.gone_name |= match quoted.and_then(|name| named(name).ok()) {
            Some((_, name)) => names.has(&name, sheet),
            None => names.has(name, sheet),
        };
    }

    /// Meets the name `local`, which the Sheet `owner` has for itself.
    fn local_name(&mut self, owner: &Mention, local: &str) {
        self.sheets(owner, None, owner_name);
        let sheet = self.of.renames.number(&owner.name, self.of.known);
        self.defined_name(local, sheet);
    }

    /// What becomes of the text.
    fn finish(mut self) -> Cited<String> {
        if self.gone || self.gone_name {
            return Cited::Gone;
        }
        if self.copied == 0 {
            return Cited::Same;
        }
        self.out.push_str(self.rest(self.copied));
        Cited::New(self.out)
    }

    /// Meets the Sheets of the addresses in `within`, separated by spaces.
    fn addresses(&mut self, within: Range<usize>) -> Result<(), Unreadable> {
        let mut pos = within.start;
        // A Sheet can be here, and it is of another document.
        let (mut starts, mut external) = (true, false);
        // The Sheet of the open address, and whether its `:` is met.
        let (mut first, mut in_range) = (None::<Mention>, false);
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
                    let at = pos..pos + len;
                    let mention = Mention { at, name };
                    if let Some(first) = first.take_if(|_| in_range) {
                        self.sheets(&first, Some(&mention), sheet_name);
                    } else {
                        first = Some(mention);
                    }
                }
                pos += len;
                starts = false;
                continue;
            }
            if c.is_whitespace() {
                if let Some(first) = first.take() {
                    self.sheets(&first, None, sheet_name);
                }
                (starts, external, in_range) = (true, false, false);
            } else {
                // The Sheet that the text is of.
                self.others |= c == '.' && starts && !in_range && !external;
                in_range |= c == ':';
                starts = c == ':' || starts && c == '$';
            }
            pos += c.len_utf8();
        }
        if let Some(first) = first {
            self.sheets(&first, None, sheet_name);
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
                        let at = pos..pos + len;
                        let local_len = name_length(local)?;
                        let local = local.get(..local_len).unwrap_or_default();
                        self.local_name(&Mention { at, name }, local);
                        len + 1 + local_len
                    } else {
                        len
                    }
                }
                '$' if here.starts_with("$$") => {
                    let len = name_length(here)?;
                    self.defined_name(here.get(..len).unwrap_or_default(), self.of.sheet);
                    len
                }
                _ if c.is_alphanumeric() || c == '_' || c == '.' => {
                    let len = identifier_end(here);
                    let word = here.get(..len).unwrap_or_default();
                    if !c.is_numeric() && !self.rest(pos + len).starts_with('(') {
                        self.defined_name(word, self.of.sheet);
                        // LibreOffice writes `Data.name` too.
                        if let Some((sheet, local)) = word.split_once('.')
                            && !is_name(word)
                        {
                            let at = pos..pos + sheet.len();
                            let name = sheet.to_owned();
                            self.local_name(&Mention { at, name }, local);
                        }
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

/// `text`, an OpenFormula expression, also a condition of ODF, with the Sheets
/// it cites as they are now. `is_name` tells the defined names, which can look
/// as one of a Sheet: `Data.x`.
pub(crate) fn rename_open_formula(
    text: &str,
    of: Renamed<'_>,
    is_name: impl Fn(&str) -> bool,
) -> Result<Cited<String>, Unreadable> {
    let mut rewriter = Rewriter::new(text, of);
    rewriter.formula(is_name)?;
    Ok(rewriter.finish())
}

/// The same for `text`, a list of cell addresses separated by spaces (ODF 1.4
/// Part 3 §18.3).
pub(crate) fn rename_addresses(text: &str, of: Renamed<'_>) -> Result<Cited<String>, Unreadable> {
    let mut rewriter = Rewriter::new(text, of);
    rewriter.addresses(0..text.len())?;
    Ok(rewriter.finish())
}

/// The same for `text`, the address that the relative ones of an expression
/// start from: that of a removed Sheet goes to the one in its place, as in
/// `LibreOffice` (`remove-sheets/after.ods`).
pub(crate) fn rename_base_address(
    text: &str,
    of: Renamed<'_>,
) -> Result<Cited<String>, Unreadable> {
    let mut rewriter = Rewriter::new(text, of);
    rewriter.near = true;
    rewriter.addresses(0..text.len())?;
    Ok(rewriter.finish())
}

/// Whether `text`, an OpenFormula expression, cites Sheets that are all
/// removed; `is_name` as in [`rename_open_formula`].
pub(crate) fn formula_cites_only_gone(
    text: &str,
    of: Renamed<'_>,
    is_name: impl Fn(&str) -> bool,
) -> Result<bool, Unreadable> {
    let mut rewriter = Rewriter::new(text, of);
    rewriter.formula(is_name)?;
    Ok(rewriter.gone && !rewriter.others)
}

/// The same for `text`, a list of cell addresses.
pub(crate) fn addresses_cite_only_gone(text: &str, of: Renamed<'_>) -> Result<bool, Unreadable> {
    let mut rewriter = Rewriter::new(text, of);
    rewriter.addresses(0..text.len())?;
    Ok(rewriter.gone && !rewriter.others)
}

/// `text`, a place that a link names, with the new name of its Sheet: a Sheet,
/// a defined name, which hides a Sheet, or an address, also with the `!` of
/// Excel and with a Sheet without the apostrophes that it would want, as
/// `LibreOffice` follows them (#889 12.8m). `None` if it stays, as one to a
/// removed Sheet, which leads nowhere.
pub(crate) fn rename_ods_place(
    text: &str,
    renames: &Renames,
    is_name: impl Fn(&str) -> bool,
) -> Option<String> {
    if is_name(text) {
        return None;
    }
    let of = Renamed {
        renames,
        known: 0,
        sheet: None,
    };
    let mut rewriter = Rewriter::new(text, of);
    let mut rename = |at: Range<usize>, name: &str, write| {
        if let Some(new) = renames.new_name(name) {
            let name = name.to_owned();
            rewriter.put(&Mention { at, name }, new, write);
        }
    };
    rename(0..text.len(), text, str::to_owned);
    if renames.new_name(text).is_none() {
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
            rename(start..start + len, &name, sheet_name);
        }
    }
    match rewriter.finish() {
        Cited::New(new) => Some(new),
        Cited::Same | Cited::Gone => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn renames() -> Renames {
        let mut renames = Renames::default();
        for (old, new) in [
            ("data", "Dati 2027"),
            ("it's", "Its"),
            ("one", "Uno"),
            ("v1.2", "v2"),
            ("1", "x"),
        ] {
            renames.push(old, new);
        }
        renames
    }

    /// A text of the file, of the Sheet numbered `sheet`.
    fn of(renames: &Renames, sheet: Option<usize>) -> Renamed<'_> {
        Renamed {
            renames,
            known: 0,
            sheet,
        }
    }

    fn rename(text: &str) -> Result<Cited<String>, Unreadable> {
        rename_open_formula(text, of(&renames(), None), is_name)
    }

    fn new(text: &str) -> Cited<String> {
        Cited::New(text.to_owned())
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
            assert_eq!(rename(text), Ok(new(expected)), "{text}");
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
            assert_eq!(rename(text), Ok(Cited::Same), "{text}");
        }
    }

    #[test]
    fn what_does_not_close_is_unreadable() {
        for text in ["=\"data", "='data", "=[data.A1", "=['data.A1]", "=$$'a"] {
            assert_eq!(rename(text), Err(Unreadable), "{text}");
        }
        let addresses = rename_addresses("'data.A1", of(&renames(), None));
        assert_eq!(addresses, Err(Unreadable));
    }

    /// `data` renamed, `gone` removed from between `one` and `two`, with the
    /// name `total`.
    fn removed() -> Renames {
        let mut renames = Renames::default();
        renames.push("data", "Dati 2027");
        renames.remove("gone", 2);
        renames.sheets = [(0, "Dati 2027"), (1, "one"), (3, "two")]
            .map(|(number, name)| (number, name.to_owned()))
            .into();
        renames.gone_names.push("total", None, true);
        renames.gone_names.push("total", Some(3), false);
        renames
    }

    // Spec §9.6, "Togliere uno Sheet"; a range as in `remove-sheets/after.ods`.
    #[test]
    fn a_removed_sheet_is_cited_or_shortens_a_range() {
        let renames = removed();
        let cited = |text| rename_open_formula(text, of(&renames, Some(1)), |_| false);
        for text in [
            "=[$gone.A1]",
            "=[.A1]+[Gone.A1]",
            "=SUM([$gone.A1:.A4])",
            "=SUM([$gone.A1:$gone.A4])",
            "=$$'total'+1",
            "=SUM(Total)",
            "='one'.total",
            "=gone.own",
            "=$'gone'.own",
        ] {
            assert_eq!(cited(text), Ok(Cited::Gone), "{text}");
        }
        for (text, expected) in [
            ("=SUM([$one.A1:$gone.A2])", "=SUM([$one.A1:$one.A2])"),
            ("=SUM([$gone.A1:$two.A1])", "=SUM([$two.A1:$two.A1])"),
            (
                "=SUM([$data.A1:$gone.A1])",
                "=SUM([$'Dati 2027'.A1:$one.A1])",
            ),
        ] {
            assert_eq!(cited(text), Ok(new(expected)), "{text}");
        }
        for text in [
            "=[$one.A1:$two.A1]",
            "=\"gone.A1\"",
            "=['file:///x.ods'#$gone.A1]",
            "='two'.total",
            "=total(1)",
            "=gone",
            "=subtotal",
        ] {
            assert_eq!(cited(text), Ok(Cited::Same), "{text}");
        }
        // Where another name hides it.
        let of_two = rename_open_formula("=total", of(&renames, Some(3)), |_| false);
        assert_eq!(of_two, Ok(Cited::Same));

        let addresses = |text| rename_addresses(text, of(&renames, None));
        assert_eq!(addresses("one.A1:one.A2 gone.A1"), Ok(Cited::Gone));
        assert_eq!(addresses("$gone.$A$1:.$B$2"), Ok(Cited::Gone));
        assert_eq!(addresses("$one.A1:$gone.A1"), Ok(new("$one.A1:$one.A1")));
        let base = |text| rename_base_address(text, of(&renames, None));
        assert_eq!(base("$gone.$A$1"), Ok(new("$two.$A$1")));
        assert_eq!(base("one.A1"), Ok(Cited::Same));
    }

    #[test]
    fn a_text_can_cite_only_removed_sheets() {
        let renames = removed();
        let of = of(&renames, None);
        for (text, only) in [
            ("[$gone.A1]+[$gone.B1]", true),
            ("[$gone.A1]+[$one.B1]", false),
            ("[$gone.A1]+[.B1]", false),
            ("SUM([$one.A1:$gone.A1])", false),
            ("total", false),
            ("1", false),
        ] {
            let found = formula_cites_only_gone(text, of, |_| false);
            assert_eq!(found, Ok(only), "{text}");
        }
        for (text, only) in [
            ("$gone.$A$1:.$B$2", true),
            ("gone.A1:gone.B2 one.A1", false),
            ("#REF!", false),
        ] {
            assert_eq!(addresses_cite_only_gone(text, of), Ok(only), "{text}");
        }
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
            let expected = if text == expected {
                Cited::Same
            } else {
                new(expected)
            };
            let found = rename_addresses(text, of(&renames(), None));
            assert_eq!(found, Ok(expected), "{text}");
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
            let new = rename_ods_place(text, &renames(), is_name);
            assert_eq!(new.as_deref().unwrap_or(text), expected, "{text}");
        }
    }
}
