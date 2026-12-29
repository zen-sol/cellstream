//! The Styles of an xls being written: Font, Format, XF, `XFCRC`, `XFExt`,
//! Style and Palette records of the Globals Substream ([MS-XLS] 2.4.122,
//! 2.4.126, 2.4.353, 2.4.354, 2.4.355, 2.4.269, 2.4.188).
//!
//! Every limit is checked when a Style is registered, before anything
//! changes (spec §9.2). The cell XF of a Date, `DateTime` or Duration written
//! with a Style that has no Number Format is derived lazily, with the
//! built-in format 14, 22 or 46 (spec §5.1).

use std::collections::HashMap;

use super::record::{Record, kind, short_xl_unicode_string, xl_unicode_string};
use super::stylesheet::{
    ALC_V, BOLD, BORDER_STYLES, DEFAULT_XF, DG_BOTTOM, DG_DIAG, DG_LEFT, DG_RIGHT, DG_TOP,
    DIAGONAL_DOWN, DIAGONAL_UP, ENTRY_ESTIMATE, FIRST_PALETTE_ICV, FLS, GRBIT_DIAG, H_ALIGNS,
    HAS_XF_EXT, HIDDEN, ICV_BACK, ICV_BACKGROUND, ICV_BOTTOM, ICV_DIAG, ICV_FONT_AUTO, ICV_FORE,
    ICV_FOREGROUND, ICV_LEFT, ICV_RIGHT, ICV_TOP, ITALIC, LOCKED, MAX_XF_INDENT, NO_FONT,
    NORMAL_WEIGHT, SHRINK_TO_FIT, SSS_SUBSCRIPT, SSS_SUPERSCRIPT, STRIKE_OUT, ULS_DOUBLE,
    ULS_DOUBLE_ACCOUNTING, ULS_SINGLE, ULS_SINGLE_ACCOUNTING, V_ALIGNS, WRAP, XF_SIZE, encode,
};
use super::xf_ext::{Exact, Properties, xf_crc_record, xf_ext_record};
use crate::color::DEFAULT_PALETTE;
use crate::columns::DigitWidth;
use crate::error::fit;
use crate::memory::MemoryBudget;
use crate::style::cell_formats::{self, CellFormat, CellFormatTable, CustomFormats};
use crate::style::{MAX_FONT_NAME, validate_font};
use crate::{
    Color, Diagonal, Error, ErrorKind, Font, Format, HAlign, Result, Script, Style, Underline,
    VAlign,
};

/// [MS-XLS] 2.5.129: Font records, the four default ones included.
pub(super) const MAX_FONTS: usize = 510;
/// [MS-XLS] 2.1.7.20.3 `8*218Format`: the 8 fixed records leave 210.
pub(super) const MAX_CUSTOM_FORMATS: usize = 210;
/// [MS-XLS] 2.4.353 XFCRC: 4,050 XF records, 16 of them fixed.
pub(super) const MAX_CELL_XFS: usize = 4_034;
/// [MS-XLS] 2.4.122 Font.dyHeight: 20 to 8191 twips.
const FONT_HEIGHT: std::ops::RangeInclusive<u16> = 20..=8191;

/// The Normal font of a Workbook whose options say nothing (spec §5.4: Arial
/// 10).
const DEFAULT_FONT: &str = "Arial";
const DEFAULT_HEIGHT: u16 = 200;

/// [MS-XLS] 2.4.269 Style: `fBuiltIn`, with `ixfe` 0.
const BUILT_IN_STYLE: u16 = 0x8000;
/// [MS-XLS] 2.5.20 `CellXF`: `fAtrNum` to `fAtrProt`, an XF that keeps its
/// own values.
const OWN_ATTRIBUTES: u8 = 0xFC;

/// The 8 Format records the Globals Substream needs at least ([MS-XLS]
/// 2.1.7.20.3), on the locale-dependent identifiers 5–8 and 41–44, written
/// without a currency symbol (spec §9.2).
const FIXED_FORMATS: [(u16, &str); 8] = [
    (5, "#,##0_);\\(#,##0\\)"),
    (6, "#,##0_);[Red]\\(#,##0\\)"),
    (7, "#,##0.00_);\\(#,##0.00\\)"),
    (8, "#,##0.00_);[Red]\\(#,##0.00\\)"),
    (41, "_(* #,##0_);_(* \\(#,##0\\);_(* \"-\"_);_(@_)"),
    (42, "_(* #,##0_);_(* \\(#,##0\\);_(* \"-\"_);_(@_)"),
    (43, "_(* #,##0.00_);_(* \\(#,##0.00\\);_(* \"-\"??_);_(@_)"),
    (44, "_(* #,##0.00_);_(* \\(#,##0.00\\);_(* \"-\"??_);_(@_)"),
];

/// The data of a cell XF record.
pub(super) type XfData = [u8; XF_SIZE];

/// A cell XF: its record and what only its `XFExt` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct CellXf {
    data: XfData,
    exact: Exact,
}

