//! The list of the Sheets in `docProps/app.xml` of an edited xlsx (spec §9.6):
//! `HeadingPairs` says how many titles of each kind `TitlesOfParts` has, one
//! kind after the other ([ECMA-376-1] §22.2.2.8, §22.2.2.26).

use std::collections::{HashMap, HashSet};
use std::io::BufRead;
use std::ops::Range;

use super::core::EXTENDED_NS;
use super::custom::VT_NS;
use super::xstring::{decode_xstring, push_xstring};
use crate::Result;
use crate::formula::{rename_place, split_place};
use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::{Cited, Now, Renames};
use crate::xml_reader::{XmlEvent, XmlReader};

/// The two elements with the Sheets as they are now, to write in place of
/// those of the part.
pub(super) struct Titles {
    pub(super) headings: String,
    pub(super) titles: String,
}

/// The Sheets of the edited Workbook.
pub(super) struct TitledSheets<'a> {
    /// Those of the file that stay, by name, and whether each is a worksheet.
    pub(super) old: HashMap<&'a str, bool>,
    /// The numbers of the removed worksheets of the file.
    pub(super) gone: HashSet<usize>,
    /// The new ones.
    pub(super) new: Vec<&'a str>,
    pub(super) renames: &'a Renames,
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

/// One of the `TitlesOfParts`.
struct Title {
    /// Where its element is, and the text in it.
    element: Range<usize>,
    text: Range<usize>,
    /// It is the name of a worksheet.
    worksheet: bool,
    now: Cited<String>,
}

impl TitledSheets<'_> {
    /// Whether `title` is the name of a worksheet that the file has, and what
    /// it is now; the first of each name is that of the Sheet, not a defined
    /// name, whose titles come after.
    fn now(&self, title: &str, seen: &mut HashSet<String>) -> (bool, Cited<String>) {
        let renames = self.renames;
        let now = renames.now(title, 0);
        let worksheet = match now {
            Some(Now::Gone(number)) => self.gone.contains(&number),
            Some(Now::Named(new)) => self.old.get(new) == Some(&true),
            None => self.old.get(title) == Some(&true),
        };
        let is_sheet = now.is_some() || self.old.contains_key(title);
        if is_sheet && seen.insert(title.to_owned()) {
            let now = match now {
                Some(Now::Gone(_)) => Cited::Gone,
                Some(Now::Named(new)) => Cited::New(new.to_owned()),
                None => Cited::Same,
            };
            return (worksheet, now);
        }
        // A defined name, after its Sheet if it is of one.
        let names = &renames.gone_names;
        let goes = match split_place(title) {
            Some((sheet, name)) => {
                matches!(renames.now(&sheet, 0), Some(Now::Gone(_)))
                    || !names.is_empty() && names.has(name, renames.number(&sheet, 0))
            }
            None => names.has_global(title),
        };
        let now = if goes {
            Cited::Gone
        } else {
            let new = rename_place(title, |sheet| renames.new_name(sheet));
            new.map_or(Cited::Same, Cited::New)
        };
        (worksheet, now)
    }
}

