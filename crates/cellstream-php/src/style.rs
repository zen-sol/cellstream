//! The Style of the PHP API (§7): value objects like those of `values.rs`,
//! with `with()` for a copy with some properties changed (Q15) and `without()`
//! for one with some back to `null` (#469).

// On the module: the lint fires in the code `#[php_impl]` generates beside
// the impl block, for `hAlign` and the others of `Style`.
#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]
#![expect(
    clippy::unused_self,
    reason = "ext-php-rs calls a setter on the object, and these only throw"
)]

use crate::coerce::{Coerced, refuse_named_arguments};
use crate::enums::{BorderStyle, DiagonalDirection, HAlign, Script, Underline, VAlign};
use crate::exception::{self, Refused};
use crate::values::{Bytes, Object, Readonly, utf8};
use ext_php_rs::class::RegisteredClass;
use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;

/// Adds the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module
        .class::<Style>()
        .class::<Font>()
        .class::<Borders>()
        .class::<Border>()
        .class::<Diagonal>()
}

/// The Style of a row or a Cell (§5.3); `null` is the default of the File
/// Format.
#[php_class]
#[php(name = "CellStream\\Style")]
#[php(flags = ClassFlags::Final)]
#[derive(Clone)]
pub struct Style {
    font: Option<Object<Font>>,
    fill: Option<Bytes>,
    borders: Option<Object<Borders>>,
    h_align: Option<HAlign>,
    v_align: Option<VAlign>,
    wrap_text: Option<bool>,
    shrink_to_fit: Option<bool>,
    rotation: Option<i64>,
    vertical_text: Option<bool>,
    locked: Option<bool>,
    hidden: Option<bool>,
    number_format: Option<Bytes>,
    indent: Option<i64>,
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
            Some(Font::read(font)?)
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
                diagonal: Diagonal::read(borders.diagonal)?,
            })?)
        };
        Ok(Some(Object::new(Self {
            font,
            fill: style.fill.map(|color| color.to_string().as_str().into()),
            borders,
            h_align: style.h_align.map(Into::into),
            v_align: style.v_align.map(Into::into),
            wrap_text: style.wrap_text,
            shrink_to_fit: style.shrink_to_fit,
            rotation: style.rotation.map(i64::from),
            vertical_text: style.vertical_text,
            locked: style.locked,
            hidden: style.hidden,
            number_format: style.number_format.as_deref().map(Into::into),
            indent: style.indent.map(i64::from),
        })?))
    }
}

impl Style {
    /// The Style for the Core; the Core checks the rest when it registers it
    /// (§7.2, Q7).
    ///
    /// # Errors
    ///
    /// `InvalidValue` for a colour that is not hex RGB, a rotation outside
    /// an `i16` or an indent outside a `u8`.
    pub fn write(&self) -> Result<cellstream::Style, Refused> {
        let mut style = cellstream::Style::default();
        if let Some(font) = &self.font {
            style.font = font.get()?.write()?;
        }
        style.fill = color(self.fill.as_ref(), "Style::$fill")?;
        if let Some(borders) = &self.borders {
            let borders = borders.get()?;
            let side = |border: &Option<Object<Border>>| -> Result<_, Refused> {
                border
                    .as_ref()
                    .map(|border| border.get()?.write())
                    .transpose()
            };
            style.borders.top = side(&borders.top)?;
            style.borders.right = side(&borders.right)?;
            style.borders.bottom = side(&borders.bottom)?;
            style.borders.left = side(&borders.left)?;
            if let Some(diagonal) = &borders.diagonal {
                let diagonal = diagonal.get()?;
                style.borders.diagonal = Some(cellstream::Diagonal::new(
                    diagonal.direction.into(),
                    diagonal.border.get()?.write()?,
                ));
            }
        }
        style.h_align = self.h_align.map(Into::into);
        style.v_align = self.v_align.map(Into::into);
        style.wrap_text = self.wrap_text;
        style.shrink_to_fit = self.shrink_to_fit;
        style.rotation = self
            .rotation
            .map(|rotation| {
                i16::try_from(rotation).map_err(|_| {
                    exception::invalid_value(format!(
                        "the rotation {rotation} of Style::$rotation is outside an i16, -32768 to 32767"
                    ))
                })
            })
            .transpose()?;
        style.vertical_text = self.vertical_text;
        style.locked = self.locked;
        style.hidden = self.hidden;
        style.number_format =
            text(self.number_format.as_ref(), "Style::$numberFormat")?.map(str::to_owned);
        style.indent = self
            .indent
            .map(|indent| {
                u8::try_from(indent).map_err(|_| {
                    exception::invalid_value(format!(
                        "the indent {indent} of Style::$indent is outside a u8, 0 to 255"
                    ))
                })
            })
            .transpose()?;
        Ok(style)
    }
}

