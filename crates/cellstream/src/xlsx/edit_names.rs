//! The Sheets that the Editor renames or removes, in every part of an xlsx
//! that cites them (spec §9.6): all the rest of a part comes out as it was.
//! The list in `docProps/app.xml` is in [`edit_titles`](super::edit_titles).

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap};
use std::io::{self, BufRead, Write};

use super::edit_applied::{Items, is_extended};
use super::edit_removed::Removal;
use super::formula_text;
use super::package::{
    CHART_NS, MAIN_NS, PACKAGE_RELATIONSHIPS_NS, RELATIONSHIPS_NS, SPREADSHEET_DRAWING_NS,
};
use super::rewrite::{cannot_shift, location, shifted};
use super::sheet::parse_reference;
use super::unread::{CHARTEX_NS, X14_NS};
use super::xstring::{decode_xstring, push_xstring};
use crate::formula::{
    Given, Holder, MAX_FORMULA_UNITS, Stuck, cites_moved, follow_moves, move_place, rename_place,
    rename_sheets, uses_gone_name,
};
use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::{Cited, Now, Renames};
use crate::xml::push_text;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_source::part_key;
use crate::{Error, ErrorKind, Location, Result};

/// The namespace of the Formulas in what Excel 2010 and later added
/// ([MS-XLSX] 2.3.1), and of the parts of the macro sheets.
pub(super) const XM_NS: &str = "http://schemas.microsoft.com/office/excel/2006/main";
/// The namespace of what Office 2013 added to the charts ([MS-ODRAWXML]
/// 2.24).
const C15_NS: &str = "http://schemas.microsoft.com/office/drawing/2012/chart";
/// The namespace of the shapes over a chart ([ECMA-376-1] §21.3).
const CHART_DRAWING_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/chartDrawing";
/// The namespace of what Office 2010 added to the drawings, such as the
/// linked picture of a range.
const A14_NS: &str = "http://schemas.microsoft.com/office/drawing/2010/main";
/// The namespace of the controls in a VML Drawing part ([ECMA-376-4] §19.4).
const VML_NS: &str = "urn:schemas-microsoft-com:office:excel";
/// The namespace of the timelines, and of the slicers of a table ([MS-XLSX]
/// 2.4.48, 2.4.58).
const X15_NS: &str = "http://schemas.microsoft.com/office/spreadsheetml/2010/11/main";

/// The roots of the parts that can cite a Sheet, or what is in it.
const ROOTS: [(&str, &str); 16] = [
    (MAIN_NS, "workbook"),
    (MAIN_NS, "worksheet"),
    (MAIN_NS, "chartsheet"),
    (MAIN_NS, "dialogsheet"),
    (XM_NS, "macrosheet"),
    (MAIN_NS, "table"),
    (MAIN_NS, "pivotCacheDefinition"),
    (CHART_NS, "chartSpace"),
    (CHARTEX_NS, "chartSpace"),
    (CHART_NS, "userShapes"),
    (SPREADSHEET_DRAWING_NS, "wsDr"),
    (X14_NS, "formControlPr"),
    (X14_NS, "slicerCacheDefinition"),
    (X15_NS, "timelineCacheDefinition"),
    (MAIN_NS, "connections"),
    (PACKAGE_RELATIONSHIPS_NS, "Relationships"),
];

/// How a text or an attribute cites a Sheet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cite {
    /// A Formula, or a reference as one has it.
    Formula,
    /// The place that a link goes to.
    Place,
    /// The place after `#` in the target of a relationship.
    Target,
    /// The name alone.
    Name,
    /// The name that the Sheet itself has.
    Own,
    /// The pivot table of a chart: `[Book.xlsx]Sheet!Pivot`, where Excel
    /// writes the name without apostrophes.
    Pivot,
}

/// What a part cites, as [`Cite`] says.
struct Citation {
    cite: Cite,
    /// It is an `ST_Xstring`.
    xstring: bool,
}

/// The elements whose text cites a Sheet.
fn text_of(element: &Element<'_>, within: Within) -> Option<Citation> {
    let (cite, xstring) = match local(element) {
        "f" if element.is(CHART_NS, "f")
            || element.is(C15_NS, "f")
            || element.is(CHARTEX_NS, "f") =>
        {
            (Cite::Formula, false)
        }
        // `xm:f`, and that of a Cell.
        "f" if element.is(MAIN_NS, "f") || element.is(XM_NS, "f") => (Cite::Formula, true),
        name @ ("formula"
        | "formula1"
        | "formula2"
        | "calculatedColumnFormula"
        | "totalsRowFormula"
        | "definedName")
            if element.is(MAIN_NS, name) =>
        {
            (Cite::Formula, true)
        }
        "sqref" if element.is(C15_NS, "sqref") => (Cite::Formula, false),
        "nf" if element.is(CHARTEX_NS, "nf") => (Cite::Formula, false),
        name @ ("FmlaLink" | "FmlaRange" | "FmlaGroup" | "FmlaTxbx" | "FmlaPict")
            if element.is(VML_NS, name) =>
        {
            (Cite::Formula, false)
        }
        "name" if within == Within::PivotSource && element.is(CHART_NS, "name") => {
            (Cite::Pivot, false)
        }
        _ => return None,
    };
    Some(Citation { cite, xstring })
}

