//! The decryption of an xls when reading (spec §9.5; [MS-XLS] 2.2.10 and
//! 2.4.117 `FilePass`; [MS-OFFCRYPTO] 2.3.5 RC4 `CryptoAPI`, 2.3.6 RC4,
//! 2.3.7 XOR): a layer of bytes between the Workbook stream and its records.

use std::io::{self, Read, Seek, SeekFrom};

use encoding_rs::{
    BIG5, EUC_KR, Encoding, GBK, SHIFT_JIS, WINDOWS_874, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252,
    WINDOWS_1253, WINDOWS_1254, WINDOWS_1255, WINDOWS_1256, WINDOWS_1257, WINDOWS_1258,
};
use md5::Md5;
use rc4::{KeyInit, Rc4, StreamCipher};
use sha1::{Digest, Sha1};
use subtle::ConstantTimeEq;

use super::record::kind;
use crate::encryption::{CryptoApi, FIXED_PASSWORD, try_passwords, unknown, utf16};
use crate::le::{get_u16, get_u32};
use crate::{Error, ErrorKind, Result};

/// [MS-XLS] 2.2.10: RC4 starts again with a new key every 1,024 bytes of
/// the stream.
const BLOCK: usize = 1024;

/// The longest password of the XOR obfuscation, in bytes ([MS-OFFCRYPTO]
/// 2.3.7.2); Excel refuses a longer one, even if it starts with the right
/// one.
const MAX_XOR_PASSWORD: usize = 15;

/// The ANSI code pages of Windows. An xls does not say which one its
/// password was converted with for the XOR obfuscation.
const ANSI: [&Encoding; 14] = [
    WINDOWS_1252,
    WINDOWS_1250,
    WINDOWS_1251,
    WINDOWS_1253,
    WINDOWS_1254,
    WINDOWS_1255,
    WINDOWS_1256,
    WINDOWS_1257,
    WINDOWS_1258,
    WINDOWS_874,
    SHIFT_JIS,
    GBK,
    EUC_KR,
    BIG5,
];

/// The cipher of an xls, with the key of its password.
pub(super) enum Cipher {
    Rc4 {
        key: Rc4Key,
        /// The cipher of the last block used, its number and how many of
        /// its bytes are used.
        block: Option<(u32, usize, Box<Rc4>)>,
        /// The Document Properties are in [`ENCRYPTION_STREAM`].
        properties: bool,
    },
    Xor([u8; 16]),
}

/// What the RC4 key of each block comes from.
#[derive(Clone)]
pub(super) enum Rc4Key {
    /// [MS-OFFCRYPTO] 2.3.6.2.
    Md5([u8; 5]),
    /// [MS-OFFCRYPTO] 2.3.5.2, with the length of the key in bytes.
    Sha1([u8; 20], usize),
}

impl Rc4Key {
    /// [MS-OFFCRYPTO] 2.3.6.2.
    fn md5(salt: &[u8], password: &str) -> Self {
        let hash = Md5::digest(utf16(password));
        let mut salted = Md5::new();
        for _ in 0..16 {
            salted.update(&hash[..5]);
            salted.update(salt);
        }
        let hash = salted.finalize();
        Self::Md5([hash[0], hash[1], hash[2], hash[3], hash[4]])
    }

    /// [MS-OFFCRYPTO] 2.3.5.2.
    fn sha1(salt: &[u8], password: &str, len: usize) -> Self {
        let hash = Sha1::new().chain_update(salt).chain_update(utf16(password));
        Self::Sha1(hash.finalize().into(), len)
    }

    fn cipher(&self, block: u32) -> io::Result<Rc4> {
        let block = block.to_le_bytes();
        match self {
            Self::Md5(hash) => {
                let key = Md5::new().chain_update(hash).chain_update(block).finalize();
                Rc4::new_from_slice(&key)
            }
            Self::Sha1(hash, len) => {
                let hash = Sha1::new()
                    .chain_update(hash)
                    .chain_update(block)
                    .finalize();
                let mut key = [0; 16];
                key[..*len].copy_from_slice(&hash[..*len]);
                // A key of 40 bits has 88 zero bits after it.
                Rc4::new_from_slice(if *len == 5 { &key } else { &key[..*len] })
            }
        }
        .map_err(io::Error::other)
    }

    /// Whether `encrypted`, a verifier of 16 bytes and then its hash, is
    /// what this key gives.
    fn verifies(&self, encrypted: &[u8]) -> io::Result<bool> {
        let mut clear = encrypted.to_vec();
        self.cipher(0)?.apply_keystream(&mut clear);
        let (verifier, hash) = clear.split_at(16);
        Ok(match self {
            Self::Md5(_) => Md5::digest(verifier).ct_eq(hash),
            Self::Sha1(..) => Sha1::digest(verifier).ct_eq(hash),
        }
        .into())
    }
}

