//! The parts of the package around the Sheets: the Workbook part, the
//! relationships and the content types ([ECMA-376-1] §12.3.23, §12.3.24;
//! [ECMA-376-2] Open Packaging Conventions), with the Transitional
//! namespaces that Excel writes (fixture `values.xlsx`).

use std::fmt::Write as _;

use crate::columns::{DigitWidth, FrozenPanes};
use crate::error::column_name;
use crate::number_text::number_text;
use crate::reader::WidthRange;
use crate::xml::push_attribute;
pub(super) use crate::zip_archive::CHUNK;
use crate::{CellRange, PageOrientation, SheetVisibility};

/// The XML declaration of every part.
pub(super) const DECLARATION: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
/// The `SpreadsheetML` namespace, Transitional.
pub(crate) const MAIN_NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
/// The namespace of relationship ids in markup, Transitional.
pub(crate) const RELATIONSHIPS_NS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
/// The namespace of a relationships part ([ECMA-376-2] §6.5.2.1).
pub(super) const PACKAGE_RELATIONSHIPS_NS: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships";

/// The namespace of the Media Types stream ([ECMA-376-2] §7.3.7).
pub(super) const CONTENT_TYPES_NS: &str =
    "http://schemas.openxmlformats.org/package/2006/content-types";

/// The package Relationships part ([ECMA-376-2] §6.5.2.2).
pub(super) const PACKAGE_RELATIONSHIPS: &str = "_rels/.rels";
/// The Media Types stream ([ECMA-376-2] §7.3.7).
pub(super) const CONTENT_TYPES: &str = "[Content_Types].xml";
/// The Workbook part the writer makes ([ECMA-376-1] §12.3.23).
pub(super) const WORKBOOK: &str = "xl/workbook.xml";
/// The Relationships part of [`WORKBOOK`] ([ECMA-376-2] §6.5.2.3).
pub(super) const WORKBOOK_RELATIONSHIPS: &str = "xl/_rels/workbook.xml.rels";
/// The relationship to the Workbook part ([ECMA-376-1] §12.3.23), Transitional.
pub(super) const OFFICE_DOCUMENT_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
/// The package relationship to the Digital Signature Origin part
/// ([ECMA-376-2] §10.4.2, Annex E), which a signed Workbook has.
pub(super) const SIGNATURE_ORIGIN_REL: &str =
    "http://schemas.openxmlformats.org/package/2006/relationships/digital-signature/origin";
/// The relationship to a Worksheet part ([ECMA-376-1] §12.3.24), Transitional.
pub(super) const WORKSHEET_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
/// The relationship to a Chartsheet part ([ECMA-376-1] §12.3.2), Transitional.
pub(super) const CHARTSHEET_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/chartsheet";
/// The relationship to a Dialogsheet part ([ECMA-376-1] §12.3.7), Transitional.
pub(super) const DIALOGSHEET_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/dialogsheet";
/// The relationship to an Excel 4 macro sheet part, as Excel writes it in
/// an xlsm (tests/files/excel/README.md, "Ordine e tipo delle schede").
/// No spec in `.specs/` ([ECMA-376-1], [MS-XLSX], [MS-OI29500]) defines
/// this relationship or [`INTL_MACROSHEET_REL`]: both come from files.
pub(super) const MACROSHEET_REL: &str =
    "http://schemas.microsoft.com/office/2006/relationships/xlMacrosheet";
/// The relationship to an international macro sheet part
/// (`corpus/files/calamine/tests/macro_sheets.xlsm`, `dt` 1 in its xls);
/// not in any spec of `.specs/`, like [`MACROSHEET_REL`].
pub(super) const INTL_MACROSHEET_REL: &str =
    "http://schemas.microsoft.com/office/2006/relationships/xlIntlMacrosheet";