/// The text of `property`, `InvalidValue` if it is not UTF-8 (§7.1).
fn text<'a>(bytes: Option<&'a Bytes>, property: &str) -> Result<Option<&'a str>, Refused> {
    bytes.map(|bytes| utf8(&bytes.0, property)).transpose()
}

/// The colour of `property`: 3 or 6 hex digits, in any case, after an
/// optional `#` (7.14c, user decision).
fn color(bytes: Option<&Bytes>, property: &str) -> Result<Option<cellstream::Color>, Refused> {
    let Some(text) = text(bytes, property)? else {
        return Ok(None);
    };
    text.parse().map(Some).map_err(|_| {
        exception::invalid_value(format!(
            "the colour \"{text}\" of {property} is not 3 or 6 hex digits"
        ))
    })
}

/// The `\ValueError` of `without()` for a name that is no property of `C`.
fn unknown_property<C: RegisteredClass>(name: &Bytes) -> PhpException {
    exception::value_error(format!(
        "{} has no property \"{}\"",
        C::CLASS_NAME,
        String::from_utf8_lossy(&name.0)
    ))
}

/// The `without()` of `C`: a copy of `this` on which `clear` sets to `null`
/// each of `properties`, or refuses its name.
///
/// # Errors
///
/// `\ArgumentCountError` for an argument by name, and the errors of `clear`.
fn without_properties<C: RegisteredClass + Clone>(
    this: &C,
    properties: &[Coerced<Bytes>],
    clear: impl Fn(&mut C, &Bytes) -> PhpResult<()>,
) -> PhpResult<C> {
    refuse_named_arguments::<C>("without")?;
    let mut copy = this.clone();
    for property in properties {
        clear(&mut copy, &property.0)?;
    }
    Ok(copy)
}

impl Font {
    /// A Font of the Core as a PHP object.
    ///
    /// # Errors
    ///
    /// When PHP cannot create the object.
    pub fn read(font: &cellstream::Font) -> PhpResult<Object<Self>> {
        Ok(Object::new(Self {
            name: font.name.as_deref().map(Into::into),
            size: font.size,
            bold: font.bold,
            italic: font.italic,
            underline: font.underline.map(Into::into),
            strikethrough: font.strikethrough,
            color: font.color.map(|color| color.to_string().as_str().into()),
            script: font.script.map(Into::into),
        })?)
    }

    /// The Font for the Core.
    ///
    /// # Errors
    ///
    /// `InvalidValue` for a name that is not UTF-8 or a colour that is not
    /// hex RGB.
    pub fn write(&self) -> Result<cellstream::Font, Refused> {
        let mut font = cellstream::Font::default();
        font.name = text(self.name.as_ref(), "Font::$name")?.map(str::to_owned);
        font.size = self.size;
        font.bold = self.bold;
        font.italic = self.italic;
        font.underline = self.underline.map(Into::into);
        font.strikethrough = self.strikethrough;
        font.color = color(self.color.as_ref(), "Font::$color")?;
        font.script = self.script.map(Into::into);
        Ok(font)
    }
}

impl Border {
    /// A Border of the Core as a PHP object.
    fn read(border: Option<cellstream::Border>) -> PhpResult<Option<Object<Self>>> {
        let Some(border) = border else {
            return Ok(None);
        };
        Ok(Some(Object::new(Self {
            style: border.style.into(),
            color: border.color.map(|color| color.to_string().as_str().into()),
        })?))
    }

