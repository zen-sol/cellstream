//! The `XFCRC` and `XFExt` records of an xls ([MS-XLS] 2.4.354, 2.4.355,
//! 2.5.108, 2.5.155; spec §5.3, §9.2): the exact colours and the indents
//! above 15 that Excel 2007 and later read and write besides the XF records.

use std::collections::BTreeMap;
use std::io::Read;

use super::record::{Record, kind};
use super::records::Records;
use super::stylesheet::{ENTRY_ESTIMATE, XF_SIZE};
use crate::error::fit;
use crate::le::{u16_at, u32_at};
use crate::memory::{Charge, MemoryBudget};
use crate::style::MAX_INDENT;
use crate::xlsx::ThemeColors;
use crate::{Color, Result};

/// The data of `XFCRC`: `FrtHeader`, `reserved`, `cxfs`, `crc`.
pub(super) const XF_CRC_SIZE: usize = 20;
pub(super) const CXFS_AT: usize = 14;
pub(super) const CRC_AT: usize = 16;
/// `ixfe` and `cexts` in `XFExt`, then `rgExt`.
pub(super) const IXFE_AT: usize = 14;
const CEXTS_AT: usize = 18;
const RG_EXT_AT: usize = 20;
/// `extType` and `cb` of an `ExtProp`, both counted in `cb`.
const EXT_PROP_HEADER: usize = 4;
/// [MS-XLS] 2.5.155: a `FullColorExt` with its `unused` bytes.
const FULL_COLOR_SIZE: usize = 16;

/// The `extType` of each property ([MS-XLS] 2.5.108).
pub(super) const FILL: u16 = 0x04;
pub(super) const FILL_BACKGROUND: u16 = 0x05;
pub(super) const GRADIENT: u16 = 0x06;
pub(super) const TOP: u16 = 0x07;
pub(super) const BOTTOM: u16 = 0x08;
pub(super) const LEFT: u16 = 0x09;
pub(super) const RIGHT: u16 = 0x0A;
pub(super) const DIAGONAL: u16 = 0x0B;
pub(super) const FONT: u16 = 0x0D;
pub(super) const FONT_SCHEME: u16 = 0x0E;
pub(super) const INDENT: u16 = 0x0F;
/// `xclrType` of an RGB colour ([MS-XLS] 2.5.155).
const XCLR_RGB: u16 = 2;

/// Where the colour of a property comes from ([MS-XLS] 2.5.155 `xclrType`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Source {
    Automatic,
    /// An `IcvXF`.
    Indexed(u32),
    Rgb(Color),
    /// The index of a theme colour in [`ThemeColors`].
    Theme(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ExtColor {
    pub(super) source: Source,
    /// `nTintShade`: -32767 to 32767 is the xlsx tint -1 to 1.
    pub(super) tint: i16,
}

/// The colours and the indent that the `XFExt` records give an XF; none
/// where they say nothing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct XfExtension {
    pub(super) fill: Option<ExtColor>,
    pub(super) top: Option<ExtColor>,
    pub(super) bottom: Option<ExtColor>,
    pub(super) left: Option<ExtColor>,
    pub(super) right: Option<ExtColor>,
    pub(super) diagonal: Option<ExtColor>,
    pub(super) font: Option<ExtColor>,
    pub(super) indent: Option<u8>,
}

#[derive(Default)]
pub(super) struct XfExtensions {
    /// The checksum of the XF records read so far.
    crc: u32,
    /// An `XFCRC` matched the XF records before it: the `XFExt` records
    /// after it count.
    checked: bool,
    xfs: BTreeMap<u16, XfExtension>,
    charge: Charge,
}

impl XfExtensions {
    /// Adds an XF record to the checksum.
    pub(super) fn add_xf(&mut self, xf: &[u8; XF_SIZE]) {
        self.crc = crc(self.crc, xf);
    }

