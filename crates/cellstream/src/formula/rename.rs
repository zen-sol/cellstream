//! The Sheets that the text of a Formula of an xlsx cites, under other names,
//! and its references once rows and columns move (spec §9.6). The rest of the
//! text stays as it is, also what the grammar of [`parser`] refuses: a list of
//! areas of a defined name, a structured reference, another Workbook.

use std::ops::Range;

use super::ast::{Area, Sheets};
use super::{emit, needs_quotes, parser};
use crate::sheet_name::{Cited, Renames};

/// The error of a text with a `"`, a `'` or a `[` that does not close: what
/// it cites cannot be told.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unreadable;

/// Why the references of a text cannot move.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stuck {
    Unreadable,
    /// The same Cells of many Sheets, or of a Sheet that is not known, do not
    /// all go to the same place.
    Apart,
}

impl From<Unreadable> for Stuck {
    fn from(_: Unreadable) -> Self {
        Self::Unreadable
    }
}

/// What has a text, which says how its references move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holder {
    Formula,
    /// A defined name: its relative references start from the Cell that uses
    /// it.
    Name,
    /// The print area or titles, a list which loses the areas that are deleted.
    Print,
}

impl Holder {
    /// That of the defined name `name` ([ECMA-376-1] §18.2.5).
    pub(crate) fn of_name(name: &str) -> Self {
        let print = ["_xlnm.Print_Area", "_xlnm.Print_Titles"];
        if print.iter().any(|print| name.eq_ignore_ascii_case(print)) {
            Self::Print
        } else {
            Self::Name
        }
    }
}

/// When and where a text was given.
#[derive(Clone, Copy)]
pub(crate) struct Given<'r> {
    /// All that happened to the Sheets.
    pub(crate) renames: &'r Renames,
    /// How many of the new names it knows, and how many insertions and
    /// deletions.
    pub(crate) names: usize,
    pub(crate) moves: usize,
    /// The number of the Sheet that it is of, if that is known.
    pub(crate) sheet: Option<usize>,
    pub(crate) holder: Holder,
}

impl Given<'_> {
    /// Whether rows or columns were inserted or deleted after it.
    pub(crate) fn is_moved(&self) -> bool {
        self.moves < self.renames.moves.len()
    }

    /// The numbers of the Sheets, of those left, where a reference after
    /// `owner` is.
    pub(super) fn sheets(&self, owner: &Owner) -> Vec<usize> {
        match (owner, self.sheet) {
            (Owner::Own, Some(sheet)) => vec![sheet],
            (Owner::Own | Owner::Active, _) => {
                let sheets = self.renames.sheets.iter();
                sheets.map(|(number, _)| *number).collect()
            }
            (Owner::Sheets(sheets), _) => {
                let last = sheets.last.as_deref();
                self.renames.numbers(&sheets.first, last, self.names)
            }
            (Owner::Workbook | Owner::None, _) => Vec::new(),
        }
    }

    /// Where `area` after `owner` is now, `None` if nothing of it is left.
    fn area(&self, area: Area, owner: &Owner) -> Result<Option<Area>, Stuck> {
        let in_name = self.holder != Holder::Formula;
        let sheets = self.sheets(owner).into_iter();
        let moves = &self.renames.moves;
        let mut places = sheets.map(|sheet| moves.area(area, (self.moves, sheet), in_name));
        let Some(first) = places.next() else {
            return Ok(Some(area));
        };
        if places.all(|place| place == first) {
            Ok(first)
        } else {
            Err(Stuck::Apart)
        }
    }
}

/// The errors with a `!`, which is not that of a prefix.
const ERRORS: [&str; 5] = ["#REF!", "#DIV/0!", "#VALUE!", "#NUM!", "#NULL!"];

/// What a Formula cites of this Workbook.
enum Token<'a> {
    /// The Sheets before the `!` that ends at the end of the range.
    Sheets(Range<usize>, Sheets),
    /// A word that can be a defined name or a table, and the place it is
    /// looked for in.
    Name(&'a str, Owner),
    /// What a structured reference has in its brackets, the name of its table,
    /// if it has one, and the place that is looked for in.
    Columns(Option<&'a str>, Owner, &'a str),
    /// Cells, without the prefix, and where they are.
    Area(Range<usize>, Area, Owner),
}

