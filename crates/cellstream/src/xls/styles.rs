//! The Styles of an xls being written: Font, Format, XF, Style and Palette
//! records of the Globals Substream ([MS-XLS] 2.4.122, 2.4.126, 2.4.353,
//! 2.4.269, 2.4.188).
//!
//! Every limit is checked when a Style is registered, before anything
//! changes (spec §9.2). The cell XF of a Date, `DateTime` or Duration written
//! with a Style that has no Number Format is derived lazily, with the
//! built-in format 14, 22 or 46 (spec §5.1).

use std::collections::HashMap;

use super::record::{Record, kind, short_xl_unicode_string, xl_unicode_string};
use crate::memory::MemoryBudget;
use crate::{
    BorderStyle, Color, Error, ErrorKind, Font, HAlign, Result, Style, StyleFidelity, StyleId,
    Underline, VAlign, number_format,
};

/// [MS-XLS] 2.5.129: Font records, the four default ones included.
const MAX_FONTS: usize = 510;
/// [MS-XLS] 2.1.7.20.3 `8*218Format`: the 8 fixed records leave 210.
const MAX_CUSTOM_FORMATS: usize = 210;
/// [MS-XLS] 2.4.353 XFCRC: 4,050 XF records, 16 of them fixed.
const MAX_CELL_XFS: usize = 4_034;
/// The first identifier of a custom Number Format ([MS-XLS] 2.4.126).
const FIRST_CUSTOM_FORMAT: u16 = 164;
/// [MS-XLS] 2.5.240, 2.4.122 Font.fontName: 1 to 31 characters.
const MAX_FONT_NAME: usize = 31;
/// [MS-XLS] 2.4.126 Format.stFormat: 1 to 255 characters.
const MAX_FORMAT_LEN: usize = 255;
/// [MS-XLS] 2.4.122 Font.dyHeight: 20 to 8191 twips.
const FONT_HEIGHT: std::ops::RangeInclusive<u16> = 20..=8191;

/// The default font of the Normal style (spec §5.4: Arial 10).
const DEFAULT_FONT: &str = "Arial";
const DEFAULT_HEIGHT: u16 = 200;

/// [MS-XLS] 2.5.163 `IcvFont`: the automatic font colour.
const ICV_FONT_AUTO: u16 = 0x7FFF;
/// [MS-XLS] 2.5.164 `IcvXF`: default foreground and background.
const ICV_FOREGROUND: u8 = 0x40;
const ICV_BACKGROUND: u8 = 0x41;
/// [MS-XLS] 2.5.161: palette colours are 0x08 to 0x3F.
const FIRST_PALETTE_ICV: u8 = 0x08;
const PALETTE_SIZE: usize = 56;

/// [MS-XLS] 2.5.161 Icv: the colours of the palette when no Palette record
/// changes them, for icv 0x08 to 0x3F.
const DEFAULT_PALETTE: [(u8, u8, u8); PALETTE_SIZE] = [
    (0, 0, 0),
    (255, 255, 255),
    (255, 0, 0),
    (0, 255, 0),
    (0, 0, 255),
    (255, 255, 0),
    (255, 0, 255),
    (0, 255, 255),
    (128, 0, 0),
    (0, 128, 0),
    (0, 0, 128),
    (128, 128, 0),
    (128, 0, 128),
    (0, 128, 128),
    (192, 192, 192),
    (128, 128, 128),
    (153, 153, 255),
    (153, 51, 102),
    (255, 255, 204),
    (204, 255, 255),
    (102, 0, 102),
    (255, 128, 128),
    (0, 102, 204),
    (204, 204, 255),
    (0, 0, 128),
    (255, 0, 255),
    (255, 255, 0),
    (0, 255, 255),
    (128, 0, 128),
    (128, 0, 0),
    (0, 128, 128),
    (0, 0, 255),
    (0, 204, 255),
    (204, 255, 255),
    (204, 255, 204),
    (255, 255, 153),
    (153, 204, 255),
    (255, 153, 204),
    (204, 153, 255),
    (255, 204, 153),
    (51, 102, 255),
    (51, 204, 204),
    (153, 204, 0),
    (255, 204, 0),
    (255, 153, 0),
    (255, 102, 0),
    (102, 102, 153),
    (150, 150, 150),
    (0, 51, 102),
    (51, 153, 102),
    (0, 51, 0),
    (51, 51, 0),
    (153, 51, 0),
    (153, 51, 102),
    (51, 51, 153),
    (51, 51, 51),
];

