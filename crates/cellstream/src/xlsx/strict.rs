//! xlsx Strict ([ECMA-376-1]) in reading: its namespaces and relationship
//! types as the Transitional ones, which the Reader looks for (spec §9.1).

use super::core::EXTENDED_NS;
use super::custom::{CUSTOM_NS, VT_NS};
use super::package::{
    CHART_NS, CUSTOM_PROPERTIES, EXTENDED_PROPERTIES, MAIN_NS, RELATIONSHIPS_NS,
    SPREADSHEET_DRAWING_NS,
};
use super::stylesheet::DRAWING_NS;

/// The start of every namespace and relationship type of Strict.
const STRICT: &str = "http://purl.oclc.org/ooxml/";
/// The start of the relationship types of Strict, after [`STRICT`].
const RELATIONSHIPS: &str = "officeDocument/relationships/";

/// The main namespace of Strict, for a part that the Editor adds.
pub(super) const STRICT_MAIN_NS: &str = "http://purl.oclc.org/ooxml/spreadsheetml/main";
/// The namespace of relationship ids in markup in Strict.
pub(super) const STRICT_RELATIONSHIPS_NS: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships";
/// The relationship to a Worksheet part in Strict.
pub(super) const STRICT_WORKSHEET_REL: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/worksheet";
/// The relationship to the Shared Strings Table part in Strict.
pub(super) const STRICT_SHARED_STRINGS_REL: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/sharedStrings";
/// The relationship to the Styles part in Strict.
pub(super) const STRICT_STYLES_REL: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/styles";

/// The relationship to the Metadata part in Strict.
pub(super) const STRICT_METADATA_REL: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/sheetMetadata";

/// The namespaces and the relationships of the property parts that differ in
/// Strict, each as Transitional and as Strict.
const PROPERTY_URIS: [(&str, &str); 5] = [
    (
        EXTENDED_NS,
        "http://purl.oclc.org/ooxml/officeDocument/extendedProperties",
    ),
    (
        CUSTOM_NS,
        "http://purl.oclc.org/ooxml/officeDocument/customProperties",
    ),
    (
        VT_NS,
        "http://purl.oclc.org/ooxml/officeDocument/docPropsVTypes",
    ),
    (
        EXTENDED_PROPERTIES.relationship,
        "http://purl.oclc.org/ooxml/officeDocument/relationships/extendedProperties",
    ),
    (
        CUSTOM_PROPERTIES.relationship,
        "http://purl.oclc.org/ooxml/officeDocument/relationships/customProperties",
    ),
];

/// The namespace or relationship type `uri` of a property part, as a
/// Workbook that is `strict` writes it.
pub(super) fn property_uri(uri: &'static str, strict: bool) -> &'static str {
    let found = PROPERTY_URIS
        .iter()
        .find(|(known, _)| strict && *known == uri);
    found.map_or(uri, |(_, strict)| strict)
}

/// The Transitional namespace of the Strict `uri`; none for a URI that is
/// not Strict, or of a namespace that the Reader does not look for.
pub(crate) fn transitional_namespace(uri: &str) -> Option<&'static str> {
    Some(match uri.strip_prefix(STRICT)? {
        "spreadsheetml/main" => MAIN_NS,
        "officeDocument/relationships" => RELATIONSHIPS_NS,
        "drawingml/main" => DRAWING_NS,
        "drawingml/spreadsheetDrawing" => SPREADSHEET_DRAWING_NS,
        "drawingml/chart" => CHART_NS,
        "officeDocument/extendedProperties" => EXTENDED_NS,
        "officeDocument/customProperties" => CUSTOM_NS,
        "officeDocument/docPropsVTypes" => VT_NS,
        _ => return None,
    })
}

/// The relationship type `kind`, as Transitional if it is Strict.
pub(super) fn transitional_relationship(kind: String) -> String {
    match kind
        .strip_prefix(STRICT)
        .and_then(|rest| rest.strip_prefix(RELATIONSHIPS))
    {
        Some("extendedProperties") => EXTENDED_PROPERTIES.relationship.to_owned(),
        Some("customProperties") => CUSTOM_PROPERTIES.relationship.to_owned(),
        Some(name) => format!("{RELATIONSHIPS_NS}/{name}"),
        None => kind,
    }
}
