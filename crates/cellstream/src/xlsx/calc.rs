//! The Workbook part of an edited xlsx whose Cached Results are taken away:
//! it computes again when it opens, lists the new Sheets and not the removed
//! ones (spec §9.6).

use std::collections::BTreeSet;
use std::io::{BufRead, Write};

use super::corrupt;
use super::edit_removed::{GoneSheets, Removal};
use super::package::{
    CALC_FEATURE_NAMES, CALC_FEATURES_NS, CALC_FEATURES_URI, MAIN_NS, RELATIONSHIPS_NS,
    push_calc_features, push_calc_features_ext, push_feature, push_sheet,
};
use super::rewrite::Part;
use crate::memory::MemoryBudget;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::{Error, Result, SheetInfo};

/// What changes in the Workbook part.
pub(super) struct WorkbookEdit<'a> {
    /// It has a Formula, so it computes again when it opens.
    pub(super) calculate: bool,
    /// It takes the calculation features of `LET` and `LAMBDA`.
    pub(super) features: bool,
    /// The new Sheets, each with its number and the id of its relationship.
    pub(super) sheets: Vec<(usize, &'a SheetInfo, &'a str)>,
    /// The namespace of those ids.
    pub(super) relationships: &'static str,
    /// The number of the Sheet it opens on, if it changes.
    pub(super) active: Option<usize>,
    /// How many `<sheet>` the part has.
    pub(super) tabs: usize,
    /// The Sheets that go, and what goes with them.
    pub(super) gone: &'a GoneSheets,
    pub(super) removal: &'a Removal,
    /// The number of the first Sheet that is visible, of those that stay.
    pub(super) first_visible: usize,
}

impl WorkbookEdit<'_> {
    /// Whether nothing is to be written.
    pub(super) fn is_empty(&self) -> bool {
        !self.calculate
            && self.sheets.is_empty()
            && self.gone.of_file.is_empty()
            && self.removal.names.is_empty()
    }

    /// The `activeTab` of a Workbook that opens on the Sheet numbered
    /// `number`, or on the first visible one if it goes.
    fn tab(&self, number: usize) -> usize {
        let place = self.gone.place(number);
        let place = place.or_else(|| self.gone.place(self.first_visible));
        place.unwrap_or(0)
    }

    /// The attributes that change in `view`, a `workbookView`, the `first` or
    /// not.
    fn view(&self, view: &Element<'_>, first: bool) -> Result<Vec<(&'static str, String)>> {
        let number = |name| {
            let old = view.attribute(None, name)?;
            Ok::<_, Error>(old.and_then(|old| old.trim().parse::<usize>().ok()))
        };
        let gone = self.gone.of_file.len();
        let left = self.tabs - gone + self.sheets.len();
        let mut set = Vec::new();
        let old = number("activeTab")?;
        let new = match (self.active.filter(|_| first), old.unwrap_or(0)) {
            (Some(active), _) => Some(self.tab(active)),
            (None, tab) if tab < self.tabs => Some(self.tab(tab)),
            // One past the end, which opens the first Sheet (spec §9.1), does
            // not come to mean a new one.
            (None, tab) => (tab < left).then_some(0),
        };
        if let Some(new) = new.filter(|new| *new != old.unwrap_or(0)) {
            set.push(("activeTab", new.to_string()));
        }
        // The first tab shown in the bar: the next one takes its place.
        if let Some(old) = number("firstSheet")?.filter(|_| gone > 0) {
            let before = self.gone.of_file.range(..old).count();
            let new = (old - before).min(left.saturating_sub(1));
            if new != old {
                set.push(("firstSheet", new.to_string()));
            }
        }
        Ok(set)
    }

    /// The attributes that change in `element`, a `definedName` of a Sheet
    /// that comes after a removed one.
    fn local(&self, element: &Element<'_>) -> Result<Vec<(&'static str, String)>> {
        let old = element.attribute(None, "localSheetId")?;
        let old = old.and_then(|old| old.trim().parse::<usize>().ok());
        let new = old.and_then(|old| self.gone.place(old));
        let new = new.filter(|new| old != Some(*new));
        Ok(new
            .map(|new| ("localSheetId", new.to_string()))
            .into_iter()
            .collect())
    }
}