/// The Number Formats whose built-in identifier does not depend on the
/// locale (spec §9.2, ECMA-376 18.8.30). The others, 14 included, are
/// written as custom formats when a user gives them as text.
const BUILT_IN_FORMATS: [(&str, u16); 15] = [
    ("General", 0),
    ("0", 1),
    ("0.00", 2),
    ("#,##0", 3),
    ("#,##0.00", 4),
    ("0%", 9),
    ("0.00%", 10),
    ("0.00E+00", 11),
    ("# ?/?", 12),
    ("# ??/??", 13),
    ("mm:ss", 45),
    ("[h]:mm:ss", 46),
    ("mmss.0", 47),
    ("##0.0E+0", 48),
    ("@", 49),
];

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

/// The built-in Number Formats of a Date, a `DateTime` and a Duration written
/// without a Number Format (spec §5.1).
pub(crate) const DATE_FORMAT: u16 = 14;
pub(crate) const DATE_TIME_FORMAT: u16 = 22;
pub(crate) const DURATION_FORMAT: u16 = 46;

/// Estimated memory of one table entry, besides its strings.
const ENTRY_ESTIMATE: usize = 96;

/// The data of a cell XF record.
type XfData = [u8; 20];

/// A font as the Font record stores it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FontKey {
    name: String,
    height: u16,
    bold: bool,
    italic: bool,
    underline: u8,
    strikethrough: bool,
    icv: u16,
}

impl FontKey {
    fn default_font(bold: bool, italic: bool) -> Self {
        Self {
            name: DEFAULT_FONT.into(),
            height: DEFAULT_HEIGHT,
            bold,
            italic,
            underline: 0,
            strikethrough: false,
            icv: ICV_FONT_AUTO,
        }
    }

    /// [MS-XLS] 2.4.122 Font.
    fn record(&self) -> Record {
        let mut flags = 0_u16;
        if self.italic {
            flags |= 1 << 1;
        }
        if self.underline > 0 {
            // unused2 MUST be 1 when uls is greater than 0.
            flags |= 1 << 2;
        }
        if self.strikethrough {
            flags |= 1 << 3;
        }
        let swiss = self.name == DEFAULT_FONT;
        Record::new(kind::FONT)
            .u16(self.height)
            .u16(flags)
            .u16(self.icv)
            .u16(if self.bold { 700 } else { 400 })
            .u16(0) // sss: normal script
            .u8(self.underline)
            .u8(if swiss { 2 } else { 0 }) // bFamily
            .u8(0) // bCharSet: ANSI
            .u8(0)
            .bytes(&short_xl_unicode_string(&self.name))
    }
}

/// What registering a Style adds, computed before anything changes.
struct Plan {
    font: Option<FontKey>,
    font_index: u16,
    format: Option<String>,
    format_id: u16,
    new_colors: Vec<Color>,
    xf: XfData,
    explicit_format: bool,
}

/// The XF of one registered Style.
#[derive(Debug, Clone, Copy)]
struct StyleXf {
    xf: u16,
    data: XfData,
    explicit_format: bool,
}

/// The Style tables of one Workbook being written.
pub(crate) struct Styles {
    fidelity: StyleFidelity,
    /// Fonts after the four default ones.
    fonts: Vec<FontKey>,
    font_ids: HashMap<FontKey, u16>,
    formats: Vec<(u16, String)>,
    format_ids: HashMap<String, u16>,
    palette: Vec<Color>,
    /// Cell XFs after the fixed XF 15.
    xfs: Vec<XfData>,
    xf_ids: HashMap<XfData, u16>,
    /// One entry per [`StyleId`], in order.
    by_style: Vec<StyleXf>,
    /// XFs of dates written with a Style without Number Format.
    date_xfs: HashMap<(usize, u16), u16>,
}

