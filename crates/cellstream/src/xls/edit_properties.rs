//! Editing of the Document Properties of an xls (spec §5.6, §9.6): in the two
//! property set streams of [MS-OLEPS] the values of the properties given or
//! taken away go, the new ones are added, and every other value stays byte for
//! byte.

use super::summary_information::{
    CODEPAGE, CP_UTF8, CP_WINUNICODE, DICTIONARY, DOCUMENT_STREAM_NAME,
    FMTID_DOC_SUMMARY_INFORMATION, FMTID_SUMMARY_INFORMATION, FMTID_USER_DEFINED_PROPERTIES,
    GKPIDDSI_CATEGORY, GKPIDDSI_COMPANY, GKPIDDSI_CONTENTSTATUS, GKPIDDSI_MANAGER, PIDSI_AUTHOR,
    PIDSI_COMMENTS, PIDSI_CREATE_DTM, PIDSI_KEYWORDS, PIDSI_LASTAUTHOR, PIDSI_LASTSAVE_DTM,
    PIDSI_SUBJECT, PIDSI_TITLE, STREAM_NAME, VT_I4, VT_LPSTR, VT_LPWSTR, Values, broken,
    check_header, code_page, code_page_value, dictionary_entry, encoded, filetime_value,
    legacy_encoding, lpstr_in, lpstr_of, property_set, property_value, put_u32, read_property_set,
    text,
};
use crate::le::{get_u16, get_u32};
use crate::memory::{Charge, MemoryBudget};
use crate::properties::{Field, FieldSlot};
use crate::sheet_name::caseless_key;
use crate::xlsx::edit_properties::PropertyEdit;
use crate::{DocumentProperties, Error, ErrorKind, PropertyValue, Result};

/// The properties of `SummaryInformation`, with their identifiers.
const SUMMARY: [(u32, Field); 8] = [
    (PIDSI_TITLE, Field::Title),
    (PIDSI_SUBJECT, Field::Subject),
    (PIDSI_AUTHOR, Field::Author),
    (PIDSI_KEYWORDS, Field::Keywords),
    (PIDSI_COMMENTS, Field::Description),
    (PIDSI_LASTAUTHOR, Field::LastModifiedBy),
    (PIDSI_CREATE_DTM, Field::Created),
    (PIDSI_LASTSAVE_DTM, Field::Modified),
];

/// Those of the Document Summary Information Property Set.
const OFFICE: [(u32, Field); 4] = [
    (GKPIDDSI_CATEGORY, Field::Category),
    (GKPIDDSI_MANAGER, Field::Manager),
    (GKPIDDSI_COMPANY, Field::Company),
    (GKPIDDSI_CONTENTSTATUS, Field::Status),
];

/// The bit of the identifier of the entry that links a property to the content
/// of the document ([MS-OSHARED] 2.3.3.2.3.3).
const LINK: u32 = 0x0100_0000;
/// The largest identifier of a custom property ([MS-OSHARED] 2.3.3.2.3).
const MAX_ID: u32 = 0x00FF_FFFF;

/// The types of [MS-OLEPS] 2.15 that hold bytes or more texts.
const VT_BLOB: u16 = 0x0041;
const VT_VECTOR_LPSTR: u16 = 0x101E;
const VT_VECTOR_VARIANT: u16 = 0x100C;

/// The properties that go from a stream: those of `fields` that are given, or
/// all of them.
fn drop_fields(values: &mut Values, fields: &[(u32, Field)], edit: &PropertyEdit) {
    values.retain(|&(id, _)| {
        let field = fields.iter().find(|(known, _)| *known == id);
        !field.is_some_and(|&(_, field)| edit.clear || field.is_set(&edit.set))
    });
}

