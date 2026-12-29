//! The package of an ods being written (ODF 1.4 Part 2 §3; spec §9.3): the
//! `mimetype`, the manifest and the parts, in clear or encrypted one by one
//! with AES-256 in CBC and PBKDF2 (§3.4; spec §9.5), as `LibreOffice` does.

use std::fmt::Write as _;
use std::io::{self, BufReader, Read, Write};

use aes::Aes256;
use cbc::cipher::KeyInit;
use crc32fast::Hasher;
use flate2::Compression;
use sha1::Sha1;
use sha2::{Digest, Sha256};

use super::decrypt::{AES_CBC, CHECKED, MANIFEST, SHA256, SHA256_1K};
use super::{CONTENT, MANIFEST_NS, MEDIA_TYPE};
use crate::encryption::{encode, random};
use crate::memory::{Charge, MemoryBudget};
use crate::zip_archive::{CHUNK, Deflated, ZipArchive, deflated_head};
use crate::zip_cipher::Enciphered;
use crate::{Error, Location, Result};

/// The rounds of PBKDF2, those of `LibreOffice`.
const ROUNDS: u32 = 100_000;

/// Takes a part being written, in pieces.
pub(super) type Out<'a> = dyn FnMut(&[u8], &mut MemoryBudget) -> Result<()> + 'a;

/// The start key of a password (ODF 1.4 Part 2 §3.4.2), which gives the key
/// of each part.
pub(super) struct StartKey([u8; 32]);

impl StartKey {
    pub(super) fn of(password: &str) -> Self {
        Self(Sha256::digest(password).into())
    }
}

/// The package going to a sink, a part at a time.
pub(super) struct Package<W: Write> {
    zip: ZipArchive<W>,
    level: Compression,
    /// The XML of the manifest up to the last part added.
    manifest: String,
    /// `None` for a package in clear.
    start_key: Option<StartKey>,
}

impl<W: Write> Package<W> {
    /// The package that will hold `parts`, deflated at `level`, and encrypted
    /// with `start_key`. The manifest comes before the parts, after them if
    /// they are encrypted: it says the checksum of each.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`](crate::ErrorKind::Io) if writing fails, as for every
    /// method.
    pub(super) fn new(
        sink: W,
        level: Compression,
        parts: &[&str],
        start_key: Option<StartKey>,
    ) -> Result<Self> {
        let mut zip = ZipArchive::with_level(sink, level);
        zip.add_stored_entry("mimetype", MEDIA_TYPE.as_bytes())?;
        let manifest = format!(
            "{}<manifest:manifest xmlns:manifest=\"{MANIFEST_NS}\" manifest:version=\"1.4\">\
             <manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.4\" \
             manifest:media-type=\"{MEDIA_TYPE}\"/>",
            super::writer::DECLARATION,
        );
        let mut package = Self {
            zip,
            level,
            manifest,
            start_key,
        };
        if package.start_key.is_none() {
            for part in parts {
                let _ = write!(package.manifest, "{}/>", file_entry(part));
            }
            package.write_manifest()?;
        }
        Ok(package)
    }

    /// Adds the part `path` with the XML that `write` gives to its argument
    /// in pieces. An encrypted part waits compressed in the Memory Budget.
    pub(super) fn add(
        &mut self,
        path: &str,
        budget: &mut MemoryBudget,
        write: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()>,
    ) -> Result<()> {
        if self.start_key.is_none() {
            self.zip.start_entry(path)?;
            return write(&mut |xml| self.zip.write(xml));
        }
        let mut charge = Charge::default();
        let (bytes, len) =
            deflate_waiting(path, self.level, &mut charge, budget, |out, budget| {
                write(&mut |xml| out(xml, budget))
            })?;
        let added = self.add_encrypted(path, &bytes[..], bytes.len() as u64, len);
        charge.clear(budget);
        added
    }