impl Cipher {
    /// Decrypts `bytes`, at `position` of the stream, of a record of `size`
    /// bytes.
    fn apply(&mut self, position: u64, size: usize, bytes: &mut [u8]) -> io::Result<()> {
        match self {
            // [MS-OFFCRYPTO] 2.3.7.3. Where the array starts is not in the
            // specifications: seen in a file, and in how Excel reads others.
            Self::Xor(array) => {
                let start = usize::try_from(position % 16).map_err(io::Error::other)? + size;
                for (at, byte) in bytes.iter_mut().enumerate() {
                    *byte = (*byte ^ array[(start + at) % 16]).rotate_right(5);
                }
            }
            Self::Rc4 { key, block, .. } => {
                let (mut position, mut bytes) = (position, bytes);
                while !bytes.is_empty() {
                    let (number, at) = (position / BLOCK as u64, position % BLOCK as u64);
                    let number = u32::try_from(number).map_err(io::Error::other)?;
                    let at = usize::try_from(at).map_err(io::Error::other)?;
                    let (used, cipher) = match block {
                        Some((last, used, cipher)) if *last == number && *used <= at => {
                            (used, cipher)
                        }
                        _ => {
                            let cipher = Box::new(key.cipher(number)?);
                            let (_, used, cipher) = block.insert((number, 0, cipher));
                            (used, cipher)
                        }
                    };
                    // What is in clear before `at` uses the key too.
                    cipher.apply_keystream(&mut [0; BLOCK][..at - *used]);
                    let (now, rest) = bytes.split_at_mut(bytes.len().min(BLOCK - at));
                    cipher.apply_keystream(now);
                    *used = at + now.len();
                    position += now.len() as u64;
                    bytes = rest;
                }
            }
        }
        Ok(())
    }
}

/// The cipher of the `FilePass` record that has `data`, with `password` or
/// with the one that Excel tries without asking; `true` for that one, which
/// protects nothing.
///
/// # Errors
///
/// [`ErrorKind::Encrypted`] if neither opens the Workbook, or if cellstream
/// does not know the encryption.
pub(super) fn cipher(data: &[u8], password: Option<&str>) -> Result<(Cipher, bool)> {
    let encryption = Encryption::parse(data).map_err(|reason| unknown("xls", &reason))?;
    try_passwords("xls", password, |password| {
        let cipher = encryption.open(password)?;
        Ok(cipher.map(|cipher| (cipher, password == FIXED_PASSWORD)))
    })
}

/// Reads `data` as a `FilePass` record and tries a password on it (spec §12).
#[cfg(fuzzing)]
pub(crate) fn fuzz_file_pass(data: &[u8]) {
    let _ = cipher(data, Some("a"));
}

/// What a `FilePass` record says.
enum Encryption<'a> {
    /// `key` and `verificationBytes` ([MS-XLS] 2.5.343), 4 bytes.
    Xor(&'a [u8]),
    /// The salt, then the encrypted verifier and its hash.
    Rc4 { salt: &'a [u8], verifier: &'a [u8] },
    /// The same, with the length of the key in bytes.
    CryptoApi {
        salt: &'a [u8],
        verifier: [u8; 36],
        key_len: usize,
        /// The Document Properties are encrypted too.
        properties: bool,
    },
}

impl<'a> Encryption<'a> {
    /// Reads `data`; the error is why cellstream does not know it.
    fn parse(data: &'a [u8]) -> std::result::Result<Self, String> {
        const CUT: &str = "its FilePass record is cut short";
        let word = |at| get_u16(data, at).ok_or(CUT);
        match word(0)? {
            0 => Ok(Self::Xor(data.get(2..6).ok_or(CUT)?)),
            1 => match (word(2)?, word(4)?) {
                (1, 1) => Ok(Self::Rc4 {
                    salt: data.get(6..22).ok_or(CUT)?,
                    verifier: data.get(22..54).ok_or(CUT)?,
                }),
                (2..=4, 2) => Self::crypto_api(data).ok_or(CUT)?,
                (major, minor) => Err(format!("version {major}.{minor} of RC4")),
            },
            other => Err(format!("type {other}")),
        }
    }

    /// [MS-OFFCRYPTO] 2.3.5.1; `None` if `data` is cut short.
    fn crypto_api(data: &'a [u8]) -> Option<std::result::Result<Self, String>> {
        const DOC_PROPS_IN_CLEAR: u32 = 0x08;
        let header = CryptoApi::parse(data.get(6..)?)?;
        let (algorithm, key_bits) = (header.algorithm, header.key_bits);
        let rc4 = algorithm == 0x6801 || (algorithm == 0 && header.flags & CryptoApi::AES == 0);
        if !rc4 || !header.is_sha1() {
            let hash = header.hash;
            return Some(Err(format!("algorithms {algorithm:#x} and {hash:#x}")));
        }
        let key_len = match key_bits {
            0 => 5,
            40..=128 if key_bits % 8 == 0 => key_bits as usize / 8,
            _ => return Some(Err(format!("a key of {key_bits} bits"))),
        };
        let mut verifier = [0; 36];
        verifier[..16].copy_from_slice(header.verifier);
        verifier[16..].copy_from_slice(header.verifier_hash.get(..20)?);
        Some(Ok(Self::CryptoApi {
            salt: header.salt,
            verifier,
            key_len,
            properties: header.flags & DOC_PROPS_IN_CLEAR == 0,
        }))
    }

    /// The cipher if `password` opens the Workbook.
    fn open(&self, password: &str) -> io::Result<Option<Cipher>> {
        let (key, verifier, properties) = match self {
            Self::Xor(expected) => return Ok(xor_array(password, expected).map(Cipher::Xor)),
            Self::Rc4 { salt, verifier } => (Rc4Key::md5(salt, password), *verifier, false),
            Self::CryptoApi {
                salt,
                verifier,
                key_len,
                properties,
            } => {
                let key = Rc4Key::sha1(salt, password, *key_len);
                (key, &verifier[..], *properties)
            }
        };
        Ok(key.verifies(verifier)?.then_some(Cipher::Rc4 {
            key,
            block: None,
            properties,
        }))
    }
}

