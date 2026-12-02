//! Rectangular ranges of Cells.

use std::fmt;
use std::str::FromStr;

use crate::error::column_name;
use crate::{Error, ErrorKind, Result};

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
/// assert_eq!(range.to_string(), "A1:C2");
/// assert_eq!("a1:c2".parse::<CellRange>().ok(), Some(range));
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

/// A1 notation, such as `A1:C2`, also for a single Cell.
impl fmt::Display for CellRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}{}:{}{}",
            column_name(self.first_column),
            u64::from(self.first_row) + 1,
            column_name(self.last_column),
            u64::from(self.last_row) + 1
        )
    }
}

/// A1 notation, such as `A1:C2` or `A1`, with letters in any case and
/// without `$` or a Sheet name (spec §7.2).
///
/// # Errors
///
/// [`ErrorKind::Usage`] for text that is not A1 notation or a first Cell
/// after the last one; [`ErrorKind::LimitExceeded`] for a column past 65,536
/// or a row past 2^32, the last ones of the API.
impl FromStr for CellRange {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let (first, last) = text.split_once(':').unwrap_or((text, text));
        let (first_row, first_column) = cell(first, text)?;
        let (last_row, last_column) = cell(last, text)?;
        Self::new(first_row, first_column, last_row, last_column).ok_or_else(|| {
            Error::new(
                ErrorKind::Usage,
                format!("the first Cell of \"{text}\" is after the last one"),
            )
        })
    }
}

/// The 0-based row and column of the Cell `text`, such as `b3`, in the range
/// `range`: letters, then a number without leading zeros.
fn cell(text: &str, range: &str) -> Result<(u32, u16)> {
    let leading_zero = text
        .trim_start_matches(|c: char| c.is_ascii_alphabetic())
        .starts_with('0');
    let (row, column) = parse_cell(text).filter(|_| !leading_zero).ok_or_else(|| {
        Error::new(
            ErrorKind::Usage,
            format!("\"{range}\" is not a range in A1 notation, such as A1:C2"),
        )
    })?;
    let column = u16::try_from(column).map_err(|_| {
        Error::new(
            ErrorKind::LimitExceeded,
            format!("a column of \"{range}\" is past column 65,536, the last of the API"),
        )
    })?;
    let row = u32::try_from(row).map_err(|_| {
        Error::new(
            ErrorKind::LimitExceeded,
            format!("a row of \"{range}\" is past row 4,294,967,296, the last of the API"),
        )
    })?;
    Ok((row, column))
}

/// The 0-based row and column of an A1 reference such as `b3`: letters in
/// any case, then a number above zero, also with leading zeros. A row or a
/// column too large saturates, so the caller's limit refuses it.
pub(crate) fn parse_cell(text: &str) -> Option<(u64, u32)> {
    let split = text
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(text.len());
    let (letters, digits) = text.split_at(split);
    if letters.is_empty() || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let column = letters.bytes().fold(0_u32, |n, letter| {
        n.saturating_mul(26)
            .saturating_add(u32::from(letter.to_ascii_uppercase() - b'A') + 1)
    });
    // Only digits past an u64 fail to parse here.
    let row = digits.parse::<u64>().unwrap_or(u64::MAX);
    Some((row.checked_sub(1)?, column - 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(text: &str) -> Result<CellRange> {
        text.parse()
    }

    #[test]
    fn a1_notation_is_read_in_any_case_also_for_a_single_cell() {
        assert_eq!(range("A1:C2").ok(), CellRange::new(0, 0, 1, 2));
        assert_eq!(range("b3").ok(), CellRange::new(2, 1, 2, 1));
        assert_eq!(range("aB10:Ac20").ok(), CellRange::new(9, 27, 19, 28));
        let last = CellRange::new(0, u16::MAX, u32::MAX, u16::MAX);
        assert_eq!(last.and_then(|r| range(&r.to_string()).ok()), last);
    }

    #[test]
    fn what_is_not_a1_notation_is_usage() {
        for text in [
            "", "A", "1", ":", "A0", "A01", "$A$1", "S!A1", "A1:", ":A1", "A1:B2:C3", "C1:A1",
            "A3:A1", " A1", "A1 ", "Ä1", "A+1", "A-1",
        ] {
            assert_eq!(
                range(text).map_err(|e| e.kind()),
                Err(ErrorKind::Usage),
                "{text}"
            );
        }
    }

    #[test]
    fn a_column_or_a_row_past_the_api_is_limit_exceeded() {
        for text in [
            "CRXQ1",
            "A4294967297",
            "A1:A99999999999999999999999",
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAA1",
        ] {
            assert_eq!(
                range(text).map_err(|e| e.kind()),
                Err(ErrorKind::LimitExceeded),
                "{text}"
            );
        }
    }
}
