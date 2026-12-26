//! What the encryptions of xls, xlsx and ods share (spec §9.5;
//! [MS-OFFCRYPTO] 2.3.2, 2.3.3): the errors, base64, keys, and for xls and xlsx
//! the passwords to try and the header of `CryptoAPI`.

use std::io;

use crate::le::get_u32;
use crate::{Error, ErrorKind, Result};

/// The password with which Excel encrypts a Workbook that has none of its
/// own, and which it tries without asking (spec §9.5).
pub(crate) const FIXED_PASSWORD: &str = "VelvetSweatshop";

/// The most rounds with which the fuzz target tries a password: a million
/// would take its whole time on one input (spec §12).
#[cfg(fuzzing)]
pub(crate) const FUZZ_ROUNDS: u32 = 1000;

/// The bytes of a block of AES.
pub(crate) const BLOCK: usize = 16;

/// What `open` makes of `password` or, if it does not open the Workbook, of
/// [`FIXED_PASSWORD`]; `format` is for the errors.
///
/// # Errors
///
/// [`ErrorKind::Encrypted`] if neither opens the Workbook,
/// [`ErrorKind::Io`] if `open` fails.
pub(crate) fn try_passwords<T>(
    format: &str,
    password: Option<&str>,
    mut open: impl FnMut(&str) -> io::Result<Option<T>>,
) -> Result<T> {
    for password in password.into_iter().chain([FIXED_PASSWORD]) {
        let opened = open(password)
            .map_err(|source| Error::io(format!("cannot decrypt the {format}"), source))?;
        if let Some(opened) = opened {
            return Ok(opened);
        }
    }
    Err(match password {
        Some(_) => Error::wrong_password(),
        None => missing_password(format),
    })
}

/// The [`ErrorKind::Encrypted`] error of an encrypted Workbook read without
/// a password.
pub(crate) fn missing_password(format: &str) -> Error {
    Error::new(
        ErrorKind::Encrypted,
        format!("the {format} is encrypted: reading it needs the password"),
    )
}

/// The [`ErrorKind::Encrypted`] error of an encryption that cellstream does
/// not know, for `reason`.
pub(crate) fn unknown(format: &str, reason: &str) -> Error {
    Error::new(
        ErrorKind::Encrypted,
        format!("the {format} is encrypted in a way that cellstream does not know: {reason}"),
    )
}

/// The bytes of `text` in UTF-16 little endian.
pub(crate) fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// An `EncryptionHeader` ([MS-OFFCRYPTO] 2.3.2) and its
/// `EncryptionVerifier` (2.3.3).
pub(crate) struct CryptoApi<'a> {
    pub(crate) flags: u32,
    pub(crate) algorithm: u32,
    pub(crate) hash: u32,
    pub(crate) key_bits: u32,
    pub(crate) salt: &'a [u8],
    /// 16 bytes, encrypted.
    pub(crate) verifier: &'a [u8],
    /// The encrypted hash of the verifier, and what follows it.
    pub(crate) verifier_hash: &'a [u8],
}

impl<'a> CryptoApi<'a> {
    /// `fAES` of the flags ([MS-OFFCRYPTO] 2.3.1).
    pub(crate) const AES: u32 = 0x20;

    /// Reads `data`, what follows the version in 2.3.4.5 and 2.3.5.1: a copy
    /// of the flags, the size of the header, the header and the verifier;
    /// `None` if it is cut short.
    pub(crate) fn parse(data: &'a [u8]) -> Option<Self> {
        let header_len = usize::try_from(get_u32(data, 4)?).ok()?;
        let (header, verifier) = data.get(8..)?.split_at_checked(header_len)?;
        Some(Self {
            flags: get_u32(header, 0)?,
            algorithm: get_u32(header, 8)?,
            hash: get_u32(header, 12)?,
            key_bits: get_u32(header, 16)?,
            salt: verifier.get(4..20)?,
            verifier: verifier.get(20..36)?,
            verifier_hash: verifier.get(40..)?,
        })
    }

    /// Whether the hash is SHA-1, the only one of 2.3.2.
    pub(crate) fn is_sha1(&self) -> bool {
        matches!(self.hash, 0 | 0x8004)
    }
}

/// New random bytes, for a key or a salt; `format` is for the error.
pub(crate) fn random<const N: usize>(format: &str) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|source| {
        Error::io(
            format!("cannot encrypt the {format}"),
            io::Error::other(source),
        )
    })?;
    Ok(bytes)
}

/// The bytes of `text`, an xsd:base64Binary, which can have white space;
/// `None` if it is not one.
pub(crate) fn base64(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut digits, mut padding) = (0_u32, 0_usize, 0_usize);
    for byte in text.bytes().filter(|byte| !byte.is_ascii_whitespace()) {
        let digit = match byte {
            b'=' => {
                padding += 1;
                continue;
            }
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        if padding > 0 {
            return None;
        }
        bits = bits << 6 | u32::from(digit);
        digits += 1;
        if digits % 4 != 1 {
            // The bits of the digit that do not fill a byte stay for the next.
            let left = [0, 6, 4, 2][digits % 4];
            bytes.push((bits >> left).to_le_bytes()[0]);
        }
    }
    let whole = (digits + padding).is_multiple_of(4) && padding <= 2;
    whole.then_some(bytes)
}

/// `bytes` as an xsd:base64Binary.
pub(crate) fn encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let word = chunk
            .iter()
            .fold(0_u32, |word, byte| word << 8 | u32::from(*byte));
        let word = word << (8 * (3 - chunk.len()));
        for at in 0..4 {
            let digit = (word >> (18 - 6 * at)).to_le_bytes()[0] & 63;
            text.push(if at <= chunk.len() {
                DIGITS[usize::from(digit)].into()
            } else {
                '='
            });
        }
    }
    text
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The password of the files that the tests encrypt.
    pub(crate) const PASSWORD: &str = "pàss€1";

    // RFC 4648 §10, and what is not base64.
    #[test]
    fn base64_vectors() {
        for (text, bytes) in [
            ("", &b""[..]),
            ("Zg==", b"f"),
            ("Zm8=", b"fo"),
            ("Zm9v", b"foo"),
            ("Zm9vYg==", b"foob"),
            ("Zm9v\n YmE=", b"fooba"),
            ("Zm9vYmFy", b"foobar"),
            ("+/+/", b"\xFB\xFF\xBF"),
        ] {
            assert_eq!(base64(text).as_deref(), Some(bytes), "{text}");
            assert_eq!(encode(bytes), text.replace("\n ", ""));
        }
        for text in ["Z", "Zg", "Zg=", "Zg=v", "Zm9v====", "Z===", "Zm-v", "é"] {
            assert_eq!(base64(text), None, "{text}");
        }
    }
}
