//! Style → the formatting properties of an ods cell style (spec §5.3,
//! "Tabella fissa per ods"; ODF 1.4 Part 3 §17.18, §17.6, §16.29.29).

use std::fmt::{self, Write as _};

use crate::{
    Border, BorderStyle, Borders, DiagonalDirection, Error, ErrorKind, Font, HAlign, Result,
    Script, Style, StyleFidelity, Underline, VAlign,
};

/// A level of indent in thousandths of a centimetre, as Excel writes it
/// whatever the font (spec §5.3).
pub(super) const INDENT_LEVEL: u32 = 353;

/// The formatting properties of `style` as the children of an ods
/// `<style:style style:family="table-cell">`: `style:table-cell-properties`,
/// `style:paragraph-properties` and `style:text-properties`, each only if
/// it has an attribute. The Number Format is a data style of its own.
///
/// # Errors
///
/// [`crate::ErrorKind::InvalidValue`] with [`StyleFidelity::Strict`] for an
/// attribute that ods can only approximate.
pub(crate) fn properties(style: &Style, fidelity: StyleFidelity) -> Result<String> {
    let h_align = h_align(style.h_align, fidelity)?;
    let mut out = String::new();
    element(
        &mut out,
        "style:table-cell-properties",
        &cell_properties(style, h_align, fidelity)?,
    );
    let margins = margins(style, fidelity)?;
    if let Some((text_align, _)) = h_align {
        // §20.223
        let _ = write!(
            out,
            r#"<style:paragraph-properties fo:text-align="{text_align}"{margins}/>"#
        );
    }
    element(
        &mut out,
        "style:text-properties",
        &text_properties(&style.font, fidelity)?,
    );
    Ok(out)
}

