//! Streaming Read of xlsx: the OPC package, the Workbook part and its
//! relationships ([ECMA-376-1] §12.3.23, [ECMA-376-2] §6.5; spec §9.1).

use std::fmt;
use std::io::{BufReader, Read, Seek};

use super::package::{MAIN_NS, PACKAGE_RELATIONSHIPS_NS, RELATIONSHIPS_NS};
use super::sst::decode_xstring;
use crate::memory::MemoryBudget;
use crate::reader::{SheetInfo, SheetSelector, SheetVisibility, find_sheet};
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{Error, ErrorKind, Format, Location, ReadOptions, Result};

/// The package Relationships part ([ECMA-376-2] §6.5.2.2).
const PACKAGE_RELATIONSHIPS: &str = "_rels/.rels";
/// The relationship to the Workbook part ([ECMA-376-1] §12.3.23), Transitional.
const OFFICE_DOCUMENT: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
/// The relationship to a Worksheet part ([ECMA-376-1] §12.3.24), Transitional.
const WORKSHEET: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
/// The start of every namespace and relationship type of Strict
/// ([ECMA-376-1] §12.3.23), which the v1 does not read (spec §9.1).
const STRICT: &str = "http://purl.oclc.org/ooxml/";
/// Bytes accounted for a relationship or a Sheet besides its strings.
const ENTRY_ESTIMATE: usize = 64;

/// Streaming Read of an xlsx Workbook, one Sheet at a time.
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{ReadOptions, SheetVisibility, WriteOptions};
///
/// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let file = writer.finish()?;
///
/// let mut reader = cellstream::xlsx::Reader::open(Cursor::new(file), ReadOptions::default())?;
/// let sheets = reader.sheets()?;
/// assert_eq!(sheets[0].name(), "Data");
/// assert_eq!(sheets[0].visibility(), SheetVisibility::Visible);
/// reader.select_sheet("data")?;
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Reader<R> {
    zip: ZipSource<R>,
    #[expect(dead_code, reason = "the rows use it from sub-part 4.15")]
    budget: MemoryBudget,
    sheets: Vec<SheetInfo>,
    /// The part of each Sheet, none when its relationship is broken.
    parts: Vec<Option<String>>,
    /// The Workbook uses the 1904 date system ([ECMA-376-1] §18.2.28).
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the rows read dates from sub-part 4.15")
    )]
    date1904: bool,
    /// The Sheet chosen with `select_sheet`.
    selected: Option<usize>,
    /// The error that made the Reader unusable (spec §8.2).
    poisoned: Option<Error>,
}