/// Where the name or the Cells after a prefix are looked for.
#[derive(Clone)]
pub(super) enum Owner {
    /// There is no prefix: the Sheet of the Formula, then the Workbook.
    Own,
    /// `!`: the active Sheet.
    Active,
    /// `[0]!`.
    Workbook,
    Sheets(Sheets),
    /// It is not of this Workbook.
    None,
}

/// `text`, a Formula without `=`, with the Sheets it cites as `renames` has
/// them now, for one that knows the first `known` of them. A text constant
/// stays as it is, and a Sheet of another Workbook too.
pub(crate) fn rename_sheets(
    text: &str,
    renames: &Renames,
    known: usize,
) -> Result<Cited<String>, Unreadable> {
    let mut out = String::new();
    // What is in `out` of the text.
    let mut copied = 0;
    let mut gone = false;
    walk(text, |token| {
        let Token::Sheets(at, old) = token else {
            return;
        };
        let (first, last) = match renames.cited(&old.first, old.last.as_deref(), known) {
            Cited::Same => return,
            Cited::New(new) => new,
            Cited::Gone => {
                gone = true;
                return;
            }
        };
        // As Excel: `B2:Data!B4` would read as the Sheets from B2 to Data.
        let after_colon = text.get(..at.start).is_some_and(|text| text.ends_with(':'));
        let quoted = after_colon || needs_quotes(&first, last.as_deref());
        out.push_str(text.get(copied..at.start).unwrap_or_default());
        let new = Sheets {
            workbook: old.workbook,
            first,
            last,
            quoted,
        };
        emit::sheets(&mut out, &new);
        copied = at.end;
    })?;
    if gone {
        return Ok(Cited::Gone);
    }
    out.push_str(rest(text, copied));
    Ok(if copied > 0 && out != text {
        Cited::New(out)
    } else {
        Cited::Same
    })
}

/// `text`, a Formula without `=`, with its references where the insertions and
/// the deletions after it, as `given` says, put them. Its Sheets keep their
/// names.
pub(crate) fn follow_moves(text: &str, given: &Given<'_>) -> Result<Cited<String>, Stuck> {
    if given.holder == Holder::Print {
        return move_list(text, given);
    }
    replace_areas(text, false, |area, owner| given.area(area, owner))
}

/// `text`, a Formula without `=`, with what `new` gives for each of its
/// references and where they are, or `Gone` if one is `None`. One that does not
/// change stays as it is written, unless `anew`.
pub(super) fn replace_areas(
    text: &str,
    anew: bool,
    mut new: impl FnMut(Area, &Owner) -> Result<Option<Area>, Stuck>,
) -> Result<Cited<String>, Stuck> {
    let (mut out, mut copied) = (String::new(), 0);
    let (mut gone, mut stuck) = (false, None);
    walk(text, |token| {
        let Token::Area(at, area, owner) = token else {
            return;
        };
        match new(area, &owner) {
            Ok(Some(new)) if new == area && !anew => {}
            Ok(Some(new)) => {
                out.push_str(text.get(copied..at.start).unwrap_or_default());
                emit::area(&mut out, new);
                copied = at.end;
            }
            Ok(None) => gone = true,
            Err(why) => stuck = Some(why),
        }
    })?;
    if gone {
        return Ok(Cited::Gone);
    }
    if let Some(why) = stuck {
        return Err(why);
    }
    if copied == 0 {
        return Ok(Cited::Same);
    }
    out.push_str(rest(text, copied));
    Ok(Cited::New(out))
}

