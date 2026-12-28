//! The decryption of an xlsx when reading (spec §9.5; [MS-OFFCRYPTO] 2.3.4):
//! a layer of bytes between the Compound File of an encrypted Workbook and
//! its ZIP archive.

use std::io::{self, Read, Seek, SeekFrom};

use aes::{Aes128, Aes256};
use cbc::Decryptor;
use cbc::cipher::consts::U16;
use cbc::cipher::{Array, BlockCipherDecrypt, BlockModeDecrypt, InnerIvInit, KeyInit};
use hmac::{Hmac, Mac};
use sha1::{Digest, Sha1};
use sha2::Sha512;
use subtle::ConstantTimeEq;

use super::broken;
use crate::cfb::{CFB_SIGNATURE, CompoundFile, StreamReader};
use crate::encryption::{self, BLOCK, CryptoApi, base64, try_passwords, utf16};
use crate::le::get_u16;
use crate::memory::{Charge, MemoryBudget};
use crate::options::Password;
use crate::reader::read_start;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::{Error, ErrorKind, Result};

/// [MS-OFFCRYPTO] 2.3.4.5, 2.3.4.10.
pub(crate) const INFO_STREAM: &str = "EncryptionInfo";
/// [MS-OFFCRYPTO] 2.3.4.4.
pub(crate) const PACKAGE_STREAM: &str = "EncryptedPackage";

pub(super) const ENCRYPTION_NS: &str = "http://schemas.microsoft.com/office/2006/encryption";
pub(super) const PASSWORD_NS: &str =
    "http://schemas.microsoft.com/office/2006/keyEncryptor/password";

/// The bytes of the package that decrypt on their own ([MS-OFFCRYPTO]
/// 2.3.4.15).
pub(super) const SEGMENT: usize = 4096;
/// The bytes of `EncryptionInfo` read at a time.
const BLOCK_READ: usize = 512;
/// The bytes of `StreamSize`, before the encrypted ones.
pub(super) const SIZE_LEN: u64 = 8;

/// The most rounds of the hash of a password: ten times those of Excel, 0.3
/// s against a file made to keep the reader busy (user decision, spec §9.5).
const MAX_SPIN_COUNT: u32 = 1_000_000;
/// [MS-OFFCRYPTO] 2.3.4.7.
const STANDARD_SPIN_COUNT: u32 = 50_000;
/// `ST_SaltSize` of [MS-OFFCRYPTO] 2.3.4.10.
const MAX_SALT: usize = 65_536;

/// The `blockKey` of each value of Agile ([MS-OFFCRYPTO] 2.3.4.13, 2.3.4.14).
pub(super) const VERIFIER_INPUT: [u8; 8] = [0xFE, 0xA7, 0xD2, 0x76, 0x3B, 0x4B, 0x9E, 0x79];
pub(super) const VERIFIER_VALUE: [u8; 8] = [0xD7, 0xAA, 0x0F, 0x6D, 0x30, 0x61, 0x34, 0x4E];
pub(super) const KEY_VALUE: [u8; 8] = [0x14, 0x6E, 0x0B, 0xE7, 0xAB, 0xAC, 0xD0, 0xD6];
pub(super) const HMAC_KEY: [u8; 8] = [0x5F, 0xB2, 0xAD, 0x01, 0x0C, 0xB9, 0xE1, 0xF6];
pub(super) const HMAC_VALUE: [u8; 8] = [0xA0, 0x67, 0x7F, 0x02, 0xB2, 0x2C, 0x84, 0x33];

fn unknown(reason: &str) -> Error {
    encryption::unknown("xlsx", reason)
}

/// The error of an `EncryptionInfo` stream that cannot be read.
fn broken_info() -> Error {
    unknown("its EncryptionInfo stream is broken")
}

/// Reads the `EncryptionInfo` stream in `data` and tries a password on it, if
/// it asks for few rounds (spec §12).
#[cfg(fuzzing)]
pub(crate) fn fuzz_info(data: &[u8], budget: &mut MemoryBudget) {
    if let Ok(Encryption::Agile(agile)) = Encryption::parse(data, budget)
        && agile.password.spin_count <= encryption::FUZZ_ROUNDS
    {
        let _ = agile.open("a");
    }
}

/// The ZIP archive of an xlsx: the source itself, or what is encrypted in
/// it.
pub(super) enum Package<R> {
    Clear(R),
    Encrypted(Box<Decrypted<R>>),
}

