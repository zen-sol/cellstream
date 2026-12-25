//! Column widths in characters, shared by the writers (spec §5.4).

use crate::grid::Grid;
use crate::{Error, ErrorKind, Location, Result, SheetOptions};

/// Spec §5.4: widths from 0 to 255 characters, columns inside `grid` and
/// given once.
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] for a column beyond the grid;
/// [`ErrorKind::InvalidValue`] for a width that is not a number from 0 to
/// 255; [`ErrorKind::Usage`] for a column given twice.
fn check_widths(widths: &[(u16, f64)], grid: Grid) -> Result<()> {
    // The first index that repeats an earlier column, by sorting (column,
    // index) pairs: O(n log n) on the 16,384 columns of a grid.
    let mut sorted: Vec<(u16, usize)> = widths
        .iter()
        .enumerate()
        .map(|(i, &(column, _))| (column, i))
        .collect();
    sorted.sort_unstable();
    let repeat = sorted
        .windows(2)
        .filter(|pair| pair[0].0 == pair[1].0)
        .map(|pair| pair[1].1)
        .min();
    for (i, &(column, width)) in widths.iter().enumerate() {
        let at = Location::default().with_column(column);
        if column > grid.last_column {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("column beyond {}", grid.name),
            )
            .with_location(at));
        }
        if !(0.0..=255.0).contains(&width) {
            return Err(Error::new(
                ErrorKind::InvalidValue,
                format!("column width {width} is not a number of characters from 0 to 255"),
            )
            .with_location(at));
        }
        if repeat == Some(i) {
            return Err(Error::new(ErrorKind::Usage, "column width given twice").with_location(at));
        }
    }
    Ok(())
}

/// Checks the widths of `options` on `grid`; the pixels of its default
/// width, [`DEFAULT_PIXELS`] when it has none.
///
/// # Errors
///
/// Those of [`check_widths`]; [`ErrorKind::InvalidValue`] for a default
/// width that is not a number from 0 to 255.
pub(crate) fn check_options(options: SheetOptions<'_>, grid: Grid) -> Result<u16> {
    check_widths(options.column_widths, grid)?;
    match options.default_column_width {
        None => Ok(DEFAULT_PIXELS),
        Some(width) if (0.0..=255.0).contains(&width) => Ok(pixels(width)),
        Some(width) => Err(Error::new(
            ErrorKind::InvalidValue,
            format!("default column width {width} is not a number of characters from 0 to 255"),
        )),
    }
}

/// The width of a column when its Sheet says nothing else: 8.43
/// characters, 64 px.
pub(crate) const DEFAULT_PIXELS: u16 = 64;

/// The Maximum Digit Width of the default font, in pixels (spec §5.4).
pub(crate) const DIGIT_PIXELS: u16 = 7;
const DIGIT: f64 = DIGIT_PIXELS as f64;

/// The padding of a column from 1 character up, in pixels (spec §5.4).
const PADDING_PIXELS: f64 = 5.0;

/// The pixels of a column 1 character wide, below which a width has no
/// padding (spec §5.4).
const ONE_CHARACTER_PIXELS: f64 = DIGIT + PADDING_PIXELS;

/// Spec §5.4: pixels of a width in characters, with a Maximum Digit Width
/// of 7 px: `round(chars × 7) + 5` from 1 character, `round(chars × 12)`
/// below.
pub(crate) fn pixels(chars: f64) -> u16 {
    let px = if chars >= 1.0 {
        (chars * DIGIT).round() + PADDING_PIXELS
    } else {
        (chars * ONE_CHARACTER_PIXELS).round()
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
    if pixels >= ONE_CHARACTER_PIXELS {
        (pixels - PADDING_PIXELS) / DIGIT
    } else {
        pixels / ONE_CHARACTER_PIXELS
    }
}

/// The pixels of a width as xlsx stores it, and xls in 1/256 of a
/// character ([ECMA-376-1] §18.3.1.13, MDW 7 px):
/// `trunc(((256 × width + trunc(128 / 7)) / 256) × 7)`, at most
/// [`MAX_PIXELS`]; `None` for a width that is negative or not finite.
pub(crate) fn stored_width_pixels(width: f64) -> Option<u16> {
    if !width.is_finite() || width < 0.0 {
        return None;
    }
    let half_digit = (128.0 / DIGIT).trunc();
    let pixels = ((256.0 * width + half_digit) / 256.0 * DIGIT).trunc();
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "pixels is finite, not negative and capped at MAX_PIXELS"
    )]
    let pixels = pixels.min(f64::from(MAX_PIXELS)) as u16;
    Some(pixels)
}