/// The stream that changes, `None` if `edit` leaves it as it is: `old` is that
/// of the file, if it has one. `name` is [`STREAM_NAME`] or
/// [`DOCUMENT_STREAM_NAME`].
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a stream of the file that cannot be read,
/// [`ErrorKind::EditRefused`] for a text of it that cannot move to another
/// code page, [`ErrorKind::MemoryBudgetExceeded`] if it does not fit.
pub(super) fn changed(
    name: &str,
    old: Option<&[u8]>,
    edit: &PropertyEdit,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Option<Vec<u8>>> {
    let mut given = edit.set.clone();
    let document = name == DOCUMENT_STREAM_NAME;
    let fields: &[(u32, Field)] = if document { &OFFICE } else { &SUMMARY };
    let custom = document && !given.custom.is_empty();
    let adds = custom || fields.iter().any(|&(_, field)| field.is_set(&given));
    if !(adds || edit.clear && old.is_some()) {
        return Ok(None);
    }
    let mut stream = match old {
        Some(old) => Stream::read(old, name, charge, budget)?,
        None => Stream::new(),
    };
    let first = if document {
        FMTID_DOC_SUMMARY_INFORMATION
    } else {
        FMTID_SUMMARY_INFORMATION
    };
    // The first set is always there, also for custom properties alone.
    let at = stream.set_at(&first, adds, 0);
    if let Some(set) = at.and_then(|at| stream.sets.get_mut(at)) {
        set.edit(fields, edit, &mut given, name)?;
    }
    if document && (custom || edit.clear) {
        let at = stream.set_at(&FMTID_USER_DEFINED_PROPERTIES, custom, 1);
        if let Some(at) = at
            && let Some(set) = stream.sets.get_mut(at)
            && !set.edit_custom(edit, name, charge, budget)?
        {
            stream.sets.remove(at);
        }
    }
    let bytes = stream.write()?;
    charge.add(budget, bytes.len())?;
    Ok(Some(bytes))
}

/// The two names that [`changed`] takes.
pub(super) const STREAMS: [&str; 2] = [STREAM_NAME, DOCUMENT_STREAM_NAME];

/// A `PropertySetStream` ([MS-OLEPS] 2.21) taken apart.
struct Stream {
    /// Byte order, version, system identifier and CLSID.
    header: [u8; 24],
    sets: Vec<Set>,
}

/// A `PropertySet` ([MS-OLEPS] 2.20): its values as they are, each with its
/// identifier, also the Dictionary and the code page.
struct Set {
    fmtid: [u8; 16],
    values: Values,
}

impl Stream {
    fn new() -> Self {
        let mut header = [0; 24];
        header[..2].copy_from_slice(&0xFFFE_u16.to_le_bytes());
        Self {
            header,
            sets: Vec::new(),
        }
    }

    fn read(
        stream: &[u8],
        name: &str,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        check_header(stream, name)?;
        let header = stream.first_chunk().copied().unwrap_or([0; 24]);
        let count = get_u32(stream, 24).unwrap_or(0) as usize;
        let summary = name == STREAM_NAME;
        if summary && (count == 0 || stream.get(28..44) != Some(&FMTID_SUMMARY_INFORMATION)) {
            return Err(broken(
                name,
                "the first property set is not SummaryInformation",
            ));
        }
        let mut sets = Vec::new();
        for set in 0..count {
            let at = 28_usize.saturating_add(set.saturating_mul(20));
            let fmtid = stream.get(at..).and_then(<[u8]>::first_chunk);
            let Some(&fmtid) = fmtid else {
                return Err(broken(name, "a property set is past the stream"));
            };
            let (bytes, count) = read_property_set(stream, get_u32(stream, at + 16), name)?;
            // The values, which do not overlap, and their index.
            charge.add(budget, bytes.len().saturating_add(count.saturating_mul(48)))?;
            let values = values(bytes, count, name)?;
            sets.push(Set { fmtid, values });
        }
        Ok(Self { header, sets })
    }

    /// The index of the set `fmtid`; with `make`, one is made at `place` if
    /// there is none.
    fn set_at(&mut self, fmtid: &[u8; 16], make: bool, place: usize) -> Option<usize> {
        if let Some(at) = self.sets.iter().position(|set| set.fmtid == *fmtid) {
            return Some(at);
        }
        if !make {
            return None;
        }
        let at = place.min(self.sets.len());
        let set = Set {
            fmtid: *fmtid,
            values: vec![(CODEPAGE, code_page_value())],
        };
        self.sets.insert(at, set);
        Some(at)
    }

    fn write(&self) -> Result<Vec<u8>> {
        let mut stream = self.header.to_vec();
        put_u32(&mut stream, self.sets.len())?;
        let mut offset = 28 + 20 * self.sets.len();
        let mut bodies = Vec::with_capacity(self.sets.len());
        for set in &self.sets {
            stream.extend(set.fmtid);
            put_u32(&mut stream, offset)?;
            let body = property_set(&set.values)?;
            offset += body.len();
            bodies.push(body);
        }
        stream.extend(bodies.into_iter().flatten());
        Ok(stream)
    }
}

/// The values of the property set `set` of the stream `name`, which has
/// `count` properties: each ends where the next one starts, and is padded to a
/// multiple of 4 bytes. One that starts past the set has nothing to keep, and
/// goes: the Reader reads nothing of it either.
fn values(set: &[u8], count: usize, name: &str) -> Result<Values> {
    let past = || broken(name, "a property value cannot be told from another");
    let pairs: Vec<(u32, usize)> = (0..count)
        .filter_map(|pair| {
            let at = 8 + 8 * pair;
            let offset = get_u32(set, at + 4)? as usize;
            let id = get_u32(set, at)?;
            (offset < set.len()).then_some((id, offset))
        })
        .collect();
    let mut offsets: Vec<usize> = pairs.iter().map(|&(_, offset)| offset).collect();
    offsets.sort_unstable();
    // Distinct, the values do not overlap. A count of one pair too many, which
    // some generators write, puts the first value inside the pairs.
    if offsets.windows(2).any(|two| two.first() == two.last()) {
        return Err(past());
    }
    pairs
        .into_iter()
        .map(|(id, offset)| {
            let next = offsets.partition_point(|&other| other <= offset);
            let end = offsets.get(next).copied().unwrap_or(set.len());
            let mut value = set
                .get(offset..end.min(set.len()))
                .ok_or_else(past)?
                .to_vec();
            value.resize(value.len().div_ceil(4) * 4, 0);
            Ok((id, value))
        })
        .collect()
}

impl Set {
    fn value(&self, id: u32) -> Option<&[u8]> {
        let found = self.values.iter().find(|(known, _)| *known == id);
        found.map(|(_, value)| value.as_slice())
    }

    fn code_page(&self) -> Option<u16> {
        self.value(CODEPAGE).and_then(code_page)
    }

    /// The code page for `texts`: that of the set if it holds them all, or
    /// else UTF-8, to which every text of the set then moves.
    fn code_page_for<'a>(
        &mut self,
        mut texts: impl Iterator<Item = &'a str>,
        names: &mut [(u32, Vec<u8>)],
        stream: &str,
    ) -> Result<u16> {
        let old = self.code_page();
        let holds = |text: &str| match old {
            Some(CP_UTF8 | CP_WINUNICODE) => true,
            old => old
                .and_then(legacy_encoding)
                .is_some_and(|encoding| !encoding.encode(text).2),
        };
        if texts.all(holds) {
            return Ok(old.unwrap_or(CP_UTF8));
        }
        let refused = || {
            let why = "a text of the Document Properties that stays cannot be read, \
                       and the new ones need another code page";
            Error::new(ErrorKind::EditRefused, why).at_part(stream)
        };
        for (id, value) in &mut self.values {
            if *id != CODEPAGE && *id != DICTIONARY {
                *value = in_utf8(value, old).ok_or_else(refused)?;
            }
        }
        for (_, name) in names {
            *name = recoded(name, old).ok_or_else(refused)?;
        }
        self.values.retain(|&(id, _)| id != CODEPAGE);
        self.values.insert(0, (CODEPAGE, code_page_value()));
        Ok(CP_UTF8)
    }

    /// Changes the properties of `fields` as `edit` says, the new ones taken
    /// from `given`.
    fn edit(
        &mut self,
        fields: &[(u32, Field)],
        edit: &PropertyEdit,
        given: &mut DocumentProperties,
        stream: &str,
    ) -> Result<()> {
        drop_fields(&mut self.values, fields, edit);
        let mut texts = Vec::new();
        let mut dates = Vec::new();
        for &(id, field) in fields {
            match field.slot(given) {
                FieldSlot::Text(text) => texts.extend(text.take().map(|text| (id, text))),
                FieldSlot::Date(date) => dates.extend(date.take().map(|date| (id, date))),
            }
        }
        if !texts.is_empty() {
            let new = texts.iter().map(|(_, text)| text.as_str());
            let page = self.code_page_for(new, &mut [], stream)?;
            for (id, text) in texts {
                self.values.push((id, lpstr_in(&text, page)?));
            }
        }
        for (id, date) in dates {
            self.values.push((id, filetime_value(date)));
        }
        Ok(())
    }

    /// Changes the custom properties, in the User Defined one, as `edit` says;
    /// `false` if no property is left.
    fn edit_custom(
        &mut self,
        edit: &PropertyEdit,
        stream: &str,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let mut names = self.names(stream, charge, budget)?;
        let page = self.code_page();
        let keys: Vec<Option<String>> = names
            .iter()
            .map(|(_, name)| text(name, page).map(|name| caseless_key(&name)))
            .collect();
        // For each given one the first of the file with its name, whose
        // identifier it takes.
        let given = &edit.set.custom;
        let mut places: Vec<Option<u32>> = vec![None; given.len()];
        let mut gone: Vec<u32> = Vec::new();
        for (&(id, _), key) in names.iter().zip(&keys) {
            let found = key.as_ref().and_then(|key| {
                given
                    .iter()
                    .position(|(name, _)| caseless_key(name) == *key)
            });
            let place = found.and_then(|found| places.get_mut(found));
            // A blob is content of the document, such as its hyperlinks, which
            // cellstream does not read: it goes only if its name is given.
            let blob = self.value(id).and_then(|v| get_u16(v, 0)) == Some(VT_BLOB);
            match place {
                Some(place @ None) => *place = Some(id),
                Some(Some(_)) => gone.push(id),
                None if edit.clear && !blob => gone.push(id),
                None => {}
            }
        }
        if edit.clear {
            // Those given take new identifiers, after those that stay.
            gone.extend(places.iter_mut().filter_map(Option::take));
        }
        names.retain(|(id, _)| !gone.contains(id));
        let taken: Vec<u32> = places.iter().flatten().copied().collect();
        self.values.retain(|&(id, _)| {
            let property = id & !LINK;
            let replaced = taken.contains(&property);
            !(replaced || gone.contains(&property))
        });
        if !given.is_empty() {
            let new = given.iter().flat_map(|(name, value)| {
                let text = match value {
                    PropertyValue::String(text) => Some(text.as_str()),
                    _ => None,
                };
                [Some(name.as_str()), text].into_iter().flatten()
            });
            let page = self.code_page_for(new, &mut names, stream)?;
            let used = self.values.iter().map(|&(id, _)| id);
            let used = used.chain(names.iter().map(|&(id, _)| id));
            let used = used.filter(|&id| id < 0x8000_0000).map(|id| id & MAX_ID);
            let mut next = used.max().unwrap_or(1).max(1);
            for ((name, value), place) in given.iter().zip(places) {
                let id = if let Some(id) = place {
                    id
                } else {
                    next = next.saturating_add(1);
                    next
                };
                let name = encoded(name, page);
                match names.iter_mut().find(|(known, _)| *known == id) {
                    Some((_, old)) => *old = name,
                    None => names.push((id, name)),
                }
                self.values.push((id, property_value(value, page)?));
            }
        }
        self.values.retain(|&(id, _)| id != DICTIONARY);
        let kept = !names.is_empty();
        let dictionary = dictionary(&names, self.code_page())?;
        self.values.insert(0, (DICTIONARY, dictionary));
        Ok(kept)
    }

    /// The names of the Dictionary ([MS-OLEPS] 2.17), each with its identifier
    /// and its bytes as they are.
    fn names(
        &self,
        stream: &str,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Vec<(u32, Vec<u8>)>> {
        let Some(dictionary) = self.value(DICTIONARY) else {
            return Ok(Vec::new());
        };
        // No more than the set, which is counted, and an index for each.
        charge.add(budget, dictionary.len().saturating_mul(8))?;
        let page = self.code_page();
        let mut names = Vec::new();
        let mut at = 4;
        for _ in 0..get_u32(dictionary, 0).unwrap_or(0) {
            let Some((id, name, len)) = dictionary_entry(dictionary, at, page) else {
                return Err(broken(stream, "the Dictionary is past its property set"));
            };
            at += 8 + len;
            names.push((id, name.to_vec()));
        }
        Ok(names)
    }
}

/// The Dictionary with `names`, in the code page `page`.
fn dictionary(names: &[(u32, Vec<u8>)], page: Option<u16>) -> Result<Vec<u8>> {
    let unicode = page == Some(CP_WINUNICODE);
    let mut dictionary = Vec::new();
    put_u32(&mut dictionary, names.len())?;
    for (id, name) in names {
        dictionary.extend(id.to_le_bytes());
        put_u32(&mut dictionary, name.len() / if unicode { 2 } else { 1 })?;
        dictionary.extend(name);
        if unicode {
            dictionary.resize(dictionary.len().div_ceil(4) * 4, 0);
        }
    }
    dictionary.resize(dictionary.len().div_ceil(4) * 4, 0);
    Ok(dictionary)
}

/// The bytes of a text of the code page `old` in UTF-8, `None` if they cannot
/// be read.
fn recoded(bytes: &[u8], old: Option<u16>) -> Option<Vec<u8>> {
    // ASCII is the same in every code page but UTF-16, which holds every text.
    if bytes.is_ascii() {
        return Some(bytes.to_vec());
    }
    let encoding = legacy_encoding(old?)?;
    let text = encoding.decode_without_bom_handling_and_without_replacement(bytes)?;
    Some(text.into_owned().into_bytes())
}

/// The value `value` with its texts, of the code page `old`, in UTF-8, or as
/// it is without any; `None` if one cannot be read. The vectors are those of
/// [MS-OSHARED] 2.3.3.1.10 and 2.3.3.1.15, whose strings are not padded.
fn in_utf8(value: &[u8], old: Option<u16>) -> Option<Vec<u8>> {
    let kind = get_u16(value, 0)?;
    if !matches!(kind, VT_LPSTR | VT_VECTOR_LPSTR | VT_VECTOR_VARIANT) {
        return Some(value.to_vec());
    }
    // The bytes of the text whose length is at `at`, `width` for each unit.
    let sized = |at: usize, width: usize| {
        let len = (get_u32(value, at)? as usize).checked_mul(width)?;
        value.get(at + 4..(at + 4).checked_add(len)?)
    };
    let push = |new: &mut Vec<u8>, bytes: &[u8]| {
        put_u32(new, bytes.len()).ok()?;
        new.extend(bytes);
        Some(())
    };
    if kind == VT_LPSTR {
        return lpstr_of(&recoded(sized(4, 1)?, old)?).ok();
    }
    let mut new = value.get(..8)?.to_vec();
    let mut at = 8;
    for _ in 0..get_u32(value, 4)? {
        let element = if kind == VT_VECTOR_LPSTR {
            VT_LPSTR
        } else {
            let element = get_u16(value, at)?;
            new.extend(value.get(at..at + 4)?);
            at += 4;
            element
        };
        match element {
            VT_LPSTR => {
                let bytes = sized(at, 1)?;
                push(&mut new, &recoded(bytes, old)?)?;
                at += 4 + bytes.len();
            }
            VT_LPWSTR => {
                let bytes = sized(at, 2)?;
                new.extend(value.get(at..at + 4 + bytes.len())?);
                at += 4 + bytes.len();
            }
            VT_I4 => {
                new.extend(value.get(at..at + 4)?);
                at += 4;
            }
            _ => return None,
        }
    }
    new.resize(new.len().div_ceil(4) * 4, 0);
    Some(new)
}
