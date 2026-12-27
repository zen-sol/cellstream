//! The ciphers of the entries of an encrypted ods package (spec §9.5; ODF
//! 1.4 Part 2 §3.4): a layer of bytes between the entry that the ZIP archive
//! stores and its deflate stream, a chunk in memory at a time.

use std::io::{self, Read};

use aes::Aes256;
use blowfish::Blowfish;
use cbc::cipher::{Array, BlockCipherEncrypt, BlockModeDecrypt, BlockModeEncrypt, InnerIvInit};
use cfb_mode::BufDecryptor;
use ctr::cipher::StreamCipher;
use ctr::{Ctr32BE, CtrCore};
use ghash::GHash;
use ghash::universal_hash::UniversalHash;
use subtle::ConstantTimeEq;

use crate::encryption::BLOCK;

/// The bytes decrypted at a time, whole blocks of every cipher.
const CHUNK: usize = 4096;
/// The bytes of the vector before the encrypted ones, and of the tag after
/// them, in AES-GCM (XML Encryption 1.1 §5.2.4).
const NONCE: usize = 12;
const TAG: usize = 16;

/// How an entry decrypts: a key, and the vector where the manifest has it.
pub(crate) enum EntryCipher {
    /// Blowfish in CFB, with a feedback of 64 bits: ODF 1.4 Part 2 §4.16.1
    /// says 8, but `LibreOffice` writes and reads 64.
    Blowfish(Box<Blowfish>, [u8; 8]),
    /// AES-256 in CBC, padded as XML Encryption §5.2 says.
    AesCbc(Box<Aes256>, [u8; BLOCK]),
    /// AES-256 in GCM: the vector and the tag are with the bytes.
    AesGcm(Box<Aes256>),
}

/// The error of encrypted bytes that no cipher could have written.
fn cut_short() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "its encrypted bytes are cut short",
    )
}

/// `cipher` in counter mode from the block `counter` of the vector `nonce`.
fn counter(cipher: &Aes256, nonce: &[u8; NONCE], counter: u8) -> Ctr32BE<Aes256> {
    let mut block = [0; BLOCK];
    block[..NONCE].copy_from_slice(nonce);
    block[BLOCK - 1] = counter;
    Ctr32BE::from_core(CtrCore::inner_iv_init(cipher.clone(), &block.into()))
}

/// Whether the tag at the end of `entry`, `len` bytes encrypted with
/// `cipher` in AES-GCM, is the one of the bytes before it (NIST SP 800-38D
/// §7.2): not with another key, nor if a byte changed. It reads `entry` to
/// its end, so that the ZIP archive checks its CRC-32 first.
///
/// The crate `aes-gcm` would want the whole entry in memory.
///
/// # Errors
///
/// `InvalidData` for less bytes than the vector and the tag, and the errors
/// of `entry`.
pub(crate) fn gcm_tag_is_right(
    cipher: &Aes256,
    mut entry: impl Read,
    len: u64,
) -> io::Result<bool> {
    let encrypted = len
        .checked_sub((NONCE + TAG) as u64)
        .ok_or_else(cut_short)?;
    let mut nonce = [0; NONCE];
    entry.read_exact(&mut nonce)?;
    let mut hash_key = Array::default();
    cipher.encrypt_block(&mut hash_key);
    let mut hash = GHash::new(&hash_key);
    let mut chunk = [0; CHUNK];
    let mut left = encrypted;
    while left > 0 {
        let chunk = &mut chunk[..usize::try_from(left).map_or(CHUNK, |left| left.min(CHUNK))];
        entry.read_exact(chunk)?;
        hash.update_padded(chunk);
        left -= chunk.len() as u64;
    }
    // The bits of the additional data, none, and of the encrypted ones.
    let bits = u128::from(encrypted) * 8;
    hash.update(&[bits.to_be_bytes().into()]);
    let mut tag: [u8; TAG] = hash.finalize().into();
    counter(cipher, &nonce, 1)
        .try_apply_keystream(&mut tag)
        .map_err(io::Error::other)?;
    let mut expected = [0; TAG];
    entry.read_exact(&mut expected)?;
    io::copy(&mut entry, &mut io::sink())?;
    Ok(tag.ct_eq(&expected).into())
}

/// The chunk that a `Read` gives piece by piece.
struct Chunk {
    bytes: Box<[u8; CHUNK]>,
    /// What of `bytes` is still to give.
    start: usize,
    end: usize,
}

