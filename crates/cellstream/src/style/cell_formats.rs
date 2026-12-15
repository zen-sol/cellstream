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
use crate::{Error, ErrorKind, Format, Result, StyleId};

/// The cell format of a File Format.
pub(crate) trait CellFormat: Copy + Eq + Hash {
    /// The same cell format with the Number Format `format`.
    #[must_use]
    fn with_format(self, format: u16) -> Self;
}

/// What [`CellFormatTable::cell_format`] found: the index `I` of a cell format, or a date
/// cell format `X` to add.
pub(crate) enum CellFormatLookup<X, I> {
    Found(I),
    New(X),
    Unknown,
}

/// The cell format of one registered Style.
#[derive(Debug, Clone, Copy)]
struct StyleCellFormat<X, I> {
    index: I,
    data: X,
    explicit_format: bool,
}

/// The cell formats `X`, with indices `I`, of one Workbook being written.
pub(crate) struct CellFormatTable<X, I> {
    /// The index of the first cell format, the default.
    first: usize,
    /// The most cell formats, the default included.
    max: usize,
    /// Estimated bytes of one entry in the Memory Budget.
    entry: usize,
    cell_formats: Vec<X>,
    ids: HashMap<X, I>,
    /// One entry per [`StyleId`], in order.
    by_style: Vec<StyleCellFormat<X, I>>,
    /// Cell formats of dates written with a Style without Number Format.
    date_cell_formats: HashMap<(StyleId, u16), I>,
}

impl<X: CellFormat, I: Copy + TryFrom<usize> + Into<u32>> CellFormatTable<X, I> {
    /// The table with only `default`, the cell format of [`StyleId`] 0, at
    /// index `first`; at most `max` cell formats, the default included; an
    /// entry counts `entry` bytes in the Memory Budget.
    pub(crate) fn new(default: X, first: I, max: usize, entry: usize) -> Self {
        Self {
            // A u32 fits a usize on every target of the crate: never taken.
            first: usize::try_from(first.into()).unwrap_or(usize::MAX),
            max,
            entry,
            cell_formats: vec![default],
            ids: HashMap::from([(default, first)]),
            by_style: vec![StyleCellFormat {
                index: first,
                data: default,
                explicit_format: false,
            }],
            date_cell_formats: HashMap::new(),
        }
    }

    /// The cell formats, the default first.
    pub(crate) fn cell_formats(&self) -> &[X] {
        &self.cell_formats
    }

    pub(crate) fn contains(&self, data: &X) -> bool {
        self.ids.contains_key(data)
    }

    /// The index of the cell format `data`: its own if it exists, the next
    /// one otherwise. Nothing changes. The caller checked that there is room.
    pub(crate) fn index_of(&self, data: X) -> Result<I> {
        match self.ids.get(&data) {
            Some(&index) => Ok(index),
            None => self.next_index(0),
        }
    }

    /// The index the cell format added `position`-th from now will have.
    pub(crate) fn next_index(&self, position: usize) -> Result<I> {
        fit(
            self.first + self.cell_formats.len() + position,
            "the index of a cell format",
        )
    }

    /// Room for `count` more cell formats.
    pub(crate) fn has_room_for(&self, count: usize) -> bool {
        self.cell_formats.len() + count <= self.max
    }

    /// Adds the cell format `data` with the index
    /// [`index_of`](Self::index_of) gave, if it is new.
    fn intern(&mut self, data: X, index: I) {
        if self.ids.contains_key(&data) {
            return;
        }
        self.cell_formats.push(data);
        self.ids.insert(data, index);
    }

    /// Adds the cell format `data` of the next [`StyleId`], with the index
    /// [`index_of`](Self::index_of) gave; `explicit_format` if the Style has
    /// a Number Format.
    pub(crate) fn add_style(&mut self, data: X, index: I, explicit_format: bool) {
        self.intern(data, index);
        self.by_style.push(StyleCellFormat {
            index,
            data,
            explicit_format,
        });
    }

    /// The cell format of a Cell with `style`; `date_format` is the built-in
    /// format of a date Value, used when the Style has no Number Format.
    pub(crate) fn cell_format(
        &self,
        style: StyleId,
        date_format: Option<u16>,
    ) -> CellFormatLookup<X, I> {
        let Some(entry) = style.index().and_then(|index| self.by_style.get(index)) else {
            return CellFormatLookup::Unknown;
        };
        match date_format {
            Some(format) if !entry.explicit_format => {
                if let Some(&index) = self.date_cell_formats.get(&(style, format)) {
                    return CellFormatLookup::Found(index);
                }
                let data = entry.data.with_format(format);
                match self.ids.get(&data) {
                    Some(&index) => CellFormatLookup::Found(index),
                    None => CellFormatLookup::New(data),
                }
            }
            _ => CellFormatLookup::Found(entry.index),
        }
    }