/// A font as the Font record stores it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FontKey {
    name: String,
    height: u16,
    bold: bool,
    italic: bool,
    underline: u8,
    strikethrough: bool,
    sss: u16,
    icv: u16,
}

impl FontKey {
    fn default_font() -> Self {
        Self {
            name: DEFAULT_FONT.into(),
            height: DEFAULT_HEIGHT,
            bold: false,
            italic: false,
            underline: 0,
            strikethrough: false,
            sss: 0,
            icv: ICV_FONT_AUTO,
        }
    }

    /// The four default Font records of [MS-XLS] 2.5.129, `self` being the
    /// Normal font: it, in bold, in italic and in both.
    fn default_fonts(&self) -> [Self; 4] {
        [(false, false), (true, false), (false, true), (true, true)].map(|(bold, italic)| Self {
            bold,
            italic,
            ..self.clone()
        })
    }

    /// [MS-XLS] 2.4.122 Font.
    fn record(&self) -> Result<Record> {
        let mut flags = 0_u16;
        if self.italic {
            flags |= u16::from(ITALIC);
        }
        if self.underline > 0 {
            // unused2 MUST be 1 when uls is greater than 0.
            flags |= 1 << 2;
        }
        if self.strikethrough {
            flags |= u16::from(STRIKE_OUT);
        }
        let swiss = self.name == DEFAULT_FONT;
        Ok(Record::new(kind::FONT)
            .u16(self.height)
            .u16(flags)
            .u16(self.icv)
            .u16(if self.bold { BOLD } else { NORMAL_WEIGHT })
            .u16(self.sss)
            .u8(self.underline)
            .u8(if swiss { 2 } else { 0 }) // bFamily
            .u8(0) // bCharSet: ANSI
            .u8(0)
            .bytes(&short_xl_unicode_string(&self.name)?))
    }
}

/// What registering a Style adds, computed before anything changes.
struct Plan {
    font: Option<FontKey>,
    font_index: u16,
    format: Option<String>,
    format_id: u16,
    new_colors: Vec<Color>,
    xf: CellXf,
    explicit_format: bool,
}

/// What [`CellFormatTable::cell_format`] found.
pub(crate) type XfLookup = cell_formats::CellFormatLookup<CellXf, u16>;

/// The Style tables of one Workbook being written.
pub(crate) struct Styles {
    /// The Normal font (spec §5.4), the first of the four default ones.
    normal: FontKey,
    /// Fonts after the four default ones.
    fonts: Vec<FontKey>,
    font_ids: HashMap<FontKey, u16>,
    formats: CustomFormats,
    palette: Vec<Color>,
    /// Cell XFs from the fixed XF 15.
    pub(crate) xfs: CellFormatTable<CellXf, u16>,
}

impl Styles {
    /// The tables with only the default Style, as [`StyleId`] 0 on XF 15.
    pub(crate) fn new() -> Self {
        let normal = FontKey::default_font();
        Self {
            fonts: Vec::new(),
            font_ids: normal.default_fonts().into_iter().zip(0..).collect(),
            normal,
            formats: CustomFormats::new(MAX_CUSTOM_FORMATS, Format::Xls),
            palette: Vec::new(),
            // XF 15 counts too.
            xfs: CellFormatTable::new(
                CellXf {
                    data: default_cell_xf(),
                    exact: Exact::default(),
                },
                DEFAULT_XF,
                MAX_CELL_XFS + 1,
                ENTRY_ESTIMATE,
            ),
        }
    }

    /// The tables, still with only the default Style, with `font` as the
    /// Normal font.
    ///
    /// # Errors
    ///
    /// Those of the font of a Style.
    pub(crate) fn with_normal(mut self, font: &Font) -> Result<Self> {
        self.normal = self.font_key(font, None)?;
        self.font_ids = self.normal.default_fonts().into_iter().zip(0..).collect();
        Ok(self)
    }

    /// The digits of the Normal font, for the column widths.
    pub(crate) fn digit(&self) -> DigitWidth {
        let size = f64::from(self.normal.height) / 20.0;
        DigitWidth::of(Some(&self.normal.name), Some(size))
    }

    /// Checks that `style`, a new Style, fits the limits of xls.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] or [`ErrorKind::InvalidValue`] naming the
    /// limit or the attribute.
    pub(crate) fn check(&self, style: &Style) -> Result<()> {
        self.plan(style).map(drop)
    }

    /// Adds `style`, already checked, as the next [`StyleId`].
    pub(crate) fn add(&mut self, style: &Style, budget: &mut MemoryBudget) -> Result<()> {
        let plan = self.plan(style)?;
        let xf = self.xfs.index_of(plan.xf)?;
        budget.reserve(ENTRY_ESTIMATE * 3)?;
        if let Some(font) = plan.font {
            self.font_ids.insert(font.clone(), plan.font_index);
            self.fonts.push(font);
        }
        if let Some(format) = plan.format {
            self.formats.add(plan.format_id, format);
        }
        self.palette.extend(plan.new_colors);
        self.xfs.add_style(plan.xf, xf, plan.explicit_format);
        Ok(())
    }