/// The relationship to the Styles part ([ECMA-376-1] §12.3.20), Transitional.
pub(super) const STYLES_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
/// The relationship to the Shared Strings Table part ([ECMA-376-1]
/// §12.3.15), Transitional.
pub(super) const SHARED_STRINGS_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings";
/// The relationship to the Theme part ([ECMA-376-1] §14.2.7), Transitional.
pub(super) const THEME_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme";
/// The relationship to the Calculation Chain part ([ECMA-376-1] §12.3.1),
/// Transitional.
pub(super) const CALC_CHAIN_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/calcChain";
/// The relationship to the Metadata part ([ECMA-376-1] §12.3.10), which
/// Excel writes from the Workbook part (`rich-errors.xlsx`, spec §9.1).
pub(super) const METADATA_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sheetMetadata";
/// The relationships to the Rich Value Data and Structure parts ([MS-XLSX]
/// 2.1.10, 2.1.11), from the Workbook part as Excel writes them.
pub(super) const RICH_VALUES_REL: &str =
    "http://schemas.microsoft.com/office/2017/06/relationships/rdRichValue";
pub(super) const RICH_STRUCTURES_REL: &str =
    "http://schemas.microsoft.com/office/2017/06/relationships/rdRichValueStructure";

/// The relationships to what the Reader only counts (spec §9.1), Transitional:
/// the Comments part ([ECMA-376-1] §12.3.3), the Drawing part (§12.3.8), a
/// Pivot Table part (§12.3.11) and a Table Definition part (§12.3.21).
pub(super) const COMMENTS_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments";
pub(super) const DRAWING_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing";
pub(super) const PIVOT_TABLE_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/pivotTable";
pub(super) const TABLE_REL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/table";
/// The relationship from the Workbook part to its VBA project, as Excel
/// writes it (`macro.xlsm`).
pub(super) const VBA_PROJECT_REL: &str =
    "http://schemas.microsoft.com/office/2006/relationships/vbaProject";
/// The namespaces of a Drawing part ([ECMA-376-1] §20.5) and of the charts it
/// names (§21.2), Transitional.
pub(super) const SPREADSHEET_DRAWING_NS: &str =
    "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing";
pub(super) const CHART_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";

/// The name of the Worksheet part of the Sheet at `index` (0-based).
pub(super) fn sheet_part(index: usize) -> String {
    format!("xl/worksheets/sheet{}.xml", index + 1)
}

/// The start of a Worksheet part, up to the opening `<sheetData>`, with
/// the `frozen` rows and columns, if any (§18.3.1.66 pane), the
/// `defaultColWidth` of `default` pixels, if they are not the usual ones,
/// and the `<cols>` of the `runs` of widths of spec
/// §5.4 ([ECMA-376-1] §18.3.1.81 sheetFormatPr, §18.3.1.13 col, §18.3.1.17
/// cols), in digits of `digit`. `defaultRowHeight`, which the schema
/// requires, is the one of Excel for Calibri 11: Excel takes the one of the
/// Normal font instead, but only if the element is there, so with a font that
/// the options choose it always is (spec §9.1).
pub(super) fn sheet_head(
    frozen: FrozenPanes,
    runs: &[WidthRange],
    default: u16,
    digit: DigitWidth,
    normal_chosen: bool,
) -> String {
    let mut xml = format!("{DECLARATION}<worksheet xmlns=\"{MAIN_NS}\">");
    push_frozen_panes(&mut xml, frozen);
    if default != digit.default_pixels() {
        push_sheet_format(&mut xml, "", default, digit);
    } else if normal_chosen {
        xml.push_str("<sheetFormatPr defaultRowHeight=\"15\"/>");
    }
    if !runs.is_empty() {
        xml.push_str("<cols>");
        for &run in runs {
            push_col(&mut xml, "", run, digit);
        }
        xml.push_str("</cols>");
    }
    xml.push_str("<sheetData>");
    xml
}

/// A width of `pixels` as the attributes of xlsx have it (spec §5.4).
pub(super) fn width_text(pixels: u16, digit: DigitWidth) -> String {
    // Exact in an f64.
    number_text(f64::from(digit.width_256ths(pixels)) / 256.0)
}