/// The attributes of `element` that cite a Sheet.
fn attributes_of(element: &Element<'_>) -> Result<(&'static [&'static str], Citation)> {
    let (names, cite, xstring): (&[_], _, _) = match local(element) {
        "sheet" if element.is(MAIN_NS, "sheet") => (&["name"], Cite::Own, true),
        name @ ("worksheetSource" | "rangeSet" | "dataRef")
            if element.is(MAIN_NS, name) && !is_external(element)? =>
        {
            (&["sheet"], Cite::Name, true)
        }
        "hyperlink" if element.is(MAIN_NS, "hyperlink") && !is_external(element)? => {
            (&["location"], Cite::Place, true)
        }
        "cfvo" if element.is(MAIN_NS, "cfvo") => (&["val"], Cite::Formula, true),
        // The Cell that a query takes a value from.
        "parameter" if element.is(MAIN_NS, "parameter") => (&["cell"], Cite::Formula, true),
        "controlPr" if element.is(MAIN_NS, "controlPr") => {
            (&["linkedCell", "listFillRange"], Cite::Formula, true)
        }
        "formControlPr" if element.is(X14_NS, "formControlPr") => (
            &["fmlaLink", "fmlaRange", "fmlaGroup", "fmlaTxbx"],
            Cite::Formula,
            true,
        ),
        "sp" if element.is(SPREADSHEET_DRAWING_NS, "sp") || element.is(CHART_DRAWING_NS, "sp") => {
            (&["textlink"], Cite::Formula, false)
        }
        "cameraTool" if element.is(A14_NS, "cameraTool") => (&["cellRange"], Cite::Formula, false),
        "Relationship" if element.is(PACKAGE_RELATIONSHIPS_NS, "Relationship") => {
            (&["Target"], Cite::Target, false)
        }
        _ => (&[], Cite::Name, false),
    };
    Ok((names, Citation { cite, xstring }))
}

/// Whether `element` has the id of a relationship: it cites another Workbook,
/// or is a link outside this one.
fn is_external(element: &Element<'_>) -> Result<bool> {
    let id = element.attribute(Some(RELATIONSHIPS_NS), "id")?;
    Ok(id.is_some_and(|id| !id.is_empty()))
}

/// Whether `element` is a source of a pivot table ([ECMA-376-1] §18.10.1.79,
/// §18.10.1.95).
fn is_source(element: &Element<'_>) -> bool {
    element.is(MAIN_NS, "worksheetSource") || element.is(MAIN_NS, "rangeSet")
}

fn local<'a>(element: &'a Element<'_>) -> &'a str {
    let name = element.name();
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

/// The element, open now, that gives a meaning to those in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Within {
    PivotSource,
    Other,
}

/// A part to read, and what becomes of it.
pub(super) struct Source<'a> {
    pub(super) name: &'a str,
    /// The title and the number of the Sheet that it is of, if it is of one.
    pub(super) sheet: Option<(&'a str, usize)>,
    pub(super) renames: &'a Renames,
    pub(super) gone: &'a Removal,
    /// Whether the changes write anew the Cell at a row and a column.
    pub(super) changed: &'a dyn Fn(u32, u32) -> bool,
    /// Where the Cell that is now at a row and a column was in the file.
    pub(super) old: &'a dyn Fn(u32, u32) -> (u32, u32),
}

/// The text of `<f>` of `text`, `given` before the last names of the Sheets
/// and the last insertions and deletions, after all of them.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`], without the place, for one that cannot be
/// written again.
pub(super) fn rename_formula(text: &str, given: &Given<'_>) -> Result<Cited<String>> {
    let new = match renamed(text, given) {
        Ok(new) => new,
        Err(Stuck::Unreadable) if !given.is_moved() && !given.renames.is_mentioned(text) => {
            Cited::Same
        }
        Err(why) => return Err(stuck(&why)),
    };
    if let Cited::New(new) = &new
        && new.encode_utf16().count() > MAX_FORMULA_UNITS
    {
        return Err(refused(
            "a Formula that cites a renamed Sheet, or Cells that moved, is longer than the 8,192 \
             characters of Excel once it follows them",
        ));
    }
    Ok(new)
}

fn renamed(text: &str, given: &Given<'_>) -> std::result::Result<Cited<String>, Stuck> {
    let Given { renames, names, .. } = *given;
    if uses_gone_name(text, renames, names, given.sheet)? {
        return Ok(Cited::Gone);
    }
    let moved = if given.is_moved() {
        follow_moves(text, given)?
    } else {
        Cited::Same
    };
    let moved = match moved {
        Cited::Gone => return Ok(Cited::Gone),
        Cited::New(moved) => moved,
        Cited::Same => return Ok(rename_sheets(text, renames, names)?),
    };
    Ok(match rename_sheets(&moved, renames, names)? {
        Cited::Same => Cited::New(moved),
        new => new,
    })
}

pub(super) fn refused(why: &str) -> Error {
    Error::new(ErrorKind::EditRefused, why)
}

/// The error of a Formula whose references cannot follow, without the place.
pub(super) fn stuck(why: &Stuck) -> Error {
    refused(match why {
        Stuck::Unreadable => {
            "a Formula or a link that may cite a renamed or removed Sheet, or Cells that moved, \
             cannot be read"
        }
        Stuck::Apart => {
            "it cites the same Cells of many Sheets, or of the Sheet that uses it, and the rows \
             and columns inserted or deleted do not move them in the same way in all of them"
        }
    })
}

/// The error of what cites a removed Sheet or deleted Cells, without the
/// place.
pub(crate) fn cites_gone() -> Error {
    refused(
        "it cites a removed Sheet, Cells that are deleted or pushed off the end of the Sheet, or \
         a defined name, a table, a column of a table or a pivot table that goes with them",
    )
}

/// The same for the defined name `name`, which stays.
pub(crate) fn name_cites_gone(name: &str) -> Error {
    refused(&format!(
        "the defined name {name:?} cites something else besides a removed Sheet or deleted \
         Cells, or a name, a table or a column of a table that goes with them"
    ))
}

/// The new names for the texts of the part `of`.
struct Names<'a> {
    of: &'a Source<'a>,
}

