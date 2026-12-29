//! The Styles of an edited xls (spec §9.6): the cell format of each changed
//! Cell is a copy of the one that it had, with only the given properties
//! changed. The new Font, Format, XF and `XFExt` records ([MS-XLS] 2.4.122,
//! 2.4.126, 2.4.353, 2.4.355) go after those of the file, which stay in their
//! places, and `XFCRC` (2.4.354) stays true. The palette does not change: a
//! colour that it does not have is the nearest one there, and exact in the
//! `XFExt`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::rc::Rc;

use super::record::{Record, kind, xl_unicode_string as encoded};
use super::records::{Records, broken};
use super::strings::xl_unicode_string;
use super::styles::{
    MAX_CELL_XFS, MAX_CUSTOM_FORMATS, MAX_FONTS, Styles, XfData, default_cell_xf, style_xf, trot,
};
use super::stylesheet::{
    ALC, ALC_V, DEFAULT_XF, ENTRY_ESTIMATE, HAS_XF_EXT, HIDDEN, ITALIC, LOCKED, MAX_XF_INDENT,
    SHRINK_TO_FIT, STRIKE_OUT, WRAP, XF_SIZE, font_position, read_palette,
};
use super::xf_ext::{
    BOTTOM, CRC_AT, CXFS_AT, DIAGONAL, FILL, FILL_BACKGROUND, FONT, FONT_SCHEME, GRADIENT, INDENT,
    IXFE_AT, LEFT, Properties, RIGHT, TOP, XF_CRC_SIZE, crc, properties, xf_crc_record,
    xf_ext_record,
};
use crate::color::DEFAULT_PALETTE;
use crate::error::fit;
use crate::le::{u16_at, u32_at};
use crate::memory::{Charge, MemoryBudget};
use crate::number_format::{FIRST_CUSTOM_FORMAT, for_writing};
use crate::serial::DateKind;
use crate::style::{StyleRegistry, rotation_field};
use crate::xlsx::edit_styles::{Patch, RowStyles, StyleEdit, shows};
use crate::{Color, Error, ErrorKind, Font, HAlign, Location, Result, Style, StyleId};

/// [MS-XLS] 2.4.123, 2.4.121, 2.4.120 and 2.4.128: the records of a chart
/// whose `FontIndex` counts, past the Fonts of the Globals, those of the
/// chart.
const FRT_FONT_LIST: u16 = 0x085A;
const FONT_X: u16 = 0x1026;
const FBI: u16 = 0x1060;
const FBI2: u16 = 0x1068;

/// [MS-XLS] 2.4.126 Format: the last identifier of a custom one.
const LAST_FORMAT: u16 = 382;
/// The least XF records, those of [MS-XLS] 2.5.282, and the most.
const MIN_XFS: usize = DEFAULT_XF as usize + 1;
const MAX_XFS: usize = MIN_XFS + MAX_CELL_XFS;
/// The least Format records ([MS-XLS] 2.1.7.20.3) and the custom ones.
const MAX_FORMATS: usize = 8 + MAX_CUSTOM_FORMATS;

/// [MS-XLS] 2.4.353 XF: `fStyle`, in the word of `ixfParent`.
const STYLE_XF: u16 = 0x0004;
/// [MS-XLS] 2.5.20 `CellXF`: `fJustLast`, only with a distributed text.
const JUST_LAST: u8 = 0x80;
/// Its bits, in byte 9, that say which attributes are the Cell's own and not
/// those of its cell style: `fAtrNum` to `fAtrProt`.
const OWN_NUMBER: u8 = 0x04;
const OWN_FONT: u8 = 0x08;
const OWN_ALIGNMENT: u8 = 0x10;
const OWN_BORDER: u8 = 0x20;
const OWN_FILL: u8 = 0x40;
const OWN_PROTECTION: u8 = 0x80;