/// Appends the `<sheetFormatPr>` of a Sheet with a default width of `pixels`,
/// in the namespace of `prefix`.
pub(super) fn push_sheet_format(xml: &mut String, prefix: &str, pixels: u16, digit: DigitWidth) {
    let width = width_text(pixels, digit);
    let _ = write!(
        xml,
        "<{prefix}sheetFormatPr defaultColWidth=\"{width}\" defaultRowHeight=\"15\"/>"
    );
}

/// Appends the `<col>` of `run`, in the namespace of `prefix`.
pub(super) fn push_col(xml: &mut String, prefix: &str, run: WidthRange, digit: DigitWidth) {
    let (min, max) = (u32::from(run.first) + 1, u32::from(run.last) + 1);
    let width = width_text(run.pixels, digit);
    let hidden = if run.pixels == 0 { " hidden=\"1\"" } else { "" };
    let _ = write!(
        xml,
        "<{prefix}col min=\"{min}\" max=\"{max}\" width=\"{width}\"{hidden} customWidth=\"1\"/>"
    );
}

/// Appends the `<sheetViews>` that freezes the first `rows` and `columns`,
/// if any ([ECMA-376-1] §18.3.1.88 sheetViews, §18.3.1.66 pane). Excel
/// refuses a pane without `topLeftCell` and `activePane` (spec §9.1).
fn push_frozen_panes(xml: &mut String, FrozenPanes { rows, columns }: FrozenPanes) {
    if (rows, columns) == (0, 0) {
        return;
    }
    xml.push_str("<sheetViews><sheetView workbookViewId=\"0\"><pane");
    if columns > 0 {
        let _ = write!(xml, " xSplit=\"{columns}\"");
    }
    if rows > 0 {
        let _ = write!(xml, " ySplit=\"{rows}\"");
    }
    let active = match (rows, columns) {
        (0, _) => "topRight",
        (_, 0) => "bottomLeft",
        _ => "bottomRight",
    };
    let _ = write!(
        xml,
        " topLeftCell=\"{}{}\" activePane=\"{active}\" state=\"frozen\"/></sheetView></sheetViews>",
        column_name(columns),
        rows + 1
    );
}

/// The end of `<sheetData>`.
pub(super) const SHEET_DATA_END: &str = "</sheetData>";
/// The end of a Worksheet part.
pub(super) const SHEET_END: &str = "</worksheet>";
/// The most bytes of a `<mergeCell>`, with `XFD1048576:XFD1048576`.
pub(super) const MERGE_CELL_MAX: usize = 40;
/// The most bytes of `<mergeCells count="N">` and `</mergeCells>`.
pub(super) const MERGE_CELLS_MAX: usize = 43;

/// [ECMA-376-1] §18.3.1.54 mergeCell: `<mergeCell ref="A1:B2"/>`, in the
/// namespace of `prefix`.
pub(super) fn push_merge_cell(xml: &mut String, prefix: &str, range: CellRange) {
    let _ = write!(xml, "<{prefix}mergeCell ref=\"{range}\"/>");
}

/// [ECMA-376-1] §18.3.1.63 pageSetup, only with an `orientation`: on A4,
/// `paperSize` 9, since without it Excel and `LibreOffice` take Letter (spec
/// §9.1).
pub(super) fn page_setup(orientation: Option<PageOrientation>) -> &'static str {
    match orientation {
        None => "",
        Some(PageOrientation::Portrait) => "<pageSetup paperSize=\"9\" orientation=\"portrait\"/>",
        Some(PageOrientation::Landscape) => {
            "<pageSetup paperSize=\"9\" orientation=\"landscape\"/>"
        }
    }
}

/// The `ext` of the calculation features ([MS-XLSX] 2.4.82 calcFeatures,
/// 2.6.199 `CT_CalcFeature`; spec §9.1).
pub(super) const CALC_FEATURES_URI: &str = "{B58B0392-4F1F-4190-BB64-5DF3571DCE5F}";
pub(super) const CALC_FEATURES_NS: &str =
    "http://schemas.microsoft.com/office/spreadsheetml/2018/calcfeatures";
