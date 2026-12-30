//! The `\x05SummaryInformation` stream with the Document Properties
//! ([MS-OLEPS] 2.21 `PropertySetStream`, 2.25.1 `SummaryInformation`), and
//! the `\x05DocumentSummaryInformation` one with those of Office
//! ([MS-OSHARED] 2.3.3.2.2) and the custom ones (2.3.3.2.3 User Defined
//! Property Set).
//!
//! Always `CodePage` 65001, with `VT_LPSTR` strings in UTF-8, and only the
//! properties that are set.

use encoding_rs::Encoding;

use crate::error::fit;
use crate::le::{get_u16, get_u32};
use crate::memory::MemoryBudget;
use crate::properties::{CustomProperties, none_if_broken};
use crate::{DocumentProperties, Error, ErrorKind, PropertyValue, Result};

/// The name of the stream in the container ([MS-OLEPS] 2.23).
pub(crate) const STREAM_NAME: &str = "\u{5}SummaryInformation";

/// The name of the stream with the category, the manager, the company, the
/// status and the custom properties ([MS-OLEPS] 2.23).
pub(crate) const DOCUMENT_STREAM_NAME: &str = "\u{5}DocumentSummaryInformation";

/// The stream of `properties`, or `None` when none that it holds is set:
/// then the stream is not written at all. The others are in
/// [`encode_document`].
///
/// `properties` must have passed [`DocumentProperties::validate`].
pub(crate) fn encode(properties: &DocumentProperties) -> Result<Option<Vec<u8>>> {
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
    if values.len() == 1 {
        return Ok(None);
    }
    stream(&[(FMTID_SUMMARY_INFORMATION, values)]).map(Some)
}

/// The `DocumentSummaryInformation` stream of `properties`, or `None` when
/// none that it holds is set: the category, the manager, the company and the
/// status in the Document Summary Information Property Set ([MS-OSHARED]
/// 2.3.3.2.2), always there with its `CodePage`, and the custom ones, if
/// any, in the User Defined one, the second (2.3.3.2.3).
///
/// `properties` must have passed [`DocumentProperties::validate`].
pub(crate) fn encode_document(properties: &DocumentProperties) -> Result<Option<Vec<u8>>> {
    let mut values: Values = vec![(CODEPAGE, code_page_value())];
    let strings = [
        (GKPIDDSI_CATEGORY, &properties.category),
        (GKPIDDSI_MANAGER, &properties.manager),
        (GKPIDDSI_COMPANY, &properties.company),
        (GKPIDDSI_CONTENTSTATUS, &properties.status),
    ];
    for (id, value) in strings {
        if let Some(text) = value {
            values.push((id, lpstr_value(text)?));
        }
    }
    let custom = &properties.custom;
    if values.len() == 1 && custom.is_empty() {
        return Ok(None);
    }
    let mut sets = vec![(FMTID_DOC_SUMMARY_INFORMATION, values)];
    if !custom.is_empty() {
        sets.push((FMTID_USER_DEFINED_PROPERTIES, custom_values(custom)?));
    }
    stream(&sets).map(Some)
}

/// The values of the User Defined Property Set with `custom`.
fn custom_values(custom: &[(String, PropertyValue)]) -> Result<Values> {
    // [MS-OLEPS] 2.17 Dictionary: the count, then for each the identifier,
    // the length with the null terminator and the name, unpadded.
    let mut dictionary = Vec::new();
    put_u32(&mut dictionary, custom.len())?;
    let mut values = Vec::with_capacity(custom.len());
    // [MS-OLEPS] 2.16: the identifiers of the names start from 2.
    for (id, (name, value)) in (2_u32..).zip(custom) {
        dictionary.extend(id.to_le_bytes());
        put_u32(&mut dictionary, name.len() + 1)?;
        dictionary.extend(name.as_bytes());
        dictionary.push(0);
        values.push((id, property_value(value, CP_UTF8)?));
    }
    dictionary.resize(dictionary.len().div_ceil(4) * 4, 0);
    values.insert(0, (DICTIONARY, dictionary));
    values.insert(1, (CODEPAGE, code_page_value()));
    Ok(values)
}

/// The `TypedPropertyValue` ([MS-OLEPS] 2.15) of a custom property, its text
/// in `code_page`, which holds it.
pub(super) fn property_value(value: &PropertyValue, code_page: u16) -> Result<Vec<u8>> {
    Ok(match value {
        PropertyValue::String(text) => lpstr_in(text, code_page)?,
        PropertyValue::Number(number) => {
            let mut value = typed(VT_R8);
            value.extend(number.to_le_bytes());
            value
        }
        // [MS-OLEPS] 2.7 VARIANT_BOOL: 0xFFFF is TRUE.
        PropertyValue::Bool(value) => {
            let bits: u32 = if *value { 0xFFFF } else { 0 };
            let mut value = typed(VT_BOOL);
            value.extend(bits.to_le_bytes());
            value
        }
        PropertyValue::Timestamp(timestamp) => filetime_value(*timestamp),
    })
}