/// The stream with the encrypted Document Properties ([MS-XLS] 2.1.7.6).
pub(super) const ENCRYPTION_STREAM: &str = "encryption";

/// The stream `name` inside the [`ENCRYPTION_STREAM`] that has `bytes`, in
/// clear ([MS-OFFCRYPTO] 2.3.5.3, 2.3.5.4); `None` if it is not there.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] if `bytes` cannot be read.
pub(super) fn property_stream(bytes: &[u8], key: &Rc4Key, name: &str) -> Result<Option<Vec<u8>>> {
    let entries = encrypted_entries(bytes, key)?;
    let entry = entries.iter().find(|entry| entry.name == name);
    entry.map(|entry| entry.clear(bytes, key)).transpose()
}

/// A stream or a storage inside the [`ENCRYPTION_STREAM`] ([MS-OFFCRYPTO]
/// 2.3.5.3).
pub(super) struct Encrypted {
    pub(super) name: String,
    /// A storage is a Compound File of its own (2.3.5.4).
    pub(super) is_stream: bool,
    offset: u32,
    size: u32,
    block: u16,
}

impl Encrypted {
    /// The bytes that it takes.
    pub(super) fn len(&self) -> usize {
        usize::try_from(self.size).unwrap_or(usize::MAX)
    }

    /// Its bytes in clear, from those of the whole [`ENCRYPTION_STREAM`].
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if `bytes` cannot be read.
    pub(super) fn clear(&self, bytes: &[u8], key: &Rc4Key) -> Result<Vec<u8>> {
        decrypted_part(bytes, key, self.offset, self.size, self.block.into())
            .ok_or_else(broken_encryption_stream)
    }
}

/// What the [`ENCRYPTION_STREAM`] that has `bytes` lists.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] if `bytes` cannot be read.
pub(super) fn encrypted_entries(bytes: &[u8], key: &Rc4Key) -> Result<Vec<Encrypted>> {
    /// The bytes of a descriptor before the name.
    const DESCRIPTOR: usize = 16;
    let read = || -> Option<Vec<Encrypted>> {
        let list = decrypted_part(bytes, key, get_u32(bytes, 0)?, get_u32(bytes, 4)?, 0)?;
        let mut rest = list.get(4..)?;
        let mut entries = Vec::new();
        for _ in 0..get_u32(&list, 0)? {
            let name_len = usize::from(*rest.get(10)?) * 2;
            let name = rest.get(DESCRIPTOR..)?.get(..name_len)?;
            let units = name
                .as_chunks()
                .0
                .iter()
                .map(|&unit| u16::from_le_bytes(unit));
            entries.push(Encrypted {
                name: char::decode_utf16(units)
                    .collect::<std::result::Result<_, _>>()
                    .ok()?,
                is_stream: rest.get(11)? & 1 != 0,
                offset: get_u32(rest, 0)?,
                size: get_u32(rest, 4)?,
                block: get_u16(rest, 8)?,
            });
            // A null character ends the name.
            rest = rest.get(DESCRIPTOR + name_len + 2..)?;
        }
        Some(entries)
    };
    read().ok_or_else(broken_encryption_stream)
}

fn decrypted_part(
    bytes: &[u8],
    key: &Rc4Key,
    offset: u32,
    size: u32,
    block: u32,
) -> Option<Vec<u8>> {
    let offset = usize::try_from(offset).ok()?;
    let size = usize::try_from(size).ok()?;
    let mut part = bytes.get(offset..)?.get(..size)?.to_vec();
    key.cipher(block).ok()?.apply_keystream(&mut part);
    Some(part)
}

fn broken_encryption_stream() -> Error {
    Error::new(
        ErrorKind::Corrupt,
        format!("the '{ENCRYPTION_STREAM}' stream of the xls is broken"),
    )
}

/// The XOR obfuscation array of `password` if its key and verifier are
/// `expected`, in one of the ANSI code pages that the password can be in.
fn xor_array(password: &str, expected: &[u8]) -> Option<[u8; 16]> {
    let pages = if password.is_ascii() {
        &ANSI[..1]
    } else {
        &ANSI[..]
    };
    pages.iter().find_map(|page| {
        let password = ansi(password, page);
        if password.is_empty() || password.len() > MAX_XOR_PASSWORD {
            return None;
        }
        let key = xor_key(&password).to_le_bytes();
        let verifier = xor_verifier(&password).to_le_bytes();
        let found = [key[0], key[1], verifier[0], verifier[1]];
        bool::from(found.ct_eq(expected)).then(|| obfuscation_array(&password, key))
    })
}

/// `text` in `page`; `?` for a character that it does not have, as Excel
/// does.
fn ansi(text: &str, page: &'static Encoding) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut utf8 = [0; 4];
    for character in text.chars() {
        let (encoded, _, unmappable) = page.encode(character.encode_utf8(&mut utf8));
        bytes.extend_from_slice(if unmappable {
            b"?".as_slice()
        } else {
            &encoded
        });
    }
    bytes
}

/// [MS-OFFCRYPTO] 2.3.7.1.
fn xor_verifier(password: &[u8]) -> u16 {
    // At most 15 bytes.
    let len = u8::try_from(password.len()).unwrap_or(u8::MAX);
    let verifier = std::iter::once(&len)
        .chain(password)
        .rev()
        .fold(0_u16, |verifier, byte| {
            ((verifier >> 14) & 1 | (verifier << 1) & 0x7FFF) ^ u16::from(*byte)
        });
    verifier ^ 0xCE4B
}