/// Spec §5.4: a width in pixels as xlsx and xls write it, in 1/256 of a
/// character, padding included: `trunc(px / MDW × 256)`, MDW 7 px.
pub(crate) fn width_256ths(pixels: u16) -> u32 {
    u32::from(pixels) * 256 / u32::from(DIGIT_PIXELS)
}

/// The pixels of a default width of `chars` whole characters, without the
/// precise one (spec §5.4; `baseColWidth` of xlsx, `DefColWidth` of xls): as
/// Excel, `chars × 7 + 5` rounded up to a multiple of 8, at most
/// [`MAX_PIXELS`].
pub(crate) fn base_width_pixels(chars: u16) -> u16 {
    let pixels = (u32::from(chars) * u32::from(DIGIT_PIXELS) + 5).next_multiple_of(8);
    u16::try_from(pixels).map_or(MAX_PIXELS, |pixels| pixels.min(MAX_PIXELS))
}

/// The columns of `widths` that differ from `default`, the pixels of the
/// others, as (first column, last column, pixels) runs: adjacent columns of
/// the same width share a run.
pub(crate) fn runs(widths: &[(u16, f64)], default: u16) -> Vec<(u16, u16, u16)> {
    let mut columns: Vec<(u16, u16)> = widths
        .iter()
        .filter_map(|&(column, chars)| {
            let px = pixels(chars);
            (px != default).then_some((column, px))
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
    use crate::grid::{GRID, MAX_COLUMN};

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
            assert_eq!(stored_width_pixels(width), Some(pixels), "{width}");
            // Written back, the pixels give the width Excel saved.
            assert_eq!(f64::from(width_256ths(pixels)) / 256.0, width);
            let chars = characters(pixels);
            assert!((chars - shown).abs() < 0.005, "{width}: {chars}");
        }
        // Past 255 characters the width stops at 255 (spec §9.1).
        assert_eq!(stored_width_pixels(300.0), Some(MAX_PIXELS));
        assert_eq!(stored_width_pixels(-1.0), None);
        assert_eq!(stored_width_pixels(f64::NAN), None);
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
        assert_eq!(
            runs(&widths, DEFAULT_PIXELS),
            [(0, 1, 75), (3, 4, 75), (6, 6, 0)]
        );
        // Another default: the columns of 64 px stay, its own go.
        assert_eq!(runs(&widths, 75), [(2, 2, 64), (6, 6, 0)]);
    }

    #[test]
    fn widths_are_checked() {
        check_widths(&[(MAX_COLUMN, 0.0), (0, 255.0)], GRID).unwrap();
        let kind = |widths: &[(u16, f64)]| check_widths(widths, GRID).unwrap_err().kind();
        assert_eq!(kind(&[(MAX_COLUMN + 1, 1.0)]), ErrorKind::LimitExceeded);
        assert_eq!(kind(&[(0, -1.0)]), ErrorKind::InvalidValue);
        assert_eq!(kind(&[(0, f64::NAN)]), ErrorKind::InvalidValue);
        assert_eq!(kind(&[(0, 1.0), (0, 2.0)]), ErrorKind::Usage);
    }

    // Spec §5.4: the widths are checked in the order given, so the first
    // wrong one is the error, and a repeat is wrong where it comes again.
    #[test]
    fn the_first_wrong_width_in_order_is_the_error() {
        let error = |widths: &[(u16, f64)]| {
            let error = check_widths(widths, GRID).unwrap_err();
            (error.kind(), error.location().column())
        };
        let widths: Vec<(u16, f64)> = (0..2_000).rev().map(|c| (c, 1.0)).collect();
        check_widths(&widths, GRID).unwrap();
        let repeated = [(9, 1.0), (4, 1.0), (7, 1.0), (4, 2.0), (9, -1.0)];
        assert_eq!(error(&repeated), (ErrorKind::Usage, Some(4)));
        let wrong_first = [(9, 1.0), (4, 1.0), (7, -1.0), (4, 2.0), (9, 2.0)];
        assert_eq!(error(&wrong_first), (ErrorKind::InvalidValue, Some(7)));
        let both = [(3, 1.0), (3, -1.0)];
        assert_eq!(error(&both), (ErrorKind::InvalidValue, Some(3)));
    }
}