/// Those that Excel writes for a `LET` or a `LAMBDA`.
pub(super) const CALC_FEATURE_NAMES: [&str; 2] =
    ["microsoft.com:LET_WF", "microsoft.com:LAMBDA_WF"];

/// Appends a `feature`, whose prefix is `prefix`.
pub(super) fn push_feature(xml: &mut String, prefix: &str, name: &str) {
    xml.extend(["<", prefix, "feature name=\"", name, "\"/>"]);
}

/// Appends the `calcFeatures` of [`CALC_FEATURE_NAMES`] with the prefix
/// `xcalcf`, which it `declares` unless the `ext` around it does.
pub(super) fn push_calc_features(xml: &mut String, declares: bool) {
    xml.push_str("<xcalcf:calcFeatures");
    if declares {
        let _ = write!(xml, " xmlns:xcalcf=\"{CALC_FEATURES_NS}\"");
    }
    xml.push('>');
    for name in CALC_FEATURE_NAMES {
        push_feature(xml, "xcalcf:", name);
    }
    xml.push_str("</xcalcf:calcFeatures>");
}

/// Appends the `ext` of the `extLst` of a Workbook with a `LET` or a `LAMBDA`,
/// as Excel writes it, the main elements with `prefix`.
pub(super) fn push_calc_features_ext(xml: &mut String, prefix: &str) {
    let _ = write!(
        xml,
        "<{prefix}ext uri=\"{CALC_FEATURES_URI}\" xmlns:xcalcf=\"{CALC_FEATURES_NS}\">"
    );
    push_calc_features(xml, false);
    let _ = write!(xml, "</{prefix}ext>");
}

/// Appends the `<sheet>` ([ECMA-376-1] §18.2.19) of a Sheet with that name,
/// that `sheetId` and the relationship `relationship`, without its `/>`; `p`
/// is the prefix of the element.
pub(super) fn push_sheet(
    xml: &mut String,
    p: &str,
    (name, visibility): (&str, SheetVisibility),
    id: usize,
    relationship: &str,
) {
    xml.extend(["<", p, "sheet name=\""]);
    push_attribute(xml, name);
    // [ECMA-376-1] §18.18.68 ST_SheetState.
    let state = match visibility {
        SheetVisibility::Visible => "",
        SheetVisibility::Hidden => " state=\"hidden\"",
        SheetVisibility::VeryHidden => " state=\"veryHidden\"",
    };
    let _ = write!(xml, "\" sheetId=\"{id}\"{state} r:id=\"{relationship}\"");
}

/// `xl/workbook.xml`: only `<sheets>` (spec §9.1, minimal package), after
/// `<bookViews>` if the Sheet at `active` is not the first, and
/// the `extLst` of the calculation features with `calc_features`. The Sheet at index `i` has
/// `sheetId` and relationship `rId` `i + 1`.
pub(super) fn workbook(
    sheets: &[(&str, SheetVisibility)],
    active: usize,
    calc_features: bool,
) -> String {
    let mut xml =
        format!("{DECLARATION}<workbook xmlns=\"{MAIN_NS}\" xmlns:r=\"{RELATIONSHIPS_NS}\">");
    // [ECMA-376-1] §18.2.30 workbookView: `activeTab` is 0 by default.
    if active != 0 {
        let _ = write!(
            xml,
            "<bookViews><workbookView activeTab=\"{active}\"/></bookViews>"
        );
    }
    xml.push_str("<sheets>");
    for (i, &(name, visibility)) in sheets.iter().enumerate() {
        let id = i + 1;
        push_sheet(&mut xml, "", (name, visibility), id, &format!("rId{id}"));
        xml.push_str("/>");
    }
    xml.push_str("</sheets>");
    if calc_features {
        xml.push_str("<extLst>");
        push_calc_features_ext(&mut xml, "");
        xml.push_str("</extLst>");
    }
    xml.push_str("</workbook>");
    xml
}