impl Names<'_> {
    /// When and where a text of the part, which `holder` has, was given. It is
    /// of the Sheet numbered `sheet`, if that is known.
    fn given(&self, sheet: Option<usize>, holder: Holder) -> Given<'_> {
        Given {
            renames: self.of.renames,
            names: 0,
            moves: 0,
            sheet,
            holder,
        }
    }

    /// `text` with the new names and places, as the XML has it.
    fn renamed(
        &self,
        citation: &Citation,
        text: &str,
        (sheet, holder): (Option<usize>, Holder),
    ) -> Result<Cited<String>> {
        let text = if citation.xstring {
            decode_xstring(text)
        } else {
            Cow::Borrowed(text)
        };
        let renames = self.of.renames;
        // A link to a removed Sheet stays, and leads nowhere.
        let now = |name: &str| renames.new_name(name);
        let is_gone = |name: &str| matches!(renames.now(name, 0), Some(Now::Gone(_)));
        let follow = |place: &str| {
            let moved = move_place(place, &self.given(sheet, holder)).map_err(|w| stuck(&w))?;
            let new = rename_place(moved.as_deref().unwrap_or(place), now);
            Ok::<_, Error>(new.or(moved))
        };
        let new = match citation.cite {
            Cite::Formula => match rename_formula(&text, &self.given(sheet, holder))? {
                Cited::New(new) => Some(new),
                Cited::Same => None,
                Cited::Gone => return Ok(Cited::Gone),
            },
            Cite::Place => follow(&text)?,
            Cite::Target => {
                let place = text.strip_prefix('#');
                let mut new = place.map(follow).transpose()?.flatten();
                // Excel writes it as it is, other programs with `%20`.
                if new.is_none()
                    && let Some(place) = place.and_then(unescaped)
                {
                    new = follow(&place)?;
                }
                new.map(|new| format!("#{new}"))
            }
            Cite::Name if is_gone(&text) => return Ok(Cited::Gone),
            Cite::Own | Cite::Name => now(&text).map(str::to_owned),
            Cite::Pivot => {
                let sheet = text.find(']').map_or(0, |end| end + 1);
                let (book, rest) = text.split_at(sheet);
                // The name of the Sheet can have a `!` too.
                let ends = rest.match_indices('!').map(|(end, _)| rest.split_at(end));
                if ends.clone().any(|(name, _)| is_gone(name)) {
                    return Ok(Cited::Gone);
                }
                let mut ends = ends;
                ends.find_map(|(name, pivot)| Some(format!("{book}{}{pivot}", now(name)?)))
            }
        };
        let Some(new) = new.filter(|new| **new != *text) else {
            return Ok(Cited::Same);
        };
        let mut escaped = String::new();
        if citation.xstring {
            push_xstring(&mut escaped, &new);
        } else {
            push_text(&mut escaped, &new);
        }
        Ok(Cited::New(escaped))
    }

    /// Whether `element` is about something that goes with a removed Sheet,
    /// besides what [`attributes_of`] says: the name of the source of a pivot
    /// table, or the table or the pivot table of a slicer.
    fn is_about_gone(&self, element: &Element<'_>) -> Result<bool> {
        let gone = self.of.gone;
        let id = |name| {
            let id = element.attribute(None, name)?;
            Ok::<_, Error>(id.and_then(|id| id.trim().parse::<u32>().ok()))
        };
        let has = |ids: &BTreeSet<u32>, name| {
            Ok::<_, Error>(id(name)?.is_some_and(|id| ids.contains(&id)))
        };
        match local(element) {
            name @ ("worksheetSource" | "rangeSet" | "dataRef")
                if element.is(MAIN_NS, name) && !is_external(element)? =>
            {
                let renames = self.of.renames;
                let sheet = element.attribute(None, "sheet")?;
                let sheet = sheet.and_then(|sheet| renames.number(&decode_xstring(&sheet), 0));
                let name = element.attribute(None, "name")?;
                Ok(name.is_some_and(|name| renames.gone_names.has(&decode_xstring(&name), sheet)))
            }
            "pivotTable"
                if element.is(X14_NS, "pivotTable") || element.is(X15_NS, "pivotTable") =>
            {
                has(&gone.sheet_ids, "tabId")
            }
            "tableSlicerCache" if element.is(X15_NS, "tableSlicerCache") => {
                let column = id("tableId")?.zip(id("column")?);
                let goes = column.is_some_and(|column| gone.columns.contains(&column));
                Ok(goes || has(&gone.table_ids, "tableId")?)
            }
            _ => Ok(false),
        }
    }

    /// The `ref` of `element`, the place of a pivot table or a source of one,
    /// now.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`], without the place, for one that cannot be
    /// read, and for a source that would change but is in another file: Excel
    /// can link the ranges of a consolidation to the path of their own.
    fn place(&self, element: &Element<'_>) -> Result<Cited<String>> {
        if element.is(MAIN_NS, "location") {
            let new = self.of.gone.pivots.get(&part_key(self.of.name));
            return Ok(new.cloned().map_or(Cited::Same, Cited::New));
        }
        if !is_source(element) {
            return Ok(Cited::Same);
        }
        let sheet = element.attribute(None, "sheet")?;
        let sheet = sheet.map(|sheet| self.of.renames.number(&decode_xstring(&sheet), 0));
        let place = element.attribute(None, "ref")?;
        // One in a Sheet that is not there stays.
        let Some(place) = place.filter(|_| sheet != Some(None)) else {
            return Ok(Cited::Same);
        };
        let new = rename_formula(&place, &self.given(sheet.flatten(), Holder::Formula))?;
        if !matches!(new, Cited::Same) && is_external(element)? {
            return Err(refused(
                "the source of a pivot table is in the Cells that moved, but linked to a file \
                 that may be this one or another",
            ));
        }
        Ok(new)
    }

    /// The start tag of `element` with the new names in its attributes, if
    /// one changes.
    fn tag(&self, element: &Element<'_>) -> Result<Option<String>> {
        let (names, citation) = attributes_of(element)?;
        let mut set = Vec::new();
        if self.is_about_gone(element)? {
            return Err(cites_gone());
        }
        for name in names {
            let Some(value) = element.attribute(None, name)? else {
                continue;
            };
            let sheet = self.of.sheet.map(|(_, number)| number);
            let new = self.renamed(&citation, &value, (sheet, Holder::Formula))?;
            if matches!(new, Cited::Gone) {
                return Err(cites_gone());
            }
            if let Cited::New(new) = new {
                // `&`, `<` and `>` are escaped already.
                let new = new.replace('"', "&quot;");
                let new = new.replace('\t', "&#9;").replace('\n', "&#10;");
                set.push((*name, new));
            }
        }
        match self.place(element)? {
            Cited::Same => {}
            Cited::New(new) => set.push(("ref", new)),
            Cited::Gone => return Err(cites_gone()),
        }
        if set.is_empty() {
            return Ok(None);
        }
        let set: Vec<_> = set.iter().map(|(name, new)| (*name, &**new)).collect();
        let mut tag = element.start_tag(&[], &set)?;
        if element.is_self_closing() {
            tag.insert(tag.len() - 1, '/');
        }
        Ok(Some(tag))
    }
}

