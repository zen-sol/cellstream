//! The Styles of an xlsx Workbook when reading: the Theme part and
//! `styles.xml` ([ECMA-376-1] §18.8, §20.1.6; spec §5.3, §9.1).
//!
//! Each `cellXfs` entry becomes a [`Style`] holding only what differs from
//! the default of the Workbook, `cellXfs[0]`. Only `cellXfs` counts:
//! `cellStyleXfs` and the `applyX` attributes, which in `cellXfs` say what a
//! change of the cell style would overwrite ([MS-OI29500] 2.1.721 a, d, e),
//! are ignored.

use std::io::{BufRead, BufReader, Read, Seek};

use super::package::MAIN_NS;
use super::sst::decode_xstring;
use crate::color::{apply_tint, indexed_color};
use crate::memory::MemoryBudget;
use crate::number_format::{built_in_date_kind, built_in_format, date_kind};
use crate::serial::DateKind;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{
    Border, BorderStyle, Color, Error, ErrorKind, HAlign, Location, Result, Style, Underline,
    VAlign,
};

/// The namespace of `DrawingML`, where the Theme keeps its colours.
const DRAWING_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";

/// The colours of `clrScheme` ([ECMA-376-1] §20.1.6.2) in the order of the
/// `theme` attribute of `SpreadsheetML`: Excel swaps the first two pairs, so
/// `theme="1"`, the colour of the default font, is `dk1` (spec §5.3).
const THEME_ORDER: [&str; 12] = [
    "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
    "hlink", "folHlink",
];

/// Bytes accounted for each entry of a list of `styles.xml` besides its
/// strings.
const ENTRY_ESTIMATE: usize = 96;

/// The colours of the Theme, in the order of [`THEME_ORDER`].
pub(super) type ThemeColors = [Option<Color>; 12];

/// The Styles of a Workbook, one per `cellXfs` entry, never empty.
pub(super) struct Stylesheet {
    pub(super) styles: Vec<Style>,
    /// What the Number Format of each Style makes of a serial (spec §5.1).
    pub(super) date_kinds: Vec<Option<DateKind>>,
    /// The bytes accounted in the Memory Budget, kept while the Reader
    /// lives.
    pub(super) reserved: usize,
}

impl Stylesheet {
    /// The Stylesheet of a Workbook without `styles.xml`: the default Style
    /// only (spec §9.1).
    fn default_only() -> Self {
        Self {
            styles: vec![Style::default()],
            date_kinds: vec![None],
            reserved: 0,
        }
    }
}

/// Reads the colours of the Theme part `part`; a missing part has none
/// (spec §9.1).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a Theme that is not well formed or a colour
/// that is not hexadecimal.
pub(super) fn read_theme<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    part: Option<&str>,
    budget: &mut MemoryBudget,
) -> Result<ThemeColors> {
    let mut colors = [None; 12];
    let Some(part) = part else {
        return Ok(colors);
    };
    let Some(entry) = zip.entry(part)? else {
        return Ok(colors);
    };
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let read = parse_theme(&mut xml, part, budget, &mut colors);
    xml.release(budget);
    read.map(|()| colors)
}

