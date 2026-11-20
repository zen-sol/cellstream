//! The parts of the package around the Sheets: the Workbook part, the
//! relationships and the content types ([ECMA-376-1] §12.3.23, §12.3.24;
//! [ECMA-376-2] Open Packaging Conventions), with the Transitional
//! namespaces that Excel writes (fixture `values.xlsx`).

use std::fmt::Write as _;

use crate::xml::push_attribute;

/// The XML declaration of every part.
const DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
/// The `SpreadsheetML` namespace, Transitional.
pub(super) const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
/// The namespace of relationship ids in markup, Transitional.
const RELATIONSHIPS_NS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
/// The namespace of a relationships part ([ECMA-376-2] §9.3).
const PACKAGE_RELATIONSHIPS_NS: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships";

/// The name of the Worksheet part of the Sheet at `index` (0-based).
pub(super) fn sheet_part(index: usize) -> String {
    format!("xl/worksheets/sheet{}.xml", index + 1)
}

/// The start of a Worksheet part, up to the opening `<sheetData>`.
pub(super) fn sheet_head() -> String {
    format!("{DECLARATION}<worksheet xmlns=\"{MAIN_NS}\"><sheetData>")
}

/// The end of a Worksheet part, from the closing `</sheetData>`.
pub(super) const SHEET_TAIL: &str = "</sheetData></worksheet>";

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

/// `xl/_rels/workbook.xml.rels`: one worksheet relationship per Sheet.
pub(super) fn workbook_relationships(sheets: usize) -> String {
    let mut xml = format!("{DECLARATION}<Relationships xmlns=\"{PACKAGE_RELATIONSHIPS_NS}\">");
    for i in 0..sheets {
        let id = i + 1;
        let _ = write!(
            xml,
            "<Relationship Id=\"rId{id}\" Type=\"{RELATIONSHIPS_NS}/worksheet\" \
             Target=\"worksheets/sheet{id}.xml\"/>"
        );
    }
    xml.push_str("</Relationships>");
    xml
}

/// `_rels/.rels`: the package relationship to the Workbook part.
pub(super) fn package_relationships() -> String {
    format!(
        "{DECLARATION}<Relationships xmlns=\"{PACKAGE_RELATIONSHIPS_NS}\">\
         <Relationship Id=\"rId1\" Type=\"{RELATIONSHIPS_NS}/officeDocument\" \
         Target=\"xl/workbook.xml\"/></Relationships>"
    )
}

/// `[Content_Types].xml`: the defaults for `rels` and `xml`, and an
/// override for the Workbook part and each Worksheet part.
pub(super) fn content_types(sheets: usize) -> String {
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
    xml.push_str("</Types>");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn content_types_override_every_sheet() {
        let xml = content_types(2);
        assert!(xml.contains("PartName=\"/xl/worksheets/sheet1.xml\""));
        assert!(xml.contains("PartName=\"/xl/worksheets/sheet2.xml\""));
        assert!(!xml.contains("sheet3"));
    }
}
