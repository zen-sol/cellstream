//! What the Cells take from the Metadata part of xlsx. The new Error Values,
//! stored as Rich Values ([MS-XLSX] 2.3.6.1.3; spec §9.1): a Cell `t="e"`
//! with `vm` names a block of `<valueMetadata>`, which leads to a `<rv>` of
//! the Rich Value Data part, whose `_error` structure holds the `errorType`.
//! The dynamic arrays: the `cm` of a Cell names a block of `<cellMetadata>`
//! ([MS-XLSX] 2.6.176; spec §5.2). Loaded at the first Cell that needs them,
//! kept until the Reader closes.

use std::io::{BufRead, BufReader, Read, Seek};

use super::corrupt;
use super::package::{DYNAMIC_ARRAY_NS, DYNAMIC_ARRAY_TYPE, MAIN_NS};
use crate::memory::{Charge, MemoryBudget};
use crate::unread::each_element;
use crate::xml_reader::{XmlEvent, XmlReader, xsd_boolean};
use crate::zip_source::{ZipSource, missing};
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

/// What the Cells of the Workbook take from the Metadata part, loaded on
/// demand: the Error Values of their `vm` and the dynamic arrays of their
/// `cm`. The tables stay in the Memory Budget until the Reader closes, like
/// the Shared Strings Table.
pub(super) struct CellMetadata {
    parts: RichParts,
    /// By `vm - 1`: the Error Value, or `None` to keep the `<v>` fallback.
    table: Option<Vec<Option<ErrorValue>>>,
    dynamic: Option<DynamicBlocks>,
}

/// By `cm - 1`: whether the block is of a dynamic array.
pub(super) struct DynamicBlocks(Vec<bool>);

impl DynamicBlocks {
    /// Those of the Metadata part `metadata`, which stay in `budget`; one that
    /// is missing or broken has none.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the table does not fit,
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn read<R: Read + Seek>(
        metadata: Option<&str>,
        zip: &mut ZipSource<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        match load_dynamic(metadata, zip, budget) {
            Ok(loaded) => Ok(Self(loaded)),
            Err(error) if error.kind() == ErrorKind::Corrupt => Ok(Self(Vec::new())),
            Err(error) => Err(error),
        }
    }

    /// Whether `cm` leads to one.
    pub(super) fn has(&self, cm: u32) -> bool {
        let index = usize::try_from(cm).ok().and_then(|cm| cm.checked_sub(1));
        index.and_then(|index| self.0.get(index)) == Some(&true)
    }
}

impl CellMetadata {
    /// The metadata of `parts`, not loaded yet.
    pub(super) fn new(parts: RichParts) -> Self {
        Self {
            parts,
            table: None,
            dynamic: None,
        }
    }

    /// Whether the Workbook has a Metadata part: without it the `vm` and the
    /// `cm` of a Cell lead nowhere.
    pub(super) fn exists(&self) -> bool {
        self.parts.metadata.is_some()
    }