fn parse_theme<B: BufRead>(
    xml: &mut XmlReader<B>,
    part: &str,
    budget: &mut MemoryBudget,
    colors: &mut ThemeColors,
) -> Result<()> {
    let mut depth = 0_usize;
    // The depth of the first `clrScheme`, and whether it is over.
    let mut scheme: Option<usize> = None;
    let mut scheme_done = false;
    let mut slot: Option<usize> = None;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match scheme {
                    None if !scheme_done && element.is(DRAWING_NS, "clrScheme") => {
                        scheme = Some(depth);
                    }
                    Some(at) if depth == at + 1 => {
                        slot = THEME_ORDER
                            .iter()
                            .position(|name| element.is(DRAWING_NS, name));
                    }
                    Some(at) if depth == at + 2 => {
                        // [ECMA-376-1] §20.1.2.3.32 srgbClr; for a system
                        // colour, the last RGB that Office saw
                        // ([MS-OI29500] 2.1.1242).
                        let rgb = if element.is(DRAWING_NS, "srgbClr") {
                            element.attribute(None, "val")?
                        } else if element.is(DRAWING_NS, "sysClr") {
                            element.attribute(None, "lastClr")?
                        } else {
                            None
                        };
                        if let (Some(slot), Some(rgb)) = (slot, rgb) {
                            let color = parse_rgb(&rgb).ok_or_else(|| {
                                corrupt(part, &format!("the colour {rgb:?} is not hexadecimal"))
                            })?;
                            if let Some(target) = colors.get_mut(slot) {
                                *target = Some(color);
                            }
                        }
                    }
                    _ => {}
                }
            }
            XmlEvent::End => {
                if scheme == Some(depth) {
                    scheme = None;
                    scheme_done = true;
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => return Ok(()),
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
}

/// A colour as `styles.xml` writes it ([ECMA-376-1] §18.3.1.15), before the
/// Theme and the palette resolve it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct ColorSpec {
    theme: Option<u32>,
    rgb: Option<Color>,
    indexed: Option<u32>,
    tint: f64,
}

impl ColorSpec {
    /// The colour of the attributes of `element`.
    fn of(element: &Element<'_>, part: &str) -> Result<Self> {
        let rgb =
            match element.attribute(None, "rgb")? {
                Some(rgb) => Some(parse_rgb(&rgb).ok_or_else(|| {
                    corrupt(part, &format!("the colour {rgb:?} is not hexadecimal"))
                })?),
                None => None,
            };
        Ok(Self {
            theme: number(element, "theme", part)?,
            rgb,
            indexed: number(element, "indexed", part)?,
            // Spec §5.3: a tint that is not a number is ignored.
            tint: element
                .attribute(None, "tint")?
                .and_then(|tint| tint.trim().parse().ok())
                .unwrap_or(0.0),
        })
    }

    /// The RGB colour: `theme` wins over `rgb`, which wins over `indexed`
    /// ([MS-OI29500] 2.1.704 a); `auto`, a system colour and a missing
    /// Theme give none (spec §5.3).
    fn resolve(self, theme: &ThemeColors, palette: &[Color]) -> Option<Color> {
        let color = if let Some(index) = self.theme {
            theme.get(usize::try_from(index).ok()?).copied().flatten()
        } else if self.rgb.is_some() {
            self.rgb
        } else if let Some(index) = self.indexed {
            // [MS-OI29500] 2.1.709: a custom palette replaces the default.
            usize::try_from(index)
                .ok()
                .and_then(|at| palette.get(at).copied())
                .or_else(|| indexed_color(index))
        } else {
            None
        };
        color.map(|color| apply_tint(color, self.tint))
    }
}

/// A font of `styles.xml` ([ECMA-376-1] §18.8.22).
#[derive(Debug, Clone, Default, PartialEq)]
struct FontSpec {
    name: Option<String>,
    size: Option<f64>,
    bold: bool,
    italic: bool,
    underline: Option<Underline>,
    strikethrough: bool,
    color: ColorSpec,
}

/// The borders of `styles.xml` ([ECMA-376-1] §18.8.4): top, right, bottom,
/// left.
type BorderSpec = [Option<(Option<BorderStyle>, ColorSpec)>; 4];

/// A `cellXfs` entry ([ECMA-376-1] §18.8.45).
#[derive(Debug, Clone, PartialEq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "the flags of xf, alignment and protection"
)]
struct XfSpec {
    num_fmt: u32,
    font: u32,
    fill: u32,
    border: u32,
    h_align: Option<HAlign>,
    v_align: Option<VAlign>,
    wrap_text: bool,
    shrink_to_fit: bool,
    rotation: Option<i16>,
    vertical_text: bool,
    locked: bool,
    hidden: bool,
}