/// The values of a property set, each with its identifier.
pub(super) type Values = Vec<(u32, Vec<u8>)>;

/// The `PropertySetStream` ([MS-OLEPS] 2.21) of `sets`, each with its FMTID.
fn stream(sets: &[([u8; 16], Values)]) -> Result<Vec<u8>> {
    let mut stream = Vec::new();
    stream.extend(0xFFFE_u16.to_le_bytes()); // ByteOrder
    stream.extend(0_u16.to_le_bytes()); // Version 0: no version 1 feature
    stream.extend(0_u32.to_le_bytes()); // SystemIdentifier: none, deterministic
    stream.extend([0; 16]); // CLSID: GUID_NULL
    put_u32(&mut stream, sets.len())?; // NumPropertySets
    let mut offset = 28 + 20 * sets.len();
    let mut bodies = Vec::with_capacity(sets.len());
    for (fmtid, values) in sets {
        stream.extend(fmtid);
        put_u32(&mut stream, offset)?;
        let body = property_set(values)?;
        offset += body.len();
        bodies.push(body);
    }
    for body in bodies {
        stream.extend(body);
    }
    Ok(stream)
}

/// The `PropertySet` ([MS-OLEPS] 2.20) of `values`.
pub(super) fn property_set(values: &[(u32, Vec<u8>)]) -> Result<Vec<u8>> {
    // Size, NumProperties, the (identifier, offset) pairs, then the values.
    // Every value is a multiple of 4 bytes.
    let pairs_end = 8 + 8 * values.len();
    let mut set = Vec::new();
    let size = pairs_end + values.iter().map(|(_, v)| v.len()).sum::<usize>();
    put_u32(&mut set, size)?;
    put_u32(&mut set, values.len())?;
    let mut offset = pairs_end;
    for (id, value) in values {
        set.extend(id.to_le_bytes());
        put_u32(&mut set, offset)?;
        offset += value.len();
    }
    for (_, value) in values {
        set.extend(value);
    }
    Ok(set)
}

/// The Document Properties of the `SummaryInformation` stream `stream`
/// (spec §5.6): a field that cannot be read is `None`.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a stream whose
/// structure cannot be read: a header, a property set or its identifiers
/// past the stream, a byte order other than little endian, a first
/// property set that is not `SummaryInformation`.
pub(crate) fn decode(stream: &[u8]) -> Result<DocumentProperties> {
    check_header(stream, STREAM_NAME)?;
    if get_u32(stream, 24) == Some(0) || stream.get(28..44) != Some(&FMTID_SUMMARY_INFORMATION) {
        return Err(broken(
            STREAM_NAME,
            "the first property set is not SummaryInformation",
        ));
    }
    let (set, count) = read_property_set(stream, get_u32(stream, 44), STREAM_NAME)?;
    let value = |id: u32| find_value(set, count, id);
    // [MS-OLEPS] 2.18.2: without it the strings cannot be read (user
    // decision 4.30).
    let code_page = value(CODEPAGE).and_then(code_page);
    let text = |id: u32| value(id).and_then(|v| string_value(v, code_page));
    let time = |id: u32| value(id).and_then(filetime);
    Ok(DocumentProperties {
        title: text(PIDSI_TITLE),
        subject: text(PIDSI_SUBJECT),
        author: text(PIDSI_AUTHOR),
        keywords: text(PIDSI_KEYWORDS),
        description: text(PIDSI_COMMENTS),
        last_modified_by: text(PIDSI_LASTAUTHOR),
        created: time(PIDSI_CREATE_DTM),
        modified: time(PIDSI_LASTSAVE_DTM),
        ..DocumentProperties::default()
    })
}

/// The bytes from the value of the property `id` of `set`, which has `count`
/// properties. Spec §5.6: the first of two with the same identifier wins,
/// even when its value cannot be read. One pass over the pairs for each of
/// the few identifiers read: linear in the pairs.
fn find_value(set: &[u8], count: usize, id: u32) -> Option<&[u8]> {
    let at = (0..count)
        .map(|pair| 8 + 8 * pair)
        .find(|&at| get_u32(set, at) == Some(id))?;
    set.get(usize::try_from(get_u32(set, at + 4)?).ok()?..)
}

