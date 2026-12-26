//! What a Workbook holds and cellstream does not read, counted by each
//! Reader (spec §6, §9.0; #835).

use std::io::{BufReader, Read, Seek};

use crate::memory::MemoryBudget;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_source::{ZipSource, missing};
use crate::{Error, ErrorKind, Result};

/// A kind of content that cellstream does not read, from
/// [`Reader::unread_contents`](crate::Reader::unread_contents).
///
/// Shapes, buttons and other controls, embedded documents, filters and print
/// settings, such as the images of a page header, are not read either, but
/// no kind stands for them.
///
/// # Examples
///
/// ```
/// use cellstream::UnreadContent;
///
/// fn has_macros(contents: &[(UnreadContent, u64)]) -> bool {
///     contents.iter().any(|&(kind, _)| kind == UnreadContent::Macro)
/// }
/// # let _ = has_macros;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnreadContent {
    /// An image, each time it shows: over the Cells, in a Cell or, in xlsx
    /// and xls, as the background of a Sheet.
    Image,
    /// A chart, on a worksheet or as a Sheet of its own.
    Chart,
    /// A Cell with a comment, or note; one with replies counts once.
    Comment,
    /// The macros of the Workbook, in VBA or in macro sheets, always 1.
    Macro,
    /// A pivot table.
    PivotTable,
    /// A rule of data validation.
    DataValidation,
    /// A rule of conditional formatting.
    ConditionalFormat,
    /// A table; in ods a named database range.
    Table,
    /// A defined name, but for the hidden ones and those of the filters and
    /// of the print settings.
    DefinedName,
}

/// All of them, in the order of the list.
const ALL: [UnreadContent; 9] = [
    UnreadContent::Image,
    UnreadContent::Chart,
    UnreadContent::Comment,
    UnreadContent::Macro,
    UnreadContent::PivotTable,
    UnreadContent::DataValidation,
    UnreadContent::ConditionalFormat,
    UnreadContent::Table,
    UnreadContent::DefinedName,
];

/// How many of each [`UnreadContent`], and the first part that could not be
/// counted.
#[derive(Default)]
pub(crate) struct UnreadCounts {
    counts: [u64; ALL.len()],
    broken: Option<Error>,
}

impl UnreadCounts {
    /// Counts `count` more of `kind`; the macros at most once.
    pub(crate) fn add(&mut self, kind: UnreadContent, count: u64) {
        let sum = &mut self.counts[kind as usize];
        *sum = sum.saturating_add(count);
        if kind == UnreadContent::Macro {
            *sum = (*sum).min(1);
        }
    }

    /// What `read` gives; nothing if it is `Corrupt`, so that the other parts
    /// still count, and the first such error is kept.
    pub(crate) fn keep_broken<T: Default>(&mut self, read: Result<T>) -> Result<T> {
        match read {
            Err(error) if error.kind() == ErrorKind::Corrupt => {
                self.broken.get_or_insert(error);
                Ok(T::default())
            }
            read => read,
        }
    }

    /// The kinds that are there, with their counts.
    ///
    /// # Errors
    ///
    /// `Corrupt` if a part could not be counted.
    pub(crate) fn into_list(mut self) -> Result<Vec<(UnreadContent, u64)>> {
        match self.broken.take() {
            Some(error) => Err(error),
            None => Ok(self.into_partial().0),
        }
    }

    /// The kinds that were found, with their counts, and whether a part could
    /// not be counted.
    pub(crate) fn into_partial(self) -> (Vec<(UnreadContent, u64)>, bool) {
        let list = ALL
            .into_iter()
            .zip(self.counts)
            .filter(|&(_, count)| count > 0)
            .collect();
        (list, self.broken.is_some())
    }
}

/// The namespace of the alternatives of a part ([ECMA-376-1] Part 3 §10).
const COMPATIBILITY_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

/// Calls `visit` with each element of the part `part`, and with what is
/// inside it if `visit` says so; never inside an `mc:Fallback`, which repeats
/// its `mc:Choice`.
///
/// # Errors
///
/// `Corrupt` for a part that is missing, or broken after the elements already
/// visited, `MemoryBudgetExceeded` for an event that does not fit, `Io` if
/// reading fails, and those of `visit`.
pub(crate) fn each_element<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    part: &str,
    budget: &mut MemoryBudget,
    mut visit: impl FnMut(&Element<'_>, &mut MemoryBudget) -> Result<bool>,
) -> Result<()> {
    let entry = zip.entry(part)?.ok_or_else(|| missing(part))?;
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let read = (|| {
        // The elements open inside one that `visit` left out, itself too.
        let mut skipped = 0_usize;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(_) if skipped > 0 => skipped += 1,
                XmlEvent::Start(element) => {
                    if element.is(COMPATIBILITY_NS, "Fallback") || !visit(&element, budget)? {
                        skipped = 1;
                    }
                }
                XmlEvent::End => skipped = skipped.saturating_sub(1),
                XmlEvent::Eof => return Ok(()),
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
    })();
    xml.release(budget);
    read
}