impl<R: Read + Seek> Package<R> {
    /// The archive in `source`, opened with `password` if it is encrypted.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Encrypted`] if the password is missing or wrong, or if
    ///   cellstream does not know the encryption;
    /// - [`ErrorKind::Corrupt`] for a Compound File that cannot be read or
    ///   has no encrypted Workbook, and for a package cut short or whose
    ///   integrity check fails;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the structures do not fit;
    /// - [`ErrorKind::Io`] if reading fails.
    pub(super) fn open(
        mut source: R,
        password: Option<&str>,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        source
            .seek(SeekFrom::Start(0))
            .map_err(|error| Error::io("cannot read the input", error))?;
        if read_start(&mut source)? != CFB_SIGNATURE {
            return Ok(Self::Clear(source));
        }
        let mut file = Box::new(CompoundFile::open(source, budget)?);
        let Some(info) = file.find_stream(INFO_STREAM, budget)? else {
            return Err(broken("it is a Compound File with no encrypted Workbook"));
        };
        let mut charge = Charge::default();
        let opened = read_info(StreamReader::new(&mut *file, info), &mut charge, budget)
            .and_then(|bytes| Encryption::parse(&bytes, budget))
            .and_then(|encryption| {
                try_passwords("xlsx", password, |password| {
                    let opened = encryption.open(password)?;
                    Ok(opened.map(|opened| (opened, Password(password.to_owned()))))
                })
            });
        charge.clear(budget);
        let ((cipher, integrity), password) = opened?;
        let Some(package) = file.find_stream(PACKAGE_STREAM, budget)? else {
            return Err(broken("it is encrypted, but has no EncryptedPackage"));
        };
        let mut stream = StreamReader::new(file, package);
        if let Some(integrity) = integrity {
            integrity.check(&mut stream)?;
        }
        let mut len = [0; 8];
        stream
            .seek(SeekFrom::Start(0))
            .and_then(|_| read_whole(&mut stream, &mut len))
            .map_err(read_failed)?;
        let len = u64::from_le_bytes(len);
        if len > package.size.saturating_sub(SIZE_LEN) {
            return Err(cut_short());
        }
        Ok(Self::Encrypted(Box::new(Decrypted {
            stream,
            len,
            position: 0,
            cipher,
            password,
            segment: [0; SEGMENT],
            loaded: None,
        })))
    }
}

impl<R> Package<R> {
    /// The password that opened the archive, not always the one given (spec
    /// §9.5); `None` for one in clear.
    pub(super) fn password(&self) -> Option<&Password> {
        match self {
            Self::Clear(_) => None,
            Self::Encrypted(package) => Some(&package.password),
        }
    }
}

impl<R: Read + Seek> Read for Package<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Clear(source) => source.read(buf),
            Self::Encrypted(package) => package.read(buf),
        }
    }
}

impl<R: Read + Seek> Seek for Package<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Clear(source) => source.seek(to),
            Self::Encrypted(package) => package.seek(to),
        }
    }
}

/// The error of an encrypted package that ends before its bytes.
fn cut_short() -> Error {
    broken("its EncryptedPackage is cut short")
}

/// The error that `error` carries, or [`ErrorKind::Io`].
fn read_failed(error: io::Error) -> Error {
    Error::carried_by(&error).unwrap_or_else(|| Error::io("cannot read the encrypted xlsx", error))
}

/// The bytes of the `EncryptionInfo` stream, whose buffer grows with `charge`
/// as they are read: the size in the directory is only what the file says.
/// `charge` holds them twice, for what is decoded from them, which is shorter.
fn read_info(
    mut stream: impl Read,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = [0; BLOCK_READ];
    loop {
        let read = stream.read(&mut chunk).map_err(read_failed)?;
        if read == 0 {
            break;
        }
        charge.reserve(&mut bytes, read, budget)?;
        bytes.extend_from_slice(&chunk[..read]);
    }
    charge.add(budget, bytes.len())?;
    Ok(bytes)
}

/// Fills `buf` from `stream`; a stream that ends before is [`cut_short`].
fn read_whole(stream: &mut impl Read, buf: &mut [u8]) -> io::Result<()> {
    stream.read_exact(buf).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            cut_short().into_io()
        } else {
            error
        }
    })
}

/// The bytes in clear of an `EncryptedPackage` stream, one segment in memory
/// at a time.
pub(super) struct Decrypted<R> {
    stream: StreamReader<Box<CompoundFile<R>>>,
    /// The bytes in clear.
    len: u64,
    position: u64,
    cipher: Cipher,
    password: Password,
    segment: [u8; SEGMENT],
    /// The number of the segment in `segment`.
    loaded: Option<u32>,
}

impl<R: Read + Seek> Read for Decrypted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self.len.saturating_sub(self.position);
        if left == 0 || buf.is_empty() {
            return Ok(0);
        }
        let number = u32::try_from(self.position / SEGMENT as u64).map_err(io::Error::other)?;
        let start = u64::from(number) * SEGMENT as u64;
        let within = usize::try_from(self.position - start).map_err(io::Error::other)?;
        let filled = usize::try_from(self.len - start).map_or(SEGMENT, |len| len.min(SEGMENT));
        if self.loaded != Some(number) {
            self.loaded = None;
            let segment = &mut self.segment[..filled.next_multiple_of(BLOCK)];
            self.stream.seek(SeekFrom::Start(SIZE_LEN + start))?;
            read_whole(&mut self.stream, segment)?;
            self.cipher.decrypt(number, segment);
            self.loaded = Some(number);
        }
        let from = &self.segment[within..filled];
        let read = from.len().min(buf.len());
        buf[..read].copy_from_slice(&from[..read]);
        self.position += read as u64;
        Ok(read)
    }
}

impl<R> Seek for Decrypted<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = match to {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::End(delta) => self.len.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
        };
        self.position = position
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.position)
    }
}

/// How the segments of a package decrypt.
struct Cipher {
    key: Aes,
    /// The hash and the salt of the initialization vectors of Agile
    /// ([MS-OFFCRYPTO] 2.3.4.12); Standard has none (2.3.4.7, ECB).
    chaining: Option<(Hash, Vec<u8>)>,
}

