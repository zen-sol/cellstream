//! The Styles of an xls Workbook when reading: the Font, Format and XF
//! records of the Globals Substream ([MS-XLS] 2.4.122, 2.4.126, 2.4.353;
//! spec §5.3, §9.2).
//!
//! Each XF becomes a [`Style`] holding only what differs from XF 15, the
//! Cell without format ([MS-XLS] 2.5.282). An XF is self-contained: it holds
//! every value, and `ixfParent` with the `fAtr` bits only say what a change
//! of the cell style would overwrite ([MS-XLS] 2.5.20), so they are ignored
//! and the order of the XF records does not matter (user decision 4.27).

use std::collections::BTreeMap;
use std::io::Read;

use super::record::kind;
use super::records::Records;
use super::strings::{short_xl_unicode_string, xl_unicode_string};
use super::theme::ThemeRecord;
use super::xf_ext::{ExtColor, Source, XfExtensions};
use crate::color::{DEFAULT_PALETTE, apply_tint};
use crate::le::u16_at;
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::{built_in_date_kind, built_in_format, date_kind};
use crate::serial::DateKind;
use crate::style::{difference, rotation_field, with_neutrals};
use crate::xlsx::ThemeColors;
use crate::{
    Border, BorderStyle, Color, Diagonal, Font, HAlign, Result, Script, Style, Underline, VAlign,
};

/// [MS-XLS] 2.5.127 `FillPattern`: the solid fill.
const SOLID: u32 = 1;

/// Bytes accounted for each record or Style besides its strings.
pub(super) const ENTRY_ESTIMATE: usize = 96;
/// The fixed part of [MS-XLS] 2.4.122 Font, before `fontName`.
const FONT_FIXED: usize = 14;
/// The data of [MS-XLS] 2.4.353 XF.
pub(super) const XF_SIZE: usize = 20;
/// XF 15, the Cell without format ([MS-XLS] 2.5.282), also the Style of an
/// XF index past the XF records (spec §8.4).
pub(super) const DEFAULT_XF: u16 = 15;
/// [MS-XLS] 2.5.129 `FontIndex`: 4 names no Font record.
pub(super) const NO_FONT: u16 = 4;

/// The `fItalic` and `fStrikeOut` bits of [MS-XLS] 2.4.122 Font.
pub(super) const ITALIC: u8 = 0x02;
pub(super) const STRIKE_OUT: u8 = 0x08;
/// The first palette colour of [MS-XLS] 2.5.161 Icv, after the 8 built-in
/// ones: the palette is 0x08 to 0x3F.
pub(super) const FIRST_PALETTE_ICV: u16 = 0x08;

/// [MS-XLS] 2.5.163 `IcvFont`: the automatic font colour.
pub(super) const ICV_FONT_AUTO: u16 = 0x7FFF;

/// [MS-XLS] 2.5.164 `IcvXF`: the default foreground and background colours.
pub(super) const ICV_FOREGROUND: u8 = 0x40;
pub(super) const ICV_BACKGROUND: u8 = 0x41;

/// The `bls` of [MS-XLS] 2.4.122 Font for bold text, and for normal text.
pub(super) const BOLD: u16 = 700;
pub(super) const NORMAL_WEIGHT: u16 = 400;
/// The `sss` of [MS-XLS] 2.4.122 Font.
pub(super) const SSS_SUPERSCRIPT: u16 = 1;
pub(super) const SSS_SUBSCRIPT: u16 = 2;
/// The `uls` of [MS-XLS] 2.4.122 Font: single and double, then the
/// accounting ones.
pub(super) const ULS_SINGLE: u8 = 0x01;
pub(super) const ULS_DOUBLE: u8 = 0x02;
pub(super) const ULS_SINGLE_ACCOUNTING: u8 = 0x21;
pub(super) const ULS_DOUBLE_ACCOUNTING: u8 = 0x22;

