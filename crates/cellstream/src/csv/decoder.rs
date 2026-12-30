//! The decoder of a csv: the bytes of the input as characters, before the
//! tokenizer looks for delimiters (spec §9.4).

use std::io::{ErrorKind as IoErrorKind, Read};

use encoding_rs::DecoderResult;

use super::Encoding;
use crate::error::{Error, ErrorKind, Location, Result};

/// The bytes read from the input at a time.
const CHUNK: usize = 8 * 1024;

/// The characters of a csv input, one at a time. The memory is that of one
/// chunk, whatever the size of the input.
pub(crate) struct Decoder<R> {
    source: R,
    /// The declared encoding, until a BOM replaces it.
    encoding: Encoding,
    /// The decoder, made once the BOM is known.
    inner: Option<Inner>,
    /// The bytes read and not decoded yet.
    raw: Box<[u8]>,
    /// The decoded characters, given from `next`.
    text: String,
    next: usize,
    /// The input is over and decoded.
    finished: bool,
    /// The error after the characters of `text`.
    error: Option<Error>,
    /// The physical line of the next character.
    line: u64,
    /// The last character given is a CR, so an LF does not end a line.
    after_cr: bool,
    /// For Editing: the bytes read, from the last [`Decoder::forget`].
    kept: Option<Vec<u8>>,
}

impl<R: Read> Decoder<R> {
    /// A decoder of `source` in `encoding`, unless a BOM says otherwise.
    pub(crate) fn new(source: R, encoding: Encoding) -> Self {
        Self {
            source,
            encoding,
            inner: None,
            raw: vec![0; CHUNK].into_boxed_slice(),
            text: String::new(),
            next: 0,
            finished: false,
            error: None,
            line: 0,
            after_cr: false,
            kept: None,
        }
    }

    /// A decoder of `source`, past its BOM, that keeps the bytes it reads,
    /// so that the place of each character in them is known (spec §9.6).
    // shortcut: it decodes one byte at a time, decode in blocks if Editing a
    // large csv is too slow.
    pub(crate) fn tracking(source: R, encoding: Encoding) -> Self {
        let mut decoder = Self::new(source, encoding);
        decoder.inner = Some(Inner::of(encoding));
        decoder.raw = vec![0].into_boxed_slice();
        decoder.kept = Some(Vec::new());
        decoder
    }

    /// The bytes kept: they end with the last character given.
    pub(crate) fn kept(&self) -> &[u8] {
        self.kept.as_deref().unwrap_or_default()
    }

    /// The bytes that the kept ones hold in memory.
    pub(crate) fn kept_capacity(&self) -> usize {
        self.kept.as_ref().map_or(0, Vec::capacity)
    }

    /// Whether the bytes are kept.
    pub(crate) fn is_tracking(&self) -> bool {
        self.kept.is_some()
    }

    /// Drops the bytes kept so far.
    pub(crate) fn forget(&mut self) {
        if let Some(kept) = &mut self.kept {
            kept.clear();
        }
    }

    /// The next character, or `None` at the end of the input.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] when the input fails.
    pub(crate) fn next_char(&mut self) -> Result<Option<char>> {
        loop {
            if let Some(character) = self.text[self.next..].chars().next() {
                self.next += character.len_utf8();
                // Spec §9.4: CRLF, LF and CR, also mixed.
                match character {
                    '\r' => self.line += 1,
                    '\n' if !self.after_cr => self.line += 1,
                    _ => {}
                }
                self.after_cr = character == '\r';
                return Ok(Some(character));
            }
            if let Some(error) = &self.error {
                return Err(error
                    .share()
                    .with_location(Location::default().with_line(self.line)));
            }
            if self.finished {
                return Ok(None);
            }
            self.decode_chunk()?;
        }
    }

    /// The last character given is a CR: an LF now is the end of the same
    /// line (spec §9.4).
    pub(crate) fn after_cr(&self) -> bool {
        self.after_cr
    }

    /// The 0-based physical line of the next character: the line ends read
    /// so far, where a CR LF is one (spec §9.4).
    pub(crate) fn line(&self) -> u64 {
        self.line
    }