/// A part besides the Sheets, related from the Workbook part or from the
/// package.
pub(super) struct Part {
    /// The name in the package, under `xl/` from the Workbook part.
    pub(super) name: &'static str,
    /// The relationship type.
    pub(super) relationship: &'static str,
    /// The content type; from the Workbook part, its last segment.
    pub(super) content_type: &'static str,
}

/// [ECMA-376-1] §12.3.15 Shared String Table Part.
pub(super) const SHARED_STRINGS: Part = Part {
    name: "xl/sharedStrings.xml",
    relationship: SHARED_STRINGS_REL,
    content_type: "sharedStrings+xml",
};

/// [ECMA-376-1] §12.3.20 Styles Part.
pub(super) const STYLES: Part = Part {
    name: "xl/styles.xml",
    relationship: STYLES_REL,
    content_type: "styles+xml",
};

/// [ECMA-376-1] §12.3.10 Metadata Part, only for a Workbook with a dynamic
/// array.
pub(super) const METADATA: Part = Part {
    name: "xl/metadata.xml",
    relationship: METADATA_REL,
    content_type: "sheetMetadata+xml",
};

/// The namespace of `dynamicArrayProperties` ([MS-XLSX] 2.6.176).
pub(super) const DYNAMIC_ARRAY_NS: &str =
    "http://schemas.microsoft.com/office/spreadsheetml/2017/dynamicarray";
/// The metadata type of the dynamic arrays in the Metadata part.
pub(super) const DYNAMIC_ARRAY_TYPE: &str = "XLDAPR";

/// [`METADATA`] after the declaration, as Excel writes it
/// (`array-kinds.xlsx`): the only block of `<cellMetadata>`, which `cm="1"`
/// of every dynamic array points to, says `fDynamic` ([MS-XLSX] 2.6.208
/// `CT_DynamicArrayProperties`; spec §9.1).
pub(super) fn dynamic_array_metadata() -> String {
    let (kind, block) = (dynamic_array_type(""), dynamic_array_block("", false));
    format!(
        "<metadata xmlns=\"{MAIN_NS}\" xmlns:xda=\"{DYNAMIC_ARRAY_NS}\">\
         <metadataTypes count=\"1\">{kind}</metadataTypes>\
         <futureMetadata name=\"{DYNAMIC_ARRAY_TYPE}\" count=\"1\">{block}</futureMetadata>\
         <cellMetadata count=\"1\"><bk><rc t=\"1\" v=\"0\"/></bk></cellMetadata></metadata>"
    )
}

/// The `<metadataType>` of the dynamic arrays, with the prefix `p`.
pub(super) fn dynamic_array_type(p: &str) -> String {
    format!(
        "<{p}metadataType name=\"{DYNAMIC_ARRAY_TYPE}\" \
         minSupportedVersion=\"120000\" copy=\"1\" pasteAll=\"1\" pasteValues=\"1\" merge=\"1\" \
         splitFirst=\"1\" rowColShift=\"1\" clearFormats=\"1\" clearComments=\"1\" assign=\"1\" \
         coerce=\"1\" cellMeta=\"1\"/>"
    )
}

/// The block of `<futureMetadata>` that says `fDynamic`, with the prefix `p`;
/// `declares` its namespace, where the root does not.
pub(super) fn dynamic_array_block(p: &str, declares: bool) -> String {
    let namespace = if declares {
        format!(" xmlns:xda=\"{DYNAMIC_ARRAY_NS}\"")
    } else {
        String::new()
    };
    format!(
        "<{p}bk><{p}extLst><{p}ext uri=\"{{bdbb8cdc-fa1e-496e-a857-3c3f30c029c3}}\"{namespace}>\
         <xda:dynamicArrayProperties fDynamic=\"1\" fCollapsed=\"0\"/></{p}ext></{p}extLst></{p}bk>"
    )
}

