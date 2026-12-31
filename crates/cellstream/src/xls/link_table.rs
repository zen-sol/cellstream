//! The links of the Formulas of an xls when reading (spec §9.2): the
//! `SupBook` records ([MS-XLS] 2.4.271) and the `XTI` structures of the
//! `ExternSheet` record (2.4.106, 2.5.344) of the Globals Substream, which
//! the 3D references of the Ptg tokens point to.

use std::io::Read;

use super::add_in_names::english;
use super::edit_removed::GoneSheets;
use super::record::kind;
use super::records::Records;
use super::strings::{HIGH_BYTE, extend_units};
use crate::Result;
use crate::memory::MemoryBudget;

/// Bytes counted for a `SupBook` or an `XTI` in the Memory Budget.
const ENTRY_ESTIMATE: usize = 16;

/// The `cch` of a `SupBook` that references the Workbook itself.
pub(super) const SELF_REFERENCING: u16 = 0x0401;

/// The `cch` of a `SupBook` that references add-ins.
pub(super) const ADD_IN: u16 = 0x3A01;

/// The links read so far. A record that cannot be read never fails
/// opening the Workbook: the Formulas that need what it holds cannot be
/// translated (spec §9.2, user decision 4.31).
#[derive(Debug, Default)]
pub(super) struct LinkTable {
    /// The `SupBook` records, in order.
    books: Vec<SupBook>,
    /// The `XTI` structures of the `ExternSheet`.
    xtis: Vec<Xti>,
    /// The defined names of the `Lbl` records, in order; `None` for a
    /// record that cannot be read.
    names: Vec<Option<DefinedName>>,
}

/// An [MS-XLS] 2.4.271 `SupBook`.
#[derive(Debug)]
struct SupBook {
    link: Link,
    /// The functions of the `ExternName` records of an add-in; `None` for
    /// a record that cannot be read.
    functions: Vec<Option<String>>,
}

/// What a `SupBook` references.
#[derive(Debug, PartialEq, Eq)]
enum Link {
    /// The Workbook itself.
    Own,
    /// The add-ins, whose functions are called by name.
    AddIn,
    /// Another Workbook, a DDE or OLE source, or a record cut short.
    Other,
}

/// `count` characters of an [MS-XLS] 2.5.296 `XLUnicodeStringNoCch` or the
/// rest of a 2.5.240 `ShortXLUnicodeString`, after the flags `flags`, as
/// UTF-16; `None` if the record ends first.
fn characters<R: Read>(records: &mut Records<R>, count: u8, flags: u8) -> Result<Option<Vec<u16>>> {
    let high = flags & HIGH_BYTE != 0;
    // At most 255 characters of two bytes: no allocation from the count.
    let mut buffer = [0; 2 * 255];
    let size = usize::from(count) * if high { 2 } else { 1 };
    let bytes = &mut buffer[..size];
    if !records.fill_across(bytes)? {
        return Ok(None);
    }
    let mut units = Vec::new();
    extend_units(&mut units, bytes, high);
    Ok(Some(units))
}

/// A defined name of an [MS-XLS] 2.4.150 `Lbl`.
#[derive(Debug)]
pub(super) struct DefinedName {
    /// The name, a built-in one by its name in the table of 2.4.150.
    pub(super) text: String,
    /// The 0-based `BoundSheet8` of a local name.
    pub(super) sheet: Option<usize>,
}

/// The built-in names by their index ([MS-XLS] 2.4.150 `Name`).
const BUILT_IN: [&str; 14] = [
    "Consolidate_Area",
    "Auto_Open",
    "Auto_Close",
    "Extract",
    "Database",
    "Criteria",
    "Print_Area",
    "Print_Titles",
    "Recorder",
    "Data_Form",
    "Auto_Activate",
    "Auto_Deactivate",
    "Sheet_Title",
    "_FilterDatabase",
];

