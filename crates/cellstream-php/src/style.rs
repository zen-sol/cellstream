//! The Style of the PHP API (§7): value objects like those of `values.rs`,
//! with `with()` for a copy with some properties changed (Q15).

// On the module: the lint fires in the code `#[php_impl]` generates beside
// the impl block, for `hAlign` and the others of `Style`.
#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]

use crate::enums::{BorderStyle, HAlign, Underline, VAlign};
use crate::exception;
use crate::values::Object;
use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;

/// Adds the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module
        .class::<Style>()
        .class::<Font>()
        .class::<Borders>()
        .class::<Border>()
}

/// The Style of a row or a Cell (§5.3); `null` is the default of the File
/// Format.
#[php_class]
#[php(name = "CellStream\\Style")]
#[php(flags = ClassFlags::Final)]
pub struct Style {
    font: Option<Object<Font>>,
    fill: Option<String>,
    borders: Option<Object<Borders>>,
    h_align: Option<HAlign>,
    v_align: Option<VAlign>,
    wrap_text: Option<bool>,
    shrink_to_fit: Option<bool>,
    rotation: Option<i64>,
    vertical_text: Option<bool>,
    locked: Option<bool>,
    hidden: Option<bool>,
    number_format: Option<String>,
}

impl Style {
    /// The Style of the Core as a PHP object, `None` for the default (§7.2).
    ///
    /// # Errors
    ///
    /// When PHP cannot create an object.
    pub fn read(style: &cellstream::Style) -> PhpResult<Option<Object<Self>>> {
        if *style == cellstream::Style::default() {
            return Ok(None);
        }
        let font = &style.font;
        let font = if *font == cellstream::Font::default() {
            None
        } else {
            Some(Object::new(Font {
                name: font.name.clone(),
                size: font.size,
                bold: font.bold,
                italic: font.italic,
                underline: font.underline.map(Into::into),
                strikethrough: font.strikethrough,
                color: font.color.map(|color| color.to_string()),
            })?)
        };
        let borders = style.borders;
        let borders = if borders == cellstream::Borders::default() {
            None
        } else {
            Some(Object::new(Borders {
                top: Border::read(borders.top)?,
                right: Border::read(borders.right)?,
                bottom: Border::read(borders.bottom)?,
                left: Border::read(borders.left)?,
            })?)
        };
        Ok(Some(Object::new(Self {
            font,
            fill: style.fill.map(|color| color.to_string()),
            borders,
            h_align: style.h_align.map(Into::into),
            v_align: style.v_align.map(Into::into),
            wrap_text: style.wrap_text,
            shrink_to_fit: style.shrink_to_fit,
            rotation: style.rotation.map(i64::from),
            vertical_text: style.vertical_text,
            locked: style.locked,
            hidden: style.hidden,
            number_format: style.number_format.clone(),
        })?))
    }
}

impl Style {
    /// The Style for the Core; the Core checks the rest when it registers it
    /// (§7.2, Q7).
    ///
    /// # Errors
    ///
    /// `InvalidValue` for a colour that is not hex RGB, or a rotation
    /// outside an `i16`.
    pub fn write(&self) -> PhpResult<cellstream::Style> {
        let mut style = cellstream::Style::default();
        if let Some(font) = &self.font {
            let font = font.get()?;
            let core = &mut style.font;
            core.name.clone_from(&font.name);
            core.size = font.size;
            core.bold = font.bold;
            core.italic = font.italic;
            core.underline = font.underline.map(Into::into);
            core.strikethrough = font.strikethrough;
            core.color = color(font.color.as_deref(), "Font::$color")?;
        }
        style.fill = color(self.fill.as_deref(), "Style::$fill")?;
        if let Some(borders) = &self.borders {
            let borders = borders.get()?;
            let side = |border: &Option<Object<Border>>| -> PhpResult<_> {
                border
                    .as_ref()
                    .map(|border| {
                        let border = border.get()?;
                        let color = color(border.color.as_deref(), "Border::$color")?;
                        Ok(cellstream::Border::new(border.style.into(), color))
                    })
                    .transpose()
            };
            style.borders.top = side(&borders.top)?;
            style.borders.right = side(&borders.right)?;
            style.borders.bottom = side(&borders.bottom)?;
            style.borders.left = side(&borders.left)?;
        }
        style.h_align = self.h_align.map(Into::into);
        style.v_align = self.v_align.map(Into::into);
        style.wrap_text = self.wrap_text;
        style.shrink_to_fit = self.shrink_to_fit;
        style.rotation = self
            .rotation
            .map(|rotation| {
                i16::try_from(rotation).map_err(|_| {
                    exception::invalid_value(&format!(
                        "the rotation {rotation} of Style::$rotation is outside -90 to 90 degrees"
                    ))
                })
            })
            .transpose()?;
        style.vertical_text = self.vertical_text;
        style.locked = self.locked;
        style.hidden = self.hidden;
        style.number_format.clone_from(&self.number_format);
        Ok(style)
    }
}