    /// Adds `content.xml`: `head`, and then `body`, `body_deflated_len` bytes
    /// already deflated of `body_len` with the CRC-32 `body_crc`.
    pub(super) fn add_content(
        &mut self,
        head: &[u8],
        body: impl Read,
        body_crc: &Hasher,
        body_len: u64,
        body_deflated_len: u64,
    ) -> Result<()> {
        if self.start_key.is_none() {
            return self.zip.add_deflated_entry(
                CONTENT,
                head,
                body,
                body_crc,
                body_len,
                body_deflated_len,
            );
        }
        let len = head.len() as u64 + body_len;
        let head = deflated_head(CONTENT, head, self.level)?;
        let deflated_len = head.len() as u64 + body_deflated_len;
        let deflated = head.chain(BufReader::new(body));
        self.add_encrypted(CONTENT, deflated, deflated_len, len)
    }

    /// Adds the part `path` of `len` bytes, `deflated_len` in `deflated`,
    /// encrypted: with a key and a vector of its own (ODF 1.4 Part 2 §3.4.2).
    fn add_encrypted(
        &mut self,
        path: &str,
        deflated: impl Read,
        deflated_len: u64,
        len: u64,
    ) -> Result<()> {
        let Some(key) = &self.start_key else {
            return Ok(());
        };
        let data = add_encrypted(
            &mut self.zip,
            key,
            path,
            deflated,
            deflated_len,
            "manifest:",
        )?;
        let _ = write!(
            self.manifest,
            "{entry} manifest:size=\"{len}\">{data}</manifest:file-entry>",
            entry = file_entry(path),
        );
        Ok(())
    }

    fn write_manifest(&mut self) -> Result<()> {
        self.zip.start_entry(MANIFEST)?;
        self.zip.write(self.manifest.as_bytes())?;
        self.zip.write(b"</manifest:manifest>")
    }

    /// Ends the package and returns the sink.
    pub(super) fn finish(mut self) -> Result<W> {
        if self.start_key.is_some() {
            self.write_manifest()?;
        }
        self.zip.finish()
    }
}

/// Adds to `zip` the entry `path`, the `deflated_len` bytes of `deflated`
/// encrypted with a key and a vector of their own (ODF 1.4 Part 2 §3.4.2),
/// and returns its `encryption-data` for the manifest, the names of whose
/// elements start with `prefix`.
pub(super) fn add_encrypted<W: Write>(
    zip: &mut ZipArchive<W>,
    StartKey(start_key): &StartKey,
    path: &str,
    mut deflated: impl Read,
    deflated_len: u64,
    prefix: &str,
) -> Result<String> {
    let (salt, vector): ([u8; 16], [u8; 16]) = (random("ods")?, random("ods")?);
    let mut key = [0; 32];
    pbkdf2::pbkdf2_hmac::<Sha1>(start_key, &salt, ROUNDS, &mut key);
    let cipher = Aes256::new(&key.into());
    let mut start = Vec::new();
    deflated
        .by_ref()
        .take(CHECKED)
        .read_to_end(&mut start)
        .map_err(|source| Error::io("cannot encrypt the ods", source))?;
    // §4.3-§4.7, §4.16.
    let data = format!(
        "<{prefix}encryption-data manifest:checksum-type=\"{SHA256_1K}\" \
         manifest:checksum=\"{checksum}\">\
         <{prefix}algorithm manifest:algorithm-name=\"{AES_CBC}\" \
         manifest:initialisation-vector=\"{vector}\"/>\
         <{prefix}start-key-generation \
         manifest:start-key-generation-name=\"{SHA256}\" manifest:key-size=\"32\"/>\
         <{prefix}key-derivation manifest:key-derivation-name=\"PBKDF2\" \
         manifest:iteration-count=\"{ROUNDS}\" manifest:salt=\"{salt}\" \
         manifest:key-size=\"32\"/>\
         </{prefix}encryption-data>",
        checksum = encode(&Sha256::digest(&start)),
        vector = encode(&vector),
        salt = encode(&salt),
    );
    let deflated = start.chain(deflated);
    let bytes = Enciphered::new(deflated, deflated_len, &cipher, vector);
    let bytes_len = Enciphered::<&[u8]>::len_of(deflated_len);
    zip.add_encrypted_entry(path, bytes, bytes_len)?;
    Ok(data)
}

