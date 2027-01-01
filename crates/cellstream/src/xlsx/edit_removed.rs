//! What goes with the Sheets that the Editor removes from an xlsx (spec §9.6):
//! their parts, their defined names and the pivot caches that only they use.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufReader, Read, Seek};

use super::edit_names::cites_gone;
use super::package::{MAIN_NS, RELATIONSHIPS_NS, TABLE_REL, VBA_PROJECT_REL};
use super::reader::{Relationships, relationships_part};
use super::unread::each_relationship;
use super::xstring::decode_xstring;
use crate::formula::{Given, Holder, cites_only_gone};
use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::{GoneNames, Renames};
use crate::unread::each_element;
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_source::{ZipSource, missing, part_key};
use crate::{Error, ErrorKind, Result, SheetKind};

/// The relationship to a Pivot Table Cache Definition part ([ECMA-376-1]
/// §12.3.12), Transitional.
const PIVOT_CACHE_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/pivotCacheDefinition";
/// The relationship to the Shared Workbook Revision Headers part
/// ([ECMA-376-1] §12.3.16), Transitional.
const REVISIONS_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/revisionHeaders";
/// How the relationships of a Sheet to its slicers and timelines end ([MS-XLSX]
/// 2.1.5, 2.1.8): the year before is not always the one of the specification.
const SLICER_RELS: [&str; 2] = ["/relationships/slicer", "/relationships/timeline"];

/// Estimated bytes of an entry of the sets besides its text.
const ENTRY_ESTIMATE: usize = 64;

/// A removed Sheet that the file has.
#[derive(Debug)]
pub(super) struct GoneSheet {
    /// `None` for a broken relationship.
    pub(super) part: Option<String>,
    pub(super) kind: SheetKind,
}

/// The removed Sheets, by their number: the place of a Sheet among the
/// `<sheet>` of the file, where the new ones come after the others, in order.
#[derive(Debug, Default)]
pub(super) struct GoneSheets {
    /// Those of the file.
    pub(super) of_file: BTreeMap<usize, GoneSheet>,
    /// All of them.
    pub(super) numbers: BTreeSet<usize>,
}

impl GoneSheets {
    /// The place in the end of the Sheet numbered `number`; `None` for a
    /// removed one.
    pub(super) fn place(&self, number: usize) -> Option<usize> {
        let left = || number - self.numbers.range(..number).count();
        (!self.numbers.contains(&number)).then(left)
    }
}

/// What goes with them, and the names that go with deleted Cells.
#[derive(Debug, Default)]
pub(super) struct Removal {
    /// The keys of the parts, their Relationships parts too.
    parts: HashSet<Vec<u8>>,
    /// The ids of the relationships of the Workbook part.
    pub(super) relationships: HashSet<String>,
    /// The places of the `definedName`.
    pub(super) names: BTreeSet<usize>,
    /// There is no other `definedName`, or no other `pivotCache`.
    pub(super) no_names: bool,
    pub(super) no_caches: bool,
    /// The `sheetId` of the Sheets.
    pub(super) sheet_ids: BTreeSet<u32>,
    /// The `id` of the tables.
    pub(super) table_ids: BTreeSet<u32>,
    /// The `id` of the columns deleted from the tables that stay, each after
    /// that of its table.
    pub(super) columns: BTreeSet<(u32, u32)>,
    /// The file opens on one of the Sheets.
    pub(super) active: bool,
    /// The ids of the links and of the tables that go with deleted Cells, by
    /// the key of the Relationships part.
    pub(super) links: HashMap<Vec<u8>, HashSet<String>>,
    /// Those of what the shapes over deleted Cells show, in the same way.
    pub(super) shown: HashMap<Vec<u8>, HashSet<String>>,
    /// The new `ref` of the pivot tables that moved, by the key of the part.
    pub(super) pivots: HashMap<Vec<u8>, String>,
    /// The keys of the parts of the tables, which followed the Cells already.
    pub(super) tables: HashSet<Vec<u8>>,
}

/// The parts met from some others, and what the walk says of them.
#[derive(Default)]
struct Reached {
    keys: HashSet<Vec<u8>>,
    tables: Vec<String>,
    /// A slicer or a timeline is met.
    slicers: bool,
}

/// The package that a [`Removal`] is read from.
pub(super) struct Package<'a, R> {
    pub(super) zip: &'a mut ZipSource<R>,
    /// The Workbook part.
    pub(super) workbook: &'a str,
    /// The parts of the Sheets that stay.
    pub(super) kept: &'a [Option<String>],
}