/// `fBuiltin` in the flags of a `Lbl`.
pub(super) const F_BUILTIN: u16 = 0x0020;

/// An [MS-XLS] 2.5.344 `XTI`.
#[derive(Debug, Clone, Copy)]
struct Xti {
    sup_book: u16,
    first: i16,
    last: i16,
}

impl LinkTable {
    /// Reads the record of type `kind` if it is a link record; whether it
    /// was.
    ///
    /// # Errors
    ///
    /// [`crate::ErrorKind::MemoryBudgetExceeded`] if the links do not fit;
    /// [`crate::ErrorKind::Corrupt`] if the stream ends inside a record;
    /// [`crate::ErrorKind::Io`] if reading fails.
    pub(super) fn read<R: Read>(
        &mut self,
        kind: u16,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<bool> {
        match kind {
            // [MS-XLS] 2.4.271 SupBook: `ctab`, then `cch`, 0x0401 for the
            // Workbook itself, 0x3A01 for add-ins. A record too short for
            // them links nothing.
            kind::SUP_BOOK => {
                budget.reserve(ENTRY_ESTIMATE)?;
                let mut head = [0; 4];
                let link = if records.fill_across(&mut head)? {
                    match u16::from_le_bytes([head[2], head[3]]) {
                        SELF_REFERENCING => Link::Own,
                        ADD_IN => Link::AddIn,
                        _ => Link::Other,
                    }
                } else {
                    Link::Other
                };
                self.books.push(SupBook {
                    link,
                    functions: Vec::new(),
                });
            }
            // [MS-XLS] 2.4.105 ExternName: after an add-in SupBook, the flags,
            // then a 2.5.1 AddinUdf: four reserved bytes and `udfName`, a
            // ShortXLUnicodeString. The names of other SupBooks are not kept.
            kind::EXTERN_NAME => {
                let Some(book) = self
                    .books
                    .last_mut()
                    .filter(|book| book.link == Link::AddIn)
                else {
                    return Ok(true);
                };
                let mut head = [0; 8];
                let name = if records.fill_across(&mut head)? {
                    characters(records, head[6], head[7])?
                        .map(|units| english(String::from_utf16_lossy(&units)))
                } else {
                    None
                };
                let size = name.as_ref().map_or(0, String::len);
                budget.reserve(size.saturating_add(ENTRY_ESTIMATE))?;
                book.functions.push(name);
            }
            // [MS-XLS] 2.4.106 ExternSheet: `cXTI`, then the XTIs. The count
            // only bounds the reading, which stops where the data ends; the
            // last ExternSheet wins.
            kind::EXTERN_SHEET => {
                budget.release(self.xtis.len().saturating_mul(ENTRY_ESTIMATE));
                self.xtis.clear();
                let mut count = [0; 2];
                if !records.fill_across(&mut count)? {
                    return Ok(true);
                }
                for _ in 0..u16::from_le_bytes(count) {
                    let mut xti = [0; 6];
                    if !records.fill_across(&mut xti)? {
                        break;
                    }
                    budget.reserve(ENTRY_ESTIMATE)?;
                    self.xtis.push(Xti {
                        sup_book: u16::from_le_bytes([xti[0], xti[1]]),
                        first: i16::from_le_bytes([xti[2], xti[3]]),
                        last: i16::from_le_bytes([xti[4], xti[5]]),
                    });
                }
            }
            kind::LBL => {
                let name = Self::defined_name(records)?;
                let size = name.as_ref().map_or(0, |name| name.text.len());
                budget.reserve(size.saturating_add(ENTRY_ESTIMATE))?;
                self.names.push(name);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The name of an [MS-XLS] 2.4.150 `Lbl`: the flags, `chKey`, `cch`,
    /// `cce`, two reserved bytes, `itab` and four reserved bytes, then the
    /// `XLUnicodeStringNoCch` (2.5.296). `None` if the record ends first or
    /// a built-in index is outside the table.
    fn defined_name<R: Read>(records: &mut Records<R>) -> Result<Option<DefinedName>> {
        let mut head = [0; 15];
        if !records.fill_across(&mut head)? {
            return Ok(None);
        }
        let flags = u16::from_le_bytes([head[0], head[1]]);
        let itab = u16::from_le_bytes([head[8], head[9]]);
        let Some(units) = characters(records, head[3], head[14])? else {
            return Ok(None);
        };
        // A built-in name is its index or its name.
        let text = match units.as_slice() {
            &[index] if flags & F_BUILTIN != 0 => match BUILT_IN.get(usize::from(index)) {
                Some(name) => (*name).to_owned(),
                None => return Ok(None),
            },
            _ => String::from_utf16_lossy(&units),
        };
        Ok(Some(DefinedName {
            text,
            sheet: usize::from(itab).checked_sub(1),
        }))
    }

    /// The `SupBook` of `XTI` `ixti`.
    fn book(&self, ixti: u16) -> Option<&SupBook> {
        let xti = self.xtis.get(usize::from(ixti))?;
        self.books.get(usize::from(xti.sup_book))
    }

    /// Whether `XTI` `ixti` points to the Workbook itself.
    pub(super) fn own_book(&self, ixti: u16) -> bool {
        self.book(ixti).is_some_and(|book| book.link == Link::Own)
    }

    /// The function of the `ExternName` `index`, counted from 1, of the
    /// add-in `SupBook` of `XTI` `ixti` ([MS-XLS] 2.5.198.77 `PtgNameX`).
    pub(super) fn add_in_function(&self, ixti: u16, index: u32) -> Option<&str> {
        let book = self.book(ixti).filter(|book| book.link == Link::AddIn)?;
        let at = usize::try_from(index).ok()?.checked_sub(1)?;
        book.functions.get(at)?.as_deref()
    }

    /// The defined name of the `Lbl` `index`, counted from 1 ([MS-XLS]
    /// 2.5.198.76 `PtgName`).
    pub(super) fn name(&self, index: u32) -> Option<&DefinedName> {
        let at = usize::try_from(index).ok()?.checked_sub(1)?;
        self.names.get(at)?.as_ref()
    }

    /// The number of `SupBook` records, and the index of the one of the
    /// Workbook itself, if it has one.
    pub(super) fn books(&self) -> (usize, Option<usize>) {
        let own = self.books.iter().position(|book| book.link == Link::Own);
        (self.books.len(), own)
    }

    /// The number of `XTI`.
    pub(super) fn xti_count(&self) -> u16 {
        u16::try_from(self.xtis.len()).unwrap_or(u16::MAX)
    }

    /// The bytes of the `XTI` structures without the `gone` Sheets, as an
    /// `ExternSheet` holds them.
    pub(super) fn xti_bytes(&self, gone: &GoneSheets) -> impl Iterator<Item = u8> {
        (0..).zip(&self.xtis).flat_map(|(ixti, xti)| {
            let sheets = self.own_sheets(ixti).filter(|_| !gone.is_empty());
            let (first, last) = match sheets {
                Some((first, last)) => gone.itabs(first, last),
                None => (xti.first, xti.last),
            };
            let fields = [xti.sup_book.to_le_bytes(), first.to_le_bytes()];
            fields.into_iter().chain([last.to_le_bytes()]).flatten()
        })
    }

    /// The indexes of the first and last `BoundSheet8` of `XTI` `ixti`, if
    /// it points to Sheets of the Workbook itself; `None` for another
    /// Workbook, a deleted Sheet (-1), the Workbook as a whole (-2) or an
    /// index out of range.
    pub(super) fn own_sheets(&self, ixti: u16) -> Option<(usize, usize)> {
        let xti = self.xtis.get(usize::from(ixti))?;
        if !self.own_book(ixti) {
            return None;
        }
        let first = usize::try_from(xti.first).ok()?;
        let last = usize::try_from(xti.last).ok()?;
        Some((first, last))
    }
}

#[cfg(test)]
pub(in crate::xls) mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::ErrorKind;
    use crate::xls::records::tests::stream;

    /// The links of `records`, read within a Memory Budget of `budget`.
    pub(in crate::xls) fn links_of(records: &[(u16, &[u8])], budget: usize) -> Result<LinkTable> {
        let bytes = stream(records);
        let mut records = Records::new(Cursor::new(bytes));
        let mut budget = MemoryBudget::new(budget).unwrap();
        let mut links = LinkTable::default();
        while let Some(kind) = records.next()? {
            links.read(kind, &mut records, &mut budget)?;
        }
        Ok(links)
    }

    const OWN: &[u8] = &[1, 0, 0x01, 0x04];

    // [MS-XLS] 2.4.106 ExternSheet, continued by 2.4.58 Continue records
    // anywhere (2.1.4): the XTIs read across them.
    #[test]
    fn xtis_cross_continue_records() {
        let links = links_of(
            &[
                (kind::SUP_BOOK, OWN),
                (kind::EXTERN_SHEET, &[2, 0, 0, 0, 1, 0]),
                (kind::CONTINUE, &[1, 0, 0, 0]),
                (kind::CONTINUE, &[2, 0, 3, 0]),
            ],
            1 << 20,
        )
        .unwrap();
        assert_eq!(links.own_sheets(0), Some((1, 1)));
        assert_eq!(links.own_sheets(1), Some((2, 3)));
        assert_eq!(links.own_sheets(2), None);
    }

    // Spec §9.2 (user decision 4.31): a link record cut short is no error;
    // a SupBook links nothing, an ExternSheet keeps the XTIs it holds, and
    // the last ExternSheet wins.
    #[test]
    fn short_link_records_are_no_error() {
        let links = links_of(
            &[
                (kind::SUP_BOOK, &[1, 0, 0x01]),
                (kind::SUP_BOOK, OWN),
                (kind::EXTERN_SHEET, &[9, 0, 1, 0, 0, 0, 0, 0, 1, 0, 2, 0]),
            ],
            1 << 20,
        )
        .unwrap();
        assert_eq!(links.own_sheets(0), Some((0, 0)));
        assert_eq!(links.own_sheets(1), None);
        let links = links_of(
            &[
                (kind::SUP_BOOK, OWN),
                (kind::EXTERN_SHEET, &[1, 0, 0, 0, 5, 0, 5, 0]),
                (kind::EXTERN_SHEET, &[1]),
            ],
            1 << 20,
        )
        .unwrap();
        assert_eq!(links.own_sheets(0), None);
    }

    // [MS-XLS] 2.4.106 ExternSheet: the last one wins, and the XTIs it
    // replaces leave the Memory Budget (spec §10.1).
    #[test]
    fn a_replaced_extern_sheet_leaves_the_budget() {
        let used = |records: &[(u16, &[u8])]| {
            let bytes = stream(records);
            let mut records = Records::new(Cursor::new(bytes));
            let mut budget = MemoryBudget::new(1 << 20).unwrap();
            let mut links = LinkTable::default();
            while let Some(kind) = records.next().unwrap() {
                links.read(kind, &mut records, &mut budget).unwrap();
            }
            budget.used()
        };
        let xtis: &[u8] = &[2, 0, 0, 0, 1, 0, 1, 0, 0, 0, 2, 0, 2, 0];
        let once = used(&[(kind::SUP_BOOK, OWN), (kind::EXTERN_SHEET, xtis)]);
        let twice = used(&[
            (kind::SUP_BOOK, OWN),
            (kind::EXTERN_SHEET, xtis),
            (kind::EXTERN_SHEET, xtis),
        ]);
        assert_eq!(twice, once);
    }

    /// An [MS-XLS] 2.4.150 `Lbl` with `flags` (`fBuiltin` is 0x0020), the
    /// one-based `itab` (0 for the Workbook) and `name`, `fHighByte` first;
    /// `cch` counts characters, `rgce` holds `formula`.
    pub(in crate::xls) fn lbl(flags: u16, itab: u16, name: &[u8], formula: &[u8]) -> Vec<u8> {
        let high = name[0] & 1 == 1;
        let count = (name.len() - 1) / if high { 2 } else { 1 };
        let mut bytes = flags.to_le_bytes().to_vec();
        bytes.push(0);
        bytes.push(u8::try_from(count).unwrap());
        bytes.extend(u16::try_from(formula.len()).unwrap().to_le_bytes());
        bytes.extend([0, 0]);
        bytes.extend(itab.to_le_bytes());
        bytes.extend([0; 4]);
        bytes.extend(name);
        bytes.extend(formula);
        bytes
    }

    fn defined(links: &LinkTable, index: u32) -> Option<(&str, Option<usize>)> {
        links
            .name(index)
            .map(|name| (name.text.as_str(), name.sheet))
    }

    // [MS-XLS] 2.4.150 Lbl: the names in the order of their records,
    // counted from 1 as PtgName counts them; `itab` gives the Sheet of a
    // local name (formula-names.xls: `Local` on its third Sheet).
    #[test]
    fn defined_names_in_order() {
        let links = links_of(
            &[
                (kind::LBL, &lbl(0, 0, b"\0Rate", &[0x3A, 0, 0, 0, 0, 0, 0])),
                (kind::LBL, &lbl(0, 3, b"\0Local", &[])),
                (
                    kind::LBL,
                    &lbl(0, 0, &[1, 0x54, 0, 0xE0, 0, 0x03, 0x26], &[]),
                ),
            ],
            1 << 20,
        )
        .unwrap();
        assert_eq!(defined(&links, 1), Some(("Rate", None)));
        assert_eq!(defined(&links, 2), Some(("Local", Some(2))));
        assert_eq!(defined(&links, 3), Some(("Tà☃", None)));
        assert_eq!(defined(&links, 0), None);
        assert_eq!(defined(&links, 4), None);
    }

    // [MS-XLS] 2.4.150: a built-in name is stored as its index (Excel:
    // Print_Area is 0x06, formula-names.xls) or as its name. Spec §9.2
    // (user decision 4.31): a Lbl that cannot be read is no error and keeps
    // its place; the Formulas that use it give None.
    #[test]
    fn built_in_and_broken_names() {
        let links = links_of(
            &[
                (kind::LBL, &lbl(0x0020, 1, b"\0\x06", &[])),
                (kind::LBL, &lbl(0x0021, 2, &[1, 0x0D, 0], &[])),
                (kind::LBL, &lbl(0x0020, 0, b"\0Print_Area", &[])),
                (kind::LBL, &lbl(0x0020, 0, b"\0\x0E", &[])),
                (kind::LBL, &lbl(0, 0, b"\0Rate", &[])[..17]),
                (kind::LBL, &[0; 10]),
                (kind::LBL, &lbl(0, 0, b"\0Range3", &[])),
            ],
            1 << 20,
        )
        .unwrap();
        assert_eq!(defined(&links, 1), Some(("Print_Area", Some(0))));
        assert_eq!(defined(&links, 2), Some(("_FilterDatabase", Some(1))));
        assert_eq!(defined(&links, 3), Some(("Print_Area", None)));
        assert_eq!(defined(&links, 4), None);
        assert_eq!(defined(&links, 5), None);
        assert_eq!(defined(&links, 6), None);
        assert_eq!(defined(&links, 7), Some(("Range3", None)));
    }

    /// An [MS-XLS] 2.4.105 `ExternName` of an add-in: the flags, then an
    /// `AddinUdf` (2.5.1) with `name` compressed and an empty `unused`.
    pub(in crate::xls) fn add_in_name(name: &str) -> Vec<u8> {
        let mut bytes = vec![0; 6];
        bytes.push(u8::try_from(name.len()).unwrap());
        bytes.push(0);
        bytes.extend(name.bytes());
        bytes.extend([0, 0]);
        bytes
    }

    // [MS-XLS] 2.4.271 SupBook with `cch` 0x3A01 references add-ins; its
    // ExternName records (2.4.105, 2.5.1 AddinUdf) name the functions, from
    // 1 within the SupBook, as an XTI of it reaches them (formula-names.xls:
    // `DATA.MESE`, the Italian EDATE). The names of another Workbook's
    // SupBook, or past the end, give nothing.
    #[test]
    fn add_in_functions() {
        const ADD_IN: &[u8] = &[1, 0, 0x01, 0x3A];
        let other: &[u8] = &[1, 0, 1, 0, 0, b'x', 1, 0, 0, b'a'];
        let edate = add_in_name("DATA.MESE");
        let network = add_in_name("NETWORKDAYS");
        let ext = add_in_name("ExtName");
        let links = links_of(
            &[
                (kind::SUP_BOOK, OWN),
                (kind::SUP_BOOK, other),
                (kind::EXTERN_NAME, &ext),
                (kind::SUP_BOOK, ADD_IN),
                (kind::EXTERN_NAME, &edate),
                (kind::EXTERN_NAME, &[0; 5]),
                (kind::EXTERN_NAME, &network),
                (
                    kind::EXTERN_SHEET,
                    &[
                        3, 0, 0, 0, 0xFE, 0xFF, 0xFE, 0xFF, 1, 0, 0xFE, 0xFF, 0xFE, 0xFF, 2, 0,
                        0xFE, 0xFF, 0xFE, 0xFF,
                    ],
                ),
            ],
            1 << 20,
        )
        .unwrap();
        assert_eq!(links.add_in_function(2, 1), Some("EDATE"));
        assert_eq!(links.add_in_function(2, 2), None);
        assert_eq!(links.add_in_function(2, 3), Some("NETWORKDAYS"));
        assert_eq!(links.add_in_function(2, 4), None);
        assert_eq!(links.add_in_function(2, 0), None);
        assert_eq!(links.add_in_function(1, 1), None);
        assert_eq!(links.add_in_function(0, 1), None);
        assert_eq!(links.add_in_function(3, 1), None);
    }

    // [MS-XLS] 2.1.4: a Lbl goes on in Continue records.
    #[test]
    fn names_cross_continue_records() {
        let record = lbl(0, 0, b"\0Range3", &[]);
        let links = links_of(
            &[
                (kind::LBL, &record[..12]),
                (kind::CONTINUE, &record[12..17]),
                (kind::CONTINUE, &record[17..]),
            ],
            1 << 20,
        )
        .unwrap();
        assert_eq!(defined(&links, 1), Some(("Range3", None)));
    }

    // Spec §10.1: the links count in the Memory Budget.
    #[test]
    fn links_count_in_the_memory_budget() {
        let records = vec![(kind::SUP_BOOK, OWN); 70_000];
        let error = links_of(&records, crate::MIN_MEMORY_BUDGET).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert!(links_of(&records[..1_000], crate::MIN_MEMORY_BUDGET).is_ok());
        let name = lbl(0, 0, &[0; 256], &[]);
        let records = vec![(kind::LBL, name.as_slice()); 20_000];
        let error = links_of(&records, crate::MIN_MEMORY_BUDGET).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        let function = add_in_name(&"x".repeat(255));
        let mut records = vec![(kind::SUP_BOOK, [1, 0, 0x01, 0x3A].as_slice())];
        records.extend(vec![(kind::EXTERN_NAME, function.as_slice()); 20_000]);
        let error = links_of(&records, crate::MIN_MEMORY_BUDGET).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }
}
