//! ods: `OpenDocument` spreadsheets in an ODF package (ODF 1.4 Parts 2–4;
//! spec §9.3).

mod columns;
mod meta;
mod reader;
mod sheet;
mod styles;
mod writer;

pub use self::reader::Reader;
pub use self::writer::Writer;
use crate::{Error, ErrorKind, Location};

/// The namespaces of ODF 1.4 Part 3 §3.1.3, Table 1.
const OFFICE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:office:1.0";
const STYLE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:style:1.0";
const TABLE_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:table:1.0";
const TEXT_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:text:1.0";
/// The extensions of LibreOffice Calc, outside ODF.
const CALCEXT_NS: &str = "urn:org:documentfoundation:names:experimental:calc:xmlns:calcext:1.0";

/// The part with the body of the document (ODF 1.4 Part 3 §3.1.3.2).
const CONTENT: &str = "content.xml";

/// The [`ErrorKind::Corrupt`] error of the part `part`, for `why`.
fn corrupt(part: &str, why: &str) -> Error {
    Error::new(ErrorKind::Corrupt, format!("the ods is broken: {why}"))
        .with_location(Location::default().with_part(part))
}
