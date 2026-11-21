//! The `\x05SummaryInformation` stream with the Document Properties
//! ([MS-OLEPS] 2.21 `PropertySetStream`, 2.25.1 `SummaryInformation`).
//!
//! Always `CodePage` 65001, with `VT_LPSTR` strings in UTF-8, and only the
//! properties that are set.

use crate::error::fit;
use crate::{DocumentProperties, Result};

/// The name of the stream in the container ([MS-OLEPS] 2.23).
pub(crate) const STREAM_NAME: &str = "\u{5}SummaryInformation";

/// The stream of `properties`, or `None` when none is set: then the stream
/// is not written at all.
///
/// `properties` must have passed [`DocumentProperties::validate`].
pub(crate) fn encode(properties: &DocumentProperties) -> Result<Option<Vec<u8>>> {
    if properties.is_empty() {
        return Ok(None);
    }
    // [MS-OLEPS] 2.18.2: every property set has a CodePage property.
    let mut values: Vec<(u32, Vec<u8>)> = vec![(CODEPAGE, code_page_value())];
    // [MS-OLEPS] 2.25.1: the identifiers of SummaryInformation, ascending.
    let strings = [
        (PIDSI_TITLE, &properties.title),
        (PIDSI_SUBJECT, &properties.subject),
        (PIDSI_AUTHOR, &properties.author),
        (PIDSI_KEYWORDS, &properties.keywords),
        (PIDSI_COMMENTS, &properties.description),
        (PIDSI_LASTAUTHOR, &properties.last_modified_by),
    ];
    for (id, value) in strings {
        if let Some(text) = value {
            values.push((id, lpstr_value(text)?));
        }
    }
    let times = [
        (PIDSI_CREATE_DTM, properties.created),
        (PIDSI_LASTSAVE_DTM, properties.modified),
    ];
    for (id, value) in times {
        if let Some(timestamp) = value {
            values.push((id, filetime_value(timestamp)));
        }
    }

    // [MS-OLEPS] 2.20 PropertySet: Size, NumProperties, the (identifier,
    // offset) pairs, then the values. Every value is a multiple of 4 bytes.
    let pairs_end = 8 + 8 * values.len();
    let mut set = Vec::new();
    let size = pairs_end + values.iter().map(|(_, v)| v.len()).sum::<usize>();
    put_u32(&mut set, size)?;
    put_u32(&mut set, values.len())?;
    let mut offset = pairs_end;
    for (id, value) in &values {
        set.extend(id.to_le_bytes());
        put_u32(&mut set, offset)?;
        offset += value.len();
    }
    for (_, value) in &values {
        set.extend(value);
    }

    // [MS-OLEPS] 2.21 PropertySetStream.
    let mut stream = Vec::with_capacity(HEADER_LEN + set.len());
    stream.extend(0xFFFE_u16.to_le_bytes()); // ByteOrder
    stream.extend(0_u16.to_le_bytes()); // Version 0: no version 1 feature
    stream.extend(0_u32.to_le_bytes()); // SystemIdentifier: none, deterministic
    stream.extend([0; 16]); // CLSID: GUID_NULL
    stream.extend(1_u32.to_le_bytes()); // NumPropertySets
    stream.extend(FMTID_SUMMARY_INFORMATION);
    put_u32(&mut stream, HEADER_LEN)?; // Offset0
    stream.extend(set);
    Ok(Some(stream))
}

/// The bytes of the `PropertySetStream` before `PropertySet 0`.
const HEADER_LEN: usize = 48;

/// {F29F85E0-4FF9-1068-AB91-08002B27B3D9} in its packet form
/// ([MS-OLEPS] 2.12, 2.25.1).
const FMTID_SUMMARY_INFORMATION: [u8; 16] = [
    0xE0, 0x85, 0x9F, 0xF2, 0xF9, 0x4F, 0x68, 0x10, 0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9,
];

