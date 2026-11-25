//! The csv File Format (spec §9.4).

mod decoder;
mod infer;
mod reader;
mod tokenizer;

pub use reader::Reader;

use crate::error::{Error, ErrorKind, Result};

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
