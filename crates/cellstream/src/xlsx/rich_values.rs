//! The new Error Values of xlsx, stored as Rich Values ([MS-XLSX] 2.3.6.1.3;
//! spec §9.1): a Cell `t="e"` with `vm` names a block of `<valueMetadata>`
//! in the Metadata part, which leads to a `<rv>` of the Rich Value Data
//! part, whose `_error` structure holds the `errorType`. Loaded at the
//! first Cell that needs it, kept until the Reader closes.

use std::io::{BufRead, BufReader, Read, Seek};

use super::package::MAIN_NS;
use crate::memory::{Charge, MemoryBudget};
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{ErrorKind, ErrorValue, Result};

/// The namespace of the Rich Value parts and of `rvb` ([MS-XLSX] 2.4.77).
pub(super) const RICH_NS: &str = "http://schemas.microsoft.com/office/spreadsheetml/2017/richdata";
/// The metadata type of the Rich Values in the Metadata part.
const RICH_VALUE_TYPE: &str = "XLRICHVALUE";

/// The parts that hold the Rich Values, from the relationships of the
/// Workbook.
pub(super) struct RichParts {
    pub(super) metadata: Option<String>,
    pub(super) values: Option<String>,
    pub(super) structures: Option<String>,
}

/// The Error Values of the `vm` of the Workbook, loaded on demand; the
/// table stays in the Memory Budget until the Reader closes, like the
/// Shared Strings Table.
pub(super) struct RichErrors {
    parts: RichParts,
    /// By `vm - 1`: the Error Value, or `None` to keep the `<v>` fallback.
    table: Option<Vec<Option<ErrorValue>>>,
}

impl RichErrors {
    /// The Rich Values of `parts`, not loaded yet.
    pub(super) fn new(parts: RichParts) -> Self {
        Self { parts, table: None }
    }

