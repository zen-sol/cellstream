//! The Sheets that the Editor renames, in every part of an xlsx that cites
//! them (spec §9.6): all the rest of a part comes out as it was.

use std::borrow::Cow;
use std::io::{self, BufRead, Write};

use super::core::EXTENDED_NS;
use super::custom::VT_NS;
use super::package::{
    CHART_NS, MAIN_NS, PACKAGE_RELATIONSHIPS_NS, RELATIONSHIPS_NS, SPREADSHEET_DRAWING_NS,
};
use super::rewrite::location;
use super::sheet::parse_reference;
use super::unread::{CHARTEX_NS, X14_NS};
use super::xstring::{decode_xstring, push_xstring};
use crate::formula::{MAX_FORMULA_UNITS, Unreadable, rename_place, rename_sheets};
use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::Renames;
use crate::xml::push_text;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::{Error, ErrorKind, Location, Result};

/// The namespace of the Formulas in what Excel 2010 and later added
/// ([MS-XLSX] 2.3.1), and of the parts of the macro sheets.
const XM_NS: &str = "http://schemas.microsoft.com/office/excel/2006/main";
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

/// The roots of the parts that can cite a Sheet.
const ROOTS: [(&str, &str); 14] = [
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
    (EXTENDED_NS, "Properties"),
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
    /// The pivot table of a chart: `[Book.xlsx]Sheet!Pivot`, where Excel
    /// writes the name without apostrophes.
    Pivot,
    /// One of the `TitlesOfParts`: the name of a Sheet, or a defined name
    /// after the Sheet that it is of.
    Title,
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
        "lpstr" if within == Within::Titles && element.is(VT_NS, "lpstr") => (Cite::Title, true),
        _ => return None,
    };
    Some(Citation { cite, xstring })
}