impl Chunk {
    fn new() -> Self {
        Self {
            bytes: Box::new([0; CHUNK]),
            start: 0,
            end: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// Moves into `buf` as many bytes as fit, and says how many.
    fn give(&mut self, buf: &mut [u8]) -> usize {
        let from = &self.bytes[self.start..self.end];
        let read = from.len().min(buf.len());
        buf[..read].copy_from_slice(&from[..read]);
        self.start += read;
        read
    }
}

/// The bytes of `T`, decrypted.
pub(crate) struct Deciphered<T> {
    inner: T,
    /// The encrypted bytes of `inner` still to read.
    left: u64,
    state: State,
    chunk: Chunk,
}

enum State {
    Blowfish(Box<BufDecryptor<Blowfish>>),
    AesCbc(Box<cbc::Decryptor<Aes256>>),
    AesGcm(Box<Ctr32BE<Aes256>>),
}

impl<T: Read> Deciphered<T> {
    /// The bytes of `inner`, `len` encrypted with `cipher`.
    ///
    /// # Errors
    ///
    /// `InvalidData` for a length that `cipher` cannot give, and the errors
    /// of `inner`.
    pub(crate) fn new(mut inner: T, len: u64, cipher: &EntryCipher) -> io::Result<Self> {
        let mut left = len;
        let state = match cipher {
            EntryCipher::Blowfish(cipher, iv) => State::Blowfish(Box::new(
                BufDecryptor::inner_iv_init((**cipher).clone(), &(*iv).into()),
            )),
            EntryCipher::AesCbc(cipher, iv) => {
                if len == 0 || !len.is_multiple_of(BLOCK as u64) {
                    return Err(cut_short());
                }
                State::AesCbc(Box::new(cbc::Decryptor::inner_iv_init(
                    (**cipher).clone(),
                    &(*iv).into(),
                )))
            }
            EntryCipher::AesGcm(cipher) => {
                left = len
                    .checked_sub((NONCE + TAG) as u64)
                    .ok_or_else(cut_short)?;
                let mut nonce = [0; NONCE];
                inner.read_exact(&mut nonce)?;
                State::AesGcm(Box::new(counter(cipher, &nonce, 2)))
            }
        };
        Ok(Self {
            inner,
            left,
            state,
            chunk: Chunk::new(),
        })
    }

    /// Reads `inner` to its end, past what was decrypted, so that it checks
    /// all its bytes.
    pub(crate) fn finish(&mut self) -> io::Result<()> {
        io::copy(&mut self.inner, &mut io::sink()).map(|_| ())
    }

    /// Decrypts the next chunk.
    fn refill(&mut self) -> io::Result<()> {
        (self.chunk.start, self.chunk.end) = (0, 0);
        let len = usize::try_from(self.left).map_or(CHUNK, |left| left.min(CHUNK));
        let chunk = &mut self.chunk.bytes[..len];
        self.inner.read_exact(chunk)?;
        self.left -= len as u64;
        self.chunk.end = len;
        match &mut self.state {
            State::Blowfish(cipher) => cipher.decrypt(chunk),
            State::AesCbc(cipher) => {
                cipher.decrypt_blocks(Array::slice_as_chunks_mut(chunk).0);
                // XML Encryption §5.2: the last byte is the length of the
                // padding. Another value is a wrong password, or a broken
                // entry that does not inflate.
                let padding = chunk.last().map_or(0, |last| usize::from(*last));
                if self.left == 0 && (1..=BLOCK).contains(&padding) {
                    self.chunk.end -= padding;
                }
            }
            State::AesGcm(cipher) => {
                // Past 64 GiB the counter would start again.
                cipher
                    .try_apply_keystream(chunk)
                    .map_err(io::Error::other)?;
            }
        }
        Ok(())
    }
}

impl<T: Read> Read for Deciphered<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.chunk.is_empty() && self.left > 0 && !buf.is_empty() {
            self.refill()?;
        }
        Ok(self.chunk.give(buf))
    }
}

/// The bytes of `T`, encrypted with AES-256 in CBC and padded as XML
/// Encryption §5.2 says.
pub(crate) struct Enciphered<T> {
    inner: T,
    /// The bytes of `inner` still to read; `None` after the padding.
    left: Option<u64>,
    cipher: cbc::Encryptor<Aes256>,
    chunk: Chunk,
}

impl<T: Read> Enciphered<T> {
    /// The first `len` bytes of `inner`, encrypted with `cipher` from the
    /// vector `iv`.
    pub(crate) fn new(inner: T, len: u64, cipher: &Aes256, iv: [u8; BLOCK]) -> Self {
        Self {
            inner,
            left: Some(len),
            cipher: cbc::Encryptor::inner_iv_init(cipher.clone(), &iv.into()),
            chunk: Chunk::new(),
        }
    }

