//! `docProps/custom.xml`, the Custom File Properties part ([ECMA-376-1]
//! §15.2.12.2, §22.3, spec §5.6), as Excel writes it (fixture
//! `custom-properties.xlsx`).

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Seek};

use super::corrupt;
use super::package::DECLARATION;
use super::xstring::{decode_xstring_counted, push_xstring};
use crate::memory::{Charge, MemoryBudget};
use crate::number_text::number_text;
use crate::properties::CustomProperties;
use crate::xml::push_attribute;
use crate::xml_reader::{Element, XmlEvent, XmlReader, xsd_boolean};
use crate::zip_source::ZipSource;
use crate::{PropertyValue, Result, iso8601};

/// The namespace of the part ([ECMA-376-1] §22.3), Transitional.
pub(super) const CUSTOM_NS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/custom-properties";
/// The namespace of the values ([ECMA-376-1] §22.4), Transitional.
pub(super) const VT_NS: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes";

/// The part with `properties`: each number is a `vt:r8`, since Excel loses a
/// `vt:i4` when it saves as ods, and each text escapes as an `ST_Xstring`,
/// which Excel reads in `vt:lpwstr` though not in the name.
pub(super) fn xml(properties: &[(String, PropertyValue)]) -> String {
    let mut xml = format!("{DECLARATION}<Properties xmlns=\"{CUSTOM_NS}\" xmlns:vt=\"{VT_NS}\">");
    // [ECMA-376-1] §22.3.2.2: `pid` starts from 2.
    for (pid, (name, value)) in (2_u64..).zip(properties) {
        push_property(&mut xml, pid, name, value, "");
    }
    xml.push_str("</Properties>");
    xml
}

/// Appends the `property` element of `name`, with `declarations` in its start
/// tag.
pub(super) fn push_property(
    xml: &mut String,
    pid: u64,
    name: &str,
    value: &PropertyValue,
    declarations: &str,
) {
    let _ = write!(
        xml,
        "<property{declarations} fmtid=\"{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}\" \
         pid=\"{pid}\" name=\""
    );
    push_attribute(xml, name);
    xml.push_str("\">");
    let _ = match value {
        PropertyValue::String(text) => {
            xml.push_str("<vt:lpwstr>");
            push_xstring(xml, text);
            xml.push_str("</vt:lpwstr>");
            Ok(())
        }
        PropertyValue::Number(value) => write!(xml, "<vt:r8>{}</vt:r8>", number_text(*value)),
        PropertyValue::Bool(value) => write!(xml, "<vt:bool>{value}</vt:bool>"),
        PropertyValue::Timestamp(value) => {
            write!(xml, "<vt:filetime>{}</vt:filetime>", value.w3cdtf())
        }
    };
    xml.push_str("</property>");
}

/// Reads the custom properties of the part `part`; a missing part gives
/// none.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for a part that is not
/// well formed or with another root;
/// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
/// if a property does not fit; [`ErrorKind::Io`](crate::ErrorKind::Io) if
/// reading fails.
pub(super) fn read<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    part: &str,
    budget: &mut MemoryBudget,
) -> Result<Vec<(String, PropertyValue)>> {
    let Some(entry) = zip.entry(part)? else {
        return Ok(Vec::new());
    };
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let mut custom = CustomProperties::default();
    let read = parse(&mut xml, part, &mut custom, budget);
    xml.release(budget);
    custom.release(budget);
    // The error of the XML says also the offset.
    read.map_err(|error| match error.location().part() {
        Some(_) => error,
        None => error.at_part(part),
    })?;
    Ok(custom.values)
}

/// A type of the value that Excel reads (spec §5.6); a property of another
/// is not there.
#[derive(Clone, Copy)]
enum Kind {
    /// §22.4.2.18 lpwstr, §22.4.2.17 lpstr.
    Text,
    /// §22.4.2.14 i4, §22.4.2.24 r8.
    Number,
    /// §22.4.2.3 bool.
    Bool,
    /// §22.4.2.11 filetime.
    Date,
}

impl Kind {
    fn of(element: &Element<'_>) -> Option<Self> {
        [
            ("lpwstr", Self::Text),
            ("lpstr", Self::Text),
            ("i4", Self::Number),
            ("r8", Self::Number),
            ("bool", Self::Bool),
            ("filetime", Self::Date),
        ]
        .into_iter()
        .find_map(|(name, kind)| element.is(VT_NS, name).then_some(kind))
    }
}

fn parse<B: BufRead>(
    xml: &mut XmlReader<B>,
    part: &str,
    custom: &mut CustomProperties,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut depth = 0_usize;
    // The property being read: its name, then the type and the text of its
    // first value.
    let mut name = None;
    let mut value: Option<(Option<Kind>, String)> = None;
    // What the text of `value` holds in the Memory Budget.
    let mut text_charge = Charge::default();
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth = depth.saturating_add(1);
                match depth {
                    1 if !element.is(CUSTOM_NS, "Properties") => {
                        return Err(corrupt(part, "the root is not Properties"));
                    }
                    2 if element.is(CUSTOM_NS, "property") => {
                        let text = element.attribute(None, "name")?.unwrap_or_default();
                        custom.charge.add(budget, text.len())?;
                        name = Some(text.into_owned());
                    }
                    3 if name.is_some() && value.is_none() => {
                        value = Some((Kind::of(&element), String::new()));
                    }
                    _ => {}
                }
            }
            XmlEvent::Text(piece) => {
                if depth >= 3
                    && let Some((Some(_), text)) = &mut value
                {
                    text_charge.push_str(text, &piece, budget)?;
                }
            }
            XmlEvent::End => {
                if depth == 2
                    && let Some(name) = name.take()
                {
                    let value = match value.take() {
                        Some((Some(Kind::Text), text)) => {
                            let decoded =
                                match decode_xstring_counted(&text, &mut custom.charge, budget)? {
                                    Cow::Owned(decoded) => Some(decoded),
                                    Cow::Borrowed(_) => None,
                                };
                            Some(PropertyValue::String(decoded.unwrap_or(text)))
                        }
                        Some((Some(Kind::Number), text)) => PropertyValue::number(&text),
                        Some((Some(Kind::Bool), text)) => {
                            xsd_boolean(&text).map(PropertyValue::Bool)
                        }
                        Some((Some(Kind::Date), text)) => {
                            iso8601::instant(&text).map(PropertyValue::Timestamp)
                        }
                        Some((None, _)) | None => None,
                    };
                    custom.charge.absorb(&mut text_charge);
                    custom.add(name, value, budget)?;
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => return Ok(()),
            XmlEvent::Other => {}
        }
    }
}