// [MS-OLEPS] 2.1 PropertyIdentifier and 2.25.1 SummaryInformation.
const CODEPAGE: u32 = 0x0000_0001;
const PIDSI_TITLE: u32 = 0x0000_0002;
const PIDSI_SUBJECT: u32 = 0x0000_0003;
const PIDSI_AUTHOR: u32 = 0x0000_0004;
const PIDSI_KEYWORDS: u32 = 0x0000_0005;
const PIDSI_COMMENTS: u32 = 0x0000_0006;
const PIDSI_LASTAUTHOR: u32 = 0x0000_0008;
const PIDSI_CREATE_DTM: u32 = 0x0000_000C;
const PIDSI_LASTSAVE_DTM: u32 = 0x0000_000D;

// [MS-OLEPS] 2.2 PropertyType.
const VT_I2: u16 = 0x0002;
const VT_LPSTR: u16 = 0x001E;
const VT_FILETIME: u16 = 0x0040;

/// UTF-8 ([MS-UCODEREF] 2.2.1), so that every string fits whole.
const CP_UTF8: u16 = 65001;

/// Seconds from 1601-01-01 to 1970-01-01 ([MS-DTYP] 2.3.3 `FILETIME`).
const FILETIME_UNIX_EPOCH: i64 = 11_644_473_600;

/// [MS-OLEPS] 2.15 `TypedPropertyValue` of type `VT_I2`: the value, padded to 4.
fn code_page_value() -> Vec<u8> {
    let mut value = typed(VT_I2);
    value.extend(CP_UTF8.to_le_bytes());
    value.extend([0, 0]);
    value
}

/// [MS-OLEPS] 2.5 `CodePageString`: Size with the null terminator, the
/// characters, the null, zero padding to a multiple of 4.
fn lpstr_value(text: &str) -> Result<Vec<u8>> {
    let mut value = typed(VT_LPSTR);
    put_u32(&mut value, text.len() + 1)?;
    value.extend(text.as_bytes());
    value.push(0);
    value.resize(value.len().div_ceil(4) * 4, 0);
    Ok(value)
}

/// [MS-OLEPS] 2.8 `FILETIME`: 100 ns intervals since 1601-01-01T00:00:00Z.
/// A validated [`Timestamp`](crate::Timestamp) is never before 1601.
fn filetime_value(timestamp: crate::Timestamp) -> Vec<u8> {
    let seconds = u64::try_from(timestamp.unix_seconds() + FILETIME_UNIX_EPOCH).unwrap_or(0);
    let mut value = typed(VT_FILETIME);
    value.extend((seconds * 10_000_000).to_le_bytes());
    value
}

/// The Type and Padding fields of a `TypedPropertyValue` ([MS-OLEPS] 2.15).
fn typed(kind: u16) -> Vec<u8> {
    let mut value = Vec::new();
    value.extend(kind.to_le_bytes());
    value.extend([0, 0]);
    value
}