/// The properties of the `DocumentSummaryInformation` stream `stream` (spec
/// §5.6): the category, the manager, the company, the status and the custom
/// ones, none from a property set that is missing or broken.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a header that cannot be read;
/// [`ErrorKind::MemoryBudgetExceeded`] if the custom properties do not fit.
pub(crate) fn decode_document(
    stream: &[u8],
    budget: &mut MemoryBudget,
) -> Result<DocumentProperties> {
    check_header(stream, DOCUMENT_STREAM_NAME)?;
    let mut properties = none_if_broken(decode_office(stream))?;
    properties.custom = none_if_broken(decode_custom(stream, budget))?;
    Ok(properties)
}

/// The property set `fmtid` of the `DocumentSummaryInformation` stream
/// `stream`, one of its first two, and the number of its properties; `None`
/// without it.
fn document_set<'a>(stream: &'a [u8], fmtid: &[u8; 16]) -> Result<Option<(&'a [u8], usize)>> {
    let sets = if get_u32(stream, 24) == Some(1) { 1 } else { 2 };
    (0..sets)
        .map(|set| 28 + 20 * set)
        .find(|&at| stream.get(at..at + 16) == Some(fmtid))
        .map(|at| read_property_set(stream, get_u32(stream, at + 16), DOCUMENT_STREAM_NAME))
        .transpose()
}

/// The properties of the Document Summary Information Property Set
/// ([MS-OSHARED] 2.3.3.2.2).
fn decode_office(stream: &[u8]) -> Result<DocumentProperties> {
    let Some((set, count)) = document_set(stream, &FMTID_DOC_SUMMARY_INFORMATION)? else {
        return Ok(DocumentProperties::default());
    };
    let code_page = find_value(set, count, CODEPAGE).and_then(code_page);
    let text = |id: u32| find_value(set, count, id).and_then(|v| string_value(v, code_page));
    Ok(DocumentProperties {
        category: text(GKPIDDSI_CATEGORY),
        manager: text(GKPIDDSI_MANAGER),
        company: text(GKPIDDSI_COMPANY),
        status: text(GKPIDDSI_CONTENTSTATUS),
        ..DocumentProperties::default()
    })
}

/// The custom properties, in the User Defined Property Set ([MS-OSHARED]
/// 2.3.3.2.3). Each name of the Dictionary gives its property, in that
/// order; one whose name or value cannot be read, or of another type, is not
/// there.
fn decode_custom(stream: &[u8], budget: &mut MemoryBudget) -> Result<Vec<(String, PropertyValue)>> {
    let Some((set, count)) = document_set(stream, &FMTID_USER_DEFINED_PROPERTIES)? else {
        return Ok(Vec::new());
    };
    let mut custom = CustomProperties::default();
    let read = read_dictionary(set, count, &mut custom, budget);
    custom.release(budget);
    read.map_err(|error| error.at_part(DOCUMENT_STREAM_NAME))?;
    Ok(custom.values)
}

/// Adds to `custom` the properties that the Dictionary of `set`, with
/// `count` properties, names ([MS-OLEPS] 2.17).
fn read_dictionary(
    set: &[u8],
    count: usize,
    custom: &mut CustomProperties,
    budget: &mut MemoryBudget,
) -> Result<()> {
    // Each identifier with the offset of its value, the first of a repeated
    // one first: a lookup per name stays short in a set with many.
    custom.charge.add(budget, count.saturating_mul(8))?;
    let mut offsets: Vec<(u32, u32)> = (0..count)
        .filter_map(|pair| {
            let at = 8 + 8 * pair;
            Some((get_u32(set, at)?, get_u32(set, at + 4)?))
        })
        .collect();
    offsets.sort_by_key(|&(id, _)| id);
    offsets.dedup_by_key(|&mut (id, _)| id);
    let value = |id: u32| {
        let at = offsets.binary_search_by_key(&id, |&(id, _)| id).ok()?;
        let (_, offset) = offsets.get(at)?;
        set.get(usize::try_from(*offset).ok()?..)
    };
    let code_page = value(CODEPAGE).and_then(code_page);
    let Some(dictionary) = value(DICTIONARY) else {
        return Ok(());
    };
    let mut at = 4_usize;
    for _ in 0..get_u32(dictionary, 0).unwrap_or(0) {
        let Some((id, name, len)) = dictionary_entry(dictionary, at, code_page) else {
            return Ok(());
        };
        at = at.saturating_add(8).saturating_add(len);
        let Some(name) = text(name, code_page) else {
            continue;
        };
        let found = value(id);
        // The bytes of a text, before it is copied: many names can point to
        // the same one.
        if let Some(found) = found
            && matches!(get_u16(found, 0), Some(VT_LPSTR | VT_LPWSTR))
        {
            let size = get_u32(found, 4).map_or(0, |size| size as usize);
            let bytes = size.saturating_mul(2).min(found.len());
            custom.charge.add(budget, bytes)?;
        }
        let found = found.and_then(|found| custom_value(found, code_page));
        custom.add(name, found, budget)?;
    }
    Ok(())
}