/// The same for `text`, the areas to print, separated by commas: those that are
/// deleted leave the list, unless they are all.
fn move_list(text: &str, given: &Given<'_>) -> Result<Cited<String>, Stuck> {
    let given = Given {
        holder: Holder::Name,
        ..*given
    };
    let mut quoted = false;
    let areas = text.split(|c| {
        quoted ^= c == '\'';
        c == ',' && !quoted
    });
    let (mut left, mut changes) = (Vec::new(), false);
    for area in areas {
        let new = follow_moves(area, &given)?;
        changes |= new != Cited::Same;
        match new {
            Cited::Same => left.push(area.to_owned()),
            Cited::New(new) => left.push(new),
            Cited::Gone => {}
        }
    }
    Ok(match (changes, left.is_empty()) {
        (false, _) => Cited::Same,
        (true, false) => Cited::New(left.join(",")),
        (true, true) => Cited::Gone,
    })
}

/// Whether `text`, a Formula without `=`, cites a Sheet whose Cells moved after
/// it was `given`.
pub(crate) fn cites_moved(text: &str, given: &Given<'_>) -> Result<bool, Unreadable> {
    let mut found = false;
    walk(text, |token| {
        if let Token::Area(_, _, owner) = token {
            let mut sheets = given.sheets(&owner).into_iter();
            found |= sheets.any(|sheet| given.renames.moves.any(given.moves, sheet));
        }
    })?;
    Ok(found)
}

/// Whether what `text`, a Formula of the file without `=`, cites of its Sheets
/// is there, and all goes: the Sheets are removed, or the Cells deleted.
pub(crate) fn cites_only_gone(text: &str, given: &Given<'_>) -> Result<bool, Unreadable> {
    let (mut cited, mut gone) = (0_usize, 0_usize);
    walk(text, |token| match token {
        Token::Sheets(_, sheets) => {
            cited += 1;
            let sheets = given
                .renames
                .cited(&sheets.first, sheets.last.as_deref(), given.names);
            gone += usize::from(sheets == Cited::Gone);
        }
        Token::Area(_, area, owner) if given.is_moved() => {
            // Its Sheets are counted before it.
            cited += usize::from(!matches!(owner, Owner::Sheets(_)));
            gone += usize::from(given.area(area, &owner) == Ok(None));
        }
        Token::Area(..) | Token::Name(..) | Token::Columns(..) => {}
    })?;
    Ok(gone > 0 && gone == cited)
}

/// Whether `text`, a Formula without `=` that knows the first `known` of
/// `renames`, uses a defined name, a table or a column of a table that goes
/// with a removed Sheet or deleted Cells. It is of the Sheet numbered `sheet`,
/// if that is known.
pub(crate) fn uses_gone_name(
    text: &str,
    renames: &Renames,
    known: usize,
    sheet: Option<usize>,
) -> Result<bool, Unreadable> {
    let names = &renames.gone_names;
    if names.is_empty() {
        return Ok(false);
    }
    let mut found = false;
    walk(text, |token| match token {
        Token::Name(name, owner) => {
            found |= match owner {
                Owner::Own | Owner::Active => names.has(name, sheet),
                Owner::Workbook => names.has(name, None),
                Owner::Sheets(Sheets { first, last, .. }) => {
                    last.is_none() && names.has(name, renames.number(&first, known))
                }
                Owner::None => false,
            };
        }
        Token::Columns(table, owner, columns) if !matches!(owner, Owner::None) => {
            let mut columns = cited_columns(columns).into_iter();
            found |= columns.any(|column| names.has_column(table, sheet, &column));
        }
        Token::Columns(..) | Token::Sheets(..) | Token::Area(..) => {}
    })?;
    Ok(found)
}

/// The names of the columns in `text`, what a structured reference has in its
/// brackets ([MS-XLSX] 2.2.2, `intra-table-reference`): of a range, the first
/// and the last one. A name that starts with `@`, which the file does not use
/// for this row, is given without it too.
fn cited_columns(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut add = |name: &str| {
        // `#Headers`; a `#` of a name has a `'` before.
        if name.is_empty() || name.starts_with('#') {
            return;
        }
        let mut chars = name.chars();
        let plain = std::iter::from_fn(|| match chars.next()? {
            '\'' => chars.next(),
            c => Some(c),
        });
        names.push(plain.collect());
    };
    let text = text.trim_matches(' ');
    let of_row = text.strip_prefix('@').map(|text| text.trim_matches(' '));
    let list = of_row.unwrap_or(text);
    if !list.starts_with('[') {
        add(text);
        add(of_row.unwrap_or_default());
        return names;
    }
    let mut at = 0;
    while let Some(start) = rest(list, at).find('[') {
        let Ok(length) = bracketed(rest(list, at + start)) else {
            break;
        };
        at += start + length;
        add(list.get(at + 1 - length..at - 1).unwrap_or_default());
    }
    names
}