/// [MS-OFFCRYPTO] 2.3.7.2, `CreateXorKey_Method1`, of 1 to 15 bytes.
fn xor_key(password: &[u8]) -> u16 {
    const INITIAL_CODE: [u16; MAX_XOR_PASSWORD] = [
        0xE1F0, 0x1D0F, 0xCC9C, 0x84C0, 0x110C, 0x0E10, 0xF1CE, 0x313E, 0x1872, 0xE139, 0xD40F,
        0x84F9, 0x280C, 0xA96A, 0x4EC3,
    ];
    /// Seven for each byte, the last byte of the password at the end.
    const MATRIX: [[u16; 7]; MAX_XOR_PASSWORD] = [
        [0xAEFC, 0x4DD9, 0x9BB2, 0x2745, 0x4E8A, 0x9D14, 0x2A09],
        [0x7B61, 0xF6C2, 0xFDA5, 0xEB6B, 0xC6F7, 0x9DCF, 0x2BBF],
        [0x4563, 0x8AC6, 0x05AD, 0x0B5A, 0x16B4, 0x2D68, 0x5AD0],
        [0x0375, 0x06EA, 0x0DD4, 0x1BA8, 0x3750, 0x6EA0, 0xDD40],
        [0xD849, 0xA0B3, 0x5147, 0xA28E, 0x553D, 0xAA7A, 0x44D5],
        [0x6F45, 0xDE8A, 0xAD35, 0x4A4B, 0x9496, 0x390D, 0x721A],
        [0xEB23, 0xC667, 0x9CEF, 0x29FF, 0x53FE, 0xA7FC, 0x5FD9],
        [0x47D3, 0x8FA6, 0x0F6D, 0x1EDA, 0x3DB4, 0x7B68, 0xF6D0],
        [0xB861, 0x60E3, 0xC1C6, 0x93AD, 0x377B, 0x6EF6, 0xDDEC],
        [0x45A0, 0x8B40, 0x06A1, 0x0D42, 0x1A84, 0x3508, 0x6A10],
        [0xAA51, 0x4483, 0x8906, 0x022D, 0x045A, 0x08B4, 0x1168],
        [0x76B4, 0xED68, 0xCAF1, 0x85C3, 0x1BA7, 0x374E, 0x6E9C],
        [0x3730, 0x6E60, 0xDCC0, 0xA9A1, 0x4363, 0x86C6, 0x1DAD],
        [0x3331, 0x6662, 0xCCC4, 0x89A9, 0x0373, 0x06E6, 0x0DCC],
        [0x1021, 0x2042, 0x4084, 0x8108, 0x1231, 0x2462, 0x48C4],
    ];
    let mut key = INITIAL_CODE[password.len() - 1];
    for (byte, row) in password.iter().rev().zip(MATRIX.iter().rev()) {
        // From the last element of the row back: bit 6 of the byte first.
        for (bit, element) in (0..7).rev().zip(row.iter().rev()) {
            if byte >> bit & 1 != 0 {
                key ^= element;
            }
        }
    }
    key
}

/// [MS-OFFCRYPTO] 2.3.7.2, `CreateXorArray_Method1`: the password and then
/// the padding, each byte with one of the two of the key.
fn obfuscation_array(password: &[u8], key: [u8; 2]) -> [u8; 16] {
    const PAD: [u8; 15] = [
        0xBB, 0xFF, 0xFF, 0xBA, 0xFF, 0xFF, 0xB9, 0x80, 0x00, 0xBE, 0x0F, 0x00, 0xBF, 0x0F, 0x00,
    ];
    let mut array = [0; 16];
    let padded = password.iter().chain(&PAD);
    for (at, (slot, byte)) in array.iter_mut().zip(padded).enumerate() {
        *slot = (byte ^ key[at % 2]).rotate_right(1);
    }
    array
}

/// The Workbook stream in clear: `source` as it is until it has a cipher,
/// then the data of its records decrypted.
pub(super) struct Decrypted<S> {
    source: S,
    cipher: Option<Cipher>,
    /// The password of the cipher is one that Excel tries without asking.
    fixed: bool,
    /// The position in the stream.
    position: u64,
    /// The header of the current record, and how much of it is read.
    header: [u8; 4],
    header_len: usize,
    /// The bytes read of the data of the current record.
    done: usize,
}

impl<S> Decrypted<S> {
    pub(super) fn new(source: S) -> Self {
        Self {
            source,
            cipher: None,
            fixed: false,
            position: 0,
            header: [0; 4],
            header_len: 0,
            done: 0,
        }
    }

    pub(super) fn source_mut(&mut self) -> &mut S {
        &mut self.source
    }

    /// Decrypts with `cipher` from the next seek on.
    pub(super) fn set_cipher(&mut self, (cipher, fixed): (Cipher, bool)) {
        self.cipher = Some(cipher);
        self.fixed = fixed;
    }

    /// Whether the Workbook has a password that someone chose.
    pub(super) fn is_protected(&self) -> bool {
        self.cipher.is_some() && !self.fixed
    }