    /// Reads and decodes the next chunk of the input.
    fn decode_chunk(&mut self) -> Result<()> {
        let (start, end, last) = match self.inner {
            Some(_) => {
                let read = self.read(0)?;
                if let Some(kept) = &mut self.kept {
                    kept.extend_from_slice(&self.raw[..read]);
                }
                (0, read, read == 0)
            }
            None => self.start()?,
        };
        self.text.clear();
        self.next = 0;
        let input = &self.raw[start..end];
        let valid = match &mut self.inner {
            Some(Inner::Whatwg(decoder)) => decode_whatwg(decoder, input, &mut self.text, last),
            Some(Inner::Utf32(utf_32)) => utf_32.decode(input, &mut self.text, last),
            None => true,
        };
        if !valid {
            self.error = Some(Error::new(
                ErrorKind::Corrupt,
                format!(
                    "the csv has bytes that are not valid {}",
                    self.encoding.name()
                ),
            ));
        }
        self.finished = last;
        Ok(())
    }

    /// Reads the first bytes, enough for any BOM, and makes the decoder of
    /// the encoding of the BOM, or of the declared one without a BOM (spec
    /// §9.4). Gives the bytes after the BOM, as `raw[start..end]`, and
    /// whether the input is over.
    fn start(&mut self) -> Result<(usize, usize, bool)> {
        let mut end = 0;
        let mut last = false;
        while end < 4 {
            let read = self.read(end)?;
            if read == 0 {
                last = true;
                break;
            }
            end += read;
        }
        let mut start = 0;
        if let Some((bom, length)) = super::bom_of(&self.raw[..end]) {
            self.encoding = bom;
            start = length;
        }
        self.inner = Some(Inner::of(self.encoding));
        Ok((start, end, last))
    }

    /// Fills `raw` from `from` on with the input; 0 at its end.
    fn read(&mut self, from: usize) -> Result<usize> {
        loop {
            match self.source.read(&mut self.raw[from..]) {
                Ok(read) => return Ok(read),
                Err(error) if error.kind() == IoErrorKind::Interrupted => {}
                Err(error) => {
                    return Err(Error::carried_by(&error)
                        .unwrap_or_else(|| Error::io("cannot read the csv input", error)));
                }
            }
        }
    }
}

/// The decoder of the encoding of a csv.
enum Inner {
    Whatwg(encoding_rs::Decoder),
    Utf32(Utf32),
}

impl Inner {
    fn of(encoding: Encoding) -> Self {
        match encoding {
            Encoding::Whatwg(encoding) => Self::Whatwg(encoding.new_decoder_without_bom_handling()),
            Encoding::Utf32 { big_endian } => Self::Utf32(Utf32 {
                big_endian,
                pending: [0; 4],
                pending_len: 0,
            }),
        }
    }
}

/// Decodes `input` into `text`, without replacement; `false` at the first
/// invalid byte, with the characters before it in `text`.
fn decode_whatwg(
    decoder: &mut encoding_rs::Decoder,
    mut input: &[u8],
    text: &mut String,
    last: bool,
) -> bool {
    loop {
        let (result, consumed) = decoder.decode_to_string_without_replacement(input, text, last);
        input = &input[consumed..];
        match result {
            DecoderResult::InputEmpty => return true,
            DecoderResult::OutputFull => text.reserve(input.len().max(4)),
            DecoderResult::Malformed(..) => return false,
        }
    }
}

/// Our decoder of UTF-32, which WHATWG does not have (spec §9.4; Unicode
/// 3.9, UTF-32 is one code unit of 4 bytes per scalar value).
struct Utf32 {
    big_endian: bool,
    /// The bytes of a character split across chunks.
    pending: [u8; 4],
    pending_len: usize,
}