/// The start tag of `element` with the attributes `set`, if there are any.
fn with(element: &Element<'_>, set: &[(&str, String)]) -> Result<Option<String>> {
    if set.is_empty() {
        return Ok(None);
    }
    let set: Vec<_> = set.iter().map(|(name, value)| (*name, &**value)).collect();
    let mut tag = element.start_tag(&[], &set)?;
    if element.is_self_closing() {
        tag.insert(tag.len() - 1, '/');
    }
    Ok(Some(tag))
}

/// The last `sheetId` that Excel takes ([MS-OI29500] 2.1.578).
const MAX_SHEET_ID: usize = 65_534;

/// The children of `workbook` that come after `calcPr` ([ECMA-376-1]
/// §18.2.27).
const AFTER_CALC_PR: [&str; 9] = [
    "oleSize",
    "customWorkbookViews",
    "pivotCaches",
    "smartTagPr",
    "smartTagTypes",
    "webPublishing",
    "fileRecoveryPr",
    "webPublishObjects",
    "extLst",
];

/// What the part has, and takes if it lacks it.
#[derive(Default)]
struct Has {
    /// The prefix of the root, which the new elements take.
    prefix: String,
    calc_pr: bool,
    /// The depth of the deepest met of `extLst` (2), its `ext` of the
    /// calculation features (3) and the `calcFeatures` in it (4).
    features: usize,
    names: [bool; CALC_FEATURE_NAMES.len()],
    /// A `workbookView` that says the active Sheet, the first.
    view: bool,
    /// The `sheetId` of the Sheets.
    ids: BTreeSet<usize>,
    /// The new Sheets are written.
    sheets: bool,
    /// The `<sheet>` met, and the `definedName`.
    tabs: usize,
    defined: usize,
    /// The `sheetId` of the first Sheet that is visible.
    visible: String,
}

impl Has {
    /// The `<sheet>` of the new Sheets of `edit`, each with a `sheetId` past
    /// those met, as in Excel, or the first free one if there is none.
    fn new_sheets(&mut self, edit: &WorkbookEdit<'_>) -> String {
        self.sheets = true;
        let mut xml = String::new();
        for &(number, sheet, relationship) in &edit.sheets {
            let next = self.ids.last().map_or(1, |last| last.saturating_add(1));
            let next = Some(next).filter(|next| *next <= MAX_SHEET_ID);
            let id = next.or_else(|| (1..=MAX_SHEET_ID).find(|id| !self.ids.contains(id)));
            let id = id.unwrap_or(MAX_SHEET_ID);
            self.ids.insert(id);
            if number == edit.first_visible {
                self.visible = id.to_string();
            }
            let info = (sheet.name(), sheet.visibility());
            push_sheet(&mut xml, &self.prefix, info, id, relationship);
            // The root may bind another prefix, or none.
            xml.extend([" xmlns:r=\"", edit.relationships, "\"/>"]);
        }
        xml
    }

    /// `bookViews`, if the part has passed its place without one and the
    /// Workbook does not open on the first Sheet but on that of `edit`.
    fn views(&mut self, edit: &WorkbookEdit<'_>) -> String {
        let active = edit.active.map(|active| edit.tab(active));
        let active = active.or_else(|| Some(edit.tab(0)).filter(|tab| *tab > 0));
        let active = active.filter(|_| !std::mem::replace(&mut self.view, true));
        let p = &self.prefix;
        active.map_or(String::new(), |active| {
            format!("<{p}bookViews><{p}workbookView activeTab=\"{active}\"/></{p}bookViews>")
        })
    }

    /// `calcPr`, if the part has passed its place without one. Without
    /// `calcMode` the calculation is automatic ([ECMA-376-1] §18.2.2).
    fn calc_pr(&mut self) -> String {
        if std::mem::replace(&mut self.calc_pr, true) {
            return String::new();
        }
        format!("<{}calcPr fullCalcOnLoad=\"1\"/>", self.prefix)
    }
}