/// Gives `visit` what `text`, a Formula without `=`, cites, in order.
fn walk<'a>(text: &'a str, mut visit: impl FnMut(Token<'a>)) -> Result<(), Unreadable> {
    let mut pos = 0;
    // The word here is a part of a reference, not a name of a Sheet.
    let mut inside = false;
    // What the word here is the name of, if it is one.
    let mut owner = Owner::Own;
    // The word that ends here, which names the table of the brackets after it.
    let mut word = None;
    while let Some(c) = rest(text, pos).chars().next() {
        let table = word.take();
        let start = pos;
        let here = rest(text, pos);
        let mut prefix = None;
        if (c == '$' || is_word(c))
            && (inside || prefix_length(here).is_none())
            && let Some((area, len)) = area(here)
        {
            pos += len;
            let owner = std::mem::replace(&mut owner, Owner::None);
            visit(Token::Area(start..pos, area, owner));
            inside = true;
            continue;
        }
        match c {
            '"' => pos += quoted(here, '"')?,
            '#' => {
                pos += error_length(here).unwrap_or(1);
                // `#REF!A1`, a Cell of a Sheet that is not there any more.
                (inside, owner) = (true, Owner::None);
            }
            '\'' => {
                let end = quoted(here, '\'')?;
                pos += end;
                if rest(text, pos).starts_with('!') {
                    pos += 1;
                    let name = here.get(1..end - 1).unwrap_or_default();
                    prefix = names(&name.replace("''", "'"));
                    (inside, owner) = (true, Owner::None);
                }
            }
            // This Workbook.
            '[' if here.starts_with("[0]")
                && let Some(len) = prefix_length(rest(here, 3)) =>
            {
                pos += 3 + len + 1;
                prefix = names(here.get(..3 + len).unwrap_or_default());
                (inside, owner) = (true, Owner::None);
            }
            '[' => {
                let length = bracketed(here)?;
                pos += length;
                let alone = !inside && matches!(owner, Owner::Own);
                owner = Owner::None;
                // The Sheet of another Workbook, or a name of a Workbook.
                if let Some(len) = prefix_length(rest(text, pos)) {
                    pos += len + 1;
                } else if rest(text, pos).starts_with('!') {
                    pos += 1;
                    if here.starts_with("[0]") {
                        owner = Owner::Workbook;
                    }
                } else if table.is_some() || alone {
                    let (table, of) = table.unzip();
                    let columns = here.get(1..length - 1).unwrap_or_default();
                    visit(Token::Columns(table, of.unwrap_or(Owner::Own), columns));
                }
                inside = true;
            }
            _ if is_word(c) => {
                let len = word_length(here);
                pos += len;
                if !inside && let Some(len) = prefix_length(here) {
                    pos = start + len + 1;
                    prefix = names(here.get(..len).unwrap_or_default());
                    owner = Owner::None;
                } else {
                    let name = here.get(..len).unwrap_or_default();
                    let of = std::mem::replace(&mut owner, Owner::None);
                    if rest(text, pos).starts_with('[') {
                        word = Some((name, of.clone()));
                    }
                    visit(Token::Name(name, of));
                }
                inside = true;
            }
            // `$B` of `Data!$B$2`, or of `$B$2`.
            '$' => {
                pos += 1;
                (inside, owner) = (true, Owner::None);
            }
            '!' => {
                pos += 1;
                (inside, owner) = (false, Owner::Active);
            }
            _ => {
                pos += c.len_utf8();
                (inside, owner) = (false, Owner::Own);
            }
        }
        if let Some(sheets) = prefix {
            owner = Owner::Sheets(sheets.clone());
            visit(Token::Sheets(start..pos, sheets));
        }
    }
    Ok(())
}