impl<R> fmt::Debug for Reader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Reader")
            .field("sheets", &self.sheets)
            .field("selected", &self.selected)
            .field("poisoned", &self.poisoned.is_some())
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> Reader<R> {
    /// Opens the xlsx Workbook in `source`: reads the package relationships,
    /// the Workbook part and its relationships.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, or a format
    ///   other than xlsx declared in `options`;
    /// - [`ErrorKind::UnsupportedFormat`] for an xlsx Strict Workbook;
    /// - [`ErrorKind::Corrupt`] for a ZIP or a part that cannot be read, or a
    ///   missing Workbook part or relationships;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the Sheets do not fit in the
    ///   Memory Budget;
    /// - [`ErrorKind::Io`] if reading the source fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6: the rows read temp_dir and raw_dates from sub-part 4.15"
    )]
    pub fn open(source: R, options: ReadOptions) -> Result<Self> {
        let mut budget = MemoryBudget::new(options.memory_budget)?;
        if let Some(format) = options.format
            && format != Format::Xlsx
        {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("the options declare {format:?}, not Xlsx"),
            ));
        }
        let mut zip = ZipSource::new(source)?;
        let package = Relationships::read(&mut zip, PACKAGE_RELATIONSHIPS, "", &mut budget)?;
        let workbook = package.office_document();
        package.release(&mut budget);
        let workbook = workbook?;
        // The Workbook part first, so that the error names it when both it
        // and its relationships are missing.
        if zip.entry(&workbook)?.is_none() {
            return Err(missing(&workbook));
        }
        let relationships = Relationships::read(
            &mut zip,
            &relationships_part(&workbook),
            &workbook,
            &mut budget,
        )?;
        let read = read_workbook(&mut zip, &workbook, &relationships, &mut budget);
        relationships.release(&mut budget);
        let WorkbookPart {
            sheets,
            parts,
            date1904,
        } = read?;
        Ok(Self {
            zip,
            budget,
            sheets,
            parts,
            date1904,
            selected: None,
            poisoned: None,
        })
    }

    /// The Sheets of the Workbook in their order: the worksheets only, also
    /// hidden ones (spec §9.0).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if an earlier error poisoned the Reader.
    pub fn sheets(&mut self) -> Result<&[SheetInfo]> {
        self.check_poisoned()?;
        Ok(&self.sheets)
    }

    /// Chooses the Sheet to read, by its 0-based index among
    /// [`sheets`](Self::sheets) or by its name: the exact name wins, then
    /// the first name equal regardless of case (spec §6).
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for no such Sheet, or if an earlier error
    ///   poisoned the Reader;
    /// - [`ErrorKind::Corrupt`] if the part of the Sheet is missing or
    ///   cannot be read;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<()> {
        self.check_poisoned()?;
        let index = find_sheet(&self.sheets, sheet.into())?;
        let opened = self.open_sheet(index);
        if let Err(error) = &opened
            && error.poisons()
        {
            self.poisoned = Some(error.share());
        }
        opened
    }

    fn open_sheet(&mut self, index: usize) -> Result<()> {
        let name = self.sheets.get(index).map_or("", SheetInfo::name);
        let at = Location::default().with_sheet(name);
        let part = self.parts.get(index).cloned().flatten().ok_or_else(|| {
            Error::new(
                ErrorKind::Corrupt,
                "the relationship of the Sheet to its part is missing or broken",
            )
            .with_location(at.clone())
        })?;
        let entry = self
            .zip
            .entry(&part)
            .map_err(|error| error.with_location(at.clone().with_part(&part)))?;
        if entry.is_none() {
            return Err(
                Error::new(ErrorKind::Corrupt, "the part of the Sheet is missing")
                    .with_location(at.with_part(&part)),
            );
        }
        self.selected = Some(index);
        Ok(())
    }

    fn check_poisoned(&self) -> Result<()> {
        match &self.poisoned {
            Some(error) => Err(error.poisoned_by()),
            None => Ok(()),
        }
    }
}

/// A relationship of a part ([ECMA-376-2] §6.5.3).
struct Relationship {
    id: String,
    kind: String,
    /// The target part, none for an external target or one outside the
    /// package.
    target: Option<String>,
}

/// The relationships of a part, sorted by id, accounted in the budget.
struct Relationships {
    list: Vec<Relationship>,
    reserved: usize,
}

impl Relationships {
    /// The relationships in the Relationships part `part`, whose source is
    /// `source` (empty for the package).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the part is missing or not well formed.
    fn read<R: Read + Seek>(
        zip: &mut ZipSource<R>,
        part: &str,
        source: &str,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut relationships = Self {
            list: Vec::new(),
            reserved: 0,
        };
        let read = relationships.fill(zip, part, source, budget);
        if let Err(error) = read {
            relationships.release(budget);
            return Err(error);
        }
        relationships.list.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(relationships)
    }

    fn fill<R: Read + Seek>(
        &mut self,
        zip: &mut ZipSource<R>,
        part: &str,
        source: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let entry = zip.entry(part)?.ok_or_else(|| missing(part))?;
        let mut xml = XmlReader::new(BufReader::new(entry), part);
        let read = self.parse(&mut xml, part, source, budget);
        xml.release(budget);
        read
    }

