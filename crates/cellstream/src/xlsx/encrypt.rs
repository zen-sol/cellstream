//! The encryption of an xlsx when writing (spec §9.5; [MS-OFFCRYPTO]
//! 2.3.4.10-2.3.4.15): Agile with AES-256 and SHA-512, as Excel does.

use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use aes::Aes256;
use cbc::Encryptor;
use cbc::cipher::{Array, BlockModeEncrypt, InnerIvInit, KeyInit};
use hmac::{Hmac, Mac};
use sha2::Sha512;

use super::decrypt::{
    ENCRYPTION_NS, HMAC_KEY, HMAC_VALUE, Hash, INFO_STREAM, KEY_VALUE, PACKAGE_STREAM, PASSWORD_NS,
    SEGMENT, SIZE_LEN, VERIFIER_INPUT, VERIFIER_VALUE,
};
use crate::cfb::{Stream, write_container};
use crate::encryption::{BLOCK, encode, utf16};
use crate::temp::TempFile;
use crate::{Error, Result};

/// The rounds of the hash of the password, those of Excel.
const SPIN_COUNT: u32 = 100_000;
/// The attributes that `keyData` and `encryptedKey` share ([MS-OFFCRYPTO]
/// 2.3.4.10).
const PARAMS: &str = r#"saltSize="16" blockSize="16" keyBits="256" hashSize="64" cipherAlgorithm="AES" cipherChaining="ChainingModeCBC" hashAlgorithm="SHA512""#;

/// Where the ZIP archive of an xlsx goes: the sink itself, or a temporary
/// file that [`finish`](Self::finish) encrypts to the sink, because the
/// container starts with the length and the HMAC of the whole archive.
pub(super) enum Sink<W> {
    Clear(W),
    Encrypted(Box<Encrypted<W>>),
}

pub(super) struct Encrypted<W> {
    sink: W,
    archive: TempFile,
    password: String,
}

impl<W: Write> Sink<W> {
    /// A sink that keeps the archive in `archive`, itself encrypted, until
    /// `finish`.
    pub(super) fn encrypted(sink: W, archive: TempFile, password: String) -> Self {
        Self::Encrypted(Box::new(Encrypted {
            sink,
            archive,
            password,
        }))
    }

    /// Ends the output and returns the sink.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`](crate::ErrorKind::LimitExceeded) if the
    /// container would exceed 2 GiB, before anything goes to the sink;
    /// [`ErrorKind::Io`](crate::ErrorKind::Io) if reading the temporary file
    /// or writing the sink fails, or if the system gives no random key.
    pub(super) fn finish(self) -> Result<W> {
        match self {
            Self::Clear(sink) => Ok(sink),
            Self::Encrypted(encrypted) => encrypted.finish(),
        }
    }
}

impl<W: Write> Write for Sink<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Clear(sink) => sink.write(buf),
            Self::Encrypted(encrypted) => encrypted.archive.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Clear(sink) => sink.flush(),
            Self::Encrypted(encrypted) => encrypted.archive.flush(),
        }
    }
}

fn write_failed(source: io::Error) -> Error {
    Error::io("cannot write the encrypted xlsx", source)
}

impl<W: Write> Encrypted<W> {
    fn finish(mut self) -> Result<W> {
        let len = self.archive.seek(SeekFrom::End(0)).map_err(write_failed)?;
        let secret: [u8; 32] = random()?;
        let mut package = Package {
            archive: self.archive,
            len,
            key: Aes256::new(&secret.into()),
            salt: random()?,
        };
        let info = package.info(&secret, &self.password)?;
        let size = SIZE_LEN + len.next_multiple_of(BLOCK as u64);
        let data_spaces = data_spaces();
        let mut streams = vec![
            bytes_stream(INFO_STREAM, &info),
            Stream::new(PACKAGE_STREAM, size, move |out| {
                package
                    .encrypt(|bytes| out.write_all(bytes))
                    .map_err(write_failed)
            }),
        ];
        for (path, bytes) in &data_spaces {
            streams.push(bytes_stream(path, bytes));
        }
        let mut out = BufWriter::new(self.sink);
        write_container(&mut out, streams)?;
        out.into_inner()
            .map_err(|error| write_failed(error.into_error()))
    }
}

fn bytes_stream<'a>(path: &'a str, bytes: &'a [u8]) -> Stream<'a> {
    Stream::new(path, bytes.len() as u64, move |out| {
        out.write_all(bytes).map_err(write_failed)
    })
}