impl Removal {
    /// Whether the part of the key `key` goes.
    pub(super) fn has(&self, key: &[u8]) -> bool {
        self.parts.contains(key)
    }

    /// Whether a part goes.
    pub(super) fn has_parts(&self) -> bool {
        !self.parts.is_empty()
    }

    /// What goes from `package` with the Sheets `gone` and the Cells deleted by
    /// `renames`, to which the names that go are also added, and with the
    /// tables in the parts `tables`, deleted with their Cells. All is counted
    /// in `charge`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a Workbook with macros or that is
    /// shared, and for slicers or timelines of the Sheets,
    /// [`ErrorKind::Corrupt`] for a part that cannot be read,
    /// [`ErrorKind::MemoryBudgetExceeded`] and [`ErrorKind::Io`].
    pub(super) fn read<R: Read + Seek>(
        package: &mut Package<'_, R>,
        (gone, tables): (&GoneSheets, &[&str]),
        renames: &mut Renames,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Self> {
        let mut removal = Self::default();
        for table in tables {
            removal.take_table(package, table, &mut renames.gone_names, charge, budget)?;
            let mut take = |part: &str, budget: &mut MemoryBudget| {
                charge.add(budget, 2 * (part.len() + ENTRY_ESTIMATE))?;
                removal.parts.insert(part_key(&relationships_part(part)));
                removal.parts.insert(part_key(part));
                Ok(())
            };
            take(table, budget)?;
            // Its query, which is of no other.
            each_relationship(package.zip, table, budget, |_, target, budget| {
                target.map_or(Ok(()), |target| take(target, budget))
            })?;
        }
        if gone.of_file.is_empty() {
            // The deleted Cells take their names with them.
            if !renames.moves.is_empty() {
                removal.read_workbook(package, gone, renames, charge, budget)?;
            }
            return Ok(removal);
        }
        let mut refused = None;
        each_relationship(package.zip, package.workbook, budget, |kind, _, _| {
            refused = refused.or(match kind {
                VBA_PROJECT_REL => Some("has macros, whose project keeps a module for each Sheet"),
                REVISIONS_REL => Some("is shared, and the history of its changes cites the Sheets"),
                _ => None,
            });
            Ok(())
        })?;
        if let Some(why) = refused {
            let why = format!("no Sheet can be removed: the Workbook {why}");
            return Err(Error::new(ErrorKind::EditRefused, why).at_part(package.workbook));
        }
        let tables = removal.find_parts(package, gone, charge, budget)?;
        removal.find_relationships(package, charge, budget)?;
        for table in &tables {
            removal.take_table(package, table, &mut renames.gone_names, charge, budget)?;
        }
        removal.read_workbook(package, gone, renames, charge, budget)?;
        Ok(removal)
    }

    /// Finds the parts that only the Sheets `gone` lead to, and gives the
    /// tables among them.
    fn find_parts<R: Read + Seek>(
        &mut self,
        package: &mut Package<'_, R>,
        gone: &GoneSheets,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Vec<String>> {
        let kept: HashSet<_> = package.kept.iter().flatten().map(|p| part_key(p)).collect();
        let sheets = gone.of_file.values().filter_map(|sheet| sheet.part.clone());
        let sheets: Vec<_> = sheets
            .filter(|part| !kept.contains(&part_key(part)))
            .collect();
        let starts: HashSet<_> = sheets.iter().map(|part| part_key(part)).collect();
        let of_gone = reach(package, sheets, |_, _, _| false, charge, budget)?;
        let workbook = part_key(package.workbook);
        // What the Workbook part alone leads to there goes too.
        let cut = |source: &[u8], kind: &str, key: &Vec<u8>| {
            source == workbook
                && (starts.contains(key) || kind == PIVOT_CACHE_REL && of_gone.keys.contains(key))
        };
        let of_kept = reach(package, vec![String::new()], cut, charge, budget)?;
        let left = |part: &String| !of_kept.keys.contains(&part_key(part));
        if of_gone.slicers {
            let why = "a removed Sheet has slicers or timelines, which cellstream cannot remove";
            let part = package.workbook;
            return Err(Error::new(ErrorKind::EditRefused, why).at_part(part));
        }
        let of_file = package.zip.names().map(str::to_owned);
        // A Sheet may have a part that the archive lacks.
        for name in of_file.chain(gone.of_file.values().filter_map(|sheet| sheet.part.clone())) {
            let key = part_key(&name);
            if of_gone.keys.contains(&key) && left(&name) {
                self.parts.insert(part_key(&relationships_part(&name)));
                self.parts.insert(key);
            }
        }
        Ok(of_gone.tables.into_iter().filter(left).collect())
    }

    /// Takes the relationships `ids` of the Drawing part `drawing`, which only
    /// the shapes that go with deleted Cells have, and the parts that only they
    /// lead to, such as a chart.
    ///
    /// # Errors
    ///
    /// Those of [`read`](Self::read) for a part.
    pub(super) fn take_shown<R: Read + Seek>(
        &mut self,
        package: &mut Package<'_, R>,
        (drawing, ids): (&str, HashSet<String>),
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let part = relationships_part(drawing);
        if ids.is_empty() || !package.zip.has(&part) {
            return Ok(());
        }
        let found = Relationships::read(package.zip, &part, drawing, budget)?;
        let (gone, kept): (Vec<_>, Vec<_>) = found
            .ids()
            .filter_map(|(id, target)| Some((id, target?)))
            .partition(|(id, _)| ids.contains(*id));
        let kept: HashSet<_> = kept.iter().map(|(_, part)| part_key(part)).collect();
        let starts = gone.iter().map(|(_, part)| (*part).to_owned());
        let starts: Vec<_> = starts
            .filter(|part| !kept.contains(&part_key(part)))
            .collect();
        found.release(budget);
        let bytes = ids.iter().map(|id| 2 * id.len() + ENTRY_ESTIMATE);
        charge.add(budget, part.len() + bytes.sum::<usize>())?;
        self.shown.insert(part_key(&part), ids);
        if starts.is_empty() {
            return Ok(());
        }
        let cuts: HashSet<_> = starts.iter().map(|part| part_key(part)).collect();
        let of_gone = reach(package, starts, |_, _, _| false, charge, budget)?;
        let source = part_key(drawing);
        let cut = |from: &[u8], _: &str, key: &Vec<u8>| from == source && cuts.contains(key);
        let of_kept = reach(package, vec![String::new()], cut, charge, budget)?;
        for name in package.zip.names() {
            let key = part_key(name);
            if of_gone.keys.contains(&key) && !of_kept.keys.contains(&key) {
                self.parts.insert(part_key(&relationships_part(name)));
                self.parts.insert(key);
            }
        }
        Ok(())
    }

    /// Finds the relationships of the Workbook part that lead to the parts
    /// that go.
    fn find_relationships<R: Read + Seek>(
        &mut self,
        package: &mut Package<'_, R>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let part = relationships_part(package.workbook);
        let found = Relationships::read(package.zip, &part, package.workbook, budget)?;
        for (id, target) in found.ids() {
            if target.is_some_and(|target| self.parts.contains(&part_key(target))) {
                charge.add(budget, id.len() + ENTRY_ESTIMATE)?;
                self.relationships.insert(id.to_owned());
            }
        }
        found.release(budget);
        Ok(())
    }

    /// Takes the names and the id of the table in the part `part` ([ECMA-376-1]
    /// §18.5.1.2).
    fn take_table<R: Read + Seek>(
        &mut self,
        package: &mut Package<'_, R>,
        part: &str,
        names: &mut GoneNames,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        each_element(package.zip, part, budget, |element, budget| {
            if element.is(MAIN_NS, "table") {
                for name in ["displayName", "name"] {
                    if let Some(name) = element.attribute(None, name)? {
                        charge.add(budget, GoneNames::estimate(&name))?;
                        names.push(&decode_xstring(&name), None, true);
                    }
                }
                let id = element.attribute(None, "id")?;
                self.table_ids
                    .extend(id.and_then(|id| id.trim().parse::<u32>().ok()));
            }
            Ok(false)
        })
    }

    /// Finds what goes in the Workbook part.
    fn read_workbook<R: Read + Seek>(
        &mut self,
        package: &mut Package<'_, R>,
        gone: &GoneSheets,
        renames: &mut Renames,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let part = package.workbook;
        let entry = package.zip.entry(part)?.ok_or_else(|| missing(part))?;
        let mut xml = XmlReader::new(BufReader::new(entry), part);
        let mut texts = Charge::default();
        let (mut depth, mut tabs, mut names, mut caches) = (0_usize, 0_usize, 0_usize, 0_usize);
        let mut active_tab = None;
        // The defined name being read, the Sheet it is of and its text.
        let mut open = None::<(String, Option<usize>, String)>;
        self.no_caches = true;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    let id = element.attribute(Some(RELATIONSHIPS_NS), "id")?;
                    let goes = id.is_some_and(|id| self.relationships.contains(&*id));
                    if depth == 3 && element.is(MAIN_NS, "sheet") {
                        if gone.numbers.contains(&tabs) {
                            let id = element.attribute(None, "sheetId")?;
                            self.sheet_ids
                                .extend(id.and_then(|id| id.trim().parse::<u32>().ok()));
                            charge.add(budget, ENTRY_ESTIMATE)?;
                        }
                        tabs += 1;
                    } else if depth == 3 && element.is(MAIN_NS, "pivotCache") {
                        caches += 1;
                        self.no_caches &= goes;
                    } else if goes {
                        // What it is for is not known.
                        return Err(cites_gone().at_part(part));
                    }
                    if depth == 3 && element.is(MAIN_NS, "workbookView") {
                        let tab = element.attribute(None, "activeTab")?;
                        let tab = tab.and_then(|tab| tab.trim().parse::<usize>().ok());
                        active_tab.get_or_insert(tab.unwrap_or(0));
                    } else if depth == 3 && element.is(MAIN_NS, "definedName") {
                        let name = element.attribute(None, "name")?.unwrap_or_default();
                        let sheet = element.attribute(None, "localSheetId")?;
                        let sheet = sheet.and_then(|sheet| sheet.trim().parse().ok());
                        open = Some((decode_xstring(&name).into_owned(), sheet, String::new()));
                    }
                }
                XmlEvent::Text(piece) => {
                    if let Some((_, _, text)) = &mut open {
                        texts.push_str(text, &piece, budget)?;
                    }
                }
                XmlEvent::End => {
                    depth = depth.saturating_sub(1);
                    if let Some((name, sheet, text)) = open.take_if(|_| depth == 2) {
                        let of_gone = sheet.is_some_and(|sheet| gone.numbers.contains(&sheet));
                        // One that cannot be read is refused later, if it may
                        // cite a removed Sheet or Cells that moved.
                        let given = Given {
                            renames,
                            names: 0,
                            moves: 0,
                            sheet,
                            holder: Holder::of_name(&name),
                        };
                        let text = decode_xstring(&text);
                        let goes = of_gone || cites_only_gone(&text, &given).unwrap_or(false);
                        if goes {
                            self.names.insert(names);
                        }
                        // The others cannot use the name of a removed Sheet.
                        if !of_gone && (goes || sheet.is_some()) {
                            renames.gone_names.push(&name, sheet, goes);
                        }
                        charge.add(budget, GoneNames::estimate(&name))?;
                        texts.clear(budget);
                        names += 1;
                    }
                }
                XmlEvent::Eof => break,
                XmlEvent::Other => {}
            }
        }
        xml.release(budget);
        self.no_names = self.names.len() == names;
        self.no_caches &= caches > 0;
        // One past the end opens the first Sheet that is visible (spec §9.1).
        let active = active_tab.unwrap_or(0);
        self.active = gone.numbers.contains(&active) && active < tabs;
        Ok(())
    }
}