/// The colour of `text`: 3 or 6 hex digits, in any case, after an optional
/// `#` (7.14c, user decision).
fn color(text: Option<&str>, property: &str) -> PhpResult<Option<cellstream::Color>> {
    let Some(text) = text else {
        return Ok(None);
    };
    let digits = text.strip_prefix('#').unwrap_or(text);
    let nibbles: Option<Vec<u8>> = digits
        .chars()
        .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
        .collect();
    let rgb = match nibbles.as_deref() {
        // #F00 is #FF0000.
        Some(&[r, g, b]) => (r * 0x11, g * 0x11, b * 0x11),
        Some(&[r1, r2, g1, g2, b1, b2]) => (r1 << 4 | r2, g1 << 4 | g2, b1 << 4 | b2),
        _ => {
            return Err(exception::invalid_value(&format!(
                "the colour \"{text}\" of {property} is not 3 or 6 hex digits"
            )));
        }
    };
    Ok(Some(cellstream::Color::rgb(rgb.0, rgb.1, rgb.2)))
}

impl Border {
    /// A Border of the Core as a PHP object.
    fn read(border: Option<cellstream::Border>) -> PhpResult<Option<Object<Self>>> {
        let Some(border) = border else {
            return Ok(None);
        };
        Ok(Some(Object::new(Self {
            style: border.style.into(),
            color: border.color.map(|color| color.to_string()),
        })?))
    }
}

#[php_impl]
impl Style {
    #[expect(clippy::too_many_arguments, reason = "the constructor of §7")]
    fn __construct(
        font: Option<Object<Font>>,
        fill: Option<String>,
        borders: Option<Object<Borders>>,
        hAlign: Option<HAlign>,
        vAlign: Option<VAlign>,
        wrapText: Option<bool>,
        shrinkToFit: Option<bool>,
        rotation: Option<i64>,
        verticalText: Option<bool>,
        locked: Option<bool>,
        hidden: Option<bool>,
        numberFormat: Option<String>,
    ) -> Self {
        Self {
            font,
            fill,
            borders,
            h_align: hAlign,
            v_align: vAlign,
            wrap_text: wrapText,
            shrink_to_fit: shrinkToFit,
            rotation,
            vertical_text: verticalText,
            locked,
            hidden,
            number_format: numberFormat,
        }
    }

    /// A copy with the given properties changed; `null` keeps one.
    #[expect(clippy::too_many_arguments, reason = "the with() of §7")]
    fn with(
        &self,
        font: Option<Object<Font>>,
        fill: Option<String>,
        borders: Option<Object<Borders>>,
        hAlign: Option<HAlign>,
        vAlign: Option<VAlign>,
        wrapText: Option<bool>,
        shrinkToFit: Option<bool>,
        rotation: Option<i64>,
        verticalText: Option<bool>,
        locked: Option<bool>,
        hidden: Option<bool>,
        numberFormat: Option<String>,
    ) -> Self {
        Self {
            font: font.or_else(|| self.font.clone()),
            fill: fill.or_else(|| self.fill.clone()),
            borders: borders.or_else(|| self.borders.clone()),
            h_align: hAlign.or(self.h_align),
            v_align: vAlign.or(self.v_align),
            wrap_text: wrapText.or(self.wrap_text),
            shrink_to_fit: shrinkToFit.or(self.shrink_to_fit),
            rotation: rotation.or(self.rotation),
            vertical_text: verticalText.or(self.vertical_text),
            locked: locked.or(self.locked),
            hidden: hidden.or(self.hidden),
            number_format: numberFormat.or_else(|| self.number_format.clone()),
        }
    }

    #[php(getter)]
    fn get_font(&self) -> Option<Object<Font>> {
        self.font.clone()
    }

    /// The solid fill, `#RRGGBB`.
    #[php(getter)]
    fn get_fill(&self) -> Option<String> {
        self.fill.clone()
    }

    #[php(getter)]
    fn get_borders(&self) -> Option<Object<Borders>> {
        self.borders.clone()
    }

    #[php(getter)]
    fn get_h_align(&self) -> Option<HAlign> {
        self.h_align
    }

    #[php(getter)]
    fn get_v_align(&self) -> Option<VAlign> {
        self.v_align
    }

    #[php(getter)]
    fn get_wrap_text(&self) -> Option<bool> {
        self.wrap_text
    }

    #[php(getter)]
    fn get_shrink_to_fit(&self) -> Option<bool> {
        self.shrink_to_fit
    }

    /// In degrees.
    #[php(getter)]
    fn get_rotation(&self) -> Option<i64> {
        self.rotation
    }

    #[php(getter)]
    fn get_vertical_text(&self) -> Option<bool> {
        self.vertical_text
    }