/// `text` without its percent-encoded bytes, if it has any.
pub(crate) fn unescaped(text: &str) -> Option<String> {
    let mut parts = text.split('%');
    let mut bytes = parts.next()?.as_bytes().to_vec();
    if bytes.len() == text.len() {
        return None;
    }
    for part in parts {
        let (hex, rest) = part.split_at_checked(2)?;
        bytes.push(u8::try_from(crate::hex::parse(hex)?).ok()?);
        bytes.extend_from_slice(rest.as_bytes());
    }
    String::from_utf8(bytes).ok()
}

/// Whether `vml`, which is not well-formed, has a control that may cite a
/// Sheet.
pub(super) fn has_controls(vml: &mut impl BufRead) -> io::Result<bool> {
    let mut last = Vec::new();
    // Each piece ends at the `F` of the next name.
    while vml.read_until(b'F', &mut last)? > 0 {
        if last.starts_with(b"mla") {
            return Ok(true);
        }
        last.clear();
    }
    Ok(false)
}

/// How the relationships of a Sheet to what has no place in it, or moves, end.
const PLACED: [&str; 8] = [
    "/drawing",
    "/printerSettings",
    "/image",
    "/customProperty",
    "/vmlDrawing",
    "/hyperlink",
    "/pivotTable",
    "/table",
];

