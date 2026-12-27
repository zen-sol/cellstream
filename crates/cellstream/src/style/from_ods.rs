//! The formatting properties of an ods cell style → Style (spec §5.3,
//! "Tabella fissa per ods"; ODF 1.4 Part 3 §17.18, §17.6, §16.29.29).

use std::collections::BTreeMap;

use crate::ods::length::Length;
use crate::ods::{CSS3T_NS, FO_NS, LOEXT_NS, STYLE_NS, SVG_NS};
use crate::xml_reader::{Attributes, Element, odf_boolean};
use crate::{
    Border, BorderStyle, Borders, Color, Diagonal, Error, ErrorKind, Font, HAlign, Result, Script,
    Style, Underline, VAlign,
};

use super::MAX_INDENT;
use super::ods::INDENT_LEVEL;

/// The formatting properties of an ods cell style, as its elements of
/// properties set them. A style starts from a copy of the properties of
/// its parent, then applies its own (§16.2).
#[derive(Debug, Clone, Default)]
pub(crate) struct Properties {
    /// The attributes that translate one by one.
    style: Style,
    /// `style:text-underline-style` other than `none` (§20.390).
    underline: Option<bool>,
    /// `style:text-underline-type` `double` (§20.391).
    double_underline: Option<bool>,
    /// The first value of `style:text-position` (§20.384): above the line
    /// if positive, below it if negative.
    text_position: Option<f64>,
    /// `fo:text-align` (§20.223), as the alignment it gives with
    /// `style:text-align-source="fix"`.
    text_align: Option<HAlign>,
    /// `css3t:text-justify="distribute"` of LibreOffice, which distributes
    /// a justified text (user decision, 6.9).
    distribute: Option<bool>,
    /// `style:text-align-source="value-type"` (§20.364), which aligns by
    /// the type of the Value.
    by_value_type: Option<bool>,
    /// `style:repeat-content="true"` (§20.342).
    repeat: Option<bool>,
    /// `style:vertical-align` (§20.396.2).
    vertical: Option<Vertical>,
    /// `loext:vertical-justify="distribute"` of LibreOffice, which
    /// distributes a vertically justified text (user decision, 6.9).
    vertical_distribute: Option<bool>,
    /// `style:diagonal-bl-tr` (§20.259).
    diagonal_up: Option<Border>,
    /// `style:diagonal-tl-br` (§20.261).
    diagonal_down: Option<Border>,
    /// `fo:margin-left` (§20.207), in points.
    margin_left: Option<f64>,
    /// `fo:margin-right` (§20.208), in points.
    margin_right: Option<f64>,
    /// `style:use-window-font-color` (§20.395), only for a run.
    window_color: Option<bool>,
    /// Of a text style, where a size that cannot be read is not said: the
    /// text is there anyway (spec §9.3).
    lenient: bool,
}

/// What a text style (§16.29.29) says of the Font of a run of a Rich Text:
/// the rest is that of its Cell (spec §9.3).
#[derive(Debug, PartialEq)]
pub(crate) struct TextStyle {
    font: Font,
    /// `style:use-window-font-color="true"` (§20.395): the automatic colour,
    /// whatever that of the Cell.
    automatic: bool,
}

impl TextStyle {
    /// The style of a `text:span` with this style inside one with `outer`.
    pub(crate) fn inside(&self, outer: &Self) -> Self {
        let mut font = self.font.over(&outer.font);
        let automatic = self.automatic || (outer.automatic && self.font.color.is_none());
        if automatic {
            font.color = None;
        }
        Self { font, automatic }
    }

    /// The whole Font of a run with this style in a Cell with the whole Font
    /// `cell`.
    pub(crate) fn whole(&self, cell: &Font) -> Font {
        let mut font = self.font.over(cell);
        if self.automatic {
            font.color = None;
        }
        // In a whole Font these two are what is not there.
        font.underline = font.underline.filter(|&line| line != Underline::None);
        font.script = font.script.filter(|&script| script != Script::Baseline);
        font
    }

    /// The bytes it holds.
    pub(crate) fn bytes(&self) -> usize {
        size_of::<Self>() + self.font.name.as_ref().map_or(0, String::len)
    }
}

/// The name and the font family of a `style:font-face` (§16.23), if
/// `element` is one with a name: the first family of its `svg:font-family`
/// (§19.532), or the name without one.
///
/// # Errors
///
/// [`crate::ErrorKind::Corrupt`] for attributes that are not well formed.
pub(crate) fn font_face(element: &Element<'_>) -> Result<Option<(String, String)>> {
    if !element.is(STYLE_NS, "font-face") {
        return Ok(None);
    }
    let Some(name) = element.attribute(Some(STYLE_NS), "name")? else {
        return Ok(None);
    };
    let family = element
        .attribute(Some(SVG_NS), "font-family")?
        .and_then(|families| first_family(&families))
        .unwrap_or_else(|| name.clone().into_owned());
    Ok(Some((name.into_owned(), family)))
}

/// A `style:vertical-align` of a cell (§20.396.2).
#[derive(Debug, Clone, Copy)]
enum Vertical {
    /// `automatic`: the application decides, the Style has no alignment.
    Automatic,
    /// An alignment of the Style.
    Align(VAlign),
}

impl Properties {
    /// The properties of a text style, still none.
    pub(crate) fn of_text() -> Self {
        Self {
            lenient: true,
            ..Self::default()
        }
    }

    /// What these properties, of a text style, say of the Font of a run.
    pub(crate) fn text_style(&self) -> TextStyle {
        let mut font = self.style().font;
        if self.underline == Some(false) {
            font.underline = Some(Underline::None);
        }
        if self.text_position == Some(0.0) {
            font.script = Some(Script::Baseline);
        }
        let automatic = self.window_color == Some(true);
        if automatic {
            font.color = None;
        }
        TextStyle { font, automatic }
    }

    /// Applies the attributes of `element`, if it is an element of
    /// properties of a cell style; `faces` maps the name of each
    /// `style:font-face` to its font family.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for attributes that are not well
    /// formed.
    pub(crate) fn apply(
        &mut self,
        element: &impl Attributes,
        faces: &BTreeMap<String, String>,
    ) -> Result<()> {
        if element.is(STYLE_NS, "text-properties") {
            self.text_properties(element, faces)?;
        } else if element.is(STYLE_NS, "table-cell-properties") {
            self.cell_properties(element)?;
        } else if element.is(STYLE_NS, "paragraph-properties") {
            self.paragraph_properties(element)?;
        }
        Ok(())
    }

    /// Forgets `fo:wrap-option`: the one of `style:default-style` does not
    /// count, as LibreOffice writes `wrap` there but does not wrap a Cell
    /// without a style of its own (spec §9.3, user decision in 6.15).
    pub(crate) fn forget_wrap(&mut self) {
        self.style.wrap_text = None;
    }

