//! What an ods holds and the Reader does not read (spec §6, §9.3; #835).

use std::collections::HashMap;
use std::io::{Read, Seek};

use super::decrypt::MANIFEST;
use super::{
    CALCEXT_NS, CONTENT, DRAW_NS, MANIFEST_NS, OFFICE_NS, STYLE_NS, TABLE_NS, TEXT_NS, XLINK_NS,
};
use crate::Result;
use crate::memory::{Charge, MemoryBudget};
use crate::unread::{UnreadContent, UnreadCounts, each_element};
use crate::xml_reader::Element;
use crate::zip_source::ZipSource;

/// The media type of a chart (ODF 1.4 Part 3 Appendix C).
pub(super) const CHART: &str = "application/vnd.oasis.opendocument.chart";
/// The rules of `LibreOffice` that ODF has no `style:map` for.
const OTHER_RULES: [&str; 4] = ["color-scale", "data-bar", "icon-set", "date-is"];
/// The start of the names that `LibreOffice` gives to the filters without
/// one, and to the built-in names of an xls or an xlsx.
pub(super) const ANONYMOUS: &str = "__Anonymous_Sheet_DB__";
const BUILT_IN: &str = "Excel_BuiltIn_";
/// The names that Excel gives to the print settings.
const PRINT_SETTINGS: [&str; 2] = ["Print_Area", "Print_Titles"];

/// Counts what the ods in `zip` holds and the Reader does not read.
///
/// # Errors
///
/// As [`each_element`], but for a part that is missing or broken, which is in
/// the counts.
pub(super) fn count<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    budget: &mut MemoryBudget,
) -> Result<UnreadCounts> {
    let mut charges: [Charge; 2] = Default::default();
    let counts = count_parts(zip, &mut charges, budget);
    for charge in &mut charges {
        charge.clear(budget);
    }
    counts
}

#[expect(
    clippy::zero_sized_map_values,
    reason = "`Charge::insert` accounts the table of a `HashMap`"
)]
fn count_parts<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    [charts_charge, maps_charge]: &mut [Charge; 2],
    budget: &mut MemoryBudget,
) -> Result<UnreadCounts> {
    let mut counts = UnreadCounts::default();
    if zip.names().any(is_macro) {
        counts.add(UnreadContent::Macro, 1);
    }
    // ODF 1.4 Part 2 §4.3 manifest:file-entry: the folders of the charts.
    let mut charts: HashMap<String, ()> = HashMap::new();
    let read = each_element(zip, MANIFEST, budget, |element, budget| {
        if element.is(MANIFEST_NS, "file-entry")
            && element
                .attribute(Some(MANIFEST_NS), "media-type")?
                .as_deref()
                == Some(CHART)
            && let Some(path) = element.attribute(Some(MANIFEST_NS), "full-path")?
        {
            let path = folder(&path).to_owned();
            charts_charge.add(budget, path.len())?;
            charts_charge.insert(&mut charts, path, (), budget)?;
        }
        Ok(true)
    });
    counts.keep_broken(read)?;
    // Whether the frame open now has shown nothing yet: of its images and
    // objects the application shows the first (Part 3 §10.4.2).
    let mut empty_frame = false;
    // The rules with a condition: LibreOffice writes each one both as a
    // `style:map` of every cell style of its range (§16.3) and on its own.
    let mut maps: HashMap<String, ()> = HashMap::new();
    let mut conditions = 0_u64;
    let read = each_element(zip, CONTENT, budget, |element, budget| {
        // Most of the part, first.
        if element.is(TABLE_NS, "table-cell")
            || element.is(TEXT_NS, "p")
            || element.is(TABLE_NS, "table-row")
        {
            return Ok(true);
        }
        if element.is(DRAW_NS, "frame") {
            empty_frame = true;
        } else if element.is(DRAW_NS, "image") {
            if std::mem::take(&mut empty_frame) {
                counts.add(UnreadContent::Image, 1);
            }
        } else if element.is(DRAW_NS, "object") || element.is(DRAW_NS, "object-ole") {
            let path = element.attribute(Some(XLINK_NS), "href")?;
            if std::mem::take(&mut empty_frame)
                && path.is_some_and(|path| charts.contains_key(folder(&path)))
            {
                counts.add(UnreadContent::Chart, 1);
            }
        } else if element.is(STYLE_NS, "map") {
            if let Some(map) = rule_of(element)?
                && !maps.contains_key(&map)
            {
                maps_charge.add(budget, map.len())?;
                maps_charge.insert(&mut maps, map, (), budget)?;
            }
        } else if element.is(CALCEXT_NS, "condition") {
            conditions += 1;
        } else if OTHER_RULES.iter().any(|rule| element.is(CALCEXT_NS, rule)) {
            counts.add(UnreadContent::ConditionalFormat, 1);
        } else if element.is(OFFICE_NS, "annotation") {
            counts.add(UnreadContent::Comment, 1);
        } else if element.is(TABLE_NS, "content-validation") {
            counts.add(UnreadContent::DataValidation, 1);
        } else if element.is(TABLE_NS, "data-pilot-table") {
            counts.add(UnreadContent::PivotTable, 1);
        } else if element.is(TABLE_NS, "database-range") {
            // §9.4.15: without a name it is a filter.
            let name = element.attribute(Some(TABLE_NS), "name")?;
            if name.is_some_and(|name| !name.starts_with(ANONYMOUS)) {
                counts.add(UnreadContent::Table, 1);
            }
        } else if (element.is(TABLE_NS, "named-range") || element.is(TABLE_NS, "named-expression"))
            && is_shown(element)?
        {
            counts.add(UnreadContent::DefinedName, 1);
        }
        Ok(true)
    });
    counts.keep_broken(read)?;
    let maps = u64::try_from(maps.len()).unwrap_or(u64::MAX);
    counts.add(UnreadContent::ConditionalFormat, maps.max(conditions));
    Ok(counts)
}