/// The `fLocked` and `fHidden` bits of byte 4 of [MS-XLS] 2.4.353 XF.
pub(super) const LOCKED: u8 = 0x01;
pub(super) const HIDDEN: u8 = 0x02;
/// [MS-XLS] 2.5.20 `CellXF`: `alc` and `fWrap` in byte 6, with `alcV` from
/// bit `ALC_V`; `fShrinkToFit` in byte 8.
pub(super) const ALC: u8 = 0x07;
pub(super) const WRAP: u8 = 0x08;
pub(super) const ALC_V: u8 = 4;
pub(super) const SHRINK_TO_FIT: u8 = 0x10;
/// `cIndent`, the low bits of byte 8 of a `CellXF`: a higher indent is in
/// the `XFExt`.
pub(super) const MAX_XF_INDENT: u8 = 0x0F;
/// The first bit of the fields of a `CellXF` in its little-endian words:
/// `dgLeft` to `grbitDiag` at byte 10, `icvTop` to `fls` at byte 14,
/// `icvFore` and `icvBack` at byte 18.
pub(super) const DG_LEFT: u32 = 0;
pub(super) const DG_RIGHT: u32 = 4;
pub(super) const DG_TOP: u32 = 8;
pub(super) const DG_BOTTOM: u32 = 12;
pub(super) const ICV_LEFT: u32 = 16;
pub(super) const ICV_RIGHT: u32 = 23;
pub(super) const GRBIT_DIAG: u32 = 30;
pub(super) const ICV_TOP: u32 = 0;
pub(super) const ICV_BOTTOM: u32 = 7;
pub(super) const ICV_DIAG: u32 = 14;
pub(super) const DG_DIAG: u32 = 21;
/// `fHasXFExt`, in byte 17 of a `CellXF`: an `XFExt` extends the XF. Excel
/// takes two XFs with the same data and without it for one.
pub(super) const HAS_XF_EXT: u8 = 0x02;
pub(super) const FLS: u32 = 26;
pub(super) const ICV_FORE: u32 = 0;
pub(super) const ICV_BACK: u32 = 7;

/// The bits of `grbitDiag`.
pub(super) const DIAGONAL_DOWN: u32 = 0x1;
pub(super) const DIAGONAL_UP: u32 = 0x2;

/// What a Font record says.
#[derive(Clone)]
struct FontRecord {
    name: Option<String>,
    /// In points; none for a height of 0.
    size: Option<f64>,
    bold: bool,
    italic: bool,
    underline: Option<Underline>,
    strikethrough: bool,
    script: Option<Script>,
    /// An [MS-XLS] 2.5.163 `IcvFont`.
    icv: u16,
}

impl FontRecord {
    /// The whole Font of the record, whose `icv` is `color`.
    fn whole(&self, color: Option<Color>) -> Font {
        Font {
            name: self.name.clone(),
            size: self.size,
            bold: Some(self.bold),
            italic: Some(self.italic),
            underline: self.underline,
            strikethrough: Some(self.strikethrough),
            color,
            script: self.script,
        }
    }
}

/// Reads the [MS-XLS] 2.4.188 `Palette` record into `palette`, the default one:
/// `ccv` does not count, the colours present, at most 56, replace the first
/// slots (principle 3; user decision 8.17f, 3).
///
/// # Errors
///
/// Those of reading.
pub(super) fn read_palette<R: Read>(records: &mut Records<R>, palette: &mut [Color]) -> Result<()> {
    let mut ccv = [0; 2];
    if records.left() < ccv.len() {
        return Ok(());
    }
    records.read(&mut ccv)?;
    for slot in palette {
        let mut rgb = [0; 4];
        if records.left() < rgb.len() {
            break;
        }
        records.read(&mut rgb)?;
        *slot = Color::rgb(rgb[0], rgb[1], rgb[2]);
    }
    Ok(())
}

/// The place of the Font record of a [MS-XLS] 2.5.129 `FontIndex`: 0 to 3
/// count from 0, from 5 on from 1, and 4 names none.
pub(super) fn font_position(ifnt: u16) -> Option<usize> {
    match ifnt {
        NO_FONT => None,
        0..NO_FONT => Some(usize::from(ifnt)),
        _ => Some(usize::from(ifnt) - 1),
    }
}

/// The whole Fonts that the runs of the Rich Texts are read with (spec §5.1,
/// §9.2).
#[derive(Default)]
pub(super) struct RunFonts {
    /// One per Font record, in order.
    records: Vec<Font>,
    /// That of a Cell of the default Style of the Workbook, which the Font of
    /// the other Styles changes.
    pub(super) cell: Font,
}

impl RunFonts {
    /// The Font of a run with the `FontIndex` `ifnt`: as in Excel, the first
    /// one for an index that names no Font record.
    pub(super) fn get(&self, ifnt: u16) -> Option<&Font> {
        font_position(ifnt)
            .and_then(|position| self.records.get(position))
            .or(self.records.first())
    }

