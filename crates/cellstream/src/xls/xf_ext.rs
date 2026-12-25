//! The `XFCRC` and `XFExt` records of an xls when reading ([MS-XLS] 2.4.354,
//! 2.4.355, 2.5.108, 2.5.155; spec §9.2): the exact colours and the indents
//! above 15 that Excel 2007 and later write besides the XF records.

use std::collections::BTreeMap;
use std::io::Read;

use super::record::kind;
use super::records::Records;
use super::stylesheet::{ENTRY_ESTIMATE, XF_SIZE};
use crate::le::{u16_at, u32_at};
use crate::memory::{Charge, MemoryBudget};
use crate::style::MAX_INDENT;
use crate::xlsx::ThemeColors;
use crate::{Color, Result};

/// The data of `XFCRC`: `FrtHeader`, `reserved`, `cxfs`, `crc`.
const XF_CRC_SIZE: usize = 20;
const CXFS_AT: usize = 14;
const CRC_AT: usize = 16;
/// `ixfe` and `cexts` in `XFExt`, then `rgExt`.
const IXFE_AT: usize = 14;
const CEXTS_AT: usize = 18;
const RG_EXT_AT: usize = 20;
/// `extType` and `cb` of an `ExtProp`, both counted in `cb`.
const EXT_PROP_HEADER: usize = 4;
/// [MS-XLS] 2.5.155: a `FullColorExt` with its `unused` bytes.
const FULL_COLOR_SIZE: usize = 16;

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
                0x04 => &mut xf.fill,
                0x07 => &mut xf.top,
                0x08 => &mut xf.bottom,
                0x09 => &mut xf.left,
                0x0A => &mut xf.right,
                0x0B => &mut xf.diagonal,
                0x0D => &mut xf.font,
                0x0F => {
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

/// The `extType` and data of each `ExtProp` of an `XFExt`; none unless
/// `cexts` of them fill it, as Excel wants.
fn properties(data: &[u8]) -> Option<Vec<(u16, &[u8])>> {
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
        2 => {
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