/// The Sheet of `text`, a place that a link names, and what comes after its
/// `!`; `None` without one.
pub(crate) fn split_place(text: &str) -> Option<(String, &str)> {
    let (sheet, place) = text.rsplit_once('!')?;
    let quoted = sheet.strip_prefix('\'').and_then(|s| s.strip_suffix('\''));
    let name = quoted.map_or_else(|| sheet.to_owned(), |name| name.replace("''", "'"));
    Some((name, place))
}

/// `text`, a place that a link names, with its Sheet under the name that
/// `now` gives, if it does: also one without the apostrophes that a Formula
/// would want (`Dati 2027!A1`).
pub(crate) fn rename_place<'a>(
    text: &str,
    now: impl Fn(&str) -> Option<&'a str>,
) -> Option<String> {
    let (name, place) = split_place(text)?;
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

/// `text`, a place that a link names, where the insertions and the deletions
/// after it, as `given` says, put its Cells; `None` if it stays as it is: also
/// one whose Cells are deleted, a defined name and what is not a place. Its
/// Sheet keeps its name, and can lack the apostrophes.
pub(crate) fn move_place(text: &str, given: &Given<'_>) -> Result<Option<String>, Stuck> {
    let of_sheet = split_place(text).and_then(|(name, place)| {
        let numbers = given.renames.numbers(&name, None, given.names);
        Some((place, Some(*numbers.first()?)))
    });
    // `A5`, or `data!A5:data!B6`.
    let (place, sheet) = of_sheet.unwrap_or((text, given.sheet));
    let moves = sheet.is_none_or(|sheet| given.renames.moves.any(given.moves, sheet));
    // Excel goes to `data!R5C1` too (`generation-log-move-links.json`).
    if moves && place.trim().split(':').any(parser::is_only_r1c1) {
        return Err(Stuck::Unreadable);
    }
    let prefix = text.strip_suffix(place).unwrap_or_default();
    match follow_moves(place, &Given { sheet, ..*given }) {
        Ok(Cited::New(new)) => Ok(Some(format!("{prefix}{new}"))),
        Ok(Cited::Same | Cited::Gone) | Err(Stuck::Unreadable) => Ok(None),
        Err(Stuck::Apart) => Err(Stuck::Apart),
    }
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

/// The Cells that `text` starts with, and their length: not the name of a
/// Sheet or of a function, such as `LOG10(`.
fn area(text: &str) -> Option<(Area, usize)> {
    let area = |text| {
        let is_other = |at: usize| rest(text, at).starts_with(['!', '(']);
        parser::area(text).filter(|(_, len)| !is_other(*len))
    };
    // `A1` of `A1:LOG10(B1)`.
    area(text).or_else(|| area(text.split_once(':')?.0))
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
    use crate::grid::GRID;
    use crate::moves::{Line, Move};

    fn renames() -> Renames {
        let mut renames = Renames::default();
        renames.push("data", "Dati 2027");
        renames.push("it's", "Its");
        renames.push("one", "Uno");
        renames
    }

    fn rename(text: &str) -> Result<Cited<String>, Unreadable> {
        rename_sheets(text, &renames(), 0)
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
            assert_eq!(rename(text), Ok(Cited::New(expected.into())), "{text}");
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
            assert_eq!(rename(text), Ok(Cited::Same), "{text}");
        }
    }

    #[test]
    fn a_text_that_does_not_close_is_unreadable() {
        for text in ["\"one!A1", "'one!A1", "T[one!A1"] {
            assert_eq!(rename(text), Err(Unreadable), "{text}");
        }
    }

    /// `data` renamed, `gone` removed from between `one` and `two`, with the
    /// name `total` and the table `T`.
    fn removed() -> Renames {
        let mut renames = Renames::default();
        renames.push("data", "Dati 2027");
        renames.remove("gone", 2);
        renames.sheets = vec![
            (0, "Dati 2027".into()),
            (1, "one".into()),
            (3, "two".into()),
        ];
        renames.gone_names.push("total", None, true);
        renames.gone_names.push("total", Some(3), false);
        renames.gone_names.push("T", None, true);
        renames
    }

    // Spec §9.6, "Togliere uno Sheet".
    #[test]
    fn a_removed_sheet_is_cited_or_shortens_a_range() {
        let renames = removed();
        let cited = |text| rename_sheets(text, &renames, 0);
        for text in ["gone!A1", "data!A1+'Gone'!A1", "gone:gone!A1", "[0]gone!A1"] {
            assert_eq!(cited(text), Ok(Cited::Gone), "{text}");
        }
        for (text, new) in [
            ("SUM(one:gone!A1)", "SUM(one!A1)"),
            ("SUM(gone:two!A1)", "SUM(two!A1)"),
            ("SUM(data:gone!A1)", "SUM('Dati 2027:one'!A1)"),
        ] {
            assert_eq!(cited(text), Ok(Cited::New(new.into())), "{text}");
        }
        for text in ["one:two!A1", "\"gone!A1\"", "[1]gone!A1", "gone+one!gone"] {
            assert_eq!(cited(text), Ok(Cited::Same), "{text}");
        }
        for (text, only) in [
            ("gone!A1,gone!B1", true),
            ("gone!A1,one!B1", false),
            ("one!B1", false),
            ("SUM(one:gone!A1)", false),
            ("1", false),
        ] {
            let given = given(&renames, Holder::Name);
            assert_eq!(cites_only_gone(text, &given), Ok(only), "{text}");
        }
    }

    fn given(renames: &Renames, holder: Holder) -> Given<'_> {
        Given {
            renames,
            names: 0,
            moves: 0,
            sheet: None,
            holder,
        }
    }

    /// The Sheets `data`, `end` and `use`, with the changes `of_data`: whether
    /// each inserts, its line and count.
    fn moved(of_data: &[(Line, bool, u32, u32)]) -> Renames {
        let mut renames = Renames::default();
        renames.sheets = ["data", "end", "use"]
            .iter()
            .enumerate()
            .map(|(number, name)| (number, (*name).to_owned()))
            .collect();
        for &(line, inserts, at, count) in of_data {
            let change = Move::new(line, inserts, (at, count), GRID).unwrap();
            renames.moves.push(0, change.unwrap());
        }
        renames
    }

    // From `generation-log-move-formulas.json`, but for the forms that Excel
    // does not write there.
    #[test]
    fn the_references_follow_the_rows_inserted_as_in_excel() {
        let renames = moved(&[(Line::Row, true, 4, 1)]);
        for (text, expected) in [
            ("SUM(data!A3:A6)", "SUM(data!A3:A7)"),
            ("SUM(data!A6:A3)", "SUM(data!A7:A3)"),
            ("data!$A5+data!A$5", "data!$A6+data!A$6"),
            ("LOG10(data!A5)&\"data!A5\"", "LOG10(data!A6)&\"data!A5\""),
            (
                "COUNT(data!B2:INDEX(data!B:B,6))",
                "COUNT(data!B2:INDEX(data!B:B,6))",
            ),
            ("SUM(data!5:6)", "SUM(data!6:7)"),
            ("SUM(DATA!A3:data!A6)", "SUM(DATA!A3:data!A7)"),
            ("SUM(data:data!A6)", "SUM(data:data!A7)"),
            (
                "end!A5+[1]data!A5+'[1]data'!A5",
                "end!A5+[1]data!A5+'[1]data'!A5",
            ),
            (
                "data!A5#+#REF!A5+T[[#All],[A5]]",
                "data!A6#+#REF!A5+T[[#All],[A5]]",
            ),
            ("data!A5.x+A5B+data!A5(1)", "data!A5.x+A5B+data!A5(1)"),
            ("SUM(data!A1048576)", "gone"),
            ("SUM(data:end!A4)", "SUM(data:end!A4)"),
            ("SUM(data:end!A5)", "apart"),
        ] {
            let new = match follow_moves(text, &given(&renames, Holder::Formula)) {
                Ok(Cited::Same) => text.to_owned(),
                Ok(Cited::New(new)) => new,
                Ok(Cited::Gone) => "gone".into(),
                Err(Stuck::Apart) => "apart".into(),
                Err(Stuck::Unreadable) => "unreadable".into(),
            };
            assert_eq!(new, expected, "{text}");
        }
        let own = Given {
            sheet: Some(0),
            ..given(&renames, Holder::Formula)
        };
        assert_eq!(follow_moves("A5*2", &own), Ok(Cited::New("A6*2".into())));
        let other = Given {
            sheet: Some(2),
            ..own
        };
        assert_eq!(follow_moves("A5*2", &other), Ok(Cited::Same));
        let later = Given { moves: 1, ..own };
        assert_eq!(follow_moves("A5*2", &later), Ok(Cited::Same));
    }

    #[test]
    fn a_name_moves_only_what_is_absolute() {
        let renames = moved(&[(Line::Row, true, 0, 1), (Line::Column, false, 1, 1)]);
        let name = |text| follow_moves(text, &given(&renames, Holder::Name));
        assert_eq!(name("data!A1"), Ok(Cited::Same));
        assert_eq!(
            name("data!$A1+data!C$1"),
            Ok(Cited::New("data!$A1+data!C$2".into()))
        );
        assert_eq!(
            name("data!$A$1:$C$3"),
            Ok(Cited::New("data!$A$2:$B$4".into()))
        );
        assert_eq!(name("data!$A$1,data!$B$1"), Ok(Cited::Gone));
        let print = |text| follow_moves(text, &given(&renames, Holder::Print));
        assert_eq!(
            print("data!$A$1,data!$B$1"),
            Ok(Cited::New("data!$A$2".into()))
        );
        assert_eq!(
            print("data!$B:$B,data!$1:$1"),
            Ok(Cited::New("data!$2:$2".into()))
        );
        assert_eq!(print("data!$B$1"), Ok(Cited::Gone));
        let gone = |text| cites_only_gone(text, &given(&renames, Holder::Name));
        assert_eq!(gone("data!$B$1"), Ok(true));
        assert_eq!(gone("data!$B$1,data!$B$2"), Ok(true));
        assert_eq!(gone("data!$B$1+data!$A$1"), Ok(false));
        assert_eq!(gone("1"), Ok(false));
    }

    // The forms are those that Excel goes to, in
    // `generation-log-move-links.json`.
    #[test]
    fn a_place_follows_its_cells() {
        let mut renames = moved(&[(Line::Row, true, 1, 1), (Line::Column, false, 3, 1)]);
        renames.sheets.push((3, "my own".into()));
        let change = Move::new(Line::Row, true, (0, 2), GRID).unwrap();
        renames.moves.push(3, change.unwrap());
        let of_sheet = |sheet| Given {
            sheet,
            ..given(&renames, Holder::Formula)
        };
        for (text, expected) in [
            ("data!A5", Some("data!A6")),
            ("'data'!A5:B6", Some("'data'!A6:B7")),
            ("data!$A$5", Some("data!$A$6")),
            ("data!5:5", Some("data!6:6")),
            ("data!A5:data!B6", Some("data!A6:data!B7")),
            ("=data!A5 ", Some("=data!A6 ")),
            ("my own!A5", Some("my own!A7")),
            ("A5", Some("A6")),
            // What is left of the Cells, then nothing.
            ("data!D1:E1", Some("data!D1:D1")),
            ("data!D5", None),
            ("data!A1", None),
            ("end!A5", None),
            ("end!R5C1", None),
            ("gone!A5", None),
            ("[1]data!A5", None),
            ("total", None),
            ("data!total", None),
            ("see \"A5", None),
        ] {
            let new = move_place(text, &of_sheet(Some(0)));
            assert_eq!(new, Ok(expected.map(str::to_owned)), "{text}");
        }
        for text in ["data!R5C1", "data!R5C1:R6C2", "r5c1"] {
            let new = move_place(text, &of_sheet(Some(0)));
            assert_eq!(new, Err(Stuck::Unreadable), "{text}");
        }
        // Of a Sheet that is not known.
        assert_eq!(move_place("A5", &of_sheet(None)), Err(Stuck::Apart));
        assert_eq!(move_place("total", &of_sheet(None)), Ok(None));
    }

    #[test]
    fn a_name_that_goes_is_used_where_no_other_hides_it() {
        let renames = removed();
        for (text, sheet, used) in [
            ("SUM(Total)", Some(1), true),
            ("SUM(Total)", Some(3), false),
            ("SUM(Total)", None, true),
            ("SUM(two!total)", Some(1), false),
            ("SUM('one'!total)", Some(3), true),
            ("SUM([0]!total)", Some(3), true),
            ("SUM([1]!total)", Some(1), false),
            ("SUM('[1]a'!total)", Some(1), false),
            ("SUM(T[n])", Some(1), true),
            ("total(1)", Some(1), true),
            ("subtotal+total.x", Some(1), false),
            ("\"total\"", Some(1), false),
            ("U[total]", Some(1), false),
        ] {
            let found = uses_gone_name(text, &renames, 0, sheet);
            assert_eq!(found, Ok(used), "{text} {sheet:?}");
        }
    }

    // The forms of [MS-XLSX] 2.2.2, `structure-reference`, and those without
    // the name of the table, which cite one of the same Sheet.
    #[test]
    fn a_column_that_goes_is_cited_by_its_name() {
        let mut renames = Renames::default();
        for column in ["h2", "a [b]#'c", "x:y", "@z"] {
            renames.gone_names.push_column(("Tab", 1), column);
        }
        for (text, sheet, used) in [
            ("SUM(tab[H2])", Some(0), true),
            ("SUM(Tab[ h2 ])", Some(0), true),
            ("Tab[@h2]", Some(0), true),
            ("Tab[@[h2]]", Some(0), true),
            ("Tab[@z]", Some(0), true),
            ("Tab[[#This Row],[h2]]", Some(0), true),
            ("Tab[[#Headers],[#Data],[h1]:[h2]]", Some(0), true),
            ("Tab[[h2] : [h3]]", Some(0), true),
            ("Tab[a '[b']'#''c]", Some(0), true),
            ("Tab[[#All],[a '[b']'#''c]]", Some(0), true),
            ("Tab[[x:y]]", Some(0), true),
            ("[0]!Tab[h2]", Some(0), true),
            ("Tab[]+1+Tab[h2]", Some(0), true),
            ("[h2]*2", Some(1), true),
            ("[@h2]*2", Some(1), true),
            ("[@h2]*2", None, true),
            ("[@h2]*2", Some(0), false),
            ("Tab[]+Tab[#All]+Tab[[#Totals],[h1]]", Some(1), false),
            ("Tab[[h1]:[h3]]", Some(1), false),
            ("Tab[[ h2]]", Some(1), false),
            ("Tab['#h2]", Some(1), false),
            ("Tab[x]+Tab[y]", Some(1), false),
            ("Other[h2]+xTab[h2]", Some(1), false),
            ("[1]!Tab[h2]+[Book.xlsx]Tab!A1", Some(1), false),
            ("[h2]Sheet!A1+[h2]!name", Some(1), false),
            ("\"Tab[h2]\"", Some(1), false),
        ] {
            let found = uses_gone_name(text, &renames, 0, sheet);
            assert_eq!(found, Ok(used), "{text} {sheet:?}");
        }
    }

    #[test]
    fn a_place_can_lack_the_apostrophes() {
        let renames = renames();
        let place = |text| rename_place(text, |name| renames.new_name(name));
        assert_eq!(place("data!A1").as_deref(), Some("'Dati 2027'!A1"));
        assert_eq!(place("it's!A1").as_deref(), Some("Its!A1"));
        assert_eq!(place("'it''s'!A1:B2").as_deref(), Some("Its!A1:B2"));
        assert_eq!(place("name"), None);
        assert_eq!(place("other!A1"), None);
    }
}