    fn parse<B: std::io::BufRead>(
        &mut self,
        xml: &mut XmlReader<B>,
        part: &str,
        source: &str,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let mut depth = 0_usize;
        loop {
            let found = match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    if depth == 1 && !element.is(PACKAGE_RELATIONSHIPS_NS, "Relationships") {
                        return Err(corrupt(part, "the root is not Relationships"));
                    }
                    if depth == 2 && element.is(PACKAGE_RELATIONSHIPS_NS, "Relationship") {
                        let id = element.attribute(None, "Id")?.map(String::from);
                        let kind = element.attribute(None, "Type")?.map(String::from);
                        let external = element
                            .attribute(None, "TargetMode")?
                            .is_some_and(|mode| mode == "External");
                        let target = element
                            .attribute(None, "Target")?
                            .filter(|_| !external)
                            .and_then(|target| resolve_target(source, &target));
                        id.zip(kind)
                            .map(|(id, kind)| Relationship { id, kind, target })
                    } else {
                        None
                    }
                }
                XmlEvent::End => {
                    depth = depth.saturating_sub(1);
                    None
                }
                XmlEvent::Eof => return Ok(()),
                XmlEvent::Text(_) | XmlEvent::Other => None,
            };
            if let Some(relationship) = found {
                let len = relationship.id.len()
                    + relationship.kind.len()
                    + relationship.target.as_ref().map_or(0, String::len)
                    + ENTRY_ESTIMATE;
                budget
                    .reserve(len)
                    .map_err(|error| error.with_location(Location::default().with_part(part)))?;
                self.reserved += len;
                self.list.push(relationship);
            }
        }
    }

    fn get(&self, id: &str) -> Option<&Relationship> {
        let at = self
            .list
            .binary_search_by(|relationship| relationship.id.as_str().cmp(id))
            .ok()?;
        self.list.get(at)
    }

    /// The Workbook part, the target of the `officeDocument` relationship
    /// ([ECMA-376-1] §12.3.23).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for Strict, [`ErrorKind::Corrupt`]
    /// if the relationship is missing.
    fn office_document(&self) -> Result<String> {
        if let Some(relationship) = self.list.iter().find(|r| r.kind == OFFICE_DOCUMENT) {
            return relationship.target.clone().ok_or_else(|| {
                corrupt(
                    PACKAGE_RELATIONSHIPS,
                    "the Workbook part is outside the package",
                )
            });
        }
        if self
            .list
            .iter()
            .any(|r| r.kind.starts_with(STRICT) && r.kind.ends_with("/officeDocument"))
        {
            return Err(strict());
        }
        Err(corrupt(
            PACKAGE_RELATIONSHIPS,
            "no relationship leads to the Workbook part",
        ))
    }

    fn release(self, budget: &mut MemoryBudget) {
        budget.release(self.reserved);
    }
}

/// What `workbook.xml` gives.
struct WorkbookPart {
    sheets: Vec<SheetInfo>,
    parts: Vec<Option<String>>,
    date1904: bool,
}

/// Reads the Workbook part `part` ([ECMA-376-1] §18.2): its worksheets with
/// their parts and the date system.
fn read_workbook<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    part: &str,
    relationships: &Relationships,
    budget: &mut MemoryBudget,
) -> Result<WorkbookPart> {
    let entry = zip.entry(part)?.ok_or_else(|| missing(part))?;
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let mut workbook = WorkbookPart {
        sheets: Vec::new(),
        parts: Vec::new(),
        date1904: false,
    };
    let mut reserved = 0;
    let read = parse_workbook(
        &mut xml,
        part,
        relationships,
        budget,
        &mut workbook,
        &mut reserved,
    );
    xml.release(budget);
    if let Err(error) = read {
        budget.release(reserved);
        return Err(error);
    }
    Ok(workbook)
}

fn parse_workbook<B: std::io::BufRead>(
    xml: &mut XmlReader<B>,
    part: &str,
    relationships: &Relationships,
    budget: &mut MemoryBudget,
    workbook: &mut WorkbookPart,
    reserved: &mut usize,
) -> Result<()> {
    let mut depth = 0_usize;
    let mut in_sheets = false;
    loop {
        let sheet = match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match depth {
                    1 if element.is(MAIN_NS, "workbook") => None,
                    1 if is_strict_workbook(&element) => return Err(strict()),
                    1 => return Err(corrupt(part, "the root is not a Transitional workbook")),
                    2 if element.is(MAIN_NS, "workbookPr") => {
                        // [ECMA-376-1] §18.2.28 date1904, an xsd:boolean.
                        if let Some(value) = element.attribute(None, "date1904")? {
                            workbook.date1904 = match value.trim() {
                                "true" | "1" => true,
                                "false" | "0" => false,
                                other => {
                                    return Err(corrupt(
                                        part,
                                        &format!("date1904 is {other:?}, not a boolean"),
                                    ));
                                }
                            };
                        }
                        None
                    }
                    2 => {
                        in_sheets = element.is(MAIN_NS, "sheets");
                        None
                    }
                    3 if in_sheets && element.is(MAIN_NS, "sheet") => {
                        // [ECMA-376-1] §18.2.19 sheet, §18.18.68 ST_SheetState.
                        let name = element
                            .attribute(None, "name")?
                            .ok_or_else(|| corrupt(part, "a Sheet has no name"))?;
                        let visibility = match element.attribute(None, "state")?.as_deref() {
                            Some("hidden") => SheetVisibility::Hidden,
                            Some("veryHidden") => SheetVisibility::VeryHidden,
                            _ => SheetVisibility::Visible,
                        };
                        let relationship = element
                            .attribute(Some(RELATIONSHIPS_NS), "id")?
                            .and_then(|id| relationships.get(&id));
                        match relationship {
                            Some(relationship) if relationship.kind != WORKSHEET => None,
                            _ => Some((
                                decode_xstring(&name).into_owned(),
                                visibility,
                                relationship.and_then(|r| r.target.clone()),
                            )),
                        }
                    }
                    _ => None,
                }
            }
            XmlEvent::End => {
                if depth == 2 {
                    in_sheets = false;
                }
                depth = depth.saturating_sub(1);
                None
            }
            XmlEvent::Eof => return Ok(()),
            XmlEvent::Text(_) | XmlEvent::Other => None,
        };
        if let Some((name, visibility, target)) = sheet {
            let len = name.len() + target.as_ref().map_or(0, String::len) + ENTRY_ESTIMATE;
            budget
                .reserve(len)
                .map_err(|error| error.with_location(Location::default().with_part(part)))?;
            *reserved += len;
            workbook.sheets.push(SheetInfo::new(name, visibility));
            workbook.parts.push(target);
        }
    }
}