/// Whether `element` is about a point of a series, by its place among them:
/// its look or its label ([ECMA-376-1] §21.2.2.47, §21.2.2.52), or a total of
/// a waterfall chart.
fn is_point(element: &Element<'_>) -> bool {
    let of = |ns: &str, names: &[&str]| names.iter().any(|name| element.is(ns, name));
    of(CHART_NS, &["dPt", "dLbl"])
        || of(
            CHARTEX_NS,
            &["dataPt", "dataLabel", "dataLabelHidden", "idx"],
        )
}

/// The name of the first element in the part read by `xml` that cites Cells and
/// does not move yet: not the Formula of a Cell, a defined name, a conditional
/// format, a validation, a sparkline, a link, the source of a pivot table, a
/// series of a chart or the text of a shape. If the part has the relationships
/// `of_moved`, a Sheet whose Cells move, also what leads to it.
// shortcut: whatever it cites, until 12.9f2, 12.9f3 and 12.9f4 of #889 move it.
pub(super) fn first_citation<B: BufRead>(
    xml: &mut XmlReader<B>,
    of_moved: bool,
    budget: &mut MemoryBudget,
) -> Result<Option<String>> {
    let mut root = true;
    // In the `ext` of the conditional formats, the validations or the sparklines.
    let mut applied = false;
    loop {
        let element = match xml.next(budget) {
            // Whatever it is, it is not one that cites a Sheet.
            Err(error) if root && error.kind() == ErrorKind::Corrupt => return Ok(None),
            event => match event? {
                XmlEvent::Start(element) => element,
                XmlEvent::Eof => return Ok(None),
                XmlEvent::Text(_) | XmlEvent::End | XmlEvent::Other => continue,
            },
        };
        if std::mem::take(&mut root) {
            let known = ROOTS.iter().any(|(ns, root)| element.is(ns, root));
            if !known && element.name() != "xml" {
                return Ok(None);
            }
        }
        if is_extended(&element) {
            applied = true;
        } else if element.is(MAIN_NS, "ext") {
            applied = false;
        }
        let known = [
            "f",
            "definedName",
            "formula",
            "formula1",
            "formula2",
            "cfvo",
        ];
        let name = local(&element);
        let in_chart = [CHART_NS, C15_NS, CHARTEX_NS];
        let moves = known.iter().any(|name| element.is(MAIN_NS, name))
            || applied && element.is(XM_NS, "f")
            || in_chart.iter().any(|ns| element.is(ns, name));
        let mut cites = !moves && text_of(&element, Within::Other).is_some() || is_point(&element);
        let (names, citation) = attributes_of(&element)?;
        let moves = moves
            || matches!(citation.cite, Cite::Own | Cite::Place | Cite::Target)
            || is_source(&element)
            || matches!(name, "sp" | "cameraTool");
        for name in names.iter().filter(|_| !moves) {
            let value = element.attribute(None, name)?;
            cites |= value.is_some_and(|value| !value.is_empty());
        }
        let mut what = element.name().to_owned();
        if element.is(PACKAGE_RELATIONSHIPS_NS, "Relationship")
            && let Some(kind) = element.attribute(None, "Type")?
            && (kind.ends_with("/revisionHeaders")
                || of_moved && !PLACED.iter().any(|known| kind.ends_with(known)))
        {
            cites = true;
            kind.rsplit('/')
                .next()
                .unwrap_or_default()
                .clone_into(&mut what);
        }
        if cites {
            return Ok(Some(what));
        }
    }
}

/// A text that may take new names, until its element ends.
struct Held {
    citation: Citation,
    text: String,
    raw: Vec<u8>,
    /// The number of the Sheet that it is of, if it is known.
    sheet: Option<usize>,
    /// The `si` of a shared Formula.
    shared: Option<u32>,
    /// The name of a defined name.
    name: Option<String>,
    /// The defined name goes.
    goes: bool,
    /// The tag that `raw` starts with, of a shared Formula while Cells move.
    tag: Option<HeldTag>,
}