impl Styles {
    /// The tables with only the default Style, as [`StyleId`] 0 on XF 15.
    pub(crate) fn new(fidelity: StyleFidelity) -> Self {
        let mut font_ids = HashMap::new();
        for (index, (bold, italic)) in [(false, false), (true, false), (false, true), (true, true)]
            .into_iter()
            .enumerate()
        {
            font_ids.insert(
                FontKey::default_font(bold, italic),
                u16::try_from(index).unwrap_or(0),
            );
        }
        Self {
            fidelity,
            fonts: Vec::new(),
            font_ids,
            formats: Vec::new(),
            format_ids: HashMap::new(),
            palette: Vec::new(),
            xfs: Vec::new(),
            xf_ids: HashMap::new(),
            by_style: vec![StyleXf {
                xf: 15,
                data: default_cell_xf(),
                explicit_format: false,
            }],
            date_xfs: HashMap::new(),
        }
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
        budget.reserve(ENTRY_ESTIMATE * 3)?;
        if let Some(font) = plan.font {
            self.font_ids.insert(font.clone(), plan.font_index);
            self.fonts.push(font);
        }
        if let Some(format) = plan.format {
            self.format_ids.insert(format.clone(), plan.format_id);
            self.formats.push((plan.format_id, format));
        }
        self.palette.extend(plan.new_colors);
        let xf = self.intern_xf(plan.xf);
        self.by_style.push(StyleXf {
            xf,
            data: plan.xf,
            explicit_format: plan.explicit_format,
        });
        Ok(())
    }

    /// The index of the XF of `data`, adding it if new. The caller checked
    /// that there is room.
    fn intern_xf(&mut self, data: XfData) -> u16 {
        if data == default_cell_xf() {
            return 15;
        }
        if let Some(&xf) = self.xf_ids.get(&data) {
            return xf;
        }
        let xf = u16::try_from(16 + self.xfs.len()).unwrap_or(u16::MAX);
        self.xfs.push(data);
        self.xf_ids.insert(data, xf);
        xf
    }

    /// The XF of a cell with `style`; `date_format` is the built-in format of
    /// a date Value, used when the Style has no Number Format. `None` means
    /// a new XF is needed and does not fit, or `style` is unknown.
    pub(crate) fn xf(&self, style: StyleId, date_format: Option<u16>) -> XfLookup {
        let Some(entry) = self.by_style.get(style.index()) else {
            return XfLookup::Unknown;
        };
        match date_format {
            Some(format) if !entry.explicit_format => {
                if let Some(&xf) = self.date_xfs.get(&(style.index(), format)) {
                    return XfLookup::Found(xf);
                }
                let data = with_format(entry.data, format);
                match self.xf_ids.get(&data) {
                    Some(&xf) => XfLookup::Found(xf),
                    None => XfLookup::New(data),
                }
            }
            _ => XfLookup::Found(entry.xf),
        }
    }

    /// Room for `count` more cell XFs.
    pub(crate) fn has_room_for(&self, count: usize) -> bool {
        self.xfs.len() + count <= MAX_CELL_XFS
    }

    /// Adds the date XF of `style` and `format`, already looked up.
    pub(crate) fn add_date_xf(&mut self, style: StyleId, format: u16, data: XfData) -> u16 {
        let xf = self.intern_xf(data);
        self.date_xfs.insert((style.index(), format), xf);
        xf
    }