/// Whether the entry `name` of the package is a module of macros: the
/// `script-lc.xml` and the `script-lb.xml` of `LibreOffice` list the
/// libraries, also the ones without modules.
fn is_macro(name: &str) -> bool {
    let list = name.ends_with("/script-lc.xml") || name.ends_with("/script-lb.xml");
    (name.starts_with("Basic/") || name.starts_with("Scripts/")) && !name.ends_with('/') && !list
}

/// The folder that `path` names, of the manifest or of an object: `Object 1`
/// for `Object 1/` and `./Object 1`.
pub(super) fn folder(path: &str) -> &str {
    let path = path.strip_prefix("./").unwrap_or(path);
    path.strip_suffix('/').unwrap_or(path)
}

/// The rule of conditional formatting of `element`, a `style:map`, as a text
/// that tells it from the others; `None` for a map of a data style, whose
/// condition is on `value()` (§16.3).
fn rule_of(element: &Element<'_>) -> Result<Option<String>> {
    let condition = element
        .attribute(Some(STYLE_NS), "condition")?
        .unwrap_or_default();
    if condition.trim_start().starts_with("value()") {
        return Ok(None);
    }
    let style = element.attribute(Some(STYLE_NS), "apply-style-name")?;
    let base = element.attribute(Some(STYLE_NS), "base-cell-address")?;
    Ok(Some(format!(
        "{condition}\n{}\n{}",
        style.unwrap_or_default(),
        base.unwrap_or_default()
    )))
}