/// Whether `element`, the root of the Workbook part, is a Strict workbook.
fn is_strict_workbook(element: &crate::xml_reader::Element<'_>) -> bool {
    element.is("http://purl.oclc.org/ooxml/spreadsheetml/main", "workbook")
}

/// The name of the Relationships part of the part `source` ([ECMA-376-2]
/// §6.5.2.3): `xl/workbook.xml` has `xl/_rels/workbook.xml.rels`.
fn relationships_part(source: &str) -> String {
    match source.rsplit_once('/') {
        Some((folder, name)) => format!("{folder}/_rels/{name}.rels"),
        None => format!("_rels/{source}.rels"),
    }
}

/// The part that `target` names, relative to the folder of the part
/// `source` unless it starts with `/` ([ECMA-376-2] §6.4, §6.5.2), with
/// `\` read as `/` (spec §9.1); none if `..` leaves the package.
fn resolve_target(source: &str, target: &str) -> Option<String> {
    let target = target.replace('\\', "/");
    let mut segments: Vec<&str> = Vec::new();
    if !target.starts_with('/') {
        segments.extend(source.split('/'));
        // The source part itself is not a folder.
        segments.pop();
    }
    for segment in target.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                segments.pop()?;
            }
            other => segments.push(other),
        }
    }
    Some(segments.join("/"))
}

/// The error for the missing part `part`.
fn missing(part: &str) -> Error {
    Error::new(ErrorKind::Corrupt, "a part of the package is missing")
        .with_location(Location::default().with_part(part))
}

/// An [`ErrorKind::Corrupt`] error on the part `part`.
fn corrupt(part: &str, why: &str) -> Error {
    Error::new(ErrorKind::Corrupt, format!("the xlsx is broken: {why}"))
        .with_location(Location::default().with_part(part))
}