    /// The Error Value of the Cell with `vm`, loading the parts the first
    /// time; `None` keeps the fallback in `<v>`: a Rich Value that is not
    /// an error, an `errorType` without its own code, or parts that are
    /// missing or broken (spec §9.1, user decisions 4.23).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the table does not fit,
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn get<R: Read + Seek>(
        &mut self,
        vm: u32,
        zip: &mut ZipSource<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Option<ErrorValue>> {
        let table = match &mut self.table {
            Some(table) => table,
            table @ None => {
                let loaded = match load(&self.parts, zip, budget) {
                    Ok(loaded) => loaded,
                    // Spec §9.1: broken parts keep the fallback.
                    Err(error) if error.kind() == ErrorKind::Corrupt => Vec::new(),
                    Err(error) => return Err(error),
                };
                table.insert(loaded)
            }
        };
        let index = usize::try_from(vm).ok().and_then(|vm| vm.checked_sub(1));
        Ok(index.and_then(|index| table.get(index)).cloned().flatten())
    }
}

/// The Error Value of `errorType` ([MS-XLSX] 2.3.6.1.3; spec §9.1, user
/// decision 4.23); `None` keeps the fallback.
fn error_of(error_type: i64) -> Option<ErrorValue> {
    Some(match error_type {
        4 => ErrorValue::Name,
        8 => ErrorValue::Spill,
        9 => ErrorValue::Connect,
        10 => ErrorValue::Blocked,
        11 => ErrorValue::Unknown,
        12 => ErrorValue::Field,
        13 => ErrorValue::Calc,
        14 | 17 => ErrorValue::Busy,
        19 => ErrorValue::Other("#TIMEOUT!".to_owned()),
        _ => return None,
    })
}

/// The table by `vm - 1`, which stays accounted in `budget`.
fn load<R: Read + Seek>(
    parts: &RichParts,
    zip: &mut ZipSource<R>,
    budget: &mut MemoryBudget,
) -> Result<Vec<Option<ErrorValue>>> {
    let (Some(metadata), Some(values), Some(structures)) =
        (&parts.metadata, &parts.values, &parts.structures)
    else {
        return Ok(Vec::new());
    };
    // The capacity of the lists of the three parts, one charge each, given
    // back once the table is built: the structures, the Rich Values, and
    // the metadata types, the Rich Value blocks and the value blocks.
    let mut scratch: [Charge; 5] = Default::default();
    let read = (|| {
        let [keys_charge, types_charge, blocks_charges @ ..] = &mut scratch;
        let keys = read_part(zip, structures, budget, |xml, budget| {
            error_keys(xml, keys_charge, budget)
        })?;
        let error_types = read_part(zip, values, budget, |xml, budget| {
            error_types(xml, &keys, types_charge, budget)
        })?;
        let blocks = read_part(zip, metadata, budget, |xml, budget| {
            value_blocks(xml, blocks_charges, budget)
        })?;
        // The table stays with the Reader: its charge is never given back,
        // the budget goes when the Reader closes.
        let mut table_charge = Charge::default();
        table_charge.add(
            budget,
            blocks.len().saturating_mul(size_of::<Option<ErrorValue>>()),
        )?;
        let mut table = Vec::with_capacity(blocks.len());
        for rv in blocks {
            let error = rv
                .and_then(|rv| error_types.get(rv).copied().flatten())
                .and_then(error_of);
            if let Some(ErrorValue::Other(text)) = &error {
                table_charge.add(budget, text.len())?;
            }
            table.push(error);
        }
        Ok(table)
    })();
    for charge in &mut scratch {
        charge.clear(budget);
    }
    read
}

/// Reads the part `part` with `parse`; a missing part reads as nothing.
fn read_part<R: Read + Seek, T: Default>(
    zip: &mut ZipSource<R>,
    part: &str,
    budget: &mut MemoryBudget,
    parse: impl FnOnce(
        &mut XmlReader<BufReader<crate::zip_source::ZipEntry<R>>>,
        &mut MemoryBudget,
    ) -> Result<T>,
) -> Result<T> {
    let Some(entry) = zip.entry(part)? else {
        return Ok(T::default());
    };
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let read = parse(&mut xml, budget);
    xml.release(budget);
    read
}

/// [MS-XLSX] 2.6.180, 2.6.163: for each structure, the position of the key
/// `errorType` if the structure is `_error`.
fn error_keys<B: BufRead>(
    xml: &mut XmlReader<B>,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Vec<Option<usize>>> {
    let mut keys = Vec::new();
    let mut depth = 0_usize;
    let mut position = 0;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 2 && element.is(RICH_NS, "s") {
                    let error = element.attribute(None, "t")?.as_deref() == Some("_error");
                    charge.push(&mut keys, error.then_some(usize::MAX), budget)?;
                    position = 0;
                } else if depth == 3 && element.is(RICH_NS, "k") {
                    if let Some(key) = keys.last_mut().and_then(Option::as_mut)
                        && *key == usize::MAX
                        && element.attribute(None, "n")?.as_deref() == Some("errorType")
                    {
                        *key = position;
                    }
                    position += 1;
                }
            }
            XmlEvent::End => depth = depth.saturating_sub(1),
            XmlEvent::Eof => break,
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
    // An `_error` without `errorType` has no code.
    Ok(keys
        .into_iter()
        .map(|key| key.filter(|&key| key != usize::MAX))
        .collect())
}

/// [MS-XLSX] 2.6.175: for each `<rv>`, its `errorType` if its structure is
/// `_error`.
fn error_types<B: BufRead>(
    xml: &mut XmlReader<B>,
    keys: &[Option<usize>],
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Vec<Option<i64>>> {
    let mut types: Vec<Option<i64>> = Vec::new();
    let mut depth = 0_usize;
    // The position of the error key in the current `<rv>`, the position of
    // the current `<v>`, and whether its text is the key's.
    let mut key = None;
    let mut position = 0;
    let mut in_key = false;
    let mut text = String::new();
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 2 && element.is(RICH_NS, "rv") {
                    charge.push(&mut types, None, budget)?;
                    key = element
                        .attribute(None, "s")?
                        .and_then(|s| s.trim().parse::<usize>().ok())
                        .and_then(|s| keys.get(s).copied().flatten());
                    position = 0;
                } else if depth == 3 && element.is(RICH_NS, "v") {
                    in_key = key == Some(position);
                    position += 1;
                    text.clear();
                }
            }
            XmlEvent::Text(piece) => {
                // The text of a number: a few bytes, within the event the
                // XML reader already accounts.
                if in_key && text.len() < 32 {
                    text.push_str(&piece);
                }
            }
            XmlEvent::End => {
                if depth == 3 && in_key {
                    in_key = false;
                    if let Some(last) = types.last_mut() {
                        *last = text.trim().parse().ok();
                    }
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => return Ok(types),
            XmlEvent::Other => {}
        }
    }
}

/// [ISO/IEC 29500-1] §18.9 metadata, [MS-XLSX] 2.6.176: for each block of
/// `<valueMetadata>`, the index of its `<rv>` if its first record is a
/// Rich Value.
fn value_blocks<B: BufRead>(
    xml: &mut XmlReader<B>,
    charges: &mut [Charge; 3],
    budget: &mut MemoryBudget,
) -> Result<Vec<Option<usize>>> {
    let [types_charge, rich_charge, records_charge] = charges;
    // The metadata types, 1-based; the `rvb` of the `XLRICHVALUE` blocks;
    // the first record (type, value) of each value block.
    let mut types: Vec<bool> = Vec::new();
    let mut rich: Vec<Option<usize>> = Vec::new();
    let mut records: Vec<Option<(usize, usize)>> = Vec::new();
    let mut depth = 0_usize;
    let mut in_rich_future = false;
    let mut in_values = false;
    let mut first_record = false;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 2 {
                    in_values = element.is(MAIN_NS, "valueMetadata");
                    in_rich_future = element.is(MAIN_NS, "futureMetadata")
                        && element.attribute(None, "name")?.as_deref() == Some(RICH_VALUE_TYPE);
                } else if depth == 3 && element.is(MAIN_NS, "metadataType") {
                    let rich_type =
                        element.attribute(None, "name")?.as_deref() == Some(RICH_VALUE_TYPE);
                    types_charge.push(&mut types, rich_type, budget)?;
                } else if depth == 3 && element.is(MAIN_NS, "bk") {
                    if in_rich_future {
                        rich_charge.push(&mut rich, None, budget)?;
                    } else if in_values {
                        records_charge.push(&mut records, None, budget)?;
                        first_record = true;
                    }
                } else if in_rich_future && element.is(RICH_NS, "rvb") {
                    if let Some(last) = rich.last_mut() {
                        *last = element
                            .attribute(None, "i")?
                            .and_then(|i| i.trim().parse().ok());
                    }
                } else if in_values && first_record && depth == 4 && element.is(MAIN_NS, "rc") {
                    // Only the first `<rc>` of the block counts, readable or not.
                    first_record = false;
                    let number = |name: &str| -> Result<Option<usize>> {
                        Ok(element
                            .attribute(None, name)?
                            .and_then(|value| value.trim().parse().ok()))
                    };
                    if let (Some(last @ None), Some(t), Some(v)) =
                        (records.last_mut(), number("t")?, number("v")?)
                    {
                        *last = Some((t, v));
                    }
                }
            }
            XmlEvent::End => {
                if depth == 2 {
                    in_values = false;
                    in_rich_future = false;
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => break,
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
    Ok(records
        .into_iter()
        .map(|record| {
            let (t, v) = record?;
            // `t` is 1-based in `<metadataTypes>`, `v` 0-based in the
            // blocks of that type.
            let rich_type = t.checked_sub(1).and_then(|t| types.get(t)).copied()?;
            if rich_type {
                rich.get(v).copied().flatten()
            } else {
                None
            }
        })
        .collect())
}