    /// Whether `cm` leads to the dynamic array properties of [MS-XLSX]
    /// 2.6.176 with `fDynamic` (spec §5.2), loading the Metadata part the
    /// first time; a part that is missing or broken leads nowhere.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if the table does not fit,
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn is_dynamic<R: Read + Seek>(
        &mut self,
        cm: u32,
        zip: &mut ZipSource<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        let table = match &mut self.dynamic {
            Some(table) => table,
            table @ None => table.insert(DynamicBlocks::read(
                self.parts.metadata.as_deref(),
                zip,
                budget,
            )?),
        };
        Ok(table.has(cm))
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

    /// By `vm - 1`: whether the Cell has an image in it, a Rich Value with
    /// the structure `_localImage` as Excel writes it; empty if none has. The
    /// list counts in `charge`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if a part is missing or broken,
    /// [`ErrorKind::MemoryBudgetExceeded`] if a list does not fit,
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn images<R: Read + Seek>(
        &self,
        zip: &mut ZipSource<R>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Vec<bool>> {
        let (Some(metadata), Some(values), Some(structures)) = (
            &self.parts.metadata,
            &self.parts.values,
            &self.parts.structures,
        ) else {
            return Ok(Vec::new());
        };
        // [MS-XLSX] 2.6.180 s, 2.6.175 rv.
        let mut kinds = Vec::new();
        each_element(zip, structures, budget, |element, budget| {
            if element.is(RICH_NS, "s") {
                let image = element.attribute(None, "t")?.as_deref() == Some("_localImage");
                charge.push(&mut kinds, image, budget)?;
            }
            Ok(true)
        })?;
        if !kinds.contains(&true) {
            return Ok(Vec::new());
        }
        let mut list = Vec::new();
        let mut list_charge = Charge::default();
        let read = each_element(zip, values, budget, |element, budget| {
            if element.is(RICH_NS, "rv") {
                let kind = element.attribute(None, "s")?;
                let kind = kind.and_then(|kind| kind.trim().parse::<usize>().ok());
                let image = kind.and_then(|kind| kinds.get(kind)) == Some(&true);
                list_charge.push(&mut list, image, budget)?;
            }
            Ok(true)
        });
        charge.absorb(&mut list_charge);
        read?;
        if !zip.has(metadata) {
            return Err(missing(metadata));
        }
        let mut scratch: [Charge; 3] = Default::default();
        let blocks = read_part(zip, metadata, budget, |xml, budget| {
            metadata_blocks(xml, &RICH_VALUES, &mut scratch, budget)
        });
        for scratch in &mut scratch {
            charge.absorb(scratch);
        }
        let image = |block: Option<usize>| block.and_then(|rv| list.get(rv)) == Some(&true);
        Ok(blocks?.into_iter().map(image).collect())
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
            metadata_blocks(xml, &RICH_VALUES, blocks_charges, budget)
        })?;
        // The table stays with the Reader: its charge is never given back,
        // the budget goes when the Reader closes.
        let mut table_charge = Charge::default();
        let mut table = Vec::new();
        table_charge.reserve(&mut table, blocks.len(), budget)?;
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

/// The table by `cm - 1`, which stays accounted in `budget`.
fn load_dynamic<R: Read + Seek>(
    metadata: Option<&str>,
    zip: &mut ZipSource<R>,
    budget: &mut MemoryBudget,
) -> Result<Vec<bool>> {
    let Some(metadata) = metadata else {
        return Ok(Vec::new());
    };
    let mut scratch: [Charge; 3] = Default::default();
    let read = (|| {
        let blocks = read_part(zip, metadata, budget, |xml, budget| {
            metadata_blocks(xml, &DYNAMIC_ARRAYS, &mut scratch, budget)
        })?;
        let mut table = Vec::new();
        Charge::default().reserve(&mut table, blocks.len(), budget)?;
        table.extend(blocks.iter().map(|&block| block == Some(1)));
        Ok(table)
    })();
    for charge in &mut scratch {
        charge.clear(budget);
    }
    read
}

/// The first `cm` that leads to a dynamic array in the Metadata part `part`,
/// or else the one that a new block takes, and whether the part has it.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that cannot be read, which cannot take a
/// block, [`ErrorKind::MemoryBudgetExceeded`] and [`ErrorKind::Io`].
// shortcut: a Cell whose `cm` points past the blocks of a broken file takes
// the new one; read every Sheet for them, as for the Styles, if one shows up.
pub(super) fn dynamic_cm<R: Read + Seek>(
    part: &str,
    zip: &mut ZipSource<R>,
    budget: &mut MemoryBudget,
) -> Result<(u32, bool)> {
    let mut scratch: [Charge; 3] = Default::default();
    let blocks = read_part(zip, part, budget, |xml, budget| {
        metadata_blocks(xml, &DYNAMIC_ARRAYS, &mut scratch, budget)
    });
    for charge in &mut scratch {
        charge.clear(budget);
    }
    let blocks = blocks?;
    let found = blocks.iter().position(|&block| block == Some(1));
    let cm = u32::try_from(found.unwrap_or(blocks.len()) + 1)
        .map_err(|_| corrupt(part, "the part has too many blocks"))?;
    Ok((cm, found.is_some()))
}

/// One kind of metadata of the Metadata part.
struct MetadataKind {
    /// The list whose blocks the Cells name.
    blocks: &'static str,
    /// The metadata type, and the name of its `<futureMetadata>`.
    name: &'static str,
    /// The namespace, element and attribute of a block of `<futureMetadata>`
    /// that give its number.
    property: (&'static str, &'static str, &'static str),
    value: fn(&str) -> Option<usize>,
}

/// The `vm` of the Cells: the index of the `<rv>` of a Rich Value.
const RICH_VALUES: MetadataKind = MetadataKind {
    blocks: "valueMetadata",
    name: RICH_VALUE_TYPE,
    property: (RICH_NS, "rvb", "i"),
    value: |i| i.trim().parse().ok(),
};

/// The `cm` of the Cells: 1 for a dynamic array.
const DYNAMIC_ARRAYS: MetadataKind = MetadataKind {
    blocks: "cellMetadata",
    name: DYNAMIC_ARRAY_TYPE,
    property: (DYNAMIC_ARRAY_NS, "dynamicArrayProperties", "fDynamic"),
    value: |flag| xsd_boolean(flag).map(usize::from),
};

/// [ISO/IEC 29500-1] §18.9 metadata, [MS-XLSX] 2.6.176: for each block of
/// the list of `kind`, the number of the block of `<futureMetadata>` that
/// its first record names, if of the type of `kind`.
fn metadata_blocks<B: BufRead>(
    xml: &mut XmlReader<B>,
    kind: &MetadataKind,
    charges: &mut [Charge; 3],
    budget: &mut MemoryBudget,
) -> Result<Vec<Option<usize>>> {
    let [types_charge, future_charge, records_charge] = charges;
    // The metadata types, 1-based; the numbers of the future blocks of
    // `kind`; the first record (type, value) of each block of its list.
    let mut types: Vec<bool> = Vec::new();
    let mut future: Vec<Option<usize>> = Vec::new();
    let mut records: Vec<Option<(usize, usize)>> = Vec::new();
    let mut depth = 0_usize;
    let mut in_future = false;
    let mut in_blocks = false;
    let mut first_record = false;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 2 {
                    in_blocks = element.is(MAIN_NS, kind.blocks);
                    in_future = element.is(MAIN_NS, "futureMetadata")
                        && element.attribute(None, "name")?.as_deref() == Some(kind.name);
                } else if depth == 3 && element.is(MAIN_NS, "metadataType") {
                    let wanted = element.attribute(None, "name")?.as_deref() == Some(kind.name);
                    types_charge.push(&mut types, wanted, budget)?;
                } else if depth == 3 && element.is(MAIN_NS, "bk") {
                    if in_future {
                        future_charge.push(&mut future, None, budget)?;
                    } else if in_blocks {
                        records_charge.push(&mut records, None, budget)?;
                        first_record = true;
                    }
                } else if in_future && element.is(kind.property.0, kind.property.1) {
                    if let Some(last) = future.last_mut() {
                        *last = element
                            .attribute(None, kind.property.2)?
                            .and_then(|v| (kind.value)(&v));
                    }
                } else if in_blocks && first_record && depth == 4 && element.is(MAIN_NS, "rc") {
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
                    in_blocks = false;
                    in_future = false;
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
            let wanted = t.checked_sub(1).and_then(|t| types.get(t)).copied()?;
            if wanted {
                future.get(v).copied().flatten()
            } else {
                None
            }
        })
        .collect())
}
