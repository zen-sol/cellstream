//! `docProps/core.xml`, the Core File Properties part ([ECMA-376-2] §11,
//! spec §5.6), with the elements in the order Excel writes them (fixture
//! `properties.xlsx`).

use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read, Seek};

use super::package::DECLARATION;
use crate::memory::MemoryBudget;
use crate::serial::days_from_unix_epoch;
use crate::xml::{check_xml_text, push_text};
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{Date, DocumentProperties, Error, ErrorKind, Location, Result, Timestamp};

/// Checks the rule of spec §9.0: every string property holds only
/// characters of XML 1.0.
///
/// # Errors
///
/// [`ErrorKind::InvalidValue`](crate::ErrorKind::InvalidValue) naming the
/// property and the character.
pub(super) fn check(properties: &DocumentProperties) -> Result<()> {
    for (name, value) in strings(properties) {
        if let Some(value) = value {
            check_xml_text(&format!("document property {name}"), value)?;
        }
    }
    Ok(())
}

/// The string properties with the element that holds each one.
fn strings(properties: &DocumentProperties) -> [(&'static str, &Option<String>); 6] {
    [
        ("dc:title", &properties.title),
        ("dc:subject", &properties.subject),
        ("dc:creator", &properties.author),
        ("cp:keywords", &properties.keywords),
        ("dc:description", &properties.description),
        ("cp:lastModifiedBy", &properties.last_modified_by),
    ]
}

/// The part for `properties`, which are not empty. Only the properties set
/// are written; an empty string is written empty.
pub(super) fn xml(properties: &DocumentProperties) -> String {
    let mut xml = format!(
        "{DECLARATION}<cp:coreProperties \
         xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:dcterms=\"http://purl.org/dc/terms/\" \
         xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">"
    );
    for (element, value) in strings(properties) {
        if let Some(value) = value {
            let _ = write!(xml, "<{element}>");
            push_text(&mut xml, value);
            let _ = write!(xml, "</{element}>");
        }
    }
    for (element, value) in [
        ("dcterms:created", properties.created),
        ("dcterms:modified", properties.modified),
    ] {
        if let Some(value) = value {
            let _ = write!(
                xml,
                "<{element} xsi:type=\"dcterms:W3CDTF\">{}</{element}>",
                w3cdtf(value)
            );
        }
    }
    xml.push_str("</cp:coreProperties>");
    xml
}

/// `YYYY-MM-DDThh:mm:ssZ`, the W3CDTF form Excel writes, in UTC.
fn w3cdtf(value: Timestamp) -> String {
    let seconds = value.unix_seconds();
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        of_day / 3600,
        of_day / 60 % 60,
        of_day % 60
    )
}

/// The proleptic Gregorian date `days` after 1970-01-01, inverse of the
/// "days from civil" algorithm: years start in March so that the leap day
/// is the last day of the year.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 {
        month_from_march + 3
    } else {
        month_from_march - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// The namespaces of the Core Properties part ([ECMA-376-2] Annex E).
const CORE_NS: &str = "http://schemas.openxmlformats.org/package/2006/metadata/core-properties";
const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
const DCTERMS_NS: &str = "http://purl.org/dc/terms/";

/// The eight properties: namespace, local name, field (spec §5.6).
const FIELDS: [(&str, &str); 8] = [
    (DC_NS, "title"),
    (DC_NS, "subject"),
    (DC_NS, "creator"),
    (CORE_NS, "keywords"),
    (DC_NS, "description"),
    (CORE_NS, "lastModifiedBy"),
    (DCTERMS_NS, "created"),
    (DCTERMS_NS, "modified"),
];

/// Reads the Document Properties of the Core Properties part `part`; a
/// missing part gives none (spec §5.6).
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a part that is not well formed;
/// [`ErrorKind::MemoryBudgetExceeded`] if a property does not fit;
/// [`ErrorKind::Io`] if reading fails.
pub(super) fn read_properties<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    part: &str,
    budget: &mut MemoryBudget,
) -> Result<DocumentProperties> {
    let mut properties = DocumentProperties::default();
    let Some(entry) = zip.entry(part)? else {
        return Ok(properties);
    };
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let mut texts: [Option<String>; 8] = Default::default();
    let mut reserved = 0;
    let read = parse_properties(&mut xml, part, &mut texts, &mut reserved, budget);
    xml.release(budget);
    budget.release(reserved);
    read?;
    let [
        title,
        subject,
        author,
        keywords,
        description,
        last_modified_by,
        created,
        modified,
    ] = texts;
    properties.title = title;
    properties.subject = subject;
    properties.author = author;
    properties.keywords = keywords;
    properties.description = description;
    properties.last_modified_by = last_modified_by;
    // Spec §5.6: a date that cannot be read is none.
    properties.created = created.as_deref().and_then(parse_w3cdtf);
    properties.modified = modified.as_deref().and_then(parse_w3cdtf);
    Ok(properties)
}