/// The entry at `at` of the Dictionary `dictionary` ([MS-OLEPS] 2.16
/// `DictionaryEntry`): its identifier, the bytes of its name with the null
/// terminator, and the bytes that the name takes. In UTF-16 the length is in
/// characters and the name padded to a multiple of 4. `None` past the set.
pub(super) fn dictionary_entry(
    dictionary: &[u8],
    at: usize,
    code_page: Option<u16>,
) -> Option<(u32, &[u8], usize)> {
    let entry = dictionary.get(at..)?;
    let len = usize::try_from(get_u32(entry, 4)?).ok()?;
    let (bytes, padded) = if code_page == Some(CP_WINUNICODE) {
        let bytes = len.checked_mul(2)?;
        (bytes, bytes.checked_next_multiple_of(4)?)
    } else {
        (len, len)
    };
    let name = entry.get(8..8_usize.checked_add(bytes)?)?;
    Some((get_u32(entry, 0)?, name, padded))
}

/// The value of a custom property, of the types [MS-OSHARED] 2.3.3.2.3.1.2
/// allows but `VT_BLOB`; `None` for another or for one past the set.
fn custom_value(value: &[u8], code_page: Option<u16>) -> Option<PropertyValue> {
    Some(match get_u16(value, 0)? {
        VT_LPSTR | VT_LPWSTR => PropertyValue::String(string_value(value, code_page)?),
        VT_I4 => PropertyValue::Number(f64::from(get_u32(value, 4)?.cast_signed())),
        VT_R8 => {
            let bits = value.get(4..12)?.try_into().ok()?;
            let number = f64::from_le_bytes(bits);
            number
                .is_finite()
                .then_some(PropertyValue::Number(number))?
        }
        VT_BOOL => PropertyValue::Bool(get_u16(value, 4)? != 0),
        VT_FILETIME => PropertyValue::Timestamp(filetime(value)?),
        _ => return None,
    })
}

/// The error of the stream `name`, whose structure cannot be read for `why`.
pub(super) fn broken(name: &str, why: &str) -> Error {
    let stream = name.trim_start_matches('\u{5}');
    Error::new(
        ErrorKind::Corrupt,
        format!("the {stream} of the xls is broken: {why}"),
    )
    .at_part(name)
}

/// The header of the `PropertySetStream` ([MS-OLEPS] 2.21) `stream`, called
/// `name`, up to its first property set.
pub(super) fn check_header(stream: &[u8], name: &str) -> Result<()> {
    if stream.len() < HEADER_LEN || get_u16(stream, 0) != Some(0xFFFE) {
        return Err(broken(name, "the header cannot be read"));
    }
    Ok(())
}

/// The `PropertySet` ([MS-OLEPS] 2.20) at `offset` of `stream`, called
/// `name`, and the number of its (identifier, offset) pairs. The one of the
/// custom properties can say a size past the stream, as in the xls of
/// Crystal Reports, whose properties Excel reads: it ends with the stream.
pub(super) fn read_property_set<'a>(
    stream: &'a [u8],
    offset: Option<u32>,
    name: &str,
) -> Result<(&'a [u8], usize)> {
    let set = offset
        .and_then(|offset| stream.get(usize::try_from(offset).ok()?..))
        .and_then(|set| {
            let size = usize::try_from(get_u32(set, 0)?).ok()?;
            match set.get(..size) {
                None if name == DOCUMENT_STREAM_NAME => Some(set),
                set => set,
            }
        })
        .ok_or_else(|| broken(name, "the property set is past the stream"))?;
    let count = get_u32(set, 4)
        .and_then(|count| usize::try_from(count).ok())
        .filter(|&count| count.checked_mul(8).and_then(|n| n.checked_add(8)) <= Some(set.len()))
        .ok_or_else(|| broken(name, "the property identifiers are past the property set"))?;
    Ok((set, count))
}

/// The code page of the value of a `CodePage` property ([MS-OLEPS] 2.18.2).
pub(super) fn code_page(value: &[u8]) -> Option<u16> {
    (get_u16(value, 0) == Some(VT_I2))
        .then(|| get_u16(value, 4))
        .flatten()
}