    fn plan(&self, style: &Style) -> Result<Plan> {
        // Palette slots in order: font colour, fill, borders (spec §5.3).
        let mut colors = Colors {
            styles: self,
            new: Vec::new(),
        };
        let (font, font_index) = self.plan_font(&style.font, &mut colors)?;
        let (format, format_id) = self.plan_format(style.number_format.as_deref())?;
        let fill = style.fill.map(|c| colors.icv(c)).transpose()?;
        let mut sides = [(0_u8, 0_u8); 4];
        let borders = [
            style.borders.top,
            style.borders.right,
            style.borders.bottom,
            style.borders.left,
        ];
        for (side, border) in sides.iter_mut().zip(borders) {
            if let Some(border) = border {
                let icv = match border.color {
                    Some(color) => colors.icv(color)?,
                    None => ICV_FOREGROUND,
                };
                *side = (border_style(border.style), icv);
            }
        }
        let xf = cell_xf(style, font_index, format_id, fill, sides);
        let new_xf = xf != default_cell_xf() && !self.xf_ids.contains_key(&xf);
        if new_xf && !self.has_room_for(1) {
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

    /// The font of a Style: a new Font record if needed, and its index
    /// ([MS-XLS] 2.4.122, 2.5.129).
    fn plan_font(&self, font: &Font, colors: &mut Colors<'_>) -> Result<(Option<FontKey>, u16)> {
        let name = font.name.clone().unwrap_or_else(|| DEFAULT_FONT.into());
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
            None => DEFAULT_HEIGHT,
            Some(size) => twips(size).ok_or_else(|| {
                Error::new(
                    ErrorKind::LimitExceeded,
                    format!("font size {size} is outside the 1 to 409.55 points of xls"),
                )
            })?,
        };
        let icv = match font.color {
            Some(color) => u16::from(colors.icv(color)?),
            None => ICV_FONT_AUTO,
        };
        let key = FontKey {
            name,
            height,
            bold: font.bold == Some(true),
            italic: font.italic == Some(true),
            underline: match font.underline {
                Some(Underline::Single) => 1,
                Some(Underline::Double) => 2,
                None => 0,
            },
            strikethrough: font.strikethrough == Some(true),
            icv,
        };
        if let Some(&index) = self.font_ids.get(&key) {
            return Ok((None, index));
        }
        if 4 + self.fonts.len() + 1 > MAX_FONTS {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("more than {MAX_FONTS} fonts in xls"),
            ));
        }
        // [MS-XLS] 2.5.129: the fifth Font record is ifnt 5.
        let index = u16::try_from(5 + self.fonts.len()).unwrap_or(u16::MAX);
        Ok((Some(key), index))
    }

    /// The Number Format of a Style: a new Format record if needed, and its
    /// identifier (spec §5.3.1, §9.2, [MS-XLS] 2.4.126).
    fn plan_format(&self, format: Option<&str>) -> Result<(Option<String>, u16)> {
        let Some(text) = format else {
            return Ok((None, 0));
        };
        if text.encode_utf16().count() > MAX_FORMAT_LEN {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("number format is longer than the {MAX_FORMAT_LEN} characters of xls"),
            ));
        }
        number_format::validate(text)?;
        if let Some(&(_, id)) = BUILT_IN_FORMATS.iter().find(|(f, _)| *f == text) {
            return Ok((None, id));
        }
        if let Some(&id) = self.format_ids.get(text) {
            return Ok((None, id));
        }
        if self.formats.len() >= MAX_CUSTOM_FORMATS {
            return Err(Error::new(
                ErrorKind::LimitExceeded,
                format!("more than {MAX_CUSTOM_FORMATS} custom number formats in xls"),
            ));
        }
        let id = FIRST_CUSTOM_FORMAT + u16::try_from(self.formats.len()).unwrap_or(0);
        Ok((Some(text.to_owned()), id))
    }

    /// The Font, Format, XF, Style and Palette records, in the order of the
    /// FORMATTING rule of [MS-XLS] 2.1.7.20.3.
    pub(crate) fn records(&self) -> Vec<Record> {
        let mut records = Vec::new();
        for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
            records.push(FontKey::default_font(bold, italic).record());
        }
        records.extend(self.fonts.iter().map(FontKey::record));
        let fixed = FIXED_FORMATS.iter().map(|&(id, f)| (id, f));
        let custom = self.formats.iter().map(|(id, f)| (*id, f.as_str()));
        for (id, format) in fixed.chain(custom) {
            records.push(
                Record::new(kind::FORMAT)
                    .u16(id)
                    .bytes(&xl_unicode_string(format)),
            );
        }
        // [MS-XLS] 2.5.282 XFIndex: 15 cell style XFs, then the default cell XF.
        for _ in 0..15 {
            records.push(Record::new(kind::XF).bytes(&style_xf()));
        }
        records.push(Record::new(kind::XF).bytes(&default_cell_xf()));
        records.extend(self.xfs.iter().map(|xf| Record::new(kind::XF).bytes(xf)));
        // [MS-XLS] 2.4.269: the built-in Normal style on XF 0.
        records.push(Record::new(kind::STYLE).u16(0x8000).u8(0).u8(0xFF));
        if !self.palette.is_empty() {
            let mut palette = Record::new(kind::PALETTE).u16(56);
            for (slot, default) in DEFAULT_PALETTE.iter().enumerate() {
                let (r, g, b) = self
                    .palette
                    .get(slot)
                    .map_or(*default, |c| (c.r(), c.g(), c.b()));
                palette = palette.u8(r).u8(g).u8(b).u8(0);
            }
            records.push(palette);
        }
        records
    }
}

