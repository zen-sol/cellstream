//! The Style tables of `xl/styles.xml` ([ECMA-376-1] §18.8.39 styleSheet;
//! spec §9.1).
//!
//! Fonts, fills, borders, custom Number Formats and cell formats (`cellXfs`)
//! are deduplicated while Styles are registered, then written at `finish()`
//! with the fixed entries of spec §9.1: font 0 the Normal font, fills 0 and 1
//! reserved, border 0 empty, one `cellStyleXfs` entry and the Normal cell
//! style.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write;

use super::package::{CHUNK, DECLARATION, MAIN_NS};
use super::stylesheet::{BORDER_STYLES, H_ALIGNS, V_ALIGNS, name_of, text_rotation};
use crate::columns::DigitWidth;
use crate::error::fit;
use crate::memory::MemoryBudget;
use crate::number_text::number_text;
use crate::style::cell_formats::{self, CellFormat, CellFormatTable, CustomFormats};
use crate::style::{MAX_FONT_NAME, validate_font};
use crate::xml::{check_xml_text, push_attribute};
use crate::zip_archive::ZipArchive;
use crate::{
    Border, Borders, Color, Diagonal, Error, ErrorKind, Font, Format, HAlign, Result, Script,
    Style, StyleId, Underline, VAlign,
};

/// [MS-OI29500] 2.1.700 (Part 1 §18.8.10): at most 65,430 cell formats,
/// the default and the date formats included (spec §9.1).
pub(super) const MAX_CELL_XFS: usize = 65_430;
/// [MS-OI29500] 2.1.713 (Part 1 §18.8.31): at most 206 custom Number
/// Formats besides the built-in ones.
pub(super) const MAX_CUSTOM_FORMATS: usize = 206;
/// The font sizes Excel accepts, in points (spec §9.1).
const FONT_SIZES: std::ops::RangeInclusive<f64> = 1.0..=409.0;
/// The Normal font of a Workbook whose options say nothing (spec §5.4).
const DEFAULT_FONT: &str = "Calibri";
const DEFAULT_SIZE: f64 = 11.0;
/// Estimated bytes of one table entry kept in RAM: the entry, its map slot
/// and the allocator headers.
const ENTRY_ESTIMATE: usize = 128;

/// A font of the `fonts` table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FontKey {
    name: String,
    /// The bits of the size in points, an `f64` written as given.
    size: u64,
    bold: bool,
    italic: bool,
    underline: Option<Underline>,
    strikethrough: bool,
    color: Option<Color>,
    script: Option<Script>,
}

impl FontKey {
    fn default_font() -> Self {
        Self {
            name: DEFAULT_FONT.into(),
            size: DEFAULT_SIZE.to_bits(),
            bold: false,
            italic: false,
            underline: None,
            strikethrough: false,
            color: None,
            script: None,
        }
    }

    /// [ECMA-376-1] §18.8.22 font and, in a run, §18.4.7 rPr, whose name is
    /// `rFont` (§18.4.5): `element` and `name`. The children are in the
    /// order Excel writes them.
    fn push_xml(&self, out: &mut String, element: &str, name: &str) {
        let _ = write!(out, "<{element}>");
        if self.bold {
            out.push_str("<b/>");
        }
        if self.italic {
            out.push_str("<i/>");
        }
        if self.strikethrough {
            out.push_str("<strike/>");
        }
        match self.underline {
            Some(Underline::Single) => out.push_str("<u/>"),
            Some(Underline::Double) => out.push_str("<u val=\"double\"/>"),
            Some(Underline::SingleAccounting) => out.push_str("<u val=\"singleAccounting\"/>"),
            Some(Underline::DoubleAccounting) => out.push_str("<u val=\"doubleAccounting\"/>"),
            Some(Underline::None) | None => {}
        }
        match self.script {
            Some(Script::Superscript) => out.push_str("<vertAlign val=\"superscript\"/>"),
            Some(Script::Subscript) => out.push_str("<vertAlign val=\"subscript\"/>"),
            Some(Script::Baseline) | None => {}
        }
        let _ = write!(
            out,
            "<sz val=\"{}\"/>",
            number_text(f64::from_bits(self.size))
        );
        if let Some(color) = self.color {
            push_color(out, "color", color);
        }
        let _ = write!(out, "<{name} val=\"");
        push_attribute(out, &self.name);
        let _ = write!(out, "\"/></{element}>");
    }
}

