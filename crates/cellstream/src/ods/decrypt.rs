//! The manifest of the package (ODF 1.4 Part 2 §4) and the decryption of an
//! ods when reading (spec §9.5; ODF 1.4 Part 2 §3.4).

use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

use aes::Aes256;
use argon2::{Algorithm, Argon2, Params, Version};
use blowfish::Blowfish;
use cbc::cipher::KeyInit;
use sha1::{Digest, Sha1};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use super::meta::META;
use super::reader::check_mimetype;
use super::settings::SETTINGS;
use super::styles::STYLES;
use super::{CONTENT, LOEXT_NS, MANIFEST_NS, corrupt};
use crate::encryption::{self, base64};
use crate::memory::{Charge, MemoryBudget};
use crate::options::CommonOptions;
use crate::temp::TempFile;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_cipher::{Deciphered, EntryCipher, gcm_tag_is_right};
use crate::zip_source::{ZipSource, entry_error, part_key};
use crate::{Error, Location, Result};

/// The manifest of the package (ODF 1.4 Part 2 §3.2).
pub(super) const MANIFEST: &str = "META-INF/manifest.xml";
/// The one entry of a package that `LibreOffice` 24.8 and later encrypt
/// whole: another package.
const ENCRYPTED_PACKAGE: &str = "encrypted-package";

/// The most rounds of PBKDF2: ten times those of `LibreOffice` (spec §9.5).
const MAX_ROUNDS: u32 = 1_000_000;
/// The most memory of Argon2id, in KiB, twice that of `LibreOffice`, and the
/// most passes over it, which are 3 in its files (spec §9.5).
const MAX_ARGON2_MEMORY: u32 = 128 * 1024;
const MAX_ARGON2_PASSES: u32 = 10;
/// The most bytes of an attribute of the encryption that count: a salt of
/// 16 bytes takes 24. Of fixed size, outside the Memory Budget.
const MAX_ATTRIBUTE: usize = 1024;
/// The longest key of Blowfish.
const MAX_KEY: usize = 56;
/// The compressed bytes that a checksum covers (ODF 1.4 Part 2 §4.16.3).
pub(super) const CHECKED: u64 = 1024;
/// The algorithms that the Writer names and the Reader knows (§4.16; XML
/// Encryption 1.1 §5): a part, its start key and its checksum.
pub(super) const AES_CBC: &str = "http://www.w3.org/2001/04/xmlenc#aes256-cbc";
pub(super) const SHA256: &str = "http://www.w3.org/2000/09/xmldsig#sha256";
pub(super) const SHA256_1K: &str = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0#sha256-1k";

fn unknown(reason: &str) -> Error {
    encryption::unknown("ods", reason)
}

/// The error of an encryption whose description cannot be read.
fn broken_manifest() -> Error {
    unknown("the encryption data in its manifest are broken")
}

/// The ZIP archive of an ods: the source itself, or the package that was
/// encrypted whole in it, in a temporary file.
pub(super) enum Package<R> {
    Source(R),
    Whole(TempFile),
}

impl<R: Read + Seek> Read for Package<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Source(source) => source.read(buf),
            Self::Whole(file) => file.read(buf),
        }
    }
}

impl<R: Read + Seek> Seek for Package<R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Source(source) => source.seek(to),
            Self::Whole(file) => file.seek(to),
        }
    }
}

/// The package in `source`, a spreadsheet, whose entries read in clear with
/// the password of `options`, and whether it was encrypted; one without a
/// manifest is not (spec §9.3, user decision in 6.10).
///
/// # Errors
///
/// - [`crate::ErrorKind::UnsupportedFormat`] for another document;
/// - [`crate::ErrorKind::Encrypted`] if the password is missing or wrong, or
///   if cellstream does not know the encryption;
/// - [`crate::ErrorKind::Corrupt`] for a ZIP or a manifest that cannot be
///   read, and for an encrypted entry that is missing or damaged;
/// - [`crate::ErrorKind::MemoryBudgetExceeded`] if the central directory or
///   an XML event does not fit;
/// - [`crate::ErrorKind::Io`] if reading fails, or writing the temporary
///   file of a package encrypted whole.
pub(super) fn open<R: Read + Seek>(
    source: R,
    options: &CommonOptions,
    budget: &mut MemoryBudget,
) -> Result<(ZipSource<Package<R>>, bool)> {
    let mut zip = ZipSource::new(Package::Source(source), budget)?;
    check_mimetype(&mut zip)?;
    let Some(encryption) = Encryption::read(&mut zip, budget)? else {
        return Ok((zip, false));
    };
    let is_whole = matches!(encryption.parts.get(Kind::Whole as usize), Some(Some(_)));
    let mut parts = encryption.parts.into_iter().flatten();
    let first = parts.next().ok_or_else(broken_manifest)?.finish()?;
    let Some(password) = options.password() else {
        return Err(encryption::missing_password("ods"));
    };
    let cipher = first.open(&mut zip, password)?;
    zip.decrypt(&first.path, cipher, first.size);
    if !is_whole {
        // `other` counts only when no part that is read is encrypted.
        for part in parts.filter(|part| part.kind != Kind::Other) {
            let part = part.finish()?;
            zip.decrypt(&part.path, part.cipher(password)?, part.size);
        }
        return Ok((zip, true));
    }
    // The archive needs a seek, and the package is compressed.
    let mut file = options.temp_dir(true).file()?;
    let mut entry = zip.entry(ENCRYPTED_PACKAGE)?.ok_or_else(missing_part)?;
    io::copy(&mut entry, &mut file).map_err(|error| {
        Error::carried_by(&error)
            .unwrap_or_else(|| Error::io("cannot write the decrypted ods", error))
    })?;
    drop(entry);
    zip.release(budget);
    let mut zip = ZipSource::new(Package::Whole(file), budget)?;
    check_mimetype(&mut zip)?;
    match Encryption::read(&mut zip, budget)? {
        Some(_) => Err(unknown("the package in it is encrypted too")),
        None => Ok((zip, true)),
    }
}