    /// Adds the date cell format of `style` and `format`, already looked up,
    /// counting it in `budget`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if it does not fit; nothing is
    /// added.
    pub(crate) fn add_date_cell_format(
        &mut self,
        style: StyleId,
        format: u16,
        data: X,
        budget: &mut MemoryBudget,
    ) -> Result<I> {
        let index = self.index_of(data)?;
        budget.reserve(self.entry * 2)?;
        self.intern(data, index);
        self.date_cell_formats.insert((style, format), index);
        Ok(index)
    }

    /// The index and the cell format of every registered Style, in order.
    #[cfg(test)]
    pub(crate) fn styles(&self) -> Vec<(I, X)> {
        self.by_style.iter().map(|s| (s.index, s.data)).collect()
    }
}

/// The custom Number Formats of one Workbook being written.
pub(crate) struct CustomFormats {
    formats: Vec<(u16, String)>,
    ids: HashMap<String, u16>,
    max: usize,
    /// The File Format, in the errors.
    file: Format,
}

impl CustomFormats {
    /// No custom format yet; at most `max` of them in `file`.
    pub(crate) fn new(max: usize, file: Format) -> Self {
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
                    self.max,
                    self.file.extension()
                ),
            ));
        }
        let id = fit(
            usize::from(FIRST_CUSTOM_FORMAT) + self.formats.len(),
            "the identifier of a number format",
        )?;
        Ok((Some(text.to_owned()), id))
    }

    /// Adds the custom format `text` with the identifier
    /// [`plan`](Self::plan) gave.
    pub(crate) fn add(&mut self, id: u16, text: String) {
        self.ids.insert(text.clone(), id);
        self.formats.push((id, text));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cell format with a font and a Number Format.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    struct Toy {
        font: u8,
        format: u16,
    }

    impl CellFormat for Toy {
        fn with_format(self, format: u16) -> Self {
            Self { format, ..self }
        }
    }

    const PLAIN: Toy = Toy { font: 0, format: 0 };
    const BOLD: Toy = Toy { font: 1, format: 0 };

    /// A table whose default is at index 15, as in xls, with room for 4.
    fn table() -> CellFormatTable<Toy, u16> {
        CellFormatTable::new(PLAIN, 15, 4, 64)
    }

    fn style(index: u32) -> StyleId {
        StyleId::from_test(index)
    }

    // A Style with the cell format of another one shares its index.
    #[test]
    fn equal_cell_formats_share_an_index() {
        let mut table = table();
        let bold = table.index_of(BOLD).unwrap();
        table.add_style(BOLD, bold, false);
        let again = table.index_of(BOLD).unwrap();
        table.add_style(BOLD, again, false);
        assert_eq!((bold, again), (16, 16));
        assert_eq!(table.cell_formats(), [PLAIN, BOLD]);
        assert!(matches!(
            table.cell_format(style(2), None),
            CellFormatLookup::Found(16)
        ));
        assert!(matches!(
            table.cell_format(style(3), None),
            CellFormatLookup::Unknown
        ));
    }

    // Spec §5.1: a date with a Style without Number Format gets the
    // built-in format, in a cell format added once and counted; a Style
    // with a Number Format keeps its own.
    #[test]
    fn date_cell_formats_are_derived_once() {
        let mut table = table();
        let explicit = Toy { font: 1, format: 2 };
        let index = table.index_of(explicit).unwrap();
        table.add_style(explicit, index, true);
        assert!(matches!(
            table.cell_format(style(1), Some(14)),
            CellFormatLookup::Found(16)
        ));
        let CellFormatLookup::New(date) = table.cell_format(StyleId::DEFAULT, Some(14)) else {
            panic!("the date cell format is new")
        };
        assert_eq!(
            date,
            Toy {
                font: 0,
                format: 14
            }
        );
        let mut budget = crate::memory::budget();
        let used = budget.used();
        let added = table
            .add_date_cell_format(StyleId::DEFAULT, 14, date, &mut budget)
            .unwrap();
        assert_eq!(added, 17);
        assert_eq!(budget.used() - used, 128);
        assert!(matches!(
            table.cell_format(StyleId::DEFAULT, Some(14)),
            CellFormatLookup::Found(17)
        ));
        assert!(table.has_room_for(1));
        assert!(!table.has_room_for(2));
        assert_eq!(table.next_index(1).unwrap(), 19);
    }

    // Spec §5.3.1: General is 0, a built-in format keeps its identifier, a
    // custom one gets the next from 164, once, up to the most of the File
    // Format.
    #[test]
    fn custom_formats_are_numbered_from_164() {
        let mut formats = CustomFormats::new(1, Format::Xls);
        assert_eq!(formats.plan(None).unwrap(), (None, 0));
        assert_eq!(formats.plan(Some("0.00%")).unwrap(), (None, 10));
        let (text, id) = formats.plan(Some("0.000")).unwrap();
        assert_eq!((text.as_deref(), id), (Some("0.000"), 164));
        formats.add(id, "0.000".to_owned());
        assert_eq!(formats.plan(Some("0.000")).unwrap(), (None, 164));
        assert_eq!(formats.formats(), [(164, "0.000".to_owned())]);
        let error = formats.plan(Some("0.0000")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert!(error.to_string().contains("in xls"), "{error}");
    }
}