    /// Another stream of the same file, decrypted as this one (spec §9.6):
    /// those of the pivot caches and of the revisions.
    pub(super) fn same_cipher<T>(&self, source: T) -> Decrypted<T> {
        let mut other = Decrypted::new(source);
        other.cipher = self.cipher.as_ref().map(|cipher| match cipher {
            Cipher::Rc4 {
                key, properties, ..
            } => Cipher::Rc4 {
                key: key.clone(),
                block: None,
                properties: *properties,
            },
            Cipher::Xor(array) => Cipher::Xor(*array),
        });
        other
    }

    /// The key of the [`ENCRYPTION_STREAM`], which only RC4 `CryptoAPI` has.
    pub(super) fn crypto_api_key(&self) -> Option<Rc4Key> {
        match &self.cipher {
            Some(Cipher::Rc4 { key, .. }) if matches!(key, Rc4Key::Sha1(..)) => Some(key.clone()),
            _ => None,
        }
    }

    pub(super) fn is_encrypted(&self) -> bool {
        self.cipher.is_some()
    }

    /// The key of the Document Properties, if they are encrypted.
    pub(super) fn property_key(&self) -> Option<Rc4Key> {
        match &self.cipher {
            Some(Cipher::Rc4 {
                key,
                properties: true,
                ..
            }) => Some(key.clone()),
            _ => None,
        }
    }
}

/// The bytes in clear at the start of the data of a `record`, besides its
/// header ([MS-XLS] 2.2.10; its other records are not in this stream).
fn clear_len(record: u16) -> usize {
    match record {
        kind::BOF
        | kind::FILE_PASS
        | kind::INTERFACE_HDR
        | kind::USR_EXCL
        | kind::FILE_LOCK
        | kind::RRD_INFO
        | kind::RRD_HEAD => usize::MAX,
        // `lbPlyPos`.
        kind::BOUND_SHEET8 => 4,
        _ => 0,
    }
}

impl<S: Read> Read for Decrypted<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.source.read(buf)?;
        let Some(cipher) = &mut self.cipher else {
            return Ok(read);
        };
        let mut bytes = &mut buf[..read];
        while !bytes.is_empty() {
            let size = usize::from(u16::from_le_bytes([self.header[2], self.header[3]]));
            let taken;
            if self.header_len < self.header.len() {
                taken = 1;
                self.header[self.header_len] = bytes[0];
                self.header_len += 1;
                self.done = 0;
            } else {
                taken = bytes.len().min(size - self.done);
                let clear = clear_len(u16::from_le_bytes([self.header[0], self.header[1]]));
                let clear = clear.saturating_sub(self.done).min(taken);
                cipher.apply(self.position + clear as u64, size, &mut bytes[clear..taken])?;
                self.done += taken;
                if self.done == size {
                    self.header_len = 0;
                }
            }
            self.position += taken as u64;
            bytes = &mut bytes[taken..];
        }
        Ok(read)
    }
}