fn missing_part() -> Error {
    corrupt(
        Location::in_part(MANIFEST),
        "an encrypted part of the manifest is missing",
    )
}

/// Reads the manifest in `data` and derives the key of each encrypted part,
/// if it asks for few rounds (spec §12).
#[cfg(fuzzing)]
pub(crate) fn fuzz_manifest(data: &[u8], budget: &mut MemoryBudget) {
    let mut xml = XmlReader::new(data, MANIFEST);
    let Ok(Some(encryption)) = Encryption::parse(&mut xml, budget, None) else {
        return;
    };
    for part in encryption.parts.into_iter().flatten() {
        if let Ok(part) = part.finish()
            && matches!(
                part.derivation,
                Derivation::Pbkdf2(..=encryption::FUZZ_ROUNDS)
            )
        {
            let _ = part.cipher("a");
        }
    }
}

/// Which entry of the package a [`Draft`] describes, in the order in which
/// they are looked for to check the password.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Whole,
    Content,
    Styles,
    Meta,
    Settings,
    /// Of these, the first: cellstream does not read them, but a Workbook
    /// with one is encrypted (spec §9.3, user decision in 6.25).
    Other,
}

impl Kind {
    fn of(path: &str) -> Self {
        let key = part_key(path);
        [
            (ENCRYPTED_PACKAGE, Self::Whole),
            (CONTENT, Self::Content),
            (STYLES, Self::Styles),
            (META, Self::Meta),
            (SETTINGS, Self::Settings),
        ]
        .into_iter()
        .find(|(name, _)| part_key(name) == key)
        .map_or(Self::Other, |(_, kind)| kind)
    }
}

/// What the manifest says of the encryption.
struct Encryption {
    /// At most one [`Draft`] for each [`Kind`], in the slot of its number;
    /// after those, every one when the caller asks for them.
    parts: Vec<Option<Draft>>,
}

