//! The raw layer of BIFF8: records and the string structures inside them.

use std::io::{self, Write};

use crate::Result;
use crate::error::fit;

/// The most data bytes in one record ([MS-XLS] 2.1.4 Record).
pub(crate) const MAX_DATA: usize = 8224;

/// Record types ([MS-XLS] 2.3 Record Enumeration); each name is the record
/// of the same name in [MS-XLS] 2.4.
pub(crate) mod kind {
    pub const FORMULA: u16 = 0x0006;
    pub const EOF: u16 = 0x000A;
    pub const CALC_COUNT: u16 = 0x000C;
    pub const CALC_MODE: u16 = 0x000D;
    pub const RECALC_ID: u16 = 0x01C1;
    pub const CALC_PRECISION: u16 = 0x000E;
    pub const CALC_REF_MODE: u16 = 0x000F;
    pub const CALC_DELTA: u16 = 0x0010;
    pub const CALC_ITER: u16 = 0x0011;
    pub const PROTECT: u16 = 0x0012;
    pub const PASSWORD: u16 = 0x0013;
    pub const HEADER: u16 = 0x0014;
    pub const FOOTER: u16 = 0x0015;
    pub const EXTERN_SHEET: u16 = 0x0017;
    pub const LBL: u16 = 0x0018;
    pub const WIN_PROTECT: u16 = 0x0019;
    pub const NOTE: u16 = 0x001C;
    pub const DATE_1904: u16 = 0x0022;
    pub const EXTERN_NAME: u16 = 0x0023;
    pub const PRINT_ROW_COL: u16 = 0x002A;
    pub const PRINT_GRID: u16 = 0x002B;
    pub const FILE_PASS: u16 = 0x002F;
    pub const RRD_HEAD: u16 = 0x0138;
    pub const USR_EXCL: u16 = 0x0194;
    pub const FILE_LOCK: u16 = 0x0195;
    pub const RRD_INFO: u16 = 0x0196;
    pub const FONT: u16 = 0x0031;
    pub const CONTINUE: u16 = 0x003C;
    pub const WINDOW1: u16 = 0x003D;
    pub const BACKUP: u16 = 0x0040;
    pub const PANE: u16 = 0x0041;
    pub const CODE_PAGE: u16 = 0x0042;
    pub const D_CON_REF: u16 = 0x0051;
    pub const D_CON_NAME: u16 = 0x0052;
    pub const D_CON_BIN: u16 = 0x01B5;
    pub const D_CONN: u16 = 0x0876;
    pub const DEF_COL_WIDTH: u16 = 0x0055;
    pub const WRITE_ACCESS: u16 = 0x005C;
    pub const OBJ: u16 = 0x005D;
    pub const CALC_SAVE_RECALC: u16 = 0x005F;
    pub const COL_INFO: u16 = 0x007D;
    pub const GUTS: u16 = 0x0080;
    pub const WS_BOOL: u16 = 0x0081;
    pub const GRID_SET: u16 = 0x0082;
    pub const H_CENTER: u16 = 0x0083;
    pub const V_CENTER: u16 = 0x0084;
    pub const BOUND_SHEET8: u16 = 0x0085;
    pub const COUNTRY: u16 = 0x008C;
    pub const HIDE_OBJ: u16 = 0x008D;
    pub const PALETTE: u16 = 0x0092;
    pub const DX_GCOL: u16 = 0x0099;
    pub const FEATURE11: u16 = 0x0872;
    pub const FEATURE12: u16 = 0x0878;
    pub const CF12: u16 = 0x087A;
    pub const XF_CRC: u16 = 0x087C;
    pub const XF_EXT: u16 = 0x087D;
    pub const CONTINUE_FRT12: u16 = 0x087F;
    pub const THEME: u16 = 0x0896;
    pub const SETUP: u16 = 0x00A1;
    pub const SX_VIEW: u16 = 0x00B0;
    pub const MUL_RK: u16 = 0x00BD;
    pub const MUL_BLANK: u16 = 0x00BE;
    pub const MMS: u16 = 0x00C1;
    pub const RSTRING: u16 = 0x00D6;
    pub const DB_CELL: u16 = 0x00D7;
    pub const BOOK_BOOL: u16 = 0x00DA;
    pub const XF: u16 = 0x00E0;
    pub const INTERFACE_HDR: u16 = 0x00E1;
    pub const INTERFACE_END: u16 = 0x00E2;
    pub const MERGE_CELLS: u16 = 0x00E5;
    pub const MSO_DRAWING_GROUP: u16 = 0x00EB;
    pub const MSO_DRAWING: u16 = 0x00EC;
    pub const SX_STRING: u16 = 0x00CD;
    pub const SX_TBL: u16 = 0x00D0;
    pub const SX_TB_RG_IITM: u16 = 0x00D1;
    pub const SX_TB_PG: u16 = 0x00D2;
    pub const SX_STREAM_ID: u16 = 0x00D5;
    pub const DB_OR_PARAM_QRY: u16 = 0x00DC;
    pub const SXVS: u16 = 0x00E3;
    pub const SX_ADDL: u16 = 0x0864;
    pub const SX_EX: u16 = 0x00F1;
    pub const SX_VIEW_LINK: u16 = 0x0858;
    pub const TX_O: u16 = 0x01B6;
    pub const H_LINK: u16 = 0x01B8;
    pub const CONTINUE_FRT: u16 = 0x0812;
    pub const RTD: u16 = 0x0813;
    pub const NAME_PUBLISH: u16 = 0x0893;
    pub const NAME_CMT: u16 = 0x0894;
    pub const NAME_FN_GRP12: u16 = 0x0899;
    pub const USER_BVIEW: u16 = 0x01A9;
    pub const BRAI: u16 = 0x1051;
    pub const GEL_FRAME: u16 = 0x1066;
    pub const HF_PICTURE: u16 = 0x0866;
    pub const BK_HIM: u16 = 0x00E9;
    pub const SST: u16 = 0x00FC;
    pub const LABEL_SST: u16 = 0x00FD;
    pub const EXT_SST: u16 = 0x00FF;
    pub const RR_TAB_ID: u16 = 0x013D;
    pub const USES_ELFS: u16 = 0x0160;
    pub const DSF: u16 = 0x0161;
    pub const SUP_BOOK: u16 = 0x01AE;
    pub const PROT4_REV: u16 = 0x01AF;
    pub const CF: u16 = 0x01B1;
    pub const REFRESH_ALL: u16 = 0x01B7;
    pub const PROT4_REV_PASS: u16 = 0x01BC;
    pub const DV: u16 = 0x01BE;
    pub const DIMENSIONS: u16 = 0x0200;
    pub const BLANK: u16 = 0x0201;
    pub const NUMBER: u16 = 0x0203;
    pub const LABEL: u16 = 0x0204;
    pub const BOOL_ERR: u16 = 0x0205;
    pub const STRING: u16 = 0x0207;
    pub const ROW: u16 = 0x0208;
    pub const INDEX: u16 = 0x020B;
    pub const ARRAY: u16 = 0x0221;
    pub const DEFAULT_ROW_HEIGHT: u16 = 0x0225;
    pub const TABLE: u16 = 0x0236;
    pub const WINDOW2: u16 = 0x023E;
    pub const RK: u16 = 0x027E;
    pub const STYLE: u16 = 0x0293;
    pub const FORMAT: u16 = 0x041E;
    pub const SHR_FMLA: u16 = 0x04BC;
    pub const BOF: u16 = 0x0809;
}

