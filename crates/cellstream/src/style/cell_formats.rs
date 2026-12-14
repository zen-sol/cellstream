//! The cell formats (XF) and the custom Number Formats of the Writers of xls
//! and xlsx, the same logic on the XF of each File Format.
//!
//! Cell formats are deduplicated while Styles are registered. The cell
//! format of a Date, `DateTime` or Duration written with a Style that has no
//! Number Format is derived lazily, with the built-in format 14, 22 or 46
//! (spec §5.1).

use std::collections::HashMap;
use std::hash::Hash;

use crate::error::fit;
use crate::memory::MemoryBudget;
use crate::number_format::{self, FIRST_CUSTOM_FORMAT};
use crate::{Error, ErrorKind, Result, StyleId};

/// The cell format of a File Format.
pub(crate) trait CellFormat: Copy + Eq + Hash {
    /// The same cell format with the Number Format `format`.
    #[must_use]
    fn with_format(self, format: u16) -> Self;
}

/// What [`XfTable::xf`] found: the index `I` of a cell format, or a date
/// cell format `X` to add.
pub(crate) enum XfLookup<X, I> {
    Found(I),
    New(X),
    Unknown,
}

/// The cell format of one registered Style.
#[derive(Debug, Clone, Copy)]
struct StyleXf<X, I> {
    xf: I,
    data: X,
    explicit_format: bool,
}

/// The cell formats `X`, with indices `I`, of one Workbook being written.
pub(crate) struct XfTable<X, I> {
    /// The index of the first cell format, the default.
    first: usize,
    /// The most cell formats, the default included.
    max: usize,
    /// Estimated bytes of one entry in the Memory Budget.
    entry: usize,
    xfs: Vec<X>,
    ids: HashMap<X, I>,
    /// One entry per [`StyleId`], in order.
    by_style: Vec<StyleXf<X, I>>,
    /// Cell formats of dates written with a Style without Number Format.
    date_xfs: HashMap<(StyleId, u16), I>,
}

impl<X: CellFormat, I: Copy + TryFrom<usize> + Into<u32>> XfTable<X, I> {
    /// The table with only `default`, the cell format of [`StyleId`] 0, at
    /// index `first`; at most `max` cell formats, the default included; an
    /// entry counts `entry` bytes in the Memory Budget.
    pub(crate) fn new(default: X, first: I, max: usize, entry: usize) -> Self {
        Self {
            first: usize::try_from(first.into()).unwrap_or(usize::MAX),
            max,
            entry,
            xfs: vec![default],
            ids: HashMap::from([(default, first)]),
            by_style: vec![StyleXf {
                xf: first,
                data: default,
                explicit_format: false,
            }],
            date_xfs: HashMap::new(),
        }
    }

    /// The cell formats, the default first.
    pub(crate) fn xfs(&self) -> &[X] {
        &self.xfs
    }

    pub(crate) fn contains(&self, data: &X) -> bool {
        self.ids.contains_key(data)
    }

    /// The index of the cell format `data`: its own if it exists, the next
    /// one otherwise. Nothing changes. The caller checked that there is room.
    pub(crate) fn index_of(&self, data: X) -> Result<I> {
        match self.ids.get(&data) {
            Some(&xf) => Ok(xf),
            None => self.next_xf(0),
        }
    }

    /// The index the cell format added `position`-th from now will have.
    pub(crate) fn next_xf(&self, position: usize) -> Result<I> {
        fit(
            self.first + self.xfs.len() + position,
            "the index of a cell format",
        )
    }

    /// Room for `count` more cell formats.
    pub(crate) fn has_room_for(&self, count: usize) -> bool {
        self.xfs.len() + count <= self.max
    }

    /// Adds the cell format `data` with the index
    /// [`index_of`](Self::index_of) gave, if it is new.
    fn intern(&mut self, data: X, xf: I) {
        if self.ids.contains_key(&data) {
            return;
        }
        self.xfs.push(data);
        self.ids.insert(data, xf);
    }