/// The bits of the word at byte 10 of a `CellXF` and of the one at byte 14,
/// then the property of the `XFExt`, of each side: left, right, top, bottom
/// and diagonal.
const SIDES: [(u32, u32, u16); 5] = [
    (0x007F_000F, 0, LEFT),
    (0x3F80_00F0, 0, RIGHT),
    (0x0000_0F00, 0x0000_007F, TOP),
    (0x0000_F000, 0x0000_3F80, BOTTOM),
    (0xC000_0000, 0x01FF_C000, DIAGONAL),
];
/// The bits of `fls`, in the word at byte 14, and of `icvFore` and `icvBack`,
/// at byte 18.
const FILL_PATTERN: u32 = 0xFC00_0000;
const FILL_COLORS: u32 = 0x3FFF;

/// An XF record and the properties of its `XFExt` records, if they count.
#[derive(Debug, Clone, PartialEq)]
struct Xf {
    data: XfData,
    ext: Properties,
}

impl Xf {
    fn ifnt(&self) -> u16 {
        u16_at(&self.data, 0)
    }

    /// Takes from `new` the bits `mask` of the bytes from `at` on.
    fn splice(&mut self, new: &Self, at: usize, mask: u32) {
        let bytes = self.data.iter_mut().zip(new.data).skip(at);
        for ((byte, new), mask) in bytes.zip(mask.to_le_bytes()) {
            *byte = *byte & !mask | new & mask;
        }
    }

    /// Takes the property `ext_type` from `new`, also when it has none.
    fn take(&mut self, new: &Self, ext_type: u16) {
        self.ext.remove(&ext_type);
        if let Some(data) = new.ext.get(&ext_type) {
            self.ext.insert(ext_type, data.clone());
        }
    }

    /// Does `change`; if it changes something, that is the Cell's own.
    fn own(&mut self, bit: u8, change: impl FnOnce(&mut Self)) {
        let before = self.clone();
        change(self);
        if *self != before {
            self.data[9] |= bit;
        }
    }
}

/// The edits of the row that is being read or written.
struct Current {
    sheet: usize,
    row: u32,
    styles: RowStyles,
}

/// The Style records of the Globals Substream and those that a save adds.
pub(super) struct NewStyles {
    /// The changes to the Styles, and the Styles that they give.
    edits: Vec<StyleEdit>,
    registry: Option<StyleRegistry>,
    at: Option<Current>,
    /// What the Number Format of each XF of the file makes of a serial.
    kinds: Vec<Option<DateKind>>,
    /// Encodes the attributes, with the palette of the file.
    encoder: Styles,
    palette: [Color; DEFAULT_PALETTE.len()],
    /// The data of each Font record: those of the file, `file_fonts`, then
    /// those that it has to have, up to `first_font`, and the new ones.
    fonts: Vec<Vec<u8>>,
    file_fonts: usize,
    first_font: usize,
    /// The Number Formats by identifier, the identifiers that also the XF
    /// records name, and how many Format records there are.
    formats: BTreeMap<u16, String>,
    taken: BTreeSet<u16>,
    format_records: usize,
    new_formats: Vec<Record>,
    /// The XF records: those of the file, `file_xfs`, then those that it has
    /// to have, up to `first`, and the new ones.
    xfs: Vec<Xf>,
    file_xfs: usize,
    first: usize,
    /// The checksum of the XF records of the file, and the position of the
    /// `XFCRC` that matches it: without one the `XFExt` records do not count.
    crc: u32,
    crc_at: Option<u64>,
    /// The first Format and XF record.
    first_format: Option<u64>,
    first_xf: Option<u64>,
    /// The position after the last record of each kind, where the new ones go.
    fonts_at: Option<u64>,
    formats_at: Option<u64>,
    xfs_at: Option<u64>,
    exts_at: Option<u64>,
    /// The XF of a Cell by the one it had, the position of the Style set over
    /// it and the Number Format of its date.
    known: BTreeMap<(usize, usize, Option<u16>), u16>,
    /// The name of each Sheet by the position of its BOF.
    sheets: Rc<BTreeMap<u64, String>>,
    charge: Charge,
}

