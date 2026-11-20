//! Column widths in characters, shared by the writers (spec §5.4).

use crate::{Error, ErrorKind, Location, Result};

/// Spec §5.4: widths from 0 to 255 characters, columns up to `last_column`
/// and given once; `grid` names the columns of the File Format in the
/// message, such as "the 256 columns of xls".
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] for a column beyond the grid;
/// [`ErrorKind::InvalidValue`] for a width that is not a number from 0 to
/// 255; [`ErrorKind::Usage`] for a column given twice.
pub(crate) fn check_widths(widths: &[(u16, f64)], last_column: u16, grid: &str) -> Result<()> {
    for (i, &(column, width)) in widths.iter().enumerate() {
        let at = Location::default().with_column(column);
        if column > last_column {
            return Err(
                Error::new(ErrorKind::LimitExceeded, format!("column beyond {grid}"))
                    .with_location(at),
            );
        }
        if !(0.0..=255.0).contains(&width) {
            return Err(Error::new(
                ErrorKind::InvalidValue,
                format!("column width {width} is not a number of characters from 0 to 255"),
            )
            .with_location(at));
        }
        if widths[..i].iter().any(|&(other, _)| other == column) {
            return Err(Error::new(ErrorKind::Usage, "column width given twice").with_location(at));
        }
    }
    Ok(())
}

/// The width of the columns no writer writes: 8.43 characters, 64 px.
pub(crate) const DEFAULT_PIXELS: u16 = 64;

/// Spec §5.4: pixels of a width in characters, with a Maximum Digit Width
/// of 7 px: `round(chars × 7) + 5` from 1 character, `round(chars × 12)`
/// below.
pub(crate) fn pixels(chars: f64) -> u16 {
    let px = if chars >= 1.0 {
        (chars * 7.0).round() + 5.0
    } else {
        (chars * 12.0).round()
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "chars is validated to 0..=255, so px is 0..=1790"
    )]
    let px = px as u16;
    px
}

/// The columns of `widths` that differ from the default, as (first column,
/// last column, pixels) runs: adjacent columns of the same width share a
/// run.
pub(crate) fn runs(widths: &[(u16, f64)]) -> Vec<(u16, u16, u16)> {
    let mut columns: Vec<(u16, u16)> = widths
        .iter()
        .filter_map(|&(column, chars)| {
            let px = pixels(chars);
            (px != DEFAULT_PIXELS).then_some((column, px))
        })
        .collect();
    columns.sort_unstable();
    let mut runs: Vec<(u16, u16, u16)> = Vec::new();
    for (column, px) in columns {
        match runs.last_mut() {
            Some((_, last, run_px)) if *last + 1 == column && *run_px == px => *last = column,
            _ => runs.push((column, column, px)),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_join_adjacent_equal_widths_and_skip_the_default() {
        let widths = [
            (4, 10.0),
            (0, 10.0),
            (1, 10.0),
            (2, 8.43),
            (3, 10.0),
            (6, 0.0),
        ];
        assert_eq!(runs(&widths), [(0, 1, 75), (3, 4, 75), (6, 6, 0)]);
    }

    #[test]
    fn widths_are_checked() {
        check_widths(&[(255, 0.0), (0, 255.0)], 255, "the 256 columns of xls").unwrap();
        let kind = |widths: &[(u16, f64)]| check_widths(widths, 255, "x").unwrap_err().kind();
        assert_eq!(kind(&[(256, 1.0)]), ErrorKind::LimitExceeded);
        assert_eq!(kind(&[(0, -1.0)]), ErrorKind::InvalidValue);
        assert_eq!(kind(&[(0, f64::NAN)]), ErrorKind::InvalidValue);
        assert_eq!(kind(&[(0, 1.0), (0, 2.0)]), ErrorKind::Usage);
    }
}