    /// The Border for the Core.
    fn write(&self) -> Result<cellstream::Border, Refused> {
        let color = color(self.color.as_ref(), "Border::$color")?;
        Ok(cellstream::Border::new(self.style.into(), color))
    }
}

impl Diagonal {
    /// A Diagonal of the Core as a PHP object.
    fn read(diagonal: Option<cellstream::Diagonal>) -> PhpResult<Option<Object<Self>>> {
        let Some(diagonal) = diagonal else {
            return Ok(None);
        };
        let Some(border) = Border::read(Some(diagonal.border))? else {
            return Ok(None);
        };
        Ok(Some(Object::new(Self {
            direction: diagonal.direction.into(),
            border,
        })?))
    }
}

#[php_impl]
impl Style {
    #[expect(clippy::too_many_arguments, reason = "the constructor of §7")]
    fn __construct(
        font: Option<Object<Font>>,
        fill: Coerced<Option<Bytes>>,
        borders: Option<Object<Borders>>,
        hAlign: Option<HAlign>,
        vAlign: Option<VAlign>,
        wrapText: Coerced<Option<bool>>,
        shrinkToFit: Coerced<Option<bool>>,
        rotation: Coerced<Option<i64>>,
        verticalText: Coerced<Option<bool>>,
        locked: Coerced<Option<bool>>,
        hidden: Coerced<Option<bool>>,
        numberFormat: Coerced<Option<Bytes>>,
        indent: Coerced<Option<i64>>,
    ) -> Self {
        Self {
            font,
            fill: fill.0,
            borders,
            h_align: hAlign,
            v_align: vAlign,
            wrap_text: wrapText.0,
            shrink_to_fit: shrinkToFit.0,
            rotation: rotation.0,
            vertical_text: verticalText.0,
            locked: locked.0,
            hidden: hidden.0,
            number_format: numberFormat.0,
            indent: indent.0,
        }
    }

    /// A copy with the given properties changed; `null` keeps one.
    #[expect(clippy::too_many_arguments, reason = "the with() of §7")]
    fn with(
        &self,
        font: Option<Object<Font>>,
        fill: Coerced<Option<Bytes>>,
        borders: Option<Object<Borders>>,
        hAlign: Option<HAlign>,
        vAlign: Option<VAlign>,
        wrapText: Coerced<Option<bool>>,
        shrinkToFit: Coerced<Option<bool>>,
        rotation: Coerced<Option<i64>>,
        verticalText: Coerced<Option<bool>>,
        locked: Coerced<Option<bool>>,
        hidden: Coerced<Option<bool>>,
        numberFormat: Coerced<Option<Bytes>>,
        indent: Coerced<Option<i64>>,
    ) -> Self {
        Self {
            font: font.or_else(|| self.font.clone()),
            fill: fill.0.or_else(|| self.fill.clone()),
            borders: borders.or_else(|| self.borders.clone()),
            h_align: hAlign.or(self.h_align),
            v_align: vAlign.or(self.v_align),
            wrap_text: wrapText.0.or(self.wrap_text),
            shrink_to_fit: shrinkToFit.0.or(self.shrink_to_fit),
            rotation: rotation.0.or(self.rotation),
            vertical_text: verticalText.0.or(self.vertical_text),
            locked: locked.0.or(self.locked),
            hidden: hidden.0.or(self.hidden),
            number_format: numberFormat.0.or_else(|| self.number_format.clone()),
            indent: indent.0.or(self.indent),
        }
    }