    /// How many bytes `len` become: at least one more, up to a whole block.
    pub(crate) fn len_of(len: u64) -> u64 {
        (len / BLOCK as u64 + 1) * BLOCK as u64
    }

    /// Encrypts the next chunk of the `left` bytes.
    fn refill(&mut self, left: u64) -> io::Result<()> {
        (self.chunk.start, self.chunk.end) = (0, 0);
        let filled = usize::try_from(left).map_or(CHUNK, |left| left.min(CHUNK));
        self.inner.read_exact(&mut self.chunk.bytes[..filled])?;
        self.left = Some(left - filled as u64);
        let mut end = filled;
        if filled < CHUNK {
            // The last byte is the length of the padding.
            end = (filled / BLOCK + 1) * BLOCK;
            self.chunk.bytes[filled..end].fill(0);
            self.chunk.bytes[end - 1] = (end - filled).to_le_bytes()[0];
            self.left = None;
        }
        let blocks = Array::slice_as_chunks_mut(&mut self.chunk.bytes[..end]).0;
        self.cipher.encrypt_blocks(blocks);
        self.chunk.end = end;
        Ok(())
    }
}

impl<T: Read> Read for Enciphered<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.chunk.is_empty()
            && !buf.is_empty()
            && let Some(left) = self.left
        {
            self.refill(left)?;
        }
        Ok(self.chunk.give(buf))
    }
}

#[cfg(test)]
mod tests {
    use aes_gcm::Aes256Gcm;
    use aes_gcm::aead::{Aead, KeyInit};

    use super::*;

    // XML Encryption §5.2, on every length around the blocks and the chunks:
    // a whole block of padding after whole blocks. `Deciphered` reads the
    // files of LibreOffice.
    #[test]
    fn cbc_pads_to_the_next_block() {
        let aes = Aes256::new(&[7; 32].into());
        let iv = [9; BLOCK];
        for len in [0, 1, 15, 16, 17, 4080, 4095, 4096, 4097, 8192, 10_000] {
            let plain: Vec<u8> = (0..len).map(|at: u32| at.to_le_bytes()[0]).collect();
            let mut encrypted = Vec::new();
            Enciphered::new(&plain[..], len.into(), &aes, iv)
                .read_to_end(&mut encrypted)
                .unwrap();
            let encrypted_len = encrypted.len() as u64;
            assert_eq!(encrypted_len, u64::from(len / 16 * 16 + 16));
            assert_eq!(encrypted_len, Enciphered::<&[u8]>::len_of(len.into()));

            let cipher = EntryCipher::AesCbc(Box::new(aes.clone()), iv);
            let mut read = Vec::new();
            Deciphered::new(&encrypted[..], encrypted_len, &cipher)
                .unwrap()
                .read_to_end(&mut read)
                .unwrap();
            assert!(read == plain, "{len}");
        }
        let short = Enciphered::new(&b"abc"[..], 4, &aes, iv).read(&mut [0; 16]);
        assert_eq!(short.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }

    // The crate `aes-gcm` is the oracle, on every length around the blocks
    // and the chunks.
    #[test]
    fn gcm_is_that_of_the_crate_aes_gcm() {
        let key = [7; 32];
        let aes = Aes256::new(&key.into());
        for len in [0, 1, 15, 16, 17, 4095, 4096, 4097, 10_000] {
            let plain: Vec<u8> = (0..len).map(|at: u32| at.to_le_bytes()[0]).collect();
            let nonce = [9; NONCE];
            let encrypted = Aes256Gcm::new(&key.into())
                .encrypt(&nonce.into(), &plain[..])
                .unwrap();
            let mut entry = [&nonce[..], &encrypted].concat();
            let entry_len = entry.len() as u64;
            assert!(gcm_tag_is_right(&aes, &entry[..], entry_len).unwrap());

            let cipher = EntryCipher::AesGcm(Box::new(aes.clone()));
            let mut read = Vec::new();
            Deciphered::new(&entry[..], entry_len, &cipher)
                .unwrap()
                .read_to_end(&mut read)
                .unwrap();
            assert!(read == plain, "{len}");

            for at in [0, entry.len() / 2, entry.len() - 1] {
                entry[at] ^= 1;
                assert!(!gcm_tag_is_right(&aes, &entry[..], entry_len).unwrap());
                entry[at] ^= 1;
            }
        }
        for len in [0, 27] {
            let error = gcm_tag_is_right(&aes, &[0; 27][..len], len as u64).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }
}