/// One record: its type and its data, at most [`MAX_DATA`] bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) kind: u16,
    pub(crate) data: Vec<u8>,
}

impl Record {
    pub(crate) fn new(kind: u16) -> Self {
        Self {
            kind,
            data: Vec::new(),
        }
    }

    /// The bytes of the record in the stream: header and data.
    pub(crate) fn len(&self) -> u64 {
        4 + self.data.len() as u64
    }

    #[must_use]
    pub(crate) fn u8(mut self, value: u8) -> Self {
        self.data.push(value);
        self
    }

    #[must_use]
    pub(crate) fn u16(mut self, value: u16) -> Self {
        self.data.extend(value.to_le_bytes());
        self
    }

    #[must_use]
    pub(crate) fn u32(mut self, value: u32) -> Self {
        self.data.extend(value.to_le_bytes());
        self
    }

    #[must_use]
    pub(crate) fn f64(mut self, value: f64) -> Self {
        self.data.extend(value.to_le_bytes());
        self
    }

    #[must_use]
    pub(crate) fn bytes(mut self, bytes: &[u8]) -> Self {
        self.data.extend(bytes);
        self
    }

    /// Writes the header ([MS-XLS] 2.1.4: type, then size) and the data.
    pub(crate) fn write_to(&self, out: &mut (impl Write + ?Sized)) -> io::Result<()> {
        debug_assert!(self.data.len() <= MAX_DATA, "record over 8224 bytes");
        out.write_all(&self.kind.to_le_bytes())?;
        let size = u16::try_from(self.data.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "record over 65,535 bytes"))?;
        out.write_all(&size.to_le_bytes())?;
        out.write_all(&self.data)
    }
}