    /// The `FontIndex` of a run of a Rich Text with the Font `font`, what it
    /// does not say taken from the Normal font, adding its Font record if it
    /// is new. A run has no `XFExt`: past the palette its colour is only the
    /// nearest one (spec §9.2).
    ///
    /// # Errors
    ///
    /// Those of the Font of a Style; then nothing is added.
    pub(crate) fn run_font(&mut self, font: &Font, budget: &mut MemoryBudget) -> Result<u16> {
        validate_font(font)?;
        let mut colors = Colors {
            styles: self,
            new: Vec::new(),
        };
        let icv = font.color.map(|color| colors.icv(color).0);
        let new_colors = colors.new;
        let (font, index) = self.plan_font(font, icv)?;
        if let Some(font) = font {
            budget.reserve(ENTRY_ESTIMATE)?;
            self.font_ids.insert(font.clone(), index);
            self.fonts.push(font);
        }
        self.palette.extend(new_colors);
        Ok(index)
    }

    /// The palette of a Workbook that Editing changes: full, so that no
    /// colour takes a new slot (spec §9.6, 12.0c, D24).
    pub(super) fn set_palette(&mut self, palette: &[Color]) {
        self.palette = palette.to_vec();
    }

    /// The Font record of a run of a Rich Text with the Font `font`, for a
    /// Workbook that Editing changes, with its colour from the palette.
    ///
    /// # Errors
    ///
    /// Those of the Font of a Style.
    pub(super) fn run_record(&self, font: &Font) -> Result<Record> {
        validate_font(font)?;
        let mut colors = Colors {
            styles: self,
            new: Vec::new(),
        };
        let icv = font.color.map(|color| colors.icv(color).0);
        self.font_key(font, icv)?.record()
    }

    /// The data of the XF of `style` and the properties of its `XFExt`, for a
    /// Workbook that Editing changes, with the colours from its palette; the
    /// font and the Number Format in it are not those of the Workbook.
    ///
    /// # Errors
    ///
    /// Those of a new Style.
    pub(super) fn xf_parts(&self, style: &Style) -> Result<(XfData, Properties)> {
        let CellXf { data, exact } = self.plan(style)?.xf;
        Ok((data, exact.properties()))
    }

    /// Checks that a run can have the Font `font`.
    ///
    /// # Errors
    ///
    /// Those of the Font of a Style.
    pub(super) fn check_font(font: &Font) -> Result<()> {
        validate_font(font)?;
        Self::new().font_key(font, None).map(drop)
    }

    /// The Font records and the colours so far, for
    /// [`truncate_fonts`](Self::truncate_fonts).
    pub(crate) fn fonts_mark(&self) -> (usize, usize) {
        (self.fonts.len(), self.palette.len())
    }

    /// Forgets what [`run_font`](Self::run_font) added after `mark` and gives
    /// it back to the Memory Budget: a refused row has no effect (spec §8.2).
    pub(crate) fn truncate_fonts(
        &mut self,
        (fonts, colors): (usize, usize),
        budget: &mut MemoryBudget,
    ) {
        for font in self.fonts.drain(fonts..) {
            self.font_ids.remove(&font);
            budget.release(ENTRY_ESTIMATE);
        }
        self.palette.truncate(colors);
    }