/// The alignment of a cell format, without the defaults.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Alignment {
    horizontal: Option<HAlign>,
    vertical: Option<VAlign>,
    wrap: bool,
    shrink: bool,
    /// [ECMA-376-1] §18.8.1 `textRotation`: 1 to 90 counterclockwise, 91 to
    /// 180 clockwise, 255 vertical; 0 for none.
    rotation: u8,
    indent: u8,
}

impl Alignment {
    fn of(style: &Style) -> Self {
        Self {
            horizontal: style.h_align.filter(|&a| a != HAlign::General),
            vertical: style.v_align.filter(|&a| a != VAlign::Bottom),
            wrap: style.wrap_text == Some(true),
            shrink: style.shrink_to_fit == Some(true),
            rotation: text_rotation(style),
            indent: style.indent.unwrap_or(0),
        }
    }

    fn is_default(self) -> bool {
        self == Self::default()
    }
}

/// A cell format of `cellXfs` ([ECMA-376-1] §18.8.45 xf).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) struct Xf {
    format: u16,
    font: u32,
    fill: u32,
    border: u32,
    alignment: Alignment,
    unlocked: bool,
    hidden: bool,
}

impl CellFormat for Xf {
    fn with_format(mut self, format: u16) -> Self {
        self.format = format;
        self
    }
}

impl Xf {
    fn push_xml(&self, out: &mut String) {
        let _ = write!(
            out,
            "<xf numFmtId=\"{}\" fontId=\"{}\" fillId=\"{}\" borderId=\"{}\" xfId=\"0\"",
            self.format, self.font, self.fill, self.border
        );
        for (applies, name) in [
            (self.format != 0, "applyNumberFormat"),
            (self.font != 0, "applyFont"),
            (self.fill != 0, "applyFill"),
            (self.border != 0, "applyBorder"),
            (!self.alignment.is_default(), "applyAlignment"),
            (self.unlocked || self.hidden, "applyProtection"),
        ] {
            if applies {
                let _ = write!(out, " {name}=\"1\"");
            }
        }
        if self.alignment.is_default() && !self.unlocked && !self.hidden {
            out.push_str("/>");
            return;
        }
        out.push('>');
        let a = self.alignment;
        if !a.is_default() {
            out.push_str("<alignment");
            if let Some(h) = a.horizontal {
                let _ = write!(out, " horizontal=\"{}\"", name_of(&H_ALIGNS, h));
            }
            if let Some(v) = a.vertical {
                let _ = write!(out, " vertical=\"{}\"", name_of(&V_ALIGNS, v));
            }
            if a.rotation != 0 {
                let _ = write!(out, " textRotation=\"{}\"", a.rotation);
            }
            if a.wrap {
                out.push_str(" wrapText=\"1\"");
            }
            if a.indent != 0 {
                let _ = write!(out, " indent=\"{}\"", a.indent);
            }
            if a.shrink {
                out.push_str(" shrinkToFit=\"1\"");
            }
            out.push_str("/>");
        }
        if self.unlocked || self.hidden {
            out.push_str("<protection");
            if self.unlocked {
                out.push_str(" locked=\"0\"");
            }
            if self.hidden {
                out.push_str(" hidden=\"1\"");
            }
            out.push_str("/>");
        }
        out.push_str("</xf>");
    }
}

/// What registering a Style adds, computed before anything changes.
#[derive(Debug)]
pub(super) struct Plan {
    font: Option<FontKey>,
    fill: Option<Color>,
    border: Option<Borders>,
    format: Option<String>,
    xf: Xf,
    explicit_format: bool,
}

