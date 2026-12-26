//! What ods reads back in another form: the borders and the alignments of
//! Excel alone, and the Number Formats in the canonical form of the
//! translator, and the dates, Durations and negative Numbers with the
//! Number Format of another type.

use cellstream::{Border, BorderStyle, HAlign, RichText, Style, TextRun, Underline, VAlign};

use super::Owned;
use super::serial::{self, Kind, micros_of_day};

/// `style` as ods reads it back, by the fixed table of §5.3: ODF has no
/// dash-dot borders, nor the alignments and underlines of Excel alone.
pub(super) fn approximated(style: &mut Style) {
    for border in [
        &mut style.borders.top,
        &mut style.borders.right,
        &mut style.borders.bottom,
        &mut style.borders.left,
    ]
    .into_iter()
    .flatten()
    .chain(style.borders.diagonal.as_mut().map(|d| &mut d.border))
    {
        let approximated = match border.style {
            BorderStyle::DashDot | BorderStyle::DashDotDot => BorderStyle::Dashed,
            BorderStyle::MediumDashDot
            | BorderStyle::MediumDashDotDot
            | BorderStyle::SlantDashDot => BorderStyle::MediumDashed,
            other => other,
        };
        *border = Border::new(approximated, border.color);
    }
    style.font.underline = style.font.underline.map(underline);
    // Excel keeps an indent in ods only to the left and to the right.
    if !matches!(style.h_align, Some(HAlign::Left | HAlign::Right)) {
        style.indent = None;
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

/// The underline ods has for `line`: not the accounting ones (§5.3).
pub(super) fn underline(line: Underline) -> Underline {
    match line {
        Underline::SingleAccounting => Underline::Single,
        Underline::DoubleAccounting => Underline::Double,
        other => other,
    }
}

/// The runs of `rich` as ods reads them back (§9.3): every end of a line is a
/// LF with the Font of what comes before it.
pub(super) fn lines(rich: &RichText) -> RichText {
    let mut chars: Vec<TextRun> = Vec::new();
    let mut after_cr = false;
    for run in rich.runs() {
        for c in run.text.chars() {
            let second = after_cr && c == '\n';
            after_cr = c == '\r';
            if second {
                continue;
            }
            let ends = matches!(c, '\r' | '\n');
            let mut one = TextRun::new(if ends { '\n' } else { c });
            one.font = match chars.last() {
                Some(before) if ends => before.font.clone(),
                None if ends => None,
                _ => run.font.clone(),
            };
            chars.push(one);
        }
    }
    joined(chars)
}

/// The Rich Text of `runs`, those next to each other with one Font as one.
pub(super) fn joined(runs: impl IntoIterator<Item = TextRun>) -> RichText {
    let mut out: Vec<TextRun> = Vec::new();
    for run in runs {
        match out.last_mut() {
            Some(last) if last.font == run.font => last.text.push_str(&run.text),
            _ => out.push(run),
        }
    }
    RichText::new(out)
}

/// `value` as ods reads it back under a Number Format of `kind` (§9.3): a
/// date whose format is not a date and a Duration whose format is not a time
/// are written as their serial, a Number, but for a date before 1900, which
/// has none; a `DateTime` at midnight with the format of a date alone reads
/// back as a Date, as Excel writes every Date; a negative Number with the
/// format of a time reads back as a Duration, as Excel writes a negative one.
pub(super) fn retyped(value: Owned, kind: Kind) -> Owned {
    let is_date = matches!(kind, Kind::Date | Kind::DateTime);
    match value {
        Owned::Date(date) if !is_date && date.year() >= 1900 => {
            serial::retyped(value, Kind::Number)
        }
        Owned::DateTime(moment) if !is_date && moment.date().year() >= 1900 => {
            serial::retyped(value, Kind::Number)
        }
        Owned::Duration(_) if kind != Kind::Duration => serial::retyped(value, Kind::Number),
        Owned::Number(days) if days < 0.0 && kind == Kind::Duration => serial::retyped(value, kind),
        Owned::DateTime(moment) if kind == Kind::Date && micros_of_day(moment) == 0 => {
            Owned::Date(moment.date())
        }
        other => other,
    }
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