/// Whether the user sees the name of `element`, a `table:named-range` or a
/// `table:named-expression`, and it is not of a filter or a print setting.
fn is_shown(element: &Element<'_>) -> Result<bool> {
    let name = element
        .attribute(Some(TABLE_NS), "name")?
        .unwrap_or_default();
    // A value of LibreOffice for §19.704 table:range-usable-as.
    let hidden = element
        .attribute(Some(TABLE_NS), "range-usable-as")?
        .is_some_and(|usable| {
            usable
                .split_ascii_whitespace()
                .any(|usage| usage == "hidden")
        });
    Ok(!hidden && !name.starts_with(BUILT_IN) && !PRINT_SETTINGS.contains(&&*name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::budget;
    use crate::zip_source::tests::zip;

    /// What a package with `inside` in its `content.xml` and the entries
    /// `more` has, also without a manifest.
    fn counts(inside: &str, more: &[(&str, &str)]) -> Vec<(UnreadContent, u64)> {
        counted(inside, more).into_partial().0
    }

    fn counted(inside: &str, more: &[(&str, &str)]) -> UnreadCounts {
        let content = format!(
            "<o:x xmlns:o=\"{OFFICE_NS}\" xmlns:draw=\"{DRAW_NS}\" xmlns:xlink=\"{XLINK_NS}\" \
             xmlns:style=\"{STYLE_NS}\">{inside}</o:x>"
        );
        let mut parts = vec![(CONTENT, content.as_str())];
        parts.extend(more);
        let mut budget = budget();
        let mut zip = ZipSource::new(zip(&parts), &mut budget).unwrap();
        let used = budget.used();
        let counts = count(&mut zip, &mut budget).unwrap();
        assert_eq!(budget.used(), used);
        counts
    }

    // Spec §6 (user decision, #827 11.7f): the manifest tells the charts, so
    // without it, or if a part is broken, the count is `Corrupt`; that of a
    // conversion has what could be counted.
    #[test]
    fn a_missing_or_broken_part_is_corrupt() {
        let image = "<draw:frame><draw:image/></draw:frame>";
        let manifest = format!("<m:manifest xmlns:m=\"{MANIFEST_NS}\"/>");
        let whole = (MANIFEST, manifest.as_str());
        let cut = (MANIFEST, "<m:manifest");
        let expected = [(UnreadContent::Image, 1)];
        assert_eq!(counted(image, &[whole]).into_list().unwrap(), expected);
        let broken = format!("{image}<draw:frame>");
        for (inside, more, part) in [
            (image, vec![], MANIFEST),
            (image, vec![cut], MANIFEST),
            (&broken, vec![whole], CONTENT),
        ] {
            assert_eq!(counts(inside, &more), expected);
            let error = counted(inside, &more).into_list().unwrap_err();
            assert_eq!(error.kind(), crate::ErrorKind::Corrupt);
            assert_eq!(error.location().part(), Some(part));
        }
    }

    // ODF 1.4 Part 3 §10.4.2 draw:frame: its images and objects are versions
    // of the same content; an object that is no chart is not counted, nor is
    // the image in its place.
    #[test]
    fn a_frame_shows_one_content() {
        let image = "<draw:image xlink:href=\"Pictures/a\"/>";
        let object = |path| format!("<draw:object xlink:href=\"{path}\"/>");
        let manifest = format!(
            "<m:manifest xmlns:m=\"{MANIFEST_NS}\">\
             <m:file-entry m:full-path=\"Object 1/\" m:media-type=\"{CHART}\"/>\
             <m:file-entry m:full-path=\"Object 2/\" m:media-type=\"application/vnd.oasis.opendocument.text\"/>\
             </m:manifest>"
        );
        let frames = [
            format!("{image}{image}"),
            format!("{}{image}", object("./Object 1")),
            format!("{}{image}", object("./Object 2")),
        ]
        .map(|inside| format!("<draw:frame>{inside}</draw:frame>"))
        .concat();
        let expected = [(UnreadContent::Image, 1), (UnreadContent::Chart, 1)];
        assert_eq!(counts(&frames, &[(MANIFEST, &manifest)]), expected);
    }

    // §16.3 style:map: a rule is in each cell style of its range; the maps of
    // the data styles are sections of a Number Format.
    #[test]
    fn a_rule_counts_once_whatever_the_styles_that_have_it() {
        let map = |condition: &str, base: &str| {
            format!(
                "<style:map style:condition=\"{condition}\" style:apply-style-name=\"a\" \
                 style:base-cell-address=\"{base}\"/>"
            )
        };
        let maps = [
            map("cell-content()&gt;3", "S.A1"),
            map("cell-content()&gt;3", "S.A1"),
            map("cell-content()&gt;3", "S.B1"),
            map("value()&gt;=0", ""),
        ]
        .concat();
        let expected = [(UnreadContent::ConditionalFormat, 2)];
        assert_eq!(counts(&maps, &[]), expected);
    }

    // The entries as LibreOffice writes them for `macro.xlsm`.
    #[test]
    fn a_library_without_modules_has_no_macros() {
        let lists = [
            ("Basic/script-lc.xml", ""),
            ("Basic/Standard/script-lb.xml", ""),
        ];
        assert_eq!(counts("", &lists), []);
        let module = [lists[0], lists[1], ("Basic/VBAProject/Modulo1.xml", "")];
        assert_eq!(counts("", &module), [(UnreadContent::Macro, 1)]);
        let script = [("Scripts/python/a.py", "")];
        assert_eq!(counts("", &script), [(UnreadContent::Macro, 1)]);
    }
}