    fn plan(&self, style: &Style) -> Result<Plan> {
        // Palette slots in order: font colour, fill, borders (spec §5.3).
        let mut colors = Colors {
            styles: self,
            new: Vec::new(),
        };
        let (font_icv, font_exact) = style.font.color.map(|c| colors.icv(c)).unzip();
        let (font, font_index) = self.plan_font(&style.font, font_icv)?;
        // Spec §5.3.1, §9.2, [MS-XLS] 2.4.126 Format.
        let (format, format_id) = self.formats.plan(style.number_format.as_deref())?;
        let (fill, fill_exact) = style.fill.map(|c| colors.icv(c)).unzip();
        let mut sides = [Side::default(); 5];
        let borders = [
            style.borders.top,
            style.borders.right,
            style.borders.bottom,
            style.borders.left,
            style.borders.diagonal.map(|diagonal| diagonal.border),
        ];
        for (side, border) in sides.iter_mut().zip(borders) {
            if let Some(border) = border {
                let (icv, exact) = match border.color {
                    Some(color) => colors.icv(color),
                    None => (ICV_FOREGROUND, None),
                };
                *side = Side {
                    style: encode(&BORDER_STYLES, 1, border.style),
                    icv,
                    exact,
                };
            }
        }
        let [top, right, bottom, left, diagonal] = sides.map(|side| side.exact);
        let exact = Exact {
            fill: fill_exact.flatten(),
            top,
            bottom,
            left,
            right,
            diagonal,
            font: font_exact.flatten(),
            indent: style.indent.filter(|&indent| indent > MAX_XF_INDENT),
        };
        let mut data = cell_xf(style, font_index, format_id, fill, sides);
        if exact != Exact::default() {
            data[17] |= HAS_XF_EXT;
        }
        let xf = CellXf { data, exact };
        if !self.xfs.contains(&xf) && !self.xfs.has_room_for(1) {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("more than {MAX_CELL_XFS} cell formats (XF) in xls"),
            ));
        }
        Ok(Plan {
            font,
            font_index,
            format,
            format_id,
            new_colors: colors.new,
            xf,
            explicit_format: style.number_format.is_some(),
        })
    }

    /// The font of a Style, with the icv of its colour, what it does not say
    /// taken from the Normal font.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for a name that is empty or has a null
    /// character; [`ErrorKind::LimitExceeded`] for a name or a size beyond
    /// the limits of xls.
    fn font_key(&self, font: &Font, icv: Option<u8>) -> Result<FontKey> {
        let name = font.name.as_ref().unwrap_or(&self.normal.name).clone();
        let units = name.encode_utf16().count();
        if units == 0 || name.contains('\0') {
            return Err(Error::new(
                ErrorKind::InvalidValue,
                format!("font name {name:?} is empty or has a null character"),
            ));
        }
        if units > MAX_FONT_NAME {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("font name {name:?} is longer than the {MAX_FONT_NAME} characters of xls"),
            ));
        }
        let height = match font.size {
            None => self.normal.height,
            Some(size) => twips(size).ok_or_else(|| {
                Error::new(
                    ErrorKind::LimitExceeded,
                    format!("font size {size} is outside the 1 to 409.55 points of xls"),
                )
            })?,
        };
        Ok(FontKey {
            name,
            height,
            bold: font.bold == Some(true),
            italic: font.italic == Some(true),
            underline: match font.underline {
                Some(Underline::Single) => ULS_SINGLE,
                Some(Underline::Double) => ULS_DOUBLE,
                Some(Underline::SingleAccounting) => ULS_SINGLE_ACCOUNTING,
                Some(Underline::DoubleAccounting) => ULS_DOUBLE_ACCOUNTING,
                Some(Underline::None) | None => 0,
            },
            strikethrough: font.strikethrough == Some(true),
            sss: match font.script {
                Some(Script::Superscript) => SSS_SUPERSCRIPT,
                Some(Script::Subscript) => SSS_SUBSCRIPT,
                Some(Script::Baseline) | None => 0,
            },
            icv: icv.map_or(ICV_FONT_AUTO, u16::from),
        })
    }

    /// The font of a Style: a new Font record if needed, and its index
    /// ([MS-XLS] 2.4.122, 2.5.129).
    fn plan_font(&self, font: &Font, icv: Option<u8>) -> Result<(Option<FontKey>, u16)> {
        let key = self.font_key(font, icv)?;
        if let Some(&index) = self.font_ids.get(&key) {
            return Ok((None, index));
        }
        if usize::from(NO_FONT) + self.fonts.len() + 1 > MAX_FONTS {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("more than {MAX_FONTS} fonts in xls"),
            ));
        }
        // [MS-XLS] 2.5.129: the fifth Font record is ifnt 5.
        let index: u16 = fit(usize::from(NO_FONT) + 1 + self.fonts.len(), "ifnt")?;
        Ok((Some(key), index))
    }

    /// The Font, Format, XF, `XFCRC`, `XFExt`, Style and Palette records, in
    /// the order of the FORMATTING rule of [MS-XLS] 2.1.7.20.3.
    pub(crate) fn records(&self) -> Result<Vec<Record>> {
        let mut records = Vec::new();
        for font in self.normal.default_fonts() {
            records.push(font.record()?);
        }
        for font in &self.fonts {
            records.push(font.record()?);
        }
        let fixed = FIXED_FORMATS.iter().map(|&(id, f)| (id, f));
        let custom = self
            .formats
            .formats()
            .iter()
            .map(|(id, f)| (*id, f.as_str()));
        for (id, format) in fixed.chain(custom) {
            records.push(
                Record::new(kind::FORMAT)
                    .u16(id)
                    .bytes(&xl_unicode_string(format)?),
            );
        }
        // [MS-XLS] 2.5.282 XFIndex: 15 cell style XFs, then the default cell XF.
        for _ in 0..DEFAULT_XF {
            records.push(Record::new(kind::XF).bytes(&style_xf()));
        }
        let cell_xfs = self.xfs.cell_formats();
        records.extend(
            cell_xfs
                .iter()
                .map(|xf| Record::new(kind::XF).bytes(&xf.data)),
        );
        if cell_xfs.iter().any(|xf| xf.exact != Exact::default()) {
            let xfs = records.iter().filter(|record| record.kind == kind::XF);
            records.push(xf_crc_record(xfs.map(|record| record.data.as_slice())));
            // The XFS rule wants at least 16 XFExt: the 16 fixed XFs have
            // one without properties.
            for ixfe in 0..DEFAULT_XF {
                records.push(xf_ext_record(ixfe, &Properties::new())?);
            }
            for (ixfe, xf) in (DEFAULT_XF..).zip(cell_xfs) {
                if ixfe == DEFAULT_XF || xf.exact != Exact::default() {
                    records.push(xf_ext_record(ixfe, &xf.exact.properties())?);
                }
            }
        }
        // [MS-XLS] 2.4.269: the built-in Normal style on XF 0.
        records.push(Record::new(kind::STYLE).u16(BUILT_IN_STYLE).u8(0).u8(0xFF));
        if !self.palette.is_empty() {
            let mut palette = Record::new(kind::PALETTE).u16(fit(DEFAULT_PALETTE.len(), "ccv")?);
            for (slot, default) in DEFAULT_PALETTE.iter().enumerate() {
                let (r, g, b) = self
                    .palette
                    .get(slot)
                    .map_or(*default, |c| (c.r(), c.g(), c.b()));
                palette = palette.u8(r).u8(g).u8(b).u8(0);
            }
            records.push(palette);
        }
        Ok(records)
    }
}

