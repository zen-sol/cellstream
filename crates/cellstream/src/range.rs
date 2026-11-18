//! Rectangular ranges of Cells.

/// A rectangle of Cells, from the first row and column to the last ones,
/// inclusive and 0-based.
///
/// # Examples
///
/// ```
/// use cellstream::CellRange;
///
/// // A1:C2
/// let range = CellRange::new(0, 0, 1, 2).unwrap();
/// assert_eq!((range.first_row(), range.last_column()), (0, 2));
/// assert!(CellRange::new(5, 0, 4, 0).is_none());
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CellRange {
    first_row: u32,
    last_row: u32,
    first_column: u16,
    last_column: u16,
}

impl CellRange {
    /// The range from (`first_row`, `first_column`) to (`last_row`,
    /// `last_column`), or `None` if a first index is beyond its last one.
    pub fn new(first_row: u32, first_column: u16, last_row: u32, last_column: u16) -> Option<Self> {
        (first_row <= last_row && first_column <= last_column).then_some(Self {
            first_row,
            last_row,
            first_column,
            last_column,
        })
    }

    /// The first row, 0-based.
    pub fn first_row(self) -> u32 {
        self.first_row
    }

    /// The last row, 0-based and inclusive.
    pub fn last_row(self) -> u32 {
        self.last_row
    }

    /// The first column, 0-based.
    pub fn first_column(self) -> u16 {
        self.first_column
    }

    /// The last column, 0-based and inclusive.
    pub fn last_column(self) -> u16 {
        self.last_column
    }
}