impl Encryption {
    /// Reads the manifest of `zip`; `None` if there is none, or no
    /// `encryption-data` anywhere in it (spec §9.3, user decision in 6.25).
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Corrupt`] for a manifest that is not well formed,
    /// [`crate::ErrorKind::MemoryBudgetExceeded`] for an XML event that does
    /// not fit, [`crate::ErrorKind::Io`] if reading fails.
    fn read<R: Read + Seek>(
        zip: &mut ZipSource<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<Self>> {
        let Some(entry) = zip.entry(MANIFEST)? else {
            return Ok(None);
        };
        let mut xml = XmlReader::new(BufReader::new(entry), MANIFEST);
        let read = Self::parse(&mut xml, budget, None);
        xml.release(budget);
        read
    }

    /// With `every`, each encrypted entry has its slot, counted in it.
    fn parse<B: BufRead>(
        xml: &mut XmlReader<B>,
        budget: &mut MemoryBudget,
        mut every: Option<&mut Charge>,
    ) -> Result<Option<Self>> {
        let mut parts: Vec<Option<Draft>> = std::iter::repeat_with(|| None)
            .take(if every.is_some() { 0 } else { 6 })
            .collect();
        let mut encrypted = false;
        let mut depth = 0_usize;
        // The open file entry, and the slot of the encryption data in it.
        let mut file: Option<Draft> = None;
        let mut slot: Option<usize> = None;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    if depth == 1 && !element.is(MANIFEST_NS, "manifest") {
                        return Err(corrupt(
                            Location::in_part(MANIFEST),
                            "the root is not manifest",
                        ));
                    }
                    if element.is(MANIFEST_NS, "file-entry") {
                        slot = None;
                        file = Some(Draft::of(&element)?);
                    } else if element.is(MANIFEST_NS, "encryption-data") {
                        encrypted = true;
                        if let Some(charge) = every.as_deref_mut() {
                            slot = None;
                            if let Some(file) = file.take() {
                                // Its strings are a few hundred bytes.
                                let bytes = size_of::<Draft>() + file.path.len() + 256;
                                charge.add(budget, bytes)?;
                                slot = Some(parts.len());
                                parts.push(Some(file));
                            }
                        } else {
                            // Of two for one part, the first.
                            slot = file.as_ref().map(|file| file.kind as usize);
                            slot = slot.filter(|slot| parts[*slot].is_none());
                            if let Some(slot) = slot {
                                parts[slot] = file.take();
                            }
                        }
                    }
                    if let Some(part) = slot.and_then(|slot| parts[slot].as_mut()) {
                        part.child(&element)?;
                    }
                }
                XmlEvent::End => depth = depth.saturating_sub(1),
                XmlEvent::Eof => return Ok(encrypted.then_some(Self { parts })),
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
    }
}

/// Makes every encrypted entry of `zip`, which `password` opened, read in
/// clear: also those that [`open`] leaves, which only the Editor copies.
///
/// # Errors
///
/// Those of [`open`].
pub(super) fn decrypt_rest<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    password: &str,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let Some(entry) = zip.entry(MANIFEST)? else {
        return Ok(());
    };
    let mut xml = XmlReader::new(BufReader::new(entry), MANIFEST);
    let mut charge = Charge::default();
    let read = Encryption::parse(&mut xml, budget, Some(&mut charge));
    xml.release(budget);
    let done = read.and_then(|encryption| {
        let drafts = encryption.into_iter().flat_map(|e| e.parts);
        // The first six slots are those of [`Kind`], empty here.
        for part in drafts.flatten() {
            let part = part.finish()?;
            if zip.is_decrypted(&part.path) {
                continue;
            }
            let cipher = part.open(zip, password)?;
            zip.decrypt(&part.path, cipher, part.size);
        }
        Ok(())
    });
    charge.clear(budget);
    done
}

/// The attributes of the encryption of a file entry as they are in the
/// manifest (ODF 1.4 Part 2 §4.3-§4.7), empty for one that is missing.
struct Draft {
    kind: Kind,
    path: String,
    size: String,
    checksum_type: String,
    checksum: String,
    algorithm: String,
    vector: String,
    start_key: String,
    derivation: String,
    key_size: String,
    salt: String,
    rounds: String,
    /// The memory, the passes and the lanes of Argon2id.
    argon2: [String; 3],
}

/// The attribute `local` of `element`, empty if it is missing or longer
/// than any that cellstream knows.
fn text(element: &Element<'_>, namespace: &str, local: &str) -> Result<String> {
    let text = element.attribute(Some(namespace), local)?;
    let text = text.as_deref().map_or("", str::trim);
    Ok(if text.len() > MAX_ATTRIBUTE {
        String::new()
    } else {
        text.to_owned()
    })
}

impl Draft {
    /// The file entry `element`, §4.3.
    fn of(element: &Element<'_>) -> Result<Self> {
        let path = text(element, MANIFEST_NS, "full-path")?;
        Ok(Self {
            kind: Kind::of(&path),
            path,
            size: text(element, MANIFEST_NS, "size")?,
            checksum_type: String::new(),
            checksum: String::new(),
            algorithm: String::new(),
            vector: String::new(),
            start_key: String::new(),
            derivation: String::new(),
            key_size: String::new(),
            salt: String::new(),
            rounds: String::new(),
            argon2: Default::default(),
        })
    }

    /// Takes what `element`, the `encryption-data` or an element after it,
    /// says.
    fn child(&mut self, element: &Element<'_>) -> Result<()> {
        let get = |local| text(element, MANIFEST_NS, local);
        if element.is(MANIFEST_NS, "encryption-data") {
            self.checksum_type = get("checksum-type")?;
            self.checksum = get("checksum")?;
        } else if element.is(MANIFEST_NS, "algorithm") {
            self.algorithm = get("algorithm-name")?;
            self.vector = get("initialisation-vector")?;
        } else if element.is(MANIFEST_NS, "start-key-generation") {
            self.start_key = get("start-key-generation-name")?;
        } else if element.is(MANIFEST_NS, "key-derivation") {
            self.derivation = get("key-derivation-name")?;
            self.key_size = get("key-size")?;
            self.salt = get("salt")?;
            self.rounds = get("iteration-count")?;
            for (value, local) in
                self.argon2
                    .iter_mut()
                    .zip(["argon2-memory", "argon2-iterations", "argon2-lanes"])
            {
                *value = text(element, LOEXT_NS, local)?;
            }
        }
        Ok(())
    }

    /// What it says, if cellstream knows it.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Encrypted`] with the reason if it does not.
    fn finish(self) -> Result<Part> {
        let vector = || base64(&self.vector).ok_or_else(broken_manifest);
        // §4.16.1; XML Encryption 1.1 §5.2.
        let algorithm = match &*self.algorithm {
            "Blowfish CFB" | "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0#blowfish" => {
                PartAlgorithm::Blowfish(vector()?.try_into().map_err(|_| broken_manifest())?)
            }
            AES_CBC => PartAlgorithm::AesCbc(vector()?.try_into().map_err(|_| broken_manifest())?),
            // Its tag covers the whole entry: checked when opening.
            "http://www.w3.org/2009/xmlenc11#aes256-gcm" => PartAlgorithm::AesGcm,
            other => return Err(unknown(&format!("the algorithm {other:?}"))),
        };
        // §4.16.7.
        let key_len = match &*self.key_size {
            "" => 16,
            size => size.parse().map_err(|_| broken_manifest())?,
        };
        let fits = match algorithm {
            PartAlgorithm::Blowfish(_) => (4..=MAX_KEY).contains(&key_len),
            _ => key_len == 32,
        };
        if !fits {
            return Err(unknown(&format!("a key of {key_len} bytes")));
        }
        // §4.16.6, whose default is SHA1.
        let start_hash = match &*self.start_key {
            "" | "SHA1" | "http://www.w3.org/2000/09/xmldsig#sha1" => Hash::Sha1,
            SHA256 | "http://www.w3.org/2001/04/xmlenc#sha256" => Hash::Sha256,
            other => return Err(unknown(&format!("the start key {other:?}"))),
        };
        let salt = base64(&self.salt)
            .filter(|salt| !salt.is_empty())
            .ok_or_else(broken_manifest)?;
        // §4.16.9, and the one of LibreOffice.
        let derivation = match &*self.derivation {
            "PBKDF2" | "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0#pbkdf2" => {
                Derivation::Pbkdf2(within(&self.rounds, MAX_ROUNDS, "rounds of PBKDF2")?)
            }
            "urn:org:documentfoundation:names:experimental:office:manifest:argon2id" => {
                let [memory, passes, lanes] = &self.argon2;
                let memory = within(memory, MAX_ARGON2_MEMORY, "KiB of memory for Argon2id")?;
                let passes = within(passes, MAX_ARGON2_PASSES, "passes of Argon2id")?;
                let lanes = lanes.parse().map_err(|_| broken_manifest())?;
                if salt.len() < argon2::MIN_SALT_LEN {
                    return Err(broken_manifest());
                }
                Derivation::Argon2id(
                    Params::new(memory, passes, lanes, Some(key_len))
                        .map_err(|_| broken_manifest())?,
                )
            }
            other => return Err(unknown(&format!("the key derivation {other:?}"))),
        };
        // Only the two forms of spec §9.5: a whole package without its tag
        // could give rows of a changed file.
        let whole = self.kind == Kind::Whole;
        match (&algorithm, &derivation) {
            (PartAlgorithm::AesGcm, Derivation::Argon2id(_)) if whole => {}
            (PartAlgorithm::Blowfish(_) | PartAlgorithm::AesCbc(_), Derivation::Pbkdf2(_))
                if !whole => {}
            _ => {
                return Err(unknown(&format!(
                    "{:?} with {:?} for {:?}",
                    self.algorithm, self.derivation, self.path
                )));
            }
        }
        // §4.16.3. AES-GCM has its tag.
        let checksum = match (&algorithm, &*self.checksum_type) {
            (PartAlgorithm::AesGcm, _) => None,
            (_, "SHA1/1K" | "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0#sha1-1k") => {
                Some(Hash::Sha1)
            }
            (_, SHA256_1K) => Some(Hash::Sha256),
            (_, other) => return Err(unknown(&format!("the checksum {other:?}"))),
        };
        let checksum = checksum
            .map(|hash| {
                base64(&self.checksum)
                    .filter(|sum| sum.len() == hash.digest(&[]).len())
                    .map(|sum| (hash, sum))
                    .ok_or_else(broken_manifest)
            })
            .transpose()?;
        Ok(Part {
            size: self.size.parse().map_err(|_| broken_manifest())?,
            path: self.path,
            algorithm,
            start_hash,
            derivation,
            salt,
            key_len,
            checksum,
        })
    }
}

