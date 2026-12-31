//! Editing of the Document Properties of an xls (spec §5.6, §9.6): in the two
//! property set streams of [MS-OLEPS] the values of the properties given or
//! taken away go, the new ones are added, and every other value stays byte for
//! byte.

use std::collections::HashSet;
use std::ops::Range;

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
use crate::formula::{rename_place, split_place};
use crate::le::{get_u16, get_u32};
use crate::memory::{Charge, MemoryBudget};
use crate::properties::{Field, FieldSlot};
use crate::sheet_name::{Now, Renames, caseless_key};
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

/// [MS-OSHARED] 2.3.3.2.1.1: the list of the parts of the document, and how
/// many titles each kind of them has, one kind after the other.
const PIDDSI_HEADINGPAIR: u32 = 0x0000_000C;
const PIDDSI_DOCPARTS: u32 = 0x0000_000D;
/// The vector of the titles in UTF-16.
const VT_VECTOR_LPWSTR: u16 = 0x101F;

/// The Sheets that an Editor renames, adds and removes, for their titles in the Document
/// Summary Information Property Set and for the list of the links.
pub(super) struct NewTitles<'a> {
    pub(super) renames: &'a Renames,
    /// The names of the worksheets of the file, after `renames`.
    pub(super) worksheets: Vec<&'a str>,
    pub(super) new: Vec<&'a str>,
    /// The numbers of the removed worksheets of the file.
    pub(super) gone: HashSet<usize>,
}

