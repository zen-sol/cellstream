//! The Styles of an xlsx Workbook when reading: the Theme part and
//! `styles.xml` ([ECMA-376-1] §18.8, §20.1.6; spec §5.3, §9.1).
//!
//! Each `cellXfs` entry becomes a [`Style`] holding only what differs from
//! the default of the Workbook, `cellXfs[0]`. Only `cellXfs` counts:
//! `cellStyleXfs` and the `applyX` attributes, which in `cellXfs` say what a
//! change of the cell style would overwrite ([MS-OI29500] 2.1.721 a, d, e),
//! are ignored.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Seek};

use super::corrupt;
use super::package::MAIN_NS;
use super::xstring::decode_xstring;
use crate::color::{apply_tint, indexed_color};
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::{built_in_date_kind, built_in_format, date_kind};
use crate::serial::DateKind;
use crate::style::{MAX_INDENT, difference, rotation_field, with_neutrals};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{
    Border, BorderStyle, Color, Diagonal, Font, HAlign, Result, Script, Style, Underline, VAlign,
};

/// The namespace of `DrawingML`, where the Theme keeps its colours,
/// Transitional.
pub(super) const DRAWING_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";

/// The colours of `clrScheme` ([ECMA-376-1] §20.1.6.2) in the order of the
/// `theme` attribute of `SpreadsheetML`: Excel swaps the first two pairs, so
/// `theme="1"`, the colour of the default font, is `dk1` (spec §5.3).
const THEME_ORDER: [&str; 12] = [
    "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
    "hlink", "folHlink",
];

/// [MS-OI29500] 2.1.709: Excel keeps at most 64 colours of a custom
/// palette.
const MAX_PALETTE_COLORS: usize = 64;

/// Bytes accounted for each entry of the map of the number formats besides
/// its string: the key, the `String` and the nodes of the map.
const ENTRY_ESTIMATE: usize = 96;

/// The colours of the Theme, in the order of [`THEME_ORDER`].
pub(crate) type ThemeColors = [Option<Color>; 12];

/// The Styles of a Workbook, one per `cellXfs` entry, never empty.
pub(super) struct Stylesheet {
    pub(super) styles: Vec<Style>,
    /// What the Number Format of each Style makes of a serial (spec §5.1).
    pub(super) date_kinds: Vec<Option<DateKind>>,
    pub(super) run_fonts: RunFonts,
    /// The `cellXfs` entries of the part, 0 without them.
    pub(super) entries: usize,
}

impl Stylesheet {
    /// The Stylesheet of a Workbook without `styles.xml`: the default Style
    /// only (spec §9.1).
    fn default_only(theme: &ThemeColors) -> Self {
        let run_fonts = RunFonts {
            theme: *theme,
            cell: with_neutrals(Style::default(), None).font,
            ..RunFonts::default()
        };
        Self {
            styles: vec![Style::default()],
            date_kinds: vec![None],
            run_fonts,
            entries: 0,
        }
    }
}

/// What the Fonts of the runs of the Rich Texts are read with (spec §5.1).
#[derive(Debug, Default)]
pub(super) struct RunFonts {
    theme: ThemeColors,
    /// The custom palette, as in [`Lists`].
    palette: Vec<Option<Color>>,
    /// The whole Normal font: for the widths too Excel takes the first font
    /// of the part, whatever the cell style Normal says (spec §5.4;
    /// `normal-font-style.xlsx`).
    pub(super) normal: Font,
    /// The whole Font of a Cell of the default Style of the Workbook, which
    /// the Font of the other Styles changes.
    pub(super) cell: Font,
}

impl RunFonts {
    /// The whole Font of a run with the Font `font` ([ECMA-376-1] §18.4.7
    /// rPr): as in Excel, a missing name or size is that of the Normal font.
    pub(super) fn of(&self, font: &FontSpec) -> Font {
        let mut font = font.resolve(&self.theme, &self.palette);
        font.name = font.name.or_else(|| self.normal.name.clone());
        font.size = font.size.or(self.normal.size);
        font
    }
}

/// Reads the colours of the Theme part `part`; a missing part has none
/// (spec §9.1).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a Theme that is not well formed.
pub(crate) fn read_theme<R: Read + Seek>(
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
    let read = parse_theme(&mut xml, budget, &mut colors);
    xml.release(budget);
    read.map(|()| colors)
}

