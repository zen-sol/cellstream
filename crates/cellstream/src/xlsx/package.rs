//! The parts of the package around the Sheets: the Workbook part, the
//! relationships and the content types ([ECMA-376-1] §12.3.23, §12.3.24;
//! [ECMA-376-2] Open Packaging Conventions), with the Transitional
//! namespaces that Excel writes (fixture `values.xlsx`).

use std::fmt::Write as _;

use crate::CellRange;
use crate::columns::width_256ths;
use crate::number_text::number_text;
use crate::xml::push_attribute;

/// The XML declaration of every part.
pub(super) const DECLARATION: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
/// The `SpreadsheetML` namespace, Transitional.
pub(super) const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
/// The namespace of relationship ids in markup, Transitional.
pub(super) const RELATIONSHIPS_NS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
/// The namespace of a relationships part ([ECMA-376-2] §6.5.2.1).
pub(super) const PACKAGE_RELATIONSHIPS_NS: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships";

/// The name of the Worksheet part of the Sheet at `index` (0-based).
pub(super) fn sheet_part(index: usize) -> String {
    format!("xl/worksheets/sheet{}.xml", index + 1)
}

/// The start of a Worksheet part, up to the opening `<sheetData>`, with
/// the `<cols>` of the (first column, last column, pixels) runs of spec
/// §5.4 ([ECMA-376-1] §18.3.1.13 col, §18.3.1.17 cols).
pub(super) fn sheet_head(runs: &[(u16, u16, u16)]) -> String {
    let mut xml = format!("{DECLARATION}<worksheet xmlns=\"{MAIN_NS}\">");
    if !runs.is_empty() {
        xml.push_str("<cols>");
        for &(first, last, px) in runs {
            let (min, max) = (u32::from(first) + 1, u32::from(last) + 1);
            if px == 0 {
                let _ = write!(
                    xml,
                    "<col min=\"{min}\" max=\"{max}\" width=\"0\" hidden=\"1\" customWidth=\"1\"/>"
                );
            } else {
                // Exact in an f64.
                let width = f64::from(width_256ths(px)) / 256.0;
                let _ = write!(
                    xml,
                    "<col min=\"{min}\" max=\"{max}\" width=\"{}\" customWidth=\"1\"/>",
                    number_text(width)
                );
            }
        }
        xml.push_str("</cols>");
    }
    xml.push_str("<sheetData>");
    xml
}

/// The end of `<sheetData>`.
pub(super) const SHEET_DATA_END: &str = "</sheetData>";
/// The end of a Worksheet part.
pub(super) const SHEET_END: &str = "</worksheet>";
/// The most bytes of a `<mergeCell>`, with `XFD1048576:XFD1048576`.
pub(super) const MERGE_CELL_MAX: usize = 40;
/// The most bytes of `<mergeCells count="N">` and `</mergeCells>`.
pub(super) const MERGE_CELLS_MAX: usize = 43;

/// [ECMA-376-1] §18.3.1.54 mergeCell: `<mergeCell ref="A1:B2"/>`.
pub(super) fn push_merge_cell(xml: &mut String, range: CellRange) {
    let _ = write!(xml, "<mergeCell ref=\"{range}\"/>");
}

/// `xl/workbook.xml`: only `<sheets>` (spec §9.1, minimal package). The
/// Sheet at index `i` has `sheetId` and relationship `rId` `i + 1`.
pub(super) fn workbook<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let mut xml = format!(
        "{DECLARATION}<workbook xmlns=\"{MAIN_NS}\" xmlns:r=\"{RELATIONSHIPS_NS}\"><sheets>"
    );
    for (i, name) in names.enumerate() {
        xml.push_str("<sheet name=\"");
        push_attribute(&mut xml, name);
        let id = i + 1;
        let _ = write!(xml, "\" sheetId=\"{id}\" r:id=\"rId{id}\"/>");
    }
    xml.push_str("</sheets></workbook>");
    xml
}

/// A part of the Workbook besides the Sheets, related from the Workbook
/// part.
pub(super) struct Part {
    /// The name in the package, under `xl/`.
    pub(super) name: &'static str,
    /// The last segment of the relationship type, Transitional.
    relationship: &'static str,
    /// The last segment of the content type.
    content_type: &'static str,
}

/// [ECMA-376-1] §12.3.15 Shared String Table Part.
pub(super) const SHARED_STRINGS: Part = Part {
    name: "xl/sharedStrings.xml",
    relationship: "sharedStrings",
    content_type: "sharedStrings+xml",
};

/// [ECMA-376-1] §12.3.20 Styles Part.
pub(super) const STYLES: Part = Part {
    name: "xl/styles.xml",
    relationship: "styles",
    content_type: "styles+xml",
};

