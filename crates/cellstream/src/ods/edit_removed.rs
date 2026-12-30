//! What goes with the Sheets that the Editor removes from an ods (spec §9.6):
//! their tables, what `content.xml` says of them elsewhere, and the parts that
//! only they lead to.

use std::collections::BTreeSet;
use std::io::BufRead;

use super::decrypt::MANIFEST;
use super::edit_names::{Content, FORM_NS};
use super::meta::META;
use super::settings::SETTINGS;
use super::sheet::{TABLE_DEPTH, open_formula};
use super::styles::STYLES;
use super::unread::folder;
use super::{CONTENT, ENTRY_ESTIMATE, OFFICE_NS, TABLE_NS, XLINK_NS};
use crate::formula::{Renamed, addresses_cite_only_gone, formula_cites_only_gone};
use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::{GoneNames, Renames};
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_source::part_key;
use crate::{Error, ErrorKind, Result};

/// The parts that no Sheet has for itself, whatever leads to them.
const OF_ALL: [&str; 6] = [CONTENT, STYLES, SETTINGS, META, MANIFEST, "mimetype"];

/// What goes with the removed Sheets; nothing if the file has none of them.
#[derive(Debug, Default)]
pub(super) struct Removal {
    /// The places of their tables.
    tables: BTreeSet<usize>,
    /// The styles and the data validations that the other Sheets use.
    styles: BTreeSet<String>,
    validations: BTreeSet<String>,
    pub(super) parts: GoneParts,
}

/// The parts that only the removed Sheets lead to.
#[derive(Debug, Default)]
pub(super) struct GoneParts {
    /// The paths in the package that the removed Sheets cite, and those that
    /// all the rest cites, by [`part_key`].
    of_gone: BTreeSet<Vec<u8>>,
    of_kept: BTreeSet<Vec<u8>>,
}

impl GoneParts {
    /// Whether there can be any.
    pub(super) fn is_empty(&self) -> bool {
        self.of_gone.is_empty()
    }

    /// Whether `path`, of a part or of a folder, goes.
    pub(super) fn has(&self, path: &str) -> bool {
        let key = part_key(folder(path));
        // The path, or a folder that it is in.
        let is_in = |paths: &BTreeSet<Vec<u8>>| {
            let ends = key.iter().enumerate().filter(|(_, byte)| **byte == b'/');
            let mut ends = ends.map(|(end, _)| end).chain([key.len()]);
            ends.any(|end| key.get(..end).is_some_and(|path| paths.contains(path)))
        };
        let of_all = OF_ALL.iter().any(|part| part_key(part) == key);
        is_in(&self.of_gone) && !is_in(&self.of_kept) && !of_all
    }

    /// Keeps what `element`, of a removed Sheet or not, leads to.
    fn take(
        &mut self,
        element: &Element<'_>,
        of_gone: bool,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let paths = if of_gone {
            &mut self.of_gone
        } else {
            &mut self.of_kept
        };
        // ODF 1.4 Part 3 §19.916, §19.279: the two with the path of a part.
        let wanted = [(Some(XLINK_NS), "href"), (Some(FORM_NS), "image-data")];
        for found in element.attributes(wanted)? {
            let path = element.value(found.as_ref())?.unwrap_or_default();
            let key = part_key(folder(&path));
            if !key.is_empty() && !paths.contains(&key) {
                charge.add(budget, key.len() + ENTRY_ESTIMATE)?;
                paths.insert(key);
            }
        }
        Ok(())
    }

    /// Keeps what the part of `xml`, which is of no Sheet, leads to.
    ///
    /// # Errors
    ///
    /// Those of [`XmlReader::next`].
    pub(super) fn read_kept<B: BufRead>(
        &mut self,
        mut xml: XmlReader<B>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => self.take(&element, false, charge, budget)?,
                XmlEvent::Eof => break,
                XmlEvent::End | XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
        xml.release(budget);
        Ok(())
    }
}