/// What `styles.xml` lists, before resolution.
#[derive(Default)]
struct Lists {
    num_fmts: Vec<(u32, String)>,
    fonts: Vec<FontSpec>,
    /// The colour of each fill, none when it is not solid.
    fills: Vec<Option<ColorSpec>>,
    borders: Vec<BorderSpec>,
    xfs: Vec<XfSpec>,
    palette: Vec<Color>,
    reserved: usize,
}

/// The part of `styles.xml` being read.
#[derive(Clone, Copy, PartialEq)]
enum Section {
    Other,
    NumFmts,
    Fonts,
    Fills,
    Borders,
    CellXfs,
    Colors,
}

/// Reads the Styles of `styles.xml` at `part`, its colours resolved with
/// `theme`; a missing part gives the default Style only (spec §9.1).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that is not well formed or a number
/// that cannot be read, [`ErrorKind::MemoryBudgetExceeded`] if the Styles do
/// not fit in the Memory Budget.
pub(super) fn read_stylesheet<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    part: Option<&str>,
    theme: &ThemeColors,
    budget: &mut MemoryBudget,
) -> Result<Stylesheet> {
    let Some(part) = part else {
        return Ok(Stylesheet::default_only());
    };
    let Some(entry) = zip.entry(part)? else {
        return Ok(Stylesheet::default_only());
    };
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let mut lists = Lists::default();
    let read = parse_stylesheet(&mut xml, part, budget, &mut lists);
    xml.release(budget);
    let built = read.and_then(|()| build(&lists, theme, part, budget));
    budget.release(lists.reserved);
    built
}