/// The palette colours a Style uses, the new ones in order.
struct Colors<'s> {
    styles: &'s Styles,
    new: Vec<Color>,
}

impl Colors<'_> {
    /// The icv of `color`: its slot, a new slot while there is room, then
    /// the nearest colour or an error with `Strict` (spec §5.3).
    fn icv(&mut self, color: Color) -> Result<u8> {
        let used = self.styles.palette.len() + self.new.len();
        let mut palette = self.styles.palette.iter().chain(&self.new);
        if let Some(slot) = palette.position(|c| *c == color) {
            return Ok(slot_icv(slot));
        }
        if used < PALETTE_SIZE {
            self.new.push(color);
            return Ok(slot_icv(used));
        }
        match self.styles.fidelity {
            StyleFidelity::Strict => Err(Error::new(
                ErrorKind::InvalidValue,
                format!(
                    "colour {color} does not fit the 56 colours of the xls palette (StyleFidelity::Strict)"
                ),
            )),
            _ => Ok(slot_icv(nearest(
                self.styles.palette.iter().chain(&self.new),
                color,
            ))),
        }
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

/// The data of the cell XF of a Style ([MS-XLS] 2.4.353 XF, 2.5.20
/// `CellXF`); each side is (border style, icv).
fn cell_xf(
    style: &Style,
    font: u16,
    format: u16,
    fill: Option<u8>,
    sides: [(u8, u8); 4],
) -> XfData {
    let [top, right, bottom, left] = sides;
    let mut xf = default_cell_xf();
    xf[0..2].copy_from_slice(&font.to_le_bytes());
    xf[2..4].copy_from_slice(&format.to_le_bytes());
    // fLocked (default true), fHidden; fStyle 0 and ixfParent 0 (Normal).
    let mut protection = 0_u16;
    if style.locked != Some(false) {
        protection |= 1;
    }
    if style.hidden == Some(true) {
        protection |= 1 << 1;
    }
    xf[4..6].copy_from_slice(&protection.to_le_bytes());
    let alc = style.h_align.map_or(0, h_align);
    let alc_v = style.v_align.map_or(2, v_align);
    xf[6] = alc | (u8::from(style.wrap_text == Some(true)) << 3) | (alc_v << 4);
    xf[7] = trot(style);
    xf[8] = u8::from(style.shrink_to_fit == Some(true)) << 4;
    let borders = u32::from(left.0)
        | u32::from(right.0) << 4
        | u32::from(top.0) << 8
        | u32::from(bottom.0) << 12
        | u32::from(icv_or_zero(left)) << 16
        | u32::from(icv_or_zero(right)) << 23;
    xf[10..14].copy_from_slice(&borders.to_le_bytes());
    let fls = u32::from(fill.is_some());
    let colors = u32::from(icv_or_zero(top)) | u32::from(icv_or_zero(bottom)) << 7 | fls << 26;
    xf[14..18].copy_from_slice(&colors.to_le_bytes());
    let pattern = u16::from(fill.unwrap_or(ICV_FOREGROUND)) | u16::from(ICV_BACKGROUND) << 7;
    xf[18..20].copy_from_slice(&pattern.to_le_bytes());
    if xf != default_cell_xf() {
        // fAtrNum to fAtrProt: this XF keeps its own values.
        xf[9] = 0xFC;
    }
    xf
}

/// What [`Styles::xf`] found.
pub(crate) enum XfLookup {
    Found(u16),
    /// A date XF to add, with its data.
    New(XfData),
    Unknown,
}

fn slot_icv(slot: usize) -> u8 {
    FIRST_PALETTE_ICV + u8::try_from(slot).unwrap_or(0)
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

fn icv_or_zero((style, icv): (u8, u8)) -> u8 {
    if style == 0 { 0 } else { icv }
}

/// [MS-XLS] 2.5.15 `BorderStyle`.
fn border_style(style: BorderStyle) -> u8 {
    match style {
        BorderStyle::Thin => 1,
        BorderStyle::Medium => 2,
        BorderStyle::Dashed => 3,
        BorderStyle::Dotted => 4,
        BorderStyle::Thick => 5,
        BorderStyle::Double => 6,
        BorderStyle::Hair => 7,
        BorderStyle::MediumDashed => 8,
        BorderStyle::DashDot => 9,
        BorderStyle::MediumDashDot => 10,
        BorderStyle::DashDotDot => 11,
        BorderStyle::MediumDashDotDot => 12,
        BorderStyle::SlantDashDot => 13,
    }
}

/// [MS-XLS] 2.5.159 `HorizAlign`.
fn h_align(align: HAlign) -> u8 {
    match align {
        HAlign::General => 0,
        HAlign::Left => 1,
        HAlign::Center => 2,
        HAlign::Right => 3,
        HAlign::Fill => 4,
        HAlign::Justify => 5,
        HAlign::CenterContinuous => 6,
        HAlign::Distributed => 7,
    }
}

/// [MS-XLS] 2.5.275 `VertAlign`.
fn v_align(align: VAlign) -> u8 {
    match align {
        VAlign::Top => 0,
        VAlign::Center => 1,
        VAlign::Bottom => 2,
        VAlign::Justify => 3,
        VAlign::Distributed => 4,
    }
}

/// [MS-XLS] 2.5.289 `XFPropTextRotation`: 0 to 90 counterclockwise, 91 to
/// 180 clockwise, 255 vertical.
fn trot(style: &Style) -> u8 {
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
fn default_cell_xf() -> XfData {
    let mut xf = [0_u8; 20];
    xf[4] = 1; // fLocked
    xf[6] = 2 << 4; // alcV bottom
    let pattern = u16::from(ICV_FOREGROUND) | u16::from(ICV_BACKGROUND) << 7;
    xf[18..20].copy_from_slice(&pattern.to_le_bytes());
    xf
}

/// The 15 cell style XFs of [MS-XLS] 2.5.282, all like Normal.
fn style_xf() -> XfData {
    let mut xf = default_cell_xf();
    // fLocked, fStyle and ixfParent 0xFFF.
    xf[4..6].copy_from_slice(&0xFFF5_u16.to_le_bytes());
    xf
}

fn with_format(mut xf: XfData, format: u16) -> XfData {
    xf[9] = 0xFC;
    xf[2..4].copy_from_slice(&format.to_le_bytes());
    xf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Border, Borders};

    fn budget() -> MemoryBudget {
        MemoryBudget::new(MemoryBudget::MIN).unwrap()
    }

    fn add(styles: &mut Styles, style: &Style) -> Result<u16> {
        styles.check(style)?;
        styles.add(style, &mut budget())?;
        Ok(styles.by_style.last().unwrap().xf)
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

    #[test]
    fn default_style_is_xf_15() {
        let mut styles = Styles::new(StyleFidelity::Approximate);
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
        let mut styles = Styles::new(StyleFidelity::Approximate);
        let mut bold = Style::default();
        bold.font.bold = Some(true);
        add(&mut styles, &bold).unwrap();
        assert_eq!(&styles.by_style[1].data[0..2], &[1, 0]);
        assert_eq!(styles.fonts, []);
        let mut big = Style::default();
        big.font.size = Some(14.0);
        add(&mut styles, &big).unwrap();
        assert_eq!(&styles.by_style[2].data[0..2], &[5, 0]);
    }

    #[test]
    fn font_limits() {
        let styles = Styles::new(StyleFidelity::Approximate);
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

    #[test]
    fn number_formats() {
        let mut styles = Styles::new(StyleFidelity::Approximate);
        let format = |f: &str| Style {
            number_format: Some(f.into()),
            ..Style::default()
        };
        add(&mut styles, &format("0.00%")).unwrap();
        assert_eq!(&styles.by_style[1].data[2..4], &[10, 0]);
        // Locale-dependent built-ins stay custom (spec §9.2).
        add(&mut styles, &format("mm-dd-yy")).unwrap();
        assert_eq!(&styles.by_style[2].data[2..4], &[164, 0]);
        add(&mut styles, &format("0.000")).unwrap();
        assert_eq!(&styles.by_style[3].data[2..4], &[165, 0]);
        assert_eq!(
            styles.check(&format("")).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
        assert_eq!(
            styles.check(&format("[Purple]0")).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
        let long = format!("0.{}", "0".repeat(254));
        assert_eq!(
            styles.check(&format(&long)).unwrap_err().kind(),
            ErrorKind::LimitExceeded
        );
    }

    #[test]
    fn custom_formats_up_to_210() {
        let mut styles = Styles::new(StyleFidelity::Approximate);
        for i in 0..210 {
            let style = Style {
                number_format: Some(format!("0.{}", "0".repeat(i + 3))),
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

    // Spec §5.3: the first 56 colours are exact, then the nearest.
    #[test]
    fn palette_exact_then_nearest() {
        let mut styles = Styles::new(StyleFidelity::Approximate);
        for i in 0..56 {
            add(&mut styles, &colored(Color::rgb(i * 4, 0, 0))).unwrap();
        }
        assert_eq!(styles.palette.len(), 56);
        assert_eq!(styles.by_style[56].data[18] & 0x7F, 8 + 55);
        add(&mut styles, &colored(Color::rgb(9, 0, 0))).unwrap();
        // Nearest is (8, 0, 0), slot 2, icv 10.
        assert_eq!(styles.by_style[57].data[18] & 0x7F, 10);
        let strict = Styles {
            fidelity: StyleFidelity::Strict,
            ..styles
        };
        assert_eq!(
            strict
                .check(&colored(Color::rgb(0, 9, 0)))
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidValue
        );
        // A colour already in the palette is fine.
        assert!(strict.check(&colored(Color::rgb(8, 0, 0))).is_ok());
    }

    #[test]
    fn palette_record_keeps_defaults_after_the_used_slots() {
        let mut styles = Styles::new(StyleFidelity::Approximate);
        assert!(styles.records().iter().all(|r| r.kind != kind::PALETTE));
        add(&mut styles, &colored(Color::rgb(1, 2, 3))).unwrap();
        let records = styles.records();
        let palette = records.iter().find(|r| r.kind == kind::PALETTE).unwrap();
        assert_eq!(palette.data.len(), 2 + 56 * 4);
        assert_eq!(&palette.data[2..6], &[1, 2, 3, 0]);
        assert_eq!(&palette.data[6..10], &[255, 255, 255, 0]);
    }

    // [MS-XLS] 2.5.20: borders, fill, alignment and rotation.
    #[test]
    fn cell_xf_fields() {
        let mut styles = Styles::new(StyleFidelity::Approximate);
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
        let xf = styles.by_style[1].data;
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
        assert_eq!(styles.by_style[2].data[7], 255);
    }

    // Spec §5.1: a date without Number Format gets a derived XF, once.
    #[test]
    fn date_xfs_are_derived_once() {
        let mut styles = Styles::new(StyleFidelity::Approximate);
        let base = id(0);
        let XfLookup::New(data) = styles.xf(base, Some(DATE_FORMAT)) else {
            panic!()
        };
        assert_eq!(&data[2..4], &[14, 0]);
        let xf = styles.add_date_xf(base, DATE_FORMAT, data);
        assert_eq!(xf, 16);
        assert!(matches!(
            styles.xf(base, Some(DATE_FORMAT)),
            XfLookup::Found(16)
        ));
        assert!(matches!(styles.xf(base, None), XfLookup::Found(15)));
        assert!(matches!(styles.xf(id(3), None), XfLookup::Unknown));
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
            styles.xf(id(1), Some(DATE_FORMAT)),
            XfLookup::Found(17)
        ));
    }

    #[test]
    fn records_follow_the_formatting_rule() {
        let styles = Styles::new(StyleFidelity::Approximate);
        let kinds: Vec<u16> = styles.records().iter().map(|r| r.kind).collect();
        assert_eq!(kinds.iter().filter(|&&k| k == kind::FONT).count(), 4);
        assert_eq!(kinds.iter().filter(|&&k| k == kind::FORMAT).count(), 8);
        assert_eq!(kinds.iter().filter(|&&k| k == kind::XF).count(), 16);
        assert_eq!(kinds.last(), Some(&kind::STYLE));
        for (_, format) in FIXED_FORMATS {
            number_format::validate(format).unwrap();
        }
    }
}