    /// `style:table-cell-properties` (§17.18).
    fn cell_properties(&mut self, element: &impl Attributes) -> Result<()> {
        let borders = &mut self.style.borders;
        // §20.183: fo:border sets the four sides, a side attribute wins.
        if let Some(line) = element.attribute(Some(FO_NS), "border")? {
            *borders = Borders {
                top: border_of(&line),
                right: border_of(&line),
                bottom: border_of(&line),
                left: border_of(&line),
                diagonal: None,
            };
        }
        for (name, line) in [
            ("diagonal-bl-tr", &mut self.diagonal_up),
            ("diagonal-tl-br", &mut self.diagonal_down),
        ] {
            if let Some(text) = element.attribute(Some(STYLE_NS), name)? {
                *line = border_of(&text);
            }
        }
        for (side, border) in [
            ("border-top", &mut borders.top),
            ("border-right", &mut borders.right),
            ("border-bottom", &mut borders.bottom),
            ("border-left", &mut borders.left),
        ] {
            if let Some(line) = element.attribute(Some(FO_NS), side)? {
                *border = border_of(&line);
            }
        }
        let style = &mut self.style;
        if let Some(fill) = element.attribute(Some(FO_NS), "background-color")? {
            // §20.182
            style.fill = if fill == "transparent" {
                None
            } else {
                color_of(&fill).or(style.fill)
            };
        }
        if let Some(source) = element.attribute(Some(STYLE_NS), "text-align-source")? {
            self.by_value_type = Some(source == "value-type");
        }
        if let Some(repeat) = element.attribute(Some(STYLE_NS), "repeat-content")? {
            self.repeat = odf_boolean(&repeat).or(self.repeat);
        }
        if let Some(vertical) = element.attribute(Some(STYLE_NS), "vertical-align")? {
            // `justify` is of LibreOffice (user decision, 6.9).
            self.vertical = match vertical.as_ref() {
                "top" => Some(Vertical::Align(VAlign::Top)),
                "middle" => Some(Vertical::Align(VAlign::Center)),
                "bottom" => Some(Vertical::Align(VAlign::Bottom)),
                "justify" => Some(Vertical::Align(VAlign::Justify)),
                "automatic" => Some(Vertical::Automatic),
                _ => self.vertical,
            };
        }
        if let Some(justify) = element.attribute(Some(LOEXT_NS), "vertical-justify")? {
            self.vertical_distribute = Some(justify == "distribute");
        }
        if let Some(wrap) = element.attribute(Some(FO_NS), "wrap-option")? {
            // §20.230
            style.wrap_text = Some(wrap == "wrap");
        }
        if let Some(shrink) = element.attribute(Some(STYLE_NS), "shrink-to-fit")? {
            // §20.360
            style.shrink_to_fit = odf_boolean(&shrink).or(style.shrink_to_fit);
        }
        if let Some(angle) = element.attribute(Some(STYLE_NS), "rotation-angle")? {
            style.rotation = rotation_of(&angle).or(style.rotation);
        }
        if let Some(direction) = element.attribute(Some(STYLE_NS), "direction")? {
            // §20.263
            style.vertical_text = Some(direction == "ttb");
        }
        if let Some(protect) = element.attribute(Some(STYLE_NS), "cell-protect")?
            && let Some((locked, hidden)) = protection_of(&protect)
        {
            style.locked = Some(locked);
            style.hidden = Some(hidden);
        }
        Ok(())
    }

    /// The Style of these properties, without a Number Format.
    pub(crate) fn style(&self) -> Style {
        let mut style = self.style.clone();
        style.font.underline = match (self.underline, self.double_underline) {
            (Some(true), Some(true)) => Some(Underline::Double),
            (Some(true), _) => Some(Underline::Single),
            _ => None,
        };
        style.font.script = match self.text_position {
            Some(position) if position > 0.0 => Some(Script::Superscript),
            Some(position) if position < 0.0 => Some(Script::Subscript),
            _ => None,
        };
        style.h_align = if self.repeat == Some(true) {
            Some(HAlign::Fill)
        } else if self.by_value_type == Some(true) {
            Some(HAlign::General)
        } else if self.text_align == Some(HAlign::Justify) && self.distribute == Some(true) {
            Some(HAlign::Distributed)
        } else {
            self.text_align
        };
        style.v_align = match self.vertical {
            Some(Vertical::Align(VAlign::Justify)) if self.vertical_distribute == Some(true) => {
                Some(VAlign::Distributed)
            }
            Some(Vertical::Align(align)) => Some(align),
            Some(Vertical::Automatic) | None => None,
        };
        // Spec §5.3 (user decision, #827 11.3b): of two different lines
        // Excel shows the one down for both.
        style.borders.diagonal = self.diagonal_down.or(self.diagonal_up).and_then(|border| {
            Diagonal::of(
                self.diagonal_up.is_some(),
                self.diagonal_down.is_some(),
                border,
            )
        });
        // To the right Excel writes the right margin, LibreOffice the left
        // one (user decision, #827 11.3b); a text aligned in another way has
        // no indent, as in Excel.
        style.indent = match style.h_align {
            None | Some(HAlign::General | HAlign::Left) => self.margin_left,
            Some(HAlign::Right) => self
                .margin_right
                .filter(|&points| points != 0.0)
                .or(self.margin_left),
            Some(_) => None,
        }
        .map(indent_of);
        style
    }

    /// `style:paragraph-properties` (§17.6).
    fn paragraph_properties(&mut self, element: &impl Attributes) -> Result<()> {
        if let Some(align) = element.attribute(Some(FO_NS), "text-align")? {
            // §20.223
            self.text_align = match align.as_ref() {
                "start" | "left" => Some(HAlign::Left),
                "center" => Some(HAlign::Center),
                "end" | "right" => Some(HAlign::Right),
                "justify" => Some(HAlign::Justify),
                _ => self.text_align,
            };
        }
        if let Some(justify) = element.attribute(Some(CSS3T_NS), "text-justify")? {
            self.distribute = Some(justify == "distribute");
        }
        for (name, margin) in [
            ("margin-left", &mut self.margin_left),
            ("margin-right", &mut self.margin_right),
        ] {
            // §20.207: a length, or a percentage of the parent, which is
            // ignored as that of a font size; anything else is no indent
            // (user decision, #827 11.3b).
            if let Some(text) = element.attribute(Some(FO_NS), name)?
                && !crate::ods::length::is_percent(&text)
            {
                *margin = Some(points(&text).unwrap_or(0.0));
            }
        }
        Ok(())
    }