    /// Fonts with only these names, one per Font record.
    #[cfg(test)]
    pub(super) fn named(names: &[&str]) -> Self {
        let font = |name: &&str| Font {
            name: Some((*name).to_owned()),
            ..Font::default()
        };
        Self {
            records: names.iter().map(font).collect(),
            cell: Font::default(),
        }
    }
}

impl Default for FontRecord {
    /// The font of an index that names no Font record: nothing set.
    fn default() -> Self {
        Self {
            name: None,
            size: None,
            bold: false,
            italic: false,
            underline: None,
            strikethrough: false,
            script: None,
            icv: ICV_FONT_AUTO,
        }
    }
}

/// The Font, Format and XF records of a Globals Substream, as they come.
pub(super) struct StyleRecords {
    fonts: Vec<FontRecord>,
    /// The Number Formats of the Format records, by identifier; the last of
    /// two with the same identifier wins (spec §5.3.1).
    formats: BTreeMap<u16, String>,
    /// The colours of the icv values 0x08 to 0x3F.
    palette: [Color; DEFAULT_PALETTE.len()],
    xfs: Vec<[u8; XF_SIZE]>,
    theme: ThemeRecord,
    /// The exact colours and the indents of the `XFExt` records.
    extensions: XfExtensions,
    /// The bytes of the records in the Memory Budget.
    charge: Charge,
}

/// The Styles of a Workbook, one per XF record; they stay in the Memory
/// Budget while the Reader lives.
pub(super) struct Stylesheet {
    pub(super) styles: Vec<Style>,
    /// What the Number Format of each Style makes of a serial (spec §5.1).
    pub(super) date_kinds: Vec<Option<DateKind>>,
    /// The name and the size of the Normal font: for the widths Excel takes
    /// the first Font record, whatever the XF of Normal says (spec §5.4;
    /// `normal-font-style-xf.xls`).
    pub(super) normal_font: Font,
    pub(super) run_fonts: RunFonts,
}

impl Default for StyleRecords {
    fn default() -> Self {
        Self {
            fonts: Vec::new(),
            formats: BTreeMap::new(),
            palette: DEFAULT_PALETTE.map(|(r, g, b)| Color::rgb(r, g, b)),
            xfs: Vec::new(),
            theme: ThemeRecord::default(),
            extensions: XfExtensions::default(),
            charge: Charge::default(),
        }
    }
}

