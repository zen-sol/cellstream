//! What ods reads back in another form: the borders and the alignments of
//! Excel alone, and the Number Formats in the canonical form of the
//! translator.

use cellstream::{Border, BorderStyle, HAlign, Style, VAlign};

/// `style` as ods reads it back, by the fixed table of §5.3: ODF has no
/// hair nor dash-dot borders, nor the alignments of Excel alone.
pub(super) fn approximated(style: &mut Style) {
    for border in [
        &mut style.borders.top,
        &mut style.borders.right,
        &mut style.borders.bottom,
        &mut style.borders.left,
    ]
    .into_iter()
    .flatten()
    {
        let approximated = match border.style {
            BorderStyle::Hair => BorderStyle::Thin,
            BorderStyle::DashDot | BorderStyle::DashDotDot => BorderStyle::Dashed,
            BorderStyle::MediumDashDot
            | BorderStyle::MediumDashDotDot
            | BorderStyle::SlantDashDot => BorderStyle::MediumDashed,
            other => other,
        };
        *border = Border::new(approximated, border.color);
    }
    style.h_align = style.h_align.map(|align| match align {
        HAlign::CenterContinuous => HAlign::Center,
        HAlign::Distributed => HAlign::Justify,
        other => other,
    });
    style.v_align = style.v_align.map(|align| match align {
        VAlign::Justify => VAlign::Top,
        VAlign::Distributed => VAlign::Center,
        other => other,
    });
}

/// The formats of the generator that ods reads back in another form, the
/// canonical form of the translator (§5.3.1): adjacent texts are one
/// `number:text`. The others read back as written.
const IN_ODS: [(&str, &str); 1] = [("\"cost\" 0.00;[Red]-0.00", "\"cost \"0.00;[Red]-0.00")];

/// `format` as ods reads it back (§5.3.1).
pub(super) fn read_format(format: String) -> String {
    IN_ODS
        .iter()
        .find(|(written, _)| *written == format)
        .map_or(format, |(_, read)| (*read).to_owned())
}
