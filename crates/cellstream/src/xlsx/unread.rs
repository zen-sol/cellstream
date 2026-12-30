//! What an xlsx holds and the Reader does not read (spec §6, §9.1; #835).

use std::io::{Read, Seek};

use super::cell_metadata::CellMetadata;
use super::corrupt;
use super::package::{
    CHART_NS, COMMENTS_REL, DRAWING_REL, INTL_MACROSHEET_REL, MACROSHEET_REL, MAIN_NS,
    PIVOT_TABLE_REL, SPREADSHEET_DRAWING_NS, TABLE_REL, VBA_PROJECT_REL,
};
use super::reader::{Relationships, relationships_part};
use crate::Result;
use crate::memory::{Charge, MemoryBudget};
use crate::unread::{UnreadContent, UnreadCounts, each_element};
use crate::xml_reader::{Element, xsd_boolean};
use crate::zip_source::ZipSource;

/// The namespace of what Excel 2010 added to the Worksheet part, in its
/// `<extLst>` ([MS-XLSX] 2.6): the rules that name another Sheet and the ones
/// of a newer kind.
pub(super) const X14_NS: &str = "http://schemas.microsoft.com/office/spreadsheetml/2009/9/main";
/// The namespace of the charts of Excel 2016 in a Drawing part, as Excel
/// writes them (`unread-contents-modern.xlsx`).
pub(super) const CHARTEX_NS: &str = "http://schemas.microsoft.com/office/drawing/2014/chartex";
/// The start of the built-in defined names ([ECMA-376-1] §18.2.5
/// definedName), those of the filters and of the print settings.
const BUILT_IN: &str = "_xlnm.";

/// Counts what the xlsx of the Workbook part `workbook` and of the Sheet
/// parts `sheets` holds and the Reader does not read.
///
/// # Errors
///
/// As [`each_element`], but for a part that is missing or broken, which is in
/// the counts.
pub(super) fn count<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    workbook: &str,
    sheets: &[Option<String>],
    metadata: &CellMetadata,
    budget: &mut MemoryBudget,
) -> Result<UnreadCounts> {
    let mut charges: [Charge; 4] = Default::default();
    let counts = count_parts(zip, workbook, sheets, metadata, &mut charges, budget);
    for charge in &mut charges {
        charge.clear(budget);
    }
    counts
}

fn count_parts<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    workbook: &str,
    sheets: &[Option<String>],
    metadata: &CellMetadata,
    charges: &mut [Charge; 4],
    budget: &mut MemoryBudget,
) -> Result<UnreadCounts> {
    let [sheets_charge, names_charge, parts_charge, images_charge] = charges;
    let mut counts = UnreadCounts::default();
    let read = each_element(zip, workbook, budget, |element, _| {
        if element.is(MAIN_NS, "definedName") && is_shown(element)? {
            counts.add(UnreadContent::DefinedName, 1);
        }
        Ok(true)
    });
    counts.keep_broken(read)?;
    let read = each_relationship(zip, workbook, budget, |kind, _, _| {
        // An xlsx has the macros of Excel 4 in Sheets of their own.
        if [VBA_PROJECT_REL, MACROSHEET_REL, INTL_MACROSHEET_REL].contains(&kind) {
            counts.add(UnreadContent::Macro, 1);
        }
        Ok(())
    });
    counts.keep_broken(read)?;
    let images = counts.keep_broken(metadata.images(zip, images_charge, budget))?;
    if sheets.contains(&None) {
        counts.keep_broken::<()>(Err(corrupt(
            &relationships_part(workbook),
            "the relationship of a Sheet to its part is missing or broken",
        )))?;
    }
    // Each part once, however many Sheets a broken file gives it to.
    let mut distinct: Vec<&str> = Vec::new();
    sheets_charge.reserve(&mut distinct, sheets.len(), budget)?;
    distinct.extend(sheets.iter().flatten().map(String::as_str));
    distinct.sort_unstable();
    distinct.dedup();
    // The Drawing and the Comments parts.
    let mut parts: Vec<String> = Vec::new();
    for sheet in distinct {
        let read = each_relationship(zip, sheet, budget, |kind, target, budget| {
            match kind {
                PIVOT_TABLE_REL => counts.add(UnreadContent::PivotTable, 1),
                TABLE_REL => counts.add(UnreadContent::Table, 1),
                DRAWING_REL | COMMENTS_REL => {
                    let Some(target) = target else {
                        return counts.keep_broken(Err(corrupt(
                            &relationships_part(sheet),
                            "a drawing or the comments are outside the package",
                        )));
                    };
                    names_charge.add(budget, target.len())?;
                    parts_charge.push(&mut parts, target.to_owned(), budget)?;
                }
                _ => {}
            }
            Ok(())
        });
        counts.keep_broken(read)?;
        count_sheet(zip, sheet, &images, &mut counts, budget)?;
    }
    parts.sort_unstable();
    parts.dedup();
    for part in &parts {
        let read = each_element(zip, part, budget, |element, _| {
            // [ECMA-376-1] §18.7.3 comment, §20.5.2.25 pic, §21.2.2.27 chart.
            if element.is(MAIN_NS, "comment") {
                counts.add(UnreadContent::Comment, 1);
            } else if element.is(SPREADSHEET_DRAWING_NS, "pic") {
                counts.add(UnreadContent::Image, 1);
            } else if element.is(CHART_NS, "chart") || element.is(CHARTEX_NS, "chart") {
                counts.add(UnreadContent::Chart, 1);
            } else {
                return Ok(true);
            }
            Ok(false)
        });
        counts.keep_broken(read)?;
    }
    Ok(counts)
}