/// The characters of a string as BIFF8 stores them: one byte each when all
/// UTF-16 code units are at most 0xFF (`fHighByte` 0), otherwise two.
pub(crate) struct Chars {
    pub(crate) high_byte: bool,
    pub(crate) count: usize,
    pub(crate) bytes: Vec<u8>,
}

impl Chars {
    pub(crate) fn new(text: &str) -> Self {
        let high_byte = text.encode_utf16().any(|unit| unit > 0xFF);
        let mut bytes = Vec::with_capacity(text.len());
        let mut count = 0;
        for unit in text.encode_utf16() {
            count += 1;
            if high_byte {
                bytes.extend(unit.to_le_bytes());
            } else {
                bytes.push(u8::try_from(unit).unwrap_or(b'?'));
            }
        }
        Self {
            high_byte,
            count,
            bytes,
        }
    }

    /// Bytes per character.
    pub(crate) fn width(&self) -> usize {
        if self.high_byte { 2 } else { 1 }
    }
}

/// [MS-XLS] 2.5.294 `XLUnicodeString`: `cch` on 2 bytes, `fHighByte`, the
/// characters. The caller checks that `text` has at most 65,535 units.
pub(crate) fn xl_unicode_string(text: &str) -> Result<Vec<u8>> {
    let chars = Chars::new(text);
    let mut out = Vec::with_capacity(3 + chars.bytes.len());
    out.extend(fit::<u16, _>(chars.count, "cch")?.to_le_bytes());
    out.push(u8::from(chars.high_byte));
    out.extend(chars.bytes);
    Ok(out)
}

/// [MS-XLS] 2.5.240 `ShortXLUnicodeString`, always with double-byte
/// characters: `cch` on 1 byte, `fHighByte` 1, UTF-16. The caller checks
/// that `text` has at most 255 units.
pub(crate) fn short_xl_unicode_string(text: &str) -> Result<Vec<u8>> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut out = Vec::with_capacity(2 + 2 * units.len());
    out.push(fit(units.len(), "cch")?);
    out.push(1);
    for unit in units {
        out.extend(unit.to_le_bytes());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // [MS-XLS] 2.1.4: type, size, data, little-endian.
    #[test]
    fn record_header_is_type_then_size() {
        let record = Record::new(kind::BOF).u16(0x0600).u8(7);
        let mut bytes = Vec::new();
        record.write_to(&mut bytes).unwrap();
        assert_eq!(bytes, [0x09, 0x08, 0x03, 0x00, 0x00, 0x06, 0x07]);
        assert_eq!(record.len(), 7);
    }

    // [MS-XLS] 2.5.294: compressed when every unit fits a byte.
    #[test]
    fn xl_unicode_string_compressed() {
        assert_eq!(xl_unicode_string("Aè").unwrap(), [2, 0, 0, b'A', 0xE8]);
        assert_eq!(xl_unicode_string("").unwrap(), [0, 0, 0]);
    }

    // [MS-XLS] 2.5.294 XLUnicodeString: `fHighByte` 1 for UTF-16 units.
    #[test]
    fn xl_unicode_string_double_byte() {
        assert_eq!(
            xl_unicode_string("A€").unwrap(),
            [2, 0, 1, b'A', 0, 0xAC, 0x20]
        );
        // An emoji is two UTF-16 units.
        assert_eq!(xl_unicode_string("😀").unwrap()[..3], [2, 0, 1]);
    }

    // [MS-XLS] 2.5.240 with fHighByte 1, as Font.fontName requires.
    #[test]
    fn short_xl_unicode_string_is_double_byte() {
        assert_eq!(
            short_xl_unicode_string("Ab").unwrap(),
            [2, 1, b'A', 0, b'b', 0]
        );
    }
}