    /// `style:text-properties` (§16.29.29): only the Western font, not
    /// `-asian` nor `-complex`.
    fn text_properties(
        &mut self,
        element: &impl Attributes,
        faces: &BTreeMap<String, String>,
    ) -> Result<()> {
        let font = &mut self.style.font;
        // §20.277 cites a style:font-face, which should replace
        // fo:font-family (§20.189, §20.280).
        if let Some(name) = element.attribute(Some(STYLE_NS), "font-name")? {
            font.name = Some(
                faces
                    .get(name.as_ref())
                    .map_or_else(|| name.clone().into_owned(), Clone::clone),
            );
        } else if let Some(families) = element.attribute(Some(FO_NS), "font-family")? {
            font.name = first_family(&families).or(font.name.take());
        }
        if let Some(size) = element.attribute(Some(FO_NS), "font-size")? {
            // §20.190: a length, or a percentage of the parent, which is
            // ignored; anything else, or a length not above 0, is broken,
            // as `sz` of xlsx (spec §9.1, §9.3, user decision in 6.25); a
            // percentage as the schema `percent` writes it (8.17i).
            if !crate::ods::length::is_percent(&size) {
                match points(&size).filter(|&points| points > 0.0) {
                    Some(points) => font.size = Some(points),
                    None if self.lenient => {}
                    None => {
                        return Err(Error::new(
                            ErrorKind::Corrupt,
                            format!("the ods is broken: the font size {size:?} cannot be read"),
                        ));
                    }
                }
            }
        }
        if let Some(weight) = element.attribute(Some(FO_NS), "font-weight")? {
            // §20.193; spec §5.3: bold from 700, the threshold of xls.
            font.bold = match weight.as_ref() {
                "bold" => Some(true),
                "normal" => Some(false),
                number => number.parse::<u16>().ok().map(|n| n >= 700).or(font.bold),
            };
        }
        if let Some(italic) = element.attribute(Some(FO_NS), "font-style")? {
            // §20.191: an oblique font is italic too (my choice).
            font.italic = match italic.as_ref() {
                "italic" | "oblique" => Some(true),
                "normal" => Some(false),
                _ => font.italic,
            };
        }
        if let Some(underline) = element.attribute(Some(STYLE_NS), "text-underline-style")? {
            self.underline = Some(underline != "none");
        }
        if let Some(kind) = element.attribute(Some(STYLE_NS), "text-underline-type")? {
            self.double_underline = Some(kind == "double");
        }
        if let Some(line) = element.attribute(Some(STYLE_NS), "text-line-through-style")? {
            // §20.373
            font.strikethrough = Some(line != "none");
        }
        if let Some(color) = element.attribute(Some(FO_NS), "color")? {
            // §20.187
            if let Some(color) = color_of(&color) {
                font.color = Some(color);
                // Spec §9.3 (user decision, #827 11.11): it wins over an
                // inherited `use-window-font-color`, not over that of its
                // own style, applied below.
                self.window_color = None;
            }
        }
        if let Some(window) = element.attribute(Some(STYLE_NS), "use-window-font-color")? {
            self.window_color = odf_boolean(&window).or(self.window_color);
        }
        if let Some(text) = element.attribute(Some(STYLE_NS), "text-position")? {
            // §20.384: the font height that may follow does not count.
            self.text_position = match text.split_whitespace().next() {
                Some("super") => Some(1.0),
                Some("sub") => Some(-1.0),
                Some(position) => crate::ods::length::percent(position).or(self.text_position),
                None => self.text_position,
            };
        }
        Ok(())
    }
}

/// The border of a line in the XSL shorthand (§20.183, XSL §7.8.20):
/// width, style and colour in any order. A style the table of spec §5.3
/// does not know, or a token that is not well formed, leaves the side
/// without a border (user decision, 6.9).
fn border_of(line: &str) -> Option<Border> {
    /// The width classes of spec §5.3.
    #[derive(Clone, Copy)]
    enum Width {
        /// LibreOffice draws a hairline below 0.73pt.
        Hair,
        Thin,
        Medium,
        Thick,
    }
    // CSS 2 §8.5.1: the width is medium and the style none if missing.
    let mut width = Width::Medium;
    let mut line_style = None;
    let mut color = None;
    for token in line.split_whitespace() {
        if token.starts_with('#') {
            color = Some(color_of(token)?);
        } else if let Some(points) = points(token) {
            width = if points < 0.73 {
                Width::Hair
            } else if points < 1.25 {
                Width::Thin
            } else if points < 2.25 {
                Width::Medium
            } else {
                Width::Thick
            };
        } else {
            match token {
                "thin" => width = Width::Thin,
                "medium" => width = Width::Medium,
                "thick" => width = Width::Thick,
                style => line_style = Some(style),
            }
        }
    }
    let thin = matches!(width, Width::Hair | Width::Thin);
    let style = match line_style? {
        "solid" if matches!(width, Width::Hair) => BorderStyle::Hair,
        "solid" | "groove" | "ridge" | "inset" | "outset" => match width {
            Width::Hair | Width::Thin => BorderStyle::Thin,
            Width::Medium => BorderStyle::Medium,
            Width::Thick => BorderStyle::Thick,
        },
        // `fine-dashed`, `dash-dot`, `dash-dot-dot` and `double-thin` are
        // the lines of LibreOffice outside ODF (user decision, 6.9).
        "dashed" | "fine-dashed" if thin => BorderStyle::Dashed,
        "dashed" | "fine-dashed" => BorderStyle::MediumDashed,
        "dash-dot" if thin => BorderStyle::DashDot,
        "dash-dot" => BorderStyle::MediumDashDot,
        "dash-dot-dot" if thin => BorderStyle::DashDotDot,
        "dash-dot-dot" => BorderStyle::MediumDashDotDot,
        "dotted" => BorderStyle::Dotted,
        "double" | "double-thin" => BorderStyle::Double,
        _ => return None,
    };
    Some(Border::new(style, color))
}

/// The rotation of `style:rotation-angle` (§20.347), an angle in degrees,
/// grads or radians (§18.3.1), counterclockwise: from 0 to 90 or from 270
/// to 360 degrees, rounded to the degree (spec §5.3).
fn rotation_of(angle: &str) -> Option<i16> {
    let angle = angle.trim();
    let split = angle
        .find(|c: char| c.is_ascii_alphabetic() && c != 'e' && c != 'E')
        .unwrap_or(angle.len());
    let (number, unit) = angle.split_at(split);
    let number: f64 = number.parse().ok()?;
    let degrees = match unit {
        "" | "deg" => number,
        "grad" => number * 0.9,
        "rad" => number.to_degrees(),
        _ => return None,
    };
    if !degrees.is_finite() {
        return None;
    }
    // Rounded below 360, the cast cannot overflow.
    #[expect(clippy::cast_possible_truncation, reason = "within 0..=360")]
    let degrees = degrees.rem_euclid(360.0).round() as i16;
    match degrees {
        0..=90 => Some(degrees),
        270..=359 => Some(degrees - 360),
        360 => Some(0),
        _ => None,
    }
}

/// The locked and hidden flags of `style:cell-protect` (§20.253): `none`,
/// `hidden-and-protected`, or a list of `protected` and `formula-hidden`.
fn protection_of(protect: &str) -> Option<(bool, bool)> {
    match protect.trim() {
        "none" => Some((false, false)),
        "hidden-and-protected" => Some((true, true)),
        list => {
            let mut flags = (false, false);
            for token in list.split_whitespace() {
                match token {
                    "protected" => flags.0 = true,
                    "formula-hidden" => flags.1 = true,
                    _ => return None,
                }
            }
            (!list.is_empty()).then_some(flags)
        }
    }
}

/// The colour `#rrggbb` (§18.3.9), in either case.
fn color_of(text: &str) -> Option<Color> {
    let hex = text.strip_prefix('#').filter(|hex| hex.len() == 6)?;
    let rgb = crate::hex::parse(hex)?;
    let [_, r, g, b] = rgb.to_be_bytes();
    Some(Color::rgb(r, g, b))
}