/// The text of a `TypedPropertyValue` ([MS-OLEPS] 2.15): a `VT_LPSTR` in
/// `code_page` (2.5 `CodePageString`) or a `VT_LPWSTR` in UTF-16 (2.7
/// `UnicodeString`, user decision 4.30), without its null terminator and
/// trailing nulls; the nulls inside stay (user decision 4.30). `None` for
/// another type, a value past the property set or bytes the code page does
/// not decode.
fn string_value(value: &[u8], code_page: Option<u16>) -> Option<String> {
    let size = usize::try_from(get_u32(value, 4)?).ok()?;
    match get_u16(value, 0)? {
        VT_LPSTR => text(value.get(8..8_usize.checked_add(size)?)?, code_page),
        VT_LPWSTR => text(
            value.get(8..8_usize.checked_add(size.checked_mul(2)?)?)?,
            Some(CP_WINUNICODE),
        ),
        _ => None,
    }
}

/// The text of `bytes` in `code_page`, without its null terminator and
/// trailing nulls; `None` if the code page does not decode them.
pub(super) fn text(bytes: &[u8], code_page: Option<u16>) -> Option<String> {
    let text = match code_page? {
        CP_WINUNICODE => utf16(bytes)?,
        CP_UTF8 => String::from_utf8(bytes.to_vec()).ok()?,
        other => legacy_encoding(other)?
            .decode_without_bom_handling_and_without_replacement(bytes)?
            .into_owned(),
    };
    Some(text.trim_end_matches('\0').to_owned())
}

/// The encoding of a code page of [MS-UCODEREF] 2.2.1 that `encoding_rs`
/// knows (spec §5.6); `None` for any other, whose strings are then `None`.
pub(super) fn legacy_encoding(code_page: u16) -> Option<&'static Encoding> {
    Some(match code_page {
        874 => encoding_rs::WINDOWS_874,
        932 => encoding_rs::SHIFT_JIS,
        936 => encoding_rs::GBK,
        949 => encoding_rs::EUC_KR,
        950 => encoding_rs::BIG5,
        1250 => encoding_rs::WINDOWS_1250,
        1251 => encoding_rs::WINDOWS_1251,
        1252 => encoding_rs::WINDOWS_1252,
        1253 => encoding_rs::WINDOWS_1253,
        1254 => encoding_rs::WINDOWS_1254,
        1255 => encoding_rs::WINDOWS_1255,
        1256 => encoding_rs::WINDOWS_1256,
        1257 => encoding_rs::WINDOWS_1257,
        1258 => encoding_rs::WINDOWS_1258,
        10_000 => encoding_rs::MACINTOSH,
        _ => return None,
    })
}

/// UTF-16 little endian; a lone surrogate becomes U+FFFD, as in the
/// strings of BIFF8 (spec §9.2). `None` for an odd number of bytes.
fn utf16(bytes: &[u8]) -> Option<String> {
    let (pairs, []) = bytes.as_chunks::<2>() else {
        return None;
    };
    let units: Vec<u16> = pairs.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
    Some(String::from_utf16_lossy(&units))
}

/// The time of a `VT_FILETIME` ([MS-OLEPS] 2.8), to the second (spec §5.6).
fn filetime(value: &[u8]) -> Option<crate::Timestamp> {
    if get_u16(value, 0)? != VT_FILETIME {
        return None;
    }
    let low = get_u32(value, 4)?;
    let high = get_u32(value, 8)?;
    let intervals = u64::from(high) << 32 | u64::from(low);
    let seconds = i64::try_from(intervals / 10_000_000).ok()? - FILETIME_UNIX_EPOCH;
    Some(crate::Timestamp::from_unix_seconds(seconds))
}

/// The bytes of the `PropertySetStream` before `PropertySet 0`.
const HEADER_LEN: usize = 48;

/// {F29F85E0-4FF9-1068-AB91-08002B27B3D9} in its packet form
/// ([MS-OLEPS] 2.12, 2.25.1).
pub(super) const FMTID_SUMMARY_INFORMATION: [u8; 16] = [
    0xE0, 0x85, 0x9F, 0xF2, 0xF9, 0x4F, 0x68, 0x10, 0xAB, 0x91, 0x08, 0x00, 0x2B, 0x27, 0xB3, 0xD9,
];

/// {D5CDD502-2E9C-101B-9397-08002B2CF9AE} in its packet form ([MS-OLEPS]
/// 2.23).
pub(super) const FMTID_DOC_SUMMARY_INFORMATION: [u8; 16] = [
    0x02, 0xD5, 0xCD, 0xD5, 0x9C, 0x2E, 0x1B, 0x10, 0x93, 0x97, 0x08, 0x00, 0x2B, 0x2C, 0xF9, 0xAE,
];

/// {D5CDD505-2E9C-101B-9397-08002B2CF9AE} in its packet form ([MS-OLEPS]
/// 2.23).
pub(super) const FMTID_USER_DEFINED_PROPERTIES: [u8; 16] = [
    0x05, 0xD5, 0xCD, 0xD5, 0x9C, 0x2E, 0x1B, 0x10, 0x93, 0x97, 0x08, 0x00, 0x2B, 0x2C, 0xF9, 0xAE,
];