/// The attributes of `element` that cite a Sheet.
fn attributes_of(element: &Element<'_>) -> Result<(&'static [&'static str], Citation)> {
    // One with an id cites another Workbook, or a link outside this one.
    let external = || {
        let id = element.attribute(Some(RELATIONSHIPS_NS), "id")?;
        Ok::<_, Error>(id.is_some_and(|id| !id.is_empty()))
    };
    let (names, cite, xstring): (&[_], _, _) = match local(element) {
        "sheet" if element.is(MAIN_NS, "sheet") => (&["name"], Cite::Name, true),
        name @ ("worksheetSource" | "rangeSet" | "dataRef")
            if element.is(MAIN_NS, name) && !external()? =>
        {
            (&["sheet"], Cite::Name, true)
        }
        "hyperlink" if element.is(MAIN_NS, "hyperlink") && !external()? => {
            (&["location"], Cite::Place, true)
        }
        "cfvo" if element.is(MAIN_NS, "cfvo") => (&["val"], Cite::Formula, true),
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

fn local<'a>(element: &'a Element<'_>) -> &'a str {
    let name = element.name();
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

/// The element, open now, that gives a meaning to those in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Within {
    PivotSource,
    Titles,
    Other,
}

/// The text of `<f>` of `text`, given when the first `known` of `renames` were
/// made, after the others; `None` if they do not change it.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`], without the place, for one that cannot be
/// written again.
pub(super) fn rename_formula(
    text: &str,
    renames: &Renames,
    known: usize,
) -> Result<Option<String>> {
    let new = match rename_sheets(text, |name| renames.now(name, known)) {
        Ok(new) => new,
        Err(Unreadable) if renames.is_mentioned(text) => {
            return Err(refused(
                "a Formula that seems to cite a renamed Sheet cannot be read",
            ));
        }
        Err(Unreadable) => None,
    };
    if let Some(new) = &new
        && new.encode_utf16().count() > MAX_FORMULA_UNITS
    {
        return Err(refused(
            "a Formula that cites a renamed Sheet is longer than the 8,192 characters of Excel \
             with the new name",
        ));
    }
    Ok(new)
}

fn refused(why: &str) -> Error {
    Error::new(ErrorKind::EditRefused, why)
}

/// The new names for the texts of a part.
struct Names<'a> {
    renames: &'a Renames,
    /// The Sheets whose title has come: a later one is of something else, as
    /// the titles of the Sheets come first.
    titles: Vec<String>,
}

impl Names<'_> {
    /// `text` with the new names, as the XML has it; `None` if it stays as it
    /// is.
    fn renamed(&mut self, citation: &Citation, text: &str) -> Result<Option<String>> {
        let text = if citation.xstring {
            decode_xstring(text)
        } else {
            Cow::Borrowed(text)
        };
        let renames = self.renames;
        let now = |name: &str| renames.now(name, 0);
        let new = match citation.cite {
            Cite::Formula => rename_formula(&text, renames, 0)?,
            Cite::Place => rename_place(&text, now),
            Cite::Target => {
                let place = text.strip_prefix('#');
                // Excel writes it as it is, other programs with `%20`.
                let new = place.and_then(|place| {
                    rename_place(place, now).or_else(|| rename_place(&unescaped(place)?, now))
                });
                new.map(|new| format!("#{new}"))
            }
            Cite::Name => now(&text).map(str::to_owned),
            Cite::Pivot => {
                let sheet = text.find(']').map_or(0, |end| end + 1);
                let (book, rest) = text.split_at(sheet);
                // The name of the Sheet can have a `!` too.
                let mut ends = rest.match_indices('!');
                ends.find_map(|(end, _)| {
                    let (name, pivot) = rest.split_at(end);
                    Some(format!("{book}{}{pivot}", now(name)?))
                })
            }
            Cite::Title => match now(&text) {
                Some(new) if !self.titles.iter().any(|title| **title == *text) => {
                    self.titles.push(text.clone().into_owned());
                    Some(new.to_owned())
                }
                _ => rename_place(&text, now),
            },
        };
        let new = new.filter(|new| **new != *text);
        Ok(new.map(|new| {
            let mut escaped = String::new();
            if citation.xstring {
                push_xstring(&mut escaped, &new);
            } else {
                push_text(&mut escaped, &new);
            }
            escaped
        }))
    }

    /// The start tag of `element` with the new names in its attributes, if
    /// one changes.
    fn tag(&mut self, element: &Element<'_>) -> Result<Option<String>> {
        let (names, citation) = attributes_of(element)?;
        let mut set = Vec::new();
        for name in names {
            if let Some(value) = element.attribute(None, name)?
                && let Some(new) = self.renamed(&citation, &value)?
            {
                // `&`, `<` and `>` are escaped already.
                let new = new.replace('"', "&quot;");
                let new = new.replace('\t', "&#9;").replace('\n', "&#10;");
                set.push((*name, new));
            }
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
fn unescaped(text: &str) -> Option<String> {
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

/// A text that may take new names, until its element ends.
struct Held {
    citation: Citation,
    text: String,
    raw: Vec<u8>,
}

/// Writes to `out` the part `name` read by `xml` with the new names of
/// `renames`, and says whether something changes; without `out` it stops at
/// the first change. `sheet` is the title of the Sheet that the part is of, if
/// it is one. A part that cannot cite a Sheet is left at its root.
///
/// # Errors
///
/// [`ErrorKind::EditRefused`] for a Formula that cannot be written again,
/// [`ErrorKind::Corrupt`] for a part that cannot be read after its root, and
/// [`ErrorKind::MemoryBudgetExceeded`]; [`ErrorKind::Io`] as writing.
pub(super) fn rename<B: BufRead>(
    mut xml: XmlReader<B, true>,
    name: &str,
    sheet: Option<&str>,
    renames: &Renames,
    out: Option<&mut dyn Write>,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let mut charge = Charge::default();
    let changes = pass(&mut xml, name, sheet, renames, out, &mut charge, budget);
    charge.clear(budget);
    xml.release(budget);
    changes
}

/// `error` with its place: the Cell `at`, or else the part `name`, in the
/// Sheet `sheet` if it is of one.
fn placed(error: Error, name: &str, sheet: Option<&str>, at: Option<(u32, u32)>) -> Error {
    match (sheet, at) {
        (Some(sheet), Some((row, column))) => error.with_location(location(sheet, row, column)),
        (Some(sheet), None) => {
            error.with_location(Location::default().with_sheet(sheet).with_part(name))
        }
        _ => error.at_part(name),
    }
}

fn pass<B: BufRead>(
    xml: &mut XmlReader<B, true>,
    name: &str,
    sheet: Option<&str>,
    renames: &Renames,
    mut out: Option<&mut dyn Write>,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<bool> {
    let looking = out.is_none();
    let mut write = |bytes: &[u8]| match &mut out {
        Some(out) => out
            .write_all(bytes)
            .map_err(|error| Error::io("cannot write a temporary file", error)),
        None => Ok(()),
    };
    let mut names = Names {
        renames,
        titles: Vec::new(),
    };
    let mut depth = 0_usize;
    let mut within = (Within::Other, 0);
    let mut held = None::<Held>;
    // The `r` of the last Cell.
    let mut cell = String::new();
    let mut changes = false;
    loop {
        let event = match xml.next(budget) {
            // Whatever it is, it is not one that cites a Sheet.
            Err(error) if depth == 0 && error.kind() == ErrorKind::Corrupt => return Ok(false),
            event => event?,
        };
        let mut new = None;
        match event {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 1 {
                    let known = ROOTS.iter().any(|(ns, root)| element.is(ns, root));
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
                } else if element.is(EXTENDED_NS, "TitlesOfParts") {
                    within = (Within::Titles, depth);
                } else if element.is(MAIN_NS, "c") {
                    cell.clear();
                    cell.push_str(&element.attribute(None, "r")?.unwrap_or_default());
                }
                let citation = text_of(&element, within.0);
                new = names.tag(&element).map_err(|e| e.at_part(name))?;
                if let Some(citation) = citation {
                    held = Some(Held {
                        citation,
                        text: String::new(),
                        raw: Vec::new(),
                    });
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
                if let Some(held) = held.take() {
                    let new = names.renamed(&held.citation, &held.text);
                    let new = new.map_err(|error| {
                        // Those of a Cell come before the others of the Sheet.
                        let at = parse_reference(cell.trim()).filter(|_| depth == 4);
                        placed(error, name, sheet, at)
                    })?;
                    changes |= new.is_some();
                    write(new.as_deref().map_or(&held.raw, str::as_bytes))?;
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