    /// A copy with the named properties back to `null`.
    ///
    /// # Errors
    ///
    /// `\ValueError` for an unknown name, `\ArgumentCountError` for an argument
    /// by name.
    fn without(&self, properties: &[Coerced<Bytes>]) -> PhpResult<Self> {
        without_properties(self, properties, |copy, name| {
            match name.0.as_slice() {
                b"font" => copy.font = None,
                b"fill" => copy.fill = None,
                b"borders" => copy.borders = None,
                b"hAlign" => copy.h_align = None,
                b"vAlign" => copy.v_align = None,
                b"wrapText" => copy.wrap_text = None,
                b"shrinkToFit" => copy.shrink_to_fit = None,
                b"rotation" => copy.rotation = None,
                b"verticalText" => copy.vertical_text = None,
                b"locked" => copy.locked = None,
                b"hidden" => copy.hidden = None,
                b"numberFormat" => copy.number_format = None,
                b"indent" => copy.indent = None,
                _ => return Err(unknown_property::<Self>(name)),
            }
            Ok(())
        })
    }

    #[php(getter)]
    fn get_font(&self) -> Readonly<Option<Object<Font>>> {
        self.font.clone().into()
    }

    #[php(setter)]
    fn set_font(&mut self, _: Readonly<Option<Object<Font>>>) {
        exception::readonly::<Self>("font");
    }

    /// The solid fill, `#RRGGBB`.
    #[php(getter)]
    fn get_fill(&self) -> Readonly<Option<Bytes>> {
        self.fill.clone().into()
    }

    #[php(setter)]
    fn set_fill(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("fill");
    }

    #[php(getter)]
    fn get_borders(&self) -> Readonly<Option<Object<Borders>>> {
        self.borders.clone().into()
    }

    #[php(setter)]
    fn set_borders(&mut self, _: Readonly<Option<Object<Borders>>>) {
        exception::readonly::<Self>("borders");
    }

    #[php(getter)]
    fn get_h_align(&self) -> Readonly<Option<HAlign>> {
        self.h_align.into()
    }

    #[php(setter)]
    fn set_h_align(&mut self, _: Readonly<Option<HAlign>>) {
        exception::readonly::<Self>("hAlign");
    }

    #[php(getter)]
    fn get_v_align(&self) -> Readonly<Option<VAlign>> {
        self.v_align.into()
    }

    #[php(setter)]
    fn set_v_align(&mut self, _: Readonly<Option<VAlign>>) {
        exception::readonly::<Self>("vAlign");
    }

    #[php(getter)]
    fn get_wrap_text(&self) -> Readonly<Option<bool>> {
        self.wrap_text.into()
    }

    #[php(setter)]
    fn set_wrap_text(&mut self, _: Readonly<Option<bool>>) {
        exception::readonly::<Self>("wrapText");
    }

    #[php(getter)]
    fn get_shrink_to_fit(&self) -> Readonly<Option<bool>> {
        self.shrink_to_fit.into()
    }

    #[php(setter)]
    fn set_shrink_to_fit(&mut self, _: Readonly<Option<bool>>) {
        exception::readonly::<Self>("shrinkToFit");
    }

    /// In degrees.
    #[php(getter)]
    fn get_rotation(&self) -> Readonly<Option<i64>> {
        self.rotation.into()
    }

    #[php(setter)]
    fn set_rotation(&mut self, _: Readonly<Option<i64>>) {
        exception::readonly::<Self>("rotation");
    }

    #[php(getter)]
    fn get_vertical_text(&self) -> Readonly<Option<bool>> {
        self.vertical_text.into()
    }

    #[php(setter)]
    fn set_vertical_text(&mut self, _: Readonly<Option<bool>>) {
        exception::readonly::<Self>("verticalText");
    }

    #[php(getter)]
    fn get_locked(&self) -> Readonly<Option<bool>> {
        self.locked.into()
    }

    #[php(setter)]
    fn set_locked(&mut self, _: Readonly<Option<bool>>) {
        exception::readonly::<Self>("locked");
    }

    #[php(getter)]
    fn get_hidden(&self) -> Readonly<Option<bool>> {
        self.hidden.into()
    }

    #[php(setter)]
    fn set_hidden(&mut self, _: Readonly<Option<bool>>) {
        exception::readonly::<Self>("hidden");
    }

    /// In the syntax of Excel.
    #[php(getter)]
    fn get_number_format(&self) -> Readonly<Option<Bytes>> {
        self.number_format.clone().into()
    }