    #[php(getter)]
    fn get_locked(&self) -> Option<bool> {
        self.locked
    }

    #[php(getter)]
    fn get_hidden(&self) -> Option<bool> {
        self.hidden
    }

    /// In the syntax of Excel.
    #[php(getter)]
    fn get_number_format(&self) -> Option<String> {
        self.number_format.clone()
    }
}

/// The Font of a Style.
#[php_class]
#[php(name = "CellStream\\Font")]
#[php(flags = ClassFlags::Final)]
pub struct Font {
    name: Option<String>,
    size: Option<f64>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<Underline>,
    strikethrough: Option<bool>,
    color: Option<String>,
}

#[php_impl]
impl Font {
    fn __construct(
        name: Option<String>,
        size: Option<f64>,
        bold: Option<bool>,
        italic: Option<bool>,
        underline: Option<Underline>,
        strikethrough: Option<bool>,
        color: Option<String>,
    ) -> Self {
        Self {
            name,
            size,
            bold,
            italic,
            underline,
            strikethrough,
            color,
        }
    }

    /// A copy with the given properties changed; `null` keeps one.
    #[expect(clippy::too_many_arguments, reason = "the with() of §7")]
    fn with(
        &self,
        name: Option<String>,
        size: Option<f64>,
        bold: Option<bool>,
        italic: Option<bool>,
        underline: Option<Underline>,
        strikethrough: Option<bool>,
        color: Option<String>,
    ) -> Self {
        Self {
            name: name.or_else(|| self.name.clone()),
            size: size.or(self.size),
            bold: bold.or(self.bold),
            italic: italic.or(self.italic),
            underline: underline.or(self.underline),
            strikethrough: strikethrough.or(self.strikethrough),
            color: color.or_else(|| self.color.clone()),
        }
    }

    #[php(getter)]
    fn get_name(&self) -> Option<String> {
        self.name.clone()
    }

    /// In points.
    #[php(getter)]
    fn get_size(&self) -> Option<f64> {
        self.size
    }

    #[php(getter)]
    fn get_bold(&self) -> Option<bool> {
        self.bold
    }

    #[php(getter)]
    fn get_italic(&self) -> Option<bool> {
        self.italic
    }

    #[php(getter)]
    fn get_underline(&self) -> Option<Underline> {
        self.underline
    }

    #[php(getter)]
    fn get_strikethrough(&self) -> Option<bool> {
        self.strikethrough
    }

    /// `#RRGGBB`.
    #[php(getter)]
    fn get_color(&self) -> Option<String> {
        self.color.clone()
    }
}

/// The four Borders of a Style.
#[php_class]
#[php(name = "CellStream\\Borders")]
#[php(flags = ClassFlags::Final)]
pub struct Borders {
    top: Option<Object<Border>>,
    right: Option<Object<Border>>,
    bottom: Option<Object<Border>>,
    left: Option<Object<Border>>,
}

#[php_impl]
impl Borders {
    fn __construct(
        top: Option<Object<Border>>,
        right: Option<Object<Border>>,
        bottom: Option<Object<Border>>,
        left: Option<Object<Border>>,
    ) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
        }
    }

    /// The same Border on each side.
    ///
    /// # Errors
    ///
    /// When PHP cannot create the Border.
    fn all(style: BorderStyle, color: Option<String>) -> PhpResult<Self> {
        let border = Object::new(Border { style, color })?;
        Ok(Self {
            top: Some(border.clone()),
            right: Some(border.clone()),
            bottom: Some(border.clone()),
            left: Some(border),
        })
    }

    #[php(getter)]
    fn get_top(&self) -> Option<Object<Border>> {
        self.top.clone()
    }

    #[php(getter)]
    fn get_right(&self) -> Option<Object<Border>> {
        self.right.clone()
    }

    #[php(getter)]
    fn get_bottom(&self) -> Option<Object<Border>> {
        self.bottom.clone()
    }

    #[php(getter)]
    fn get_left(&self) -> Option<Object<Border>> {
        self.left.clone()
    }
}

/// One side of the Borders of a Style.
#[php_class]
#[php(name = "CellStream\\Border")]
#[php(flags = ClassFlags::Final)]
pub struct Border {
    style: BorderStyle,
    color: Option<String>,
}

#[php_impl]
impl Border {
    fn __construct(style: BorderStyle, color: Option<String>) -> Self {
        Self { style, color }
    }

    /// A copy with the given properties changed; `null` keeps one.
    fn with(&self, style: Option<BorderStyle>, color: Option<String>) -> Self {
        Self {
            style: style.unwrap_or(self.style),
            color: color.or_else(|| self.color.clone()),
        }
    }

    #[php(getter)]
    fn get_style(&self) -> BorderStyle {
        self.style
    }

    /// `#RRGGBB`.
    #[php(getter)]
    fn get_color(&self) -> Option<String> {
        self.color.clone()
    }
}