impl Removal {
    /// Reads from the `content.xml` of `xml`, with `content`, what goes with
    /// the Sheets whose tables were at the places `gone`, and the defined names
    /// that go. All is counted in `charge`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::EditRefused`] for a Workbook with tracked changes, and
    /// those of [`XmlReader::next`].
    pub(super) fn read<B: BufRead>(
        mut xml: XmlReader<B>,
        content: &Content,
        renames: &Renames,
        gone: &BTreeSet<usize>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<(Self, GoneNames)> {
        let mut names = GoneNames::default();
        let mut removal = Self {
            // The new ones have no table yet.
            tables: gone.range(..content.count).copied().collect(),
            ..Self::default()
        };
        if removal.tables.is_empty() {
            xml.release(budget);
            return Ok((removal, names));
        }
        let (mut depth, mut tables, mut in_spreadsheet) = (0_usize, 0_usize, false);
        // The place of the open table, and whether it goes.
        let mut table = None::<(usize, bool)>;
        let mut tracked = false;
        loop {
            match xml.next(budget)? {
                XmlEvent::Start(element) => {
                    depth += 1;
                    if depth == 3 {
                        in_spreadsheet = element.is(OFFICE_NS, "spreadsheet");
                    }
                    if depth == TABLE_DEPTH && in_spreadsheet {
                        tracked = element.is(TABLE_NS, "tracked-changes");
                        if element.is(TABLE_NS, "table") {
                            table = Some((tables, removal.tables.contains(&tables)));
                            tables += 1;
                        }
                    } else if depth == TABLE_DEPTH + 1 && tracked {
                        // Part 3 §9.9.2: a change cites its Sheet by the place.
                        let why = "no Sheet can be removed: the Workbook has tracked changes, \
                                   which cite the Sheets";
                        return Err(Error::new(ErrorKind::EditRefused, why).at_part(CONTENT));
                    }
                    let of_gone = table.is_some_and(|(_, goes)| goes);
                    removal.parts.take(&element, of_gone, charge, budget)?;
                    if of_gone {
                        continue;
                    }
                    if table.is_some() {
                        removal.take_used(&element, charge, budget)?;
                    }
                    let is_name = ["named-range", "named-expression", "database-range"];
                    // Deeper are those of a document in this one.
                    if in_spreadsheet
                        && depth <= TABLE_DEPTH + 2
                        && is_name.iter().any(|name| element.is(TABLE_NS, name))
                        && let Some(name) = element.attribute(Some(TABLE_NS), "name")?
                    {
                        let goes = goes_whole(&element, content, renames)?;
                        charge.add(budget, GoneNames::estimate(&name))?;
                        names.push(&name, table.map(|(place, _)| place), goes);
                    }
                }
                XmlEvent::End => {
                    if depth == TABLE_DEPTH {
                        (table, tracked) = (None, false);
                    }
                    depth = depth.saturating_sub(1);
                }
                XmlEvent::Eof => break,
                XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        }
        xml.release(budget);
        Ok((removal, names))
    }

    /// Keeps the styles and the validation that `element`, of a Sheet that
    /// stays, uses.
    fn take_used(
        &mut self,
        element: &Element<'_>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let wanted = [
            "style-name",
            "default-cell-style-name",
            "content-validation-name",
        ];
        let found = element.attributes(wanted.map(|name| (Some(TABLE_NS), name)))?;
        for (at, found) in found.iter().enumerate() {
            let used = if at == 2 {
                &mut self.validations
            } else {
                &mut self.styles
            };
            if let Some(name) = element.value(found.as_ref())?
                && !used.contains(&*name)
            {
                charge.add(budget, name.len() + ENTRY_ESTIMATE)?;
                used.insert(name.into_owned());
            }
        }
        Ok(())
    }

    /// Whether the table at the place `table` goes.
    pub(super) fn has_table(&self, table: usize) -> bool {
        self.tables.contains(&table)
    }

    /// Whether a Sheet that stays uses the style `name`.
    pub(super) fn uses_style(&self, name: &str) -> bool {
        self.styles.contains(name)
    }

    /// Whether `element`, at `depth` in the `office:spreadsheet` and in no
    /// removed table, goes with a Sheet.
    pub(super) fn has(
        &self,
        element: &Element<'_>,
        depth: usize,
        content: &Content,
        renames: &Renames,
    ) -> Result<bool> {
        if self.tables.is_empty() {
            return Ok(false);
        }
        // One without a rule is not valid (Part 3 §9.4.4).
        if depth == TABLE_DEPTH && element.is(TABLE_NS, "content-validations") {
            return Ok(self.validations.is_empty());
        }
        if depth == TABLE_DEPTH + 1 && element.is(TABLE_NS, "content-validation") {
            let name = element.attribute(Some(TABLE_NS), "name")?;
            return Ok(name.is_none_or(|name| !self.validations.contains(&*name)));
        }
        goes_whole(element, content, renames)
    }
}

/// Whether `element`, of `content.xml`, is about removed Sheets alone: a name
/// that cites only them, or what stands on one.
fn goes_whole(element: &Element<'_>, content: &Content, renames: &Renames) -> Result<bool> {
    let place = [
        ("named-range", "cell-range-address"),
        ("named-expression", "expression"),
        ("database-range", "target-range-address"),
        ("data-pilot-table", "target-range-address"),
        ("label-range", "data-cell-range-address"),
        ("consolidation", "target-cell-address"),
    ];
    let place = place.iter().find(|(name, _)| element.is(TABLE_NS, name));
    let Some((name, place)) = place else {
        return Ok(false);
    };
    let Some(text) = element.attribute(Some(TABLE_NS), place)? else {
        return Ok(false);
    };
    let of = Renamed {
        renames,
        known: 0,
        sheet: None,
    };
    // One that cannot be read is refused later, if it may cite a Sheet.
    Ok(if *name == "named-expression" {
        let is_name = |name: &str| content.is_defined(name);
        open_formula(element, &text)
            .is_some_and(|body| formula_cites_only_gone(body, of, is_name) == Ok(true))
    } else {
        addresses_cite_only_gone(&text, of) == Ok(true)
    })
}
