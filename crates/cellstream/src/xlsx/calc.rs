//! The Workbook part of an edited xlsx whose Cached Results are taken away:
//! it computes again when it opens (spec §9.6).

use std::io::{BufRead, Write};

use super::corrupt;
use super::package::{
    CALC_FEATURE_NAMES, CALC_FEATURES_NS, CALC_FEATURES_URI, MAIN_NS, push_calc_features,
    push_calc_features_ext, push_feature,
};
use super::rewrite::Part;
use crate::Result;
use crate::memory::MemoryBudget;
use crate::xml_reader::{Element, XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;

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
}

impl Has {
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
/// `fullCalcOnLoad` in automatic mode and, with `features`, the calculation
/// features of `LET` and `LAMBDA` that it does not have.
#[expect(
    clippy::too_many_lines,
    reason = "one loop over the elements of the part reads best whole"
)]
pub(super) fn workbook<B: BufRead, W: Write>(
    mut xml: XmlReader<B, true>,
    zip: &mut ZipArchive<W>,
    name: &str,
    features: bool,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut out = Part::start(zip, name)?;
    let mut has = Has::default();
    let mut depth = 0_usize;
    // Which of the three elements of the features is open.
    let (mut in_list, mut in_ext) = (false, false);
    // The prefix of the open `calcFeatures`.
    let mut in_features = None::<String>;
    // The end tag of an empty element that takes a new one.
    let mut end = None::<String>;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                let mut before = String::new();
                let mut new_tag = None;
                if depth == 1 {
                    if !element.is(MAIN_NS, "workbook") {
                        return Err(corrupt(name, "the root is not workbook"));
                    }
                    let prefix = element.name().strip_suffix("workbook");
                    prefix.unwrap_or_default().clone_into(&mut has.prefix);
                } else if depth == 2 {
                    if element.is(MAIN_NS, "calcPr") {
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
                    if element.is(MAIN_NS, "extLst") {
                        (has.features, in_list) = (depth, true);
                        new_tag = open(&element, features, &mut end)?;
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
