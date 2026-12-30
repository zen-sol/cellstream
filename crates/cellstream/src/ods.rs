//! ods: `OpenDocument` spreadsheets in an ODF package (ODF 1.4 Parts 2–4;
//! spec §9.3).

/// The media type of a spreadsheet (ODF 1.4 Part 2 §3.3, Part 3 Appendix
/// C), a macro so that `concat!` can take it; [`MEDIA_TYPE`] elsewhere.
macro_rules! media_type {
    () => {
        "application/vnd.oasis.opendocument.spreadsheet"
    };
}

mod append;
mod columns;
mod decrypt;
mod edit_merges;
mod edit_names;
mod edit_properties;
mod edit_removed;
mod edit_sheets;
mod edit_styles;
mod edit_widths;
mod editor;
mod error_codes;
pub(crate) mod length;
mod meta;
mod package;
mod page_layout;
mod parents;
mod reader;
mod rewrite;
mod settings;
mod sheet;
mod styles;
mod text_styles;
mod unread;
mod writer;

#[cfg(fuzzing)]
pub(crate) use self::decrypt::fuzz_manifest;
pub use self::editor::Editor;
pub use self::reader::Reader;
pub(crate) use self::sheet::open_formula;
pub use self::writer::Writer;
pub(crate) use self::writer::error_code;
use crate::{Error, ErrorKind, Location};

/// The namespaces of ODF 1.4 Part 3 §3.1.3, Table 1.
const OFFICE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
pub(crate) const STYLE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";
const TABLE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const TEXT_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";
const META_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:meta:1.0";
const DRAW_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:drawing:1.0";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
/// The namespace of the data styles (ODF 1.4 Part 3 §16.29).
pub(crate) const NUMBER_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0";
/// The properties that ODF takes from XSL.
pub(crate) const FO_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0";
/// The properties that ODF takes from SVG.
pub(crate) const SVG_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0";
/// The namespace of the settings (ODF 1.4 Part 3 §3.1.3, Table 1).
const CONFIG_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:config:1.0";
/// The namespace of OpenFormula (ODF 1.4 Part 3 §19.646).
const OF_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:of:1.2";
/// The namespace of the manifest (ODF 1.4 Part 2 §4).
const MANIFEST_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
/// The CSS 3 text properties that LibreOffice writes.
pub(crate) const CSS3T_NS: &str = "http://www.w3.org/TR/css3-text/";
/// The extensions of LibreOffice Calc, outside ODF.
const CALCEXT_NS: &str = "urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0";
/// The extensions of LibreOffice, outside ODF.
pub(crate) const LOEXT_NS: &str =
    "urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0";

/// The media type of a spreadsheet, in the `mimetype` file and the
/// manifest (ODF 1.4 Part 2 §3.3, §4.3).
const MEDIA_TYPE: &str = media_type!();

/// The part with the body of the document (ODF 1.4 Part 3 §3.1.3.2).
const CONTENT: &str = "content.xml";

/// Bytes accounted for one style, font face or table style besides
/// its strings.
const ENTRY_ESTIMATE: usize = 64;

/// The [`ErrorKind::Corrupt`] error at `at`, for `why`: the only way the
/// ods reader builds one.
fn corrupt(at: Location, why: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::Corrupt, format!("the ods is broken: {why}")).with_location(at)
}