    #[php(setter)]
    fn set_number_format(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("numberFormat");
    }

    /// In levels, 0 to 250.
    #[php(getter)]
    fn get_indent(&self) -> Readonly<Option<i64>> {
        self.indent.into()
    }

    #[php(setter)]
    fn set_indent(&mut self, _: Readonly<Option<i64>>) {
        exception::readonly::<Self>("indent");
    }
}

/// The Font of a Style.
#[php_class]
#[php(name = "CellStream\\Font")]
#[php(flags = ClassFlags::Final)]
#[derive(Clone)]
pub struct Font {
    name: Option<Bytes>,
    size: Option<f64>,
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<Underline>,
    strikethrough: Option<bool>,
    color: Option<Bytes>,
    script: Option<Script>,
}

#[php_impl]
impl Font {
    #[expect(clippy::too_many_arguments, reason = "the constructor of §7")]
    fn __construct(
        name: Coerced<Option<Bytes>>,
        size: Coerced<Option<f64>>,
        bold: Coerced<Option<bool>>,
        italic: Coerced<Option<bool>>,
        underline: Option<Underline>,
        strikethrough: Coerced<Option<bool>>,
        color: Coerced<Option<Bytes>>,
        script: Option<Script>,
    ) -> Self {
        Self {
            name: name.0,
            size: size.0,
            bold: bold.0,
            italic: italic.0,
            underline,
            strikethrough: strikethrough.0,
            color: color.0,
            script,
        }
    }

    /// A copy with the given properties changed; `null` keeps one.
    #[expect(clippy::too_many_arguments, reason = "the with() of §7")]
    fn with(
        &self,
        name: Coerced<Option<Bytes>>,
        size: Coerced<Option<f64>>,
        bold: Coerced<Option<bool>>,
        italic: Coerced<Option<bool>>,
        underline: Option<Underline>,
        strikethrough: Coerced<Option<bool>>,
        color: Coerced<Option<Bytes>>,
        script: Option<Script>,
    ) -> Self {
        Self {
            name: name.0.or_else(|| self.name.clone()),
            size: size.0.or(self.size),
            bold: bold.0.or(self.bold),
            italic: italic.0.or(self.italic),
            underline: underline.or(self.underline),
            strikethrough: strikethrough.0.or(self.strikethrough),
            color: color.0.or_else(|| self.color.clone()),
            script: script.or(self.script),
        }
    }

    /// A copy with the named properties back to `null`.
    ///
    /// # Errors
    ///
    /// `\ValueError` for an unknown name, `\ArgumentCountError` for an argument
    /// by name.
    fn without(&self, properties: &[Coerced<Bytes>]) -> PhpResult<Self> {
        without_properties(self, properties, |copy, name| {
            match name.0.as_slice() {
                b"name" => copy.name = None,
                b"size" => copy.size = None,
                b"bold" => copy.bold = None,
                b"italic" => copy.italic = None,
                b"underline" => copy.underline = None,
                b"strikethrough" => copy.strikethrough = None,
                b"color" => copy.color = None,
                b"script" => copy.script = None,
                _ => return Err(unknown_property::<Self>(name)),
            }
            Ok(())
        })
    }

    #[php(getter)]
    fn get_name(&self) -> Readonly<Option<Bytes>> {
        self.name.clone().into()
    }

    #[php(setter)]
    fn set_name(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("name");
    }

    /// In points.
    #[php(getter)]
    fn get_size(&self) -> Readonly<Option<f64>> {
        self.size.into()
    }

    #[php(setter)]
    fn set_size(&mut self, _: Readonly<Option<f64>>) {
        exception::readonly::<Self>("size");
    }

    #[php(getter)]
    fn get_bold(&self) -> Readonly<Option<bool>> {
        self.bold.into()
    }

    #[php(setter)]
    fn set_bold(&mut self, _: Readonly<Option<bool>>) {
        exception::readonly::<Self>("bold");
    }

    #[php(getter)]
    fn get_italic(&self) -> Readonly<Option<bool>> {
        self.italic.into()
    }

