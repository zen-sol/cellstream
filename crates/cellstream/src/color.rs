//! Colours shared by the File Formats: the default palette of indexed
//! colours and, when reading, the tint of ECMA-376 (spec §5.3).

use crate::Color;

/// The default palette, the same in xls and xlsx: [MS-XLS] 2.5.161 Icv
/// 0x08 to 0x3F, and [ECMA-376] Part 1 18.8.27 indexedColors 8 to 63.
pub(crate) const DEFAULT_PALETTE: [(u8, u8, u8); 56] = [
    (0, 0, 0),
    (255, 255, 255),
    (255, 0, 0),
    (0, 255, 0),
    (0, 0, 255),
    (255, 255, 0),
    (255, 0, 255),
    (0, 255, 255),
    (128, 0, 0),
    (0, 128, 0),
    (0, 0, 128),
    (128, 128, 0),
    (128, 0, 128),
    (0, 128, 128),
    (192, 192, 192),
    (128, 128, 128),
    (153, 153, 255),
    (153, 51, 102),
    (255, 255, 204),
    (204, 255, 255),
    (102, 0, 102),
    (255, 128, 128),
    (0, 102, 204),
    (204, 204, 255),
    (0, 0, 128),
    (255, 0, 255),
    (255, 255, 0),
    (0, 255, 255),
    (128, 0, 128),
    (128, 0, 0),
    (0, 128, 128),
    (0, 0, 255),
    (0, 204, 255),
    (204, 255, 255),
    (204, 255, 204),
    (255, 255, 153),
    (153, 204, 255),
    (255, 153, 204),
    (204, 153, 255),
    (255, 204, 153),
    (51, 102, 255),
    (51, 204, 204),
    (153, 204, 0),
    (255, 204, 0),
    (255, 153, 0),
    (255, 102, 0),
    (102, 102, 153),
    (150, 150, 150),
    (0, 51, 102),
    (51, 153, 102),
    (0, 51, 0),
    (51, 51, 0),
    (153, 51, 0),
    (153, 51, 102),
    (51, 51, 153),
    (51, 51, 51),
];

/// The default colour of an xlsx `indexed` attribute ([ECMA-376] Part 1
/// 18.8.27): 0 to 7 repeat 8 to 15. `None` for 64 and 65, the system
/// foreground and background, and past them, so the colour is absent
/// (spec §5.3).
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the xlsx reader uses it from sub-part 4.14")
)]
pub(crate) fn indexed_color(index: u32) -> Option<Color> {
    let index = usize::try_from(index).ok()?;
    let slot = if index < 8 { index } else { index - 8 };
    DEFAULT_PALETTE
        .get(slot)
        .map(|&(r, g, b)| Color::rgb(r, g, b))
}

/// The range of hue, luminance and saturation. [ECMA-376] Part 1 18.3.1.15
/// says 255, but Excel computes with 240: accent1 `156082` with tint
/// 0.39997558519241921 is `44B3E1` in Excel and only with 240 (spec §5.3).
const HLS_MAX: i32 = 240;

/// The range of a colour channel.
const RGB_MAX: i32 = 255;

/// `color` with `tint` applied to its luminance ([ECMA-376] Part 1
/// 18.3.1.15): -1.0 darkens 100%, 1.0 lightens 100%, 0.0 changes nothing.
///
/// The conversion to HLS and back is in integers with [`HLS_MAX`], and the
/// tinted luminance is truncated, as Excel does. A tint past -1..1 is
/// clamped, as Excel keeps it ([MS-OI29500] 2.1.600 c); one that is not a
/// number changes nothing.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the xlsx reader uses it from sub-part 4.14")
)]
pub(crate) fn apply_tint(color: Color, tint: f64) -> Color {
    if tint == 0.0 || tint.is_nan() {
        return color;
    }
    let tint = tint.clamp(-1.0, 1.0);
    let (hue, luminance, saturation) = to_hls(color);
    let max = f64::from(HLS_MAX);
    let luminance = f64::from(luminance);
    let tinted = if tint < 0.0 {
        luminance * (1.0 + tint)
    } else {
        luminance * (1.0 - tint) + (max - max * (1.0 - tint))
    };
    #[expect(
        clippy::cast_possible_truncation,
        reason = "truncated on purpose, as Excel does; within 0..=240 after the clamp"
    )]
    let tinted = tinted.clamp(0.0, max) as i32;
    to_rgb(hue, tinted, saturation)
}

/// Hue, luminance and saturation of `color`, each in `0..=HLS_MAX`.
fn to_hls(color: Color) -> (i32, i32, i32) {
    let (r, g, b) = (
        i32::from(color.r()),
        i32::from(color.g()),
        i32::from(color.b()),
    );
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let luminance = ((max + min) * HLS_MAX + RGB_MAX) / (2 * RGB_MAX);
    if max == min {
        // Grey: no saturation, and the hue does not matter.
        return (HLS_MAX * 2 / 3, luminance, 0);
    }
    let spread = max - min;
    let saturation = if luminance <= HLS_MAX / 2 {
        (spread * HLS_MAX + i32::midpoint(max, min)) / (max + min)
    } else {
        let rest = 2 * RGB_MAX - max - min;
        (spread * HLS_MAX + rest / 2) / rest
    };
    let delta = |c: i32| ((max - c) * (HLS_MAX / 6) + spread / 2) / spread;
    let hue = if r == max {
        delta(b) - delta(g)
    } else if g == max {
        HLS_MAX / 3 + delta(r) - delta(b)
    } else {
        2 * HLS_MAX / 3 + delta(g) - delta(r)
    };
    (hue.rem_euclid(HLS_MAX), luminance, saturation)
}