/// What [`CellFormatTable::cell_format`] found.
pub(super) type XfLookup = cell_formats::CellFormatLookup<Xf, u32>;

/// The Style tables of one Workbook being written.
pub(super) struct Styles {
    /// The Normal font (spec §5.4), which is font 0.
    normal: FontKey,
    fonts: Vec<FontKey>,
    font_ids: HashMap<FontKey, u32>,
    /// Solid fills after the two reserved ones.
    fills: Vec<Color>,
    fill_ids: HashMap<Color, u32>,
    /// Borders after the empty border 0.
    borders: Vec<Borders>,
    border_ids: HashMap<Borders, u32>,
    formats: CustomFormats,
    /// Cell format 0 is the default.
    xfs: CellFormatTable<Xf, u32>,
}

impl Styles {
    /// The tables with only the default Style, as [`StyleId`] 0 on cell
    /// format 0.
    pub(super) fn new() -> Self {
        let font = FontKey::default_font();
        Self {
            normal: font.clone(),
            font_ids: HashMap::from([(font.clone(), 0)]),
            fonts: vec![font],
            fills: Vec::new(),
            fill_ids: HashMap::new(),
            borders: Vec::new(),
            border_ids: HashMap::new(),
            formats: CustomFormats::new(MAX_CUSTOM_FORMATS, Format::Xlsx),
            xfs: CellFormatTable::new(Xf::default(), 0, MAX_CELL_XFS, ENTRY_ESTIMATE),
        }
    }

    /// The tables, still with only the default Style, with `font` as the
    /// Normal font.
    ///
    /// # Errors
    ///
    /// Those of the font of a Style.
    pub(super) fn with_normal(mut self, font: &Font) -> Result<Self> {
        self.normal = self.font_key(font)?;
        self.font_ids = HashMap::from([(self.normal.clone(), 0)]);
        self.fonts = vec![self.normal.clone()];
        Ok(self)
    }

    /// The digits of the Normal font, for the column widths.
    pub(super) fn digit(&self) -> DigitWidth {
        DigitWidth::of(
            Some(&self.normal.name),
            Some(f64::from_bits(self.normal.size)),
        )
    }

    /// The cell formats, to look up the one of a Cell.
    pub(super) fn xfs(&self) -> &CellFormatTable<Xf, u32> {
        &self.xfs
    }

    /// Adds the date cell format of `style` and `format`, already looked up
    /// in [`Self::xfs`], counting it in `budget`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if it does not fit; nothing is
    /// added.
    pub(super) fn add_date_xf(
        &mut self,
        style: StyleId,
        format: u16,
        data: Xf,
        budget: &mut MemoryBudget,
    ) -> Result<u32> {
        self.xfs.add_date_cell_format(style, format, data, budget)
    }

    /// Adds the Style of `plan` as the next [`StyleId`].
    pub(super) fn add(&mut self, plan: Plan, budget: &mut MemoryBudget) -> Result<()> {
        let xf = self.xfs.index_of(plan.xf)?;
        let strings = plan.font.as_ref().map_or(0, |f| f.name.len())
            + plan.format.as_ref().map_or(0, String::len);
        budget.reserve(ENTRY_ESTIMATE * 3 + strings)?;
        if let Some(font) = plan.font {
            self.font_ids.insert(font.clone(), plan.xf.font);
            self.fonts.push(font);
        }
        if let Some(color) = plan.fill {
            self.fill_ids.insert(color, plan.xf.fill);
            self.fills.push(color);
        }
        if let Some(borders) = plan.border {
            self.border_ids.insert(borders, plan.xf.border);
            self.borders.push(borders);
        }
        if let Some(format) = plan.format {
            self.formats.add(plan.xf.format, format);
        }
        self.xfs.add_style(plan.xf, xf, plan.explicit_format);
        Ok(())
    }

