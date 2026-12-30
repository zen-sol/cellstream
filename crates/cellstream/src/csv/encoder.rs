//! The encoder of a csv: the text of the rows as the bytes of the
//! encoding, so that the file reads back the same (spec §9.4).

use encoding_rs::EncoderResult;

use super::Encoding;
use crate::error::{Error, ErrorKind, Result};

/// The encodings whose WHATWG encoder replaces a character with another (`¥`
/// with `\` in `Shift_JIS`), the only ones to read back: a test finds them on
/// every character of every encoding (spec §9.4, #684).
const REPLACING: [&encoding_rs::Encoding; 5] = [
    encoding_rs::EUC_JP,
    encoding_rs::GB18030,
    encoding_rs::GBK,
    encoding_rs::ISO_2022_JP,
    encoding_rs::SHIFT_JIS,
];

/// The bytes of a csv output, one piece of text at a time.
#[derive(Clone)]
pub(crate) struct Encoder {
    encoding: Encoding,
    /// The BOM written first, empty without one.
    bom: &'static [u8],
    /// The first bytes of the csv, BOM included, until there are 4: enough
    /// for any BOM.
    head: [u8; 4],
    head_len: usize,
}

impl Encoder {
    /// An encoder to `encoding`, with the BOM of the encoding when `bom`;
    /// `bom` with an encoding other than UTF-8, UTF-16 and UTF-32 is a
    /// `Usage` of the options (spec §9.4), and here gives no BOM.
    pub(crate) fn new(encoding: Encoding, bom: bool) -> Self {
        let bom = encoding.bom().filter(|_| bom).unwrap_or_default();
        let mut head = [0; 4];
        head[..bom.len()].copy_from_slice(bom);
        Self {
            encoding,
            bom,
            head,
            head_len: bom.len(),
        }
    }