/// The number in `text`, from 1 to `most`; `what` it counts is for the error.
fn within(text: &str, most: u32, what: &str) -> Result<u32> {
    let number: u64 = text.parse().map_err(|_| broken_manifest())?;
    match u32::try_from(number) {
        Ok(0) => Err(broken_manifest()),
        Ok(number) if number <= most => Ok(number),
        _ => Err(unknown(&format!("{number} {what}, over {most}"))),
    }
}

/// An encrypted entry of the package.
struct Part {
    path: String,
    /// The bytes in clear, inflated (ODF 1.4 Part 2 §4.16.13).
    size: u64,
    algorithm: PartAlgorithm,
    start_hash: Hash,
    derivation: Derivation,
    salt: Vec<u8>,
    key_len: usize,
    /// Of the first [`CHECKED`] compressed bytes in clear.
    checksum: Option<(Hash, Vec<u8>)>,
}

/// An algorithm, with its initialization vector.
enum PartAlgorithm {
    Blowfish([u8; 8]),
    AesCbc([u8; 16]),
    AesGcm,
}

enum Derivation {
    /// With HMAC-SHA-1, and this many rounds.
    Pbkdf2(u32),
    Argon2id(Params),
}

#[derive(Clone, Copy)]
enum Hash {
    Sha1,
    Sha256,
}

impl Hash {
    fn digest(self, bytes: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha1 => Sha1::digest(bytes).to_vec(),
            Self::Sha256 => Sha256::digest(bytes).to_vec(),
        }
    }
}