/// The XML that `write` gives for the part `path`, compressed and counted in
/// `charge`, with its length in clear.
pub(super) fn deflate_waiting(
    path: &str,
    level: Compression,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
    write: impl FnOnce(&mut Out<'_>, &mut MemoryBudget) -> Result<()>,
) -> Result<(Vec<u8>, u64)> {
    let failed = |source: io::Error| {
        Error::io("cannot compress a part of the ods", source)
            .with_location(Location::in_part(path))
    };
    let mut bytes = Vec::new();
    // `write` uses the budget too, so what comes out compressed is taken from
    // the sink and counted after each piece.
    let mut take = |compressed: &mut Vec<u8>, budget: &mut MemoryBudget| {
        charge
            .reserve(&mut bytes, compressed.len(), budget)
            .map_err(|error| error.with_location(Location::in_part(path)))?;
        bytes.append(compressed);
        Ok(())
    };
    let mut deflated = Deflated::new(Vec::new(), level);
    let mut len = 0;
    write(
        &mut |xml, budget| {
            len += xml.len() as u64;
            for piece in xml.chunks(CHUNK) {
                deflated.write(piece).map_err(failed)?;
                take(deflated.sink(), budget)?;
            }
            Ok(())
        },
        budget,
    )?;
    let (mut rest, _) = deflated.finish().map_err(failed)?;
    take(&mut rest, budget)?;
    Ok((bytes, len))
}

/// The file entry of the part `path` (ODF 1.4 Part 2 §4.3), without its end.
fn file_entry(path: &str) -> String {
    format!("<manifest:file-entry manifest:full-path=\"{path}\" manifest:media-type=\"text/xml\"")
}

#[cfg(test)]
mod tests {
    use flate2::Compression;

    use super::{Package, StartKey};
    use crate::encryption::tests::PASSWORD;
    use crate::memory::budget;
    use crate::ods::Writer;
    use crate::temp::tests::with_full_disk;
    use crate::{ErrorKind, SheetOptions, Value, WriteOptions};

    // Spec §10.1: with a password a compressed part waits in memory, in the
    // Memory Budget.
    #[test]
    fn an_encrypted_part_past_the_budget_stops_the_package() {
        let key = Some(StartKey::of(PASSWORD));
        let mut package = Package::new(Vec::new(), Compression::default(), &[], key).unwrap();
        let mut budget = budget();
        budget.reserve(budget.limit() - 1_000).unwrap();
        let mut state = 1_u32;
        let noise: Vec<u8> = (0..200_000)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                state.to_le_bytes()[2]
            })
            .collect();
        let error = package
            .add("meta.xml", &mut budget, |write| write(&noise))
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded, "{error}");
    }

    // Spec §9.5, §10.3: the body of `content.xml` is the only temporary file,
    // and nothing goes to the sink before `finish`.
    #[test]
    fn a_full_disk_is_io_and_leaves_the_sink_empty() {
        for (rows, room) in [(1, 0), (20_000, 50_000)] {
            let mut sink = Vec::new();
            let written = with_full_disk(room, || {
                let options = WriteOptions::default().password(PASSWORD);
                let mut writer = Writer::create(&mut sink, options)?;
                writer.start_sheet("S", SheetOptions::default())?;
                for row in 0..rows {
                    let number = Value::Number(f64::from(row).sqrt());
                    writer.add_row(row, [(0, number.into())], None)?;
                }
                writer.finish().map(drop)
            });
            let error = written.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Io, "{rows}, {room}: {error}");
            assert!(sink.is_empty(), "{rows}, {room}");
        }
    }
}