    /// The bytes that start the csv, before the text: the BOM, or nothing.
    pub(crate) fn bom(&self) -> &'static [u8] {
        self.bom
    }

    /// The bytes that [`encode`](Self::encode) appends for `text` at most,
    /// counted before they are written (spec §10.1).
    pub(crate) fn max_len(&self, text: &str) -> usize {
        match self.encoding {
            Encoding::Whatwg(encoding) if encoding == encoding_rs::UTF_8 => text.len(),
            Encoding::Whatwg(encoding)
                if encoding == encoding_rs::UTF_16LE || encoding == encoding_rs::UTF_16BE =>
            {
                text.encode_utf16().count().saturating_mul(2)
            }
            // What encode_whatwg reserves.
            Encoding::Whatwg(encoding) => encoding
                .new_encoder()
                .max_buffer_length_from_utf8_without_replacement(text.len())
                .unwrap_or(usize::MAX),
            Encoding::Utf32 { .. } => text.chars().count().saturating_mul(4),
        }
    }

    /// The bytes of the text that [`encode`](Self::encode) reads back from
    /// the bytes of `text` at most: only an encoding of [`REPLACING`] reads
    /// them back (spec §9.4, §10.1).
    pub(crate) fn reread_len(&self, text: &str) -> usize {
        match self.encoding {
            Encoding::Whatwg(encoding) if REPLACING.contains(&encoding) => encoding
                .new_decoder_without_bom_handling()
                .max_utf8_buffer_length_without_replacement(self.max_len(text))
                .unwrap_or(usize::MAX),
            _ => 0,
        }
    }

    /// Appends `text` to `out` in the encoding, after the pieces before
    /// it and the BOM; on an error `out` is as it was, and the encoder is
    /// still usable (spec §8).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for a character the encoding cannot
    /// represent, or one that would not read back the same, and for a start
    /// of the csv that reads as a BOM other than the one written (spec
    /// §9.4).
    pub(crate) fn encode(&mut self, text: &str, out: &mut Vec<u8>) -> Result<()> {
        let start = out.len();
        match self.encoding {
            Encoding::Whatwg(encoding) if encoding == encoding_rs::UTF_8 => {
                out.extend_from_slice(text.as_bytes());
            }
            // Spec §9.4: the WHATWG encoder of UTF-16 writes UTF-8.
            Encoding::Whatwg(encoding) if encoding == encoding_rs::UTF_16LE => {
                out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
            }
            Encoding::Whatwg(encoding) if encoding == encoding_rs::UTF_16BE => {
                out.extend(text.encode_utf16().flat_map(u16::to_be_bytes));
            }
            Encoding::Whatwg(encoding) => self.encode_whatwg(encoding, text, out)?,
            Encoding::Utf32 { big_endian: false } => {
                out.extend(text.chars().flat_map(|c| u32::from(c).to_le_bytes()));
            }
            Encoding::Utf32 { big_endian: true } => {
                out.extend(text.chars().flat_map(|c| u32::from(c).to_be_bytes()));
            }
        }
        if self.head_len < self.head.len() {
            let mut head = self.head;
            let mut head_len = self.head_len;
            for &byte in out[start..].iter().take(head.len() - head_len) {
                head[head_len] = byte;
                head_len += 1;
            }
            // Spec §9.4 (5.9): the BOM wins in reading.
            let written = super::bom_of(self.bom).map(|(encoding, _)| encoding);
            let read = super::bom_of(&head[..head_len]).map(|(encoding, _)| encoding);
            if read != written {
                out.truncate(start);
                return Err(Error::new(
                    ErrorKind::InvalidValue,
                    format!(
                        "the csv would start with the BOM of {}, so it would not read back the same",
                        read.map_or("no encoding", Encoding::name)
                    ),
                ));
            }
            self.head = head;
            self.head_len = head_len;
        }
        Ok(())
    }

    /// Checks that every character of `text` reads back the same in the
    /// encoding, wherever it falls in the csv: without the check of the
    /// start of the csv (spec §9.4).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] as [`encode`](Self::encode) gives it for
    /// a character.
    pub(crate) fn check(&self, text: &str) -> Result<()> {
        // UTF-8, UTF-16 and UTF-32 have every character: nothing to encode.
        if self.encoding.bom().is_some() {
            return Ok(());
        }
        let mut past_start = self.clone();
        past_start.head_len = past_start.head.len();
        past_start.encode(text, &mut Vec::new())
    }

    /// Appends `text` to `out` in a WHATWG encoding other than UTF-8 and
    /// UTF-16, or nothing at a character it cannot represent.
    fn encode_whatwg(
        &self,
        encoding: &'static encoding_rs::Encoding,
        text: &str,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        // A new encoder for each piece, ended with `last`: a stateful
        // encoding (ISO-2022-JP) is back to ASCII at its end.
        let start = out.len();
        let mut encoder = encoding.new_encoder();
        let mut input = text;
        loop {
            out.reserve(
                encoder
                    .max_buffer_length_from_utf8_without_replacement(input.len())
                    .unwrap_or(input.len()),
            );
            let (result, read) =
                encoder.encode_from_utf8_to_vec_without_replacement(input, out, true);
            input = &input[read..];
            match result {
                EncoderResult::InputEmpty => break,
                EncoderResult::OutputFull => {}
                EncoderResult::Unmappable(character) => {
                    out.truncate(start);
                    return Err(self.unrepresentable(character));
                }
            }
        }
        if !REPLACING.contains(&encoding) {
            return Ok(());
        }
        // Spec §9.4 (5.9): the bytes must decode back to the text.
        let decoded = encoding
            .decode_without_bom_handling_and_without_replacement(&out[start..])
            .unwrap_or_default();
        if decoded != text {
            let mut decoded = decoded.chars();
            // The text is not empty here, as its bytes differ.
            let changed = text
                .chars()
                .find(|&character| decoded.next() != Some(character))
                .or_else(|| text.chars().last())
                .unwrap_or(char::REPLACEMENT_CHARACTER);
            out.truncate(start);
            return Err(self.unrepresentable(changed));
        }
        Ok(())
    }

    /// The error of a character the encoding cannot represent (spec §9.4).
    fn unrepresentable(&self, character: char) -> Error {
        Error::new(
            ErrorKind::InvalidValue,
            format!(
                "the character {character:?} (U+{:04X}) cannot be written in {}",
                u32::from(character),
                self.encoding.name()
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of `text` in the encoding of `label`, without a BOM.
    fn encode(text: &str, label: &str) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        Encoder::new(Encoding::for_label(label)?, false).encode(text, &mut out)?;
        Ok(out)
    }

    // Spec §9.4: UTF-8 is the default encoding.
    #[test]
    fn utf_8_gives_the_bytes_of_the_text() {
        assert_eq!(
            encode("a,è\r\n€😀", "utf-8").unwrap(),
            "a,è\r\n€😀".as_bytes()
        );
    }

    // Spec §9.4: the WHATWG labels, encoded with `encoding_rs`.
    #[test]
    fn a_whatwg_encoding_gives_its_bytes() {
        assert_eq!(encode("café", "windows-1252").unwrap(), b"caf\xE9");
        // 表 is 0x95 0x5C in Shift_JIS.
        assert_eq!(encode("表,a", "shift_jis").unwrap(), b"\x95\x5C,a");
        // ISO-2022-JP is back to ASCII at the end of each piece of text.
        assert_eq!(
            encode("表", "iso-2022-jp").unwrap(),
            b"\x1B$B\x49\x3D\x1B(B"
        );
    }

    // Spec §9.4 and §8: a character the encoding cannot represent is
    // InvalidValue, and the call has no effect.
    #[test]
    fn an_unmappable_character_is_invalid_value_and_writes_nothing() {
        let mut encoder = Encoder::new(Encoding::for_label("windows-1252").unwrap(), false);
        let mut out = b"before".to_vec();
        let error = encoder.encode("ab€表c", &mut out).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        assert!(error.to_string().contains("U+8868"), "{error}");
        assert!(error.to_string().contains("windows-1252"), "{error}");
        assert_eq!(out, b"before");
        encoder.encode("é", &mut out).unwrap();
        assert_eq!(out, b"before\xE9");
    }

    // Spec §9.4: check looks at the characters only, not at the start of
    // the csv, and changes nothing.
    #[test]
    fn check_finds_a_character_the_encoding_cannot_represent() {
        let mut encoder = Encoder::new(Encoding::for_label("windows-1252").unwrap(), false);
        assert!(encoder.check("ï»¿").is_ok());
        assert_eq!(
            encoder.check("a表").unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
        let mut out = Vec::new();
        assert!(encoder.encode("ï»¿", &mut out).is_err());
    }

    // Spec §9.4 (5.9): a character that the WHATWG encoder replaces with
    // another does not read back the same, so it is not representable.
    #[test]
    fn a_character_replaced_by_the_whatwg_encoder_is_invalid_value() {
        for (character, label) in [
            ('¥', "shift_jis"),
            ('‾', "shift_jis"),
            ('−', "shift_jis"),
            ('¥', "euc-jp"),
            ('‾', "euc-jp"),
            ('−', "euc-jp"),
            ('−', "iso-2022-jp"),
            ('ｱ', "iso-2022-jp"),
            // Private use, read back as U+FE10 since GB 18030-2022.
            ('\u{E78D}', "gbk"),
            ('\u{E78D}', "gb18030"),
        ] {
            let error = encode(&format!("a{character}b"), label).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{character} {label}");
            let code = format!("U+{:04X}", u32::from(character));
            assert!(error.to_string().contains(&code), "{error}");
        }
        // In ISO-2022-JP ¥ and ‾ are in JIS X 0201 Roman and read back.
        assert!(encode("¥‾", "iso-2022-jp").is_ok());
    }

    /// Every encoding of WHATWG but the replacement one, which has no label
    /// of ours, and UTF-8 and UTF-16, which hold every character.
    #[rustfmt::skip]
    const LEGACY: [&encoding_rs::Encoding; 36] = {
        use encoding_rs::*;
        [
            BIG5, EUC_JP, EUC_KR, GB18030, GBK, IBM866, ISO_2022_JP, ISO_8859_2, ISO_8859_3,
            ISO_8859_4, ISO_8859_5, ISO_8859_6, ISO_8859_7, ISO_8859_8, ISO_8859_8_I, ISO_8859_10,
            ISO_8859_13, ISO_8859_14, ISO_8859_15, ISO_8859_16, KOI8_R, KOI8_U, MACINTOSH,
            SHIFT_JIS, WINDOWS_874, WINDOWS_1250, WINDOWS_1251, WINDOWS_1252, WINDOWS_1253,
            WINDOWS_1254, WINDOWS_1255, WINDOWS_1256, WINDOWS_1257, WINDOWS_1258, X_MAC_CYRILLIC,
            X_USER_DEFINED,
        ]
    };

    // Spec §9.4 (#684): the bytes are read back only in the encodings that
    // replace a character with another, found on every character of every
    // encoding. One character at a time is enough: only the encoder of
    // ISO-2022-JP, which is read back, has a state, and bytes that decode
    // whole to a character leave the decoder as at the start.
    #[test]
    fn only_an_encoding_that_replaces_characters_is_read_back() {
        let mut replacing = Vec::new();
        let mut read_back = Vec::new();
        for encoding in LEGACY {
            let mut ours = Encoder::new(Encoding::Whatwg(encoding), false);
            let mut kept = String::new();
            let mut replaced = String::new();
            let mut bytes = [0; 16];
            for character in '\0'..=char::MAX {
                let mut utf_8 = [0; 4];
                let text = &*character.encode_utf8(&mut utf_8);
                let (result, _, written) = encoding
                    .new_encoder()
                    .encode_from_utf8_without_replacement(text, &mut bytes, true);
                if result != EncoderResult::InputEmpty {
                    continue;
                }
                let decoded =
                    encoding.decode_without_bom_handling_and_without_replacement(&bytes[..written]);
                if decoded.as_deref() == Some(text) {
                    kept.push(character);
                } else {
                    replaced.push(character);
                    assert!(ours.check(text).is_err(), "{character:?} {encoding:?}");
                }
            }
            // All the others, one after the other, read back the same.
            let mut out = Vec::new();
            ours.encode(&kept, &mut out).unwrap();
            let decoded = encoding.decode_without_bom_handling_and_without_replacement(&out);
            assert!(decoded.as_deref() == Some(&*kept), "{encoding:?}");
            if !replaced.is_empty() {
                replacing.push(encoding.name());
            }
            if ours.reread_len("a") > 0 {
                read_back.push(encoding.name());
            }
        }
        assert_eq!(read_back, replacing);
    }

    // Spec §9.4: UTF-16 is ours, as the WHATWG encoder of UTF-16 writes
    // UTF-8; `utf-16` is little-endian.
    #[test]
    fn utf_16_is_encoded_in_its_byte_order() {
        assert_eq!(encode("a😀", "utf-16").unwrap(), b"a\x00\x3D\xD8\x00\xDE");
        assert_eq!(encode("a😀", "utf-16le").unwrap(), b"a\x00\x3D\xD8\x00\xDE");
        assert_eq!(encode("a😀", "utf-16be").unwrap(), b"\x00a\xD8\x3D\xDE\x00");
    }

    // Spec §9.4: UTF-32 is ours; `utf-32` is little-endian.
    #[test]
    fn utf_32_is_encoded_in_its_byte_order() {
        let little_endian = b"a\x00\x00\x00\x00\xF6\x01\x00";
        assert_eq!(encode("a😀", "utf-32").unwrap(), little_endian);
        assert_eq!(encode("a😀", "utf-32le").unwrap(), little_endian);
        assert_eq!(
            encode("a😀", "utf-32be").unwrap(),
            b"\x00\x00\x00a\x00\x01\xF6\x00"
        );
    }

    // Spec §9.4: `bom` is optional, and the BOM is that of the encoding.
    #[test]
    fn the_bom_is_that_of_the_encoding() {
        for (label, bom) in [
            ("utf-8", &b"\xEF\xBB\xBF"[..]),
            ("utf-16", b"\xFF\xFE"),
            ("utf-16be", b"\xFE\xFF"),
            ("utf-32", b"\xFF\xFE\x00\x00"),
            ("utf-32be", b"\x00\x00\xFE\xFF"),
        ] {
            let encoding = Encoding::for_label(label).unwrap();
            assert_eq!(Encoder::new(encoding, true).bom(), bom, "{label}");
            assert_eq!(Encoder::new(encoding, false).bom(), b"", "{label}");
        }
    }

    /// The pieces of text written one after the other, from the start of
    /// the csv: the error of the first refused, with the pieces before it.
    fn encode_pieces(pieces: &[&str], label: &str, bom: bool) -> (Vec<u8>, Option<Error>) {
        let mut encoder = Encoder::new(Encoding::for_label(label).unwrap(), bom);
        let mut out = encoder.bom().to_vec();
        for piece in pieces {
            if let Err(error) = encoder.encode(piece, &mut out) {
                return (out, Some(error));
            }
        }
        (out, None)
    }

    // Spec §9.4 (5.9): the BOM wins in reading, so the first bytes must not
    // read as a BOM other than the one written, or as one without `bom`.
    #[test]
    fn a_start_that_reads_as_another_bom_is_invalid_value() {
        for (pieces, label, bom, kept) in [
            // FF FE 00 00 is the BOM of UTF-32LE.
            (&["\0a"][..], "utf-16le", true, &b"\xFF\xFE"[..]),
            (&["\u{FEFF}a"], "utf-8", false, b""),
            (&["\u{FEFF}a"], "utf-16le", false, b""),
            (&["\u{FFFE}a"], "utf-16le", false, b""),
            (&["ï»¿a"], "windows-1252", false, b""),
            (&["ÿþa"], "windows-1252", false, b""),
            // The start is made by more than one piece.
            (&["ï", "»", "¿a"], "windows-1252", false, b"\xEF\xBB"),
            (&["\0\0", "þÿ"], "windows-1252", false, b"\0\0"),
            (&["", "\0", "a"], "utf-16le", true, b"\xFF\xFE"),
        ] {
            let (out, error) = encode_pieces(pieces, label, bom);
            let error = error.unwrap_or_else(|| panic!("{pieces:?} {label}"));
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{pieces:?} {label}");
            assert!(error.to_string().contains("BOM"), "{error}");
            assert_eq!(out, kept, "{pieces:?} {label}");
        }
    }

    // Spec §9.4: a BOM that is the one written, or past the start, reads
    // back the same (only the first BOM is removed).
    #[test]
    fn a_bom_past_the_start_or_the_one_written_is_text() {
        for (pieces, label, bom) in [
            (&["a", "\u{FEFF}"][..], "utf-8", false),
            (&["\u{FEFF}a"], "utf-8", true),
            (&["\u{FEFF}a"], "utf-16le", true),
            (&["a\0"], "utf-16le", true),
            (&["ÿ", "a", "þ"], "windows-1252", false),
            (&["\0\0\0\0"], "utf-32be", false),
        ] {
            let (_, error) = encode_pieces(pieces, label, bom);
            assert!(error.is_none(), "{pieces:?} {label}: {error:?}");
        }
    }

    // Spec §9.4 (5.9): what the encoder writes, the decoder of the reader
    // reads back the same.
    #[test]
    fn the_decoder_reads_back_what_the_encoder_writes() {
        for (label, text) in [
            ("utf-8", "a,\u{FEFF}è\r\n€😀"),
            ("utf-16le", "a\u{FEFF},è\r\n€😀"),
            ("utf-16be", "\0\0a,è\r\n€😀"),
            ("utf-32le", "\0a,è\r\n€😀"),
            ("utf-32be", "a,è\r\n€😀"),
            ("windows-1252", "café,\r\n€"),
            ("shift_jis", "表,なし\\~"),
            ("iso-2022-jp", "表,¥‾ア\na"),
            ("gb18030", "表,€😀"),
        ] {
            for bom in [false, true] {
                let encoding = Encoding::for_label(label).unwrap();
                if bom && encoding.bom().is_none() {
                    continue;
                }
                let (bytes, error) = encode_pieces(&[text, text], label, bom);
                assert!(error.is_none(), "{label} {bom}: {error:?}");
                let mut reader = super::super::decoder::Decoder::new(&bytes[..], encoding);
                let mut read_back = String::new();
                while let Some(character) = reader.next_char().unwrap() {
                    read_back.push(character);
                }
                assert_eq!(read_back, text.repeat(2), "{label} {bom}");
            }
        }
    }
}