    /// Reads the current record if it is an `XFCRC` or an `XFExt`, after
    /// `xfs` XF records; `false` for any other `kind`. A record or property
    /// that is malformed is ignored, so that the palette colour stays (user
    /// decision 10.6b).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if the colours do not fit;
    /// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) or
    /// [`ErrorKind::Io`](crate::ErrorKind::Io) if reading fails.
    pub(super) fn read<R: Read>(
        &mut self,
        kind: u16,
        xfs: usize,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        match kind {
            kind::XF_CRC => {
                let mut data = [0; XF_CRC_SIZE];
                if records.left() >= data.len() {
                    records.read(&mut data)?;
                    self.checked |= usize::from(u16_at(&data, CXFS_AT)) == xfs
                        && u32_at(&data, CRC_AT) == self.crc;
                }
            }
            kind::XF_EXT => {
                if self.checked {
                    // At most a record, 64 KiB: not worth the budget.
                    let mut data = vec![0; records.left()];
                    records.read(&mut data)?;
                    self.add(&data, budget)?;
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Takes the properties of the `XFExt` in `data`: of two for the same XF
    /// and property, the last wins.
    fn add(&mut self, data: &[u8], budget: &mut MemoryBudget) -> Result<()> {
        let Some(properties) = properties(data) else {
            return Ok(());
        };
        let ixfe = u16_at(data, IXFE_AT);
        if !self.xfs.contains_key(&ixfe) {
            self.charge.add(budget, ENTRY_ESTIMATE)?;
        }
        let xf = self.xfs.entry(ixfe).or_default();
        for (ext_type, data) in properties {
            let slot = match ext_type {
                FILL => &mut xf.fill,
                TOP => &mut xf.top,
                BOTTOM => &mut xf.bottom,
                LEFT => &mut xf.left,
                RIGHT => &mut xf.right,
                DIAGONAL => &mut xf.diagonal,
                FONT => &mut xf.font,
                INDENT => {
                    xf.indent = indent(data).or(xf.indent);
                    continue;
                }
                _ => continue,
            };
            *slot = full_color(data).or(*slot);
        }
        Ok(())
    }

    /// What the records say of the XF record `index`.
    pub(super) fn of(&self, index: usize) -> XfExtension {
        u16::try_from(index)
            .ok()
            .and_then(|index| self.xfs.get(&index))
            .copied()
            .unwrap_or_default()
    }

    /// The records leave the Memory Budget.
    pub(super) fn clear(&mut self, budget: &mut MemoryBudget) {
        self.xfs.clear();
        self.charge.clear(budget);
    }
}

/// What an XF being written cannot hold exactly: the colours outside the
/// palette and an indent above 15.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(super) struct Exact {
    pub(super) fill: Option<Color>,
    pub(super) top: Option<Color>,
    pub(super) bottom: Option<Color>,
    pub(super) left: Option<Color>,
    pub(super) right: Option<Color>,
    pub(super) diagonal: Option<Color>,
    pub(super) font: Option<Color>,
    pub(super) indent: Option<u8>,
}

/// The data of the properties of an `XFExt` by `extType`.
pub(super) type Properties = BTreeMap<u16, Vec<u8>>;

impl Exact {
    pub(super) fn properties(&self) -> Properties {
        let colors = [
            (FILL, self.fill),
            (TOP, self.top),
            (BOTTOM, self.bottom),
            (LEFT, self.left),
            (RIGHT, self.right),
            (DIAGONAL, self.diagonal),
            (FONT, self.font),
        ];
        let full_color = |(ext_type, color): (u16, Option<Color>)| {
            let [r, g, b] = color.map(|color| [color.r(), color.g(), color.b()])?;
            // A FullColorExt: `xclrType`, `nTintShade`, the colour, `unused`.
            let mut data = u32::from(XCLR_RGB).to_le_bytes().to_vec();
            data.extend([r, g, b, 0xFF]);
            data.extend([0; 8]);
            Some((ext_type, data))
        };
        let mut properties: Properties = colors.into_iter().filter_map(full_color).collect();
        if let Some(indent) = self.indent {
            properties.insert(INDENT, u16::from(indent).to_le_bytes().to_vec());
        }
        properties
    }
}

/// The `XFCRC` of the XF records whose data are `xfs`.
pub(super) fn xf_crc_record<'a>(xfs: impl Iterator<Item = &'a [u8]>) -> Record {
    let (count, crc) = xfs.fold((0, 0), |(count, value), xf| (count + 1, crc(value, xf)));
    future_record(kind::XF_CRC).u16(count).u32(crc)
}

/// The `XFExt` of the XF record `ixfe`; without properties if the XF is
/// already exact.
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`](crate::ErrorKind::LimitExceeded) for a
/// property past the 2 bytes of its size.
pub(super) fn xf_ext_record(ixfe: u16, properties: &Properties) -> Result<Record> {
    let mut record = future_record(kind::XF_EXT)
        .u16(ixfe)
        .u16(0)
        .u16(fit(properties.len(), "cexts")?);
    for (ext_type, data) in properties {
        let cb = fit(EXT_PROP_HEADER + data.len(), "cb")?;
        record = record.u16(*ext_type).u16(cb).bytes(data);
    }
    Ok(record)
}

/// A record of `kind` with its `FrtHeader` ([MS-XLS] 2.5.135) and the
/// reserved bytes after it.
fn future_record(kind: u16) -> Record {
    Record::new(kind).u16(kind).bytes(&[0; 12])
}

/// The `extType` and data of each `ExtProp` of an `XFExt`; none unless
/// `cexts` of them fill it, as Excel wants.
pub(super) fn properties(data: &[u8]) -> Option<Vec<(u16, &[u8])>> {
    let mut rest = data.get(RG_EXT_AT..)?;
    let count = u16_at(data, CEXTS_AT);
    let mut properties = Vec::new();
    for _ in 0..count {
        let (header, tail) = rest.split_at_checked(EXT_PROP_HEADER)?;
        let size = usize::from(u16_at(header, 2)).checked_sub(EXT_PROP_HEADER)?;
        let (value, tail) = tail.split_at_checked(size)?;
        properties.push((u16_at(header, 0), value));
        rest = tail;
    }
    rest.is_empty().then_some(properties)
}

/// The level of indent of [MS-XLS] 2.5.108 `extType` 0x000F; none if it is
/// cut short or above 250, with which Excel does not open the file.
fn indent(data: &[u8]) -> Option<u8> {
    let level = u16_at(data.get(..2)?, 0);
    u8::try_from(level)
        .ok()
        .filter(|&level| level <= MAX_INDENT)
}

/// The colour of a `FullColorExt`; none if it is cut short or names a type
/// or theme colour that does not exist.
fn full_color(data: &[u8]) -> Option<ExtColor> {
    let data = data.get(..FULL_COLOR_SIZE)?;
    let value = u32_at(data, 4);
    let source = match u16_at(data, 0) {
        // xclrType 0 is automatic, 4 is "not set": Excel shows automatic.
        0 | 4 => Source::Automatic,
        1 => Source::Indexed(value),
        // LongRGBA: the alpha does not count.
        XCLR_RGB => {
            let [r, g, b, _] = value.to_le_bytes();
            Source::Rgb(Color::rgb(r, g, b))
        }
        3 => Source::Theme(
            usize::try_from(value)
                .ok()
                .filter(|&theme| theme < ThemeColors::default().len())?,
        ),
        _ => return None,
    };
    let tint = i16::from_le_bytes([data[2], data[3]]);
    Some(ExtColor { source, tint })
}

/// [MS-OSHARED] 2.4.3 `MsoCrc32Compute`, from the value `crc`.
pub(super) fn crc(crc: u32, data: &[u8]) -> u32 {
    data.iter().fold(crc, |crc, &byte| {
        let [top, ..] = crc.to_be_bytes();
        (crc << 8) ^ CRC_CACHE[usize::from(top ^ byte)]
    })
}

/// [MS-OSHARED] 2.4.3.1: the cache keeps the low 16 bits of each value.
const CRC_CACHE: [u32; 256] = {
    let mut cache = [0; 256];
    let mut index = 0;
    let mut value_of_index = 0_u32;
    while index < cache.len() {
        let mut value = value_of_index << 24;
        let mut bit = 0;
        while bit < 8 {
            let high = value & 0x8000_0000 != 0;
            value <<= 1;
            if high {
                value ^= 0xAF;
            }
            bit += 1;
        }
        cache[index] = value & 0xFFFF;
        index += 1;
        value_of_index += 1;
    }
    cache
};