impl NewStyles {
    /// For `edits`, with the Styles of `registry`, to a Workbook whose XF
    /// records make `kinds` of a serial.
    pub(super) fn new(
        edits: Vec<StyleEdit>,
        registry: Option<StyleRegistry>,
        kinds: Vec<Option<DateKind>>,
        sheets: Rc<BTreeMap<u64, String>>,
    ) -> Self {
        Self {
            edits,
            registry,
            at: None,
            kinds,
            encoder: Styles::new(),
            palette: DEFAULT_PALETTE.map(|(r, g, b)| Color::rgb(r, g, b)),
            fonts: Vec::new(),
            file_fonts: 0,
            first_font: 0,
            formats: BTreeMap::new(),
            taken: BTreeSet::new(),
            format_records: 0,
            new_formats: Vec::new(),
            xfs: Vec::new(),
            file_xfs: 0,
            first: 0,
            crc: 0,
            crc_at: None,
            first_format: None,
            first_xf: None,
            fonts_at: None,
            formats_at: None,
            xfs_at: None,
            exts_at: None,
            known: BTreeMap::new(),
            sheets,
            charge: Charge::default(),
        }
    }

    /// Reads the current record of the Globals Substream, if it is of the
    /// Styles.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a record shorter than its fields;
    /// [`ErrorKind::MemoryBudgetExceeded`] if it does not fit;
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn read<R: Read>(
        &mut self,
        record: u16,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let at = records.record_start();
        let after = Some(at + 4 + records.left() as u64);
        match record {
            kind::PALETTE => read_palette(records, &mut self.palette)?,
            kind::FONT => {
                let mut data = vec![0; records.left()];
                records.read(&mut data)?;
                self.charge.add(budget, ENTRY_ESTIMATE + data.len())?;
                self.fonts.push(data);
                self.fonts_at = after;
            }
            kind::FORMAT => {
                let mut ifmt = [0; 2];
                records.read(&mut ifmt)?;
                let code = xl_unicode_string(records, budget)?;
                self.charge.add(budget, ENTRY_ESTIMATE + code.len())?;
                let ifmt = u16::from_le_bytes(ifmt);
                self.formats.insert(ifmt, code);
                self.taken.insert(ifmt);
                self.format_records += 1;
                self.first_format.get_or_insert(at);
                self.formats_at = after;
            }
            kind::XF => {
                let mut data = [0; XF_SIZE];
                records.read(&mut data)?;
                self.charge.add(budget, ENTRY_ESTIMATE)?;
                self.crc = crc(self.crc, &data);
                self.taken.insert(u16_at(&data, 2));
                let ext = Properties::new();
                self.xfs.push(Xf { data, ext });
                self.first_xf.get_or_insert(at);
                self.xfs_at = after;
            }
            kind::XF_CRC if self.crc_at.is_none() && records.left() >= XF_CRC_SIZE => {
                let mut data = [0; XF_CRC_SIZE];
                records.read(&mut data)?;
                if usize::from(u16_at(&data, CXFS_AT)) == self.xfs.len()
                    && u32_at(&data, CRC_AT) == self.crc
                {
                    self.crc_at = Some(at);
                    self.exts_at = after;
                }
            }
            kind::XF_EXT if self.crc_at.is_some() => {
                self.exts_at = after;
                let mut data = vec![0; records.left()];
                records.read(&mut data)?;
                if let Some(properties) = properties(&data)
                    && let Some(xf) = self.xfs.get_mut(usize::from(u16_at(&data, IXFE_AT)))
                {
                    let estimate = data.len() + properties.len() * ENTRY_ESTIMATE;
                    self.charge.add(budget, estimate)?;
                    // Of two with one type the last wins, as in the Reader.
                    let owned = properties.into_iter().map(|(t, data)| (t, data.to_vec()));
                    xf.ext.extend(owned);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Ends the reading at `eof`, the position of the EOF, of a Workbook with
    /// the Normal font `normal`. What every file has to have is there from now
    /// on, to be written with the first new record: a Font, and the 16 XF
    /// records of [MS-XLS] 2.5.282.
    ///
    /// # Errors
    ///
    /// Those of writing the font.
    pub(super) fn complete(&mut self, eof: u64, normal: &Font) -> Result<()> {
        // A Normal font that xls cannot write gives only the defaults, which
        // the Font of every Cell covers.
        self.encoder = Styles::new()
            .with_normal(normal)
            .unwrap_or_else(|_| Styles::new());
        self.encoder.set_palette(&self.palette);
        self.file_fonts = self.fonts.len();
        if self.fonts.is_empty() {
            let font = self.encoder.run_record(&Font::default())?;
            self.fonts.push(font.data);
        }
        self.first_font = self.fonts.len();
        self.file_xfs = self.xfs.len();
        while self.xfs.len() < MIN_XFS {
            let default = self.xfs.len() == usize::from(DEFAULT_XF);
            self.xfs.push(Xf {
                data: if default {
                    default_cell_xf()
                } else {
                    style_xf()
                },
                ext: Properties::new(),
            });
        }
        self.first = self.xfs.len();
        // [MS-XLS] 2.1.7.20.3 FORMATTING: Font, Format, XF, XFCRC, XFExt.
        let fonts = self.fonts_at.or(self.first_format).or(self.first_xf);
        let fonts = *self.fonts_at.insert(fonts.unwrap_or(eof));
        let formats = self.formats_at.or(self.first_xf).unwrap_or(fonts);
        self.formats_at = Some(formats);
        self.xfs_at.get_or_insert(formats);
        Ok(())
    }

    /// Goes to the row `row` of the Sheet `sheet`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the Styles that the edits make
    /// together do not fit.
    pub(super) fn go(&mut self, sheet: usize, row: u32, budget: &mut MemoryBudget) -> Result<()> {
        if self.edits.is_empty() {
            return Ok(());
        }
        let at = match &mut self.at {
            Some(at) if at.sheet == sheet && at.row == row => return Ok(()),
            Some(at) if at.sheet == sheet && at.row < row => at,
            // shortcut: the edits are sorted again for a row that comes after
            // a later one, index them by row if a file out of order is slow.
            at => at.insert(Current {
                sheet,
                row,
                styles: RowStyles::new(&self.edits, sheet),
            }),
        };
        at.row = row;
        at.styles.advance(row, &mut self.registry, budget)
    }

    /// The next row of the Sheet `sheet`, from `from` on, that may have Cells
    /// to make.
    pub(super) fn next_row(&mut self, sheet: usize, from: u32) -> Option<u32> {
        match &mut self.at {
            Some(at) if at.sheet == sheet && at.row <= from => at.styles.next_row(from),
            _ => RowStyles::new(&self.edits, sheet).next_row(from),
        }
    }

    /// What the edits do to the Cell of the current row at `column`.
    pub(super) fn patch(&self, column: u16) -> Option<Patch> {
        self.at.as_ref()?.styles.at(column.into())
    }

    /// `under` with the Style `style` of the registry set over it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the two do not fit.
    pub(super) fn patch_over(
        &mut self,
        under: Option<Patch>,
        style: StyleId,
        budget: &mut MemoryBudget,
    ) -> Result<Patch> {
        Patch::with(under, style, &mut self.registry, budget)
    }

    /// The columns of the current row whose Cells are made if they are not
    /// there: the first and the last of each run.
    pub(super) fn made(&self) -> impl Iterator<Item = (u32, u32)> {
        self.at.iter().flat_map(|at| at.styles.made(0))
    }

    /// The XF that a Cell of XF `own` starts from, after `patch`, and the
    /// Style set over it.
    pub(super) fn over(&self, own: u16, patch: Option<Patch>) -> (usize, Option<&Style>) {
        let default = usize::from(DEFAULT_XF);
        // Spec §8.4: an index past the XF records is the default.
        let own = Some(usize::from(own)).filter(|&own| own < self.first);
        let own = own.unwrap_or(default);
        patch.map_or((own, None), |patch| {
            patch.over(own, default, self.registry.as_ref())
        })
    }

    /// The XF of a Cell that had `own`, after `patch` and with a date that
    /// takes the built-in Number Format `date` if the Cell does not show it
    /// (spec §9.6).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for more records than xls holds;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the new ones do not fit.
    pub(super) fn index(
        &mut self,
        own: u16,
        patch: Option<Patch>,
        date: Option<u16>,
        budget: &mut MemoryBudget,
    ) -> Result<u16> {
        let (from, set) = self.over(own, patch);
        // A Number Format given with a Style always wins (user decision, D8).
        let date = date.filter(|&format| {
            let kind = self.kinds.get(from).copied().flatten();
            set.is_none_or(|style| style.number_format.is_none()) && !shows(kind, format)
        });
        if set.is_none() && date.is_none() {
            return fit(from, "ixfe");
        }
        let id = patch.and_then(|patch| patch.style);
        let key = (from, id.and_then(StyleId::index).unwrap_or(0), date);
        if let Some(&known) = self.known.get(&key) {
            return Ok(known);
        }
        let style = set.cloned().unwrap_or_default();
        let xf = self.xf(from, &style, date, budget)?;
        let there = self.xfs.iter().position(|there| *there == xf);
        let index = if let Some(index) = there {
            index
        } else {
            if self.xfs.len() >= MAX_XFS {
                let why = "a Style or a date needs a cell format (XF) beyond the 4,034 of xls";
                return Err(Error::new(ErrorKind::LimitExceeded, why));
            }
            let ext: usize = xf.ext.values().map(|v| ENTRY_ESTIMATE + v.len()).sum();
            self.charge.add(budget, ENTRY_ESTIMATE + ext)?;
            self.xfs.push(xf);
            self.xfs.len() - 1
        };
        let index = fit(index, "ixfe")?;
        self.charge.add(budget, ENTRY_ESTIMATE)?;
        self.known.insert(key, index);
        Ok(index)
    }

    /// The XF `from` with what `style` says and, for a date, its built-in
    /// Number Format `date`.
    fn xf(
        &mut self,
        from: usize,
        style: &Style,
        date: Option<u16>,
        budget: &mut MemoryBudget,
    ) -> Result<Xf> {
        let Some(before) = self.xfs.get(from).cloned() else {
            return Err(broken("a cell format is not there"));
        };
        let mut xf = before.clone();
        let parts = self.encoder.xf_parts(style)?;
        let mut new = Xf {
            data: parts.0,
            ext: parts.1,
        };
        // A Cell that has a cell style itself takes a cell format of it.
        let word = u16_at(&xf.data, 4);
        if word & STYLE_XF != 0 {
            let parent = fit::<u16, _>(from, "ixfParent")? << 4;
            let word = word & u16::from(LOCKED | HIDDEN) | parent;
            xf.data[4..6].copy_from_slice(&word.to_le_bytes());
            xf.data[9] = 0;
        }
        let format = match &style.number_format {
            Some(format) => Some(self.number_format(format, budget)?),
            None => date,
        };
        if let Some(format) = format {
            new.data[2..4].copy_from_slice(&format.to_le_bytes());
            xf.own(OWN_NUMBER, |xf| xf.splice(&new, 2, 0xFFFF));
        }
        if style.font != Font::default() {
            let ifnt = xf.ifnt();
            let of = |xf: &Xf| self.fonts.get(font_position(xf.ifnt())?);
            // As the Reader, that of the default Cell for no such Font.
            let default = || self.xfs.get(usize::from(DEFAULT_XF)).and_then(of);
            let base = of(&xf).or_else(default).or(self.fonts.first());
            let font = self.font(base.cloned().unwrap_or_default(), &style.font)?;
            let exact = style.font.color.is_some() && new.ext.contains_key(&FONT);
            let index = self.add_font(font, exact, budget)?;
            new.data[..2].copy_from_slice(&index.to_le_bytes());
            xf.own(OWN_FONT, |xf| {
                xf.splice(&new, 0, 0xFFFF);
                // With `ifnt` 0 the colour of the `XFExt` did not count (spec
                // §9.2), and with another one it would.
                if style.font.color.is_some() || ifnt == 0 && index != 0 {
                    xf.take(&new, FONT);
                }
                if style.font.name.is_some() {
                    xf.take(&new, FONT_SCHEME);
                }
            });
        }
        xf.own(OWN_ALIGNMENT, |xf| align(xf, &mut new, style));
        xf.own(OWN_BORDER, |xf| {
            let borders = &style.borders;
            let given = [
                borders.left.is_some(),
                borders.right.is_some(),
                borders.top.is_some(),
                borders.bottom.is_some(),
                borders.diagonal.is_some(),
            ];
            for ((left, right, ext_type), given) in SIDES.into_iter().zip(given) {
                if given {
                    xf.splice(&new, 10, left);
                    xf.splice(&new, 14, right);
                    xf.take(&new, ext_type);
                }
            }
        });
        if style.fill.is_some() {
            xf.own(OWN_FILL, |xf| {
                xf.splice(&new, 14, FILL_PATTERN);
                xf.splice(&new, 18, FILL_COLORS);
                for ext_type in [FILL, FILL_BACKGROUND, GRADIENT] {
                    xf.take(&new, ext_type);
                }
            });
        }
        xf.own(OWN_PROTECTION, |xf| {
            let locked = style.locked.map_or(0, |_| LOCKED);
            let hidden = style.hidden.map_or(0, |_| HIDDEN);
            xf.splice(&new, 4, u32::from(locked | hidden));
        });
        if xf == before {
            return Ok(before);
        }
        // Without the bit Excel takes two XF records with the same data for
        // one (spec §9.2).
        xf.data[17] &= !HAS_XF_EXT;
        if !xf.ext.is_empty() {
            xf.data[17] |= HAS_XF_EXT;
        }
        Ok(xf)
    }

    /// The Font record `data` with what `new` says; a new name leaves the font
    /// of the Theme and the hints about the old one, as in xlsx.
    fn font(&self, mut data: Vec<u8>, new: &Font) -> Result<Vec<u8>> {
        let whole = self.encoder.run_record(new)?.data;
        if data.len() < 14 || whole.len() < 14 {
            return Err(broken("a Font record is too short"));
        }
        let mut take = |from: usize, to: usize| data[from..to].copy_from_slice(&whole[from..to]);
        if new.size.is_some() {
            take(0, 2);
        }
        if new.color.is_some() {
            take(4, 6);
        }
        if new.bold.is_some() {
            take(6, 8);
        }
        if new.script.is_some() {
            take(8, 10);
        }
        let mut flags = 0;
        if new.underline.is_some() {
            take(10, 11);
            // `unused2`, which goes with an underline.
            flags |= 1 << 2;
        }
        if new.name.is_some() {
            // `bFamily`, `bCharSet`, a reserved byte and the name.
            data.truncate(11);
            data.extend(&whole[11..]);
        }
        if new.italic.is_some() {
            flags |= ITALIC;
        }
        if new.strikethrough.is_some() {
            flags |= STRIKE_OUT;
        }
        data[2] = data[2] & !flags | whole[2] & flags;
        Ok(data)
    }

    /// The `FontIndex` ([MS-XLS] 2.5.129) of the Font record `data`, added if
    /// there is none; one other than 0 for an `exact` colour, which Excel
    /// ignores with the font of Normal.
    fn add_font(&mut self, data: Vec<u8>, exact: bool, budget: &mut MemoryBudget) -> Result<u16> {
        let mut there = self.fonts.iter().enumerate().skip(usize::from(exact));
        let there = there.find(|(_, font)| **font == data).map(|(at, _)| at);
        let at = if let Some(at) = there {
            at
        } else {
            if self.fonts.len() >= MAX_FONTS {
                let why = format!("more than {MAX_FONTS} fonts in xls");
                return Err(Error::new(ErrorKind::LimitExceeded, why));
            }
            self.charge.add(budget, ENTRY_ESTIMATE + data.len())?;
            self.fonts.push(data);
            self.fonts.len() - 1
        };
        // 4 names no Font record.
        fit(if at < 4 { at } else { at + 1 }, "ifnt")
    }

    /// The `FontIndex` of a run of a Rich Text with the whole Font `font`,
    /// whose colour is the nearest one of the palette.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for more Fonts than xls holds;
    /// [`ErrorKind::MemoryBudgetExceeded`] if a new one does not fit.
    pub(super) fn run_font(&mut self, font: &Font, budget: &mut MemoryBudget) -> Result<u16> {
        let data = self.encoder.run_record(font)?.data;
        self.add_font(data, false, budget)
    }

    /// The `FontIndex` of the XF `xf`, if it is there.
    pub(super) fn font_of(&self, xf: u16) -> Option<u16> {
        self.xfs.get(usize::from(xf)).map(Xf::ifnt)
    }

    /// The identifier of the Number Format `text`, added if the file has none
    /// (spec §5.3.1).
    fn number_format(&mut self, text: &str, budget: &mut MemoryBudget) -> Result<u16> {
        // A format of the file wins over the built-in one.
        if let Some(id) = for_writing(text)?
            && self.formats.get(&id).is_none_or(|code| code == text)
        {
            return Ok(id);
        }
        if let Some((&id, _)) = self.formats.iter().find(|(_, code)| *code == text) {
            return Ok(id);
        }
        let free = (FIRST_CUSTOM_FORMAT..=LAST_FORMAT).find(|id| !self.taken.contains(id));
        let Some(id) = free.filter(|_| self.format_records < MAX_FORMATS) else {
            let why = format!("more than {MAX_FORMATS} number formats in xls");
            return Err(Error::new(ErrorKind::LimitExceeded, why));
        };
        self.charge
            .add(budget, 2 * (ENTRY_ESTIMATE + 2 * text.len()))?;
        let record = Record::new(kind::FORMAT).u16(id).bytes(&encoded(text)?);
        self.new_formats.push(record);
        self.format_records += 1;
        self.taken.insert(id);
        self.formats.insert(id, text.to_owned());
        Ok(id)
    }

    /// [MS-XLS] 2.4.127 Formula `fFill`: whether the XF `xf` aligns with a
    /// fill or a center-across-selection.
    pub(super) fn fills(&self, xf: u16) -> bool {
        let xf = self.xfs.get(usize::from(xf));
        xf.is_some_and(|xf| matches!(xf.data[6] & 0x07, 4 | 6))
    }

    /// Whether any XF is added.
    pub(super) fn any(&self) -> bool {
        self.xfs.len() > self.first
    }

    /// The Font records to add.
    fn new_fonts(&self) -> &[Vec<u8>] {
        if self.any() || self.fonts.len() > self.first_font {
            self.fonts.get(self.file_fonts..).unwrap_or_default()
        } else {
            &[]
        }
    }

    /// The XF records to add.
    fn new_xfs(&self) -> &[Xf] {
        let new = self.xfs.get(self.file_xfs..).unwrap_or_default();
        if self.any() { new } else { &[] }
    }

    /// Whether a new XF has what only an `XFExt` holds.
    fn any_ext(&self) -> bool {
        self.new_xfs().iter().any(|xf| !xf.ext.is_empty())
    }

    fn crc_record(&self) -> Record {
        xf_crc_record(self.xfs.iter().map(|xf| xf.data.as_slice()))
    }

    /// Writes to `out` what goes before the record at `old` of the Globals
    /// Substream, and returns its length.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if writing fails.
    pub(super) fn before(&self, old: u64, out: &mut dyn Write) -> Result<u64> {
        let at = |place: Option<u64>| place == Some(old);
        let mut records = Vec::new();
        if at(self.fonts_at) {
            let fonts = self.new_fonts().iter();
            records.extend(fonts.map(|data| Record::new(kind::FONT).bytes(data)));
        }
        if at(self.formats_at) {
            records.extend(self.new_formats.iter().cloned());
        }
        if at(self.xfs_at) {
            let xfs = self.new_xfs().iter();
            records.extend(xfs.map(|xf| Record::new(kind::XF).bytes(&xf.data)));
        }
        let first_ext = at(self.xfs_at) && self.crc_at.is_none() && self.any_ext();
        if first_ext {
            records.push(self.crc_record());
            // [MS-XLS] 2.1.7.20.3 XFS: at least 16 of them.
            for ixfe in 0..=DEFAULT_XF {
                records.push(xf_ext_record(ixfe, &Properties::new())?);
            }
        }
        if first_ext || self.crc_at.is_some() && at(self.exts_at) {
            for (ixfe, xf) in (self.file_xfs..).zip(self.new_xfs()) {
                if !xf.ext.is_empty() {
                    records.push(xf_ext_record(fit(ixfe, "ixfe")?, &xf.ext)?);
                }
            }
        }
        for record in &records {
            record
                .write_to(out)
                .map_err(|source| Error::io("cannot write the output", source))?;
        }
        Ok(records.iter().map(Record::len).sum())
    }

    /// Changes the `data` of the `record` at `old` of the Globals Substream;
    /// `false` if it goes: `XFExt` records that no `XFCRC` makes count would
    /// count again with the new one.
    pub(super) fn change(&self, record: u16, old: u64, data: &mut Vec<u8>) -> bool {
        match record {
            kind::XF_CRC if self.crc_at == Some(old) && self.any() => {
                *data = self.crc_record().data;
                true
            }
            kind::XF_CRC | kind::XF_EXT => self.crc_at.is_some() || !self.any_ext(),
            _ => true,
        }
    }

    /// Moves what a chart counts past the Fonts of the Globals by those added.
    pub(super) fn move_chart_fonts(&self, record: u16, data: &mut [u8]) {
        let (first, step) = match record {
            FONT_X => (0, usize::MAX),
            FBI | FBI2 => (8, usize::MAX),
            FRT_FONT_LIST => (10, 4),
            _ => return,
        };
        let added = self.new_fonts().len();
        for at in (first..data.len().saturating_sub(1)).step_by(step) {
            let ifnt = usize::from(u16_at(data, at));
            if ifnt > self.file_fonts
                && let Ok(moved) = u16::try_from(ifnt + added)
            {
                data[at..at + 2].copy_from_slice(&moved.to_le_bytes());
            }
        }
    }

    /// `location` with the name of the Sheet at `sheet`.
    pub(super) fn named(&self, location: Location, sheet: u64) -> Location {
        match self.sheets.get(&sheet) {
            Some(name) => location.with_sheet(name),
            None => location,
        }
    }

    /// Takes the XF of a Cell, a row or a column of the Sheet at `sheet` that
    /// stays as it is: one past the XF records would take a new one that is
    /// not for it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`], at `at`, for one.
    pub(super) fn check(
        &self,
        xf: u16,
        sheet: u64,
        at: impl FnOnce(Location) -> Location,
    ) -> Result<()> {
        if usize::from(xf) < self.first || !self.any() {
            return Ok(());
        }
        let location = self.named(at(Location::default()), sheet);
        Err(broken("the Style points past the cell formats").with_location(location))
    }
}

/// Changes the alignment of `xf` in what `style` says, written in `new`.
fn align(xf: &mut Xf, new: &mut Xf, style: &Style) {
    let mut bits = 0;
    if let Some(align) = style.h_align {
        bits |= ALC;
        if align != HAlign::Distributed {
            bits |= JUST_LAST;
        }
    }
    if style.wrap_text.is_some() {
        bits |= WRAP;
    }
    if style.v_align.is_some() {
        bits |= 0x07 << ALC_V;
    }
    xf.splice(new, 6, bits.into());
    if style.rotation.is_some() || style.vertical_text.is_some() {
        let (rotation, vertical_text) = rotation_field(xf.data[7].into());
        let under = Style {
            rotation,
            vertical_text,
            ..Style::default()
        };
        new.data[7] = trot(&style.over(&under));
        xf.splice(new, 7, 0xFF);
    }
    if style.shrink_to_fit.is_some() {
        xf.splice(new, 8, SHRINK_TO_FIT.into());
    }
    if style.indent.is_some() {
        xf.splice(new, 8, MAX_XF_INDENT.into());
        xf.take(new, INDENT);
    }
}