// [MS-OLEPS] 2.1 PropertyIdentifier and 2.25.1 SummaryInformation.
pub(super) const DICTIONARY: u32 = 0x0000_0000;
pub(super) const CODEPAGE: u32 = 0x0000_0001;
pub(super) const PIDSI_TITLE: u32 = 0x0000_0002;
pub(super) const PIDSI_SUBJECT: u32 = 0x0000_0003;
pub(super) const PIDSI_AUTHOR: u32 = 0x0000_0004;
pub(super) const PIDSI_KEYWORDS: u32 = 0x0000_0005;
pub(super) const PIDSI_COMMENTS: u32 = 0x0000_0006;
pub(super) const PIDSI_LASTAUTHOR: u32 = 0x0000_0008;
pub(super) const PIDSI_CREATE_DTM: u32 = 0x0000_000C;
pub(super) const PIDSI_LASTSAVE_DTM: u32 = 0x0000_000D;

// [MS-OSHARED] 2.3.3.2.2.1, the names of the specification.
pub(super) const GKPIDDSI_CATEGORY: u32 = 0x0000_0002;
pub(super) const GKPIDDSI_MANAGER: u32 = 0x0000_000E;
pub(super) const GKPIDDSI_COMPANY: u32 = 0x0000_000F;
pub(super) const GKPIDDSI_CONTENTSTATUS: u32 = 0x0000_001B;

// [MS-OLEPS] 2.2 PropertyType.
const VT_I2: u16 = 0x0002;
pub(super) const VT_I4: u16 = 0x0003;
const VT_R8: u16 = 0x0005;
const VT_BOOL: u16 = 0x000B;
pub(super) const VT_LPSTR: u16 = 0x001E;
pub(super) const VT_LPWSTR: u16 = 0x001F;
const VT_FILETIME: u16 = 0x0040;

/// UTF-8 ([MS-UCODEREF] 2.2.1), so that every string fits whole.
pub(super) const CP_UTF8: u16 = 65001;
/// UTF-16 ([MS-OLEPS] 2.18.2 `CP_WINUNICODE`), also the code page of the
/// xls strings (spec §9.2).
pub(super) const CP_WINUNICODE: u16 = 1200;

/// Seconds from 1601-01-01 to 1970-01-01 ([MS-DTYP] 2.3.3 `FILETIME`).
const FILETIME_UNIX_EPOCH: i64 = 11_644_473_600;

/// [MS-OLEPS] 2.15 `TypedPropertyValue` of type `VT_I2`: the value, padded to 4.
pub(super) fn code_page_value() -> Vec<u8> {
    let mut value = typed(VT_I2);
    value.extend(CP_UTF8.to_le_bytes());
    value.extend([0, 0]);
    value
}

/// The `CodePageString` value of `text` in UTF-8.
fn lpstr_value(text: &str) -> Result<Vec<u8>> {
    lpstr_in(text, CP_UTF8)
}

/// The `CodePageString` value of `text` in `code_page`, which holds it.
pub(super) fn lpstr_in(text: &str, code_page: u16) -> Result<Vec<u8>> {
    lpstr_of(&encoded(text, code_page))
}

/// The bytes of `text` with its null terminator in `code_page`, which holds
/// it: UTF-8, UTF-16 or a code page of [`legacy_encoding`].
pub(super) fn encoded(text: &str, code_page: u16) -> Vec<u8> {
    if code_page == CP_WINUNICODE {
        let units = text.encode_utf16().chain([0]);
        return units.flat_map(u16::to_le_bytes).collect();
    }
    // ASCII text is the same in every code page.
    let encoding = legacy_encoding(code_page);
    let mut bytes = encoding.map_or_else(
        || text.as_bytes().to_vec(),
        |encoding| encoding.encode(text).0.into_owned(),
    );
    bytes.push(0);
    bytes
}

/// [MS-OLEPS] 2.5 `CodePageString`: Size with the null terminator, the
/// characters, the null, zero padding to a multiple of 4. `bytes` are the
/// characters and the null.
pub(super) fn lpstr_of(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut value = typed(VT_LPSTR);
    put_u32(&mut value, bytes.len())?;
    value.extend(bytes);
    value.resize(value.len().div_ceil(4) * 4, 0);
    Ok(value)
}