    #[php(setter)]
    fn set_italic(&mut self, _: Readonly<Option<bool>>) {
        exception::readonly::<Self>("italic");
    }

    #[php(getter)]
    fn get_underline(&self) -> Readonly<Option<Underline>> {
        self.underline.into()
    }

    #[php(setter)]
    fn set_underline(&mut self, _: Readonly<Option<Underline>>) {
        exception::readonly::<Self>("underline");
    }

    #[php(getter)]
    fn get_strikethrough(&self) -> Readonly<Option<bool>> {
        self.strikethrough.into()
    }

    #[php(setter)]
    fn set_strikethrough(&mut self, _: Readonly<Option<bool>>) {
        exception::readonly::<Self>("strikethrough");
    }

    /// `#RRGGBB`.
    #[php(getter)]
    fn get_color(&self) -> Readonly<Option<Bytes>> {
        self.color.clone().into()
    }

    #[php(setter)]
    fn set_color(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("color");
    }

    #[php(getter)]
    fn get_script(&self) -> Readonly<Option<Script>> {
        self.script.into()
    }

    #[php(setter)]
    fn set_script(&mut self, _: Readonly<Option<Script>>) {
        exception::readonly::<Self>("script");
    }
}

/// The four Borders of a Style and its Diagonal.
#[php_class]
#[php(name = "CellStream\\Borders")]
#[php(flags = ClassFlags::Final)]
#[derive(Clone)]
pub struct Borders {
    top: Option<Object<Border>>,
    right: Option<Object<Border>>,
    bottom: Option<Object<Border>>,
    left: Option<Object<Border>>,
    diagonal: Option<Object<Diagonal>>,
}

#[php_impl]
impl Borders {
    fn __construct(
        top: Option<Object<Border>>,
        right: Option<Object<Border>>,
        bottom: Option<Object<Border>>,
        left: Option<Object<Border>>,
        diagonal: Option<Object<Diagonal>>,
    ) -> Self {
        Self {
            top,
            right,
            bottom,
            left,
            diagonal,
        }
    }

    /// The same Border on each side, without a Diagonal.
    ///
    /// # Errors
    ///
    /// When PHP cannot create the Border.
    fn all(style: BorderStyle, color: Coerced<Option<Bytes>>) -> PhpResult<Self> {
        let border = Object::new(Border {
            style,
            color: color.0,
        })?;
        Ok(Self {
            top: Some(border.clone()),
            right: Some(border.clone()),
            bottom: Some(border.clone()),
            left: Some(border),
            diagonal: None,
        })
    }

    /// A copy with the named properties back to `null`.
    ///
    /// # Errors
    ///
    /// `\ValueError` for an unknown name, `\ArgumentCountError` for an argument
    /// by name.
    fn without(&self, properties: &[Coerced<Bytes>]) -> PhpResult<Self> {
        without_properties(self, properties, |copy, name| {
            match name.0.as_slice() {
                b"top" => copy.top = None,
                b"right" => copy.right = None,
                b"bottom" => copy.bottom = None,
                b"left" => copy.left = None,
                b"diagonal" => copy.diagonal = None,
                _ => return Err(unknown_property::<Self>(name)),
            }
            Ok(())
        })
    }

    #[php(getter)]
    fn get_top(&self) -> Readonly<Option<Object<Border>>> {
        self.top.clone().into()
    }

    #[php(setter)]
    fn set_top(&mut self, _: Readonly<Option<Object<Border>>>) {
        exception::readonly::<Self>("top");
    }

    #[php(getter)]
    fn get_right(&self) -> Readonly<Option<Object<Border>>> {
        self.right.clone().into()
    }

    #[php(setter)]
    fn set_right(&mut self, _: Readonly<Option<Object<Border>>>) {
        exception::readonly::<Self>("right");
    }

    #[php(getter)]
    fn get_bottom(&self) -> Readonly<Option<Object<Border>>> {
        self.bottom.clone().into()
    }