/// The `style:text-properties` of a run with the whole Font `font`, with what
/// it has not too: it would be that of the Cell (spec §9.3).
///
/// # Errors
///
/// As [`properties`].
pub(crate) fn run_properties(font: &Font, fidelity: StyleFidelity) -> Result<String> {
    let mut attributes = text_properties(font, fidelity)?;
    let line = font.underline.filter(|&line| line != Underline::None);
    let script = font.script.filter(|&script| script != Script::Baseline);
    for (has, not) in [
        (font.bold == Some(true), r#" fo:font-weight="normal""#),
        (font.italic == Some(true), r#" fo:font-style="normal""#),
        (line.is_some(), r#" style:text-underline-style="none""#),
        (
            font.strikethrough == Some(true),
            r#" style:text-line-through-style="none""#,
        ),
        (script.is_some(), r#" style:text-position="0% 100%""#),
    ] {
        if !has {
            attributes.push_str(not);
        }
    }
    Ok(format!("<style:text-properties{attributes}/>"))
}

/// An element of properties of a cell style and what its attributes become:
/// a new value, or none for one that goes.
pub(crate) type Changed = (&'static str, Vec<(&'static str, Option<String>)>);

/// What a cell style whose Style is `under` changes to take `style`, with
/// the approximations of [`StyleFidelity::Approximate`] (spec §9.6). Unlike
/// [`properties`] a value that takes something away is written, since the
/// style may inherit it, and an attribute that would hide the new value goes.
/// The name of the font is that of its declaration.
///
/// # Errors
///
/// None: those of [`properties`] are of the other Style Fidelity.
pub(crate) fn changes(style: &Style, under: &Style) -> Result<[Changed; 3]> {
    const FIDELITY: StyleFidelity = StyleFidelity::Approximate;
    // A rotation and a vertical text take each other away.
    let style = style.over(&Style::default());
    let whole = style.over(under);
    let set = |value: &str| Some(value.to_owned());
    let either = |on: bool, yes: &str, no: &str| set(if on { yes } else { no });
    let mut cell = Vec::new();
    let mut paragraph = Vec::new();
    if let Some(fill) = style.fill {
        cell.push(("fo:background-color", Some(fill.to_string())));
    }
    cell.extend(border_changes(&style.borders, FIDELITY)?);
    if let Some(align) = style.h_align {
        let written = h_align(Some(align), FIDELITY)?;
        // §20.364: `General` aligns by the type of the Value.
        let source = if written.is_some() {
            "fix"
        } else {
            "value-type"
        };
        let repeat = written.is_some_and(|(_, repeat)| repeat);
        cell.push(("style:text-align-source", set(source)));
        cell.push(("style:repeat-content", either(repeat, "true", "false")));
        paragraph.push(("fo:text-align", written.and_then(|(text, _)| set(text))));
        // Of LibreOffice: it would distribute a justified text.
        let inherits = under.h_align == Some(HAlign::Distributed) && align == HAlign::Justify;
        let justify = if inherits { set("auto") } else { None };
        paragraph.push(("css3t:text-justify", justify));
    }
    if let Some(align) = style.v_align {
        cell.push(("style:vertical-align", set(v_align(align, FIDELITY)?)));
        cell.push(("loext:vertical-justify", None));
    }
    if let Some(wrap) = style.wrap_text {
        cell.push(("fo:wrap-option", either(wrap, "wrap", "no-wrap")));
    }
    if let Some(shrink) = style.shrink_to_fit {
        cell.push(("style:shrink-to-fit", either(shrink, "true", "false")));
    }
    if let Some(rotation) = style.rotation {
        let angle = rotation.rem_euclid(360).to_string();
        cell.push(("style:rotation-angle", Some(angle)));
    }
    if let Some(vertical) = style.vertical_text {
        cell.push(("style:direction", either(vertical, "ttb", "ltr")));
    }
    if style.locked.is_some() || style.hidden.is_some() {
        let protect = match (whole.locked != Some(false), whole.hidden == Some(true)) {
            (false, false) => "none",
            (true, true) => "hidden-and-protected",
            (false, true) => "formula-hidden",
            (true, false) => "protected",
        };
        cell.push(("style:cell-protect", set(protect)));
    }
    // As `margins`: an indent of a text aligned in another way is not written.
    let to_right = whole.h_align == Some(HAlign::Right);
    let kept = to_right || whole.h_align == Some(HAlign::Left);
    let indent = whole.indent.filter(|&indent| {
        let given = style.indent.is_some() || style.h_align.is_some();
        given && (kept || style.indent.is_some() && indent == 0)
    });
    if let Some(indent) = indent {
        let margin = f64::from(u32::from(indent) * INDENT_LEVEL) / 1000.0;
        let margin = format!("{margin}cm");
        let right = (to_right || indent == 0).then(|| margin.clone());
        paragraph.push(("fo:margin-left", Some(margin)));
        paragraph.push(("fo:margin-right", right));
    }
    Ok([
        ("style:table-cell-properties", cell),
        ("style:paragraph-properties", paragraph),
        ("style:text-properties", font_changes(&style.font)),
    ])
}

/// The part of [`changes`] of the borders.
fn border_changes(
    borders: &Borders,
    fidelity: StyleFidelity,
) -> Result<Vec<(&'static str, Option<String>)>> {
    let line = |border: Border| -> Result<String> {
        let mut line = border_line(border.style, fidelity)?.to_owned();
        if let Some(color) = border.color {
            let _ = write!(line, " {color}");
        }
        Ok(line)
    };
    let mut cell = Vec::new();
    for (border, name, widths) in [
        (borders.top, "fo:border-top", "style:border-line-width-top"),
        (
            borders.bottom,
            "fo:border-bottom",
            "style:border-line-width-bottom",
        ),
        (
            borders.left,
            "fo:border-left",
            "style:border-line-width-left",
        ),
        (
            borders.right,
            "fo:border-right",
            "style:border-line-width-right",
        ),
    ] {
        if let Some(border) = border {
            cell.extend([(name, Some(line(border)?)), (widths, None)]);
        }
    }
    if let Some(diagonal) = borders.diagonal {
        let direction = diagonal.direction;
        for (has, name, widths) in [
            (
                direction.has_up(),
                "style:diagonal-bl-tr",
                "style:diagonal-bl-tr-widths",
            ),
            (
                direction.has_down(),
                "style:diagonal-tl-br",
                "style:diagonal-tl-br-widths",
            ),
        ] {
            let line = if has {
                line(diagonal.border)?
            } else {
                "none".to_owned()
            };
            cell.extend([(name, Some(line)), (widths, None)]);
        }
    }
    Ok(cell)
}

/// The part of [`changes`] of the Font.
fn font_changes(font: &Font) -> Vec<(&'static str, Option<String>)> {
    let set = |value: &str| Some(value.to_owned());
    let mut text = Vec::new();
    if let Some(name) = &font.name {
        let mut face = String::new();
        crate::xml::push_attribute(&mut face, name);
        text.push(("style:font-name", Some(face)));
        // What the style says of the old font.
        for hint in [
            "fo:font-family",
            "style:font-family-generic",
            "style:font-pitch",
            "style:font-charset",
            "style:font-style-name",
        ] {
            text.push((hint, None));
        }
    }
    if let Some(size) = font.size {
        text.push(("fo:font-size", Some(format!("{size}pt"))));
        text.push(("style:font-size-rel", None));
    }
    if let Some(bold) = font.bold {
        text.push(("fo:font-weight", set(if bold { "bold" } else { "normal" })));
    }
    if let Some(italic) = font.italic {
        let value = if italic { "italic" } else { "normal" };
        text.push(("fo:font-style", set(value)));
    }
    if let Some(underline) = font.underline {
        // §20.391: ODF has no accounting underline (#193).
        let kind = match underline {
            Underline::None => None,
            Underline::Single | Underline::SingleAccounting => Some("single"),
            Underline::Double | Underline::DoubleAccounting => Some("double"),
        };
        let line = if kind.is_some() { "solid" } else { "none" };
        text.push(("style:text-underline-style", set(line)));
        text.push(("style:text-underline-type", kind.and_then(set)));
    }
    if let Some(on) = font.strikethrough {
        // §20.374: a type `none` would take the line away.
        let (line, kind) = if on {
            ("solid", set("single"))
        } else {
            ("none", None)
        };
        text.push(("style:text-line-through-style", set(line)));
        text.push(("style:text-line-through-type", kind));
    }
    if let Some(color) = font.color {
        text.push(("fo:color", Some(color.to_string())));
        text.push(("style:use-window-font-color", None));
    }
    if let Some(script) = font.script {
        let position = match script {
            Script::Baseline => "0% 100%",
            Script::Superscript => "super 58%",
            Script::Subscript => "sub 58%",
        };
        text.push(("style:text-position", set(position)));
    }
    text
}

/// The margins of an indent (§20.207, §20.208), which Excel keeps in ods
/// only for a text to the left or to the right; to the right both, since
/// Excel reads the right one and LibreOffice the left one (spec §5.3).
fn margins(style: &Style, fidelity: StyleFidelity) -> Result<String> {
    let Some(indent) = style.indent.filter(|&indent| indent > 0) else {
        return Ok(String::new());
    };
    let margin = f64::from(u32::from(indent) * INDENT_LEVEL) / 1000.0;
    let left = format!(r#" fo:margin-left="{margin}cm""#);
    let (margins, exact) = match style.h_align {
        Some(HAlign::Left) => (left, true),
        Some(HAlign::Right) => (format!(r#"{left} fo:margin-right="{margin}cm""#), true),
        _ => (String::new(), false),
    };
    approximate(
        margins,
        exact,
        &format_args!("the indent {indent} of a text not aligned to the left or to the right"),
        fidelity,
    )
}

/// The `fo:text-align` of a horizontal alignment, and whether it repeats
/// the content (§20.342); `None` for `General`, which aligns by the type
/// of the Value.
fn h_align(align: Option<HAlign>, fidelity: StyleFidelity) -> Result<Option<(&'static str, bool)>> {
    let Some(align) = align else {
        return Ok(None);
    };
    let (text_align, exact) = match align {
        HAlign::General => return Ok(None),
        HAlign::Left => ("start", true),
        HAlign::Center => ("center", true),
        HAlign::Right => ("end", true),
        HAlign::Justify => ("justify", true),
        HAlign::Fill => return Ok(Some(("start", true))),
        HAlign::CenterContinuous => ("center", false),
        HAlign::Distributed => ("justify", false),
    };
    approximate(
        Some((text_align, false)),
        exact,
        &format_args!("the horizontal alignment {align:?}"),
        fidelity,
    )
}

/// The `style:vertical-align` of a vertical alignment (§20.396.2).
fn v_align(align: VAlign, fidelity: StyleFidelity) -> Result<&'static str> {
    let (value, exact) = match align {
        VAlign::Top => ("top", true),
        VAlign::Center => ("middle", true),
        VAlign::Bottom => ("bottom", true),
        VAlign::Justify => ("top", false),
        VAlign::Distributed => ("middle", false),
    };
    approximate(
        value,
        exact,
        &format_args!("the vertical alignment {align:?}"),
        fidelity,
    )
}

/// `value`, the ods form of `attribute`, if it is `exact` or `fidelity`
/// allows an approximation.
fn approximate<T>(
    value: T,
    exact: bool,
    attribute: &dyn fmt::Display,
    fidelity: StyleFidelity,
) -> Result<T> {
    if exact || fidelity == StyleFidelity::Approximate {
        Ok(value)
    } else {
        Err(Error::new(
            ErrorKind::InvalidValue,
            format!("{attribute} has no exact form in ods, and the Style Fidelity is Strict"),
        ))
    }
}

/// The attributes of `style:table-cell-properties` (§17.18).
fn cell_properties(
    style: &Style,
    h_align: Option<(&str, bool)>,
    fidelity: StyleFidelity,
) -> Result<String> {
    let mut out = String::new();
    if let Some(fill) = style.fill {
        // §20.182
        let _ = write!(out, r#" fo:background-color="{fill}""#);
    }
    borders(&mut out, style, fidelity)?;
    if let Some((_, repeat)) = h_align {
        // §20.364: the fo:text-align of the paragraph, not the type of the
        // Value.
        out.push_str(r#" style:text-align-source="fix""#);
        if repeat {
            out.push_str(r#" style:repeat-content="true""#);
        }
    }
    if let Some(align) = style.v_align {
        let _ = write!(
            out,
            r#" style:vertical-align="{}""#,
            v_align(align, fidelity)?
        );
    }
    if style.wrap_text == Some(true) {
        // §20.230
        out.push_str(r#" fo:wrap-option="wrap""#);
    }
    if style.shrink_to_fit == Some(true) {
        // §20.360
        out.push_str(r#" style:shrink-to-fit="true""#);
    }
    if let Some(rotation) = style.rotation {
        // §20.347: counterclockwise degrees, as Excel writes -45 as 315.
        let _ = write!(
            out,
            r#" style:rotation-angle="{}""#,
            rotation.rem_euclid(360)
        );
    }
    if style.vertical_text == Some(true) {
        // §20.263: top to bottom.
        out.push_str(r#" style:direction="ttb""#);
    }
    // §20.253; a locked Cell whose Formula shows is the default.
    let protect = match (style.locked != Some(false), style.hidden == Some(true)) {
        (false, false) => Some("none"),
        (true, true) => Some("hidden-and-protected"),
        (false, true) => Some("formula-hidden"),
        (true, false) => None,
    };
    if let Some(protect) = protect {
        let _ = write!(out, r#" style:cell-protect="{protect}""#);
    }
    Ok(out)
}

/// The borders side by side, as Excel writes them (§20.183), and the
/// diagonal lines (§20.259, §20.261).
fn borders(out: &mut String, style: &Style, fidelity: StyleFidelity) -> Result<()> {
    let borders = &style.borders;
    let diagonal = |has: fn(DiagonalDirection) -> bool| {
        borders
            .diagonal
            .filter(|diagonal| has(diagonal.direction))
            .map(|diagonal| diagonal.border)
    };
    for (name, border) in [
        ("fo:border-top", borders.top),
        ("fo:border-bottom", borders.bottom),
        ("fo:border-left", borders.left),
        ("fo:border-right", borders.right),
        ("style:diagonal-bl-tr", diagonal(DiagonalDirection::has_up)),
        (
            "style:diagonal-tl-br",
            diagonal(DiagonalDirection::has_down),
        ),
    ] {
        if let Some(border) = border {
            let _ = write!(out, r#" {name}=""#);
            out.push_str(border_line(border.style, fidelity)?);
            if let Some(color) = border.color {
                let _ = write!(out, " {color}");
            }
            out.push('"');
        }
    }
    Ok(())
}

/// The width and style of a border line (§20.183.3, XSL §7.8.20), with
/// widths that Excel and LibreOffice both read: a keyword `thin` is a
/// hairline in LibreOffice (#416). ODF has no hair nor dash-dot lines (#352).
fn border_line(style: BorderStyle, fidelity: StyleFidelity) -> Result<&'static str> {
    let (line, exact) = match style {
        BorderStyle::Thin => ("0.74pt solid", true),
        BorderStyle::Medium => ("2pt solid", true),
        BorderStyle::Thick => ("thick solid", true),
        BorderStyle::Dashed => ("0.74pt dashed", true),
        BorderStyle::MediumDashed => ("2pt dashed", true),
        BorderStyle::Dotted => ("0.74pt dotted", true),
        BorderStyle::Double => ("2.49pt double", true),
        BorderStyle::Hair => ("0.06pt solid", false),
        BorderStyle::DashDot | BorderStyle::DashDotDot => ("0.74pt dashed", false),
        BorderStyle::MediumDashDot | BorderStyle::MediumDashDotDot | BorderStyle::SlantDashDot => {
            ("2pt dashed", false)
        }
    };
    approximate(
        line,
        exact,
        &format_args!("the border style {style:?}"),
        fidelity,
    )
}

/// The declaration of the font `name` that a `style:font-name` cites
/// (§16.23, §20.277), with its own name.
pub(crate) fn font_face(name: &str) -> String {
    named_font_face(name, name)
}

/// The declaration `face` of the font `name`. `svg:font-family` is a CSS font
/// family (§19.532, CSS 2 §15.3.2): quoted, as Excel writes it, unless it is
/// an identifier other than a keyword of CSS 2.1 §15.3, in any ASCII case
/// (§4.1.3), with `\` before `"` and `\` (CSS 2 §4.3.7).
pub(crate) fn named_font_face(face: &str, name: &str) -> String {
    const KEYWORDS: [&str; 8] = [
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "inherit",
        "initial",
        "default",
    ];
    let identifier = name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(name));
    let mut family = String::new();
    if identifier {
        family.push_str(name);
    } else {
        family.push('"');
        for c in name.chars() {
            if matches!(c, '"' | '\\') {
                family.push('\\');
            }
            family.push(c);
        }
        family.push('"');
    }
    let mut out = String::from(r#"<style:font-face style:name=""#);
    crate::xml::push_attribute(&mut out, face);
    out.push_str(r#"" svg:font-family=""#);
    crate::xml::push_attribute(&mut out, &family);
    out.push_str(r#""/>"#);
    out
}

/// `<name attributes/>`, if there are attributes.
fn element(out: &mut String, name: &str, attributes: &str) {
    if !attributes.is_empty() {
        let _ = write!(out, "<{name}{attributes}/>");
    }
}

/// The attributes of `style:text-properties` (§16.29.29): the Western
/// font only, not `-asian` nor `-complex`.
fn text_properties(font: &Font, fidelity: StyleFidelity) -> Result<String> {
    let mut out = String::new();
    if let Some(name) = &font.name {
        // §20.277: the name of a style:font-face, which the writer declares.
        out.push_str(r#" style:font-name=""#);
        crate::xml::push_attribute(&mut out, name);
        out.push('"');
    }
    if let Some(size) = font.size {
        let _ = write!(out, r#" fo:font-size="{size}pt""#);
    }
    if font.bold == Some(true) {
        out.push_str(r#" fo:font-weight="bold""#);
    }
    if font.italic == Some(true) {
        out.push_str(r#" fo:font-style="italic""#);
    }
    // §20.391: ODF has no accounting underline (#193).
    let line = match font.underline {
        None | Some(Underline::None) => None,
        Some(Underline::Single) => Some(("single", true)),
        Some(Underline::Double) => Some(("double", true)),
        Some(Underline::SingleAccounting) => Some(("single", false)),
        Some(Underline::DoubleAccounting) => Some(("double", false)),
    };
    if let (Some((kind, exact)), Some(underline)) = (line, font.underline) {
        let kind = approximate(
            kind,
            exact,
            &format_args!("the underline {underline:?}"),
            fidelity,
        )?;
        let _ = write!(
            out,
            r#" style:text-underline-style="solid" style:text-underline-type="{kind}""#
        );
    }
    if font.strikethrough == Some(true) {
        out.push_str(r#" style:text-line-through-style="solid""#);
    }
    if let Some(color) = font.color {
        let _ = write!(out, r#" fo:color="{color}""#);
    }
    if let Some(script) = font.script {
        // §20.384: as LibreOffice writes it, which Excel reads too.
        out.push_str(match script {
            Script::Baseline => "",
            Script::Superscript => r#" style:text-position="super 58%""#,
            Script::Subscript => r#" style:text-position="sub 58%""#,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(style: &Style) -> String {
        properties(style, StyleFidelity::Approximate).unwrap()
    }

    // ODF 1.4 Part 3 §16.29.29, §20.193: as Excel writes a bold font in
    // `styles.ods` (ce3), Western only.
    #[test]
    fn bold_font_is_a_text_property() {
        let mut style = Style::default();
        style.font.bold = Some(true);
        assert_eq!(
            written(&style),
            r#"<style:text-properties fo:font-weight="bold"/>"#
        );
    }

    // ODF 1.4 Part 3 §16.29.29: `styles.ods` of Excel, ce2 and ce4–ce8.
    #[test]
    fn font_attributes_are_text_properties() {
        let mut style = Style::default();
        style.font.name = Some("Arial".into());
        style.font.size = Some(14.0);
        style.font.italic = Some(true);
        style.font.underline = Some(Underline::Double);
        style.font.strikethrough = Some(true);
        style.font.color = Some(crate::Color::rgb(0xFF, 0, 0));
        assert_eq!(
            written(&style),
            concat!(
                r#"<style:text-properties style:font-name="Arial" fo:font-size="14pt""#,
                r#" fo:font-style="italic" style:text-underline-style="solid""#,
                r#" style:text-underline-type="double" style:text-line-through-style="solid""#,
                r##" fo:color="#FF0000"/>"##
            )
        );
        style.font = crate::Font::default();
        style.font.size = Some(10.5);
        style.font.underline = Some(Underline::Single);
        assert_eq!(
            written(&style),
            concat!(
                r#"<style:text-properties fo:font-size="10.5pt" style:text-underline-style="solid""#,
                r#" style:text-underline-type="single"/>"#
            )
        );
    }

    // ODF 1.4 Part 3 §20.384; spec §5.3: as LibreOffice writes them.
    #[test]
    fn superscript_and_subscript_are_text_positions() {
        for (script, position) in [
            (Script::Superscript, "super 58%"),
            (Script::Subscript, "sub 58%"),
        ] {
            let mut style = Style::default();
            style.font.script = Some(script);
            assert_eq!(
                properties(&style, StyleFidelity::Strict).unwrap(),
                format!(r#"<style:text-properties style:text-position="{position}"/>"#)
            );
        }
    }

    // Spec §5.3: ODF has no accounting underline (#193).
    #[test]
    fn accounting_underlines_fail_with_strict_fidelity() {
        for (underline, kind) in [
            (Underline::SingleAccounting, "single"),
            (Underline::DoubleAccounting, "double"),
        ] {
            let mut style = Style::default();
            style.font.underline = Some(underline);
            assert_eq!(
                written(&style),
                format!(
                    r#"<style:text-properties style:text-underline-style="solid" style:text-underline-type="{kind}"/>"#
                )
            );
            let error = properties(&style, StyleFidelity::Strict).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue);
            assert!(
                error.to_string().contains(&format!("{underline:?}")),
                "{error}"
            );
        }
    }

    fn bordered(style: BorderStyle) -> Style {
        let mut bordered = Style::default();
        bordered.borders.bottom = Some(crate::Border::new(style, None));
        bordered
    }

    // ODF 1.4 Part 3 §20.183, XSL §7.8.20: `styles.ods` of Excel,
    // ce13–ce21 and ce26.
    #[test]
    fn borders_are_written_side_by_side() {
        for (style, line) in [
            (BorderStyle::Thin, "0.74pt solid"),
            (BorderStyle::Medium, "2pt solid"),
            (BorderStyle::Thick, "thick solid"),
            (BorderStyle::Dashed, "0.74pt dashed"),
            (BorderStyle::MediumDashed, "2pt dashed"),
            (BorderStyle::Dotted, "0.74pt dotted"),
            (BorderStyle::Double, "2.49pt double"),
        ] {
            assert_eq!(
                properties(&bordered(style), StyleFidelity::Strict).unwrap(),
                format!(r#"<style:table-cell-properties fo:border-bottom="{line}"/>"#)
            );
        }
        let mut style = Style::default();
        let blue = Some(crate::Color::rgb(0, 0, 0xFF));
        style.borders.top = Some(crate::Border::new(BorderStyle::Thick, blue));
        style.borders.right = Some(crate::Border::new(BorderStyle::Dotted, None));
        style.borders.left = Some(crate::Border::new(
            BorderStyle::Thin,
            Some(crate::Color::rgb(0xFF, 0, 0)),
        ));
        assert_eq!(
            written(&style),
            concat!(
                r##"<style:table-cell-properties fo:border-top="thick solid #0000FF""##,
                r##" fo:border-left="0.74pt solid #FF0000" fo:border-right="0.74pt dotted"/>"##
            )
        );
    }

    // Spec §5.3: ODF has no hair nor dash-dot lines (#352).
    #[test]
    fn approximate_borders_fail_with_strict_fidelity() {
        for (style, line) in [
            (BorderStyle::Hair, "0.06pt solid"),
            (BorderStyle::DashDot, "0.74pt dashed"),
            (BorderStyle::DashDotDot, "0.74pt dashed"),
            (BorderStyle::MediumDashDot, "2pt dashed"),
            (BorderStyle::MediumDashDotDot, "2pt dashed"),
            (BorderStyle::SlantDashDot, "2pt dashed"),
        ] {
            assert_eq!(
                written(&bordered(style)),
                format!(r#"<style:table-cell-properties fo:border-bottom="{line}"/>"#)
            );
            let error = properties(&bordered(style), StyleFidelity::Strict).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue);
            assert!(error.to_string().contains(&format!("{style:?}")), "{error}");
            assert!(error.to_string().contains("ods"), "{error}");
        }
    }

    // ODF 1.4 Part 3 §17.18, §17.6: `styles.ods` of Excel, ce9 and
    // ce28–ce47, without the attributes that only repeat the defaults.
    #[test]
    fn fill_alignment_and_protection_are_cell_properties() {
        let style = Style {
            fill: Some(crate::Color::rgb(0xFF, 0xC0, 0)),
            v_align: Some(VAlign::Center),
            wrap_text: Some(true),
            shrink_to_fit: Some(true),
            rotation: Some(-45),
            locked: Some(false),
            ..Style::default()
        };
        assert_eq!(
            written(&style),
            concat!(
                r##"<style:table-cell-properties fo:background-color="#FFC000""##,
                r#" style:vertical-align="middle" fo:wrap-option="wrap""#,
                r#" style:shrink-to-fit="true" style:rotation-angle="315""#,
                r#" style:cell-protect="none"/>"#
            )
        );
        let style = Style {
            h_align: Some(HAlign::Right),
            v_align: Some(VAlign::Top),
            rotation: Some(90),
            hidden: Some(true),
            ..Style::default()
        };
        assert_eq!(
            written(&style),
            concat!(
                r#"<style:table-cell-properties style:text-align-source="fix""#,
                r#" style:vertical-align="top" style:rotation-angle="90""#,
                r#" style:cell-protect="hidden-and-protected"/>"#,
                r#"<style:paragraph-properties fo:text-align="end"/>"#
            )
        );
    }

    // ODF 1.4 Part 3 §20.223, §20.364, §20.342.
    #[test]
    fn horizontal_alignments() {
        for (align, cell, paragraph) in [
            (HAlign::General, "", ""),
            (HAlign::Left, r#" style:text-align-source="fix""#, "start"),
            (
                HAlign::Center,
                r#" style:text-align-source="fix""#,
                "center",
            ),
            (
                HAlign::Justify,
                r#" style:text-align-source="fix""#,
                "justify",
            ),
            (
                HAlign::Fill,
                r#" style:text-align-source="fix" style:repeat-content="true""#,
                "start",
            ),
        ] {
            let style = Style {
                h_align: Some(align),
                ..Style::default()
            };
            let mut expected = String::new();
            if !cell.is_empty() {
                expected = format!(
                    r#"<style:table-cell-properties{cell}/><style:paragraph-properties fo:text-align="{paragraph}"/>"#
                );
            }
            assert_eq!(
                properties(&style, StyleFidelity::Strict).unwrap(),
                expected,
                "{align:?}"
            );
        }
    }

    // §20.259, §20.261: as Excel writes them.
    #[test]
    fn diagonal_lines_are_cell_properties() {
        let thin = crate::Border::new(BorderStyle::Medium, Some(crate::Color::rgb(0xFF, 0, 0)));
        let up = r#" style:diagonal-bl-tr="2pt solid #FF0000""#;
        let down = r#" style:diagonal-tl-br="2pt solid #FF0000""#;
        for (direction, up, down) in [
            (DiagonalDirection::Up, up, ""),
            (DiagonalDirection::Down, "", down),
            (DiagonalDirection::Both, up, down),
        ] {
            let mut style = Style::default();
            style.borders.diagonal = Some(crate::Diagonal::new(direction, thin));
            assert_eq!(
                properties(&style, StyleFidelity::Strict).unwrap(),
                format!("<style:table-cell-properties{up}{down}/>")
            );
        }
    }

    // §20.207, §20.208; spec §5.3 (user decision, #827 11.3b): 0.353cm a
    // level as Excel writes it, to the right in both margins; with another
    // alignment ods has no indent.
    #[test]
    fn indents_are_margins() {
        let indented = |h_align, indent| Style {
            h_align,
            indent: Some(indent),
            ..Style::default()
        };
        for (align, indent, paragraph) in [
            (HAlign::Left, 2, r#""start" fo:margin-left="0.706cm""#),
            (HAlign::Left, 250, r#""start" fo:margin-left="88.25cm""#),
            (
                HAlign::Right,
                3,
                r#""end" fo:margin-left="1.059cm" fo:margin-right="1.059cm""#,
            ),
            (HAlign::Center, 0, r#""center""#),
        ] {
            assert_eq!(
                properties(&indented(Some(align), indent), StyleFidelity::Strict).unwrap(),
                format!(
                    r#"<style:table-cell-properties style:text-align-source="fix"/><style:paragraph-properties fo:text-align={paragraph}/>"#
                )
            );
        }
        for align in [
            None,
            Some(HAlign::General),
            Some(HAlign::Center),
            Some(HAlign::Fill),
        ] {
            let style = indented(align, 2);
            assert_eq!(written(&style), written(&indented(align, 0)));
            let error = properties(&style, StyleFidelity::Strict).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue);
        }
    }

    // Spec §5.3: CenterContinuous ≈ center, Distributed ≈ justify, and
    // vertical Justify ≈ top, Distributed ≈ middle.
    #[test]
    fn approximate_alignments_fail_with_strict_fidelity() {
        for (style, expected) in [
            (
                Style {
                    h_align: Some(HAlign::CenterContinuous),
                    ..Style::default()
                },
                r#"<style:table-cell-properties style:text-align-source="fix"/><style:paragraph-properties fo:text-align="center"/>"#,
            ),
            (
                Style {
                    h_align: Some(HAlign::Distributed),
                    ..Style::default()
                },
                r#"<style:table-cell-properties style:text-align-source="fix"/><style:paragraph-properties fo:text-align="justify"/>"#,
            ),
            (
                Style {
                    v_align: Some(VAlign::Justify),
                    ..Style::default()
                },
                r#"<style:table-cell-properties style:vertical-align="top"/>"#,
            ),
            (
                Style {
                    v_align: Some(VAlign::Distributed),
                    ..Style::default()
                },
                r#"<style:table-cell-properties style:vertical-align="middle"/>"#,
            ),
        ] {
            assert_eq!(written(&style), expected);
            let error = properties(&style, StyleFidelity::Strict).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue);
        }
    }

    // ODF 1.4 Part 3 §20.347, §20.263: `styles.ods` of Excel, ce41–ce45.
    #[test]
    fn rotation_and_vertical_text() {
        for (rotation, angle) in [(0, "0"), (45, "45"), (-90, "270"), (-1, "359")] {
            let style = Style {
                rotation: Some(rotation),
                ..Style::default()
            };
            assert_eq!(
                written(&style),
                format!(r#"<style:table-cell-properties style:rotation-angle="{angle}"/>"#)
            );
        }
        let style = Style {
            vertical_text: Some(true),
            ..Style::default()
        };
        assert_eq!(
            written(&style),
            r#"<style:table-cell-properties style:direction="ttb"/>"#
        );
    }

    // Spec §5.3: locked alone is the default.
    #[test]
    fn protection() {
        for (locked, hidden, protect) in [
            (Some(false), None, Some("none")),
            (Some(false), Some(false), Some("none")),
            (None, Some(true), Some("hidden-and-protected")),
            (Some(true), Some(true), Some("hidden-and-protected")),
            (Some(false), Some(true), Some("formula-hidden")),
            (Some(true), None, None),
            (Some(true), Some(false), None),
            (None, Some(false), None),
        ] {
            let style = Style {
                locked,
                hidden,
                ..Style::default()
            };
            let expected = protect.map_or(String::new(), |protect| {
                format!(r#"<style:table-cell-properties style:cell-protect="{protect}"/>"#)
            });
            assert_eq!(written(&style), expected, "{locked:?} {hidden:?}");
        }
    }

    // ODF 1.4 Part 3 §16.23, §19.532, CSS 2 §15.3.2: `styles.ods` of
    // Excel: a name with a space is quoted.
    #[test]
    fn font_faces_are_declared_as_excel_does() {
        assert_eq!(
            font_face("Arial"),
            r#"<style:font-face style:name="Arial" svg:font-family="Arial"/>"#
        );
        assert_eq!(
            font_face("Aptos Narrow"),
            r#"<style:font-face style:name="Aptos Narrow" svg:font-family="&quot;Aptos Narrow&quot;"/>"#
        );
        assert_eq!(
            font_face(r#"A "b" \c 1"#),
            r#"<style:font-face style:name="A &quot;b&quot; \c 1" svg:font-family="&quot;A \&quot;b\&quot; \\c 1&quot;"/>"#
        );
        assert_eq!(
            font_face("1Font"),
            r#"<style:font-face style:name="1Font" svg:font-family="&quot;1Font&quot;"/>"#
        );
    }

    // CSS 2.1 §15.3: a family named as a keyword is quoted, or it is the
    // keyword; keywords ignore ASCII case (§4.1.3).
    #[test]
    fn font_faces_named_as_css_keywords_are_quoted() {
        for name in [
            "serif",
            "sans-serif",
            "monospace",
            "cursive",
            "fantasy",
            "inherit",
            "initial",
            "default",
            "Serif",
            "MONOSPACE",
        ] {
            assert_eq!(
                font_face(name),
                format!(
                    r#"<style:font-face style:name="{name}" svg:font-family="&quot;{name}&quot;"/>"#
                )
            );
        }
        assert_eq!(
            font_face("serifs"),
            r#"<style:font-face style:name="serifs" svg:font-family="serifs"/>"#
        );
    }

    // Spec §5.3: a false flag is the default: nothing to write.
    #[test]
    fn default_style_has_no_properties() {
        let mut style = Style::default();
        style.font.bold = Some(false);
        style.font.italic = Some(false);
        style.font.strikethrough = Some(false);
        style.wrap_text = Some(false);
        style.shrink_to_fit = Some(false);
        style.vertical_text = Some(false);
        assert_eq!(written(&style), "");
    }
}