/// `xl/_rels/workbook.xml.rels`: one worksheet relationship per Sheet, with
/// ids `rId1` to `rIdN` as in `workbook.xml`, then one per part of `parts`.
pub(super) fn workbook_relationships(sheets: usize, parts: &[&Part]) -> String {
    let mut xml = format!("{DECLARATION}<Relationships xmlns=\"{PACKAGE_RELATIONSHIPS_NS}\">");
    for i in 0..sheets {
        let id = i + 1;
        let _ = write!(
            xml,
            "<Relationship Id=\"rId{id}\" Type=\"{RELATIONSHIPS_NS}/worksheet\" Target=\"worksheets/sheet{id}.xml\"/>"
        );
    }
    for (i, part) in parts.iter().enumerate() {
        let id = sheets + i + 1;
        let target = part.name.strip_prefix("xl/").unwrap_or(part.name);
        let _ = write!(
            xml,
            "<Relationship Id=\"rId{id}\" Type=\"{RELATIONSHIPS_NS}/{}\" Target=\"{target}\"/>",
            part.relationship
        );
    }
    xml.push_str("</Relationships>");
    xml
}

/// `_rels/.rels`: the package relationship to the Workbook part.
/// With `core`, also the relationship to `docProps/core.xml`
/// ([ECMA-376-2] Core Properties).
pub(super) fn package_relationships(core: bool) -> String {
    let mut xml = format!(
        "{DECLARATION}<Relationships xmlns=\"{PACKAGE_RELATIONSHIPS_NS}\">\
         <Relationship Id=\"rId1\" Type=\"{RELATIONSHIPS_NS}/officeDocument\" \
         Target=\"xl/workbook.xml\"/>"
    );
    if core {
        let _ = write!(
            xml,
            "<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/\
             relationships/metadata/core-properties\" Target=\"{CORE}\"/>"
        );
    }
    xml.push_str("</Relationships>");
    xml
}

/// The name of the Core File Properties part.
pub(super) const CORE: &str = "docProps/core.xml";

/// `[Content_Types].xml`: the defaults for `rels` and `xml`, and an
/// override for the Workbook part, each Worksheet part, each of `parts` and,
/// with `core`, `docProps/core.xml`.
pub(super) fn content_types(sheets: usize, parts: &[&Part], core: bool) -> String {
    const TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml";
    let mut xml = format!(
        "{DECLARATION}<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\
         <Override PartName=\"/xl/workbook.xml\" ContentType=\"{TYPE}.sheet.main+xml\"/>"
    );
    for i in 0..sheets {
        let _ = write!(
            xml,
            "<Override PartName=\"/{}\" ContentType=\"{TYPE}.worksheet+xml\"/>",
            sheet_part(i)
        );
    }
    for part in parts {
        let _ = write!(
            xml,
            "<Override PartName=\"/{}\" ContentType=\"{TYPE}.{}\"/>",
            part.name, part.content_type
        );
    }
    if core {
        let _ = write!(
            xml,
            "<Override PartName=\"/{CORE}\" \
             ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>"
        );
    }
    xml.push_str("</Types>");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

    // [ECMA-376-1] §18.2.19 sheet, §18.2.20 sheets (spec §9.1).
    #[test]
    fn workbook_escapes_sheet_names() {
        let xml = workbook(["a&b", "c\"d"].into_iter());
        assert!(
            xml.ends_with(
                "<sheets><sheet name=\"a&amp;b\" sheetId=\"1\" r:id=\"rId1\"/>\
                 <sheet name=\"c&quot;d\" sheetId=\"2\" r:id=\"rId2\"/></sheets></workbook>"
            ),
            "{xml}"
        );
    }

    // [ECMA-376-2] §7.3.7: one override per Worksheet part (spec §9.1).
    #[test]
    fn content_types_override_every_sheet() {
        let xml = content_types(2, &[], false);
        assert!(xml.contains("PartName=\"/xl/worksheets/sheet1.xml\""));
        assert!(xml.contains("PartName=\"/xl/worksheets/sheet2.xml\""));
        assert!(!xml.contains("sheet3"));
    }

    // [ECMA-376-2] §6.5.2.3, §7.3.7; [ECMA-376-1] §12.3.15: the Shared
    // String Table Part comes after the Worksheets (spec §9.1).
    #[test]
    fn parts_follow_the_sheets() {
        let rels = workbook_relationships(2, &[&SHARED_STRINGS]);
        assert!(
            rels.contains(
                "<Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings\" Target=\"sharedStrings.xml\"/>"
            ),
            "{rels}"
        );
        let types = content_types(1, &[&SHARED_STRINGS], false);
        assert!(
            types.contains(
                "<Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/>"
            ),
            "{types}"
        );
    }
}
