//! The list of the Sheets in `docProps/app.xml` of an edited xlsx (spec §9.6):
//! `HeadingPairs` says how many titles of each kind `TitlesOfParts` has, one
//! kind after the other ([ECMA-376-1] §22.2.2.8, §22.2.2.26).

use std::collections::HashSet;
use std::io::BufRead;
use std::ops::Range;

use super::core::EXTENDED_NS;
use super::custom::VT_NS;
use crate::Result;
use crate::memory::{Charge, MemoryBudget};
use crate::xml::push_text;
use crate::xml_reader::{Element, XmlEvent, XmlReader};

/// The two elements with the new Sheets, to write in place of those of the
/// part.
pub(super) struct Titles {
    pub(super) headings: String,
    pub(super) titles: String,
}

/// One of the two elements as the part has it.
#[derive(Default)]
struct Raw {
    text: String,
    charge: Charge,
}

/// Which child of the root is being read.
#[derive(Clone, Copy, PartialEq, Eq)]
enum In {
    Headings,
    Titles,
    Other,
}

/// The list of the part read by `xml` with the worksheets `new` after `old`,
/// those that the file has; `None` if it has no list, or none that lists only
/// worksheets: the names of the kinds are in the language of the program, so
/// only the titles tell which one it is.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) if the part cannot be
/// read, [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if the list does not fit.
pub(super) fn with_sheets<B: BufRead>(
    mut xml: XmlReader<B, true>,
    old: &HashSet<&str>,
    new: &[&str],
    held: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Option<Titles>> {
    let (mut headings, mut titles) = (Raw::default(), Raw::default());
    let mut lists = Charge::default();
    // The place of each count, and what it says.
    let mut counts: Vec<(Range<usize>, Option<usize>)> = Vec::new();
    // Where each title ends, and whether it is of a worksheet.
    let mut ends: Vec<(usize, bool)> = Vec::new();
    // The `size` of the titles, and the name of the element of one.
    let (mut size, mut item) = (None::<usize>, String::new());
    let mut within = In::Other;
    let mut depth = 0_usize;
    // Where the text of the count or of the title being read starts.
    let mut start = None::<usize>;
    let mut text = String::new();
    loop {
        let event = xml.next(budget)?;
        let mut tag = None;
        // The end of a count or of a title.
        let mut ended = false;
        match event {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 2 {
                    within = if element.is(EXTENDED_NS, "HeadingPairs") {
                        In::Headings
                    } else if element.is(EXTENDED_NS, "TitlesOfParts") {
                        In::Titles
                    } else {
                        In::Other
                    };
                }
                let count = within == In::Headings && element.is(VT_NS, "i4");
                let title = within == In::Titles && element.is(VT_NS, "lpstr");
                if within == In::Titles && depth == 3 && element.is(VT_NS, "vector") {
                    let (old, own) = grown(&element, new.len())?;
                    (size, tag) = (old, Some(own));
                }
                if title {
                    element.name().clone_into(&mut item);
                }
                if count || title {
                    start = Some(0);
                    text.clear();
                }
            }
            XmlEvent::Text(piece) => {
                if start.is_some() {
                    lists.push_str(&mut text, &piece, budget)?;
                }
            }
            XmlEvent::End => {
                ended = start.is_some();
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => break,
            XmlEvent::Other => {}
        }
        let raw = match within {
            In::Headings => &mut headings,
            In::Titles => &mut titles,
            In::Other => continue,
        };
        let before = raw.text.len();
        let piece = match &tag {
            Some(tag) => tag.as_str(),
            None => std::str::from_utf8(xml.raw()).unwrap_or_default(),
        };
        raw.charge.push_str(&mut raw.text, piece, budget)?;
        if ended {
            let from = start.take().unwrap_or(before);
            if within == In::Headings {
                let count = (from..before, text.trim().parse().ok());
                lists.push(&mut counts, count, budget)?;
            } else {
                let known = old.contains(text.as_str());
                lists.push(&mut ends, (raw.text.len(), known), budget)?;
            }
        } else if start == Some(0) {
            // After the start tag.
            start = Some(raw.text.len());
        }
        if depth == 1 {
            within = In::Other;
        }
    }
    xml.release(budget);
    let place = place(&counts, &ends).filter(|_| size == Some(ends.len()));
    let found = place.map(|(at, count, end)| {
        let mut added = String::new();
        for name in new {
            added.extend(["<", &item, ">"]);
            push_text(&mut added, name);
            added.extend(["</", &item, ">"]);
        }
        titles.text.insert_str(end, &added);
        let count = count.saturating_add(new.len()).to_string();
        headings.text.replace_range(at, &count);
        Titles {
            headings: headings.text,
            titles: titles.text,
        }
    });
    lists.clear(budget);
    held.absorb(&mut headings.charge);
    held.absorb(&mut titles.charge);
    Ok(found)
}

/// The `size` of the vector `element`, and its start tag with `new` more.
fn grown(element: &Element<'_>, new: usize) -> Result<(Option<usize>, String)> {
    let size = element.attribute(None, "size")?;
    let size = size.and_then(|size| size.trim().parse::<usize>().ok());
    let more = size.unwrap_or(0).saturating_add(new).to_string();
    let mut tag = element.start_tag(&[], &[("size", &more)])?;
    if element.is_self_closing() {
        tag.insert(tag.len() - 1, '/');
    }
    Ok((size, tag))
}

/// The place and the value of the count of the worksheets, and where the last
/// of their titles ends.
fn place(
    counts: &[(Range<usize>, Option<usize>)],
    ends: &[(usize, bool)],
) -> Option<(Range<usize>, usize, usize)> {
    let mut first = 0_usize;
    let mut found = None;
    for (at, count) in counts {
        let count = (*count)?;
        let next = first.checked_add(count)?;
        let titles = ends.get(first..next)?;
        if let Some((end, _)) = titles.last()
            && found.is_none()
            && titles.iter().all(|(_, known)| *known)
        {
            found = Some((at.clone(), count, *end));
        }
        first = next;
    }
    found.filter(|_| first == ends.len())
}