/// Writes to the entry `name` of `zip` the Workbook part read by `xml`, with
/// the changes of `edit`: `fullCalcOnLoad` in automatic mode, the calculation
/// features that it does not have, the new Sheets after the others and the
/// Sheet it opens on, that of its first window (spec §9.1).
#[expect(
    clippy::too_many_lines,
    reason = "one loop over the elements of the part reads best whole"
)]
pub(super) fn workbook<B: BufRead, W: Write>(
    mut xml: XmlReader<B, true>,
    zip: &mut ZipArchive<W>,
    name: &str,
    edit: &WorkbookEdit<'_>,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let features = edit.features;
    let mut out = Part::start(zip, name)?;
    let mut has = Has {
        // Not needed is as there already.
        calc_pr: !edit.calculate,
        ..Has::default()
    };
    let mut depth = 0_usize;
    let (mut in_views, mut in_sheets) = (false, false);
    // Which of the three elements of the features is open.
    let (mut in_list, mut in_ext) = (false, false);
    // The prefix of the open `calcFeatures`.
    let mut in_features = None::<String>;
    // The end tag of an empty element that takes a new one.
    let mut end = None::<String>;
    // The depth of the open element that goes.
    let mut skipped = None::<usize>;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(_) if skipped.is_some() => depth += 1,
            XmlEvent::End if skipped.is_some() => {
                skipped.take_if(|open| *open == depth);
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Text(_) | XmlEvent::Other if skipped.is_some() => {}
            XmlEvent::Start(element) => {
                depth += 1;
                let mut before = String::new();
                let mut new_tag = None;
                let mut goes = false;
                if depth == 1 {
                    if !element.is(MAIN_NS, "workbook") {
                        return Err(corrupt(name, "the root is not workbook"));
                    }
                    let prefix = element.name().strip_suffix("workbook");
                    prefix.unwrap_or_default().clone_into(&mut has.prefix);
                } else if depth == 2 {
                    in_views = element.is(MAIN_NS, "bookViews");
                    in_sheets = element.is(MAIN_NS, "sheets");
                    if in_sheets {
                        before = has.views(edit);
                        new_tag = open(&element, !edit.sheets.is_empty(), &mut end)?;
                    } else if edit.calculate && element.is(MAIN_NS, "calcPr") {
                        has.calc_pr = true;
                        let set = [("fullCalcOnLoad", "1")];
                        let mut tag = element.start_tag(&["calcMode"], &set)?;
                        if element.is_self_closing() {
                            tag.insert(tag.len() - 1, '/');
                        }
                        new_tag = Some(tag);
                    } else if AFTER_CALC_PR.iter().any(|next| element.is(MAIN_NS, next)) {
                        before = has.calc_pr();
                    }
                    let removal = edit.removal;
                    goes = element.is(MAIN_NS, "definedNames") && removal.no_names
                        || element.is(MAIN_NS, "pivotCaches") && removal.no_caches;
                    if element.is(MAIN_NS, "extLst") {
                        (has.features, in_list) = (depth, true);
                        new_tag = open(&element, features, &mut end)?;
                    }
                } else if depth == 3 && in_views && element.is(MAIN_NS, "workbookView") {
                    let first = !std::mem::replace(&mut has.view, true);
                    new_tag = with(&element, &edit.view(&element, first)?)?;
                } else if depth == 3 && in_sheets && element.is(MAIN_NS, "sheet") {
                    let id = element.attribute(None, "sheetId")?;
                    let id = id.and_then(|id| id.trim().parse::<usize>().ok());
                    has.ids.extend(id);
                    if has.tabs == edit.first_visible {
                        has.visible = id.map_or(String::new(), |id| id.to_string());
                    }
                    goes = edit.gone.numbers.contains(&has.tabs);
                    has.tabs += 1;
                } else if depth == 3 && element.is(MAIN_NS, "definedName") {
                    goes = edit.removal.names.contains(&has.defined);
                    has.defined += 1;
                    new_tag = with(&element, &edit.local(&element)?)?;
                } else if depth == 3 && element.is(MAIN_NS, "pivotCache") {
                    let id = element.attribute(Some(RELATIONSHIPS_NS), "id")?;
                    goes = id.is_some_and(|id| edit.removal.relationships.contains(&*id));
                } else if depth == 3 && element.is(MAIN_NS, "customWorkbookView") {
                    let id = element.attribute(None, "activeSheetId")?;
                    let id = id.and_then(|id| id.trim().parse().ok());
                    if id.is_some_and(|id| edit.removal.sheet_ids.contains(&id)) {
                        let visible = [("activeSheetId", has.visible.clone())];
                        new_tag = with(&element, &visible)?;
                    }
                } else if depth == 3 && in_list && element.is(MAIN_NS, "ext") {
                    let uri = element.attribute(None, "uri")?;
                    if uri.is_some_and(|uri| uri.eq_ignore_ascii_case(CALC_FEATURES_URI)) {
                        (has.features, in_ext) = (depth, true);
                        new_tag = open(&element, features, &mut end)?;
                    }
                } else if depth == 4 && in_ext && element.is(CALC_FEATURES_NS, "calcFeatures") {
                    has.features = depth;
                    let prefix = element.name().strip_suffix("calcFeatures");
                    in_features = Some(prefix.unwrap_or_default().to_owned());
                    new_tag = open(&element, features, &mut end)?;
                } else if depth == 5
                    && in_features.is_some()
                    && element.is(CALC_FEATURES_NS, "feature")
                    && let Some(found) = element.attribute(None, "name")?
                {
                    for (name, has) in CALC_FEATURE_NAMES.iter().zip(&mut has.names) {
                        *has |= found == *name;
                    }
                }
                out.write(before.as_bytes())?;
                match new_tag {
                    _ if goes => skipped = Some(depth),
                    Some(tag) => out.write(tag.as_bytes())?,
                    None => out.write(xml.raw())?,
                }
            }
            XmlEvent::End => {
                let closed = depth;
                depth = depth.saturating_sub(1);
                let mut new = String::new();
                match closed {
                    4 => {
                        if let Some(prefix) = in_features.take()
                            && features
                        {
                            for (name, has) in CALC_FEATURE_NAMES.iter().zip(has.names) {
                                if !has {
                                    push_feature(&mut new, &prefix, name);
                                }
                            }
                        }
                    }
                    3 if std::mem::take(&mut in_ext) => {
                        if features && has.features < 4 {
                            push_calc_features(&mut new, true);
                        }
                    }
                    2 if std::mem::take(&mut in_sheets) && !has.sheets => {
                        new = has.new_sheets(edit);
                    }
                    2 if std::mem::take(&mut in_list) => {
                        if features && has.features < 3 {
                            push_calc_features_ext(&mut new, &has.prefix);
                        }
                    }
                    1 => {
                        new = has.calc_pr();
                        if features && has.features < 2 {
                            let p = &has.prefix;
                            new.extend(["<", p, "extLst>"]);
                            push_calc_features_ext(&mut new, p);
                            new.extend(["</", p, "extLst>"]);
                        }
                    }
                    _ => {}
                }
                out.write(new.as_bytes())?;
                match end.take() {
                    Some(end) => out.write(end.as_bytes())?,
                    None => out.write(xml.raw())?,
                }
            }
            XmlEvent::Eof => {
                out.write(xml.raw())?;
                break;
            }
            XmlEvent::Text(_) | XmlEvent::Other => out.write(xml.raw())?,
        }
    }
    let changes_sheets = !(edit.sheets.is_empty() && edit.gone.of_file.is_empty());
    if changes_sheets && !has.sheets {
        return Err(corrupt(name, "the part has no sheets"));
    }
    xml.release(budget);
    out.finish()
}

/// The start tag that takes the place of an empty `element` which may take
/// new children, and its `end`.
fn open(element: &Element<'_>, takes: bool, end: &mut Option<String>) -> Result<Option<String>> {
    if !(takes && element.is_self_closing()) {
        return Ok(None);
    }
    *end = Some(format!("</{}>", element.name()));
    element.start_tag(&[], &[]).map(Some)
}