/// A seek goes only to the start of a record: what follows is its header.
impl<S: Seek> Seek for Decrypted<S> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = self.source.seek(to)?;
        self.header_len = 0;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use super::*;
    use crate::encryption::FIXED_PASSWORD;
    use crate::xls::summary_information::{DOCUMENT_STREAM_NAME, STREAM_NAME};
    use crate::xls::test_records::split_records;
    use crate::xls::{Reader, Writer};
    use crate::{DocumentProperties, ReadOptions, SheetOptions, Value, WriteOptions};

    const SALT: [u8; 16] = *b"0123456789abcdef";

    /// The verifier and its hash, encrypted with `key`.
    fn verifier(key: &Rc4Key) -> Vec<u8> {
        let mut bytes = b"a verifier of 16".to_vec();
        match key {
            Rc4Key::Md5(_) => bytes.extend(Md5::digest(b"a verifier of 16")),
            Rc4Key::Sha1(..) => bytes.extend(Sha1::digest(b"a verifier of 16")),
        }
        key.cipher(0).unwrap().apply_keystream(&mut bytes);
        bytes
    }

    /// The data of a `FilePass`, and its cipher.
    type Protection = (Vec<u8>, Cipher);

    fn rc4(password: &str) -> Protection {
        let key = Rc4Key::md5(&SALT, password);
        let mut data = vec![1, 0, 1, 0, 1, 0];
        data.extend(SALT);
        data.extend(verifier(&key));
        let cipher = Cipher::Rc4 {
            key,
            block: None,
            properties: false,
        };
        (data, cipher)
    }

    fn crypto_api(password: &str, bits: u32, properties: bool) -> Protection {
        let key = Rc4Key::sha1(&SALT, password, bits as usize / 8);
        let flags = if properties { 0x04 } else { 0x0C };
        let mut data = vec![1, 0, 4, 0, 2, 0];
        // Flags and size; then the EncryptionHeader, with an empty name.
        for word in [flags, 34, flags, 0, 0x6801, 0x8004, bits, 1, 0, 0] {
            data.extend(word.to_le_bytes());
        }
        data.extend([0; 2]);
        let verifier = verifier(&key);
        data.extend(16_u32.to_le_bytes());
        data.extend(SALT);
        data.extend(&verifier[..16]);
        data.extend(20_u32.to_le_bytes());
        data.extend(&verifier[16..]);
        let cipher = Cipher::Rc4 {
            key,
            block: None,
            properties,
        };
        (data, cipher)
    }

    fn xor(password: &[u8]) -> Protection {
        let key = xor_key(password).to_le_bytes();
        let mut data = vec![0, 0, key[0], key[1]];
        data.extend(xor_verifier(password).to_le_bytes());
        (data, Cipher::Xor(obfuscation_array(password, key)))
    }

    /// An xls with 2,000 distinct strings of 600 characters, which spill
    /// with the smallest Memory Budget, on two Sheets.
    fn plain() -> Vec<u8> {
        let properties = DocumentProperties {
            title: Some("a secret title".into()),
            company: Some("a secret company".into()),
            ..DocumentProperties::default()
        };
        let options = WriteOptions::default().properties(properties);
        let mut writer = Writer::create(Cursor::new(Vec::new()), options).unwrap();
        for sheet in ["one", "two"] {
            writer.start_sheet(sheet, SheetOptions::default()).unwrap();
            for row in 0..1000 {
                let text = format!("{sheet} {row} {}", "é€x".repeat(200));
                let number = Value::Number(f64::from(row) + 0.5);
                let cells = [(0, number.into()), (1, Value::from(&*text).into())];
                writer.add_row(row, cells, None).unwrap();
            }
        }
        writer.finish().unwrap().into_inner()
    }

    /// A stream of `records`, encrypted with `cipher`.
    fn seal(records: Vec<(usize, u16, Vec<u8>)>, cipher: &mut Cipher) -> Vec<u8> {
        let mut stream = Vec::new();
        for (_, record, mut data) in records {
            let size = data.len();
            stream.extend(record.to_le_bytes());
            stream.extend(u16::try_from(size).unwrap().to_le_bytes());
            let clear = clear_len(record).min(size);
            let position = (stream.len() + clear) as u64;
            if let Cipher::Xor(array) = &*cipher {
                for (at, byte) in (position..).zip(&mut data[clear..]) {
                    let at = usize::try_from(at).unwrap();
                    *byte = byte.rotate_left(5) ^ array[(at + size) % 16];
                }
            } else {
                // RC4 is its own inverse.
                cipher.apply(position, size, &mut data[clear..]).unwrap();
            }
            stream.extend(data);
        }
        stream
    }

    /// The xls in `plain` with `protection`.
    fn encrypt(plain: &[u8], (file_pass, mut cipher): Protection) -> Cursor<Vec<u8>> {
        let mut source = ::cfb::CompoundFile::open(Cursor::new(plain)).unwrap();
        let mut stream = |name: &str| {
            let mut bytes = Vec::new();
            let mut stream = source.open_stream(name).unwrap();
            stream.read_to_end(&mut bytes).unwrap();
            bytes
        };
        let mut records = split_records(&stream("Workbook"));
        let inserted = u32::try_from(4 + file_pass.len()).unwrap();
        records.insert(1, (0, kind::FILE_PASS, file_pass));
        for (_, record, data) in &mut records {
            if *record == kind::BOUND_SHEET8 {
                let position = get_u32(data, 0).unwrap() + inserted;
                data[..4].copy_from_slice(&position.to_le_bytes());
            }
        }
        let workbook = seal(records, &mut cipher);
        let properties = [STREAM_NAME, DOCUMENT_STREAM_NAME].map(|name| (name, stream(name)));
        let mut streams = vec![("Workbook", workbook)];
        match &cipher {
            Cipher::Rc4 {
                key,
                properties: true,
                ..
            } => {
                streams.push((ENCRYPTION_STREAM, encryption_stream(&properties, key)));
                // In clear one without properties: the header up to the
                // offset of its set, whose size is 8.
                let mut empty = properties[1].1[..44].to_vec();
                empty[24] = 1;
                empty.extend([48, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0]);
                streams.push((DOCUMENT_STREAM_NAME, empty));
            }
            _ => streams.extend(properties),
        }
        let mut target = ::cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        for (name, bytes) in streams {
            let mut stream = target.create_stream(name).unwrap();
            stream.write_all(&bytes).unwrap();
        }
        let mut file = target.into_inner();
        file.set_position(0);
        file
    }

    /// [MS-OFFCRYPTO] 2.3.5.4.
    fn encryption_stream(streams: &[(&str, Vec<u8>)], key: &Rc4Key) -> Vec<u8> {
        let mut bytes = vec![0; 8];
        let mut list = u32::try_from(streams.len()).unwrap().to_le_bytes().to_vec();
        for (block, (name, stream)) in (0_u16..).zip(streams) {
            list.extend(u32::try_from(bytes.len()).unwrap().to_le_bytes());
            list.extend(u32::try_from(stream.len()).unwrap().to_le_bytes());
            list.extend(block.to_le_bytes());
            // `fStream`: the embedded objects are storages.
            let stream_flag = u8::from(!name.starts_with("MBD"));
            list.extend([u8::try_from(name.len()).unwrap(), stream_flag, 0, 0, 0, 0]);
            list.extend(utf16(name));
            list.extend([0; 2]);
            let start = bytes.len();
            bytes.extend(stream);
            let mut cipher = key.cipher(block.into()).unwrap();
            cipher.apply_keystream(&mut bytes[start..]);
        }
        key.cipher(0).unwrap().apply_keystream(&mut list);
        let head = [bytes.len(), list.len()].map(|len| u32::try_from(len).unwrap().to_le_bytes());
        bytes[..8].copy_from_slice(head.as_flattened());
        bytes.extend(list);
        bytes
    }

    /// The Cells of every Sheet and the Document Properties.
    fn read<R: Read + Seek>(reader: &mut Reader<R>) -> (Vec<String>, DocumentProperties) {
        let mut cells = Vec::new();
        for sheet in 0..reader.sheets().unwrap().len() {
            reader.select_sheet(sheet).unwrap();
            while let Some(row) = reader.next_row().unwrap() {
                cells.extend(row.cells().map(|(_, cell)| format!("{:?}", cell.value())));
            }
        }
        (cells, reader.properties().unwrap())
    }

    // Spec §9.5, §10.3: each encryption reads as the xls in clear, past the
    // blocks of RC4, with the strings in encrypted temporary files. Excel
    // opens these same files (#827 11.8c), but shows no properties for the
    // one that encrypts them. The real files are in the corpus and in
    // `protection-encrypted.xls`.
    #[test]
    fn an_encrypted_xls_reads_as_in_clear() {
        let plain = plain();
        let options = || ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = Reader::open(Cursor::new(&plain), options()).unwrap();
        let expected = read(&mut reader);
        assert_eq!(expected.0.len(), 4000);
        assert_eq!(expected.1.title.as_deref(), Some("a secret title"));
        assert!(format!("{:?}", reader.temp_dir()).contains("encrypted: false"));
        for (name, protection) in [
            ("rc4", rc4("pàss€1")),
            ("capi 40", crypto_api("pàss€1", 40, false)),
            ("capi 56", crypto_api("pàss€1", 56, false)),
            ("capi 128", crypto_api("pàss€1", 128, false)),
            ("properties", crypto_api("pàss€1", 128, true)),
            ("xor", xor(b"p\xE0ss\x801")),
        ] {
            let file = encrypt(&plain, protection);
            let mut reader = Reader::open(file, options().password("pàss€1")).unwrap();
            assert!(read(&mut reader) == expected, "{name}");
            assert!(format!("{:?}", reader.temp_dir()).contains("encrypted: true"));
        }
    }

    // Spec §9.5: Excel opens it without asking, whatever password it is
    // given (`tests/files/excel/velvet-sweatshop.xls`,
    // `generation-log-encrypted.json`).
    #[test]
    fn the_fixed_password_of_excel_opens_by_itself() {
        let file = encrypt(&plain(), rc4(FIXED_PASSWORD));
        for options in [
            ReadOptions::default(),
            ReadOptions::default().password("another"),
        ] {
            assert!(Reader::open(file.clone(), options).is_ok());
        }
    }

    // [MS-OFFCRYPTO] 2.3.7: `abc` is in `xor-encryption-abc.xls` of the
    // corpus; Excel opens a file with the others (#827 11.8c).
    #[test]
    fn xor_keys() {
        for (password, key, verifier) in [
            (&b"abc"[..], 0x514A, 0xCC1A),
            (b"p\xE0ss\x801", 0x2CD3, 0xD5C5),
            (b"aaaaaaaaaaaaaab", 0x8628, 0xB1B8),
        ] {
            assert_eq!(xor_key(password), key);
            assert_eq!(xor_verifier(password), verifier);
        }
        assert_eq!(
            obfuscation_array(b"abc", 0x514A_u16.to_le_bytes()),
            [
                0x95, 0x99, 0x94, 0x75, 0xDA, 0x57, 0x78, 0x57, 0xDA, 0x74, 0x65, 0xA8, 0x7A, 0x2F,
                0x25, 0x77
            ]
        );
    }

    // As Excel: a character that the code page does not have is `?`, and a
    // password over 15 bytes is wrong even if it starts with the right one.
    #[test]
    fn xor_passwords() {
        let opens = |right: &[u8], given: &str| {
            let (data, _) = xor(right);
            cipher(&data, Some(given)).map(|_| ())
        };
        assert!(opens(b"\xEF\xE0\xF0", "пар").is_ok());
        assert!(opens(b"???", "пар").is_ok());
        assert!(opens(b"aaaaaaaaaaaaaab", "aaaaaaaaaaaaaab").is_ok());
        let error = opens(b"aaaaaaaaaaaaaab", "aaaaaaaaaaaaaabc").unwrap_err();
        assert!(error.is_wrong_password());
    }

    // Spec §9.5: an encryption that cellstream does not know says why, with
    // and without a password; no cut of a `FilePass` panics.
    #[test]
    fn an_unknown_encryption_says_why() {
        let (known, _) = crypto_api("a", 128, false);
        let with = |at: usize, byte: u8| {
            let mut data = known.clone();
            data[at] = byte;
            data
        };
        for (data, why) in [
            (vec![2, 0], "type 2"),
            (with(2, 5), "version 5.2 of RC4"),
            // AES of 128 bits, then MD5.
            (with(22, 0x0E), "algorithms 0x680e and 0x8004"),
            (with(26, 0x03), "algorithms 0x6801 and 0x8003"),
            (with(30, 129), "a key of 129 bits"),
        ] {
            for password in [None, Some("a")] {
                let error = cipher(&data, password).map(|_| ()).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::Encrypted);
                assert!(!error.is_wrong_password());
                assert!(error.to_string().ends_with(why), "{error}");
            }
        }
        for (data, _) in [rc4("a"), crypto_api("a", 40, true), xor(b"a")] {
            for cut in 0..data.len() {
                let error = cipher(&data[..cut], Some("a")).map(|_| ()).unwrap_err();
                assert!(error.to_string().ends_with("cut short"), "{cut}: {error}");
            }
            assert!(cipher(&data, Some("a")).is_ok());
        }
    }

    /// The stream at `path` of the Compound File in `file`.
    fn stream_of(file: &[u8], path: &str) -> Vec<u8> {
        let mut file = ::cfb::CompoundFile::open(Cursor::new(file)).unwrap();
        let mut bytes = Vec::new();
        let mut stream = file.open_stream(path).unwrap();
        stream.read_to_end(&mut bytes).unwrap();
        bytes
    }

    fn saved_in_clear(file: Vec<u8>) -> Result<Vec<u8>> {
        let options = crate::EditOptions::default().password("a");
        let editor = crate::xls::Editor::open(Cursor::new(file), options)?;
        let options = crate::SaveOptions::default().remove_password(true);
        editor.save(Vec::new(), options)
    }

    // Spec §9.6, [MS-XLS] 2.2.10: saved in clear, the pivot caches and the
    // revisions are decrypted where they are, and what RC4 CryptoAPI moved
    // into the `encryption` stream goes back to its place, also a storage.
    #[test]
    fn nothing_stays_encrypted_when_saved_in_clear() {
        let plain = plain();
        // A record of the pivot caches, two that are never encrypted and the
        // end, past a block of RC4.
        let records = || {
            vec![
                (0, 0x00C6, vec![7; 2000]),
                (0, kind::USR_EXCL, vec![8; 10]),
                (0, kind::RRD_HEAD, vec![9; 10]),
                (0, kind::EOF, vec![]),
            ]
        };
        let clear: Vec<u8> = records()
            .into_iter()
            .flat_map(|(_, record, data)| {
                let head = [record, u16::try_from(data.len()).unwrap()].map(u16::to_le_bytes);
                head.as_flattened()
                    .iter()
                    .copied()
                    .chain(data)
                    .collect::<Vec<_>>()
            })
            .collect();
        // The storage of an embedded object, a Compound File of its own.
        let mut object = ::cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        object.create_storage("/inner").unwrap();
        let mut inner = object.create_stream("/inner/data").unwrap();
        inner.write_all(b"an object").unwrap();
        drop(inner);
        object.flush().unwrap();
        let object = object.into_inner().into_inner();

        for protection in [rc4("a"), xor(b"a"), crypto_api("a", 128, true)] {
            let (data, _) = &protection;
            let capi = data.starts_with(&[1, 0, 4]);
            let mut cipher = cipher(data, Some("a")).unwrap().0;
            let file = encrypt(&plain, protection).into_inner();
            let mut file = ::cfb::CompoundFile::open(Cursor::new(file)).unwrap();
            file.create_storage("/_SX_DB_CUR").unwrap();
            let mut add = |path: &str, bytes: &[u8]| {
                file.create_stream(path).unwrap().write_all(bytes).unwrap();
            };
            for path in ["/_SX_DB_CUR/0001", "/Revision Log"] {
                add(path, &seal(records(), &mut cipher));
            }
            if let Cipher::Rc4 { key, .. } = &cipher
                && capi
            {
                let summary = stream_of(&plain, STREAM_NAME);
                let streams = [
                    (STREAM_NAME, summary),
                    ("Ctls", b"controls".to_vec()),
                    ("MBD0001", object.clone()),
                ];
                add("/encryption", &encryption_stream(&streams, key));
            }
            file.flush().unwrap();
            let saved = saved_in_clear(file.into_inner().into_inner()).unwrap();
            for path in ["/_SX_DB_CUR/0001", "/Revision Log"] {
                assert!(stream_of(&saved, path) == clear, "{path}");
            }
            if capi {
                assert_eq!(stream_of(&saved, "/Ctls"), b"controls");
                assert_eq!(stream_of(&saved, "/MBD0001/inner/data"), b"an object");
                let summary = stream_of(&plain, STREAM_NAME);
                assert_eq!(stream_of(&saved, STREAM_NAME), summary);
                let file = ::cfb::CompoundFile::open(Cursor::new(saved)).unwrap();
                assert!(!file.exists("/encryption"));
            }
        }
    }

    // A name that no Compound File can hold, or one that comes twice, inside
    // the `encryption` stream.
    #[test]
    fn a_wrong_name_in_the_encryption_stream_is_corrupt() {
        for names in [["a/b", "c"], ["a!", "c"], ["c", "C"]] {
            let (data, _) = crypto_api("a", 128, true);
            let file = encrypt(&plain(), crypto_api("a", 128, true)).into_inner();
            let mut file = ::cfb::CompoundFile::open(Cursor::new(file)).unwrap();
            let Cipher::Rc4 { key, .. } = cipher(&data, Some("a")).unwrap().0 else {
                unreachable!("CryptoAPI is RC4");
            };
            let streams = names.map(|name| (name, vec![1]));
            let bytes = encryption_stream(&streams, &key);
            let mut stream = file.create_stream("/encryption").unwrap();
            stream.write_all(&bytes).unwrap();
            drop(stream);
            file.flush().unwrap();
            let error = saved_in_clear(file.into_inner().into_inner()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{names:?}: {error}");
        }
    }

    // Spec §5.6, §8.2: a broken stream of the properties gives Corrupt from
    // `properties()`, and the rows still read.
    #[test]
    fn a_broken_encryption_stream_is_corrupt() {
        let key = Rc4Key::sha1(&SALT, "a", 16);
        let whole = encryption_stream(&[("first", vec![1; 9]), ("second", vec![2; 5])], &key);
        let found = property_stream(&whole, &key, "second").unwrap();
        assert_eq!(found, Some(vec![2; 5]));
        assert_eq!(property_stream(&whole, &key, "third").unwrap(), None);
        for cut in 0..whole.len() {
            let error = property_stream(&whole[..cut], &key, "second").unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{cut}");
        }
    }
}