/// New random bytes, for a key or a salt.
fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes)
        .map_err(|source| Error::io("cannot encrypt the xlsx", io::Error::other(source)))?;
    Ok(bytes)
}

/// Encrypts `data`, whole blocks, in CBC from the first bytes of `iv`.
fn cbc(key: &Aes256, iv: &[u8], data: &mut [u8]) {
    let mut block = Array::default();
    block.copy_from_slice(&iv[..BLOCK]);
    let (blocks, _) = Array::slice_as_chunks_mut(data);
    Encryptor::inner_iv_init(key.clone(), &block).encrypt_blocks(blocks);
}

/// `bytes`, whole blocks, encrypted by [`cbc`] and in base64.
fn cbc_text(key: &Aes256, iv: &[u8], bytes: &[u8]) -> String {
    let mut bytes = bytes.to_vec();
    cbc(key, iv, &mut bytes);
    encode(&bytes)
}

/// The archive to encrypt, with its key.
struct Package {
    archive: TempFile,
    len: u64,
    key: Aes256,
    salt: [u8; 16],
}

impl Package {
    /// Gives `write` the bytes of the `EncryptedPackage` stream
    /// ([MS-OFFCRYPTO] 2.3.4.4, 2.3.4.15), the same at every call.
    fn encrypt(&mut self, mut write: impl FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        self.archive.seek(SeekFrom::Start(0))?;
        let mut archive = BufReader::new(&mut self.archive);
        write(&self.len.to_le_bytes())?;
        let (mut left, mut number) = (self.len, 0_u32);
        while left > 0 {
            let filled = usize::try_from(left).map_or(SEGMENT, |left| left.min(SEGMENT));
            let mut segment = [0; SEGMENT];
            archive.read_exact(&mut segment[..filled])?;
            let segment = &mut segment[..filled.next_multiple_of(BLOCK)];
            let iv = Hash::Sha512.digest(&[&self.salt, &number.to_le_bytes()]);
            cbc(&self.key, &iv, segment);
            write(segment)?;
            left -= filled as u64;
            number = number.wrapping_add(1);
        }
        Ok(())
    }

    /// The `EncryptionInfo` stream ([MS-OFFCRYPTO] 2.3.4.10) for `secret`,
    /// the key of the package, that `password` opens.
    fn info(&mut self, secret: &[u8; 32], password: &str) -> Result<Vec<u8>> {
        let hash = Hash::Sha512;
        // 2.3.4.14. The key is as long as the hash, as Excel writes it, and
        // not as the salt.
        let hmac_key: [u8; 64] = random()?;
        let mut hmac = Hmac::<Sha512>::new_from_slice(&hmac_key)
            .map_err(|error| write_failed(io::Error::other(error)))?;
        self.encrypt(|bytes| {
            hmac.update(bytes);
            Ok(())
        })
        .map_err(write_failed)?;
        let integrity = |block_key: &[u8], bytes: &[u8]| {
            cbc_text(&self.key, &hash.digest(&[&self.salt, block_key]), bytes)
        };
        // 2.3.4.13: each value has a key of its own, and the salt as vector.
        let (salt, verifier): ([u8; 16], [u8; 16]) = (random()?, random()?);
        let spun = hash.spin(&salt, password, SPIN_COUNT);
        let value = |block_key: &[u8], bytes: &[u8]| {
            let mut key = [0; 32];
            key.copy_from_slice(&hash.digest(&[&spun, block_key])[..32]);
            cbc_text(&Aes256::new(&key.into()), &salt, bytes)
        };
        let xml = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                "\r\n",
                r#"<encryption xmlns="{}" xmlns:p="{password_ns}" xmlns:c="http://schemas.microsoft.com/office/2006/keyEncryptor/certificate">"#,
                r#"<keyData {params} saltValue="{}"/>"#,
                r#"<dataIntegrity encryptedHmacKey="{}" encryptedHmacValue="{}"/>"#,
                r#"<keyEncryptors><keyEncryptor uri="{password_ns}">"#,
                r#"<p:encryptedKey spinCount="{}" {params} saltValue="{}" encryptedVerifierHashInput="{}" encryptedVerifierHashValue="{}" encryptedKeyValue="{}"/>"#,
                "</keyEncryptor></keyEncryptors></encryption>",
            ),
            ENCRYPTION_NS,
            encode(&self.salt),
            integrity(&HMAC_KEY, &hmac_key),
            integrity(&HMAC_VALUE, &hmac.finalize().into_bytes()),
            SPIN_COUNT,
            encode(&salt),
            value(&VERIFIER_INPUT, &verifier),
            value(&VERIFIER_VALUE, &hash.digest(&[&verifier])),
            value(&KEY_VALUE, secret),
            password_ns = PASSWORD_NS,
            params = PARAMS,
        );
        // Version 4.4, and the reserved flag of Agile.
        let mut info = words(&[0x0004_0004, 0x40]);
        info.extend(xml.as_bytes());
        Ok(info)
    }
}