fn parse_theme<B: BufRead>(
    xml: &mut XmlReader<B>,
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
                        // Spec §5.3 (user decision): a colour that is not
                        // hexadecimal leaves its slot without colour.
                        if let (Some(slot), Some(rgb)) = (slot, rgb)
                            && let Some(target) = colors.get_mut(slot)
                        {
                            *target = parse_rgb(&rgb);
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
        Ok(Self {
            theme: number(element, "theme", part)?,
            // Spec §5.3 (user decision): a colour that is not hexadecimal
            // is none.
            rgb: element
                .attribute(None, "rgb")?
                .and_then(|rgb| parse_rgb(&rgb)),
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
    fn resolve(self, theme: &ThemeColors, palette: &[Option<Color>]) -> Option<Color> {
        let color = if let Some(index) = self.theme {
            theme.get(usize::try_from(index).ok()?).copied().flatten()
        } else if self.rgb.is_some() {
            self.rgb
        } else if let Some(index) = self.indexed {
            // [MS-OI29500] 2.1.709: a custom palette replaces the default.
            match usize::try_from(index).ok().and_then(|at| palette.get(at)) {
                Some(slot) => *slot,
                None => indexed_color(index),
            }
        } else {
            None
        };
        color.map(|color| apply_tint(color, self.tint))
    }
}

/// A font of `styles.xml` ([ECMA-376-1] §18.8.22), or of a run of a Rich
/// Text (§18.4.7 rPr).
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct FontSpec {
    name: Option<String>,
    size: Option<f64>,
    bold: bool,
    italic: bool,
    underline: Option<Underline>,
    strikethrough: bool,
    color: ColorSpec,
    script: Option<Script>,
}

/// The borders of `styles.xml` ([ECMA-376-1] §18.8.4).
#[derive(Debug, Clone, Default, PartialEq)]
struct BorderSpec {
    /// The sides in the order of [`SIDES`].
    sides: [Option<(Option<BorderStyle>, ColorSpec)>; SIDES.len()],
    diagonal_up: bool,
    diagonal_down: bool,
}

/// The children of `border` that count; Excel writes `start` and `end` for
/// `left` and `right` in Strict (`strict.xlsx`, [ECMA-376-1] §18.8.4).
const SIDES: [&[&str]; 5] = [
    &["top"],
    &["right", "end"],
    &["bottom"],
    &["left", "start"],
    &["diagonal"],
];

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
    vertical_text: Option<bool>,
    indent: u8,
    locked: bool,
    hidden: bool,
}

/// What `styles.xml` lists, before resolution.
#[derive(Default)]
struct Lists {
    /// The formats of `numFmt` by identifier; the last of two with the
    /// same identifier wins.
    num_fmts: BTreeMap<u32, String>,
    fonts: Vec<FontSpec>,
    /// The colour of each fill, none when it is not solid.
    fills: Vec<Option<ColorSpec>>,
    borders: Vec<BorderSpec>,
    xfs: Vec<XfSpec>,
    /// The custom palette; a slot that is not hexadecimal has no colour.
    palette: Vec<Option<Color>>,
    /// The bytes of the number formats and of the font names in the budget,
    /// given back once the Styles are built, like the charges of the lists.
    charge: Charge,
    /// The capacity of `fonts`, `fills`, `borders` and `xfs` (spec §10).
    fonts_charge: Charge,
    fills_charge: Charge,
    borders_charge: Charge,
    xfs_charge: Charge,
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
        return Ok(Stylesheet::default_only(theme));
    };
    let Some(entry) = zip.entry(part)? else {
        return Ok(Stylesheet::default_only(theme));
    };
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let mut lists = Lists::default();
    let read = parse_stylesheet(&mut xml, part, budget, &mut lists);
    xml.release(budget);
    let built = read.and_then(|()| {
        let mut stylesheet = build(&lists, theme, part, budget)?;
        let palette = std::mem::take(&mut lists.palette);
        if let Some(font) = lists.fonts.first() {
            stylesheet.run_fonts.normal = font.resolve(theme, &palette);
        }
        // The two Fonts stay with the Reader, and count their names.
        let fonts = &stylesheet.run_fonts;
        for font in [&fonts.normal, &fonts.cell] {
            budget
                .reserve(font.name.as_ref().map_or(0, String::len))
                .map_err(|error| error.at_part(part))?;
        }
        stylesheet.run_fonts.palette = palette;
        Ok(stylesheet)
    });
    for charge in [
        &mut lists.charge,
        &mut lists.fonts_charge,
        &mut lists.fills_charge,
        &mut lists.borders_charge,
        &mut lists.xfs_charge,
    ] {
        charge.clear(budget);
    }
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
                        // ST_Xstring. Spec §9.1 (user decision, #296): one
                        // without either attribute is ignored.
                        let id = number(&element, "numFmtId", part)?;
                        let code = element.attribute(None, "formatCode")?;
                        if let (Some(id), Some(code)) = (id, code) {
                            let code = decode_xstring(&code).into_owned();
                            lists.reserve(budget, part, ENTRY_ESTIMATE + code.len())?;
                            if let Some(old) = lists.num_fmts.insert(id, code) {
                                lists.charge.give_back(budget, ENTRY_ESTIMATE + old.len());
                            }
                        }
                    }
                    (3, Section::Fonts) if element.is(MAIN_NS, "font") => {
                        lists
                            .fonts_charge
                            .push(&mut lists.fonts, FontSpec::default(), budget)
                            .map_err(|error| error.at_part(part))?;
                    }
                    (3, Section::Fills) if element.is(MAIN_NS, "fill") => {
                        lists
                            .fills_charge
                            .push(&mut lists.fills, None, budget)
                            .map_err(|error| error.at_part(part))?;
                    }
                    (3, Section::Borders) if element.is(MAIN_NS, "border") => {
                        let border = BorderSpec {
                            diagonal_up: flag(&element, "diagonalUp", part)?.unwrap_or(false),
                            diagonal_down: flag(&element, "diagonalDown", part)?.unwrap_or(false),
                            ..BorderSpec::default()
                        };
                        lists
                            .borders_charge
                            .push(&mut lists.borders, border, budget)
                            .map_err(|error| error.at_part(part))?;
                    }
                    (3, Section::CellXfs) if element.is(MAIN_NS, "xf") => {
                        let xf = XfSpec::of(&element, part)?;
                        lists
                            .xfs_charge
                            .push(&mut lists.xfs, xf, budget)
                            .map_err(|error| error.at_part(part))?;
                    }
                    (3, Section::Colors) => {
                        indexed_colors = element.is(MAIN_NS, "indexedColors");
                    }
                    (4, Section::Fonts) => {
                        if let Some(font) = lists.fonts.last_mut() {
                            let before = font.name_len();
                            font.read_child(&element, part)?;
                            let name = font.name_len();
                            if name > before {
                                lists.reserve(budget, part, name - before)?;
                            }
                        }
                    }
                    (4, Section::Fills) if element.is(MAIN_NS, "patternFill") => {
                        // [ECMA-376-1] §18.8.32: a pattern other than solid
                        // is out of the perimeter (spec §5.3).
                        solid = element.attribute(None, "patternType")?.as_deref() == Some("solid");
                    }
                    (4, Section::Borders) => {
                        side = SIDES
                            .iter()
                            .position(|names| names.iter().any(|name| element.is(MAIN_NS, name)));
                        let style = element.attribute(None, "style")?;
                        if let (Some(at), Some(border)) = (side, lists.borders.last_mut())
                            && let Some(slot) = border.sides.get_mut(at)
                        {
                            *slot = match style.as_deref() {
                                None | Some("none") => None,
                                Some(name) => {
                                    Some((value_of(&BORDER_STYLES, name), ColorSpec::default()))
                                }
                            };
                        }
                    }
                    (4, Section::CellXfs) => {
                        if let Some(xf) = lists.xfs.last_mut() {
                            xf.read_child(&element, part)?;
                        }
                    }
                    (4, Section::Colors) if indexed_colors && element.is(MAIN_NS, "rgbColor") => {
                        // Spec §5.3 (user decision): a slot that is not
                        // hexadecimal, or has no `rgb` (§9.1, #523 8.18
                        // R18), has no colour.
                        if lists.palette.len() < MAX_PALETTE_COLORS {
                            let rgb = element.attribute(None, "rgb")?;
                            lists.palette.push(rgb.as_deref().and_then(parse_rgb));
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
                            && let Some(Some((_, slot))) = border.sides.get_mut(at)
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
    /// Accounts `bytes` more of the number formats and font names.
    fn reserve(&mut self, budget: &mut MemoryBudget, part: &str, bytes: usize) -> Result<()> {
        self.charge
            .add(budget, bytes)
            .map_err(|error| error.at_part(part))
    }
}

impl FontSpec {
    /// The bytes of the name.
    pub(super) fn name_len(&self) -> usize {
        self.name.as_ref().map_or(0, String::capacity)
    }

    /// The whole Font: what it does not say is false or none.
    fn resolve(&self, theme: &ThemeColors, palette: &[Option<Color>]) -> Font {
        Font {
            name: self.name.clone(),
            size: self.size,
            bold: Some(self.bold),
            italic: Some(self.italic),
            underline: self.underline,
            strikethrough: Some(self.strikethrough),
            color: self.color.resolve(theme, palette),
            script: self.script,
        }
    }

    /// Reads a child of `font` ([ECMA-376-1] §18.8.22), or of `rPr`, where
    /// the name is `rFont` (§18.4.5).
    pub(super) fn read_child(&mut self, element: &Element<'_>, part: &str) -> Result<()> {
        let is = |name| element.is(MAIN_NS, name);
        if is("b") {
            self.bold = flag(element, "val", part)?.unwrap_or(true);
        } else if is("i") {
            self.italic = flag(element, "val", part)?.unwrap_or(true);
        } else if is("strike") {
            self.strikethrough = flag(element, "val", part)?.unwrap_or(true);
        } else if is("u") {
            // [ECMA-376-1] §18.18.85 ST_UnderlineValues.
            self.underline = match element.attribute(None, "val")?.as_deref() {
                None | Some("single") => Some(Underline::Single),
                Some("double") => Some(Underline::Double),
                Some("singleAccounting") => Some(Underline::SingleAccounting),
                Some("doubleAccounting") => Some(Underline::DoubleAccounting),
                Some(_) => None,
            };
        } else if is("vertAlign") {
            // [ECMA-376-1] §22.9.2.17 ST_VerticalAlignRun.
            self.script = match element.attribute(None, "val")?.as_deref() {
                Some("superscript") => Some(Script::Superscript),
                Some("subscript") => Some(Script::Subscript),
                _ => None,
            };
        } else if is("sz") {
            // [ECMA-376-1] §18.4.11 sz; spec §9.1: a size that is not a
            // finite number of points above 0 cannot be read.
            let size: Option<f64> = number(element, "val", part)?;
            if size.is_some_and(|size| !(size.is_finite() && size > 0.0)) {
                return Err(corrupt(
                    part,
                    &format!("the font size {size:?} cannot be read"),
                ));
            }
            self.size = size;
        } else if is("color") {
            self.color = ColorSpec::of(element, part)?;
        } else if is("name") || is("rFont") {
            // [ECMA-376-1] §18.8.29: `CT_FontName/@val` is an ST_Xstring.
            self.name = element
                .attribute(None, "val")?
                .map(|name| decode_xstring(&name).into_owned());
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
            vertical_text: Some(false),
            indent: 0,
            locked: true,
            hidden: false,
        })
    }

    /// Reads `alignment` or `protection`.
    fn read_child(&mut self, element: &Element<'_>, part: &str) -> Result<()> {
        if element.is(MAIN_NS, "alignment") {
            if let Some(name) = element.attribute(None, "horizontal")? {
                self.h_align = value_of(&H_ALIGNS, &name);
            }
            if let Some(name) = element.attribute(None, "vertical")? {
                self.v_align = value_of(&V_ALIGNS, &name);
            }
            self.wrap_text = flag(element, "wrapText", part)?.unwrap_or(false);
            self.shrink_to_fit = flag(element, "shrinkToFit", part)?.unwrap_or(false);
            if let Some(value) = integer(element, "textRotation", part)? {
                (self.rotation, self.vertical_text) = rotation_field(value);
            }
            // Spec §5.3 (user decision, #827 11.3b): Excel opens an indent up
            // to 255, but only 250 in every File Format, and reads a higher
            // one as none.
            self.indent = match integer(element, "indent", part)?.map(u8::try_from) {
                Some(Ok(indent)) => indent.min(MAX_INDENT),
                Some(Err(_)) | None => 0,
            };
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
        return Ok(Stylesheet::default_only(theme));
    };
    // The strings of each Style are counted before they are copied: it
    // keeps at most these bytes. The default lives while the Styles are
    // built.
    let mut default_charge = Charge::default();
    default_charge
        .add(
            budget,
            size_of::<Style>().saturating_add(strings_len(first, lists)),
        )
        .map_err(|error| error.at_part(part))?;
    let default = with_neutrals(full_style(first, lists, theme).0, Some(VAlign::Bottom));
    // The Styles stay with the Reader: their charges, the strings and the
    // capacity of the two lists, are given back only if building fails.
    let mut charges = [Charge::default(), Charge::default(), Charge::default()];
    let mut stylesheet = Stylesheet {
        styles: Vec::new(),
        date_kinds: Vec::new(),
        run_fonts: RunFonts {
            theme: *theme,
            ..RunFonts::default()
        },
        entries: lists.xfs.len(),
    };
    for xf in &lists.xfs {
        let [strings, styles, kinds] = &mut charges;
        let built = (|| {
            strings.add(budget, strings_len(xf, lists))?;
            let (full, kind) = full_style(xf, lists, theme);
            styles.push(&mut stylesheet.styles, difference(full, &default), budget)?;
            kinds.push(&mut stylesheet.date_kinds, kind, budget)
        })();
        if let Err(error) = built {
            for charge in &mut charges {
                charge.clear(budget);
            }
            default_charge.clear(budget);
            return Err(error.at_part(part));
        }
    }
    default_charge.clear(budget);
    stylesheet.run_fonts.cell = default.font;
    Ok(stylesheet)
}

/// Every attribute of the `xf` entry `xf`, and what its Number Format makes
/// of a serial.
fn full_style(xf: &XfSpec, lists: &Lists, theme: &ThemeColors) -> (Style, Option<DateKind>) {
    let at = |index: u32| usize::try_from(index).ok();
    // Spec §8.4: an index past its list leaves the part at the default.
    let font = at(xf.font)
        .and_then(|index| lists.fonts.get(index))
        .map_or_else(
            || FontSpec::default().resolve(theme, &lists.palette),
            |font| font.resolve(theme, &lists.palette),
        );
    let resolve = |color: ColorSpec| color.resolve(theme, &lists.palette);
    let mut style = Style {
        font,
        ..Style::default()
    };
    // [MS-OI29500] 2.1.705 b: Excel ignores what fills 0 and 1 say.
    style.fill = at(xf.fill)
        .filter(|&index| index >= 2)
        .and_then(|index| lists.fills.get(index))
        .copied()
        .flatten()
        .and_then(resolve);
    if let Some(border) = at(xf.border).and_then(|index| lists.borders.get(index)) {
        let side = |at: usize| {
            border
                .sides
                .get(at)
                .copied()
                .flatten()
                .and_then(|(kind, color)| kind.map(|kind| Border::new(kind, resolve(color))))
        };
        style.borders.top = side(0);
        style.borders.right = side(1);
        style.borders.bottom = side(2);
        style.borders.left = side(3);
        style.borders.diagonal =
            side(4).and_then(|line| Diagonal::of(border.diagonal_up, border.diagonal_down, line));
    }
    style.h_align = xf.h_align;
    style.v_align = xf.v_align;
    style.wrap_text = Some(xf.wrap_text);
    style.shrink_to_fit = Some(xf.shrink_to_fit);
    style.rotation = xf.rotation;
    style.vertical_text = xf.vertical_text;
    style.indent = Some(xf.indent);
    style.locked = Some(xf.locked);
    style.hidden = Some(xf.hidden);
    // Spec §5.3.1: a format of the file wins over the built-in one.
    let (format, kind) = if let Some(code) = lists.num_fmts.get(&xf.num_fmt) {
        (code.as_str(), date_kind(code))
    } else {
        // The East Asian ids have no string to classify (spec §5.3.1).
        let id = built_in_id(xf);
        let format = built_in_format(id);
        (format, built_in_date_kind(id).or_else(|| date_kind(format)))
    };
    style.number_format = Some(format.to_owned());
    (style, kind)
}

/// The identifier of the built-in Number Format of `xf`.
fn built_in_id(xf: &XfSpec) -> u16 {
    u16::try_from(xf.num_fmt).unwrap_or(u16::MAX)
}

/// The bytes of the strings that the Style of `xf` can hold, the font name
/// and the Number Format, known before the Style is built.
fn strings_len(xf: &XfSpec, lists: &Lists) -> usize {
    let name = usize::try_from(xf.font)
        .ok()
        .and_then(|index| lists.fonts.get(index))
        .and_then(|font| font.name.as_ref())
        .map_or(0, String::len);
    let format = lists
        .num_fmts
        .get(&xf.num_fmt)
        .map_or_else(|| built_in_format(built_in_id(xf)).len(), String::len);
    name.saturating_add(format)
}

/// [ECMA-376-1] §18.18.3 `ST_BorderStyle`, without `none`.
pub(super) const BORDER_STYLES: [(BorderStyle, &str); 13] = [
    (BorderStyle::Thin, "thin"),
    (BorderStyle::Medium, "medium"),
    (BorderStyle::Dashed, "dashed"),
    (BorderStyle::Dotted, "dotted"),
    (BorderStyle::Thick, "thick"),
    (BorderStyle::Double, "double"),
    (BorderStyle::Hair, "hair"),
    (BorderStyle::MediumDashed, "mediumDashed"),
    (BorderStyle::DashDot, "dashDot"),
    (BorderStyle::MediumDashDot, "mediumDashDot"),
    (BorderStyle::DashDotDot, "dashDotDot"),
    (BorderStyle::MediumDashDotDot, "mediumDashDotDot"),
    (BorderStyle::SlantDashDot, "slantDashDot"),
];

/// [ECMA-376-1] §18.18.40 `ST_HorizontalAlignment`.
pub(super) const H_ALIGNS: [(HAlign, &str); 8] = [
    (HAlign::General, "general"),
    (HAlign::Left, "left"),
    (HAlign::Center, "center"),
    (HAlign::Right, "right"),
    (HAlign::Fill, "fill"),
    (HAlign::Justify, "justify"),
    (HAlign::CenterContinuous, "centerContinuous"),
    (HAlign::Distributed, "distributed"),
];

/// [ECMA-376-1] §18.18.88 `ST_VerticalAlignment`.
pub(super) const V_ALIGNS: [(VAlign, &str); 5] = [
    (VAlign::Top, "top"),
    (VAlign::Center, "center"),
    (VAlign::Bottom, "bottom"),
    (VAlign::Justify, "justify"),
    (VAlign::Distributed, "distributed"),
];

/// The value of `name` in `table`; none for an unknown name.
fn value_of<T: Copy>(table: &[(T, &str)], name: &str) -> Option<T> {
    table
        .iter()
        .find(|(_, entry)| *entry == name)
        .map(|&(value, _)| value)
}

/// The name of `value` in `table`; the first name if it is not there (a new
/// variant goes in the table: this is not an exhaustive match).
pub(super) fn name_of<T: Copy + PartialEq>(table: &[(T, &'static str)], value: T) -> &'static str {
    table
        .iter()
        .find(|(entry, _)| *entry == value)
        .or_else(|| table.first())
        .map_or("", |&(_, name)| name)
}

/// `textRotation` of a Style, the inverse of [`rotation_field`]: 0 to 90 as they
/// are, -1 to -90 as 91 to 180, vertical text as 255 (spec §9.1).
pub(super) fn text_rotation(style: &Style) -> u8 {
    if style.vertical_text == Some(true) {
        return 255;
    }
    let rotation = style.rotation.unwrap_or(0);
    let value = if rotation >= 0 {
        rotation
    } else {
        90 - rotation
    };
    u8::try_from(value).unwrap_or(0)
}

/// The colour of `ARGB` or `RGB` hexadecimal digits ([ECMA-376-1]
/// §18.18.86 `ST_UnsignedIntHex`); the alpha is checked, then dropped
/// (spec §5.3).
fn parse_rgb(text: &str) -> Option<Color> {
    let text = text.trim();
    if !matches!(text.len(), 6 | 8) {
        return None;
    }
    let value = crate::hex::parse(text)?;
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

/// The integer in the attribute `name`, if any; `u32::MAX` for one that a
/// `u32` cannot hold, out of range as the caller's other high values (spec
/// §9.1, user decision, #523 8.18 R18).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a value that is not an integer.
fn integer(element: &Element<'_>, name: &str, part: &str) -> Result<Option<u32>> {
    let Some(text) = element.attribute(None, name)? else {
        return Ok(None);
    };
    let value = text.trim();
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(corrupt(
            part,
            &format!("{name} is {text:?}, not an integer"),
        ));
    }
    let value = value
        .parse::<i64>()
        .ok()
        .and_then(|v| u32::try_from(v).ok());
    Ok(Some(value.unwrap_or(u32::MAX)))
}

/// The xsd:boolean in the attribute `name`, if any.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a value that is not a boolean.
fn flag(element: &Element<'_>, name: &str, part: &str) -> Result<Option<bool>> {
    super::flag(element, name, |why| corrupt(part, why))
}