    #[php(setter)]
    fn set_bottom(&mut self, _: Readonly<Option<Object<Border>>>) {
        exception::readonly::<Self>("bottom");
    }

    #[php(getter)]
    fn get_left(&self) -> Readonly<Option<Object<Border>>> {
        self.left.clone().into()
    }

    #[php(setter)]
    fn set_left(&mut self, _: Readonly<Option<Object<Border>>>) {
        exception::readonly::<Self>("left");
    }

    #[php(getter)]
    fn get_diagonal(&self) -> Readonly<Option<Object<Diagonal>>> {
        self.diagonal.clone().into()
    }

    #[php(setter)]
    fn set_diagonal(&mut self, _: Readonly<Option<Object<Diagonal>>>) {
        exception::readonly::<Self>("diagonal");
    }
}

/// The diagonal lines of a Cell: one Border for both directions.
#[php_class]
#[php(name = "CellStream\\Diagonal")]
#[php(flags = ClassFlags::Final)]
pub struct Diagonal {
    direction: DiagonalDirection,
    border: Object<Border>,
}

#[php_impl]
impl Diagonal {
    fn __construct(direction: DiagonalDirection, border: Object<Border>) -> Self {
        Self { direction, border }
    }

    /// A copy with the given properties changed; `null` keeps one.
    fn with(&self, direction: Option<DiagonalDirection>, border: Option<Object<Border>>) -> Self {
        Self {
            direction: direction.unwrap_or(self.direction),
            border: border.unwrap_or_else(|| self.border.clone()),
        }
    }

    #[php(getter)]
    fn get_direction(&self) -> Readonly<DiagonalDirection> {
        self.direction.into()
    }

    #[php(setter)]
    fn set_direction(&mut self, _: Readonly<DiagonalDirection>) {
        exception::readonly::<Self>("direction");
    }

    #[php(getter)]
    fn get_border(&self) -> Readonly<Object<Border>> {
        self.border.clone().into()
    }

    #[php(setter)]
    fn set_border(&mut self, _: Readonly<Object<Border>>) {
        exception::readonly::<Self>("border");
    }
}

/// One side of the Borders of a Style.
#[php_class]
#[php(name = "CellStream\\Border")]
#[php(flags = ClassFlags::Final)]
#[derive(Clone)]
pub struct Border {
    style: BorderStyle,
    color: Option<Bytes>,
}

#[php_impl]
impl Border {
    fn __construct(style: BorderStyle, color: Coerced<Option<Bytes>>) -> Self {
        Self {
            style,
            color: color.0,
        }
    }

    /// A copy with the given properties changed; `null` keeps one.
    fn with(&self, style: Option<BorderStyle>, color: Coerced<Option<Bytes>>) -> Self {
        Self {
            style: style.unwrap_or(self.style),
            color: color.0.or_else(|| self.color.clone()),
        }
    }

    /// A copy with the named properties back to `null`.
    ///
    /// # Errors
    ///
    /// `\ValueError` for an unknown name and for `style`, never `null`,
    /// `\ArgumentCountError` for an argument by name.
    fn without(&self, properties: &[Coerced<Bytes>]) -> PhpResult<Self> {
        without_properties(self, properties, |copy, name| {
            match name.0.as_slice() {
                b"style" => {
                    return Err(exception::value_error(format!(
                        "{}::$style cannot be null",
                        Self::CLASS_NAME
                    )));
                }
                b"color" => copy.color = None,
                _ => return Err(unknown_property::<Self>(name)),
            }
            Ok(())
        })
    }

    #[php(getter)]
    fn get_style(&self) -> Readonly<BorderStyle> {
        self.style.into()
    }

    #[php(setter)]
    fn set_style(&mut self, _: Readonly<BorderStyle>) {
        exception::readonly::<Self>("style");
    }

    /// `#RRGGBB`.
    #[php(getter)]
    fn get_color(&self) -> Readonly<Option<Bytes>> {
        self.color.clone().into()
    }

    #[php(setter)]
    fn set_color(&mut self, _: Readonly<Option<Bytes>>) {
        exception::readonly::<Self>("color");
    }
}