/// `words` in little endian.
fn words(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// `text` as a `UNICODE-LP-P4` ([MS-OFFCRYPTO] 2.1.2).
fn lp_p4(text: &str) -> Vec<u8> {
    let text = utf16(text);
    let mut bytes = words(&[u32::try_from(text.len()).unwrap_or(u32::MAX)]);
    bytes.extend(text);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    bytes
}

/// The streams that say how the package is encrypted ([MS-OFFCRYPTO] 2.1,
/// 2.3.4.1-2.3.4.3): the same bytes in every file of Excel.
fn data_spaces() -> [(&'static str, Vec<u8>); 4] {
    // The reader, updater and writer versions, each 1.0.
    let versions = words(&[1, 1, 1]);
    let space = lp_p4("StrongEncryptionDataSpace");
    [
        (
            "\u{6}DataSpaces/Version",
            [lp_p4("Microsoft.Container.DataSpaces"), versions.clone()].concat(),
        ),
        (
            "\u{6}DataSpaces/DataSpaceMap",
            // The lengths of the header and of the one entry, which has one
            // component, a stream.
            [words(&[8, 1, 0x68, 1, 0]), lp_p4(PACKAGE_STREAM), space].concat(),
        ),
        (
            "\u{6}DataSpaces/DataSpaceInfo/StrongEncryptionDataSpace",
            [words(&[8, 1]), lp_p4("StrongEncryptionTransform")].concat(),
        ),
        (
            "\u{6}DataSpaces/TransformInfo/StrongEncryptionTransform/\u{6}Primary",
            [
                // The length up to the name, and the type.
                words(&[0x58, 1]),
                lp_p4("{FF9A3F03-56EF-4613-BDD5-5A41C1D07246}"),
                lp_p4("Microsoft.Container.EncryptionTransform"),
                versions,
                // 2.1.9 EncryptionTransformInfo: no name, as for Agile.
                words(&[0, 0, 0, 4]),
            ]
            .concat(),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use crate::encryption::tests::PASSWORD;
    use crate::process::tests::in_a_child;
    use crate::temp::tests::with_full_disk;
    use crate::xlsx::Writer;
    use crate::{Error, ErrorKind, Result, SheetOptions, Value, WriteOptions};

    /// A Writer to `sink` with a password and `rows` rows of numbers, so
    /// that the archive is its only temporary file.
    fn started(sink: &mut Vec<u8>, rows: u32) -> Result<Writer<&mut Vec<u8>>> {
        let options = WriteOptions::default().password(PASSWORD);
        let mut writer = Writer::create(sink, options)?;
        writer.start_sheet("S", SheetOptions::default())?;
        add_rows(&mut writer, 0, rows)?;
        Ok(writer)
    }

    fn add_rows(writer: &mut Writer<&mut Vec<u8>>, first: u32, rows: u32) -> Result<()> {
        for row in first..first + rows {
            let number = Value::Number(f64::from(row).sqrt());
            writer.add_row(row, [(0, number.into())], None)?;
        }
        Ok(())
    }

    // Spec §10.3: the error of a disk that fills up under the archive, with
    // nothing in the sink.
    #[test]
    fn a_full_disk_is_io_and_leaves_the_sink_empty() {
        for (rows, room) in [(1, 0), (1, 1), (20_000, 100_000)] {
            let mut sink = Vec::new();
            let written = with_full_disk(room, || started(&mut sink, rows)?.finish().map(drop));
            let error = written.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Io, "{rows}, {room}: {error}");
            assert!(sink.is_empty(), "{rows}, {room}");
        }
    }

    // Spec §6 (#563): the archive is a file that a child would share.
    #[test]
    fn a_child_process_cannot_use_an_encrypted_writer() {
        let other = |error: Error| {
            assert!(error.to_string().contains("the process that created it"));
        };
        let mut sink = Vec::new();
        let writer = started(&mut sink, 3).unwrap();
        other(in_a_child(|| writer.finish()).unwrap_err());
        assert_eq!(sink, b"");

        let mut writer = started(&mut sink, 3).unwrap();
        other(in_a_child(|| add_rows(&mut writer, 3, 60_000)).unwrap_err());
        drop(writer);
        assert_eq!(sink, b"");
    }
}