impl Part {
    /// How the entry decrypts with `password` (ODF 1.4 Part 2 §3.4.2).
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::Io`] without the memory that Argon2id needs.
    fn cipher(&self, password: &str) -> Result<EntryCipher> {
        let failed = |error| Error::io("cannot decrypt the ods", error);
        let start_key = self.start_hash.digest(password.as_bytes());
        let mut key = [0; MAX_KEY];
        let key = &mut key[..self.key_len];
        match &self.derivation {
            Derivation::Pbkdf2(rounds) => {
                pbkdf2::pbkdf2_hmac::<Sha1>(&start_key, &self.salt, *rounds, key);
            }
            Derivation::Argon2id(params) => {
                Argon2::new(Algorithm::Argon2id, Version::V0x13, params.clone())
                    .hash_password_into(&start_key, &self.salt, key)
                    .map_err(|error| failed(io::Error::other(error.to_string())))?;
            }
        }
        let aes = || Aes256::new_from_slice(key).map(Box::new);
        match self.algorithm {
            PartAlgorithm::Blowfish(vector) => Blowfish::new_from_slice(key)
                .map(|cipher| EntryCipher::Blowfish(Box::new(cipher), vector)),
            PartAlgorithm::AesCbc(vector) => aes().map(|key| EntryCipher::AesCbc(key, vector)),
            PartAlgorithm::AesGcm => aes().map(EntryCipher::AesGcm),
        }
        .map_err(|error| failed(io::Error::other(error)))
    }

    /// How the entry of `zip` decrypts, if `password` opens it.
    ///
    /// # Errors
    ///
    /// The wrong password; [`crate::ErrorKind::Corrupt`] for an entry that
    /// is missing or that does not match its CRC-32, which tells a damaged
    /// file from a wrong password; [`crate::ErrorKind::Io`] if reading fails.
    fn open<R: Read + Seek>(&self, zip: &mut ZipSource<R>, password: &str) -> Result<EntryCipher> {
        let cipher = self.cipher(password)?;
        let entry = zip.entry(&self.path)?.ok_or_else(missing_part)?;
        let len = entry.expected_len();
        let right = match (&cipher, &self.checksum) {
            (EntryCipher::AesGcm(key), _) => gcm_tag_is_right(key, entry, len),
            (_, Some((hash, expected))) => {
                let mut start = Vec::new();
                Deciphered::new(entry, len, &cipher).and_then(|mut entry| {
                    entry.by_ref().take(CHECKED).read_to_end(&mut start)?;
                    let right: bool = hash.digest(&start).ct_eq(expected).into();
                    if !right {
                        entry.finish()?;
                    }
                    Ok(right)
                })
            }
            // `finish` gives a checksum to every other algorithm.
            (_, None) => Ok(false),
        };
        if right.map_err(|error| entry_error(&self.path, &error))? {
            Ok(cipher)
        } else {
            Err(Error::wrong_password())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::io::{Cursor, Write as _};

    use aes_gcm::Aes256Gcm;
    use aes_gcm::aead::Aead;
    use cbc::cipher::{Array, BlockModeEncrypt, KeyIvInit};
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use zip::CompressionMethod;

    use super::*;
    use crate::encryption::encode;
    use crate::encryption::tests::PASSWORD;
    use crate::ods::{MEDIA_TYPE, Reader, Writer};
    use crate::temp::tests::with_full_disk;
    use crate::zip_source::tests::zip_of;
    use crate::{ErrorKind, ReadOptions, SheetOptions, Value, WriteOptions};

    const SALT: &[u8; 16] = b"salt of the keys";
    const ROUNDS: u32 = 1000;

    const BLOWFISH: &str = "Blowfish CFB";
    const AES_CBC: &str = "http://www.w3.org/2001/04/xmlenc#aes256-cbc";
    const AES_GCM: &str = "http://www.w3.org/2009/xmlenc11#aes256-gcm";

    /// An encrypted package.
    #[derive(Clone)]
    struct Files {
        manifest: String,
        parts: Vec<(String, Vec<u8>)>,
    }

    impl Files {
        fn file(&self) -> Cursor<Vec<u8>> {
            let stored = CompressionMethod::Stored;
            let mut entries = vec![("mimetype", stored, MEDIA_TYPE.as_bytes())];
            for (name, bytes) in &self.parts {
                entries.push((name, stored, bytes));
            }
            entries.push((MANIFEST, stored, self.manifest.as_bytes()));
            Cursor::new(zip_of(&entries))
        }

        fn open(&self, password: &str) -> Result<Reader<Cursor<Vec<u8>>>> {
            Reader::open(self.file(), ReadOptions::default().password(password))
        }

        /// With `from` replaced in the manifest.
        fn with(&self, from: &str, to: &str) -> Self {
            assert!(self.manifest.contains(from), "{from}");
            Self {
                manifest: self.manifest.replace(from, to),
                parts: self.parts.clone(),
            }
        }
    }

    fn manifest(entries: &str) -> String {
        format!(
            r#"<manifest:manifest xmlns:manifest="{MANIFEST_NS}" xmlns:loext="{LOEXT_NS}">{entries}</manifest:manifest>"#
        )
    }

    fn deflate(plain: &[u8]) -> Vec<u8> {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(plain).unwrap();
        encoder.finish().unwrap()
    }

    /// The first 1,024 bytes, or all.
    fn checked(deflated: &[u8]) -> &[u8] {
        &deflated[..deflated.len().min(1024)]
    }

    /// `plain` encrypted with `algorithm`, and its file entry for `path`.
    fn seal(path: &str, plain: &[u8], algorithm: &str) -> (Vec<u8>, String) {
        let deflated = deflate(plain);
        let sha256 = Sha256::digest(PASSWORD);
        let (mut key, vector) = ([0; 32], [5; 16]);
        let mut derivation =
            format!(r#"manifest:key-derivation-name="PBKDF2" manifest:iteration-count="{ROUNDS}""#);
        let mut checksum = String::new();
        let mut vector_len = 16;
        let bytes = match algorithm {
            BLOWFISH => {
                vector_len = 8;
                let start = Sha1::digest(PASSWORD);
                pbkdf2::pbkdf2_hmac::<Sha1>(&start, SALT, ROUNDS, &mut key[..16]);
                let sum = encode(&Sha1::digest(checked(&deflated)));
                checksum = format!(r#"manifest:checksum-type="SHA1/1K" manifest:checksum="{sum}""#);
                let mut bytes = deflated;
                cfb_mode::BufEncryptor::<Blowfish>::new_from_slices(&key[..16], &vector[..8])
                    .unwrap()
                    .encrypt(&mut bytes);
                bytes
            }
            AES_CBC => {
                pbkdf2::pbkdf2_hmac::<Sha1>(&sha256, SALT, ROUNDS, &mut key);
                let sum = encode(&Sha256::digest(checked(&deflated)));
                checksum = format!(
                    r#"manifest:checksum-type="{MANIFEST_NS}#sha256-1k" manifest:checksum="{sum}""#
                );
                // XML Encryption §5.2: any bytes, then how many they are.
                let mut bytes = deflated;
                let padding = 16 - bytes.len() % 16;
                bytes.resize(bytes.len() + padding - 1, 0xAB);
                bytes.push(padding.to_le_bytes()[0]);
                cbc::Encryptor::<Aes256>::new_from_slices(&key, &vector)
                    .unwrap()
                    .encrypt_blocks(Array::slice_as_chunks_mut(&mut bytes).0);
                bytes
            }
            _ => {
                vector_len = 12;
                derivation = r#"manifest:key-derivation-name="urn:org:documentfoundation:names:experimental:office:manifest:argon2id" loext:argon2-memory="64" loext:argon2-iterations="1" loext:argon2-lanes="2""#.to_owned();
                let params = Params::new(64, 1, 2, Some(32)).unwrap();
                Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
                    .hash_password_into(&sha256, SALT, &mut key)
                    .unwrap();
                let nonce: [u8; 12] = [5; 12];
                let encrypted = Aes256Gcm::new(&key.into())
                    .encrypt(&nonce.into(), &deflated[..])
                    .unwrap();
                [&nonce[..], &encrypted].concat()
            }
        };
        // Those of Blowfish are the defaults.
        let mut start_key = "";
        if algorithm != BLOWFISH {
            derivation.push_str(r#" manifest:key-size="32""#);
            start_key = r#"<manifest:start-key-generation manifest:start-key-generation-name="http://www.w3.org/2000/09/xmldsig#sha256" manifest:key-size="32"/>"#;
        }
        let entry = format!(
            r#"<manifest:file-entry manifest:full-path="{path}" manifest:media-type="" manifest:size="{}"><manifest:encryption-data {checksum}><manifest:algorithm manifest:algorithm-name="{algorithm}" manifest:initialisation-vector="{}"/>{start_key}<manifest:key-derivation {derivation} manifest:salt="{}"/></manifest:encryption-data></manifest:file-entry>"#,
            plain.len(),
            encode(&vector[..vector_len]),
            encode(SALT),
        );
        (bytes, entry)
    }

    /// The package `plain` encrypted whole with AES-GCM, or each of its
    /// parts with another algorithm, `content.xml` the last.
    fn sealed(plain: &[u8], algorithm: &str) -> Files {
        let parts = if algorithm == AES_GCM {
            vec![(ENCRYPTED_PACKAGE, plain.to_vec())]
        } else {
            let picture = ("Pictures/1.png", b"a picture".to_vec());
            let read = [STYLES, META, CONTENT].map(|path| (path, part(plain, path)));
            [picture].into_iter().chain(read).collect()
        };
        let mut entries = String::new();
        let mut sealed = Vec::new();
        for (path, plain) in parts {
            let (bytes, entry) = seal(path, &plain, algorithm);
            entries.push_str(&entry);
            sealed.push((path.to_owned(), bytes));
        }
        Files {
            manifest: manifest(&entries),
            parts: sealed,
        }
    }

    /// The part `path` of the package `plain`.
    fn part(plain: &[u8], path: &str) -> Vec<u8> {
        let mut budget = crate::memory::budget();
        let mut zip = ZipSource::new(Cursor::new(plain), &mut budget).unwrap();
        let mut bytes = Vec::new();
        let mut entry = zip.entry(path).unwrap().unwrap();
        entry.read_to_end(&mut bytes).unwrap();
        bytes
    }

    /// An ods with `rows` distinct strings on each of two Sheets.
    fn plain(rows: u32) -> Vec<u8> {
        let mut writer = Writer::create(Vec::new(), WriteOptions::default()).unwrap();
        for sheet in ["one", "two"] {
            writer.start_sheet(sheet, SheetOptions::default()).unwrap();
            for row in 0..rows {
                let mut text = String::new();
                for word in 0..20_u32 {
                    let word = (row * 20 + word).wrapping_mul(2_654_435_761);
                    write!(text, "{word:x} ").unwrap();
                }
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

    fn error<T>(opened: Result<T>) -> Error {
        opened.map(|_| ()).unwrap_err()
    }

    fn assert_corrupt<T>(opened: Result<T>, part: &str) {
        let error = error(opened);
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
        assert_eq!(error.location().part(), Some(part), "{error}");
    }

    // Spec §9.5: each encryption reads as the ods in clear, across its
    // chunks. The real files are in `tests/files/libreoffice/encrypted`.
    #[test]
    fn an_encrypted_ods_reads_as_in_clear() {
        let plain = plain(1000);
        let options = || ReadOptions::default().memory_budget(crate::MIN_MEMORY_BUDGET);
        let mut reader = Reader::open(Cursor::new(&plain), options()).unwrap();
        let expected = read(&mut reader);
        assert_eq!(expected.len(), 4000);
        for algorithm in [BLOWFISH, AES_CBC, AES_GCM] {
            let files = sealed(&plain, algorithm);
            assert!(files.parts.last().unwrap().1.len() > 100_000);
            let mut reader = Reader::open(files.file(), options().password(PASSWORD)).unwrap();
            assert!(read(&mut reader) == expected, "{algorithm}");
            reader.properties().unwrap();
            assert!(error(files.open("pass")).is_wrong_password(), "{algorithm}");
        }
    }

    // Spec §9.5, §10.3: a package encrypted whole goes to a temporary file,
    // the parts encrypted one by one do not.
    #[test]
    fn only_a_whole_package_needs_the_disk() {
        let plain = plain(1);
        for (algorithm, needs) in [(BLOWFISH, false), (AES_CBC, false), (AES_GCM, true)] {
            let files = sealed(&plain, algorithm);
            let opened = with_full_disk(100, || files.open(PASSWORD).map(|_| ()));
            assert_eq!(
                opened.err().map(|error| error.kind()),
                needs.then_some(ErrorKind::Io),
                "{algorithm}"
            );
        }
    }

    // ODF 1.4 Part 2 §4.16.3: the checksum of a part of less than 1,024
    // compressed bytes is that of all of them, without the padding.
    #[test]
    fn the_checksum_of_a_short_part_has_no_padding() {
        for algorithm in [BLOWFISH, AES_CBC] {
            let files = sealed(&plain(1), algorithm);
            assert!(files.parts.last().unwrap().1.len() < 1024);
            assert!(files.open(PASSWORD).is_ok(), "{algorithm}");
        }
    }

    // Spec §9.5: the CRC-32 of the ZIP archive tells a damaged file from a
    // wrong password.
    #[test]
    fn a_damaged_part_is_corrupt_and_not_a_wrong_password() {
        for (algorithm, path) in [
            (BLOWFISH, CONTENT),
            (AES_CBC, CONTENT),
            (AES_GCM, ENCRYPTED_PACKAGE),
        ] {
            let files = sealed(&plain(100), algorithm);
            let bytes = files.file().into_inner();
            let (_, sealed) = files.parts.last().unwrap();
            let start = bytes.windows(64).position(|at| at == &sealed[..64]);
            // In what the checksum covers, after it, in the padding.
            for at in [20, sealed.len() / 2, sealed.len() - 1] {
                let mut bytes = bytes.clone();
                bytes[start.unwrap() + at] ^= 1;
                let options = ReadOptions::default().password(PASSWORD);
                assert_corrupt(Reader::open(Cursor::new(bytes), options), path);
            }
        }
    }

    // Spec §9.5: with the right password, an entry that is cut short or not
    // there is a broken file.
    #[test]
    fn an_encrypted_part_cut_short_or_missing_is_corrupt() {
        let plain = plain(100);
        for algorithm in [BLOWFISH, AES_CBC] {
            let mut files = sealed(&plain, algorithm);
            let whole = files.parts[3].1.len();
            for len in [whole - 32, whole - 33, 1040] {
                files.parts[3].1.truncate(len);
                assert_corrupt(files.open(PASSWORD), CONTENT);
            }
            files.parts.pop();
            assert_corrupt(files.open(PASSWORD), MANIFEST);
        }
        let mut files = sealed(&plain, AES_GCM);
        files.parts[0].1.truncate(27);
        assert_corrupt(files.open(PASSWORD), ENCRYPTED_PACKAGE);
        files.parts.clear();
        assert_corrupt(files.open(PASSWORD), MANIFEST);
        assert_eq!(error(files.open("")).kind(), ErrorKind::Encrypted);

        // A size that is not that of the content.
        let size = |len: usize| format!(r#"manifest:size="{len}""#);
        let len = part(&plain, CONTENT).len();
        for other in [len - 1, len + 1] {
            let files = sealed(&plain, AES_CBC).with(&size(len), &size(other));
            assert_corrupt(files.open(PASSWORD), CONTENT);
        }
    }

    // Spec §9.3 (user decision in 6.25), §9.5: a Workbook with any encrypted
    // part needs the password, also when the parts read are in clear.
    #[test]
    fn a_part_that_is_not_read_needs_the_password_too() {
        let (picture, entry) = seal("Pictures/1.png", b"a picture", AES_CBC);
        let files = Files {
            manifest: manifest(&entry),
            parts: vec![
                ("Pictures/1.png".to_owned(), picture),
                (CONTENT.to_owned(), part(&plain(1), CONTENT)),
            ],
        };
        assert!(files.open(PASSWORD).is_ok());
        assert!(error(files.open("pass")).is_wrong_password());
        let missing = error(files.open(""));
        assert_eq!(missing.kind(), ErrorKind::Encrypted);
        assert!(!missing.is_wrong_password());
    }

    // Spec §9.5: what cellstream does not know says why, with or without a
    // password, and is not a wrong one; nor does a file keep it busy.
    #[test]
    fn unknown_encryptions_say_why() {
        let plain = plain(1);
        let cbc = sealed(&plain, AES_CBC);
        let gcm = sealed(&plain, AES_GCM);
        let salt = encode(SALT);
        // The two forms mixed, all else right: a whole package in CBC has no
        // tag to tell a changed file from the one that was encrypted.
        let sum = encode(&[0; 32]);
        let whole_cbc = gcm
            .with(AES_GCM, AES_CBC)
            .with(&encode(&[5; 12]), &encode(&[5; 16]))
            .with(
                "<manifest:encryption-data >",
                &format!(
                    r#"<manifest:encryption-data manifest:checksum-type="{MANIFEST_NS}#sha256-1k" manifest:checksum="{sum}">"#
                ),
            );
        let argon2id = "urn:org:documentfoundation:names:experimental:office:manifest:argon2id";
        let part_argon2id = cbc.with(
            "\"PBKDF2\"",
            &format!(
                r#""{argon2id}" loext:argon2-memory="64" loext:argon2-iterations="1" loext:argon2-lanes="2""#
            ),
        );
        let whole_pbkdf2 = gcm.with(
            &format!("\"{argon2id}\""),
            "\"PBKDF2\" manifest:iteration-count=\"1000\"",
        );
        for (files, why) in [
            (whole_cbc, "aes256-cbc\" with"),
            (part_argon2id, "argon2id\" for"),
            (whole_pbkdf2, "\"PBKDF2\" for \"encrypted-package\""),
            (cbc.with("aes256-cbc", "aes192-cbc"), "aes192-cbc"),
            (cbc.with(AES_CBC, AES_GCM), "aes256-gcm"),
            (cbc.with("PBKDF2", "PGP"), "PGP"),
            (cbc.with("#sha256\"", "#sha512\""), "xmldsig#sha512"),
            (cbc.with("#sha256-1k", "#md5"), "#md5"),
            (
                cbc.with("key-size=\"32\"", "key-size=\"16\""),
                "a key of 16",
            ),
            (cbc.with("\"1000\"", "\"1000001\""), "1000001 rounds"),
            (cbc.with("\"1000\"", "\"99999999999\""), "over 1000000"),
            (cbc.with("\"1000\"", "\"0\""), "broken"),
            (cbc.with("\"1000\"", "\"many\""), "broken"),
            (cbc.with(&salt, ""), "broken"),
            (cbc.with(&salt, "*"), "broken"),
            (cbc.with("manifest:size", "manifest:other"), "broken"),
            (cbc.with(&encode(&[5; 16]), "AAAA"), "broken"),
            (cbc.with("file-entry", "other"), "broken"),
            (gcm.with("memory=\"64\"", "memory=\"131073\""), "131073 KiB"),
            (
                gcm.with("iterations=\"1\"", "iterations=\"11\""),
                "11 passes",
            ),
            (gcm.with("lanes=\"2\"", "lanes=\"9\""), "broken"),
            (gcm.with(&salt, "AAAA"), "broken"),
        ] {
            for password in [PASSWORD, ""] {
                let error = error(files.open(password));
                assert_eq!(error.kind(), ErrorKind::Encrypted, "{error}");
                assert!(!error.is_wrong_password(), "{error}");
                assert!(error.to_string().contains(why), "{why}: {error}");
            }
        }
        // The most rounds, memory and passes that count.
        for files in [
            cbc.with("\"1000\"", "\"1000000\""),
            gcm.with("memory=\"64\"", "memory=\"131072\""),
            gcm.with("iterations=\"1\"", "iterations=\"10\""),
        ] {
            assert!(error(files.open(PASSWORD)).is_wrong_password());
        }
    }

    // One package in the other is enough: a chain would keep the reader busy.
    #[test]
    fn a_package_encrypted_twice_is_not_known() {
        let once = sealed(&plain(1), AES_CBC).file().into_inner();
        let error = error(sealed(&once, AES_GCM).open(PASSWORD));
        assert_eq!(error.kind(), ErrorKind::Encrypted);
        assert!(error.to_string().contains("encrypted too"), "{error}");
    }
}
