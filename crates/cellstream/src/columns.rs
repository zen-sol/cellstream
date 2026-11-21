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

/// The most pixels a column has when reading: 255 characters, the most of
/// the API and of Excel (spec §5.4, §9.1).
pub(crate) const MAX_PIXELS: u16 = 1790;

/// Spec §5.4: the characters of a width in pixels, the exact inverse of
/// [`pixels`]: `(px - 5) / 7` from 12 px, `px / 12` below.
pub(crate) fn characters(pixels: u16) -> f64 {
    let pixels = f64::from(pixels);
    if pixels >= 12.0 {
        (pixels - 5.0) / 7.0
    } else {
        pixels / 12.0
    }
}

/// The pixels of an xlsx `width` ([ECMA-376-1] §18.3.1.13, MDW 7 px):
/// `trunc(((256 × width + trunc(128 / 7)) / 256) × 7)`, at most
/// [`MAX_PIXELS`]; `None` for a width that is negative or not finite.
pub(crate) fn xlsx_pixels(width: f64) -> Option<u16> {
    if !width.is_finite() || width < 0.0 {
        return None;
    }
    let pixels = ((256.0 * width + 18.0) / 256.0 * 7.0).trunc();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "pixels is finite, not negative and capped at MAX_PIXELS"
    )]
    let pixels = pixels.min(f64::from(MAX_PIXELS)) as u16;
    Some(pixels)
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

    // Spec §5.4, [ECMA-376-1] §18.3.1.13: the widths Excel saved for the
    // fixture `column-widths-*.xlsx` (README of the fixtures) give back the
    // pixels Excel shows, and the characters it shows.
    #[test]
    fn xlsx_widths_give_the_pixels_excel_shows() {
        for (width, pixels, shown) in [
            (0.0, 0, 0.0),
            (0.855_468_75, 6, 0.5),
            (1.710_937_5, 12, 1.0),
            (2.710_937_5, 19, 2.0),
            (10.710_937_5, 75, 10.0),
            (16.285_156_25, 114, 15.57),
            (50.710_937_5, 355, 50.0),
            (100.710_937_5, 705, 100.0),
            (255.710_937_5, 1790, 255.0),
        ] {
            assert_eq!(xlsx_pixels(width), Some(pixels), "{width}");
            let chars = characters(pixels);
            assert!((chars - shown).abs() < 0.005, "{width}: {chars}");
        }
        // Past 255 characters the width stops at 255 (spec §9.1).
        assert_eq!(xlsx_pixels(300.0), Some(MAX_PIXELS));
        assert_eq!(xlsx_pixels(-1.0), None);
        assert_eq!(xlsx_pixels(f64::NAN), None);
    }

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