/// The colour of `hue`, `luminance` and `saturation`, each in
/// `0..=HLS_MAX`.
fn to_rgb(hue: i32, luminance: i32, saturation: i32) -> Color {
    let channel = |value: i32| u8::try_from(value.clamp(0, RGB_MAX)).unwrap_or(u8::MAX);
    if saturation == 0 {
        let grey = channel(luminance * RGB_MAX / HLS_MAX);
        return Color::rgb(grey, grey, grey);
    }
    let high = if luminance <= HLS_MAX / 2 {
        (luminance * (HLS_MAX + saturation) + HLS_MAX / 2) / HLS_MAX
    } else {
        luminance + saturation - (luminance * saturation + HLS_MAX / 2) / HLS_MAX
    };
    let low = 2 * luminance - high;
    let rgb = |hue: i32| channel((hue_value(low, high, hue) * RGB_MAX + HLS_MAX / 2) / HLS_MAX);
    Color::rgb(rgb(hue + HLS_MAX / 3), rgb(hue), rgb(hue - HLS_MAX / 3))
}

/// One channel of an HLS colour, between `low` and `high`.
fn hue_value(low: i32, high: i32, hue: i32) -> i32 {
    let hue = hue.rem_euclid(HLS_MAX);
    let ramp = |distance: i32| low + ((high - low) * distance + HLS_MAX / 12) / (HLS_MAX / 6);
    if hue < HLS_MAX / 6 {
        ramp(hue)
    } else if hue < HLS_MAX / 2 {
        high
    } else if hue < HLS_MAX * 2 / 3 {
        ramp(HLS_MAX * 2 / 3 - hue)
    } else {
        low
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Color;

    fn hex(color: Color) -> String {
        format!("{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
    }

    // Spec §5.3: Excel saved accent1 156082 with tint 0.39997558519241921
    // (fixture styles.xlsx) as #44B3E1 in styles.ods.
    #[test]
    fn a_tint_lightens_like_excel() {
        let accent = Color::rgb(0x15, 0x60, 0x82);
        assert_eq!(
            hex(apply_tint(accent, "0.39997558519241921".parse().unwrap())),
            "44B3E1"
        );
    }

    // ECMA-376 Part 1 18.3.1.15: -1.0 darkens 100% (black), 1.0 lightens
    // 100% (white), 0.0 changes nothing.
    #[test]
    fn the_ends_of_the_tint_are_black_and_white() {
        for color in [
            Color::rgb(0x15, 0x60, 0x82),
            Color::rgb(0, 0, 0),
            Color::rgb(255, 255, 255),
            Color::rgb(200, 10, 99),
        ] {
            assert_eq!(hex(apply_tint(color, -1.0)), "000000");
            assert_eq!(hex(apply_tint(color, 1.0)), "FFFFFF");
            assert_eq!(apply_tint(color, 0.0), color);
        }
    }

    // Spec §5.3, [MS-OI29500] 2.1.600 c: Excel keeps a tint within -1..1; a
    // tint that is not a number changes nothing.
    #[test]
    fn a_tint_out_of_range_is_clamped() {
        let color = Color::rgb(0x15, 0x60, 0x82);
        assert_eq!(hex(apply_tint(color, -7.0)), "000000");
        assert_eq!(hex(apply_tint(color, f64::INFINITY)), "FFFFFF");
        assert_eq!(apply_tint(color, f64::NAN), color);
    }

    // ECMA-376 Part 1 18.8.27: the default indexed colours; 0-7 repeat 8-15,
    // 64 and 65 are the system foreground and background.
    #[test]
    fn indexed_colors_follow_the_default_table() {
        let table = [
            "000000", "FFFFFF", "FF0000", "00FF00", "0000FF", "FFFF00", "FF00FF", "00FFFF",
            "000000", "FFFFFF", "FF0000", "00FF00", "0000FF", "FFFF00", "FF00FF", "00FFFF",
            "800000", "008000", "000080", "808000", "800080", "008080", "C0C0C0", "808080",
            "9999FF", "993366", "FFFFCC", "CCFFFF", "660066", "FF8080", "0066CC", "CCCCFF",
            "000080", "FF00FF", "FFFF00", "00FFFF", "800080", "800000", "008080", "0000FF",
            "00CCFF", "CCFFFF", "CCFFCC", "FFFF99", "99CCFF", "FF99CC", "CC99FF", "FFCC99",
            "3366FF", "33CCCC", "99CC00", "FFCC00", "FF9900", "FF6600", "666699", "969696",
            "003366", "339966", "003300", "333300", "993300", "993366", "333399", "333333",
        ];
        for (index, expected) in (0..).zip(table) {
            assert_eq!(
                indexed_color(index).map(hex).as_deref(),
                Some(expected),
                "{index}"
            );
        }
        for index in [64, 65, 66, 255, u32::MAX] {
            assert_eq!(indexed_color(index), None, "{index}");
        }
    }
}