fn parse_properties<B: BufRead>(
    xml: &mut XmlReader<B>,
    part: &str,
    texts: &mut [Option<String>; 8],
    reserved: &mut usize,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut depth = 0_usize;
    // The field being read, if it is the first of its kind.
    let mut field: Option<usize> = None;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match depth {
                    1 if !element.is(CORE_NS, "coreProperties") => {
                        return Err(Error::new(
                            ErrorKind::Corrupt,
                            "the xlsx is broken: the root is not coreProperties",
                        )
                        .with_location(Location::default().with_part(part)));
                    }
                    2 => {
                        // Spec §9.1: of a repeated property the first counts.
                        field = FIELDS
                            .iter()
                            .position(|(namespace, name)| element.is(namespace, name))
                            .filter(|&at| texts.get(at).is_some_and(Option::is_none));
                        if let Some(text) = field.and_then(|at| texts.get_mut(at)) {
                            *text = Some(String::new());
                        }
                    }
                    _ => {}
                }
            }
            XmlEvent::Text(piece) => {
                if let Some(text) = field
                    .and_then(|at| texts.get_mut(at))
                    .and_then(Option::as_mut)
                {
                    budget.reserve(piece.len()).map_err(|error| {
                        error.with_location(Location::default().with_part(part))
                    })?;
                    *reserved += piece.len();
                    text.push_str(&piece);
                }
            }
            XmlEvent::End => {
                if depth == 2 {
                    field = None;
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => return Ok(()),
            XmlEvent::Other => {}
        }
    }
}

/// The instant of a W3CDTF date (spec §5.6, §9.1): `YYYY`, `YYYY-MM`,
/// `YYYY-MM-DD`, then `Thh:mm[:ss[.fraction]]` with `Z` or `±hh:mm`. A
/// partial date is the start of its period; a time without a time zone is
/// UTC; fractions of a second are truncated.
fn parse_w3cdtf(text: &str) -> Option<Timestamp> {
    let text = text.trim();
    let (date, time) = match text.split_once('T') {
        Some((date, time)) => (date, Some(time)),
        None => (text, None),
    };
    let mut parts = date.split('-');
    let year = digits(parts.next()?, 4)?;
    let month = parts.next().map_or(Some(1), |month| digits(month, 2))?;
    let day = parts.next().map_or(Some(1), |day| digits(day, 2))?;
    if parts.next().is_some() {
        return None;
    }
    let date = Date::new(
        u16::try_from(year).ok()?,
        u8::try_from(month).ok()?,
        u8::try_from(day).ok()?,
    )?;
    let mut seconds = days_from_unix_epoch(date).checked_mul(86_400)?;
    if let Some(time) = time {
        let (clock, offset) = match time.find(['Z', '+', '-']) {
            Some(at) => {
                let (clock, zone) = time.split_at(at);
                (clock, zone_offset(zone)?)
            }
            None => (time, 0),
        };
        let clock = clock.split_once('.').map_or(clock, |(whole, fraction)| {
            if !fraction.is_empty() && fraction.bytes().all(|digit| digit.is_ascii_digit()) {
                whole
            } else {
                ""
            }
        });
        let mut fields = clock.split(':');
        let hour = digits(fields.next()?, 2)?;
        let minute = digits(fields.next()?, 2)?;
        let second = fields.next().map_or(Some(0), |second| digits(second, 2))?;
        if fields.next().is_some() || hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        seconds = seconds.checked_add(i64::from(hour * 3600 + minute * 60 + second) - offset)?;
    }
    Some(Timestamp::from_unix_seconds(seconds))
}

/// The seconds east of UTC of `Z` or `±hh:mm`.
fn zone_offset(zone: &str) -> Option<i64> {
    if zone == "Z" {
        return Some(0);
    }
    let (sign, rest) = zone.split_at_checked(1)?;
    let (hours, minutes) = rest.split_once(':')?;
    let (hours, minutes) = (digits(hours, 2)?, digits(minutes, 2)?);
    if hours > 23 || minutes > 59 {
        return None;
    }
    let offset = i64::from(hours * 3600 + minutes * 60);
    match sign {
        "+" => Some(offset),
        "-" => Some(-offset),
        _ => None,
    }
}

/// The number in exactly `len` ASCII digits.
fn digits(text: &str, len: usize) -> Option<u32> {
    if text.len() == len && text.bytes().all(|digit| digit.is_ascii_digit()) {
        text.parse().ok()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    #[test]
    fn dates_are_w3cdtf_in_utc() {
        let at = |seconds| w3cdtf(Timestamp::from_unix_seconds(seconds));
        assert_eq!(at(0), "1970-01-01T00:00:00Z");
        assert_eq!(at(-1), "1969-12-31T23:59:59Z");
        assert_eq!(at(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(at(1_779_137_466), "2026-05-18T20:51:06Z");
        assert_eq!(at(Timestamp::MIN_UNIX_SECONDS), "1601-01-01T00:00:00Z");
        assert_eq!(at(Timestamp::MAX_UNIX_SECONDS), "9999-12-31T23:59:59Z");
    }

    #[test]
    fn only_the_properties_set_are_written() {
        let properties = DocumentProperties {
            title: Some("A & B <c>".into()),
            author: Some(String::new()),
            description: Some("two\r\nlines".into()),
            modified: Some(Timestamp::from_unix_seconds(0)),
            ..DocumentProperties::default()
        };
        let xml = xml(&properties);
        assert!(
            xml.ends_with(
                "<dc:title>A &amp; B &lt;c&gt;</dc:title><dc:creator></dc:creator>\
                 <dc:description>two&#13;\nlines</dc:description>\
                 <dcterms:modified xsi:type=\"dcterms:W3CDTF\">1970-01-01T00:00:00Z\
                 </dcterms:modified></cp:coreProperties>"
            ),
            "{xml}"
        );
    }

    #[test]
    fn characters_outside_xml_are_invalid() {
        let properties = DocumentProperties {
            keywords: Some("a\u{FFFF}".into()),
            ..DocumentProperties::default()
        };
        assert_eq!(
            check(&properties).unwrap_err().kind(),
            ErrorKind::InvalidValue
        );
    }
}