impl Cipher {
    /// Decrypts `segment`, whole blocks, the one of number `number`.
    fn decrypt(&self, number: u32, segment: &mut [u8]) {
        match &self.chaining {
            Some((hash, salt)) => {
                let iv = hash.digest(&[salt, &number.to_le_bytes()]);
                self.key.cbc(&iv, segment);
            }
            None => self.key.ecb(segment),
        }
    }
}

/// A key of AES.
enum Aes {
    Aes128(Aes128),
    Aes256(Aes256),
}

impl Aes {
    /// The key in `bytes`, of 16 or 32 bytes.
    fn new(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() == 16 {
            Aes128::new_from_slice(bytes).map(Self::Aes128)
        } else {
            Aes256::new_from_slice(bytes).map(Self::Aes256)
        }
        .map_err(io::Error::other)
    }

    /// Decrypts the whole blocks of `data` in CBC, from the vector `iv` made
    /// as long as a block.
    fn cbc(&self, iv: &[u8], data: &mut [u8]) {
        fn decrypt<C: BlockCipherDecrypt<BlockSize = U16>>(cipher: C, iv: &[u8], data: &mut [u8]) {
            let mut block = Array::default();
            block.copy_from_slice(&fit(iv, BLOCK));
            let (blocks, _) = Array::slice_as_chunks_mut(data);
            Decryptor::inner_iv_init(cipher, &block).decrypt_blocks(blocks);
        }
        match self {
            Self::Aes128(cipher) => decrypt(cipher.clone(), iv, data),
            Self::Aes256(cipher) => decrypt(cipher.clone(), iv, data),
        }
    }

    /// Decrypts the whole blocks of `data` in ECB.
    fn ecb(&self, data: &mut [u8]) {
        let (blocks, _) = Array::slice_as_chunks_mut(data);
        match self {
            Self::Aes128(cipher) => cipher.decrypt_blocks(blocks),
            Self::Aes256(cipher) => cipher.decrypt_blocks(blocks),
        }
    }
}

/// `bytes` cut to `len`, or with bytes 0x36 up to it ([MS-OFFCRYPTO]
/// 2.3.4.11, 2.3.4.12).
fn fit(bytes: &[u8], len: usize) -> Vec<u8> {
    let mut bytes = bytes.to_vec();
    bytes.resize(len, 0x36);
    bytes
}

/// The hash algorithms of Agile that cellstream knows.
#[derive(Clone, Copy)]
pub(super) enum Hash {
    Sha1,
    Sha512,
}

impl Hash {
    /// The hash of `parts`, one after the other.
    pub(super) fn digest(self, parts: &[&[u8]]) -> Vec<u8> {
        fn digest<D: Digest>(parts: &[&[u8]]) -> Vec<u8> {
            let hash = parts.iter().fold(D::new(), D::chain_update);
            hash.finalize().to_vec()
        }
        match self {
            Self::Sha1 => digest::<Sha1>(parts),
            Self::Sha512 => digest::<Sha512>(parts),
        }
    }

    /// The hash of `password` after `rounds` ([MS-OFFCRYPTO] 2.3.4.7,
    /// 2.3.4.11).
    pub(super) fn spin(self, salt: &[u8], password: &str, rounds: u32) -> Vec<u8> {
        fn spin<D: Digest>(salt: &[u8], password: &[u8], rounds: u32) -> Vec<u8> {
            let mut hash = D::new()
                .chain_update(salt)
                .chain_update(password)
                .finalize();
            for round in 0..rounds {
                hash = D::new()
                    .chain_update(round.to_le_bytes())
                    .chain_update(&hash)
                    .finalize();
            }
            hash.to_vec()
        }
        let password = utf16(password);
        match self {
            Self::Sha1 => spin::<Sha1>(salt, &password, rounds),
            Self::Sha512 => spin::<Sha512>(salt, &password, rounds),
        }
    }
}

/// What an `EncryptionInfo` stream says.
enum Encryption {
    Standard {
        salt: Vec<u8>,
        /// The encrypted verifier and its hash.
        verifier: [u8; 16],
        verifier_hash: [u8; 32],
    },
    Agile(Box<Agile>),
}

/// [MS-OFFCRYPTO] 2.3.4.10.
struct Agile {
    /// `keyData`, for the package.
    package: Params,
    /// `encryptedHmacKey` and `encryptedHmacValue`.
    integrity: Option<(Vec<u8>, Vec<u8>)>,
    /// The `encryptedKey` of the password.
    password: PasswordKey,
}

/// The attributes that `keyData` and `encryptedKey` share.
struct Params {
    hash: Hash,
    /// In bytes, 16 or 32.
    key_len: usize,
    salt: Vec<u8>,
}

/// The `encryptedKey` of a password.
struct PasswordKey {
    params: Params,
    spin_count: u32,
    verifier_input: Vec<u8>,
    verifier_value: Vec<u8>,
    key_value: Vec<u8>,
}

impl Encryption {
    /// Reads the stream in `data`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Encrypted`] with the reason if cellstream does not know
    /// the encryption, [`ErrorKind::MemoryBudgetExceeded`] if it does not
    /// fit.
    fn parse(data: &[u8], budget: &mut MemoryBudget) -> Result<Self> {
        let version = get_u16(data, 0).zip(get_u16(data, 2));
        match version.ok_or_else(broken_info)? {
            (4, 4) => Agile::parse(data.get(8..).ok_or_else(broken_info)?, budget)
                .map(|agile| Self::Agile(Box::new(agile))),
            (2..=4, 2) => Self::standard(data),
            (major, minor) => Err(unknown(&format!("version {major}.{minor}"))),
        }
    }

