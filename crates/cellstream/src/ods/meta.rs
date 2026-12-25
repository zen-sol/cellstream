//! `meta.xml`, the metadata of the document (ODF 1.4 Part 3 §3.1.3.4,
//! §4.3), for the Document Properties (spec §5.6, §9.3).

use super::{META_NS, OFFICE_NS, corrupt};
use crate::Location;
use crate::properties::Field;
use crate::properties::xml::{DC_NS, Keywords, Layout};

/// The part with the metadata (ODF 1.4 Part 3 §3.1.3.4).
pub(super) const META: &str = "meta.xml";

/// `meta.xml` (spec §5.6, §9.3): §3.1.3.4 office:document-meta, §3.3
/// office:meta, then the properties in the order of the fixture
/// `properties.ods` of Excel, the keywords in one `meta:keyword` and the
/// dates last. Read with the rules of xlsx (user decision in 6.14).
pub(super) const LAYOUT: Layout = Layout {
    path: &["office:document-meta", "office:meta"],
    namespaces: &[("office", OFFICE_NS), ("meta", META_NS), ("dc", DC_NS)],
    root_attributes: " office:version=\"1.4\"",
    properties: &[
        // ODF 1.4 Part 3 §4.3.2.9.
        (Field::Title, "dc:title"),
        // §4.3.2.4.
        (Field::Description, "dc:description"),
        // §4.3.2.10.
        (Field::Subject, "dc:subject"),
        // §4.3.2.8.
        (Field::Keywords, "meta:keyword"),
        // §4.3.2.6.
        (Field::Author, "meta:initial-creator"),
        // §4.3.2.2.
        (Field::LastModifiedBy, "dc:creator"),
        // §4.3.2.3.
        (Field::Created, "meta:creation-date"),
        // §4.3.2.5.
        (Field::Modified, "dc:date"),
    ],
    date_attributes: "",
    // §4.3.3.
    custom: Some("meta:user-defined"),
    // ODF has none of these: the names LibreOffice gives them converting an
    // xlsx, and looks for converting into one.
    named: &[
        (Field::Category, "OOXMLCorePropertyCategory"),
        (Field::Manager, "Manager"),
        (Field::Company, "Company"),
        (Field::Status, "OOXMLCorePropertyContentStatus"),
    ],
    // §4.3.2.8: each meta:keyword is one keyword.
    keywords: Keywords::Joined,
    corrupt: |part, why| corrupt(Location::in_part(part), why),
};