/// A size or an offset of the stream, at most a few megabytes.
fn put_u32(buf: &mut Vec<u8>, value: usize) -> Result<()> {
    buf.extend(fit::<u32, _>(value, "a size of SummaryInformation")?.to_le_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Timestamp;

    /// A property read back: its identifier, type and value bytes.
    #[derive(Debug, PartialEq)]
    struct Property {
        id: u32,
        kind: u16,
        value: Vec<u8>,
    }

    fn u16_at(bytes: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
    }

    fn u32_at(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    /// Reads the stream back, checking the structure of [MS-OLEPS] 2.20 and
    /// 2.21 on the way.
    fn decode(stream: &[u8]) -> Vec<Property> {
        assert_eq!(u16_at(stream, 0), 0xFFFE, "ByteOrder");
        assert_eq!(u16_at(stream, 2), 0, "Version");
        assert_eq!(stream[8..24], [0; 16], "CLSID");
        assert_eq!(u32_at(stream, 24), 1, "NumPropertySets");
        assert_eq!(stream[28..44], FMTID_SUMMARY_INFORMATION);
        let set = usize::try_from(u32_at(stream, 44)).unwrap();
        assert_eq!(set, 48);
        let size = usize::try_from(u32_at(stream, set)).unwrap();
        assert_eq!(set + size, stream.len(), "Size");
        let count = usize::try_from(u32_at(stream, set + 4)).unwrap();
        let mut properties = Vec::new();
        let mut previous = 0;
        for i in 0..count {
            let id = u32_at(stream, set + 8 + 8 * i);
            let offset = usize::try_from(u32_at(stream, set + 12 + 8 * i)).unwrap();
            assert_eq!(offset % 4, 0, "offset multiple of 4");
            assert!(offset > previous, "offsets increase");
            previous = offset;
            let at = set + offset;
            let kind = u16_at(stream, at);
            assert_eq!(u16_at(stream, at + 2), 0, "padding");
            let value = match kind {
                0x0002 => {
                    assert_eq!(u16_at(stream, at + 6), 0, "VT_I2 padding");
                    stream[at + 4..at + 6].to_vec()
                }
                0x001E => {
                    let len = usize::try_from(u32_at(stream, at + 4)).unwrap();
                    let padded = len.div_ceil(4) * 4;
                    let padding = &stream[at + 8 + len..at + 8 + padded];
                    assert!(padding.iter().all(|&b| b == 0), "VT_LPSTR padding");
                    stream[at + 8..at + 8 + len].to_vec()
                }
                0x0040 => stream[at + 4..at + 12].to_vec(),
                other => panic!("unexpected type {other:#06x}"),
            };
            properties.push(Property { id, kind, value });
        }
        properties
    }

    fn lpstr(id: u32, text: &str) -> Property {
        let mut value = text.as_bytes().to_vec();
        value.push(0);
        Property {
            id,
            kind: 0x001E,
            value,
        }
    }

    fn filetime(id: u32, value: u64) -> Property {
        Property {
            id,
            kind: 0x0040,
            value: value.to_le_bytes().to_vec(),
        }
    }

    /// [MS-OLEPS] 2.18.2: `CodePage` 65001 as a `VT_I2`.
    fn code_page() -> Property {
        Property {
            id: 1,
            kind: 0x0002,
            value: 65001_u16.to_le_bytes().to_vec(),
        }
    }

    #[test]
    fn no_property_no_stream() {
        assert_eq!(encode(&DocumentProperties::default()).unwrap(), None);
    }

    // [MS-OLEPS] 2.21, 2.20, 2.18.2, 2.5: the whole stream of one title.
    #[test]
    fn title_only_byte_by_byte() {
        let properties = DocumentProperties {
            title: Some("Report".into()),
            ..DocumentProperties::default()
        };
        let mut expected = vec![0xFE, 0xFF, 0, 0, 0, 0, 0, 0];
        expected.extend([0; 16]);
        expected.extend(1_u32.to_le_bytes());
        expected.extend(FMTID_SUMMARY_INFORMATION);
        expected.extend(48_u32.to_le_bytes());
        // PropertySet: Size, NumProperties, two (id, offset) pairs.
        expected.extend(48_u32.to_le_bytes());
        expected.extend(2_u32.to_le_bytes());
        expected.extend(1_u32.to_le_bytes());
        expected.extend(24_u32.to_le_bytes());
        expected.extend(2_u32.to_le_bytes());
        expected.extend(32_u32.to_le_bytes());
        // CodePage: VT_I2 65001, padded to 4.
        expected.extend([0x02, 0x00, 0x00, 0x00, 0xE9, 0xFD, 0x00, 0x00]);
        // Title: VT_LPSTR, size with the null, padded to 4.
        expected.extend([0x1E, 0x00, 0x00, 0x00]);
        expected.extend(7_u32.to_le_bytes());
        expected.extend(b"Report\0\0");
        assert_eq!(encode(&properties).unwrap(), Some(expected));
    }

    // [MS-OLEPS] 2.25.1: every property of the v1, in identifier order.
    #[test]
    fn all_properties_in_identifier_order() {
        let properties = DocumentProperties {
            title: Some("Title".into()),
            subject: Some("Subject".into()),
            author: Some("Author".into()),
            keywords: Some("one, two".into()),
            description: Some("Description".into()),
            last_modified_by: Some("Editor".into()),
            created: Some(Timestamp::from_unix_seconds(0)),

            modified: Some(Timestamp::from_unix_seconds(1_700_000_000)),
            ..DocumentProperties::default()
        };
        let stream = encode(&properties).unwrap().unwrap();
        assert_eq!(
            decode(&stream),
            [
                code_page(),
                lpstr(2, "Title"),
                lpstr(3, "Subject"),
                lpstr(4, "Author"),
                lpstr(5, "one, two"),
                lpstr(6, "Description"),
                lpstr(8, "Editor"),
                filetime(12, 116_444_736_000_000_000),
                filetime(13, 116_444_736_000_000_000 + 1_700_000_000 * 10_000_000),
            ]
        );
    }

    #[test]
    fn strings_are_utf8() {
        let properties = DocumentProperties {
            description: Some("è € 日本語 😀\r\nfine".into()),
            ..DocumentProperties::default()
        };
        let stream = encode(&properties).unwrap().unwrap();
        assert_eq!(
            decode(&stream),
            [code_page(), lpstr(6, "è € 日本語 😀\r\nfine")]
        );
    }

    #[test]
    fn empty_string_is_written() {
        let properties = DocumentProperties {
            keywords: Some(String::new()),
            ..DocumentProperties::default()
        };
        let stream = encode(&properties).unwrap().unwrap();
        assert_eq!(decode(&stream), [code_page(), lpstr(5, "")]);
    }

    // [MS-DTYP] 2.3.3 FILETIME: 100 ns intervals since 1601-01-01T00:00:00Z.
    #[test]
    fn filetime_at_the_edges() {
        let properties = DocumentProperties {
            created: Some(Timestamp::from_unix_seconds(Timestamp::MIN_UNIX_SECONDS)),

            modified: Some(Timestamp::from_unix_seconds(Timestamp::MAX_UNIX_SECONDS)),
            ..DocumentProperties::default()
        };
        let stream = encode(&properties).unwrap().unwrap();
        assert_eq!(
            decode(&stream),
            [
                code_page(),
                filetime(12, 0),
                filetime(13, 2_650_467_743_990_000_000),
            ]
        );
    }

    // [MS-OLEPS] 2.21: readers should accept up to 2,097,152 bytes.
    #[test]
    fn longest_strings_fit_the_size_limit() {
        let longest = "日".repeat(32_767);
        let properties = DocumentProperties {
            title: Some(longest.clone()),
            subject: Some(longest.clone()),
            author: Some(longest.clone()),
            keywords: Some(longest.clone()),
            description: Some(longest.clone()),

            last_modified_by: Some(longest),
            ..DocumentProperties::default()
        };
        properties.validate().unwrap();
        assert!(encode(&properties).unwrap().unwrap().len() < 2_097_152);
    }

    // The stream inside a container, read back by the `cfb` crate.
    #[test]
    fn stream_inside_a_container() {
        use std::io::{Cursor, Read};
        let properties = DocumentProperties {
            title: Some("Report".into()),
            ..DocumentProperties::default()
        };
        let stream = encode(&properties).unwrap().unwrap();
        let mut file = Vec::new();
        let len = stream.len() as u64;
        crate::cfb::write_container(
            &mut file,
            vec![crate::cfb::Stream::new(STREAM_NAME, len, |out| {
                out.write_all(&stream)
                    .map_err(|e| crate::Error::io("write", e))
            })],
        )
        .unwrap();
        let mut container = ::cfb::CompoundFile::open(Cursor::new(file)).unwrap();
        let mut read = Vec::new();
        container
            .open_stream(format!("/{STREAM_NAME}"))
            .unwrap()
            .read_to_end(&mut read)
            .unwrap();
        assert_eq!(decode(&read), [code_page(), lpstr(2, "Report")]);
    }
}