    /// [MS-OFFCRYPTO] 2.3.4.5.
    fn standard(data: &[u8]) -> Result<Self> {
        let header = data.get(4..).and_then(CryptoApi::parse);
        let header = header.ok_or_else(broken_info)?;
        let aes128 = header.algorithm == 0x660E
            || (header.algorithm == 0 && header.flags & CryptoApi::AES != 0);
        if !aes128 || !header.is_sha1() || !matches!(header.key_bits, 0 | 128) {
            return Err(unknown(&format!(
                "algorithms {:#x} and {:#x}, with a key of {} bits",
                header.algorithm, header.hash, header.key_bits
            )));
        }
        let verifier = header.verifier.first_chunk();
        let hash = header.verifier_hash.first_chunk();
        let (verifier, verifier_hash) = verifier.zip(hash).ok_or_else(broken_info)?;
        Ok(Self::Standard {
            salt: header.salt.to_vec(),
            verifier: *verifier,
            verifier_hash: *verifier_hash,
        })
    }

    /// How the package decrypts, if `password` opens it.
    fn open(&self, password: &str) -> io::Result<Option<(Cipher, Option<Integrity>)>> {
        match self {
            Self::Standard {
                salt,
                verifier,
                verifier_hash,
            } => {
                let key = standard_key(salt, password)?;
                let (mut verifier, mut expected) = (*verifier, *verifier_hash);
                key.ecb(&mut verifier);
                key.ecb(&mut expected);
                let hash = Hash::Sha1.digest(&[&verifier]);
                let right = hash.ct_eq(&expected[..hash.len()]);
                let chaining = None;
                Ok(bool::from(right).then_some((Cipher { key, chaining }, None)))
            }
            Self::Agile(agile) => agile.open(password),
        }
    }
}

/// [MS-OFFCRYPTO] 2.3.4.7, for a key of 128 bits: the first bytes of X1.
fn standard_key(salt: &[u8], password: &str) -> io::Result<Aes> {
    let hash = Hash::Sha1.spin(salt, password, STANDARD_SPIN_COUNT);
    let hash = Hash::Sha1.digest(&[&hash, &[0; 4]]);
    let mut buffer = [0x36; 64];
    for (byte, hash) in buffer.iter_mut().zip(hash) {
        *byte ^= hash;
    }
    Aes::new(&Hash::Sha1.digest(&[&buffer])[..16])
}

impl Agile {
    /// Reads `xml`, the `XmlEncryptionDescriptor`.
    fn parse(xml: &[u8], budget: &mut MemoryBudget) -> Result<Self> {
        let mut xml = XmlReader::new(xml, INFO_STREAM);
        let read = Self::read(&mut xml, budget);
        xml.release(budget);
        read.map_err(|error| match error.kind() {
            ErrorKind::Corrupt => broken_info(),
            _ => error,
        })
    }

    fn read(xml: &mut XmlReader<&[u8]>, budget: &mut MemoryBudget) -> Result<Self> {
        let (mut package, mut integrity, mut password) = (None, None, None);
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    if element.is(ENCRYPTION_NS, "keyData") {
                        package = Some(Params::read(&element)?);
                    } else if element.is(ENCRYPTION_NS, "dataIntegrity") {
                        let key = blocks(&element, "encryptedHmacKey")?;
                        integrity = Some((key, blocks(&element, "encryptedHmacValue")?));
                    } else if element.is(PASSWORD_NS, "encryptedKey") {
                        password = Some(PasswordKey::read(&element)?);
                    }
                }
                XmlEvent::Eof => break,
                _ => {}
            }
        }
        let package = package.ok_or_else(broken_info)?;
        let password = password.ok_or_else(|| unknown("it has no key for a password"))?;
        let short = |bytes: &[u8], len| bytes.len() < len;
        if short(&password.key_value, package.key_len)
            || integrity
                .as_ref()
                .is_some_and(|(_, value)| short(value, package.hash.digest(&[]).len()))
        {
            return Err(broken_info());
        }
        Ok(Self {
            package,
            integrity,
            password,
        })
    }

    fn open(&self, password: &str) -> io::Result<Option<(Cipher, Option<Integrity>)>> {
        let Params {
            hash,
            key_len,
            salt,
        } = &self.password.params;
        let spun = hash.spin(salt, password, self.password.spin_count);
        // 2.3.4.13: each value has a key of its own, and the salt as vector.
        let value = |encrypted: &[u8], block_key: &[u8]| -> io::Result<Vec<u8>> {
            let key = Aes::new(&fit(&hash.digest(&[&spun, block_key]), *key_len))?;
            let mut value = encrypted.to_vec();
            key.cbc(salt, &mut value);
            Ok(value)
        };
        let input = value(&self.password.verifier_input, &VERIFIER_INPUT)?;
        let expected = value(&self.password.verifier_value, &VERIFIER_VALUE)?;
        // Without the padding after the bytes of the salt and of the hash.
        let found = hash.digest(&[&input[..input.len().min(salt.len())]]);
        let expected = &expected[..expected.len().min(found.len())];
        if !bool::from(found.ct_eq(expected)) {
            return Ok(None);
        }
        let key = value(&self.password.key_value, &KEY_VALUE)?;
        let Params {
            hash,
            key_len,
            salt,
        } = &self.package;
        let key = Aes::new(&key[..*key_len])?;
        // 2.3.4.14.
        let integrity = self.integrity.as_ref().map(|(hmac_key, hmac_value)| {
            let value = |encrypted: &[u8], block_key: &[u8]| {
                let mut value = encrypted.to_vec();
                key.cbc(&hash.digest(&[salt, block_key]), &mut value);
                value
            };
            Integrity {
                hash: *hash,
                key: value(hmac_key, &HMAC_KEY),
                value: value(hmac_value, &HMAC_VALUE),
            }
        });
        let chaining = Some((*hash, salt.clone()));
        Ok(Some((Cipher { key, chaining }, integrity)))
    }
}