/// `xl/_rels/workbook.xml.rels`: one worksheet relationship per Sheet, with
/// ids `rId1` to `rIdN` as in `workbook.xml`, then one per part of `parts`.
pub(super) fn workbook_relationships(sheets: usize, parts: &[&Part]) -> String {
    let mut xml = format!("{DECLARATION}<Relationships xmlns=\"{PACKAGE_RELATIONSHIPS_NS}\">");
    for i in 0..sheets {
        let id = i + 1;
        let _ = write!(
            xml,
            "<Relationship Id=\"rId{id}\" Type=\"{WORKSHEET_REL}\" Target=\"worksheets/sheet{id}.xml\"/>"
        );
    }
    for (i, part) in parts.iter().enumerate() {
        let id = sheets + i + 1;
        let target = part.name.strip_prefix("xl/").unwrap_or(part.name);
        let _ = write!(
            xml,
            "<Relationship Id=\"rId{id}\" Type=\"{}\" Target=\"{target}\"/>",
            part.relationship
        );
    }
    xml.push_str("</Relationships>");
    xml
}

/// `_rels/.rels`: the package relationship to the Workbook part, then one per
/// part of `documents`.
pub(super) fn package_relationships(documents: &[&Part]) -> String {
    let mut xml = format!(
        "{DECLARATION}<Relationships xmlns=\"{PACKAGE_RELATIONSHIPS_NS}\">\
         <Relationship Id=\"rId1\" Type=\"{OFFICE_DOCUMENT_REL}\" \
         Target=\"xl/workbook.xml\"/>"
    );
    for (id, part) in (2..).zip(documents) {
        let _ = write!(
            xml,
            "<Relationship Id=\"rId{id}\" Type=\"{}\" Target=\"{}\"/>",
            part.relationship, part.name
        );
    }
    xml.push_str("</Relationships>");
    xml
}

/// The Core File Properties part ([ECMA-376-2] §8), where Excel writes it
/// (spec §5.6).
pub(super) const CORE_PROPERTIES: Part = Part {
    name: "docProps/core.xml",
    relationship: "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties",
    content_type: "application/vnd.openxmlformats-package.core-properties+xml",
};

/// The Extended File Properties part ([ECMA-376-1] §15.2.12.3),
/// Transitional, where Excel writes it (spec §5.6).
pub(super) const EXTENDED_PROPERTIES: Part = Part {
    name: "docProps/app.xml",
    relationship: "http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties",
    content_type: "application/vnd.openxmlformats-officedocument.extended-properties+xml",
};

/// The Custom File Properties part ([ECMA-376-1] §15.2.12.2), Transitional,
/// where Excel writes it (spec §5.6).
pub(super) const CUSTOM_PROPERTIES: Part = Part {
    name: "docProps/custom.xml",
    relationship: "http://schemas.openxmlformats.org/officeDocument/2006/relationships/custom-properties",
    content_type: "application/vnd.openxmlformats-officedocument.custom-properties+xml",
};

/// `[Content_Types].xml`: the defaults for `rels` and `xml`, and an
/// override for the Workbook part, each Worksheet part, each of `parts` and
/// each of `documents`, the parts related from the package.
pub(super) fn content_types(sheets: usize, parts: &[&Part], documents: &[&Part]) -> String {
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
    for part in documents {
        let _ = write!(
            xml,
            "<Override PartName=\"/{}\" ContentType=\"{}\"/>",
            part.name, part.content_type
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
        let visible = SheetVisibility::Visible;
        let xml = workbook(&[("a&b", visible), ("c\"d", visible)], 0, false);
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
        let xml = content_types(2, &[], &[]);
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
        let types = content_types(1, &[&SHARED_STRINGS], &[]);
        assert!(
            types.contains(
                "<Override PartName=\"/xl/sharedStrings.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml\"/>"
            ),
            "{types}"
        );
    }
}