    /// Adds the cell format `data` of the next [`StyleId`], with the index
    /// [`index_of`](Self::index_of) gave; `explicit_format` if the Style has
    /// a Number Format.
    pub(crate) fn add_style(&mut self, data: X, xf: I, explicit_format: bool) {
        self.intern(data, xf);
        self.by_style.push(StyleXf {
            xf,
            data,
            explicit_format,
        });
    }

    /// The cell format of a Cell with `style`; `date_format` is the built-in
    /// format of a date Value, used when the Style has no Number Format.
    pub(crate) fn xf(&self, style: StyleId, date_format: Option<u16>) -> XfLookup<X, I> {
        let Some(entry) = style.index().and_then(|index| self.by_style.get(index)) else {
            return XfLookup::Unknown;
        };
        match date_format {
            Some(format) if !entry.explicit_format => {
                if let Some(&xf) = self.date_xfs.get(&(style, format)) {
                    return XfLookup::Found(xf);
                }
                let data = entry.data.with_format(format);
                match self.ids.get(&data) {
                    Some(&xf) => XfLookup::Found(xf),
                    None => XfLookup::New(data),
                }
            }
            _ => XfLookup::Found(entry.xf),
        }
    }

    /// Adds the date cell format of `style` and `format`, already looked up,
    /// counting it in `budget`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if it does not fit; nothing is
    /// added.
    pub(crate) fn add_date_xf(
        &mut self,
        style: StyleId,
        format: u16,
        data: X,
        budget: &mut MemoryBudget,
    ) -> Result<I> {
        let xf = self.index_of(data)?;
        budget.reserve(self.entry * 2)?;
        self.intern(data, xf);
        self.date_xfs.insert((style, format), xf);
        Ok(xf)
    }

    /// The index and the cell format of every registered Style, in order.
    #[cfg(test)]
    pub(crate) fn styles(&self) -> Vec<(I, X)> {
        self.by_style.iter().map(|s| (s.xf, s.data)).collect()
    }
}

/// The custom Number Formats of one Workbook being written.
pub(crate) struct CustomFormats {
    formats: Vec<(u16, String)>,
    ids: HashMap<String, u16>,
    max: usize,
    /// The File Format, in the errors.
    file: &'static str,
}

impl CustomFormats {
    /// No custom format yet; at most `max` of them in `file`.
    pub(crate) fn new(max: usize, file: &'static str) -> Self {
        Self {
            formats: Vec::new(),
            ids: HashMap::new(),
            max,
            file,
        }
    }

    /// The identifier and the text of every custom format, in order.
    pub(crate) fn formats(&self) -> &[(u16, String)] {
        &self.formats
    }

    /// The Number Format of a Style: its text if it is a new custom format,
    /// and its identifier; 0, General, without a format (spec §5.3.1).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] beyond the custom formats of the File
    /// Format, or the errors of [`number_format::for_writing`].
    pub(crate) fn plan(&self, format: Option<&str>) -> Result<(Option<String>, u16)> {
        let Some(text) = format else {
            return Ok((None, 0));
        };
        if let Some(id) = number_format::for_writing(text)? {
            return Ok((None, id));
        }
        if let Some(&id) = self.ids.get(text) {
            return Ok((None, id));
        }
        if self.formats.len() >= self.max {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!(
                    "more than {} custom number formats in {}",
                    self.max, self.file
                ),
            ));
        }
        let id = FIRST_CUSTOM_FORMAT + u16::try_from(self.formats.len()).unwrap_or(0);
        Ok((Some(text.to_owned()), id))
    }

    /// Adds the custom format `text` with the identifier
    /// [`plan`](Self::plan) gave.
    pub(crate) fn add(&mut self, id: u16, text: String) {
        self.ids.insert(text.clone(), id);
        self.formats.push((id, text));
    }
}
