//! The csv File Format (spec §9.4).

mod decoder;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the csv writer from sub-part 5.12")
)]
mod encoder;
mod infer;
mod reader;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the csv writer from sub-part 5.12")
)]
mod text;
mod tokenizer;
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by the csv writer from sub-part 5.12")
)]
mod value;

pub use reader::Reader;

use crate::error::{Error, ErrorKind, Result};

/// The encoding of the BOM at the start of `bytes`, and its length (spec
/// §9.4). UTF-32LE before UTF-16LE: FF FE 00 00 is the BOM of UTF-32LE, not
/// that of UTF-16LE followed by U+0000.
pub(crate) fn bom_of(bytes: &[u8]) -> Option<(Encoding, usize)> {
    match bytes {
        [0xEF, 0xBB, 0xBF, ..] => Some((Encoding::Whatwg(encoding_rs::UTF_8), 3)),
        [0x00, 0x00, 0xFE, 0xFF, ..] => Some((Encoding::Utf32 { big_endian: true }, 4)),
        [0xFF, 0xFE, 0x00, 0x00, ..] => Some((Encoding::Utf32 { big_endian: false }, 4)),
        [0xFE, 0xFF, ..] => Some((Encoding::Whatwg(encoding_rs::UTF_16BE), 2)),
        [0xFF, 0xFE, ..] => Some((Encoding::Whatwg(encoding_rs::UTF_16LE), 2)),
        _ => None,
    }
}

/// The encoding of a csv: one of WHATWG Encoding, or one of our UTF-32
/// (spec §9.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Encoding {
    /// An encoding of WHATWG, through `encoding_rs`.
    Whatwg(&'static encoding_rs::Encoding),
    /// UTF-32, little-endian or big-endian.
    Utf32 { big_endian: bool },
}

impl Encoding {
    /// The encoding of a label: a WHATWG label other than those of the
    /// replacement encoding, or `utf-32` (little-endian, as `utf-16`),
    /// `utf-32le` or `utf-32be`, matched as WHATWG matches (spec §9.4;
    /// WHATWG Encoding 4.2 Names and labels).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for any other label.
    pub(crate) fn for_label(label: &str) -> Result<Self> {
        if let Some(encoding) = encoding_rs::Encoding::for_label_no_replacement(label.as_bytes()) {
            return Ok(Self::Whatwg(encoding));
        }
        let trimmed = label.trim_matches(['\t', '\n', '\x0C', '\r', ' ']);
        if trimmed.eq_ignore_ascii_case("utf-32") || trimmed.eq_ignore_ascii_case("utf-32le") {
            Ok(Self::Utf32 { big_endian: false })
        } else if trimmed.eq_ignore_ascii_case("utf-32be") {
            Ok(Self::Utf32 { big_endian: true })
        } else {
            Err(Error::new(
                ErrorKind::Usage,
                format!("the csv encoding {label:?} is not a supported label"),
            ))
        }
    }

    /// `true` for UTF-8, UTF-16 and UTF-32, the encodings with a BOM.
    pub(crate) fn is_unicode(self) -> bool {
        match self {
            Self::Whatwg(encoding) => [
                encoding_rs::UTF_8,
                encoding_rs::UTF_16LE,
                encoding_rs::UTF_16BE,
            ]
            .contains(&encoding),
            Self::Utf32 { .. } => true,
        }
    }

    /// The name of the encoding, for the messages.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Whatwg(encoding) => encoding.name(),
            Self::Utf32 { big_endian: false } => "UTF-32LE",
            Self::Utf32 { big_endian: true } => "UTF-32BE",
        }
    }
}
