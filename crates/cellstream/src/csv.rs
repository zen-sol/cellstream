//! The csv File Format (spec §9.4).

mod decoder;
mod editor;
mod encoder;
mod infer;
mod reader;
mod text;
mod tokenizer;
mod value;
mod writer;

pub(crate) use text::{Text, looks_like_formula};
pub(crate) use value::value_text;

pub use editor::Editor;
pub use reader::Reader;
pub use writer::Writer;

use crate::error::{Error, ErrorKind, Result};

/// 2^53: every integer up to it in absolute value is an exact `f64`, so
/// Type Inference reads a whole number beyond it as a String, and the
/// writer gives such a Number an exponent (spec §9.4, Q6 and 5.11). The
/// PHP Binding gives a PHP `int` within it (§7.1).
pub const MAX_EXACT_INTEGER: u64 = 1 << 53;

/// The encoding of the BOM at the start of `bytes`, and its length (spec
/// §9.4). UTF-32LE before UTF-16LE: FF FE 00 00 is the BOM of UTF-32LE, not
/// that of UTF-16LE followed by U+0000.
pub(crate) fn bom_of(bytes: &[u8]) -> Option<(Encoding, usize)> {
    [
        Encoding::Whatwg(encoding_rs::UTF_8),
        Encoding::Utf32 { big_endian: true },
        Encoding::Utf32 { big_endian: false },
        Encoding::Whatwg(encoding_rs::UTF_16BE),
        Encoding::Whatwg(encoding_rs::UTF_16LE),
    ]
    .into_iter()
    .find_map(|encoding| {
        let bom = encoding.bom()?;
        bytes.starts_with(bom).then_some((encoding, bom.len()))
    })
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

    /// The BOM of UTF-8, UTF-16 and UTF-32, the encodings with one (spec
    /// §9.4).
    pub(crate) fn bom(self) -> Option<&'static [u8]> {
        match self {
            Self::Whatwg(encoding) if encoding == encoding_rs::UTF_8 => Some(b"\xEF\xBB\xBF"),
            Self::Whatwg(encoding) if encoding == encoding_rs::UTF_16LE => Some(b"\xFF\xFE"),
            Self::Whatwg(encoding) if encoding == encoding_rs::UTF_16BE => Some(b"\xFE\xFF"),
            Self::Whatwg(_) => None,
            Self::Utf32 { big_endian: false } => Some(b"\xFF\xFE\x00\x00"),
            Self::Utf32 { big_endian: true } => Some(b"\x00\x00\xFE\xFF"),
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