#[expect(
    clippy::too_many_lines,
    reason = "one match over the elements of styles.xml reads best whole"
)]
fn parse_stylesheet<B: BufRead>(
    xml: &mut XmlReader<B>,
    part: &str,
    budget: &mut MemoryBudget,
    lists: &mut Lists,
) -> Result<()> {
    const SECTIONS: [(&str, Section); 6] = [
        ("numFmts", Section::NumFmts),
        ("fonts", Section::Fonts),
        ("fills", Section::Fills),
        ("borders", Section::Borders),
        ("cellXfs", Section::CellXfs),
        ("colors", Section::Colors),
    ];
    let mut depth = 0_usize;
    let mut section = Section::Other;
    let mut indexed_colors = false;
    let mut solid = false;
    let mut side: Option<usize> = None;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match (depth, section) {
                    (1, _) => {
                        if !element.is(MAIN_NS, "styleSheet") {
                            return Err(corrupt(part, "the root is not styleSheet"));
                        }
                    }
                    (2, _) => {
                        section = SECTIONS
                            .iter()
                            .find(|(name, _)| element.is(MAIN_NS, name))
                            .map_or(Section::Other, |&(_, found)| found);
                    }
                    (3, Section::NumFmts) if element.is(MAIN_NS, "numFmt") => {
                        // [ECMA-376-1] §18.8.30 numFmt; formatCode is an
                        // ST_Xstring.
                        let id = number(&element, "numFmtId", part)?.unwrap_or(0);
                        let code = element
                            .attribute(None, "formatCode")?
                            .map_or_else(String::new, |code| decode_xstring(&code).into_owned());
                        lists.reserve(budget, part, code.len())?;
                        lists.num_fmts.push((id, code));
                    }
                    (3, Section::Fonts) if element.is(MAIN_NS, "font") => {
                        lists.reserve(budget, part, 0)?;
                        lists.fonts.push(FontSpec::default());
                    }
                    (3, Section::Fills) if element.is(MAIN_NS, "fill") => {
                        lists.reserve(budget, part, 0)?;
                        lists.fills.push(None);
                    }
                    (3, Section::Borders) if element.is(MAIN_NS, "border") => {
                        lists.reserve(budget, part, 0)?;
                        lists.borders.push(BorderSpec::default());
                    }
                    (3, Section::CellXfs) if element.is(MAIN_NS, "xf") => {
                        lists.reserve(budget, part, 0)?;
                        lists.xfs.push(XfSpec::of(&element, part)?);
                    }
                    (3, Section::Colors) => {
                        indexed_colors = element.is(MAIN_NS, "indexedColors");
                    }
                    (4, Section::Fonts) => {
                        if let Some(font) = lists.fonts.last_mut() {
                            font.read_child(&element, part)?;
                        }
                    }
                    (4, Section::Fills) if element.is(MAIN_NS, "patternFill") => {
                        // [ECMA-376-1] §18.8.32: a pattern other than solid
                        // is out of the perimeter (spec §5.3).
                        solid = element.attribute(None, "patternType")?.as_deref() == Some("solid");
                    }
                    (4, Section::Borders) => {
                        side = ["top", "right", "bottom", "left"]
                            .iter()
                            .position(|name| element.is(MAIN_NS, name));
                        let style = element.attribute(None, "style")?;
                        if let (Some(at), Some(border)) = (side, lists.borders.last_mut())
                            && let Some(slot) = border.get_mut(at)
                        {
                            *slot = match style.as_deref() {
                                None | Some("none") => None,
                                Some(name) => Some((border_style(name), ColorSpec::default())),
                            };
                        }
                    }
                    (4, Section::CellXfs) => {
                        if let Some(xf) = lists.xfs.last_mut() {
                            xf.read_child(&element, part)?;
                        }
                    }
                    (4, Section::Colors) if indexed_colors && element.is(MAIN_NS, "rgbColor") => {
                        // [MS-OI29500] 2.1.709: Excel keeps at most 64.
                        if lists.palette.len() < 64
                            && let Some(rgb) = element.attribute(None, "rgb")?
                        {
                            let color = parse_rgb(&rgb).ok_or_else(|| {
                                corrupt(part, &format!("the colour {rgb:?} is not hexadecimal"))
                            })?;
                            lists.palette.push(color);
                        }
                    }
                    (5, Section::Fills) if solid && element.is(MAIN_NS, "fgColor") => {
                        let color = ColorSpec::of(&element, part)?;
                        if let Some(fill) = lists.fills.last_mut() {
                            *fill = Some(color);
                        }
                    }
                    (5, Section::Borders) if element.is(MAIN_NS, "color") => {
                        let color = ColorSpec::of(&element, part)?;
                        if let (Some(at), Some(border)) = (side, lists.borders.last_mut())
                            && let Some(Some((_, slot))) = border.get_mut(at)
                        {
                            *slot = color;
                        }
                    }
                    _ => {}
                }
            }
            XmlEvent::End => {
                match depth {
                    2 => section = Section::Other,
                    3 => indexed_colors = false,
                    4 => {
                        side = None;
                        solid = false;
                    }
                    _ => {}
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => return Ok(()),
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
}

impl Lists {
    /// Accounts one more entry of `extra` bytes.
    fn reserve(&mut self, budget: &mut MemoryBudget, part: &str, extra: usize) -> Result<()> {
        let len = ENTRY_ESTIMATE + extra;
        budget
            .reserve(len)
            .map_err(|error| error.with_location(Location::default().with_part(part)))?;
        self.reserved += len;
        Ok(())
    }
}

impl FontSpec {
    /// Reads a child of `font` ([ECMA-376-1] §18.8.22).
    fn read_child(&mut self, element: &Element<'_>, part: &str) -> Result<()> {
        let is = |name| element.is(MAIN_NS, name);
        if is("b") {
            self.bold = flag(element, "val", part)?.unwrap_or(true);
        } else if is("i") {
            self.italic = flag(element, "val", part)?.unwrap_or(true);
        } else if is("strike") {
            self.strikethrough = flag(element, "val", part)?.unwrap_or(true);
        } else if is("u") {
            // [ECMA-376-1] §18.18.85 ST_UnderlineValues; the accounting
            // kinds are the same lines, longer (spec §5.3).
            self.underline = match element.attribute(None, "val")?.as_deref() {
                None | Some("single" | "singleAccounting") => Some(Underline::Single),
                Some("double" | "doubleAccounting") => Some(Underline::Double),
                Some(_) => None,
            };
        } else if is("sz") {
            self.size = number(element, "val", part)?;
        } else if is("color") {
            self.color = ColorSpec::of(element, part)?;
        } else if is("name") {
            self.name = element.attribute(None, "val")?.map(String::from);
        }
        Ok(())
    }
}

impl XfSpec {
    /// The `xf` element `element`, with the defaults of its children
    /// ([ECMA-376-1] §18.8.1, §18.8.33).
    fn of(element: &Element<'_>, part: &str) -> Result<Self> {
        Ok(Self {
            num_fmt: number(element, "numFmtId", part)?.unwrap_or(0),
            font: number(element, "fontId", part)?.unwrap_or(0),
            fill: number(element, "fillId", part)?.unwrap_or(0),
            border: number(element, "borderId", part)?.unwrap_or(0),
            h_align: Some(HAlign::General),
            v_align: Some(VAlign::Bottom),
            wrap_text: false,
            shrink_to_fit: false,
            rotation: Some(0),
            vertical_text: false,
            locked: true,
            hidden: false,
        })
    }

    /// Reads `alignment` or `protection`.
    fn read_child(&mut self, element: &Element<'_>, part: &str) -> Result<()> {
        if element.is(MAIN_NS, "alignment") {
            if let Some(name) = element.attribute(None, "horizontal")? {
                self.h_align = h_align(&name);
            }
            if let Some(name) = element.attribute(None, "vertical")? {
                self.v_align = v_align(&name);
            }
            self.wrap_text = flag(element, "wrapText", part)?.unwrap_or(false);
            self.shrink_to_fit = flag(element, "shrinkToFit", part)?.unwrap_or(false);
            // [ECMA-376-1] §18.8.1: 0 to 90 up, 91 to 180 down, 255
            // vertical text.
            match number::<u32>(element, "textRotation", part)? {
                None => {}
                Some(255) => {
                    self.vertical_text = true;
                    self.rotation = Some(0);
                }
                Some(up @ 0..=90) => self.rotation = i16::try_from(up).ok(),
                Some(down @ 91..=180) => {
                    self.rotation = i16::try_from(down).ok().map(|down| 90 - down);
                }
                Some(_) => self.rotation = None,
            }
        } else if element.is(MAIN_NS, "protection") {
            self.locked = flag(element, "locked", part)?.unwrap_or(true);
            self.hidden = flag(element, "hidden", part)?.unwrap_or(false);
        }
        Ok(())
    }
}

/// The Styles of the lists, each holding only what differs from the default
/// of the Workbook, `cellXfs[0]` (spec §5.3).
fn build(
    lists: &Lists,
    theme: &ThemeColors,
    part: &str,
    budget: &mut MemoryBudget,
) -> Result<Stylesheet> {
    let Some(first) = lists.xfs.first() else {
        return Ok(Stylesheet::default_only());
    };
    let default = full_style(first, lists, theme).0;
    let mut stylesheet = Stylesheet {
        styles: Vec::new(),
        date_kinds: Vec::new(),
        reserved: 0,
    };
    for xf in &lists.xfs {
        let (full, kind) = full_style(xf, lists, theme);
        let style = difference(full, &default);
        let len = ENTRY_ESTIMATE
            + std::mem::size_of::<Style>()
            + style.font.name.as_ref().map_or(0, String::len)
            + style.number_format.as_ref().map_or(0, String::len);
        if let Err(error) = budget.reserve(len) {
            budget.release(stylesheet.reserved);
            return Err(error.with_location(Location::default().with_part(part)));
        }
        stylesheet.reserved += len;
        stylesheet.styles.push(style);
        stylesheet.date_kinds.push(kind);
    }
    Ok(stylesheet)
}

/// Every attribute of the `xf` entry `xf`, and what its Number Format makes
/// of a serial.
fn full_style(xf: &XfSpec, lists: &Lists, theme: &ThemeColors) -> (Style, Option<DateKind>) {
    let at = |index: u32| usize::try_from(index).ok();
    // Spec §8.4: an index past its list leaves the part at the default.
    let font = at(xf.font)
        .and_then(|index| lists.fonts.get(index))
        .cloned()
        .unwrap_or_default();
    let resolve = |color: ColorSpec| color.resolve(theme, &lists.palette);
    let mut style = Style::default();
    style.font.name = font.name;
    style.font.size = font.size;
    style.font.bold = Some(font.bold);
    style.font.italic = Some(font.italic);
    style.font.underline = font.underline;
    style.font.strikethrough = Some(font.strikethrough);
    style.font.color = resolve(font.color);
    // [MS-OI29500] 2.1.705 b: Excel ignores what fills 0 and 1 say.
    style.fill = at(xf.fill)
        .filter(|&index| index >= 2)
        .and_then(|index| lists.fills.get(index))
        .copied()
        .flatten()
        .and_then(resolve);
    if let Some(sides) = at(xf.border).and_then(|index| lists.borders.get(index)) {
        let side = |at: usize| {
            sides
                .get(at)
                .copied()
                .flatten()
                .and_then(|(kind, color)| kind.map(|kind| Border::new(kind, resolve(color))))
        };
        style.borders.top = side(0);
        style.borders.right = side(1);
        style.borders.bottom = side(2);
        style.borders.left = side(3);
    }
    style.h_align = xf.h_align;
    style.v_align = xf.v_align;
    style.wrap_text = Some(xf.wrap_text);
    style.shrink_to_fit = Some(xf.shrink_to_fit);
    style.rotation = xf.rotation;
    style.vertical_text = Some(xf.vertical_text);
    style.locked = Some(xf.locked);
    style.hidden = Some(xf.hidden);
    // Spec §5.3.1: a format of the file wins over the built-in one.
    let custom = lists
        .num_fmts
        .iter()
        .rev()
        .find(|(id, _)| *id == xf.num_fmt)
        .map(|(_, code)| code.as_str());
    let id = u16::try_from(xf.num_fmt).unwrap_or(u16::MAX);
    let (format, kind) = if let Some(code) = custom {
        (code, date_kind(code))
    } else {
        // The East Asian ids have no string to classify (spec §5.3.1).
        let format = built_in_format(id);
        (format, built_in_date_kind(id).or_else(|| date_kind(format)))
    };
    style.number_format = Some(format.to_owned());
    (style, kind)
}

/// `full` without what equals `default`.
fn difference(full: Style, default: &Style) -> Style {
    fn pick<T: PartialEq>(value: Option<T>, default: Option<&T>) -> Option<T> {
        if value.as_ref() == default {
            None
        } else {
            value
        }
    }
    let mut style = Style::default();
    style.font.name = pick(full.font.name, default.font.name.as_ref());
    style.font.size = pick(full.font.size, default.font.size.as_ref());
    style.font.bold = pick(full.font.bold, default.font.bold.as_ref());
    style.font.italic = pick(full.font.italic, default.font.italic.as_ref());
    style.font.underline = pick(full.font.underline, default.font.underline.as_ref());
    style.font.strikethrough = pick(full.font.strikethrough, default.font.strikethrough.as_ref());
    style.font.color = pick(full.font.color, default.font.color.as_ref());
    style.fill = pick(full.fill, default.fill.as_ref());
    style.borders.top = pick(full.borders.top, default.borders.top.as_ref());
    style.borders.right = pick(full.borders.right, default.borders.right.as_ref());
    style.borders.bottom = pick(full.borders.bottom, default.borders.bottom.as_ref());
    style.borders.left = pick(full.borders.left, default.borders.left.as_ref());
    style.h_align = pick(full.h_align, default.h_align.as_ref());
    style.v_align = pick(full.v_align, default.v_align.as_ref());
    style.wrap_text = pick(full.wrap_text, default.wrap_text.as_ref());
    style.shrink_to_fit = pick(full.shrink_to_fit, default.shrink_to_fit.as_ref());
    style.rotation = pick(full.rotation, default.rotation.as_ref());
    style.vertical_text = pick(full.vertical_text, default.vertical_text.as_ref());
    style.locked = pick(full.locked, default.locked.as_ref());
    style.hidden = pick(full.hidden, default.hidden.as_ref());
    style.number_format = pick(full.number_format, default.number_format.as_ref());
    style
}

/// [ECMA-376-1] §18.18.3 `ST_BorderStyle`; none for an unknown name.
fn border_style(name: &str) -> Option<BorderStyle> {
    Some(match name {
        "thin" => BorderStyle::Thin,
        "medium" => BorderStyle::Medium,
        "dashed" => BorderStyle::Dashed,
        "dotted" => BorderStyle::Dotted,
        "thick" => BorderStyle::Thick,
        "double" => BorderStyle::Double,
        "hair" => BorderStyle::Hair,
        "mediumDashed" => BorderStyle::MediumDashed,
        "dashDot" => BorderStyle::DashDot,
        "mediumDashDot" => BorderStyle::MediumDashDot,
        "dashDotDot" => BorderStyle::DashDotDot,
        "mediumDashDotDot" => BorderStyle::MediumDashDotDot,
        "slantDashDot" => BorderStyle::SlantDashDot,
        _ => return None,
    })
}

/// [ECMA-376-1] §18.18.40 `ST_HorizontalAlignment`; none for an unknown
/// name.
fn h_align(name: &str) -> Option<HAlign> {
    Some(match name {
        "general" => HAlign::General,
        "left" => HAlign::Left,
        "center" => HAlign::Center,
        "right" => HAlign::Right,
        "fill" => HAlign::Fill,
        "justify" => HAlign::Justify,
        "centerContinuous" => HAlign::CenterContinuous,
        "distributed" => HAlign::Distributed,
        _ => return None,
    })
}

/// [ECMA-376-1] §18.18.88 `ST_VerticalAlignment`; none for an unknown name.
fn v_align(name: &str) -> Option<VAlign> {
    Some(match name {
        "top" => VAlign::Top,
        "center" => VAlign::Center,
        "bottom" => VAlign::Bottom,
        "justify" => VAlign::Justify,
        "distributed" => VAlign::Distributed,
        _ => return None,
    })
}

/// The colour of `ARGB` or `RGB` hexadecimal digits; the alpha is dropped
/// (spec §5.3).
fn parse_rgb(text: &str) -> Option<Color> {
    let text = text.trim();
    let rgb = match text.len() {
        8 => text.get(2..)?,
        6 => text,
        _ => return None,
    };
    let value = u32::from_str_radix(rgb, 16).ok()?;
    let [_, r, g, b] = value.to_be_bytes();
    Some(Color::rgb(r, g, b))
}

/// The number in the attribute `name`, if any.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a number that cannot be read (spec §8).
fn number<T: std::str::FromStr>(
    element: &Element<'_>,
    name: &str,
    part: &str,
) -> Result<Option<T>> {
    match element.attribute(None, name)? {
        None => Ok(None),
        Some(text) => text
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| corrupt(part, &format!("{name} is {text:?}, not a number"))),
    }
}

/// The xsd:boolean in the attribute `name`, if any.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a value that is not a boolean.
fn flag(element: &Element<'_>, name: &str, part: &str) -> Result<Option<bool>> {
    match element.attribute(None, name)?.as_deref().map(str::trim) {
        None => Ok(None),
        Some("1" | "true") => Ok(Some(true)),
        Some("0" | "false") => Ok(Some(false)),
        Some(other) => Err(corrupt(
            part,
            &format!("{name} is {other:?}, not a boolean"),
        )),
    }
}

/// An [`ErrorKind::Corrupt`] error on the part `part`.
fn corrupt(part: &str, why: &str) -> Error {
    Error::new(ErrorKind::Corrupt, format!("the xlsx is broken: {why}"))
        .with_location(Location::default().with_part(part))
}