/// The parts that the relationships from those of `starts` lead to, themselves
/// too, but through those that are `cut`, by the key of the part that has them,
/// their type and the key of their target.
fn reach<R: Read + Seek>(
    package: &mut Package<'_, R>,
    starts: Vec<String>,
    cut: impl Fn(&[u8], &str, &Vec<u8>) -> bool,
    charge: &mut Charge,
    budget: &mut MemoryBudget,
) -> Result<Reached> {
    let mut found = Reached::default();
    found.keys.extend(starts.iter().map(|part| part_key(part)));
    let mut left = starts;
    while let Some(part) = left.pop() {
        let source = part_key(&part);
        each_relationship(package.zip, &part, budget, |kind, target, budget| {
            let lower = kind.to_ascii_lowercase();
            found.slicers |= SLICER_RELS.iter().any(|slicer| lower.ends_with(slicer));
            let Some(target) = target else {
                return Ok(());
            };
            let key = part_key(target);
            if cut(&source, kind, &key) || found.keys.contains(&key) {
                return Ok(());
            }
            charge.add(budget, 3 * target.len() + ENTRY_ESTIMATE)?;
            if kind == TABLE_REL {
                found.tables.push(target.to_owned());
            }
            found.keys.insert(key);
            left.push(target.to_owned());
            Ok(())
        })?;
    }
    Ok(found)
}