/// The palette colours a Style uses, the new ones in order.
struct Colors<'s> {
    styles: &'s Styles,
    new: Vec<Color>,
}

impl Colors<'_> {
    /// The icv of `color`: its slot, a new slot while there is room, then
    /// that of the nearest colour, with `color` itself for the `XFExt` (spec
    /// §5.3).
    fn icv(&mut self, color: Color) -> (u8, Option<Color>) {
        let used = self.styles.palette.len() + self.new.len();
        let mut palette = self.styles.palette.iter().chain(&self.new);
        if let Some(slot) = palette.position(|c| *c == color) {
            return (slot_icv(slot), None);
        }
        if used < DEFAULT_PALETTE.len() {
            self.new.push(color);
            return (slot_icv(used), None);
        }
        let slot = nearest(self.styles.palette.iter().chain(&self.new), color);
        (slot_icv(slot), Some(color))
    }
}

/// A font size in twips, a twentieth of a point, if xls can store it
/// ([MS-XLS] 2.4.122 Font.dyHeight: 20 to 8191).
fn twips(size: f64) -> Option<u16> {
    let twips = (size * 20.0).round();
    if !(f64::from(*FONT_HEIGHT.start())..=f64::from(*FONT_HEIGHT.end())).contains(&twips) {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked to be within 20..=8191 just above"
    )]
    let twips = twips as u16;
    Some(twips)
}

/// A side of the border of an XF: its [MS-XLS] 2.5.15 `BorderStyle`, the icv
/// of its colour and the colour itself if the palette does not have it.
#[derive(Debug, Clone, Copy, Default)]
struct Side {
    style: u8,
    icv: u8,
    exact: Option<Color>,
}

impl Side {
    /// The icv the XF stores: 0 without a border.
    fn stored_icv(self) -> u8 {
        if self.style == 0 { 0 } else { self.icv }
    }
}

/// The data of the cell XF of a Style ([MS-XLS] 2.4.353 XF, 2.5.20
/// `CellXF`); the sides are top, right, bottom, left, diagonal.
fn cell_xf(style: &Style, font: u16, format: u16, fill: Option<u8>, sides: [Side; 5]) -> XfData {
    let [top, right, bottom, left, diagonal] = sides;
    let mut xf = default_cell_xf();
    xf[0..2].copy_from_slice(&font.to_le_bytes());
    xf[2..4].copy_from_slice(&format.to_le_bytes());
    // fLocked (default true), fHidden; fStyle 0 and ixfParent 0 (Normal).
    let mut protection = 0_u16;
    if style.locked != Some(false) {
        protection |= u16::from(LOCKED);
    }
    if style.hidden == Some(true) {
        protection |= u16::from(HIDDEN);
    }
    xf[4..6].copy_from_slice(&protection.to_le_bytes());
    let alc = encode(&H_ALIGNS, 0, style.h_align.unwrap_or(HAlign::General));
    let alc_v = encode(&V_ALIGNS, 0, style.v_align.unwrap_or(VAlign::Bottom));
    let wrap = if style.wrap_text == Some(true) {
        WRAP
    } else {
        0
    };
    xf[6] = alc | wrap | (alc_v << ALC_V);
    xf[7] = trot(style);
    xf[8] = if style.shrink_to_fit == Some(true) {
        SHRINK_TO_FIT
    } else {
        0
    } | style.indent.unwrap_or(0).min(MAX_XF_INDENT);
    let mut directions = 0;
    if let Some(Diagonal { direction, .. }) = style.borders.diagonal {
        if direction.has_down() {
            directions |= DIAGONAL_DOWN;
        }
        if direction.has_up() {
            directions |= DIAGONAL_UP;
        }
    }
    let borders = u32::from(left.style) << DG_LEFT
        | u32::from(right.style) << DG_RIGHT
        | u32::from(top.style) << DG_TOP
        | u32::from(bottom.style) << DG_BOTTOM
        | u32::from(left.stored_icv()) << ICV_LEFT
        | u32::from(right.stored_icv()) << ICV_RIGHT
        | directions << GRBIT_DIAG;
    xf[10..14].copy_from_slice(&borders.to_le_bytes());
    let fls = u32::from(fill.is_some());
    let colors = u32::from(top.stored_icv()) << ICV_TOP
        | u32::from(bottom.stored_icv()) << ICV_BOTTOM
        | u32::from(diagonal.stored_icv()) << ICV_DIAG
        | u32::from(diagonal.style) << DG_DIAG
        | fls << FLS;
    xf[14..18].copy_from_slice(&colors.to_le_bytes());
    let pattern = u16::from(fill.unwrap_or(ICV_FOREGROUND)) << ICV_FORE
        | u16::from(ICV_BACKGROUND) << ICV_BACK;
    xf[18..20].copy_from_slice(&pattern.to_le_bytes());
    if xf != default_cell_xf() {
        xf[9] = OWN_ATTRIBUTES;
    }
    xf
}