/// The levels of indent of a margin in points, to the nearest, as Excel
/// reads them (spec §5.3).
fn indent_of(points: f64) -> u8 {
    let level = f64::from(INDENT_LEVEL) * 72.0 / 2540.0;
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..=250"
    )]
    let levels = (points / level).round().clamp(0.0, f64::from(MAX_INDENT)) as u8;
    levels
}

/// A [`Length`] (§18.3.19) in points.
fn points(text: &str) -> Option<f64> {
    Length::parse(text)?.points()
}

/// The first family of a CSS list of font families (CSS 2 §15.3.2):
/// unquoted, or with the white space of its identifiers collapsed.
fn first_family(families: &str) -> Option<String> {
    let families = families.trim_start();
    let mut chars = families.chars();
    let family = match chars.next()? {
        quote @ ('"' | '\'') => {
            // CSS 2 §4.3.7: `\` escapes the next character.
            let mut family = String::new();
            let mut escaped = false;
            for c in chars {
                match c {
                    _ if escaped => {
                        family.push(c);
                        escaped = false;
                    }
                    '\\' => escaped = true,
                    c if c == quote => break,
                    c => family.push(c),
                }
            }
            family
        }
        _ => families
            .split(',')
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    };
    Some(family).filter(|family| !family.is_empty())
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use proptest::prelude::*;

    use super::*;
    use crate::memory::budget;
    use crate::xml_reader::{XmlEvent, XmlReader};
    use crate::{DiagonalDirection, Font, StyleFidelity};

    const NAMESPACES: &str = concat!(
        r#" xmlns:style="urn:oasis:names:tc:opendocument:xmlns:style:1.0""#,
        r#" xmlns:fo="urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0""#,
        r#" xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0""#,
        r#" xmlns:css3t="http://www.w3.org/TR/css3-text/""#,
        r#" xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0""#,
        r#" xmlns:svg="urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0""#,
    );

    /// The Style of the elements of properties `xml`, applied in order.
    fn read_with(xml: &str, faces: &BTreeMap<String, String>) -> Style {
        try_read(xml, faces).unwrap()
    }

    fn try_read(xml: &str, faces: &BTreeMap<String, String>) -> Result<Style> {
        let part = format!("<style:style{NAMESPACES}>{xml}</style:style>");
        let mut budget = budget();
        let mut reader = XmlReader::new(part.as_bytes(), "content.xml");
        let mut properties = Properties::default();
        loop {
            match reader.next(&mut budget).unwrap() {
                XmlEvent::Start(element) => properties.apply(&element, faces)?,
                XmlEvent::Eof => break,
                _ => {}
            }
        }
        Ok(properties.style())
    }

    fn read(xml: &str) -> Style {
        read_with(xml, &BTreeMap::new())
    }

    // ODF 1.4 Part 3 §20.193: `styles.ods` of Excel, ce3.
    #[test]
    fn bold_font() {
        let style = read(
            r#"<style:text-properties fo:font-weight="bold" style:font-weight-asian="bold" style:font-weight-complex="bold"/>"#,
        );
        let mut expected = Style::default();
        expected.font.bold = Some(true);
        assert_eq!(style, expected);
    }

    // §18.3.9: a colour is `#` and six hexadecimal digits; a sign that
    // u32::from_str_radix would take is not a digit, so the colour is not
    // read and the property keeps its value.
    #[test]
    fn colors_with_other_than_six_hex_digits_are_not_read() {
        for color in [
            "#+fffff", "#-fffff", "# fffff", "#fffffg", "#fffff", "fffffff",
        ] {
            let mut xml = String::from(r#"<style:text-properties fo:color=""#);
            crate::xml::push_attribute(&mut xml, color);
            xml.push_str(r#""/>"#);
            assert_eq!(read(&xml).font.color, None, "{color}");
        }
    }

    // ODF 1.4 Part 3 §16.29.29, §20.277: `styles.ods` of LibreOffice, ce1
    // and ce5: the face of style:font-name gives the family, and
    // LibreOffice writes every flag, even when false.
    #[test]
    fn font_as_libreoffice_writes_it() {
        let faces = BTreeMap::from([("Arial".to_owned(), "Arial Family".to_owned())]);
        let style = read_with(
            concat!(
                r##"<style:text-properties fo:color="#ff0000" style:text-outline="false""##,
                r#" style:text-line-through-style="none" style:text-line-through-type="none""#,
                r#" style:font-name="Arial" fo:font-size="14pt" fo:font-style="normal""#,
                r#" fo:text-shadow="none" style:text-underline-style="solid""#,
                r#" style:text-underline-type="double" style:text-underline-width="auto""#,
                r#" fo:font-weight="normal" style:font-weight-asian="bold""#,
                r#" style:font-style-asian="italic"/>"#,
            ),
            &faces,
        );
        let mut expected = Style::default();
        expected.font.name = Some("Arial Family".into());
        expected.font.size = Some(14.0);
        expected.font.bold = Some(false);
        expected.font.italic = Some(false);
        expected.font.underline = Some(Underline::Double);
        expected.font.strikethrough = Some(false);
        expected.font.color = Some(Color::rgb(0xFF, 0, 0));
        assert_eq!(style, expected);
    }

    // Spec §5.3: bold is `bold` or a weight of at least 700; a font-name
    // without its face is the name; fo:font-family only without it.
    #[test]
    fn font_weights_names_and_sizes() {
        for (weight, bold) in [
            ("700", Some(true)),
            ("900", Some(true)),
            ("600", Some(false)),
        ] {
            let style = read(&format!(
                r#"<style:text-properties fo:font-weight="{weight}"/>"#
            ));
            assert_eq!(style.font.bold, bold, "{weight}");
        }
        let style = read(
            r#"<style:text-properties fo:font-weight="heavy" style:font-name="Missing" fo:font-family="Other" fo:font-size="120%"/>"#,
        );
        assert_eq!(style.font.bold, None);
        assert_eq!(style.font.name.as_deref(), Some("Missing"));
        assert_eq!(style.font.size, None);
        // User decisions (6.25 R4, Q6): a size is an ODF length as the
        // schema writes it, without `+` or a space before the unit; one
        // that is not, or not above 0, is broken, as `sz` of xlsx (spec
        // §9.1, §9.3).
        for size in ["+12pt", "12 pt", "0pt", "-1pt", "big", "1e999pt", ""] {
            let read = try_read(
                &format!(r#"<style:text-properties fo:font-size="{size}"/>"#),
                &BTreeMap::new(),
            );
            assert_eq!(read.unwrap_err().kind(), ErrorKind::Corrupt, "{size}");
        }
        // User decision (8.17i, 3): a percentage follows the schema
        // `percent`, spaces around ignored, and does not count.
        for size in ["+5%", "1e2%", "inf%", "NaN%", "%", "5 %", "1.2.3%"] {
            let read = try_read(
                &format!(r#"<style:text-properties fo:font-size="{size}"/>"#),
                &BTreeMap::new(),
            );
            assert_eq!(read.unwrap_err().kind(), ErrorKind::Corrupt, "{size}");
        }
        for size in [" 50% ", "-5%", ".5%", "5.%"] {
            let style = read(&format!(
                r#"<style:text-properties fo:font-size="{size}"/>"#
            ));
            assert_eq!(style.font.size, None, "{size}");
        }
        for (families, name) in [
            ("'Liberation Sans', serif", Some("Liberation Sans")),
            (r#""A \"b\"""#, Some(r#"A "b""#)),
            ("  Times   New Roman , serif", Some("Times New Roman")),
            ("''", None),
        ] {
            let mut xml = String::from(r#"<style:text-properties fo:font-family=""#);
            crate::xml::push_attribute(&mut xml, families);
            xml.push_str(r#"" fo:font-size="0.5in"/>"#);
            let style = read(&xml);
            assert_eq!(style.font.name.as_deref(), name, "{families}");
            assert_eq!(style.font.size, Some(36.0));
        }
    }

    fn bottom(line: &str) -> Option<Border> {
        let mut xml = String::from(r#"<style:table-cell-properties fo:border-bottom=""#);
        crate::xml::push_attribute(&mut xml, line);
        xml.push_str(r#""/>"#);
        read(&xml).borders.bottom
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "compared with the side of a Borders"
    )]
    fn border(style: BorderStyle, color: Option<Color>) -> Option<Border> {
        Some(Border::new(style, color))
    }

    // `styles.ods` of Excel, ce13–ce26 ([MS-OODF14] 2.1.1144).
    #[test]
    fn borders_as_excel_writes_them() {
        let black = Some(Color::rgb(0, 0, 0));
        for (line, style) in [
            ("thin solid #000000", BorderStyle::Thin),
            ("2pt solid #000000", BorderStyle::Medium),
            ("thick solid #000000", BorderStyle::Thick),
            ("thin dashed #000000", BorderStyle::Dashed),
            ("2pt dashed #000000", BorderStyle::MediumDashed),
            ("thin dotted #000000", BorderStyle::Dotted),
            ("thin double #000000", BorderStyle::Double),
        ] {
            assert_eq!(bottom(line), border(style, black), "{line}");
        }
        assert_eq!(bottom("none"), None);
        let style = read(concat!(
            r##"<style:table-cell-properties fo:border-top="thick solid #0000FF""##,
            r##" fo:border-bottom="thin double #000000" fo:border-left="thin solid #FF0000""##,
            r##" fo:border-right="thin dotted #000000"/>"##,
        ));
        assert_eq!(
            style.borders,
            Borders {
                top: border(BorderStyle::Thick, Some(Color::rgb(0, 0, 0xFF))),
                right: border(BorderStyle::Dotted, black),
                bottom: border(BorderStyle::Double, black),
                left: border(BorderStyle::Thin, Some(Color::rgb(0xFF, 0, 0))),
                diagonal: None,
            }
        );
    }

    // `styles.ods` of LibreOffice, ce12–ce23: the widths in points confirm
    // the thresholds of spec §5.3 (hair is 0.06pt); its line styles outside
    // ODF are a user decision (6.9).
    #[test]
    fn borders_as_libreoffice_writes_them() {
        let black = Some(Color::rgb(0, 0, 0));
        for (line, style) in [
            ("0.74pt solid #000000", BorderStyle::Thin),
            ("1.76pt solid #000000", BorderStyle::Medium),
            ("2.49pt solid #000000", BorderStyle::Thick),
            ("0.06pt solid #000000", BorderStyle::Hair),
            ("0.74pt fine-dashed #000000", BorderStyle::Dashed),
            ("1.76pt dashed #000000", BorderStyle::MediumDashed),
            ("0.74pt dotted #000000", BorderStyle::Dotted),
            ("1.76pt double-thin #000000", BorderStyle::Double),
            ("0.74pt dash-dot #000000", BorderStyle::DashDot),
            ("1.76pt dash-dot #000000", BorderStyle::MediumDashDot),
            ("0.74pt dash-dot-dot #000000", BorderStyle::DashDotDot),
            ("1.76pt dash-dot-dot #000000", BorderStyle::MediumDashDotDot),
        ] {
            assert_eq!(bottom(line), border(style, black), "{line}");
        }
    }

    // Spec §5.3: thin below 1.25pt, medium below 2.25pt, thick otherwise,
    // and a `solid` below 0.73pt is hair, as LibreOffice reads it; the XSL
    // shorthand in any order, its width medium if missing (CSS 2 §8.5.1); the
    // styles that look solid.
    #[test]
    fn border_widths_and_styles() {
        for (line, style) in [
            ("0.729pt solid", BorderStyle::Hair),
            ("0.73pt solid", BorderStyle::Thin),
            ("0.51pt solid", BorderStyle::Hair),
            ("0.06pt groove", BorderStyle::Thin),
            ("0.06pt dotted", BorderStyle::Dotted),
            ("1.249pt solid", BorderStyle::Thin),
            ("1.25pt solid", BorderStyle::Medium),
            ("2.25pt solid", BorderStyle::Thick),
            ("0.05cm solid", BorderStyle::Medium),
            ("medium groove", BorderStyle::Medium),
            ("ridge", BorderStyle::Medium),
            ("thin inset", BorderStyle::Thin),
            ("thick outset", BorderStyle::Thick),
            ("thick dashed", BorderStyle::MediumDashed),
            ("thick dotted", BorderStyle::Dotted),
            ("medium double", BorderStyle::Double),
        ] {
            assert_eq!(bottom(line), border(style, None), "{line}");
        }
        assert_eq!(
            bottom("#00ff00 solid thin"),
            border(BorderStyle::Thin, Some(Color::rgb(0, 0xFF, 0)))
        );
        for line in ["thin hidden #000000", "thin wavy", "", "thin solid #12"] {
            assert_eq!(bottom(line), None, "{line}");
        }
    }

    // §20.183: fo:border sets the four sides, a side attribute wins.
    #[test]
    fn border_shorthand_and_sides() {
        let style = read(concat!(
            r#"<style:table-cell-properties fo:border-left="thin dotted" fo:border="thick solid"/>"#,
            r#"<style:table-cell-properties fo:border-top="none"/>"#,
        ));
        assert_eq!(
            style.borders,
            Borders {
                top: None,
                right: border(BorderStyle::Thick, None),
                bottom: border(BorderStyle::Thick, None),
                left: border(BorderStyle::Dotted, None),
                diagonal: None,
            }
        );
    }

    // §20.259, §20.261; spec §5.3 (user decision, #827 11.3b): one line for
    // both directions, that from the top left when they differ, as Excel
    // reads them.
    #[test]
    fn diagonal_lines() {
        let blue = Border::new(BorderStyle::Double, Some(Color::rgb(0, 0, 0xFF)));
        let red = Border::new(BorderStyle::Thin, Some(Color::rgb(0xFF, 0, 0)));
        let line = |border: Border| match border.style {
            BorderStyle::Thin => "0.74pt solid #FF0000",
            _ => "2.49pt double #0000FF",
        };
        for (up, down, expected) in [
            (None, None, None),
            (Some(red), None, Some((DiagonalDirection::Up, red))),
            (None, Some(red), Some((DiagonalDirection::Down, red))),
            (Some(red), Some(blue), Some((DiagonalDirection::Both, blue))),
            (Some(blue), Some(red), Some((DiagonalDirection::Both, red))),
        ] {
            let style = read(&format!(
                r#"<style:table-cell-properties style:diagonal-bl-tr="{}" style:diagonal-tl-br="{}"/>"#,
                up.map_or("none", line),
                down.map_or("none", line)
            ));
            let expected = expected.map(|(direction, border)| Diagonal::new(direction, border));
            assert_eq!(style.borders.diagonal, expected);
        }
        // A child style removes the line of its parent.
        let style = read(concat!(
            r#"<style:table-cell-properties style:diagonal-bl-tr="thin solid"/>"#,
            r#"<style:table-cell-properties style:diagonal-bl-tr="none"/>"#,
        ));
        assert_eq!(style.borders.diagonal, None);
    }

    // §20.207, §20.208; spec §5.3 (user decision, #827 11.3b): 0.353cm a
    // level, to the nearest, up to 250; Excel reads the same levels in
    // `excel/indent-ods.ods`.
    #[test]
    fn margins_are_levels_of_indent() {
        for (align, margins, indent) in [
            ("start", r#"fo:margin-left="0cm""#, Some(0)),
            ("start", r#"fo:margin-left="0.17cm""#, Some(0)),
            ("start", r#"fo:margin-left="0.18cm""#, Some(1)),
            ("start", r#"fo:margin-left="0.529cm""#, Some(1)),
            ("start", r#"fo:margin-left="0.54cm""#, Some(2)),
            ("start", r#"fo:margin-left="20pt""#, Some(2)),
            ("start", r#"fo:margin-left="88.25cm""#, Some(250)),
            ("start", r#"fo:margin-left="100cm""#, Some(250)),
            ("start", r#"fo:margin-right="0.706cm""#, None),
            ("end", r#"fo:margin-right="0.706cm""#, Some(2)),
            ("end", r#"fo:margin-left="0.706cm""#, Some(2)),
            (
                "end",
                r#"fo:margin-left="0.353cm" fo:margin-right="0.706cm""#,
                Some(2),
            ),
            (
                "end",
                r#"fo:margin-left="0.353cm" fo:margin-right="0cm""#,
                Some(1),
            ),
            ("center", r#"fo:margin-left="0.706cm""#, None),
            ("justify", r#"fo:margin-left="0.706cm""#, None),
            ("start", r#"fo:margin-left="-1cm""#, Some(0)),
            ("start", r#"fo:margin-left="50%""#, None),
            // No indent, and the file opens.
            ("start", r#"fo:margin-left="big""#, Some(0)),
            ("start", r#"fo:margin-left="""#, Some(0)),
            ("start", r#"fo:margin-left="1 cm""#, Some(0)),
            ("start", r#"fo:margin-left="1em""#, Some(0)),
            ("end", r#"fo:margin-right="big""#, None),
        ] {
            let style = read(&format!(
                r#"<style:paragraph-properties fo:text-align="{align}" {margins}/>"#
            ));
            assert_eq!(style.indent, indent, "{align} {margins}");
        }
        let style = read(r#"<style:paragraph-properties fo:margin-left="0.706cm"/>"#);
        assert_eq!(style.indent, Some(2));
        let style = read(concat!(
            r#"<style:table-cell-properties style:repeat-content="true"/>"#,
            r#"<style:paragraph-properties fo:text-align="start" fo:margin-left="0.706cm"/>"#,
        ));
        assert_eq!(style.indent, None);
    }

    // ODF 1.4 Part 3 §17.18, §17.6: `styles.ods` of Excel, ce9 and
    // ce27–ce47.
    #[test]
    fn cell_properties_as_excel_writes_them() {
        let style = read(concat!(
            r##"<style:table-cell-properties fo:background-color="#FFC000" style:vertical-align="middle""##,
            r#" fo:wrap-option="wrap" style:shrink-to-fit="true" style:rotation-angle="315""#,
            r#" style:repeat-content="false" style:cell-protect="hidden-and-protected"/>"#,
            r#"<style:paragraph-properties fo:text-align="end" fo:margin-right="0cm"/>"#,
        ));
        let expected = Style {
            fill: Some(Color::rgb(0xFF, 0xC0, 0)),
            h_align: Some(HAlign::Right),
            v_align: Some(VAlign::Center),
            wrap_text: Some(true),
            shrink_to_fit: Some(true),
            rotation: Some(-45),
            locked: Some(true),
            hidden: Some(true),
            ..Style::default()
        };
        assert_eq!(style, expected);
        let style = read(concat!(
            r#"<style:table-cell-properties style:vertical-align="automatic" style:direction="ttb""#,
            r#" style:repeat-content="true" style:cell-protect="none"/>"#,
            r#"<style:paragraph-properties fo:text-align="start" fo:margin-left="0cm"/>"#,
        ));
        let expected = Style {
            h_align: Some(HAlign::Fill),
            vertical_text: Some(true),
            locked: Some(false),
            hidden: Some(false),
            ..Style::default()
        };
        assert_eq!(style, expected);
    }

    // Spec §9.3 (user decision in 8.17m): a boolean is trimmed, and one that
    // is not `true` or `false` is not there.
    #[test]
    fn booleans_are_trimmed_and_others_are_not_there() {
        let style = read(concat!(
            r#"<style:table-cell-properties style:repeat-content=" true ""#,
            r#" style:shrink-to-fit="1"/>"#,
            r#"<style:paragraph-properties fo:text-align="start"/>"#,
        ));
        let expected = Style {
            h_align: Some(HAlign::Fill),
            ..Style::default()
        };
        assert_eq!(style, expected);
    }

    // `styles.ods` of LibreOffice, ce26–ce45: its alignments outside ODF are
    // a user decision (6.9).
    #[test]
    fn cell_properties_as_libreoffice_writes_them() {
        let cell = |attributes: &str, paragraph: &str| {
            let justify = if paragraph.contains("text-justify") {
                ""
            } else {
                r#" css3t:text-justify="auto""#
            };
            read(&format!(
                concat!(
                    r#"<style:table-cell-properties style:repeat-content="false" fo:wrap-option="no-wrap""#,
                    r#" style:direction="ltr" style:rotation-angle="0" style:shrink-to-fit="false"{}/>"#,
                    r#"<style:paragraph-properties fo:margin-left="0in"{}{}/>"#
                ),
                attributes, justify, paragraph
            ))
        };
        let style = cell(
            r#" style:text-align-source="value-type" style:vertical-align="bottom""#,
            "",
        );
        let expected = Style {
            h_align: Some(HAlign::General),
            v_align: Some(VAlign::Bottom),
            wrap_text: Some(false),
            shrink_to_fit: Some(false),
            rotation: Some(0),
            vertical_text: Some(false),
            indent: Some(0),
            ..Style::default()
        };
        assert_eq!(style, expected);
        for (attributes, paragraph, h_align, v_align) in [
            (
                r#" style:text-align-source="fix""#,
                r#" fo:text-align="center""#,
                HAlign::Center,
                None,
            ),
            (
                r#" style:text-align-source="fix""#,
                r#" fo:text-align="justify""#,
                HAlign::Justify,
                None,
            ),
            (
                r#" style:text-align-source="fix""#,
                r#" fo:text-align="justify" css3t:text-justify="distribute""#,
                HAlign::Distributed,
                None,
            ),
            (
                r#" style:text-align-source="value-type" style:vertical-align="justify""#,
                "",
                HAlign::General,
                Some(VAlign::Justify),
            ),
            (
                r#" style:text-align-source="value-type" style:vertical-align="justify" loext:vertical-justify="distribute""#,
                "",
                HAlign::General,
                Some(VAlign::Distributed),
            ),
            (
                r#" style:text-align-source="value-type" style:vertical-align="top""#,
                r#" fo:text-align="end""#,
                HAlign::General,
                Some(VAlign::Top),
            ),
        ] {
            let style = cell(attributes, paragraph);
            assert_eq!(
                (style.h_align, style.v_align),
                (Some(h_align), v_align),
                "{attributes}{paragraph}"
            );
        }
        let style = read(
            r#"<style:table-cell-properties style:cell-protect="protected formula-hidden" style:print-content="true"/>"#,
        );
        assert_eq!((style.locked, style.hidden), (Some(true), Some(true)));
    }

    // Spec §5.3: the alignments of XSL, and fo:background-color
    // `transparent`.
    #[test]
    fn alignments_and_fill() {
        for (text_align, h_align) in [
            ("start", HAlign::Left),
            ("left", HAlign::Left),
            ("end", HAlign::Right),
            ("right", HAlign::Right),
        ] {
            let style = read(&format!(
                r#"<style:paragraph-properties fo:text-align="{text_align}"/>"#
            ));
            assert_eq!(style.h_align, Some(h_align), "{text_align}");
        }
        let style = read(
            r#"<style:paragraph-properties fo:text-align="inside"/><style:table-cell-properties style:vertical-align="baseline"/>"#,
        );
        assert_eq!((style.h_align, style.v_align), (None, None));
        let style = read(concat!(
            r##"<style:table-cell-properties fo:background-color="#102030" style:vertical-align="top"/>"##,
            r#"<style:table-cell-properties fo:background-color="transparent" style:vertical-align="automatic"/>"#,
        ));
        assert_eq!((style.fill, style.v_align), (None, None));
    }

    // Spec §5.3: a rotation from 0 to 90 or from 270 to 360 degrees, grads
    // or radians.
    #[test]
    fn rotations() {
        for (angle, rotation) in [
            ("90", Some(90)),
            ("270", Some(-90)),
            ("359.6", Some(0)),
            ("360", Some(0)),
            ("-45", Some(-45)),
            ("45deg", Some(45)),
            ("100grad", Some(90)),
            ("1.5707963rad", Some(90)),
            ("4.7123889rad", Some(-90)),
            ("91", None),
            ("269", None),
            ("90turn", None),
            ("NaN", None),
            ("inf", None),
            ("4.5e1", Some(45)),
        ] {
            let style = read(&format!(
                r#"<style:table-cell-properties style:rotation-angle="{angle}"/>"#
            ));
            assert_eq!(style.rotation, rotation, "{angle}");
        }
    }

    // §20.253: the list of protected and formula-hidden.
    #[test]
    fn protections() {
        for (protect, locked, hidden) in [
            ("none", Some(false), Some(false)),
            ("hidden-and-protected", Some(true), Some(true)),
            ("protected", Some(true), Some(false)),
            ("formula-hidden", Some(false), Some(true)),
            (" formula-hidden  protected ", Some(true), Some(true)),
            ("protected bogus", None, None),
            ("", None, None),
        ] {
            let style = read(&format!(
                r#"<style:table-cell-properties style:cell-protect="{protect}"/>"#
            ));
            assert_eq!(
                (style.locked, style.hidden),
                (locked, hidden),
                "{protect:?}"
            );
        }
    }

    fn face(xml: &str) -> Option<(String, String)> {
        let part = format!("<office:font-face-decls{NAMESPACES}>{xml}</office:font-face-decls>");
        let mut budget = budget();
        let mut reader = XmlReader::new(part.as_bytes(), "styles.xml");
        let mut found = None;
        loop {
            match reader.next(&mut budget).unwrap() {
                XmlEvent::Start(element) => {
                    if let Some(face) = font_face(&element).unwrap() {
                        found = Some(face);
                    }
                }
                XmlEvent::Eof => break,
                _ => {}
            }
        }
        found
    }

    // `styles.ods` of Excel and LibreOffice (§16.23, §19.532).
    #[test]
    fn font_faces_give_their_first_family() {
        let pair = |name: &str, family: &str| Some((name.to_owned(), family.to_owned()));
        assert_eq!(
            face(
                r#"<style:font-face style:name="Aptos Narrow" svg:font-family="&quot;Aptos Narrow&quot;"/>"#
            ),
            pair("Aptos Narrow", "Aptos Narrow")
        );
        assert_eq!(
            face(
                r#"<style:font-face style:name="Lucida Sans" svg:font-family="&apos;Lucida Sans&apos;" style:font-family-generic="system"/>"#
            ),
            pair("Lucida Sans", "Lucida Sans")
        );
        assert_eq!(
            face(r#"<style:font-face style:name="Arial1" svg:font-family="Arial"/>"#),
            pair("Arial1", "Arial")
        );
        assert_eq!(
            face(r#"<style:font-face style:name="Empty" svg:font-family="''"/>"#),
            pair("Empty", "Empty")
        );
        assert_eq!(face(r#"<style:font-face svg:font-family="Arial"/>"#), None);
        assert_eq!(face(r#"<style:style style:name="Arial"/>"#), None);
    }

    fn color() -> impl Strategy<Value = Color> {
        any::<[u8; 3]>().prop_map(|[r, g, b]| Color::rgb(r, g, b))
    }

    fn side() -> impl Strategy<Value = Option<Border>> {
        let styles = prop::sample::select(vec![
            BorderStyle::Thin,
            BorderStyle::Medium,
            BorderStyle::Thick,
            BorderStyle::Dashed,
            BorderStyle::MediumDashed,
            BorderStyle::Dotted,
            BorderStyle::Double,
        ]);
        prop::option::of((styles, prop::option::of(color())).prop_map(|(s, c)| Border::new(s, c)))
    }

    /// The Styles that ods holds exactly, without a Number Format.
    fn exact_style() -> impl Strategy<Value = Style> {
        let flag = || prop::option::of(any::<bool>());
        let font = (
            prop::option::of("[A-Za-z1 \"'\\\\,&<-]{1,12}"),
            prop::option::of((1_u32..=1600).prop_map(|n| f64::from(n) / 4.0)),
            (flag(), flag(), flag()),
            prop::option::of(prop::sample::select(vec![
                Underline::Single,
                Underline::Double,
            ])),
            prop::option::of(color()),
            prop::option::of(prop::sample::select(vec![
                Script::Superscript,
                Script::Subscript,
            ])),
        )
            .prop_map(
                |(name, size, (bold, italic, strikethrough), underline, color, script)| Font {
                    name,
                    size,
                    bold,
                    italic,
                    underline,
                    strikethrough,
                    color,
                    script,
                },
            );
        let h_align = prop::option::of(prop::sample::select(vec![
            HAlign::General,
            HAlign::Left,
            HAlign::Center,
            HAlign::Right,
            HAlign::Justify,
            HAlign::Fill,
        ]));
        let direction = prop::sample::select(vec![
            DiagonalDirection::Up,
            DiagonalDirection::Down,
            DiagonalDirection::Both,
        ]);
        let v_align = prop::option::of(prop::sample::select(vec![
            VAlign::Top,
            VAlign::Center,
            VAlign::Bottom,
        ]));
        (
            font,
            prop::option::of(color()),
            (side(), side(), side(), side(), direction, side()),
            (h_align, v_align, prop::option::of(0_u8..=250)),
            (flag(), flag(), flag()),
            prop::option::of(-90_i16..=90),
            (flag(), flag()),
        )
            .prop_map(
                |(
                    font,
                    fill,
                    (top, right, bottom, left, direction, diagonal),
                    (h_align, v_align, indent),
                    flags,
                    rotation,
                    (locked, hidden),
                )| {
                    let (wrap_text, shrink_to_fit, vertical_text) = flags;
                    Style {
                        font,
                        fill,
                        borders: Borders {
                            top,
                            right,
                            bottom,
                            left,
                            diagonal: diagonal.map(|border| Diagonal::new(direction, border)),
                        },
                        h_align,
                        v_align,
                        wrap_text,
                        shrink_to_fit,
                        rotation,
                        vertical_text,
                        locked,
                        hidden,
                        number_format: None,
                        // Exact only to the left and to the right.
                        indent: indent.filter(|&indent| {
                            indent == 0 || matches!(h_align, Some(HAlign::Left | HAlign::Right))
                        }),
                    }
                },
            )
    }

    /// What reading gives back of `style` written: a false flag and
    /// `General` are not written, and the protection is one of the four
    /// values of `style:cell-protect`.
    fn read_back(mut style: Style) -> Style {
        for flag in [
            &mut style.font.bold,
            &mut style.font.italic,
            &mut style.font.strikethrough,
            &mut style.wrap_text,
            &mut style.shrink_to_fit,
            &mut style.vertical_text,
        ] {
            if *flag == Some(false) {
                *flag = None;
            }
        }
        if style.h_align == Some(HAlign::General) {
            style.h_align = None;
        }
        style.indent = style.indent.filter(|&indent| indent > 0);
        (style.locked, style.hidden) =
            match (style.locked != Some(false), style.hidden == Some(true)) {
                (true, false) => (None, None),
                (locked, hidden) => (Some(locked), Some(hidden)),
            };
        style
    }

    proptest! {
        // Spec §5.3: the table holds in both directions.
        #[test]
        fn exact_styles_read_back(style in exact_style()) {
            let written = super::super::ods::properties(&style, StyleFidelity::Strict).unwrap();
            let faces = style
                .font
                .name
                .as_deref()
                .map(|name| face(&super::super::ods::font_face(name)).unwrap())
                .into_iter()
                .collect();
            prop_assert_eq!(read_with(&written, &faces), read_back(style));
        }

        // No attribute makes the translation panic.
        #[test]
        fn properties_never_panic(values in prop::collection::vec(".{0,12}", 30)) {
            let names = [
                "fo:border", "fo:border-top", "fo:border-right", "fo:border-bottom",
                "fo:border-left", "fo:background-color", "style:text-align-source",
                "style:repeat-content", "style:vertical-align", "loext:vertical-justify",
                "fo:wrap-option", "style:shrink-to-fit", "style:rotation-angle",
                "style:direction", "style:cell-protect", "fo:text-align", "css3t:text-justify",
                "style:font-name", "fo:font-family", "fo:font-size", "fo:font-weight",
                "fo:font-style", "style:text-underline-style", "style:text-underline-type",
                "fo:color", "style:diagonal-bl-tr", "style:diagonal-tl-br", "fo:margin-left",
                "fo:margin-right", "style:text-position",
            ];
            let mut attributes = String::new();
            for (name, value) in names.iter().zip(&values) {
                let _ = write!(attributes, r#" {name}=""#);
                crate::xml::push_attribute(&mut attributes, value);
                attributes.push('"');
            }
            let _ = try_read(&format!(
                "<style:table-cell-properties{attributes}/><style:paragraph-properties{attributes}/><style:text-properties{attributes}/>"
            ), &BTreeMap::new());
            let _ = face(&format!(r#"<style:font-face style:name="N" svg:font-family="{}"/>"#, values[0].replace(['"', '&', '<'], "")));
        }
    }

    // §20.384: `super`, `sub` or a percentage of the font height, above the
    // line if positive, below it if negative; the height that may follow does
    // not count. What Excel desktop reads in the same ods (#827 11.9a).
    #[test]
    fn text_positions_are_superscript_and_subscript() {
        for (position, script) in [
            ("super", Some(Script::Superscript)),
            ("super 58%", Some(Script::Superscript)),
            ("33%", Some(Script::Superscript)),
            ("33% 58%", Some(Script::Superscript)),
            ("0.4% 100%", Some(Script::Superscript)),
            (" super  58%", Some(Script::Superscript)),
            ("sub", Some(Script::Subscript)),
            ("sub 58%", Some(Script::Subscript)),
            ("-33%", Some(Script::Subscript)),
            ("-10% 100%", Some(Script::Subscript)),
            ("0%", None),
            ("0% 100%", None),
            ("-0%", None),
            ("", None),
            ("33", None),
            ("big", None),
        ] {
            let xml = format!(r#"<style:text-properties style:text-position="{position}"/>"#);
            assert_eq!(read(&xml).font.script, script, "{position:?}");
            // On a parent in subscript: 0 puts the text back on its line,
            // a value that cannot be read keeps the inherited one.
            let inherited = match position {
                "" | "33" | "big" => Some(Script::Subscript),
                _ => script,
            };
            let xml = format!(r#"<style:text-properties style:text-position="sub"/>{xml}"#);
            assert_eq!(read(&xml).font.script, inherited, "{position:?}");
        }
    }

    // §20.191 and §20.390: an oblique font is italic, the underline type
    // counts only with a style other than none.
    #[test]
    fn italic_underline_and_strikethrough() {
        let style = read(
            r#"<style:text-properties fo:font-style="oblique" style:text-underline-style="wave" style:text-line-through-style="dotted"/>"#,
        );
        assert_eq!(style.font.italic, Some(true));
        assert_eq!(style.font.underline, Some(Underline::Single));
        assert_eq!(style.font.strikethrough, Some(true));
        let style = read(
            r#"<style:text-properties style:text-underline-type="double"/><style:text-properties style:text-underline-style="none"/>"#,
        );
        assert_eq!(style.font.underline, None);
        let style = read(
            r#"<style:text-properties style:text-underline-type="double"/><style:text-properties style:text-underline-style="solid"/>"#,
        );
        assert_eq!(style.font.underline, Some(Underline::Double));
    }
}