/// [MS-OLEPS] 2.8 `FILETIME`: 100 ns intervals since 1601-01-01T00:00:00Z.
/// A validated [`Timestamp`](crate::Timestamp) is never before 1601.
pub(super) fn filetime_value(timestamp: crate::Timestamp) -> Vec<u8> {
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
pub(super) fn put_u32(buf: &mut Vec<u8>, value: usize) -> Result<()> {
    buf.extend(fit::<u32, _>(value, "a size of SummaryInformation")?.to_le_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Timestamp;
    use crate::le::{u16_at, u32_at};

    /// A property read back: its identifier, type and value bytes.
    #[derive(Debug, PartialEq)]
    struct Property {
        id: u32,
        kind: u16,
        value: Vec<u8>,
    }

    /// Reads the stream back, checking the structure of [MS-OLEPS] 2.20 and
    /// 2.21 on the way.
    fn read_back(stream: &[u8]) -> Vec<Property> {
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

    // Spec §9.2: `\x05SummaryInformation` only if there are properties.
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
            read_back(&stream),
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

    // Spec §5.6, [MS-OLEPS] 2.18.2 CodePage 65001, 2.5 CodePageString.
    #[test]
    fn strings_are_utf8() {
        let properties = DocumentProperties {
            description: Some("è € 日本語 😀\r\nfine".into()),
            ..DocumentProperties::default()
        };
        let stream = encode(&properties).unwrap().unwrap();
        assert_eq!(
            read_back(&stream),
            [code_page(), lpstr(6, "è € 日本語 😀\r\nfine")]
        );
    }

    // [MS-OLEPS] 2.5 CodePageString: the empty string is its null terminator.
    #[test]
    fn empty_string_is_written() {
        let properties = DocumentProperties {
            keywords: Some(String::new()),
            ..DocumentProperties::default()
        };
        let stream = encode(&properties).unwrap().unwrap();
        assert_eq!(read_back(&stream), [code_page(), lpstr(5, "")]);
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
            read_back(&stream),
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

    /// A Dictionary ([MS-OLEPS] 2.17) of `entries`: the identifier, the
    /// length written and the bytes of the name.
    fn dictionary(entries: &[(u32, u32, &[u8])]) -> (u32, Vec<u8>) {
        let mut bytes = u32::try_from(entries.len()).unwrap().to_le_bytes().to_vec();
        for (id, len, name) in entries {
            bytes.extend(id.to_le_bytes());
            bytes.extend(len.to_le_bytes());
            bytes.extend(*name);
        }
        bytes.resize(bytes.len().next_multiple_of(4), 0);
        (0, bytes)
    }

    fn value(kind: u16, data: &[u8]) -> Vec<u8> {
        let mut value = typed(kind);
        value.extend(data);
        value.resize(value.len().next_multiple_of(4), 0);
        value
    }

    fn custom_of(values: Vec<(u32, Vec<u8>)>) -> Result<Vec<(String, PropertyValue)>> {
        let stream = stream(&[
            (FMTID_DOC_SUMMARY_INFORMATION, vec![]),
            (FMTID_USER_DEFINED_PROPERTIES, values),
        ])?;
        decode_custom(&stream, &mut MemoryBudget::new(1 << 20)?)
    }

    fn string(name: &str, text: &str) -> (String, PropertyValue) {
        (name.into(), PropertyValue::String(text.into()))
    }

    // Spec §5.6, [MS-OLEPS] 2.16, 2.18.2: in UTF-16 the length of a name is
    // in characters and the name is padded; in a code page neither.
    #[test]
    fn custom_names_are_read_in_utf16_and_in_a_code_page() {
        let code_page = |page: u16| (1, value(VT_I2, &page.to_le_bytes()));
        let wide = [
            dictionary(&[
                (2, 2, b"\xE8\0\0\0"),
                (3, 3, b"a\0b\0\0\0\0\0"),
                (4, 2, b"c\0\0\0"),
            ]),
            code_page(1200),
            (2, value(VT_LPSTR, b"\x04\0\0\0x\0\0\0")),
            (3, value(VT_LPWSTR, b"\x02\0\0\0y\0\0\0")),
            (4, value(VT_I4, &(-5_i32).to_le_bytes())),
        ];
        assert_eq!(
            custom_of(wide.to_vec()).unwrap(),
            [
                string("è", "x"),
                string("ab", "y"),
                ("c".into(), PropertyValue::Number(-5.0))
            ]
        );
        let narrow = [
            dictionary(&[(2, 2, b"\xE8\0"), (3, 3, b"ab\0")]),
            code_page(1252),
            (2, value(VT_LPSTR, b"\x02\0\0\0\x80\0")),
            (3, value(VT_BOOL, &[1, 0])),
        ];
        assert_eq!(
            custom_of(narrow.to_vec()).unwrap(),
            [string("è", "€"), ("ab".into(), PropertyValue::Bool(true))]
        );
        // Without a code page no name can be read.
        assert_eq!(custom_of(narrow[..1].to_vec()).unwrap(), []);
    }

    // Spec §5.6: a property without a name (a link), of another type, whose
    // value is not there or whose name was already used is not there; the
    // Dictionary is read up to an entry past the set.
    #[test]
    fn custom_properties_that_cannot_be_read_are_not_there() {
        let text = |text: &[u8]| value(VT_LPSTR, &[&2_u32.to_le_bytes(), text].concat());
        let mut values = vec![
            dictionary(&[
                (2, 2, b"a\0"),
                (3, 2, b"b\0"),
                (4, 2, b"c\0"),
                (9, 2, b"d\0"),
                (5, 2, b"A\0"),
                (6, 1, b"\0"),
                (7, 2, b"e\0"),
                (8, 0xFFFF_FFFF, b"f\0"),
            ]),
            (1, code_page_value()),
            (2, text(b"1\0")),
            (0x0100_0002, text(b"L\0")),
            (3, value(0x0041, &[0; 4])),
            (4, value(VT_R8, &f64::NAN.to_le_bytes())),
            (5, text(b"5\0")),
            (6, text(b"6\0")),
            (7, text(b"7\0")),
            (7, text(b"8\0")),
            (8, text(b"9\0")),
        ];
        assert_eq!(
            custom_of(values.clone()).unwrap(),
            [string("a", "1"), string("e", "7")]
        );
        values.remove(0);
        assert_eq!(custom_of(values).unwrap(), [], "no Dictionary");
    }

    // Spec §5.6, §8.2: a header that cannot be read is Corrupt, and of the
    // two property sets a broken or missing one leaves the other.
    #[test]
    fn a_broken_property_set_leaves_the_other() {
        let company = DocumentProperties {
            company: Some("C".into()),
            ..DocumentProperties::default()
        };
        let custom = DocumentProperties {
            custom: vec![string("a", "b")],
            ..DocumentProperties::default()
        };
        let both = DocumentProperties {
            custom: custom.custom.clone(),
            ..company.clone()
        };
        let good = encode_document(&both).unwrap().unwrap();
        let mut budget = MemoryBudget::new(1 << 20).unwrap();
        assert_eq!(decode_document(&good, &mut budget).unwrap(), both);
        let mut wrong_order = good.clone();
        wrong_order[0] = 0xFF;
        for stream in [&good[..40], &wrong_order] {
            let error = decode_document(stream, &mut budget).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
        }
        // Each set: where its offset is, and what is left without it.
        for (at, left) in [(44, &custom), (64, &company)] {
            let set = usize::try_from(u32_at(&good, at)).unwrap();
            let mut set_past = good.clone();
            set_past[at + 1] = 0xF0;
            let mut pairs_past = good.clone();
            pairs_past[set + 4] = 0xF0;
            let mut missing = good.clone();
            missing[at - 1] ^= 1;
            for stream in [set_past, pairs_past, missing] {
                assert_eq!(decode_document(&stream, &mut budget).unwrap(), *left);
            }
        }
        // `NoGutsRecords.xls` of the corpus says 4 bytes too many.
        let set = usize::try_from(u32_at(&good, 64)).unwrap();
        let mut size_past = good.clone();
        size_past[set] += 4;
        assert_eq!(decode_document(&size_past, &mut budget).unwrap(), both);
        let mut one_set = good.clone();
        one_set[24] = 1;
        assert_eq!(decode_document(&one_set, &mut budget).unwrap(), company);
        assert_eq!(budget.used(), 0);
    }

    // Spec §10: many names of the same long text do not fill the memory,
    // nor the time when the text is all nulls.
    #[test]
    fn many_names_of_one_text_stay_in_the_memory_budget() {
        for fill in [b'x', 0] {
            let count = 5_000_u32;
            let names: Vec<String> = (0..count).map(|at| format!("{at:05}\0")).collect();
            let entries: Vec<(u32, u32, &[u8])> = (2..)
                .zip(&names)
                .map(|(id, name)| (id, 6, name.as_bytes()))
                .collect();
            let mut text = 100_000_u32.to_le_bytes().to_vec();
            text.resize(100_004, fill);
            let mut values = vec![dictionary(&entries), (1, code_page_value())];
            values.extend((3..count + 2).map(|id| (id, vec![])));
            // Every value is empty and so at the offset of the last one.
            values.push((2, value(VT_LPSTR, &text)));
            let error = custom_of(values).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
            assert_eq!(error.location().part(), Some(DOCUMENT_STREAM_NAME));
        }
    }

    // [MS-OLEPS] 2.23: the stream inside a container under its name, read
    // back by the `cfb` crate.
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
                out.write_all(&stream).map_err(|e| Error::io("write", e))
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
        assert_eq!(read_back(&read), [code_page(), lpstr(2, "Report")]);
    }
}
