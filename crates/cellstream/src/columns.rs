//! Column widths in characters, shared by the writers (spec §5.4).

use crate::grid::Grid;
use crate::reader::WidthRange;
use crate::{Error, ErrorKind, Font, Location, Result, SheetOptions};

/// The frozen panes of a Sheet: how many rows and columns stay; the public
/// API takes and gives them as `(rows, columns)`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FrozenPanes {
    pub(crate) rows: u32,
    pub(crate) columns: u16,
}

impl From<FrozenPanes> for (u32, u16) {
    fn from(panes: FrozenPanes) -> Self {
        (panes.rows, panes.columns)
    }
}

/// [`check_new_widths`] of a new Sheet, where every column given has one.
fn check_widths(widths: &[(u16, f64)], grid: Grid) -> Result<()> {
    check_new_widths(
        widths.iter().map(|&(column, width)| (column, Some(width))),
        grid,
    )
}

/// Spec §5.4: widths from 0 to 255 characters, columns inside `grid` and
/// given once; `None` is the default width of the Sheet (spec §9.6).
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] for a column beyond the grid;
/// [`ErrorKind::InvalidValue`] for a width that is not a number from 0 to
/// 255; [`ErrorKind::Usage`] for a column given twice.
pub(crate) fn check_new_widths(
    widths: impl Iterator<Item = (u16, Option<f64>)> + Clone,
    grid: Grid,
) -> Result<()> {
    // The first index that repeats an earlier column, by sorting (column,
    // index) pairs: O(n log n) on the 16,384 columns of a grid.
    let mut sorted: Vec<(u16, usize)> = widths
        .clone()
        .enumerate()
        .map(|(i, (column, _))| (column, i))
        .collect();
    sorted.sort_unstable();
    let repeat = sorted
        .windows(2)
        .filter(|pair| pair[0].0 == pair[1].0)
        .map(|pair| pair[1].1)
        .min();
    for (i, (column, width)) in widths.enumerate() {
        let at = Location::default().with_column(column);
        if column > grid.last_column {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("column beyond {}", grid.name),
            )
            .with_location(at));
        }
        if let Some(width) = width.filter(|width| !(0.0..=255.0).contains(width)) {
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

/// Checks the default width of a Sheet, if it has one (spec §5.4).
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`] for one that is not a number from 0 to 255.
pub(crate) fn check_default_width(width: Option<f64>) -> Result<()> {
    match width.filter(|width| !(0.0..=255.0).contains(width)) {
        None => Ok(()),
        Some(width) => Err(Error::new(
            ErrorKind::InvalidValue,
            format!("default column width {width} is not a number of characters from 0 to 255"),
        )),
    }
}

/// The fonts whose digits are 8 px wide at 96 DPI, among the most common ones
/// that Excel was measured with (spec §5.4; `normal-font-*`). Calibri 11,
/// Aptos Narrow 11 and Arial 10 were measured too: 7 px, as every font that
/// is not here counts (user decision, #827 11.3c).
const WIDE_DIGITS: [(&str, f64); 4] = [
    ("Aptos Narrow", 12.0),
    ("Arial", 11.0),
    ("Calibri", 12.0),
    ("Verdana", 10.0),
];

/// The padding of a column from 1 character up, in pixels (spec §5.4).
const PADDING_PIXELS: u16 = 5;

/// The Maximum Digit Width of the Normal font of a Workbook, in pixels at 96
/// DPI, which turns the widths in characters into pixels and back (spec
/// §5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DigitWidth(u16);

impl Default for DigitWidth {
    fn default() -> Self {
        Self(7)
    }
}

impl DigitWidth {
    /// The one of the font `name`, in any case, of `size` points.
    pub(crate) fn of(name: Option<&str>, size: Option<f64>) -> Self {
        let wide = WIDE_DIGITS.iter().any(|&(wide, points)| {
            name.is_some_and(|name| name.eq_ignore_ascii_case(wide)) && size == Some(points)
        });
        if wide { Self(8) } else { Self::default() }
    }

    /// The one of the Normal font `font` of a file.
    pub(crate) fn of_font(font: &Font) -> Self {
        Self::of(font.name.as_deref(), font.size)
    }

    /// The pixels of a column 1 character wide, below which a width has no
    /// padding.
    fn one_character(self) -> u16 {
        self.0 + PADDING_PIXELS
    }

    /// The width of a column when its Sheet says nothing else, 8 characters
    /// as [`base_width_pixels`](Self::base_width_pixels): 64 px, 72 with
    /// digits of 8 px.
    pub(crate) fn default_pixels(self) -> u16 {
        self.base_width_pixels(8)
    }

    /// The most pixels a column has when reading: 255 characters, the most
    /// of the API and of Excel (spec §9.1). 1790, 2045 with digits of 8 px.
    pub(crate) fn max_pixels(self) -> u16 {
        255 * self.0 + PADDING_PIXELS
    }

    /// The pixels of a width in characters, from 0 to 255: `round(chars ×
    /// MDW) + 5` from 1 character, `round(chars × (MDW + 5))` below.
    pub(crate) fn pixels(self, chars: f64) -> u16 {
        let px = if chars >= 1.0 {
            (chars * f64::from(self.0)).round() + f64::from(PADDING_PIXELS)
        } else {
            (chars * f64::from(self.one_character())).round()
        };
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "chars is validated to 0..=255, so px is 0..=2045"
        )]
        let px = px as u16;
        px
    }

    /// The characters of a width in pixels, the exact inverse of
    /// [`pixels`](Self::pixels): `(px - 5) / MDW` from 1 character, `px /
    /// (MDW + 5)` below.
    pub(crate) fn characters(self, pixels: u16) -> f64 {
        if pixels >= self.one_character() {
            f64::from(pixels - PADDING_PIXELS) / f64::from(self.0)
        } else {
            f64::from(pixels) / f64::from(self.one_character())
        }
    }

    /// The pixels of a width as xlsx stores it, and xls in 1/256 of a
    /// character ([ECMA-376-1] §18.3.1.13): `trunc(((256 × width + trunc(128
    /// / MDW)) / 256) × MDW)`, at most `u16::MAX`; `None` for a width that is
    /// negative or not finite.
    pub(crate) fn stored_width_pixels(self, width: f64) -> Option<u16> {
        if !width.is_finite() || width < 0.0 {
            return None;
        }
        let digit = f64::from(self.0);
        let half_digit = (128.0 / digit).trunc();
        let pixels = ((256.0 * width + half_digit) / 256.0 * digit).trunc();
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "pixels is finite and not negative, and the cast saturates"
        )]
        let pixels = pixels as u16;
        Some(pixels)
    }

    /// A width in pixels as xlsx and xls write it, in 1/256 of a character,
    /// padding included: `trunc(px / MDW × 256)`.
    pub(crate) fn width_256ths(self, pixels: u16) -> u32 {
        u32::from(pixels) * 256 / u32::from(self.0)
    }

    /// The pixels of a default width of `chars` whole characters, without
    /// the precise one (`baseColWidth` of xlsx, `DefColWidth` of xls): as
    /// Excel, `chars × MDW + 5` rounded up to a multiple of 8, at most
    /// `u16::MAX`.
    pub(crate) fn base_width_pixels(self, chars: u16) -> u16 {
        let pixels = u32::from(chars) * u32::from(self.0) + u32::from(PADDING_PIXELS);
        u16::try_from(pixels.next_multiple_of(8)).unwrap_or(u16::MAX)
    }

    /// Checks the widths and the frozen panes of `options` on `grid`; the
    /// pixels of its default width, [`default_pixels`](Self::default_pixels)
    /// when it has none.
    ///
    /// # Errors
    ///
    /// Those of [`check_widths`]; [`ErrorKind::InvalidValue`] for a default
    /// width that is not a number from 0 to 255;
    /// [`ErrorKind::LimitExceeded`] for frozen panes that leave no row or no
    /// column to scroll, which Excel refuses.
    pub(crate) fn check_options(self, options: SheetOptions<'_>, grid: Grid) -> Result<u16> {
        check_widths(options.column_widths, grid)?;
        let FrozenPanes { rows, columns } = options.frozen_panes;
        if rows > grid.last_row || columns > grid.last_column {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!(
                    "{rows} rows and {columns} columns frozen leave none to scroll in {}",
                    grid.name
                ),
            ));
        }
        check_default_width(options.default_column_width)?;
        let default = options.default_column_width;
        Ok(default.map_or_else(|| self.default_pixels(), |width| self.pixels(width)))
    }

    /// The columns of `widths` that differ from `default`, the pixels of the
    /// others, as runs: adjacent columns of the same width share one.
    pub(crate) fn runs(self, widths: &[(u16, f64)], default: u16) -> Vec<WidthRange> {
        let mut columns: Vec<(u16, u16)> = widths
            .iter()
            .filter_map(|&(column, chars)| {
                let px = self.pixels(chars);
                (px != default).then_some((column, px))
            })
            .collect();
        columns.sort_unstable();
        let mut runs: Vec<WidthRange> = Vec::new();
        for (column, pixels) in columns {
            match runs.last_mut() {
                Some(run) if run.last + 1 == column && run.pixels == pixels => run.last = column,
                _ => runs.push(WidthRange {
                    first: column,
                    last: column,
                    pixels,
                }),
            }
        }
        runs
    }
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
        let digit = DigitWidth::default();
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
            assert_eq!(digit.stored_width_pixels(width), Some(pixels), "{width}");
            // Written back, the pixels give the width Excel saved.
            assert_eq!(f64::from(digit.width_256ths(pixels)) / 256.0, width);
            let chars = digit.characters(pixels);
            assert!((chars - shown).abs() < 0.005, "{width}: {chars}");
        }
        assert_eq!(digit.stored_width_pixels(1e300), Some(u16::MAX));
        assert_eq!(digit.stored_width_pixels(-1.0), None);
        assert_eq!(digit.stored_width_pixels(f64::NAN), None);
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
        let digit = DigitWidth::default();
        let range = |first, last, pixels| WidthRange {
            first,
            last,
            pixels,
        };
        assert_eq!(
            digit.runs(&widths, digit.default_pixels()),
            [range(0, 1, 75), range(3, 4, 75), range(6, 6, 0)]
        );
        // Another default: the columns of 64 px stay, its own go.
        assert_eq!(digit.runs(&widths, 75), [range(2, 2, 64), range(6, 6, 0)]);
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
