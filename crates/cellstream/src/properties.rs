//! Document Properties.

pub(crate) mod xml;

use crate::{Error, ErrorKind, Result};

/// The Document Properties of a Workbook. Every field is optional.
///
/// When writing, an empty `DocumentProperties` writes no properties at all:
/// no application name and never an automatic date. An empty string counts
/// as set. Creating a Writer fails with
/// [`ErrorKind::LimitExceeded`](crate::ErrorKind::LimitExceeded) for a string
/// over 32,767 UTF-16 code units, and with
/// [`ErrorKind::InvalidValue`](crate::ErrorKind::InvalidValue) for a date
/// before 1601-01-01T00:00:00Z or after 9999-12-31T23:59:59Z.
///
/// # Examples
///
/// ```
/// use cellstream::{DocumentProperties, Timestamp};
///
/// let mut properties = DocumentProperties::default();
/// properties.title = Some("Quarterly report".into());
/// properties.created = Some(Timestamp::from_unix_seconds(1_700_000_000));
/// assert_eq!(properties.author, None);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DocumentProperties {
    /// The title.
    pub title: Option<String>,
    /// The subject.
    pub subject: Option<String>,
    /// The author.
    pub author: Option<String>,
    /// The keywords, as one string.
    pub keywords: Option<String>,
    /// The description.
    pub description: Option<String>,
    /// The author of the last modification.
    pub last_modified_by: Option<String>,
    /// When the Workbook was created.
    pub created: Option<Timestamp>,
    /// When the Workbook was last modified.
    pub modified: Option<Timestamp>,
}

impl DocumentProperties {
    /// `true` if no property is set: then no part of the properties is
    /// written at all.
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Checks the limits shared by every File Format, when the Writer is
    /// created.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for a string over 32,767 UTF-16 code
    /// units; [`ErrorKind::InvalidValue`] for a [`Timestamp`] outside
    /// 1601-01-01T00:00:00Z..=9999-12-31T23:59:59Z, the range that both
    /// FILETIME and W3CDTF represent.
    pub(crate) fn validate(&self) -> Result<()> {
        let strings = [
            ("title", &self.title),
            ("subject", &self.subject),
            ("author", &self.author),
            ("keywords", &self.keywords),
            ("description", &self.description),
            ("last_modified_by", &self.last_modified_by),
        ];
        for (name, value) in strings {
            if let Some(value) = value
                && value.encode_utf16().count() > MAX_STRING_UNITS
            {
                return Err(Error::new(
                    ErrorKind::LimitExceeded,
                    format!(
                        "document property {name} is longer than {MAX_STRING_UNITS} UTF-16 code units"
                    ),
                ));
            }
        }
        for (name, value) in [("created", self.created), ("modified", self.modified)] {
            if let Some(value) = value
                && !(Timestamp::MIN_UNIX_SECONDS..=Timestamp::MAX_UNIX_SECONDS)
                    .contains(&value.seconds)
            {
                return Err(Error::new(
                    ErrorKind::InvalidValue,
                    format!(
                        "document property {name} is outside 1601-01-01T00:00:00Z..=9999-12-31T23:59:59Z"
                    ),
                ));
            }
        }
        Ok(())
    }
}

/// The longest string of a property, in UTF-16 code units.
const MAX_STRING_UNITS: usize = 32_767;

/// An instant in UTC, in seconds since the Unix epoch.
///
/// # Examples
///
/// ```
/// use cellstream::Timestamp;
///
/// let before_1970 = Timestamp::from_unix_seconds(-86_400);
/// assert_eq!(before_1970.unix_seconds(), -86_400);
/// assert!(before_1970 < Timestamp::from_unix_seconds(0));
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp {
    seconds: i64,
}

impl Timestamp {
    /// 1601-01-01T00:00:00Z, the earliest instant written.
    pub(crate) const MIN_UNIX_SECONDS: i64 = -11_644_473_600;

    /// 9999-12-31T23:59:59Z, the latest instant written.
    pub(crate) const MAX_UNIX_SECONDS: i64 = 253_402_300_799;

    /// The instant `seconds` after 1970-01-01T00:00:00Z, negative before it.
    pub fn from_unix_seconds(seconds: i64) -> Self {
        Self { seconds }
    }

    /// The seconds since 1970-01-01T00:00:00Z, negative before it.
    pub fn unix_seconds(self) -> i64 {
        self.seconds
    }

    /// `YYYY-MM-DDThh:mm:ssZ`, the W3CDTF form Excel writes, in UTC, in
    /// xlsx and in ods (spec §5.6).
    pub(crate) fn w3cdtf(self) -> String {
        let days = self.seconds.div_euclid(86_400);
        let of_day = self.seconds.rem_euclid(86_400);
        let (year, month, day) = crate::serial::civil_from_days(days);
        format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            of_day / 3600,
            of_day / 60 % 60,
            of_day % 60
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    #[test]
    fn empty_properties_write_nothing() {
        assert!(DocumentProperties::default().is_empty());
        let properties = DocumentProperties {
            keywords: Some(String::new()),
            ..DocumentProperties::default()
        };
        assert!(!properties.is_empty());
        properties.validate().unwrap();
    }

    #[test]
    fn strings_up_to_32767_utf16_units() {
        let mut properties = DocumentProperties {
            title: Some("a".repeat(32_767)),
            ..DocumentProperties::default()
        };
        properties.validate().unwrap();
        properties.title = Some("a".repeat(32_768));
        let error = properties.validate().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert!(error.to_string().contains("title"), "{error}");
        // An emoji is two UTF-16 units.
        properties.title = None;
        properties.description = Some("😀".repeat(16_384));
        assert_eq!(
            properties.validate().unwrap_err().kind(),
            ErrorKind::LimitExceeded
        );
    }

    #[test]
    fn timestamps_from_1601_to_9999() {
        let mut properties = DocumentProperties::default();
        for seconds in [Timestamp::MIN_UNIX_SECONDS, 0, Timestamp::MAX_UNIX_SECONDS] {
            properties.created = Some(Timestamp::from_unix_seconds(seconds));
            properties.validate().unwrap();
        }
        for seconds in [
            Timestamp::MIN_UNIX_SECONDS - 1,
            Timestamp::MAX_UNIX_SECONDS + 1,
        ] {
            properties.created = None;
            properties.modified = Some(Timestamp::from_unix_seconds(seconds));
            let error = properties.validate().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue);
            assert!(error.to_string().contains("modified"), "{error}");
        }
    }

    #[test]
    fn range_is_1601_01_01_to_9999_12_31() {
        assert_eq!(Timestamp::MIN_UNIX_SECONDS, -11_644_473_600);
        assert_eq!(Timestamp::MAX_UNIX_SECONDS, 253_402_300_799);
    }
}