/// The list of the part read by `xml` with the `sheets` as they are now, and
/// without the defined names that go; `None` if nothing changes.
///
/// The names of the kinds are in the language of the program, so only the
/// titles tell which one is that of the worksheets, where the new ones go. In
/// a list that is not of the kinds it says, or without that one if there are
/// new ones, only the names change.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) if the part cannot be
/// read, [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if the list does not fit.
pub(super) fn with_sheets<B: BufRead>(
    mut xml: XmlReader<B, true>,
    sheets: &TitledSheets<'_>,
    held: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Option<Titles>> {
    let (mut headings, mut titles) = (Raw::default(), Raw::default());
    let mut lists = Charge::default();
    // The place of each count, and what it says.
    let mut counts: Vec<(Range<usize>, Option<usize>)> = Vec::new();
    let mut found: Vec<Title> = Vec::new();
    let mut seen = HashSet::new();
    // The `size` of the titles, and the name of the element of one.
    let (mut size, mut item) = (None::<(Range<usize>, usize)>, String::new());
    let mut within = In::Other;
    let mut depth = 0_usize;
    // Where the element of the count or of the title being read starts, and
    // where its text does.
    let mut start = None::<(usize, usize)>;
    let mut text = String::new();
    loop {
        let event = xml.next(budget)?;
        // The start or the end of a count or of a title, or their vector.
        let (mut started, mut ended, mut vector) = (false, false, false);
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
                vector = within == In::Titles && depth == 3 && element.is(VT_NS, "vector");
                if title {
                    element.name().clone_into(&mut item);
                }
                started = count || title;
                if started {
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
        let piece = std::str::from_utf8(xml.raw()).unwrap_or_default();
        raw.charge.push_str(&mut raw.text, piece, budget)?;
        if vector {
            size =
                size_of_vector(piece).map(|(at, size)| (before + at.start..before + at.end, size));
        }
        if ended {
            let (element, from) = start.take().unwrap_or((before, before));
            if within == In::Headings {
                let count = (from..before, text.trim().parse().ok());
                lists.push(&mut counts, count, budget)?;
            } else {
                let (worksheet, now) = sheets.now(&decode_xstring(&text), &mut seen);
                lists.add(budget, 2 * text.len() + now.bytes())?;
                let title = Title {
                    element: element..raw.text.len(),
                    text: from..before,
                    worksheet,
                    now,
                };
                lists.push(&mut found, title, budget)?;
            }
        } else if started {
            start = Some((before, raw.text.len()));
        }
        if depth == 1 {
            within = In::Other;
        }
    }
    xml.release(budget);
    let list = List {
        size: size.filter(|(_, size)| *size == found.len()),
        kinds: kinds(&counts, &found),
        titles: found,
    };
    let new = list.edit(
        &headings.text,
        &titles.text,
        (&item, &sheets.new),
        held,
        budget,
    );
    for charge in [&mut lists, &mut headings.charge, &mut titles.charge] {
        charge.clear(budget);
    }
    new
}

/// The place and the value of the `size` in `tag`, a start tag.
fn size_of_vector(tag: &str) -> Option<(Range<usize>, usize)> {
    let name = tag.match_indices("size").find(|(at, _)| {
        let before = tag.get(..*at).unwrap_or_default();
        before.ends_with(char::is_whitespace)
    })?;
    let rest = tag.get(name.0 + "size".len()..)?;
    let open = rest.find(['"', '\''])?;
    let quote = rest.get(open..=open)?;
    let value = rest.get(open + 1..)?;
    let value = value.get(..value.find(quote)?)?;
    let from = name.0 + "size".len() + open + 1;
    Some((from..from + value.len(), value.trim().parse().ok()?))
}

/// A kind of titles.
struct Kind {
    /// The place of its count.
    count: Range<usize>,
    /// The titles that it has.
    titles: Range<usize>,
}

/// The kinds of the `titles` as `counts` has them; `None` if they are not all
/// of them.
fn kinds(counts: &[(Range<usize>, Option<usize>)], titles: &[Title]) -> Option<Vec<Kind>> {
    let mut first = 0_usize;
    let kinds = counts.iter().map(|(count, value)| {
        let next = first.checked_add((*value)?)?;
        let titles = std::mem::replace(&mut first, next)..next;
        let count = count.clone();
        Some(Kind { count, titles })
    });
    let kinds = kinds.collect::<Option<Vec<_>>>()?;
    (first == titles.len()).then_some(kinds)
}

/// The list of the part.
struct List {
    /// The place of the number of the titles, if it is right.
    size: Option<(Range<usize>, usize)>,
    kinds: Option<Vec<Kind>>,
    titles: Vec<Title>,
}

impl List {
    /// The two elements, `headings` and `titles` in the part, with the titles
    /// as they are now and the worksheets `new`, each in an element `item`.
    fn edit(
        self,
        headings: &str,
        titles: &str,
        (item, new): (&str, &[&str]),
        held: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Option<Titles>> {
        let of_worksheets = |kind: &Kind| {
            let titles = self.titles.get(kind.titles.clone()).unwrap_or_default();
            !titles.is_empty() && titles.iter().all(|title| title.worksheet)
        };
        let kinds = self.kinds.as_deref().unwrap_or_default();
        let worksheets = kinds.iter().position(of_worksheets);
        // Whether titles can come and go.
        let size = self
            .size
            .as_ref()
            .filter(|_| self.kinds.is_some() && (new.is_empty() || worksheets.is_some()));
        let goes = |title: &&Title| size.is_some() && title.now == Cited::Gone;
        let renamed = |title: &Title| matches!(title.now, Cited::New(_));
        let adds = size.is_some() && !new.is_empty();
        if !adds
            && !self
                .titles
                .iter()
                .any(|title| goes(&title) || renamed(title))
        {
            return Ok(None);
        }

        let mut counts = Copied::of(headings);
        let mut list = Copied::of(titles);
        if let Some((at, size)) = size {
            let gone = self.titles.iter().filter(goes).count();
            let size = (size - gone).saturating_add(new.len()).to_string();
            list.replace(at, &size, held, budget)?;
            for (index, kind) in kinds.iter().enumerate() {
                let titles = self.titles.get(kind.titles.clone()).unwrap_or_default();
                let left = titles.len() - titles.iter().filter(goes).count();
                let new = if worksheets == Some(index) {
                    new.len()
                } else {
                    0
                };
                let count = left.saturating_add(new).to_string();
                counts.replace(&kind.count, &count, held, budget)?;
            }
        }
        // The title that the new ones come after.
        let before_new = worksheets.filter(|_| adds).and_then(|at| kinds.get(at));
        let before_new = before_new.and_then(|kind| kind.titles.end.checked_sub(1));
        for (index, title) in self.titles.iter().enumerate() {
            let mut piece = String::new();
            if goes(&title) {
                list.replace(&title.element, "", held, budget)?;
            } else if let Cited::New(new) = &title.now {
                push_xstring(&mut piece, new);
                list.replace(&title.text, &piece, held, budget)?;
            }
            if before_new == Some(index) {
                piece.clear();
                for name in new {
                    piece.extend(["<", item, ">"]);
                    push_xstring(&mut piece, name);
                    piece.extend(["</", item, ">"]);
                }
                let end = title.element.end;
                list.replace(&(end..end), &piece, held, budget)?;
            }
        }
        Ok(Some(Titles {
            headings: counts.end(held, budget)?,
            titles: list.end(held, budget)?,
        }))
    }
}

/// A text copied with changes, in order.
struct Copied<'a> {
    text: &'a str,
    /// How much of it is copied.
    done: usize,
    out: String,
}

impl<'a> Copied<'a> {
    fn of(text: &'a str) -> Self {
        let (done, out) = (0, String::new());
        Self { text, done, out }
    }

    /// Copies up to the start of `at`, then `new` in its place.
    fn replace(
        &mut self,
        at: &Range<usize>,
        new: &str,
        held: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let before = self.text.get(self.done..at.start).unwrap_or_default();
        held.add(budget, before.len() + new.len())?;
        self.out.extend([before, new]);
        self.done = at.end;
        Ok(())
    }

    fn end(mut self, held: &mut Charge, budget: &mut MemoryBudget) -> Result<String> {
        let end = self.text.len();
        self.replace(&(end..end), "", held, budget)?;
        Ok(self.out)
    }
}