impl Params {
    fn read(element: &Element<'_>) -> Result<Self> {
        let cipher = text(element, "cipherAlgorithm")?;
        let chaining = text(element, "cipherChaining")?;
        let bits = text(element, "keyBits")?;
        let hash = text(element, "hashAlgorithm")?;
        let key_len = match &*bits {
            "128" => Some(16),
            "256" => Some(32),
            _ => None,
        };
        // 2.3.4.10 says `SHA-1`; Office writes `SHA1`.
        let known = match &*hash {
            "SHA1" | "SHA-1" => Some(Hash::Sha1),
            "SHA512" => Some(Hash::Sha512),
            _ => None,
        };
        match key_len.zip(known) {
            Some((key_len, hash)) if cipher == "AES" && chaining == "ChainingModeCBC" => {
                let salt = base64(&text(element, "saltValue")?)
                    .filter(|salt| (1..=MAX_SALT).contains(&salt.len()))
                    .ok_or_else(broken_info)?;
                Ok(Self {
                    hash,
                    key_len,
                    salt,
                })
            }
            _ => Err(unknown(&format!(
                "{cipher:?} of {bits:?} bits, {chaining:?}, {hash:?}"
            ))),
        }
    }
}

impl PasswordKey {
    fn read(element: &Element<'_>) -> Result<Self> {
        let params = Params::read(element)?;
        let rounds: u64 = text(element, "spinCount")?
            .parse()
            .map_err(|_| broken_info())?;
        let spin_count = u32::try_from(rounds)
            .ok()
            .filter(|rounds| *rounds <= MAX_SPIN_COUNT)
            .ok_or_else(|| unknown(&format!("a spinCount of {rounds}, over {MAX_SPIN_COUNT}")))?;
        Ok(Self {
            params,
            spin_count,
            verifier_input: blocks(element, "encryptedVerifierHashInput")?,
            verifier_value: blocks(element, "encryptedVerifierHashValue")?,
            key_value: blocks(element, "encryptedKeyValue")?,
        })
    }
}

/// The attribute `name` of `element`, which must have it.
fn text(element: &Element<'_>, name: &str) -> Result<String> {
    let text = element.attribute(None, name)?.ok_or_else(broken_info)?;
    Ok(text.trim().to_owned())
}

/// The bytes in the attribute `name` of `element`, at least one block of AES
/// and only whole ones.
fn blocks(element: &Element<'_>, name: &str) -> Result<Vec<u8>> {
    base64(&text(element, name)?)
        .filter(|bytes| !bytes.is_empty() && bytes.len().is_multiple_of(BLOCK))
        .ok_or_else(broken_info)
}

/// The integrity check of a package, in clear ([MS-OFFCRYPTO] 2.3.4.14).
struct Integrity {
    hash: Hash,
    /// With its padding, zeros that an HMAC adds to its key anyway.
    key: Vec<u8>,
    /// With its padding.
    value: Vec<u8>,
}