    /// What adding `style`, a new Style, changes, once checked against the
    /// limits of xlsx.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] or [`ErrorKind::InvalidValue`] naming the
    /// limit or the attribute.
    pub(super) fn plan(&self, style: &Style) -> Result<Plan> {
        let (font, font_id) = self.plan_font(style)?;
        if let Some(text) = &style.number_format {
            // Spec §9.0: the grammar accepts any character in quotes.
            check_xml_text("number format", text)?;
        }
        let (format, format_id) = self.formats.plan(style.number_format.as_deref())?;
        let (fill, fill_id) = match style.fill {
            None => (None, 0),
            Some(color) => match self.fill_ids.get(&color) {
                Some(&id) => (None, id),
                None => (Some(color), next_id(2 + self.fills.len())?),
            },
        };
        let (border, border_id) = if style.borders == Borders::default() {
            (None, 0)
        } else {
            match self.border_ids.get(&style.borders) {
                Some(&id) => (None, id),
                None => (Some(style.borders), next_id(1 + self.borders.len())?),
            }
        };
        let xf = Xf {
            format: format_id,
            font: font_id,
            fill: fill_id,
            border: border_id,
            alignment: Alignment::of(style),
            unlocked: style.locked == Some(false),
            hidden: style.hidden == Some(true),
        };
        if !self.xfs.contains(&xf) && !self.xfs.has_room_for(1) {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("more than {MAX_CELL_XFS} cell formats in xlsx"),
            ));
        }
        Ok(Plan {
            font,
            fill,
            border,
            format,
            xf,
            explicit_format: style.number_format.is_some(),
        })
    }

    /// The font of a Style, what it does not say taken from the Normal font.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for a name that is empty or that XML
    /// cannot hold; [`ErrorKind::LimitExceeded`] for a name or a size beyond
    /// the limits of xlsx.
    fn font_key(&self, font: &Font) -> Result<FontKey> {
        let name = font.name.as_ref().unwrap_or(&self.normal.name).clone();
        let units = name.encode_utf16().count();
        if units == 0 {
            return Err(Error::new(ErrorKind::InvalidValue, "font name is empty"));
        }
        // Spec §9.0: U+0000 included.
        check_xml_text("font name", &name)?;
        if units > MAX_FONT_NAME {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("font name {name:?} is longer than the {MAX_FONT_NAME} characters of xlsx"),
            ));
        }
        let size = font.size.unwrap_or(f64::from_bits(self.normal.size));
        if !FONT_SIZES.contains(&size) {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("font size {size} is outside the 1 to 409 points of xlsx"),
            ));
        }
        Ok(FontKey {
            name,
            size: size.to_bits(),
            bold: font.bold == Some(true),
            italic: font.italic == Some(true),
            // As a Style, these are the same Font as one that does not say.
            underline: font.underline.filter(|&line| line != Underline::None),
            strikethrough: font.strikethrough == Some(true),
            color: font.color,
            script: font.script.filter(|&script| script != Script::Baseline),
        })
    }

    /// Appends to `out` the whole Font of a run ([ECMA-376-1] §18.4.7 rPr):
    /// what `run` does not say is of `cell`, the Font of its Cell, then of
    /// the Normal font (spec §5.1).
    ///
    /// # Errors
    ///
    /// Those of the font of a Style.
    pub(super) fn push_run_font(&self, out: &mut String, run: &Font, cell: &Font) -> Result<()> {
        validate_font(run)?;
        self.font_key(&run.over(cell))?
            .push_xml(out, "rPr", "rFont");
        Ok(())
    }

    /// The font of a Style: a new font if needed, and its index.
    fn plan_font(&self, style: &Style) -> Result<(Option<FontKey>, u32)> {
        let key = self.font_key(&style.font)?;
        match self.font_ids.get(&key) {
            Some(&id) => Ok((None, id)),
            None => Ok((Some(key), next_id(self.fonts.len())?)),
        }
    }

    /// Writes `xl/styles.xml` to the open entry of `zip`, in the order of
    /// [ECMA-376-1] §18.8.39 `CT_Stylesheet`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if writing the archive fails.
    pub(super) fn write_to<W: Write>(&self, zip: &mut ZipArchive<W>) -> Result<()> {
        let mut out = Chunks {
            zip,
            buf: String::with_capacity(CHUNK),
        };
        let _ = write!(out.buf, "{DECLARATION}<styleSheet xmlns=\"{MAIN_NS}\">");
        let formats = self.formats.formats();
        if !formats.is_empty() {
            let _ = write!(out.buf, "<numFmts count=\"{}\">", formats.len());
            for (id, format) in formats {
                let _ = write!(out.buf, "<numFmt numFmtId=\"{id}\" formatCode=\"");
                push_attribute(&mut out.buf, format);
                out.buf.push_str("\"/>");
                out.flush_if_full()?;
            }
            out.buf.push_str("</numFmts>");
        }
        let _ = write!(out.buf, "<fonts count=\"{}\">", self.fonts.len());
        for font in &self.fonts {
            font.push_xml(&mut out.buf, "font", "name");
            out.flush_if_full()?;
        }
        let _ = write!(
            out.buf,
            "</fonts><fills count=\"{}\"><fill><patternFill patternType=\"none\"/></fill>\
             <fill><patternFill patternType=\"gray125\"/></fill>",
            2 + self.fills.len()
        );
        for &color in &self.fills {
            out.buf
                .push_str("<fill><patternFill patternType=\"solid\">");
            push_color(&mut out.buf, "fgColor", color);
            out.buf.push_str("</patternFill></fill>");
            out.flush_if_full()?;
        }
        let _ = write!(
            out.buf,
            "</fills><borders count=\"{}\">",
            1 + self.borders.len()
        );
        push_borders(&mut out.buf, &Borders::default());
        for borders in &self.borders {
            push_borders(&mut out.buf, borders);
            out.flush_if_full()?;
        }
        let _ = write!(
            out.buf,
            "</borders><cellStyleXfs count=\"1\">\
             <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
             <cellXfs count=\"{}\">",
            self.xfs.cell_formats().len()
        );
        for xf in self.xfs.cell_formats() {
            xf.push_xml(&mut out.buf);
            out.flush_if_full()?;
        }
        out.buf.push_str(
            "</cellXfs><cellStyles count=\"1\">\
             <cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>",
        );
        out.flush()
    }
}