/// Counts what the Sheet part `part` holds itself; `images` says by `vm - 1`
/// whether a Cell has an image in it.
fn count_sheet<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    part: &str,
    images: &[bool],
    counts: &mut UnreadCounts,
    budget: &mut MemoryBudget,
) -> Result<()> {
    // Excel 2010 extends a rule of `<cfRule>`, which then has an `<x14:id>`,
    // with an `<x14:cfRule>`; one without is a rule of its own ([MS-XLSX]
    // 2.6.27 CT_CfRule, `unread-contents-modern.xlsx`).
    let (mut rules, mut extended, mut extensions) = (0_u64, 0_u64, 0_u64);
    let read = each_element(zip, part, budget, |element, _| {
        if element.is(MAIN_NS, "sheetData") {
            // The rows are most of the part.
            return Ok(!images.is_empty());
        }
        // [ECMA-376-1] §18.3.1.4 c.
        if element.is(MAIN_NS, "c") {
            let vm = element.attribute(None, "vm")?;
            let at = vm.and_then(|vm| vm.trim().parse::<usize>().ok()?.checked_sub(1));
            if at.and_then(|at| images.get(at)) == Some(&true) {
                counts.add(UnreadContent::Image, 1);
            }
            return Ok(false);
        }
        // §18.3.1.32 dataValidation, §18.3.1.10 cfRule, §18.3.1.67 picture,
        // the background.
        if element.is(MAIN_NS, "dataValidation") || element.is(X14_NS, "dataValidation") {
            counts.add(UnreadContent::DataValidation, 1);
        } else if element.is(MAIN_NS, "picture") {
            counts.add(UnreadContent::Image, 1);
        } else if element.is(MAIN_NS, "cfRule") {
            rules += 1;
        } else if element.is(X14_NS, "id") {
            extended += 1;
        } else if element.is(X14_NS, "cfRule") {
            extensions += 1;
        }
        Ok(true)
    });
    counts.keep_broken(read)?;
    let rules = rules + extensions.saturating_sub(extended);
    counts.add(UnreadContent::ConditionalFormat, rules);
    Ok(())
}

/// Whether the user sees the name of `element`, a `<definedName>`, and it is
/// not a built-in one.
fn is_shown(element: &Element<'_>) -> Result<bool> {
    let hidden = element.attribute(None, "hidden")?;
    let name = element.attribute(None, "name")?.unwrap_or_default();
    let built_in = name
        .get(..BUILT_IN.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(BUILT_IN));
    Ok(!built_in && hidden.and_then(|hidden| xsd_boolean(&hidden)) != Some(true))
}

/// Calls `visit` with the type and the target of each relationship of the
/// part `source`; without a Relationships part it has none.
///
/// # Errors
///
/// `Corrupt` if that part is broken, `MemoryBudgetExceeded` if it does not
/// fit, `Io` if reading fails, and those of `visit`.
pub(super) fn each_relationship<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    source: &str,
    budget: &mut MemoryBudget,
    mut visit: impl FnMut(&str, Option<&str>, &mut MemoryBudget) -> Result<()>,
) -> Result<()> {
    let part = relationships_part(source);
    if !zip.has(&part) {
        return Ok(());
    }
    let relationships = Relationships::read(zip, &part, source, budget)?;
    let visited = relationships
        .iter()
        .try_for_each(|(kind, target)| visit(kind, target, budget));
    relationships.release(budget);
    visited
}