/// The error for an xlsx Strict Workbook (spec §9.1).
fn strict() -> Error {
    Error::new(
        ErrorKind::UnsupportedFormat,
        "the Workbook is xlsx Strict, which cellstream does not read",
    )
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::io::{Cursor, Write};

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;

    const PACKAGE_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const TYPES: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    fn zip(parts: &[(&str, String)]) -> Cursor<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in parts {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        let mut file = zip.finish().unwrap();
        file.set_position(0);
        file
    }

    /// A Relationships part: (id, type after the Transitional prefix or a
    /// whole URI, target).
    fn rels(relationships: &[(&str, &str, &str)]) -> String {
        let mut xml = format!("<Relationships xmlns=\"{PACKAGE_NS}\">");
        for (id, kind, target) in relationships {
            let kind = if kind.contains(':') {
                (*kind).to_owned()
            } else {
                format!("{TYPES}/{kind}")
            };
            let _ = write!(
                xml,
                "<Relationship Id=\"{id}\" Type=\"{kind}\" Target=\"{target}\"/>"
            );
        }
        xml + "</Relationships>"
    }

    fn workbook(inside: &str) -> String {
        format!("<workbook xmlns=\"{MAIN_NS}\" xmlns:r=\"{TYPES}\">{inside}</workbook>")
    }

    /// A package with `sheets` (the `<sheet>` elements), the workbook
    /// relationships `relationships` and the parts `more`.
    fn package(
        sheets: &str,
        relationships: &[(&str, &str, &str)],
        more: &[(&str, &str)],
    ) -> Cursor<Vec<u8>> {
        let mut parts = vec![
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            (
                "xl/workbook.xml",
                workbook(&format!("<sheets>{sheets}</sheets>")),
            ),
            ("xl/_rels/workbook.xml.rels", rels(relationships)),
        ];
        parts.extend(more.iter().map(|(name, xml)| (*name, (*xml).to_owned())));
        zip(&parts)
    }

    fn open(source: Cursor<Vec<u8>>) -> Result<crate::Reader<Cursor<Vec<u8>>>> {
        crate::Reader::open(source, ReadOptions::default())
    }

    fn names(reader: &mut crate::Reader<Cursor<Vec<u8>>>) -> Vec<(String, SheetVisibility)> {
        reader
            .sheets()
            .unwrap()
            .iter()
            .map(|sheet| (sheet.name().to_owned(), sheet.visibility()))
            .collect()
    }

    // Spec §9.0; [ECMA-376-1] §18.2.19, §18.18.68: the worksheets in the
    // order of the file, with their visibility; a chartsheet, a dialogsheet
    // and a macro sheet are not Sheets.
    #[test]
    fn sheets_are_the_worksheets_in_order() {
        let source = package(
            "<sheet name=\"B\" sheetId=\"1\" r:id=\"rId2\"/>\
             <sheet name=\"Chart\" sheetId=\"2\" r:id=\"rId3\"/>\
             <sheet name=\"A_x0031_\" sheetId=\"3\" state=\"hidden\" r:id=\"rId1\"/>\
             <sheet name=\"Dialog\" sheetId=\"4\" r:id=\"rId4\"/>\
             <sheet name=\"C\" sheetId=\"5\" state=\"veryHidden\" r:id=\"rId5\"/>\
             <sheet name=\"Macro\" sheetId=\"6\" r:id=\"rId6\"/>\
             <sheet name=\"D\" sheetId=\"7\" state=\"shown\" r:id=\"rId7\"/>",
            &[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                ("rId2", "worksheet", "worksheets/sheet2.xml"),
                ("rId3", "chartsheet", "chartsheets/sheet1.xml"),
                ("rId4", "dialogsheet", "dialogsheets/sheet1.xml"),
                ("rId5", "worksheet", "worksheets/sheet3.xml"),
                (
                    "rId6",
                    "http://schemas.microsoft.com/office/2006/relationships/xlMacrosheet",
                    "macrosheets/sheet1.xml",
                ),
                ("rId7", "worksheet", "worksheets/sheet4.xml"),
            ],
            &[],
        );
        let mut reader = open(source).unwrap();
        assert_eq!(reader.format(), Format::Xlsx);
        assert_eq!(
            names(&mut reader),
            [
                ("B".to_owned(), SheetVisibility::Visible),
                ("A1".to_owned(), SheetVisibility::Hidden),
                ("C".to_owned(), SheetVisibility::VeryHidden),
                ("D".to_owned(), SheetVisibility::Visible),
            ]
        );
    }

    fn date1904(inside: &str) -> Result<bool> {
        let source = zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            ("xl/workbook.xml", workbook(inside)),
            ("xl/_rels/workbook.xml.rels", rels(&[])),
        ]);
        Reader::open(source, ReadOptions::default()).map(|reader| reader.date1904)
    }

    // [ECMA-376-1] §18.2.28: date1904 is an xsd:boolean, false by default;
    // a value that is not a boolean is a broken file (spec §9.1).
    #[test]
    fn the_date_system_comes_from_workbook_pr() {
        assert!(!date1904("").unwrap());
        assert!(!date1904("<workbookPr/>").unwrap());
        assert!(date1904("<workbookPr date1904=\"1\"/>").unwrap());
        assert!(date1904("<workbookPr date1904=\" true \"/>").unwrap());
        assert!(!date1904("<workbookPr date1904=\"false\"/>").unwrap());
        let error = date1904("<workbookPr date1904=\"yes\"/>").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("xl/workbook.xml"));
    }

    // Spec §9.1, [ECMA-376-2] §6.4, §6.5.2: targets are relative to the
    // folder of the source part, or absolute; `\`, `.`, `..`, case and
    // percent-encoding are tolerated.
    #[test]
    fn targets_resolve_against_the_source_part() {
        let source = package(
            "<sheet name=\"1\" r:id=\"rId1\"/><sheet name=\"2\" r:id=\"rId2\"/>\
             <sheet name=\"3\" r:id=\"rId3\"/><sheet name=\"4\" r:id=\"rId4\"/>",
            &[
                ("rId1", "worksheet", "/xl/worksheets/sheet1.xml"),
                ("rId2", "worksheet", "worksheets\\Sheet2.XML"),
                ("rId3", "worksheet", "./a/../../xl/worksheets/sheet3.xml"),
                ("rId4", "worksheet", "worksheets/sheet%204.xml"),
            ],
            &[
                ("xl/worksheets/sheet1.xml", "<worksheet/>"),
                ("xl/worksheets/sheet2.xml", "<worksheet/>"),
                ("xl/worksheets/sheet3.xml", "<worksheet/>"),
                ("xl/worksheets/sheet 4.xml", "<worksheet/>"),
            ],
        );
        let mut reader = open(source).unwrap();
        for index in 0..4 {
            reader.select_sheet(index).unwrap();
        }
        assert_eq!(
            resolve_target("", "/xl/workbook.xml").as_deref(),
            Some("xl/workbook.xml")
        );
        assert_eq!(resolve_target("xl/workbook.xml", "../../x.xml"), None);
        assert_eq!(
            relationships_part("xl/workbook.xml"),
            "xl/_rels/workbook.xml.rels"
        );
        assert_eq!(relationships_part("book.xml"), "_rels/book.xml.rels");
    }

    // Spec §6: the exact name wins, then the first name equal regardless of
    // case; by index only the Sheets of `sheets()` count; no match is a
    // usage error that does not poison.
    #[test]
    fn sheets_are_selected_by_index_or_name() {
        let source = package(
            "<sheet name=\"data\" r:id=\"rId1\"/><sheet name=\"Data\" r:id=\"rId2\"/>\
             <sheet name=\"Ärger\" r:id=\"rId3\"/>",
            &[
                ("rId1", "worksheet", "worksheets/sheet1.xml"),
                ("rId2", "worksheet", "worksheets/sheet2.xml"),
                ("rId3", "worksheet", "worksheets/sheet3.xml"),
            ],
            &[
                ("xl/worksheets/sheet1.xml", "<worksheet/>"),
                ("xl/worksheets/sheet2.xml", "<worksheet/>"),
                ("xl/worksheets/sheet3.xml", "<worksheet/>"),
            ],
        );
        let crate::Reader::Xlsx(mut reader) = open(source).unwrap();
        reader.select_sheet("Data").unwrap();
        assert_eq!(reader.selected, Some(1));
        reader.select_sheet("DATA").unwrap();
        assert_eq!(reader.selected, Some(0));
        reader.select_sheet("ärger").unwrap();
        assert_eq!(reader.selected, Some(2));
        reader.select_sheet(2).unwrap();
        for wrong in [SheetSelector::Index(3), SheetSelector::Name("nope")] {
            let error = reader.select_sheet(wrong).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage);
        }
        reader.select_sheet(0).unwrap();
    }

    fn open_error(source: Cursor<Vec<u8>>) -> Error {
        open(source).err().unwrap()
    }

    // Spec §9.1: the package relationships, the Workbook part and its
    // relationships are needed to open; a Sheet without a name is broken.
    #[test]
    fn missing_workbook_parts_are_corrupt_when_opening() {
        let workbook_xml = workbook("<sheets/>");
        let cases = [
            (vec![], "_rels/.rels"),
            (
                vec![("_rels/.rels", rels(&[("rId1", "styles", "x.xml")]))],
                "_rels/.rels",
            ),
            (
                vec![(
                    "_rels/.rels",
                    rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                )],
                "xl/workbook.xml",
            ),
            (
                vec![
                    (
                        "_rels/.rels",
                        rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                    ),
                    ("xl/workbook.xml", workbook_xml.clone()),
                ],
                "xl/_rels/workbook.xml.rels",
            ),
            (
                vec![
                    (
                        "_rels/.rels",
                        rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                    ),
                    (
                        "xl/workbook.xml",
                        workbook("<sheets><sheet r:id=\"rId1\"/></sheets>"),
                    ),
                    ("xl/_rels/workbook.xml.rels", rels(&[])),
                ],
                "xl/workbook.xml",
            ),
            (
                vec![
                    (
                        "_rels/.rels",
                        rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
                    ),
                    ("xl/workbook.xml", "<book/>".to_owned()),
                    ("xl/_rels/workbook.xml.rels", rels(&[])),
                ],
                "xl/workbook.xml",
            ),
        ];
        for (mut parts, part) in cases {
            parts.push(("[Content_Types].xml", "<Types/>".to_owned()));
            let error = open_error(zip(&parts));
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{part}");
            assert_eq!(error.location().part(), Some(part));
        }
    }

    // Spec §8.2, §9.1: a missing Sheet part, a broken relationship and an
    // external target are Corrupt in `select_sheet`, which poisons the
    // Reader; the other Sheets are still listed when opening.
    #[test]
    fn a_missing_sheet_part_is_corrupt_when_selected() {
        let sheets = "<sheet name=\"ok\" r:id=\"rId1\"/><sheet name=\"gone\" r:id=\"rId2\"/>\
                      <sheet name=\"no id\"/><sheet name=\"wrong id\" r:id=\"rId9\"/>\
                      <sheet name=\"far\" r:id=\"rId3\"/>";
        let relationships = [
            ("rId1", "worksheet", "worksheets/sheet1.xml"),
            ("rId2", "worksheet", "worksheets/sheet2.xml"),
            (
                "rId3",
                "worksheet",
                "https://example.com/sheet.xml\" TargetMode=\"External",
            ),
        ];
        for broken in 1..5 {
            let source = package(
                sheets,
                &relationships,
                &[("xl/worksheets/sheet1.xml", "<worksheet/>")],
            );
            let mut reader = open(source).unwrap();
            assert_eq!(reader.sheets().unwrap().len(), 5);
            reader.select_sheet(0).unwrap();
            let error = reader.select_sheet(broken).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{broken}");
            assert!(error.location().sheet().is_some());
            assert_eq!(reader.sheets().unwrap_err().kind(), ErrorKind::Usage);
            assert_eq!(reader.select_sheet(0).unwrap_err().kind(), ErrorKind::Usage);
        }
    }

    // Spec §9.1: xlsx Strict is recognised from the relationship type or the
    // namespace of the Workbook part, and refused.
    #[test]
    fn strict_is_unsupported() {
        let strict_rel = "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";
        let by_relationship = zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", strict_rel, "xl/workbook.xml")]),
            ),
        ]);
        assert_eq!(
            open_error(by_relationship).kind(),
            ErrorKind::UnsupportedFormat
        );
        let by_namespace = zip(&[
            ("[Content_Types].xml", "<Types/>".to_owned()),
            (
                "_rels/.rels",
                rels(&[("rId1", "officeDocument", "xl/workbook.xml")]),
            ),
            (
                "xl/workbook.xml",
                "<workbook xmlns=\"http://purl.oclc.org/ooxml/spreadsheetml/main\"/>".to_owned(),
            ),
            ("xl/_rels/workbook.xml.rels", rels(&[])),
        ]);
        assert_eq!(
            open_error(by_namespace).kind(),
            ErrorKind::UnsupportedFormat
        );
    }

    // Spec §6: the options of `xlsx::Reader::open` cannot declare another
    // format.
    #[test]
    fn another_declared_format_is_a_usage_error() {
        let source = package("", &[], &[]);
        let options = ReadOptions::default().format(Format::Xls);
        assert_eq!(
            Reader::open(source, options).err().unwrap().kind(),
            ErrorKind::Usage
        );
    }

    // Spec §10.1, CONTRIBUTING: the Sheets grow with the file, so they count
    // in the Memory Budget.
    #[test]
    fn the_sheets_count_in_the_memory_budget() {
        let name = "n".repeat(1000);
        let mut sheets = String::new();
        for i in 0..2000 {
            let _ = write!(sheets, "<sheet name=\"{name}{i}\" r:id=\"rId1\"/>");
        }
        let source = package(
            &sheets,
            &[("rId1", "worksheet", "worksheets/sheet1.xml")],
            &[],
        );
        let options = ReadOptions::default().memory_budget(MemoryBudget::MIN);
        let error = crate::Reader::open(source, options).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(error.location().part(), Some("xl/workbook.xml"));
    }
}