impl Utf32 {
    /// Decodes `input` into `text`; `false` at the first code unit that is
    /// not a scalar value (a surrogate, past U+10FFFF) or at a last
    /// character with fewer than 4 bytes.
    fn decode(&mut self, input: &[u8], text: &mut String, last: bool) -> bool {
        for &byte in input {
            self.pending[self.pending_len] = byte;
            self.pending_len += 1;
            if self.pending_len == 4 {
                self.pending_len = 0;
                let unit = if self.big_endian {
                    u32::from_be_bytes(self.pending)
                } else {
                    u32::from_le_bytes(self.pending)
                };
                match char::from_u32(unit) {
                    Some(character) => text.push(character),
                    None => return false,
                }
            }
        }
        !(last && self.pending_len > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A decoder of `source` in the encoding of `label`.
    fn decoder<R: Read>(source: R, label: &str) -> Decoder<R> {
        Decoder::new(source, Encoding::for_label(label).unwrap())
    }

    /// The whole input decoded with the encoding of `label`.
    fn decode(bytes: &[u8], label: &str) -> Result<String> {
        let mut decoder = decoder(bytes, label);
        let mut text = String::new();
        while let Some(character) = decoder.next_char()? {
            text.push(character);
        }
        Ok(text)
    }

    /// An input that gives one byte per read, so that every character
    /// crosses the end of a chunk.
    struct OneByte<'a>(&'a [u8]);

    impl Read for OneByte<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let Some((first, rest)) = self.0.split_first() else {
                return Ok(0);
            };
            buf[0] = *first;
            self.0 = rest;
            Ok(1)
        }
    }

    // Spec §9.4: UTF-8 is the default encoding.
    #[test]
    fn utf_8_gives_the_characters_of_the_input() {
        assert_eq!(decode("a,è\r\n€".as_bytes(), "UTF-8").unwrap(), "a,è\r\n€");
    }

    // Spec §9.4: `encoding_rs` in streaming, a character split across reads.
    #[test]
    fn a_character_split_across_reads_is_decoded_whole() {
        let mut decoder = decoder(OneByte("è€😀".as_bytes()), "utf-8");
        let mut text = String::new();
        while let Some(character) = decoder.next_char().unwrap() {
            text.push(character);
        }
        assert_eq!(text, "è€😀");
    }

    // Spec §9.4: decoding comes before the tokenizer, so the ASCII trail
    // byte 0x5C of a Shift_JIS character is not taken for a character.
    #[test]
    fn a_declared_encoding_decodes_its_multi_byte_characters() {
        // 表 is 0x95 0x5C in Shift_JIS.
        assert_eq!(decode(b"\x95\x5C,a", "shift_jis").unwrap(), "表,a");
        assert_eq!(decode(b"caf\xE9", "windows-1252").unwrap(), "café");
    }

    // Spec §9.4: the BOM is always removed and wins over the encoding.
    #[test]
    fn the_bom_is_removed_and_wins_over_the_encoding() {
        assert_eq!(
            decode(b"\xEF\xBB\xBFa\xC3\xA8", "windows-1252").unwrap(),
            "aè"
        );
        assert_eq!(decode(b"\xFF\xFEa\x00\xE8\x00", "utf-8").unwrap(), "aè");
        assert_eq!(decode(b"\xFE\xFF\x00a\x00\xE8", "shift_jis").unwrap(), "aè");
        assert_eq!(decode(b"\xEF\xBB\xBF", "utf-8").unwrap(), "");
    }

    // Spec §9.4: only the first BOM is removed; a second is a character.
    #[test]
    fn a_second_bom_is_a_character() {
        assert_eq!(
            decode(b"\xEF\xBB\xBF\xEF\xBB\xBFa", "utf-8").unwrap(),
            "\u{FEFF}a"
        );
    }

    // Spec §9.4: without a BOM the declared encoding applies.
    #[test]
    fn utf_16_without_bom_follows_the_label() {
        assert_eq!(decode(b"a\x00", "utf-16").unwrap(), "a");
        assert_eq!(decode(b"\x00a", "utf-16be").unwrap(), "a");
    }

    // Spec §9.4: UTF-32 is ours; FF FE 00 00 is the BOM of UTF-32LE, not
    // that of UTF-16LE followed by U+0000.
    #[test]
    fn utf_32_is_read_from_its_bom() {
        assert_eq!(
            decode(b"\xFF\xFE\x00\x00a\x00\x00\x00", "utf-8").unwrap(),
            "a"
        );
        assert_eq!(
            decode(b"\x00\x00\xFE\xFF\x00\x00\x00a", "utf-8").unwrap(),
            "a"
        );
        assert_eq!(decode(b"\xFF\xFE\x00\x00", "utf-16").unwrap(), "");
    }

    // Spec §9.4: the labels utf-32 (little-endian), utf-32le and utf-32be.
    #[test]
    fn utf_32_without_bom_follows_the_label() {
        let little_endian = b"\x00\xF6\x01\x00a\x00\x00\x00";
        assert_eq!(decode(little_endian, "UTF-32").unwrap(), "😀a");
        assert_eq!(decode(little_endian, " utf-32LE ").unwrap(), "😀a");
        assert_eq!(decode(b"\x00\x01\xF6\x00", "utf-32be").unwrap(), "😀");
    }

    // Spec §9.4: UTF-32 decoded in streaming.
    #[test]
    fn a_utf_32_character_split_across_reads_is_decoded_whole() {
        let bytes = b"\x00\x01\xF6\x00\x00\x00\x00a";
        let mut decoder = decoder(OneByte(bytes), "utf-32be");
        assert_eq!(decoder.next_char().unwrap(), Some('😀'));
        assert_eq!(decoder.next_char().unwrap(), Some('a'));
        assert_eq!(decoder.next_char().unwrap(), None);
    }

    // Spec §9.4: a surrogate, a value past U+10FFFF or a truncated last
    // character are invalid bytes of UTF-32.
    #[test]
    fn invalid_utf_32_is_corrupt() {
        for bytes in [
            &b"\x00\xD8\x00\x00"[..],
            b"\x00\x00\x11\x00",
            b"a\x00\x00\x00b\x00",
        ] {
            let error = decode(bytes, "utf-32le").unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{bytes:?}");
            assert!(error.to_string().contains("UTF-32LE"), "{error}");
        }
    }

    // Spec §9.4: CRLF, LF and CR end a physical line, also mixed; the
    // tokenizer takes the line of its errors from here.
    #[test]
    fn crlf_lf_and_cr_each_end_one_physical_line() {
        let mut decoder = decoder(OneByte(b"a\r\nb\rc\n\r\nd"), "utf-8");
        let mut lines = Vec::new();
        while let Some(character) = decoder.next_char().unwrap() {
            lines.push((character, decoder.line()));
        }
        let expected = [
            ('a', 0),
            ('\r', 1),
            ('\n', 1),
            ('b', 1),
            ('\r', 2),
            ('c', 2),
            ('\n', 3),
            ('\r', 4),
            ('\n', 4),
            ('d', 4),
        ];
        assert_eq!(lines, expected);
    }

    // Spec §9.4 Q5 and §8: line is the 0-based physical line, the message
    // shows it 1-based, and offset stays empty (#343).
    #[test]
    fn an_invalid_byte_names_its_physical_line() {
        let error = decode(b"a\r\nb\rc\n\r\nd\xFF", "utf-8").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().line(), Some(4));
        assert_eq!(error.location().offset(), None);
        assert!(error.to_string().ends_with("(line 5)"), "{error}");
    }

    // Spec §9.4: an odd last byte of UTF-16 is an invalid byte.
    #[test]
    fn an_odd_last_byte_of_utf_16_is_corrupt() {
        let error = decode(b"a\x00\n\x00b", "utf-16le").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().line(), Some(1));
    }

    // Spec §8: a failing input is Io, with its cause.
    #[test]
    fn a_failing_input_is_io() {
        struct Failing;
        impl Read for Failing {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("disk"))
            }
        }
        let error = decoder(Failing, "utf-8").next_char().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io);
        assert!(std::error::Error::source(&error).is_some());
    }

    // Spec §9.4: an invalid byte is Corrupt, never U+FFFD; the characters
    // before it come first.
    #[test]
    fn an_invalid_byte_is_corrupt_after_the_characters_before_it() {
        let mut decoder = decoder(&b"ab\xFFc"[..], "utf-8");
        assert_eq!(decoder.next_char().unwrap(), Some('a'));
        assert_eq!(decoder.next_char().unwrap(), Some('b'));
        let error = decoder.next_char().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert!(error.to_string().contains("UTF-8"), "{error}");
    }
}
