//! Document Properties.

pub(crate) mod xml;

use crate::value::MAX_STRING_UNITS;
use crate::{Error, ErrorKind, Result};

/// Declares [`DocumentProperties`] and its [`Field`]s from one list, so that
/// a new property is one line of it: the [`Layout`](xml::Layout) of each XML
/// part, and the xls Summary Information, then say where it goes.
macro_rules! document_properties {
    (
        $(#[$attribute:meta])*
        pub struct DocumentProperties {
            $(
                $(#[$field_attribute:meta])*
                $field:ident: $type:ty => $variant:ident,
            )*
        }
    ) => {
        $(#[$attribute])*
        pub struct DocumentProperties {
            $(
                $(#[$field_attribute])*
                pub $field: $type,
            )*
        }

        /// A field of [`DocumentProperties`].
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum Field {
            $($variant,)*
        }

        impl Field {
            /// Every field, in the order of [`DocumentProperties`]: the
            /// place of a field here is `field as usize`.
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant,)*];

            /// The name of the field in [`DocumentProperties`].
            pub(crate) fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($field),)*
                }
            }

            /// The value of the field in `properties`.
            pub(crate) fn of(self, properties: &DocumentProperties) -> FieldValue<'_> {
                match self {
                    $(Self::$variant => FieldValue::from(&properties.$field),)*
                }
            }

            /// The field in `properties`, to set.
            pub(crate) fn slot(self, properties: &mut DocumentProperties) -> FieldSlot<'_> {
                match self {
                    $(Self::$variant => FieldSlot::from(&mut properties.$field),)*
                }
            }
        }
    };
}

document_properties! {
    /// The Document Properties of a Workbook. Every field is optional.
    ///
    /// When writing, an empty `DocumentProperties` writes no properties at
    /// all: no application name and never an automatic date. An empty string
    /// counts as set. Creating a Writer fails with
    /// [`ErrorKind::LimitExceeded`](crate::ErrorKind::LimitExceeded) for a
    /// string over 32,767 UTF-16 code units, and with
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
        title: Option<String> => Title,
        /// The subject.
        subject: Option<String> => Subject,
        /// The author.
        author: Option<String> => Author,
        /// The keywords, as one string.
        keywords: Option<String> => Keywords,
        /// The description.
        description: Option<String> => Description,
        /// The author of the last modification.
        last_modified_by: Option<String> => LastModifiedBy,
        /// When the Workbook was created.
        created: Option<Timestamp> => Created,
        /// When the Workbook was last modified.
        modified: Option<Timestamp> => Modified,
    }
}

/// The value of a [`Field`].
pub(crate) enum FieldValue<'a> {
    Text(Option<&'a str>),
    Date(Option<Timestamp>),
}

impl<'a> From<&'a Option<String>> for FieldValue<'a> {
    fn from(value: &'a Option<String>) -> Self {
        Self::Text(value.as_deref())
    }
}

impl From<&Option<Timestamp>> for FieldValue<'_> {
    fn from(value: &Option<Timestamp>) -> Self {
        Self::Date(*value)
    }
}

/// A [`Field`] to set.
pub(crate) enum FieldSlot<'a> {
    Text(&'a mut Option<String>),
    Date(&'a mut Option<Timestamp>),
}

impl<'a> From<&'a mut Option<String>> for FieldSlot<'a> {
    fn from(value: &'a mut Option<String>) -> Self {
        Self::Text(value)
    }
}

impl<'a> From<&'a mut Option<Timestamp>> for FieldSlot<'a> {
    fn from(value: &'a mut Option<Timestamp>) -> Self {
        Self::Date(value)
    }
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
        for &field in Field::ALL {
            let name = field.name();
            match field.of(self) {
                FieldValue::Text(Some(value))
                    if value.encode_utf16().count() > MAX_STRING_UNITS =>
                {
                    return Err(Error::new(
                        ErrorKind::LimitExceeded,
                        format!(
                            "document property {name} is longer than {MAX_STRING_UNITS} UTF-16 code units"
                        ),
                    ));
                }
                FieldValue::Date(Some(value))
                    if !(Timestamp::MIN_UNIX_SECONDS..=Timestamp::MAX_UNIX_SECONDS)
                        .contains(&value.seconds) =>
                {
                    return Err(Error::new(
                        ErrorKind::InvalidValue,
                        format!(
                            "document property {name} is outside 1601-01-01T00:00:00Z..=9999-12-31T23:59:59Z"
                        ),
                    ));
                }
                FieldValue::Text(_) | FieldValue::Date(_) => {}
            }
        }
        Ok(())
    }
}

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
        let days = self.seconds.div_euclid(crate::serial::SECONDS_PER_DAY);
        let of_day = self.seconds.rem_euclid(crate::serial::SECONDS_PER_DAY);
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