impl StyleRecords {
    /// Reads the current record if it is one of the Styles (Font, Format,
    /// XF, `Palette`, `Theme`, `XFCRC`, `XFExt`); `false` for any other
    /// `kind`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a record
    /// shorter than its fields;
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if it does not fit; [`ErrorKind::Io`](crate::ErrorKind::Io) if
    /// reading fails.
    pub(super) fn read<R: Read>(
        &mut self,
        kind: u16,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        if self.theme.read(kind, records, budget)?
            || self
                .extensions
                .read(kind, self.xfs.len(), records, budget)?
        {
            return Ok(true);
        }
        match kind {
            // [MS-XLS] 2.4.122 Font.
            kind::FONT => {
                let mut fixed = [0; FONT_FIXED];
                records.read(&mut fixed)?;
                let name = short_xl_unicode_string(records, budget)?;
                self.reserve(budget, name.len())?;
                let height = u16_at(&fixed, 0);
                self.fonts.push(FontRecord {
                    name: Some(name).filter(|name| !name.is_empty()),
                    size: (height != 0).then(|| f64::from(height) / 20.0),
                    // User decision 4.27: bold from 700 on (futuro #223).
                    bold: u16_at(&fixed, 6) >= BOLD,
                    italic: fixed[2] & ITALIC != 0,
                    // Spec §5.3: an unknown underline is absent.
                    underline: match fixed[10] {
                        ULS_SINGLE => Some(Underline::Single),
                        ULS_DOUBLE => Some(Underline::Double),
                        ULS_SINGLE_ACCOUNTING => Some(Underline::SingleAccounting),
                        ULS_DOUBLE_ACCOUNTING => Some(Underline::DoubleAccounting),
                        _ => None,
                    },
                    strikethrough: fixed[2] & STRIKE_OUT != 0,
                    script: match u16_at(&fixed, 8) {
                        SSS_SUPERSCRIPT => Some(Script::Superscript),
                        SSS_SUBSCRIPT => Some(Script::Subscript),
                        _ => None,
                    },
                    icv: u16_at(&fixed, 4),
                });
            }
            // [MS-XLS] 2.4.126 Format.
            kind::FORMAT => {
                let mut ifmt = [0; 2];
                records.read(&mut ifmt)?;
                let code = xl_unicode_string(records, budget)?;
                self.reserve(budget, code.len())?;
                if let Some(old) = self.formats.insert(u16::from_le_bytes(ifmt), code) {
                    self.charge.give_back(budget, ENTRY_ESTIMATE + old.len());
                }
            }
            // [MS-XLS] 2.4.188 Palette: it comes after the XF records, so
            // the colours resolve in `build`. `ccv` does not count
            // (principle 3): the colours present, at most 56, replace the
            // first slots; a record without `ccv` is ignored (user
            // decision 8.17f, 3).
            kind::PALETTE => read_palette(records, &mut self.palette)?,
            // [MS-XLS] 2.4.353 XF.
            kind::XF => {
                let mut xf = [0; XF_SIZE];
                records.read(&mut xf)?;
                self.reserve(budget, 0)?;
                self.extensions.add_xf(&xf);
                self.xfs.push(xf);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn reserve(&mut self, budget: &mut MemoryBudget, strings: usize) -> Result<()> {
        self.charge.add(budget, ENTRY_ESTIMATE + strings)
    }

    /// The Styles of the XF records, each holding only what differs from
    /// XF 15; without XF 15 there is no default and each Style holds all
    /// its attributes (user decision 4.27). The records leave the Memory
    /// Budget, the Styles enter it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if the Styles do not fit.
    pub(super) fn build(mut self, budget: &mut MemoryBudget) -> Result<Stylesheet> {
        // Each Style is counted before its strings are copied: it keeps at
        // most these bytes. The default lives while the Styles are built.
        let style_len = |records: &Self, xf| ENTRY_ESTIMATE.saturating_add(records.strings_len(xf));
        let theme = std::mem::take(&mut self.theme).colors(budget)?;
        let mut default_charge = Charge::default();
        let default = match self.xfs.get(usize::from(DEFAULT_XF)) {
            Some(xf) => {
                default_charge.add(budget, style_len(&self, xf))?;
                self.full_style(usize::from(DEFAULT_XF), xf, &theme).0
            }
            None => Style::default(),
        };
        let default = with_neutrals(default, Some(VAlign::Bottom));
        // The Styles stay with the Reader: their charge is never given back.
        let mut charge = Charge::default();
        let normal = self.fonts.first();
        let name = normal.and_then(|font| font.name.as_ref());
        charge.add(budget, name.map_or(0, String::len))?;
        let mut stylesheet = Stylesheet {
            styles: Vec::new(),
            date_kinds: Vec::new(),
            normal_font: Font {
                name: name.cloned(),
                size: normal.and_then(|font| font.size),
                ..Font::default()
            },
            run_fonts: RunFonts::default(),
        };
        // The charges of the lists stay too, one for each as `reserve` wants.
        Charge::default().reserve(&mut stylesheet.run_fonts.records, self.fonts.len(), budget)?;
        Charge::default().reserve(&mut stylesheet.styles, self.xfs.len(), budget)?;
        Charge::default().reserve(&mut stylesheet.date_kinds, self.xfs.len(), budget)?;
        for font in &self.fonts {
            charge.add(budget, font.name.as_ref().map_or(0, String::len))?;
            let font = font.whole(self.color(font.icv));
            stylesheet.run_fonts.records.push(font);
        }
        for (index, xf) in self.xfs.iter().enumerate() {
            charge.add(budget, style_len(&self, xf))?;
            let (full, kind) = self.full_style(index, xf, &theme);
            stylesheet.styles.push(difference(full, &default));
            stylesheet.date_kinds.push(kind);
        }
        default_charge.clear(budget);
        charge.add(budget, default.font.name.as_ref().map_or(0, String::len))?;
        stylesheet.run_fonts.cell = default.font;
        self.extensions.clear(budget);
        self.charge.clear(budget);
        Ok(stylesheet)
    }

    /// The Font of the XF record `xf`; for no such Font that of XF 15, or
    /// none (spec §9.2).
    fn font(&self, xf: &[u8; XF_SIZE]) -> Option<&FontRecord> {
        let indexed = |xf: &[u8; XF_SIZE]| {
            self.fonts
                .get(font_position(u16::from_le_bytes([xf[0], xf[1]]))?)
        };
        indexed(xf).or_else(|| self.xfs.get(usize::from(DEFAULT_XF)).and_then(indexed))
    }

    /// The bytes of the strings that the Style of `xf` can hold, the font
    /// name and the Number Format, known before the Style is built.
    fn strings_len(&self, xf: &[u8; XF_SIZE]) -> usize {
        let name = self
            .font(xf)
            .and_then(|font| font.name.as_ref())
            .map_or(0, String::len);
        let format_id = u16::from_le_bytes([xf[2], xf[3]]);
        let format = self
            .formats
            .get(&format_id)
            .map_or_else(|| built_in_format(format_id).len(), String::len);
        name.saturating_add(format)
    }

    /// Every attribute of the XF record `xf`, the `index`th, and what its
    /// Number Format makes of a serial.
    fn full_style(
        &self,
        index: usize,
        xf: &[u8; XF_SIZE],
        theme: &ThemeColors,
    ) -> (Style, Option<DateKind>) {
        let font = self.font(xf).cloned().unwrap_or_default();
        let exact = self.extensions.of(index);
        let colored = |ext, palette| ext_color(ext, theme, palette, |icv| self.xf_color(icv));
        let mut style = Style::default();
        // Spec §9.2: with `ifnt` 0, the Font of Normal, Excel ignores the
        // font colour of XFExt.
        let exact_font = exact.font.filter(|_| u16_at(xf, 0) != 0);
        style.font = font.whole(colored(exact_font, self.color(font.icv)));
        // [MS-XLS] 2.4.353: fLocked, fHidden.
        style.locked = Some(xf[4] & LOCKED != 0);
        style.hidden = Some(xf[4] & HIDDEN != 0);
        // [MS-XLS] 2.5.20 CellXF: alc, fWrap, alcV, trot, cIndent,
        // fShrinkToFit; an unknown alignment is absent (spec §9.1).
        style.h_align = decode(&H_ALIGNS, 0, u32::from(xf[6] & ALC));
        style.wrap_text = Some(xf[6] & WRAP != 0);
        style.v_align = decode(&V_ALIGNS, 0, u32::from(xf[6] >> ALC_V & 0x07));
        (style.rotation, style.vertical_text) = rotation_field(u32::from(xf[7]));
        style.shrink_to_fit = Some(xf[8] & SHRINK_TO_FIT != 0);
        style.indent = Some(exact.indent.unwrap_or(xf[8] & MAX_XF_INDENT));
        // `width` bits at bit `shift` of the little-endian word at `at`.
        let bits = |at: usize, shift: u32, width: u32| {
            let mut word = [0; 4];
            for (target, byte) in word.iter_mut().zip(xf.iter().skip(at)) {
                *target = *byte;
            }
            u32::from_le_bytes(word) >> shift & ((1 << width) - 1)
        };
        // No border for 0 or an unknown style.
        let border = |style: u32, icv: u32, ext| {
            decode(&BORDER_STYLES, 1, style)
                .map(|kind| Border::new(kind, colored(ext, self.xf_color(icv))))
        };
        style.borders.left = border(bits(10, DG_LEFT, 4), bits(10, ICV_LEFT, 7), exact.left);
        style.borders.right = border(bits(10, DG_RIGHT, 4), bits(10, ICV_RIGHT, 7), exact.right);
        style.borders.top = border(bits(10, DG_TOP, 4), bits(14, ICV_TOP, 7), exact.top);
        style.borders.bottom = border(
            bits(10, DG_BOTTOM, 4),
            bits(14, ICV_BOTTOM, 7),
            exact.bottom,
        );
        let directions = bits(10, GRBIT_DIAG, 2);
        style.borders.diagonal =
            border(bits(14, DG_DIAG, 4), bits(14, ICV_DIAG, 7), exact.diagonal).and_then(|line| {
                Diagonal::of(
                    directions & DIAGONAL_UP != 0,
                    directions & DIAGONAL_DOWN != 0,
                    line,
                )
            });
        // Spec §5.3: only a solid fill, in its foreground colour.
        style.fill = (bits(14, FLS, 6) == SOLID)
            .then(|| colored(exact.fill, self.xf_color(bits(18, ICV_FORE, 7))))
            .flatten();
        // Spec §5.3.1: a Format record wins over the built-in format, the
        // last of two with the same identifier.
        let format_id = u16::from_le_bytes([xf[2], xf[3]]);
        let (format, kind) = if let Some(code) = self.formats.get(&format_id) {
            (code.as_str(), date_kind(code))
        } else {
            // The East Asian ids have no string to classify (spec §5.3.1).
            let format = built_in_format(format_id);
            (
                format,
                built_in_date_kind(format_id).or_else(|| date_kind(format)),
            )
        };
        style.number_format = Some(format.to_owned());
        (style, kind)
    }

    /// The colour of an [MS-XLS] 2.5.164 `IcvXF`, of a border, a fill or an
    /// `XFExt`; 0
    /// is no colour, since an `IcvXF` starts at 0x01 (spec §9.2).
    fn xf_color(&self, icv: u32) -> Option<Color> {
        match u16::try_from(icv) {
            Ok(0) | Err(_) => None,
            Ok(icv) => self.color(icv),
        }
    }

    /// The colour of `icv` ([MS-XLS] 2.5.161): 0 to 7 built in, 0x08 to
    /// 0x3F from the palette; the system colours and the automatic colour
    /// are absent (spec §5.3).
    fn color(&self, icv: u16) -> Option<Color> {
        match icv {
            0..FIRST_PALETTE_ICV => BUILT_IN_COLORS.get(usize::from(icv)).copied(),
            _ => self
                .palette
                .get(usize::from(icv - FIRST_PALETTE_ICV))
                .copied(),
        }
    }
}

/// The colour that `ext`, of an `XFExt`, gives in place of `palette`, that
/// of the XF record: tinted; absent when automatic; `palette` without an
/// `ext` and for a colour that the theme does not have (spec §9.2).
fn ext_color(
    ext: Option<ExtColor>,
    theme: &ThemeColors,
    palette: Option<Color>,
    indexed: impl Fn(u32) -> Option<Color>,
) -> Option<Color> {
    let Some(ext) = ext else {
        return palette;
    };
    let color = match ext.source {
        Source::Automatic => return None,
        Source::Indexed(icv) => indexed(icv)?,
        Source::Rgb(color) => color,
        Source::Theme(index) => match theme.get(index).copied().flatten() {
            Some(color) => color,
            None => return palette,
        },
    };
    Some(apply_tint(color, f64::from(ext.tint) / f64::from(i16::MAX)))
}

/// [MS-XLS] 2.5.159 `HorizAlign`, from 0.
pub(super) const H_ALIGNS: [HAlign; 8] = [
    HAlign::General,
    HAlign::Left,
    HAlign::Center,
    HAlign::Right,
    HAlign::Fill,
    HAlign::Justify,
    HAlign::CenterContinuous,
    HAlign::Distributed,
];

/// [MS-XLS] 2.5.275 `VertAlign`, from 0.
pub(super) const V_ALIGNS: [VAlign; 5] = [
    VAlign::Top,
    VAlign::Center,
    VAlign::Bottom,
    VAlign::Justify,
    VAlign::Distributed,
];

/// [MS-XLS] 2.5.15 `BorderStyle`, from 1: 0 is no border.
pub(super) const BORDER_STYLES: [BorderStyle; 13] = [
    BorderStyle::Thin,
    BorderStyle::Medium,
    BorderStyle::Dashed,
    BorderStyle::Dotted,
    BorderStyle::Thick,
    BorderStyle::Double,
    BorderStyle::Hair,
    BorderStyle::MediumDashed,
    BorderStyle::DashDot,
    BorderStyle::MediumDashDot,
    BorderStyle::DashDotDot,
    BorderStyle::MediumDashDotDot,
    BorderStyle::SlantDashDot,
];

/// The entry of `table`, whose first code is `first`, for `code`; none for
/// an unknown code (spec §9.1).
fn decode<T: Copy>(table: &[T], first: u32, code: u32) -> Option<T> {
    let index = usize::try_from(code.checked_sub(first)?).ok()?;
    table.get(index).copied()
}

/// The code of `value` in `table`, whose first code is `first`; 0 if it is
/// not there.
pub(super) fn encode<T: Copy + PartialEq>(table: &[T], first: u8, value: T) -> u8 {
    table
        .iter()
        .position(|entry| *entry == value)
        .and_then(|index| u8::try_from(index).ok())
        .map_or(0, |index| index + first)
}

/// The colours of the icv values 0 to 7 ([MS-XLS] 2.5.161), which the
/// palette does not change.
const BUILT_IN_COLORS: [Color; 8] = [
    Color::rgb(0, 0, 0),
    Color::rgb(0xFF, 0xFF, 0xFF),
    Color::rgb(0xFF, 0, 0),
    Color::rgb(0, 0xFF, 0),
    Color::rgb(0, 0, 0xFF),
    Color::rgb(0xFF, 0xFF, 0),
    Color::rgb(0xFF, 0, 0xFF),
    Color::rgb(0, 0xFF, 0xFF),
];