/// A buffer of XML that goes to the archive in chunks.
struct Chunks<'z, W: Write> {
    zip: &'z mut ZipArchive<W>,
    buf: String,
}

impl<W: Write> Chunks<'_, W> {
    fn flush_if_full(&mut self) -> Result<()> {
        if self.buf.len() >= CHUNK {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        self.zip.write(self.buf.as_bytes())?;
        self.buf.clear();
        Ok(())
    }
}

/// The index of the next entry of a table; the limits keep it far below
/// `u32::MAX`.
fn next_id(len: usize) -> Result<u32> {
    fit(len, "the index of a style entry")
}

/// A colour element such as `<color rgb="FFRRGGBB"/>`, opaque (spec §9.1).
fn push_color(out: &mut String, element: &str, color: Color) {
    let _ = write!(
        out,
        "<{element} rgb=\"FF{:02X}{:02X}{:02X}\"/>",
        color.r(),
        color.g(),
        color.b()
    );
}

/// [ECMA-376-1] §18.8.4 border: the four sides and the diagonal, whose
/// lines are attributes of the border.
fn push_borders(out: &mut String, borders: &Borders) {
    out.push_str("<border");
    if let Some(Diagonal { direction, .. }) = borders.diagonal {
        for (there, name) in [
            (direction.has_up(), "diagonalUp"),
            (direction.has_down(), "diagonalDown"),
        ] {
            if there {
                let _ = write!(out, " {name}=\"1\"");
            }
        }
    }
    out.push('>');
    for (element, side) in [
        ("left", borders.left),
        ("right", borders.right),
        ("top", borders.top),
        ("bottom", borders.bottom),
        ("diagonal", borders.diagonal.map(|diagonal| diagonal.border)),
    ] {
        match side {
            None => {
                let _ = write!(out, "<{element}/>");
            }
            Some(Border { style, color }) => {
                let _ = write!(
                    out,
                    "<{element} style=\"{}\"",
                    name_of(&BORDER_STYLES, style)
                );
                match color {
                    None => out.push_str("/>"),
                    Some(color) => {
                        out.push('>');
                        push_color(out, "color", color);
                        let _ = write!(out, "</{element}>");
                    }
                }
            }
        }
    }
    out.push_str("</border>");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BorderStyle, DiagonalDirection, StyleId};

    fn add(styles: &mut Styles, style: &Style) -> Result<u32> {
        let plan = styles.plan(style)?;
        styles.add(plan, &mut crate::memory::budget())?;
        Ok(styles.xfs.styles().last().map_or(0, |s| s.0))
    }

    fn xml(styles: &Styles) -> String {
        let mut zip = ZipArchive::new(Vec::new());
        zip.start_entry("s.xml").unwrap();
        styles.write_to(&mut zip).unwrap();
        let bytes = zip.finish().unwrap();
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut archive.by_index(0).unwrap(), &mut text).unwrap();
        text
    }

    fn bold() -> Style {
        let mut style = Style::default();
        style.font.bold = Some(true);
        style
    }

    // [ECMA-376-1] §18.8.39 styleSheet: the fixed entries of spec §9.1.
    #[test]
    fn default_tables_follow_the_spec() {
        let xml = xml(&Styles::new());
        assert!(
            xml.ends_with(
                "<fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts>\
                 <fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill>\
                 <fill><patternFill patternType=\"gray125\"/></fill></fills>\
                 <borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border>\
                 </borders><cellStyleXfs count=\"1\">\
                 <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
                 <cellXfs count=\"1\">\
                 <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>\
                 </cellXfs><cellStyles count=\"1\">\
                 <cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>"
            ),
            "{xml}"
        );
        assert!(!xml.contains("numFmts"));
    }

    // [ECMA-376-1] §18.8.22 font, §18.8.20 fill, §18.8.4 border, §18.8.1
    // alignment, §18.8.33 protection, §18.8.30 numFmt (spec §9.1).
    #[test]
    fn every_attribute_reaches_its_table() {
        let mut styles = Styles::new();
        let mut style = Style::default();
        style.font.name = Some("Arial & Co".into());
        style.font.size = Some(10.3);
        style.font.italic = Some(true);
        style.font.underline = Some(Underline::Double);
        style.font.strikethrough = Some(true);
        style.font.color = Some(Color::rgb(0xC0, 0, 0x0A));
        style.font.script = Some(Script::Subscript);
        style.fill = Some(Color::rgb(0xFF, 0xC0, 0));
        style.borders.left = Some(Border::new(BorderStyle::Thin, Some(Color::rgb(0, 0, 0xFF))));
        style.borders.bottom = Some(Border::new(BorderStyle::MediumDashDotDot, None));
        style.h_align = Some(HAlign::CenterContinuous);
        style.v_align = Some(VAlign::Top);
        style.wrap_text = Some(true);
        style.shrink_to_fit = Some(true);
        style.rotation = Some(-45);
        let hair = Border::new(BorderStyle::Hair, Some(Color::rgb(0, 0xFF, 0)));
        style.borders.diagonal = Some(Diagonal::new(DiagonalDirection::Both, hair));
        style.indent = Some(250);
        style.locked = Some(false);
        style.hidden = Some(true);
        style.number_format = Some("0.0\"€\"".into());
        assert_eq!(add(&mut styles, &style).unwrap(), 1);
        let xml = xml(&styles);
        for part in [
            "<numFmts count=\"1\"><numFmt numFmtId=\"164\" formatCode=\"0.0&quot;€&quot;\"/></numFmts>",
            "<font><i/><strike/><u val=\"double\"/><vertAlign val=\"subscript\"/><sz val=\"10.3\"/>\
             <color rgb=\"FFC0000A\"/><name val=\"Arial &amp; Co\"/></font>",
            "<fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFFFC000\"/></patternFill></fill>",
            "<border diagonalUp=\"1\" diagonalDown=\"1\">\
             <left style=\"thin\"><color rgb=\"FF0000FF\"/></left><right/><top/>\
             <bottom style=\"mediumDashDotDot\"/>\
             <diagonal style=\"hair\"><color rgb=\"FF00FF00\"/></diagonal></border>",
            "<xf numFmtId=\"164\" fontId=\"1\" fillId=\"2\" borderId=\"1\" xfId=\"0\" \
             applyNumberFormat=\"1\" applyFont=\"1\" applyFill=\"1\" applyBorder=\"1\" \
             applyAlignment=\"1\" applyProtection=\"1\"><alignment horizontal=\"centerContinuous\" \
             vertical=\"top\" textRotation=\"135\" wrapText=\"1\" indent=\"250\" shrinkToFit=\"1\"/>\
             <protection locked=\"0\" hidden=\"1\"/></xf>",
        ] {
            assert!(xml.contains(part), "{part}\n{xml}");
        }
    }

    // [ECMA-376-1] §18.8.10 cellXfs: equal fonts and cell formats share an
    // index (spec §9.1).
    #[test]
    fn equal_parts_are_shared_and_defaults_dropped() {
        let mut styles = Styles::new();
        assert_eq!(add(&mut styles, &bold()).unwrap(), 1);
        let mut same = bold();
        same.v_align = Some(VAlign::Bottom);
        same.h_align = Some(HAlign::General);
        same.locked = Some(true);
        same.font.size = Some(11.0);
        assert_eq!(add(&mut styles, &same).unwrap(), 1);
        let mut calibri = Style::default();
        calibri.font.name = Some("Calibri".into());
        assert_eq!(add(&mut styles, &calibri).unwrap(), 0);
        assert_eq!(styles.fonts.len(), 2);
    }

    // [ECMA-376-1] §18.8.1 `textRotation` (spec §9.1).
    #[test]
    fn vertical_text_and_rotations() {
        let rotated = |rotation, vertical| {
            text_rotation(&Style {
                rotation,
                vertical_text: vertical,
                ..Style::default()
            })
        };
        assert_eq!(rotated(Some(45), None), 45);
        assert_eq!(rotated(Some(90), None), 90);
        assert_eq!(rotated(Some(-90), None), 180);
        assert_eq!(rotated(None, Some(true)), 255);
        assert_eq!(rotated(Some(0), Some(false)), 0);
    }

    // [MS-OI29500] 2.1.711 (Part 1 §18.8.29): 31 characters of font name;
    // 1 to 409 points (spec §9.1).
    #[test]
    fn font_limits() {
        let mut styles = Styles::new();
        let with_font = |name: &str, size: f64| {
            let mut style = Style::default();
            style.font.name = Some(name.into());
            style.font.size = Some(size);
            style
        };
        let kind = |styles: &Styles, style: &Style| styles.plan(style).unwrap_err().kind();
        assert_eq!(kind(&styles, &with_font("", 11.0)), ErrorKind::InvalidValue);
        assert_eq!(
            kind(&styles, &with_font("a\0b", 11.0)),
            ErrorKind::InvalidValue
        );
        assert_eq!(
            kind(&styles, &with_font(&"x".repeat(32), 11.0)),
            ErrorKind::LimitExceeded
        );
        assert_eq!(
            kind(&styles, &with_font("Arial", 0.5)),
            ErrorKind::LimitExceeded
        );
        assert_eq!(
            kind(&styles, &with_font("Arial", 409.5)),
            ErrorKind::LimitExceeded
        );
        add(&mut styles, &with_font(&"x".repeat(31), 1.0)).unwrap();
        add(&mut styles, &with_font("Arial", 409.0)).unwrap();
    }

    // Spec §9.0: styles.xml must stay well-formed XML.
    #[test]
    fn characters_outside_xml_are_invalid() {
        let styles = Styles::new();
        for name in ["Arial\u{1}", "a\u{FFFF}"] {
            let mut style = Style::default();
            style.font.name = Some(name.into());
            assert_eq!(
                styles.plan(&style).unwrap_err().kind(),
                ErrorKind::InvalidValue,
                "{name:?}"
            );
        }
        for format in ["\"\u{1}\"0", "0\\\u{FFFE}"] {
            let style = Style {
                number_format: Some(format.into()),
                ..Style::default()
            };
            assert_eq!(
                styles.plan(&style).unwrap_err().kind(),
                ErrorKind::InvalidValue,
                "{format:?}"
            );
        }
    }

    // [MS-OI29500] 2.1.713 (Part 1 §18.8.31).
    #[test]
    fn custom_formats_up_to_206() {
        let mut styles = Styles::new();
        let with_format = |format: String| Style {
            number_format: Some(format),
            ..Style::default()
        };
        for i in 0..206 {
            add(&mut styles, &with_format(format!("\"{i}\"0"))).unwrap();
        }
        assert_eq!(styles.formats.formats().len(), 206);
        let error = styles.plan(&with_format("\"extra\"0".into())).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        // A built-in format does not count.
        add(&mut styles, &with_format("0.00%".into())).unwrap();
        assert_eq!(
            styles.xfs.cell_formats().last().map(|xf| xf.format),
            Some(10)
        );
    }

    // [MS-OI29500] 2.1.700 (Part 1 §18.8.10).
    #[test]
    fn cell_formats_up_to_65430() {
        let mut styles = Styles::new();
        while styles.xfs.has_room_for(1) {
            let n = styles.xfs.cell_formats().len();
            let data = Xf {
                font: next_id(n).unwrap(),
                ..Xf::default()
            };
            let xf = styles.xfs.index_of(data).unwrap();
            styles.xfs.add_style(data, xf, false);
        }
        assert_eq!(styles.xfs.cell_formats().len(), 65_430);
        // A new fill needs a new cell format; an existing format does not.
        let filled = Style {
            fill: Some(Color::rgb(1, 2, 3)),
            ..Style::default()
        };
        assert_eq!(
            styles.plan(&filled).unwrap_err().kind(),
            ErrorKind::LimitExceeded
        );
        styles.plan(&Style::default()).unwrap();
    }

    // [ECMA-376-1] §18.8.10 cellXfs: a date Value without a date format gets
    // one derived cell format, counted in the Memory Budget (spec §9.1).
    #[test]
    fn date_formats_are_derived_once() {
        let mut styles = Styles::new();
        let XfLookup::New(data) = styles.xfs.cell_format(StyleId::DEFAULT, Some(14)) else {
            panic!("expected a new cell format");
        };
        let mut budget = crate::memory::budget();
        let used = budget.used();
        assert_eq!(
            styles
                .xfs
                .add_date_cell_format(StyleId::DEFAULT, 14, data, &mut budget)
                .unwrap(),
            1
        );
        assert!(budget.used() > used);
        assert!(matches!(
            styles.xfs.cell_format(StyleId::DEFAULT, Some(14)),
            XfLookup::Found(1)
        ));
        assert!(matches!(
            styles.xfs.cell_format(StyleId::DEFAULT, None),
            XfLookup::Found(0)
        ));
        let percent = Style {
            number_format: Some("0%".into()),
            ..Style::default()
        };
        let xf = add(&mut styles, &percent).unwrap();
        assert!(
            matches!(styles.xfs.cell_format(StyleId::from_test(1), Some(14)), XfLookup::Found(found) if found == xf)
        );
        assert!(matches!(
            styles.xfs.cell_format(StyleId::from_test(9), None),
            XfLookup::Unknown
        ));
    }
}