impl Integrity {
    /// Checks `stream` from its start to its end.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if it was changed after the encryption (user
    /// decision, spec §9.5) or cannot be read, [`ErrorKind::Io`] if reading
    /// fails.
    fn check(&self, stream: &mut impl Read) -> Result<()> {
        fn verify<M: Mac + KeyInit>(
            key: &[u8],
            value: &[u8],
            stream: &mut impl Read,
        ) -> io::Result<bool> {
            let mut mac = M::new_from_slice(key).map_err(io::Error::other)?;
            let mut buf = vec![0; 16 * SEGMENT];
            loop {
                match stream.read(&mut buf)? {
                    0 => break,
                    read => mac.update(&buf[..read]),
                }
            }
            Ok(mac.verify_slice(&value[..M::output_size()]).is_ok())
        }
        let right = match self.hash {
            Hash::Sha1 => verify::<Hmac<Sha1>>(&self.key, &self.value, stream),
            Hash::Sha512 => verify::<Hmac<Sha512>>(&self.key, &self.value, stream),
        };
        if right.map_err(read_failed)? {
            Ok(())
        } else {
            Err(broken(
                "its integrity check fails, it was changed after it was encrypted",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use cbc::Encryptor;
    use cbc::cipher::{BlockCipherEncrypt, BlockModeEncrypt, KeyIvInit};

    use super::*;
    use crate::encryption::tests::PASSWORD;
    use crate::encryption::{FIXED_PASSWORD, encode};
    use crate::memory;
    use crate::xlsx::{Reader, Writer};
    use crate::{ReadOptions, SheetOptions, Value, WriteOptions};

    const SALT: [u8; 16] = *b"salt of the keys";
    const PACKAGE_SALT: [u8; 16] = *b"fedcba9876543210";
    const SPIN_COUNT: u32 = 1000;

    /// The two streams of an encrypted xlsx.
    #[derive(Clone)]
    struct Streams {
        info: Vec<u8>,
        package: Vec<u8>,
    }

    impl Streams {
        fn file(&self) -> Cursor<Vec<u8>> {
            let mut file = ::cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
            for (name, bytes) in [(INFO_STREAM, &self.info), (PACKAGE_STREAM, &self.package)] {
                file.create_stream(name).unwrap().write_all(bytes).unwrap();
            }
            file.into_inner()
        }

        fn open(&self, password: &str) -> Result<Reader<Cursor<Vec<u8>>>> {
            Reader::open(self.file(), ReadOptions::default().password(password))
        }

        /// The XML of Agile with `from` replaced.
        fn with(&self, from: &str, to: &str) -> Self {
            let xml = std::str::from_utf8(&self.info[8..]).unwrap();
            assert!(xml.contains(from), "{from}");
            let info = [&self.info[..8], xml.replace(from, to).as_bytes()].concat();
            let package = self.package.clone();
            Self { info, package }
        }
    }

    /// `data` with zeros up to a whole block, encrypted in CBC.
    fn cbc(key: &[u8], iv: &[u8], data: &[u8]) -> Vec<u8> {
        fn run<E: BlockModeEncrypt<BlockSize = U16>>(mut encryptor: E, data: &mut [u8]) {
            encryptor.encrypt_blocks(Array::slice_as_chunks_mut(data).0);
        }
        let mut data = data.to_vec();
        data.resize(data.len().next_multiple_of(BLOCK), 0);
        let iv = fit(iv, BLOCK);
        if key.len() == 16 {
            run(
                Encryptor::<Aes128>::new_from_slices(key, &iv).unwrap(),
                &mut data,
            );
        } else {
            run(
                Encryptor::<Aes256>::new_from_slices(key, &iv).unwrap(),
                &mut data,
            );
        }
        data
    }

    fn hmac(hash: Hash, key: &[u8], data: &[u8]) -> Vec<u8> {
        fn run<M: Mac + KeyInit>(key: &[u8], data: &[u8]) -> Vec<u8> {
            let mac = <M as KeyInit>::new_from_slice(key).unwrap();
            mac.chain_update(data).finalize().into_bytes().to_vec()
        }
        match hash {
            Hash::Sha1 => run::<Hmac<Sha1>>(key, data),
            Hash::Sha512 => run::<Hmac<Sha512>>(key, data),
        }
    }

    /// `plain` as [MS-OFFCRYPTO] 2.3.4.10-2.3.4.15 encrypt it, with keys of
    /// `key_len` bytes.
    fn agile(plain: &[u8], password: &str, hash: Hash, key_len: usize) -> Streams {
        let secret = fit(b"a secret key", key_len);
        let mut package = (plain.len() as u64).to_le_bytes().to_vec();
        for (number, segment) in (0_u32..).zip(plain.chunks(SEGMENT)) {
            let iv = hash.digest(&[&PACKAGE_SALT, &number.to_le_bytes()]);
            package.extend(cbc(&secret, &iv, segment));
        }
        let spun = hash.spin(&SALT, password, SPIN_COUNT);
        let value = |bytes: &[u8], block_key: &[u8]| {
            let key = fit(&hash.digest(&[&spun, block_key]), key_len);
            encode(&cbc(&key, &SALT, bytes))
        };
        let hash_len = hash.digest(&[]).len();
        let hmac_key = vec![7; hash_len];
        let integrity = |bytes: &[u8], block_key: &[u8]| {
            let iv = hash.digest(&[&PACKAGE_SALT, block_key]);
            encode(&cbc(&secret, &iv, bytes))
        };
        let verifier = b"a verifier of 16";
        let name = if hash_len == 20 { "SHA1" } else { "SHA512" };
        let params = format!(
            r#"saltSize="16" blockSize="16" keyBits="{}" hashSize="{hash_len}" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" hashAlgorithm="{name}""#,
            key_len * 8,
        );
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<encryption xmlns="{ENCRYPTION_NS}" xmlns:p="{PASSWORD_NS}"><keyData {params} saltValue="{}"/><dataIntegrity encryptedHmacKey="{}" encryptedHmacValue="{}"/><keyEncryptors><keyEncryptor uri="{PASSWORD_NS}"><p:encryptedKey spinCount="{SPIN_COUNT}" {params} saltValue="{}" encryptedVerifierHashInput="{}" encryptedVerifierHashValue="{}" encryptedKeyValue="{}"/></keyEncryptor></keyEncryptors></encryption>"#,
            encode(&PACKAGE_SALT),
            integrity(&hmac_key, &HMAC_KEY),
            integrity(&hmac(hash, &hmac_key, &package), &HMAC_VALUE),
            encode(&SALT),
            value(verifier, &VERIFIER_INPUT),
            value(&hash.digest(&[verifier]), &VERIFIER_VALUE),
            value(&secret, &KEY_VALUE),
        );
        let mut info = vec![4, 0, 4, 0, 0x40, 0, 0, 0];
        info.extend(xml.as_bytes());
        Streams { info, package }
    }

    /// `plain` as [MS-OFFCRYPTO] 2.3.4.5-2.3.4.9 encrypt it.
    fn standard(plain: &[u8], password: &str) -> Streams {
        let Aes::Aes128(key) = standard_key(&SALT, password).unwrap() else {
            unreachable!("the key has 128 bits");
        };
        let ecb = |data: &[u8]| {
            let mut data = data.to_vec();
            data.resize(data.len().next_multiple_of(BLOCK), 0);
            key.encrypt_blocks(Array::slice_as_chunks_mut(&mut data).0);
            data
        };
        let mut info = vec![4, 0, 2, 0];
        // Flags and size; then the EncryptionHeader, with an empty name.
        for word in [0x24_u32, 34, 0x24, 0, 0x660E, 0x8004, 128, 0x18, 0, 0] {
            info.extend(word.to_le_bytes());
        }
        info.extend([0; 2]);
        info.extend(16_u32.to_le_bytes());
        info.extend(SALT);
        info.extend(ecb(b"a verifier of 16"));
        info.extend(20_u32.to_le_bytes());
        info.extend(ecb(&Sha1::digest(b"a verifier of 16")));
        let mut package = (plain.len() as u64).to_le_bytes().to_vec();
        package.extend(ecb(plain));
        Streams { info, package }
    }

    /// An xlsx with `rows` distinct strings of 600 characters on each of two
    /// Sheets.
    fn plain(rows: u32) -> Vec<u8> {
        let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
        for sheet in ["one", "two"] {
            writer.start_sheet(sheet, SheetOptions::default()).unwrap();
            for row in 0..rows {
                let text = format!("{sheet} {row} {}", "é€x".repeat(200));
                let number = Value::Number(f64::from(row) + 0.5);
                let cells = [(0, number.into()), (1, Value::from(&*text).into())];
                writer.add_row(row, cells, None).unwrap();
            }
        }
        writer.finish().unwrap()
    }

    /// The Cells of every Sheet.
    fn read<R: Read + Seek>(reader: &mut Reader<R>) -> Vec<String> {
        let mut cells = Vec::new();
        for sheet in 0..reader.sheets().unwrap().len() {
            reader.select_sheet(sheet).unwrap();
            while let Some(row) = reader.next_row().unwrap() {
                cells.extend(row.cells().map(|(_, cell)| format!("{:?}", cell.value())));
            }
        }
        cells
    }

    fn corrupt<T>(opened: Result<T>, why: &str) {
        let error = opened.map(|_| ()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
        assert!(error.to_string().contains(why), "{error}");
    }

    // Spec §9.5, §10.3: each encryption reads as the xlsx in clear, across
    // its segments, with the strings in encrypted temporary files. The real
    // files are in the corpus and in `protection-encrypted.xlsx`.
    #[test]
    fn an_encrypted_xlsx_reads_as_in_clear() {
        let plain = plain(3000);
        assert!(plain.len() > 10 * SEGMENT);
        let options = || ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = Reader::open(Cursor::new(&plain), options()).unwrap();
        let expected = read(&mut reader);
        assert_eq!(expected.len(), 12_000);
        assert!(format!("{:?}", reader.temp_dir()).contains("encrypted: false"));
        for (name, streams) in [
            ("sha1 128", agile(&plain, PASSWORD, Hash::Sha1, 16)),
            ("sha1 256", agile(&plain, PASSWORD, Hash::Sha1, 32)),
            ("sha512 128", agile(&plain, PASSWORD, Hash::Sha512, 16)),
            ("sha512 256", agile(&plain, PASSWORD, Hash::Sha512, 32)),
            ("standard", standard(&plain, PASSWORD)),
        ] {
            let mut reader = Reader::open(streams.file(), options().password(PASSWORD)).unwrap();
            assert!(read(&mut reader) == expected, "{name}");
            assert!(format!("{:?}", reader.temp_dir()).contains("encrypted: true"));
            let error = streams.open("pass").unwrap_err();
            assert!(error.is_wrong_password(), "{name}");
        }
    }

    // Spec §9.5: Excel opens it without asking, whatever password it is
    // given.
    #[test]
    fn the_fixed_password_of_excel_opens_by_itself() {
        let plain = plain(1);
        for streams in [
            agile(&plain, FIXED_PASSWORD, Hash::Sha512, 32),
            standard(&plain, FIXED_PASSWORD),
        ] {
            assert!(streams.open("").is_ok());
            assert!(streams.open("another").is_ok());
        }
    }

    // Spec §9.5, user decision: a package changed after the encryption does
    // not open; without a `dataIntegrity` there is nothing to check.
    #[test]
    fn a_failed_integrity_check_is_corrupt() {
        for hash in [Hash::Sha1, Hash::Sha512] {
            let whole = agile(&plain(1), PASSWORD, hash, 32);
            let mut changed = whole.clone();
            // The padding of the last segment: the ZIP itself is whole.
            changed.package.extend([0; 16]);
            corrupt(changed.open(PASSWORD), "integrity check fails");
            let unchecked = changed.with("<dataIntegrity ", "<other ");
            assert!(unchecked.open(PASSWORD).is_ok());
            // The password comes first.
            assert!(changed.open("pass").unwrap_err().is_wrong_password());
        }
    }

    // Spec §8.4: a package that ends before its bytes, or is not there.
    #[test]
    fn a_package_cut_short_is_corrupt() {
        let whole = standard(&plain(1), PASSWORD);
        for len in [0, 7, 8, 100, whole.package.len() - 16] {
            let mut cut = whole.clone();
            cut.package.truncate(len);
            corrupt(cut.open(PASSWORD), "EncryptedPackage is cut short");
        }
        let mut huge = whole.clone();
        huge.package[..8].copy_from_slice(&u64::MAX.to_le_bytes());
        corrupt(huge.open(PASSWORD), "EncryptedPackage is cut short");

        let mut file = ::cfb::CompoundFile::open(whole.file()).unwrap();
        file.remove_stream(PACKAGE_STREAM).unwrap();
        let options = || ReadOptions::default().password(PASSWORD);
        corrupt(
            Reader::open(file.into_inner(), options()),
            "no EncryptedPackage",
        );
        let mut file = ::cfb::CompoundFile::open(whole.file()).unwrap();
        file.remove_stream(INFO_STREAM).unwrap();
        corrupt(Reader::open(file.into_inner(), options()), "Compound File");
    }

    // CONTRIBUTING: a count read from the file is never preallocated.
    #[test]
    fn a_declared_size_of_the_info_is_not_preallocated() {
        // 4096 bytes are one sector of the Compound File.
        let streams = Streams {
            info: vec![0; 4096],
            package: Vec::new(),
        };
        let mut file = streams.file().into_inner();
        let name: Vec<u8> = utf16(INFO_STREAM);
        let entry = file.windows(name.len()).position(|w| w == name).unwrap();
        // The size is at offset 120 of the directory entry ([MS-CFB] 2.6.1).
        file[entry + 120..entry + 128].copy_from_slice(&100_000_000u64.to_le_bytes());
        let options = ReadOptions::default().password(PASSWORD);
        let error = Reader::open(Cursor::new(file), options)
            .map(|_| ())
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
    }

    // Spec §9.5: an encryption that cellstream does not know says why, with
    // and without a password; more than 1,000,000 rounds are one of them
    // (user decision).
    #[test]
    fn an_unknown_encryption_says_why() {
        let known = agile(b"", PASSWORD, Hash::Sha512, 32);
        let old = standard(b"", PASSWORD);
        let with = |streams: &Streams, at: usize, byte: u8| {
            let mut streams = streams.clone();
            streams.info[at] = byte;
            streams
        };
        let spin =
            |count: &str| known.with("spinCount=\"1000\"", &format!("spinCount=\"{count}\""));
        for (streams, why) in [
            (with(&known, 2, 3), "version 4.3"),
            // AES of 256 bits, MD5, a key of 192 bits.
            (
                with(&old, 20, 0x10),
                "algorithms 0x6610 and 0x8004, with a key of 128 bits",
            ),
            (
                with(&old, 24, 0x03),
                "algorithms 0x660e and 0x8003, with a key of 128 bits",
            ),
            (
                with(&old, 28, 192),
                "algorithms 0x660e and 0x8004, with a key of 192 bits",
            ),
            (spin("1000001"), "a spinCount of 1000001, over 1000000"),
            (
                spin("99999999999"),
                "a spinCount of 99999999999, over 1000000",
            ),
            (
                known.with("\"SHA512\"", "\"SHA384\""),
                "\"AES\" of \"256\" bits, \"ChainingModeCBC\", \"SHA384\"",
            ),
            (
                known.with("\"256\"", "\"192\""),
                "\"AES\" of \"192\" bits, \"ChainingModeCBC\", \"SHA512\"",
            ),
            (
                known.with("ChainingModeCBC", "ChainingModeCFB"),
                "\"AES\" of \"256\" bits, \"ChainingModeCFB\", \"SHA512\"",
            ),
            (
                known.with("p:encryptedKey", "p:other"),
                "it has no key for a password",
            ),
        ] {
            for password in ["", PASSWORD] {
                let error = streams.open(password).map(|_| ()).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::Encrypted, "{error}");
                assert!(!error.is_wrong_password());
                assert!(error.to_string().ends_with(why), "{error}");
            }
        }
        // As many rounds as the most allowed are read, not refused.
        let most = spin("1000000");
        assert!(Encryption::parse(&most.info, &mut memory::budget()).is_ok());
    }

    #[test]
    fn a_broken_info_says_why() {
        let known = agile(b"", PASSWORD, Hash::Sha1, 16);
        let old = standard(b"", PASSWORD);
        let mut broken: Vec<Vec<u8>> = [&old.info, &known.info]
            .into_iter()
            .flat_map(|info| (0..info.len()).map(|len| info[..len].to_vec()))
            .collect();
        for (from, to) in [
            (" saltValue=", " other="),
            (" spinCount=", " other="),
            ("spinCount=\"1000\"", "spinCount=\"-1\""),
            (" encryptedKeyValue=\"", " encryptedKeyValue=\"A"),
            (
                " encryptedHmacValue=\"",
                " encryptedHmacValue=\"\" other=\"",
            ),
            ("<keyData ", "<other "),
        ] {
            broken.push(known.with(from, to).info);
        }
        let mut budget = memory::budget();
        for info in &broken {
            let error = Encryption::parse(info, &mut budget)
                .map(|_| ())
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Encrypted);
            assert!(error.to_string().ends_with("stream is broken"), "{error}");
        }
        assert_eq!(budget.used(), 0);
    }
}