/// The start tag of a shared Formula, which may become one of its Cell.
struct HeldTag {
    /// Its length in the part.
    length: usize,
    /// That of a Formula of the Cell, and its end.
    own: String,
    end: String,
}

/// A group of shared Formulas ([ECMA-376-1] §18.3.1.40) while Cells move, by
/// its master.
struct Group {
    /// Its text in the file, and where its Cell was.
    text: String,
    old: (u32, u32),
    /// Its text and its Cell now, if it is left.
    now: Option<(String, (u32, u32))>,
    /// It cites no Cell that moved.
    stays: bool,
}

/// The estimated bytes of a [`Group`] in its map, without its texts.
const GROUP_ESTIMATE: usize = 2 * size_of::<(u32, Group)>();

impl Group {
    /// The Formula of its own of the Cell `cell`, one of the group without a
    /// text; `Same` if it still has that of the master, as it is now.
    fn child(&self, names: &Names<'_>, cell: (u32, u32)) -> Result<Cited<String>> {
        let old = (names.of.old)(cell.0, cell.1);
        let distance = |to: (u32, u32), from: (u32, u32)| {
            let [to, from] = [to, from].map(|(row, column)| [i64::from(row), i64::from(column)]);
            [to[0] - from[0], to[1] - from[1]]
        };
        if let Some((_, now)) = &self.now
            && self.stays
            && distance(old, self.old) == distance(cell, *now)
        {
            return Ok(Cited::Same);
        }
        let text = shifted(&self.text, self.old, old).ok_or_else(cannot_shift)?;
        let sheet = names.of.sheet.map(|(_, number)| number);
        let new = match rename_formula(&text, &names.given(sheet, Holder::Formula))? {
            Cited::Same => text,
            Cited::New(new) => new,
            Cited::Gone => return Ok(Cited::Gone),
        };
        let master = self.now.as_ref();
        if master.and_then(|(text, now)| shifted(text, *now, cell)) == Some(new.clone()) {
            return Ok(Cited::Same);
        }
        let mut escaped = String::new();
        push_xstring(&mut escaped, &new);
        Ok(Cited::New(escaped))
    }
}

/// Writes to `out` the part `of` read by `xml` with the new names of the
/// Sheets, and says whether something changes; without `out` it stops at the
/// first change. A part that cannot cite a Sheet is left at its root.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`] for a Formula that cannot be written again and
/// for what cites a removed Sheet, but in a Cell that the changes write anew,
/// [`ErrorKind::Corrupt`] for a part that cannot be read after its root, and
/// [`ErrorKind::MemoryBudgetExceeded`]; [`ErrorKind::Io`] as writing.
pub(super) fn rename<B: BufRead>(
    mut xml: XmlReader<B, true>,
    of: &Source<'_>,
    out: Option<&mut dyn Write>,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let mut held = [Charge::default(), Charge::default()];
    let changes = pass(&mut xml, of, out, &mut held, budget);
    for charge in &mut held {
        charge.clear(budget);
    }
    xml.release(budget);
    changes
}

impl Source<'_> {
    /// `error` with its place: the Cell `at`, or else the part, in its Sheet
    /// if it is of one.
    fn placed(&self, error: Error, at: Option<(u32, u32)>) -> Error {
        match (self.sheet, at) {
            (Some((sheet, _)), Some((row, column))) => {
                error.with_location(location(sheet, row, column))
            }
            (Some((sheet, _)), None) => {
                error.with_location(Location::default().with_sheet(sheet).with_part(self.name))
            }
            _ => error.at_part(self.name),
        }
    }
}

/// The Cell being read, or the last one, and the row it is in.
#[derive(Default)]
struct At {
    row: Option<u32>,
    cell: Option<(u32, u32)>,
}