fn slot_icv(slot: usize) -> u8 {
    u8::try_from(usize::from(FIRST_PALETTE_ICV) + slot).unwrap_or(0)
}

/// The slot of the colour of `palette` nearest to `color`, by Euclidean
/// distance in RGB; the lowest slot on a tie (spec §5.3).
fn nearest<'a>(palette: impl Iterator<Item = &'a Color>, color: Color) -> usize {
    let distance = |c: &Color| {
        let d = |a: u8, b: u8| (i32::from(a) - i32::from(b)).pow(2);
        d(c.r(), color.r()) + d(c.g(), color.g()) + d(c.b(), color.b())
    };
    palette
        .enumerate()
        .min_by_key(|(slot, c)| (distance(c), *slot))
        .map_or(0, |(slot, _)| slot)
}

/// [MS-XLS] 2.5.289 `XFPropTextRotation`: 0 to 90 counterclockwise, 91 to
/// 180 clockwise, 255 vertical.
pub(super) fn trot(style: &Style) -> u8 {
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

/// XF 15, the default cell format: font 0, General, locked, bottom aligned,
/// no border, no fill.
pub(super) fn default_cell_xf() -> XfData {
    let mut xf = [0_u8; 20];
    xf[4] = 1; // fLocked
    xf[6] = 2 << 4; // alcV bottom
    let pattern = u16::from(ICV_FOREGROUND) | u16::from(ICV_BACKGROUND) << 7;
    xf[18..20].copy_from_slice(&pattern.to_le_bytes());
    xf
}

/// The 15 cell style XFs of [MS-XLS] 2.5.282, all like Normal.
pub(super) fn style_xf() -> XfData {
    let mut xf = default_cell_xf();
    // fLocked, fStyle and ixfParent 0xFFF.
    xf[4..6].copy_from_slice(&0xFFF5_u16.to_le_bytes());
    xf
}

impl CellFormat for CellXf {
    fn with_format(mut self, format: u16) -> Self {
        self.data[9] = OWN_ATTRIBUTES;
        self.data[2..4].copy_from_slice(&format.to_le_bytes());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::budget;
    use crate::number_format::{self, DATE_FORMAT};
    use crate::{Border, BorderStyle, Borders, DiagonalDirection, StyleId};

    fn add(styles: &mut Styles, style: &Style) -> Result<u16> {
        styles.check(style)?;
        styles.add(style, &mut budget())?;
        Ok(styles.xfs.styles().last().unwrap().0)
    }

    /// The XF of the `index`-th Style.
    fn data(styles: &Styles, index: usize) -> XfData {
        styles.xfs.styles()[index].1.data
    }

    /// What only the `XFExt` of the `index`-th Style holds.
    fn exact(styles: &Styles, index: usize) -> Exact {
        styles.xfs.styles()[index].1.exact
    }

    fn colored(fill: Color) -> Style {
        Style {
            fill: Some(fill),
            ..Style::default()
        }
    }

    fn id(index: u32) -> StyleId {
        StyleId::from_test(index)
    }

    // [MS-XLS] 2.5.282 XFIndex: the default Style is XF 15.
    #[test]
    fn default_style_is_xf_15() {
        let mut styles = Styles::new();
        assert_eq!(add(&mut styles, &Style::default()).unwrap(), 15);
        let explicit_defaults = Style {
            font: Font {
                name: Some("Arial".into()),
                size: Some(10.0),
                ..Font::default()
            },
            ..Style::default()
        };
        // Same as the default once the defaults are filled in.
        assert_eq!(add(&mut styles, &explicit_defaults).unwrap(), 15);
    }

    // [MS-XLS] 2.5.129: the four default fonts are reused; the next one is 5.
    #[test]
    fn default_fonts_are_reused() {
        let mut styles = Styles::new();
        let mut bold = Style::default();
        bold.font.bold = Some(true);
        add(&mut styles, &bold).unwrap();
        assert_eq!(&data(&styles, 1)[0..2], &[1, 0]);
        assert_eq!(styles.fonts, []);
        let mut big = Style::default();
        big.font.size = Some(14.0);
        add(&mut styles, &big).unwrap();
        assert_eq!(&data(&styles, 2)[0..2], &[5, 0]);
    }

    // [MS-XLS] 2.4.122 Font: `dyHeight` 20 to 8191 twips, `fontName` up to
    // 31 characters.
    #[test]
    fn font_limits() {
        let styles = Styles::new();
        for (size, ok) in [(1.0, true), (409.55, true), (0.95, false), (409.6, false)] {
            let mut style = Style::default();
            style.font.size = Some(size);
            assert_eq!(styles.check(&style).is_ok(), ok, "{size}");
        }
        let mut style = Style::default();
        style.font.name = Some("x".repeat(32));
        assert_eq!(
            styles.check(&style).unwrap_err().kind(),
            ErrorKind::LimitExceeded
        );
        style.font.name = Some(String::new());
        assert_eq!(
            styles.check(&style).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
    }

    // Spec §5.3.1, [MS-XLS] 2.4.126 Format: built-in identifiers, then custom
    // ones from 164.
    #[test]
    fn number_formats() {
        let mut styles = Styles::new();
        let format = |f: &str| Style {
            number_format: Some(f.into()),
            ..Style::default()
        };
        add(&mut styles, &format("0.00%")).unwrap();
        assert_eq!(&data(&styles, 1)[2..4], &[10, 0]);
        // Locale-dependent built-ins stay custom (spec §9.2).
        add(&mut styles, &format("mm-dd-yy")).unwrap();
        assert_eq!(&data(&styles, 2)[2..4], &[164, 0]);
        add(&mut styles, &format("0.000")).unwrap();
        assert_eq!(&data(&styles, 3)[2..4], &[165, 0]);
        assert_eq!(
            styles.check(&format("")).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
        assert_eq!(
            styles.check(&format("[Purple]0")).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
        let long = format!("\"{}\"", "x".repeat(126));
        assert_eq!(
            styles.check(&format(&long)).unwrap_err().kind(),
            ErrorKind::LimitExceeded
        );
    }

    // [MS-XLS] 2.1.7.20.3 `8*218Format`: the 8 fixed records leave 210.
    #[test]
    fn custom_formats_up_to_210() {
        let mut styles = Styles::new();
        for i in 0..210 {
            let style = Style {
                number_format: Some(format!("\"{i}\"0")),
                ..Style::default()
            };
            add(&mut styles, &style).unwrap();
        }
        let style = Style {
            number_format: Some("#,##0.000".into()),
            ..Style::default()
        };
        assert_eq!(
            styles.check(&style).unwrap_err().kind(),
            ErrorKind::LimitExceeded
        );
    }

    // Spec §5.3: the first 56 colours are in the palette; then the XF has the
    // nearest and the `XFExt` the exact one.
    #[test]
    fn palette_then_nearest_with_the_exact_colour() {
        let mut styles = Styles::new();
        for i in 0..u8::try_from(DEFAULT_PALETTE.len()).unwrap() {
            add(&mut styles, &colored(Color::rgb(i * 4, 0, 0))).unwrap();
        }
        let full = DEFAULT_PALETTE.len();
        assert_eq!(styles.palette.len(), full);
        // The last Style takes the last slot.
        let last_icv = usize::from(FIRST_PALETTE_ICV) + full - 1;
        assert_eq!(usize::from(data(&styles, full)[18] & 0x7F), last_icv);
        add(&mut styles, &colored(Color::rgb(9, 0, 0))).unwrap();
        // Nearest is (8, 0, 0), slot 2, icv 10.
        assert_eq!(data(&styles, full + 1)[18] & 0x7F, 10);
        assert_eq!(exact(&styles, full), Exact::default());
        assert_eq!(
            exact(&styles, full + 1),
            Exact {
                fill: Some(Color::rgb(9, 0, 0)),
                ..Exact::default()
            }
        );
    }

    // [MS-XLS] 2.4.188 Palette: only with custom colours, all 56 entries.
    #[test]
    fn palette_record_keeps_defaults_after_the_used_slots() {
        let mut styles = Styles::new();
        assert!(
            styles
                .records()
                .unwrap()
                .iter()
                .all(|r| r.kind != kind::PALETTE)
        );
        add(&mut styles, &colored(Color::rgb(1, 2, 3))).unwrap();
        let records = styles.records().unwrap();
        let palette = records.iter().find(|r| r.kind == kind::PALETTE).unwrap();
        assert_eq!(palette.data.len(), 2 + DEFAULT_PALETTE.len() * 4);
        assert_eq!(&palette.data[2..6], &[1, 2, 3, 0]);
        assert_eq!(&palette.data[6..10], &[255, 255, 255, 0]);
    }

    // [MS-XLS] 2.5.20: borders, fill, alignment and rotation.
    #[test]
    fn cell_xf_fields() {
        let mut styles = Styles::new();
        let style = Style {
            fill: Some(Color::rgb(1, 1, 1)),
            borders: Borders {
                bottom: Some(Border::new(BorderStyle::Double, None)),
                ..Borders::default()
            },
            h_align: Some(HAlign::Center),
            v_align: Some(VAlign::Top),
            wrap_text: Some(true),
            rotation: Some(-45),
            locked: Some(false),
            hidden: Some(true),
            ..Style::default()
        };
        add(&mut styles, &style).unwrap();
        let xf = data(&styles, 1);
        assert_eq!(u16::from_le_bytes([xf[4], xf[5]]), 0b10);
        assert_eq!(xf[6], 2 | 1 << 3);
        assert_eq!(xf[7], 135);
        let borders = u32::from_le_bytes(xf[10..14].try_into().unwrap());
        assert_eq!(borders, 6 << 12);
        let colors = u32::from_le_bytes(xf[14..18].try_into().unwrap());
        assert_eq!(colors, 0x40 << 7 | 1 << 26);
        assert_eq!(u16::from_le_bytes([xf[18], xf[19]]) & 0x7F, 8);
        let vertical = Style {
            vertical_text: Some(true),
            ..Style::default()
        };
        add(&mut styles, &vertical).unwrap();
        assert_eq!(data(&styles, 2)[7], 255);
    }

    // [MS-XLS] 2.5.20: `grbitDiag`, `icvDiag` and `dgDiag`, 1 down, 2 up.
    #[test]
    fn diagonal_lines() {
        for (direction, bits) in [
            (DiagonalDirection::Down, 1_u32),
            (DiagonalDirection::Up, 2),
            (DiagonalDirection::Both, 3),
        ] {
            let mut styles = Styles::new();
            let border = Border::new(BorderStyle::Double, None);
            let mut style = Style::default();
            style.borders.diagonal = Some(Diagonal::new(direction, border));
            add(&mut styles, &style).unwrap();
            let xf = data(&styles, 1);
            let sides = u32::from_le_bytes(xf[10..14].try_into().unwrap());
            assert_eq!(sides, bits << 30);
            let colors = u32::from_le_bytes(xf[14..18].try_into().unwrap());
            assert_eq!(colors, 0x40 << 14 | 6 << 21);
        }
    }

    // Spec §5.3, [MS-XLS] 2.5.20 `cIndent`: 15 levels; more are in the
    // `XFExt`.
    #[test]
    fn indents_above_15() {
        let indented = |indent| Style {
            indent: Some(indent),
            shrink_to_fit: Some(true),
            ..Style::default()
        };
        let mut styles = Styles::new();
        for (index, (indent, stored, extended)) in [
            (3, 3, None),
            (15, 15, None),
            (16, 15, Some(16)),
            (250, 15, Some(250)),
        ]
        .into_iter()
        .enumerate()
        {
            add(&mut styles, &indented(indent)).unwrap();
            assert_eq!(data(&styles, index + 1)[8], 0x10 | stored, "{indent}");
            assert_eq!(exact(&styles, index + 1).indent, extended, "{indent}");
        }
    }

    // Spec §5.1: a date without Number Format gets a derived XF, once.
    #[test]
    fn date_xfs_are_derived_once() {
        let mut styles = Styles::new();
        let base = id(0);
        let XfLookup::New(new) = styles.xfs.cell_format(base, Some(DATE_FORMAT)) else {
            panic!()
        };
        assert_eq!(&new.data[2..4], &[14, 0]);
        let xf = styles
            .xfs
            .add_date_cell_format(base, DATE_FORMAT, new, &mut budget())
            .unwrap();
        assert_eq!(xf, 16);
        assert!(matches!(
            styles.xfs.cell_format(base, Some(DATE_FORMAT)),
            XfLookup::Found(16)
        ));
        assert!(matches!(
            styles.xfs.cell_format(base, None),
            XfLookup::Found(15)
        ));
        assert!(matches!(
            styles.xfs.cell_format(id(3), None),
            XfLookup::Unknown
        ));
        // An explicit Number Format wins.
        add(
            &mut styles,
            &Style {
                number_format: Some("0.00".into()),
                ..Style::default()
            },
        )
        .unwrap();
        assert!(matches!(
            styles.xfs.cell_format(id(1), Some(DATE_FORMAT)),
            XfLookup::Found(17)
        ));
    }

    // FORMATTING of [MS-XLS] 2.1.7.20.3 Globals Substream.
    #[test]
    fn records_follow_the_formatting_rule() {
        let styles = Styles::new();
        let kinds: Vec<u16> = styles.records().unwrap().iter().map(|r| r.kind).collect();
        assert_eq!(kinds.iter().filter(|&&k| k == kind::FONT).count(), 4);
        assert_eq!(kinds.iter().filter(|&&k| k == kind::FORMAT).count(), 8);
        assert_eq!(kinds.iter().filter(|&&k| k == kind::XF).count(), 16);
        assert_eq!(kinds.last(), Some(&kind::STYLE));
        for (_, format) in FIXED_FORMATS {
            number_format::validate(format).unwrap();
        }
    }
}