impl NewTitles<'_> {
    /// Whether each of `titles`, those of the file, is of a removed Sheet or of
    /// a defined name that goes.
    fn goes(&self, titles: &[Title]) -> Vec<bool> {
        let renames = self.renames;
        // Known only if a Sheet is removed.
        if renames.sheets.is_empty() {
            return vec![false; titles.len()];
        }
        let names = &renames.gone_names;
        let sheets = renames.sheets.iter().map(|(_, name)| caseless_key(name));
        let sheets: HashSet<String> = sheets.collect();
        // A Sheet comes before a defined name of the Workbook equal to it.
        let mut seen = HashSet::new();
        let is_gone = |sheet: &str| matches!(renames.now(sheet, 0), Some(Now::Gone(_)));
        let goes = titles.iter().map(|(_, title)| {
            let Some(title) = title else {
                return false;
            };
            let key = caseless_key(title);
            let is_sheet = renames.now(title, 0).is_some() || sheets.contains(&key);
            if is_sheet && seen.insert(key) {
                return is_gone(title);
            }
            match split_place(title) {
                Some((sheet, name)) => {
                    is_gone(&sheet) || names.has(name, renames.number(&sheet, 0))
                }
                None => names.has_global(title),
            }
        });
        goes.collect()
    }
}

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
    (edit, titles): (&PropertyEdit, &NewTitles<'_>),
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Option<Vec<u8>>> {
    let mut given = edit.set.clone();
    let document = name == DOCUMENT_STREAM_NAME;
    let fields: &[(u32, Field)] = if document { &OFFICE } else { &SUMMARY };
    let custom = document && !given.custom.is_empty();
    let adds = custom || fields.iter().any(|&(_, field)| field.is_set(&given));
    let changes = adds || edit.clear && old.is_some();
    // A stream that is not there gets no list of titles.
    let new = !(titles.new.is_empty() && titles.renames.is_empty());
    let lists = document && new && old.is_some();
    if !(changes || lists) {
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
    let mut listed = false;
    if lists {
        if let Some(set) = at.and_then(|at| stream.sets.get_mut(at)) {
            let of_file = set.titles().map(|(_, of_file)| of_file);
            let mut goes = titles.goes(&of_file.unwrap_or_default());
            listed = set.rename_titles(titles.renames, name, charge, budget)?;
            if let Some(at) = set.add_titles(titles, name, charge, budget)? {
                goes.splice(at..at, titles.new.iter().map(|_| false));
                listed = true;
            }
            listed |= set.remove_titles(&goes);
        }
        let at = stream.set_at(&FMTID_USER_DEFINED_PROPERTIES, false, 1);
        if let Some(set) = at.and_then(|at| stream.sets.get_mut(at)) {
            listed |= set.rename_links(titles.renames, charge, budget)?;
        }
    }
    // Without what the Sheets change the stream stays as it was.
    if !(changes || listed) {
        return Ok(None);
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

    /// Gives their new names to the Sheets among the titles of the parts, and
    /// to the defined names that they have for themselves (`Data!Print_Area`);
    /// `false` if none changes.
    fn rename_titles(
        &mut self,
        renames: &Renames,
        stream: &str,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let Some((_, titles)) = self.titles() else {
            return Ok(false);
        };
        // A Sheet comes before a defined name of the Workbook equal to it.
        let mut seen = HashSet::new();
        let new = titles.into_iter().map(|(_, title)| {
            let title = title?;
            let first = seen.insert(caseless_key(&title));
            if first && let Some(sheet) = renames.new_name(&title) {
                return Some(sheet.to_owned());
            }
            rename_place(&title, |name| renames.new_name(name))
        });
        let new: Vec<Option<String>> = new.collect();
        let texts = new.iter().flatten().map(String::as_str);
        if texts.clone().next().is_none() {
            return Ok(false);
        }
        // Moving the set to UTF-8 moves the list, which is read again.
        let page = self.code_page_for(texts, &mut [], stream)?;
        let Some((unicode, titles)) = self.titles() else {
            return Ok(false);
        };
        for (id, value) in &mut self.values {
            if *id != PIDDSI_DOCPARTS {
                continue;
            }
            let end = titles.last().map_or(8, |(at, _)| at.end.min(value.len()));
            value.truncate(end);
            for ((at, _), name) in titles.iter().zip(&new).rev() {
                if let Some(name) = name {
                    let title = title_bytes(name, unicode, page)?;
                    charge.add(budget, title.len())?;
                    value.splice(at.start..at.end.min(end), title);
                }
            }
            value.resize(value.len().div_ceil(4) * 4, 0);
        }
        Ok(true)
    }

    /// Gives their new names to the Sheets in the list of the links of the
    /// document, `_PID_HLINKS`, the only blob of its shape; `false` if none
    /// changes. One that cannot be read stays: the links are those of the
    /// Workbook, and this a copy of them.
    fn rename_links(
        &mut self,
        renames: &Renames,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let mut changed = false;
        for (_, value) in &mut self.values {
            if let Some(new) = renamed_links(value, renames) {
                charge.add(budget, new.len())?;
                *value = new;
                changed = true;
            }
        }
        Ok(changed)
    }

    /// Puts the new Sheets of `titles` among the titles of the parts, after
    /// those of the worksheets, and counts them (spec §9.6, as `app.xml`). The
    /// names of the kinds are in the language of the program, so only the
    /// titles tell which one is that of the worksheets: without one, or in a
    /// list that is not of the kinds it says, nothing changes. The index of the
    /// first one among the titles.
    fn add_titles(
        &mut self,
        titles: &NewTitles<'_>,
        stream: &str,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Option<usize>> {
        if titles.new.is_empty() || self.title_list(titles).is_none() {
            return Ok(None);
        }
        // Moving the set to UTF-8 moves the list, which is read again.
        let page = self.code_page_for(titles.new.iter().copied(), &mut [], stream)?;
        let Some(list) = self.title_list(titles) else {
            return Ok(None);
        };
        let mut new = Vec::new();
        for name in &titles.new {
            new.extend(title_bytes(name, list.unicode, page)?);
        }
        charge.add(budget, new.len())?;
        for (id, value) in &mut self.values {
            if *id == PIDDSI_DOCPARTS {
                let count = list.count.saturating_add(titles.new.len());
                let count = u32::try_from(count).unwrap_or(u32::MAX);
                value[4..8].copy_from_slice(&count.to_le_bytes());
                value.truncate(list.end);
                value.splice(list.at..list.at, new.iter().copied());
                value.resize(value.len().div_ceil(4) * 4, 0);
            } else if *id == PIDDSI_HEADINGPAIR {
                let grown = list.worksheets.saturating_add(titles.new.len());
                let grown = u32::try_from(grown).unwrap_or(u32::MAX);
                value[list.number..list.number + 4].copy_from_slice(&grown.to_le_bytes());
            }
        }
        Ok(Some(list.before))
    }

    /// Takes away the titles that go, by their place, and counts the others;
    /// `false` if nothing changes, also for a list that is not of the kinds it
    /// says.
    fn remove_titles(&mut self, goes: &[bool]) -> bool {
        let Some(((_, found), kinds)) = self.titles().zip(self.title_kinds()) else {
            return false;
        };
        let numbers = kinds.iter().map(|(_, number)| *number);
        let counted = numbers.fold(0, usize::saturating_add);
        if !goes.contains(&true) || counted != found.len() || goes.len() != found.len() {
            return false;
        }
        for (id, value) in &mut self.values {
            if *id == PIDDSI_DOCPARTS {
                let old = std::mem::take(value);
                value.extend(old.get(..8).unwrap_or_default());
                for ((at, _), _) in found.iter().zip(goes).filter(|(_, goes)| !**goes) {
                    let end = at.end.min(old.len());
                    value.extend(old.get(at.start..end).unwrap_or_default());
                }
                put_count(value, 4, goes.iter().filter(|goes| !**goes).count());
                value.resize(value.len().div_ceil(4) * 4, 0);
            } else if *id == PIDDSI_HEADINGPAIR {
                let mut left = goes.iter();
                for (at, number) in &kinds {
                    let left = left.by_ref().take(*number).filter(|goes| !**goes);
                    put_count(value, *at, left.count());
                }
            }
        }
        true
    }

    /// Where the number of titles of each kind is in the value of the pairs,
    /// and what it is; `None` without them, or if they cannot be read.
    fn title_kinds(&self) -> Option<Vec<(usize, usize)>> {
        // Pairs of the name of a kind, a `VT_LPSTR` or `VT_LPWSTR`, and of
        // its number of titles, a `VT_I4`.
        let pairs = self.value(PIDDSI_HEADINGPAIR)?;
        if get_u16(pairs, 0)? != VT_VECTOR_VARIANT {
            return None;
        }
        let mut at = 8;
        let mut kinds = Vec::new();
        for _ in 0..get_u32(pairs, 4)? / 2 {
            let width = match get_u16(pairs, at)? {
                VT_LPSTR => 1,
                VT_LPWSTR => 2,
                _ => return None,
            };
            let len = (get_u32(pairs, at + 4)? as usize).checked_mul(width)?;
            at = (at + 8).checked_add(len)?;
            if get_u16(pairs, at)? != VT_I4 {
                return None;
            }
            kinds.push((at + 4, get_u32(pairs, at + 4)? as usize));
            at += 8;
        }
        Some(kinds)
    }

    /// The titles of the parts, each with where its bytes are in their value
    /// and `None` for one that cannot be read, and whether they are
    /// `VT_LPWSTR`; `None` without a list, or for one cut short.
    fn titles(&self) -> Option<(bool, Vec<Title>)> {
        let page = self.code_page();
        let parts = self.value(PIDDSI_DOCPARTS)?;
        let unicode = match get_u16(parts, 0)? {
            VT_VECTOR_LPSTR => false,
            VT_VECTOR_LPWSTR => true,
            _ => return None,
        };
        let mut found = Vec::new();
        let mut at = 8;
        for _ in 0..get_u32(parts, 4)? {
            let start = at;
            let len = get_u32(parts, at)? as usize;
            let len = len.checked_mul(if unicode { 2 } else { 1 })?;
            let bytes = parts.get(at + 4..(at + 4).checked_add(len)?)?;
            let title = if unicode {
                let units: Vec<u16> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&unit| u16::from_le_bytes(unit))
                    .take_while(|&unit| unit != 0)
                    .collect();
                String::from_utf16(&units).ok()
            } else {
                text(bytes, page)
            };
            at += 4 + len;
            if unicode {
                at = at.div_ceil(4) * 4;
            }
            found.push((start..at, title));
        }
        Some((unicode, found))
    }

    /// Where the list of the titles takes the new worksheets; `None` if it
    /// has no place for them.
    fn title_list(&self, titles: &NewTitles<'_>) -> Option<TitleList> {
        let (unicode, found) = self.titles()?;
        let count = found.len();
        let end = found.last().map_or(8, |(at, _)| at.end);
        let end = end.min(self.value(PIDDSI_DOCPARTS)?.len());
        let is_worksheet = |(_, title): &Title| {
            title.as_deref().is_some_and(|title| {
                let now = titles.renames.now(title, 0);
                titles.worksheets.contains(&title)
                    || matches!(now, Some(Now::Gone(number)) if titles.gone.contains(&number))
            })
        };

        let mut first = 0_usize;
        let mut place = None;
        for (at, number) in self.title_kinds()? {
            let next = first.checked_add(number)?;
            let of_kind = found.get(first..next)?;
            if place.is_none() && !of_kind.is_empty() && of_kind.iter().all(is_worksheet) {
                place = Some((of_kind.last()?.0.end, number, at, next));
            }
            first = next;
        }
        let (at, worksheets, number, before) = place?;
        (first == count && at <= end).then_some(TitleList {
            unicode,
            count,
            before,
            at,
            end,
            worksheets,
            number,
        })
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

/// Where the bytes of a title are, from its length to its padding, and its
/// text.
type Title = (Range<usize>, Option<String>);

/// `name` as an element of the titles of the parts.
fn title_bytes(name: &str, unicode: bool, page: u16) -> Result<Vec<u8>> {
    if unicode {
        return wide_text(name);
    }
    // A `VT_LPSTR` without its type and its padding.
    let value = lpstr_in(name, page)?;
    let len = get_u32(&value, 4).unwrap_or(0) as usize;
    Ok(value.get(4..8 + len).unwrap_or_default().to_vec())
}

/// `text` as a `UnicodeString` of [MS-OLEPS] 2.7: its length, its characters
/// with a NUL, its padding.
fn wide_text(text: &str) -> Result<Vec<u8>> {
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut bytes = Vec::new();
    put_u32(&mut bytes, units.len())?;
    bytes.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
    bytes.resize(bytes.len().div_ceil(4) * 4, 0);
    Ok(bytes)
}

/// The text of a `VT_LPWSTR` at `at` of `value`, and where it ends.
fn wide_at(value: &[u8], at: usize) -> Option<(String, usize)> {
    if get_u32(value, at)? != u32::from(VT_LPWSTR) {
        return None;
    }
    let len = (get_u32(value, at + 4)? as usize).checked_mul(2)?;
    let bytes = value.get(at + 8..(at + 8).checked_add(len)?)?;
    let units = bytes.as_chunks::<2>().0.iter();
    let units: Vec<u16> = units
        .map(|&unit| u16::from_le_bytes(unit))
        .take_while(|&unit| unit != 0)
        .collect();
    let end = (at + 8 + len).div_ceil(4) * 4;
    Some((String::from_utf16(&units).ok()?, end))
}

/// The value of `_PID_HLINKS` ([MS-OSHARED] 2.3.3.1.21) with the places of this
/// Workbook that its links lead to under the new names of the Sheets; `None` if
/// it is another value, or has none.
fn renamed_links(value: &[u8], renames: &Renames) -> Option<Vec<u8>> {
    if get_u16(value, 0)? != VT_BLOB {
        return None;
    }
    // `cbData`, then `cElements`, six for each link.
    let count = get_u32(value, 8)?;
    if count % 6 != 0 {
        return None;
    }
    let mut new = value.get(..12)?.to_vec();
    let mut at = 12;
    let mut changed = false;
    for _ in 0..count / 6 {
        // 2.3.3.1.18: `dwHash`, `dwApp`, `dwOfficeArt` and `dwInfo`, each a
        // `VT_I4`, then the target, empty for a place, and the place.
        if (0..4).any(|number| get_u32(value, at + 8 * number) != Some(VT_I4.into())) {
            return None;
        }
        let (target, place_at) = wide_at(value, at + 32)?;
        let (place, end) = wide_at(value, place_at)?;
        let place = target
            .is_empty()
            .then(|| rename_place(&place, |name| renames.new_name(name)));
        if let Some(place) = place.flatten() {
            new.extend(value.get(at..at + 4)?);
            new.extend(link_hash(&place).to_le_bytes());
            new.extend(value.get(at + 8..place_at + 4)?);
            new.extend(wide_text(&place).ok()?);
            changed = true;
        } else {
            new.extend(value.get(at..end)?);
        }
        at = end;
    }
    let len = u32::try_from(new.len() - 8).ok()?;
    new.get_mut(4..8)?.copy_from_slice(&len.to_le_bytes());
    changed.then_some(new)
}

/// The hash of a link to `place` and no target ([MS-OSHARED] 2.4.1, 2.4.2), as
/// Excel writes it: the last character of an odd length does not count
/// (`rename-sheets.xls`).
fn link_hash(place: &str) -> u32 {
    let units: Vec<u16> = place.to_lowercase().encode_utf16().take(255).collect();
    let pairs = units.as_chunks::<2>().0.iter();
    pairs.fold(0, |hash, &[first, second]| {
        hash ^ (u32::from(second) << 16 | u32::from(first))
    })
}

/// Puts `count` at `at` in `value`, on 4 bytes.
fn put_count(value: &mut [u8], at: usize, count: usize) {
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    if let Some(place) = value.get_mut(at..).and_then(<[u8]>::first_chunk_mut) {
        *place = count.to_le_bytes();
    }
}

/// What [`Set::add_titles`] takes from the two values of the list.
struct TitleList {
    /// The titles are `VT_LPWSTR`.
    unicode: bool,
    /// How many they are, and how many come before the new ones.
    count: usize,
    before: usize,
    /// Where, in their value, the new ones go, and where it ends.
    at: usize,
    end: usize,
    /// The number of the worksheets, and where it is in the headings.
    worksheets: usize,
    number: usize,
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