impl At {
    /// Takes `element`, if it is a row or a Cell; one that does not say its
    /// place comes after the last ([ECMA-376-1] §18.3.1.4, §18.3.1.73).
    fn start(&mut self, element: &Element<'_>) -> Result<()> {
        if element.is(MAIN_NS, "row") {
            let row = element.attribute(None, "r")?;
            let row = row.and_then(|row| row.trim().parse::<u32>().ok()?.checked_sub(1));
            let next = || self.row.map_or(0, |row| row.saturating_add(1));
            (self.row, self.cell) = (Some(row.unwrap_or_else(next)), None);
        } else if element.is(MAIN_NS, "c") {
            let cell = element.attribute(None, "r")?;
            let next = self.cell.map_or(0, |(_, column)| column.saturating_add(1));
            let cell = cell.and_then(|cell| parse_reference(cell.trim()));
            self.cell = cell.or_else(|| Some((self.row?, next)));
        }
        Ok(())
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "one loop over the elements of the part reads best whole"
)]
fn pass<B: BufRead>(
    xml: &mut XmlReader<B, true>,
    of: &Source<'_>,
    mut out: Option<&mut dyn Write>,
    [charge, masters_charge]: &mut [Charge; 2],
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let own_sheet = of.sheet.map(|(_, number)| number);
    let looking = out.is_none();
    let mut write = |bytes: &[u8]| match &mut out {
        Some(out) => out
            .write_all(bytes)
            .map_err(|error| Error::io("cannot write a temporary file", error)),
        None => Ok(()),
    };
    let names = Names { of };
    let mut depth = 0_usize;
    let mut within = (Within::Other, 0);
    let mut held = None::<Held>;
    let mut at = At::default();
    // The `si` of the shared Formulas that cite a removed Sheet, and whose
    // master is written anew.
    let mut masters = BTreeSet::new();
    // The groups of shared Formulas, only while Cells move.
    let mut groups = HashMap::<u32, Group>::new();
    let mut defined_names = 0_usize;
    let mut changes = false;
    // The relationships of the links, of the tables and of the shapes that went
    // with their Cells, and the depth of the one being read.
    let links = of.gone.links.get(&part_key(of.name));
    let shown = of.gone.shown.get(&part_key(of.name));
    let mut lost = None;
    // The conditional formats, the validations and the sparklines move with
    // their Cells.
    let moving = of.sheet.is_some() && !of.renames.moves.is_empty();
    let mut items = moving.then(Items::new);
    loop {
        let event = match xml.next(budget) {
            // Whatever it is, it is not one that cites a Sheet.
            Err(error) if depth == 0 && error.kind() == ErrorKind::Corrupt => return Ok(false),
            event => event?,
        };
        if let Some(items) = items.as_mut().filter(|_| held.is_none()) {
            let taken = items.take(&event, depth);
            if taken.map_err(|error| of.placed(error, None))? {
                match event {
                    XmlEvent::Start(_) => depth += 1,
                    XmlEvent::End => depth = depth.saturating_sub(1),
                    _ => {}
                }
                let given = names.given(own_sheet, Holder::Formula);
                let written = items.write(xml.raw(), &given, &mut write, budget);
                changes |= written.map_err(|error| of.placed(error, None))?;
                if changes && looking {
                    return Ok(true);
                }
                continue;
            }
            let waiting = items.waiting();
            write(&waiting.map_err(|error| of.placed(error, None))?)?;
        }
        let mut new = None;
        match event {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 1 {
                    let known = ROOTS.iter().any(|(ns, root)| element.is(ns, root))
                        || of.gone.pivots.contains_key(&part_key(of.name));
                    if !known && element.name() != "xml" {
                        return Ok(false);
                    }
                }
                // Another element in it: not a text that cites a Sheet.
                if let Some(held) = held.take() {
                    write(&held.raw)?;
                    charge.clear(budget);
                }
                if element.is(CHART_NS, "pivotSource") {
                    within = (Within::PivotSource, depth);
                }
                at.start(&element)?;
                if (links.is_some() || shown.is_some())
                    && element.is(PACKAGE_RELATIONSHIPS_NS, "Relationship")
                    && let Some(id) = element.attribute(None, "Id")?
                    && let Some(kind) = element.attribute(None, "Type")?
                    && (shown.is_some_and(|ids| ids.contains(&*id))
                        || links.is_some_and(|ids| ids.contains(&*id))
                            && (kind.ends_with("/hyperlink") || kind.ends_with("/table")))
                {
                    (lost, changes) = (Some(depth), true);
                    continue;
                }
                let citation = text_of(&element, within.0);
                new = names.tag(&element).map_err(|e| of.placed(e, None))?;
                if let Some(citation) = citation {
                    let number = |name| {
                        let text = element.attribute(None, name)?;
                        Ok::<_, Error>(text.and_then(|text| text.trim().parse::<u32>().ok()))
                    };
                    let shared = element.is(MAIN_NS, "f")
                        && element.attribute(None, "t")?.as_deref() == Some("shared");
                    let mut now = Held {
                        citation,
                        text: String::new(),
                        raw: Vec::new(),
                        sheet: own_sheet,
                        shared: if shared { number("si")? } else { None },
                        name: None,
                        goes: false,
                        tag: None,
                    };
                    if element.is(MAIN_NS, "definedName") {
                        // [ECMA-376-1] §18.2.5: the place of the Sheet.
                        now.sheet = number("localSheetId")?.and_then(|id| usize::try_from(id).ok());
                        now.name = element.attribute(None, "name")?.map(Cow::into_owned);
                        now.goes = of.gone.names.contains(&defined_names);
                        defined_names += 1;
                    }
                    // Whether it stays shared is known once its text is read.
                    if now.shared.is_some() && !of.renames.moves.is_empty() && depth == 5 {
                        let own = element.start_tag(&["t", "si", "ref"], &[])?;
                        let end = format!("</{}>", element.name());
                        now.raw.extend_from_slice(xml.raw());
                        let length = now.raw.len();
                        charge.add(budget, length)?;
                        now.tag = Some(HeldTag { length, own, end });
                        held = Some(now);
                        continue;
                    }
                    held = Some(now);
                    write(new.as_deref().map_or(xml.raw(), str::as_bytes))?;
                    changes |= new.is_some();
                    continue;
                }
            }
            XmlEvent::Text(piece) => {
                if let Some(held) = &mut held {
                    charge.push_str(&mut held.text, &piece, budget)?;
                }
            }
            XmlEvent::End => {
                if depth == within.1 {
                    within = (Within::Other, 0);
                }
                depth = depth.saturating_sub(1);
                if lost.take_if(|lost| *lost == depth + 1).is_some() {
                    continue;
                }
                if let Some(held) = held.take() {
                    // Those of a Cell come before the others of the Sheet.
                    let cell = at.cell.filter(|_| depth == 4);
                    let is_changed = cell.is_some_and(|(row, column)| (of.changed)(row, column));
                    let holder = held
                        .name
                        .as_deref()
                        .map_or(Holder::Formula, Holder::of_name);
                    // The other Cells of a shared Formula have no text.
                    let blank = held.text.trim().is_empty();
                    let tag = held.tag.as_ref().zip(held.shared).zip(cell);
                    let group = tag.and_then(|((_, si), _)| groups.get(&si));
                    let cited = match (group.zip(cell), blank) {
                        _ if held.goes => Ok(Cited::Same),
                        (Some((group, cell)), true) if !is_changed => group.child(&names, cell),
                        (Some(_), true) => Ok(Cited::Same),
                        _ => names.renamed(&held.citation, &held.text, (held.sheet, holder)),
                    };
                    let mut cited = match cited {
                        // The changes write it anew.
                        Err(error) if is_changed && error.kind() == ErrorKind::EditRefused => {
                            Cited::Gone
                        }
                        cited => cited.map_err(|error| of.placed(error, cell))?,
                    };
                    if let Some(((tag, si), place)) = tag {
                        let mut kept = tag.length;
                        if !blank && !groups.contains_key(&si) {
                            let text = formula_text(&held.text);
                            let given = names.given(held.sheet, Holder::Formula);
                            let stays = !cites_moved(&text, &given).unwrap_or(true);
                            let now = match rename_formula(&text, &given) {
                                Ok(Cited::Same) => Some((text.clone(), place)),
                                Ok(Cited::New(new)) => Some((new, place)),
                                Ok(Cited::Gone) | Err(_) => None,
                            };
                            let bytes = now.as_ref().map_or(0, |(now, _)| now.len());
                            let bytes = GROUP_ESTIMATE + text.len() + bytes;
                            masters_charge
                                .add(budget, bytes)
                                .map_err(|error| of.placed(error, cell))?;
                            let old = (of.old)(place.0, place.1);
                            let group = Group {
                                text,
                                old,
                                now,
                                stays,
                            };
                            groups.insert(si, group);
                        } else if blank && matches!(cited, Cited::New(_)) {
                            write(tag.own.as_bytes())?;
                            new = Some(tag.end.clone());
                            kept = 0;
                        }
                        if matches!(cited, Cited::New(_)) {
                            write(held.raw.get(..kept).unwrap_or_default())?;
                        }
                    }
                    let master = held.shared.filter(|_| cell.is_some() && held.tag.is_none());
                    if blank && master.is_some_and(|si| masters.contains(&si)) {
                        cited = Cited::Gone;
                    }
                    if matches!(cited, Cited::Gone) {
                        if !is_changed {
                            let error = match &held.name {
                                Some(name) => name_cites_gone(name),
                                None => cites_gone(),
                            };
                            return Err(of.placed(error, cell));
                        }
                        if let Some(si) = master
                            && masters.insert(si)
                        {
                            masters_charge.add(budget, 4 * size_of::<u32>())?;
                        }
                    }
                    let text = match &cited {
                        Cited::New(new) => new.as_bytes(),
                        Cited::Same | Cited::Gone => &held.raw,
                    };
                    write(text)?;
                    changes |= matches!(cited, Cited::New(_));
                    charge.clear(budget);
                }
            }
            XmlEvent::Eof => {
                write(xml.raw())?;
                return Ok(changes);
            }
            XmlEvent::Other => {}
        }
        if let Some(held) = &mut held {
            let raw = xml.raw();
            charge.add(budget, raw.len())?;
            held.raw.extend_from_slice(raw);
        } else {
            write(new.as_deref().map_or(xml.raw(), str::as_bytes))?;
        }
        changes |= new.is_some();
        if changes && looking {
            return Ok(true);
        }
    }
}
