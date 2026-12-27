//! Document Properties.

pub(crate) mod xml;

use std::collections::HashSet;

use crate::memory::{Charge, MemoryBudget};
use crate::sheet_name::sheet_name_key;
use crate::value::MAX_STRING_UNITS;
use crate::xml::check_xml_text;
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
            /// The custom properties, each with its name, in the order of
            /// the file. Their names are free, also those of the standard
            /// properties, but for four in ods, which holds there the
            /// category, the manager, the company and the status:
            /// `OOXMLCorePropertyCategory`, `Manager`, `Company` and
            /// `OOXMLCorePropertyContentStatus`, as LibreOffice names them.
            /// A text with one of these names reads back as that property,
            /// and with that property set too, creating an ods Writer fails
            /// with [`ErrorKind::InvalidValue`](crate::ErrorKind::InvalidValue).
            ///
            /// Creating a Writer fails with
            /// [`ErrorKind::InvalidValue`](crate::ErrorKind::InvalidValue)
            /// for two names equal regardless of case, an empty name, a name
            /// with a null character or a number that is not finite, and with
            /// [`ErrorKind::LimitExceeded`](crate::ErrorKind::LimitExceeded)
            /// for a name over 255 UTF-16 code units.
            pub custom: Vec<(String, PropertyValue)>,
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

            /// `true` if the field is set in `properties`.
            pub(crate) fn is_set(self, properties: &DocumentProperties) -> bool {
                match self.of(properties) {
                    FieldValue::Text(value) => value.is_some(),
                    FieldValue::Date(value) => value.is_some(),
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
    #[derive(Debug, Clone, Default, PartialEq)]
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
        /// The category.
        category: Option<String> => Category,
        /// The manager.
        manager: Option<String> => Manager,
        /// The company.
        company: Option<String> => Company,
        /// The status, such as "Draft" or "Final".
        status: Option<String> => Status,
    }
}

/// The value of a custom property of [`DocumentProperties`].
///
/// # Examples
///
/// ```
/// use cellstream::{DocumentProperties, PropertyValue};
///
/// let mut properties = DocumentProperties::default();
/// properties.custom.push(("Client".into(), PropertyValue::String("Rossi".into())));
/// properties.custom.push(("Approved".into(), PropertyValue::Bool(true)));
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq)]
pub enum PropertyValue {
    /// Text.
    String(String),
    /// A number. There is one numeric type: integers are numbers too.
    Number(f64),
    /// A boolean.
    Bool(bool),
    /// An instant.
    Timestamp(Timestamp),
}

impl PropertyValue {
    /// The number `text` of an XML part, without the white space around;
    /// none for one that is not finite, which cannot be written.
    pub(crate) fn number(text: &str) -> Option<Self> {
        let number = text.trim().parse::<f64>().ok()?;
        number.is_finite().then_some(Self::Number(number))
    }
}

/// The most UTF-16 code units in the name of a custom property: Excel cuts
/// a longer one.
const MAX_CUSTOM_NAME: usize = 255;

/// The custom properties read so far, in the Memory Budget (spec §5.6).
#[derive(Default)]
pub(crate) struct CustomProperties {
    pub(crate) values: Vec<(String, PropertyValue)>,
    /// The key of each name read, also of a value that cannot be read.
    names: HashSet<String>,
    /// The texts read and the table of `names`.
    pub(crate) charge: Charge,
    /// The list `values`.
    values_charge: Charge,
}

impl CustomProperties {
    /// Adds the property `name`; one with an empty name or whose value cannot
    /// be read is not there, and of two with the same name the first counts,
    /// readable or not. The texts of the name and of the value are already in
    /// the charge.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::MemoryBudgetExceeded`] if it does not fit.
    pub(crate) fn add(
        &mut self,
        name: String,
        value: Option<PropertyValue>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let key = sheet_name_key(&name);
        if name.is_empty() || self.names.contains(&key) {
            return Ok(());
        }
        self.charge.add(budget, key.len())?;
        self.charge.insert_in_set(&mut self.names, key, budget)?;
        if let Some(value) = value {
            self.values_charge
                .push(&mut self.values, (name, value), budget)?;
        }
        Ok(())
    }

    /// Gives back what the properties read hold in the Memory Budget, once
    /// they are all read.
    pub(crate) fn release(&mut self, budget: &mut MemoryBudget) {
        self.charge.clear(budget);
        self.values_charge.clear(budget);
    }
}

/// The properties `read` from a part other than the main one: none if it is
/// broken, so that the others still read (spec §5.6, user decision in #827
/// 11.4a for the custom ones).
pub(crate) fn none_if_broken<T: Default>(read: Result<T>) -> Result<T> {
    match read {
        Err(error) if error.kind() == ErrorKind::Corrupt => Ok(T::default()),
        read => read,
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
    /// These properties, with those of `other` where they have none; the
    /// custom ones by name, regardless of case.
    pub(crate) fn or(mut self, mut other: Self) -> Self {
        for &field in Field::ALL {
            match (field.slot(&mut self), field.slot(&mut other)) {
                (FieldSlot::Text(slot), FieldSlot::Text(other)) => {
                    *slot = slot.take().or_else(|| other.take());
                }
                (FieldSlot::Date(slot), FieldSlot::Date(other)) => *slot = slot.or(*other),
                (FieldSlot::Text(_), FieldSlot::Date(_))
                | (FieldSlot::Date(_), FieldSlot::Text(_)) => {}
            }
        }
        let given = self.custom.iter().map(|(name, _)| sheet_name_key(name));
        let given: HashSet<String> = given.collect();
        let others = other.custom.into_iter();
        self.custom
            .extend(others.filter(|(name, _)| !given.contains(&sheet_name_key(name))));
        self
    }

    /// Checks the limits shared by every File Format, when the Writer is
    /// created.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::LimitExceeded`] for a string over 32,767 UTF-16 code
    /// units; [`ErrorKind::InvalidValue`] for a [`Timestamp`] outside
    /// 1601-01-01T00:00:00Z..=9999-12-31T23:59:59Z, the range that both
    /// FILETIME and W3CDTF represent. For a custom property also what
    /// [`custom`](Self::custom) says.
    pub(crate) fn validate(&self) -> Result<()> {
        for &field in Field::ALL {
            let name = field.name();
            match field.of(self) {
                FieldValue::Text(Some(value)) => check_text(name, value)?,
                FieldValue::Date(Some(value)) => check_date(name, value)?,
                FieldValue::Text(None) | FieldValue::Date(None) => {}
            }
        }
        let mut names = HashSet::new();
        for (name, value) in &self.custom {
            let invalid = |why: &str| {
                Err(Error::new(
                    ErrorKind::InvalidValue,
                    format!("custom document property {name:?} {why}"),
                ))
            };
            if name.is_empty() {
                return invalid("has no name");
            }
            // xls reads a name without its trailing nulls; xlsx and ods hold
            // none anywhere (§5.6).
            if name.contains('\0') {
                return invalid("has a null character in its name");
            }
            if name.encode_utf16().count() > MAX_CUSTOM_NAME {
                return Err(Error::new(
                    ErrorKind::LimitExceeded,
                    format!(
                        "the name of the custom document property {name:?} is longer than \
                         {MAX_CUSTOM_NAME} UTF-16 code units"
                    ),
                ));
            }
            if !names.insert(sheet_name_key(name)) {
                return invalid("has the name of another, regardless of case");
            }
            match value {
                PropertyValue::String(value) => check_text(name, value)?,
                PropertyValue::Timestamp(value) => check_date(name, *value)?,
                PropertyValue::Number(value) if !value.is_finite() => {
                    return invalid("is not a finite number");
                }
                PropertyValue::Number(_) | PropertyValue::Bool(_) => {}
            }
        }
        Ok(())
    }

    /// Checks that XML 1.0 can hold the names and the texts of the custom
    /// properties (spec §9.0).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] naming the property and the character.
    pub(crate) fn check_custom_xml(&self) -> Result<()> {
        for (name, value) in &self.custom {
            check_xml_text("the name of the custom document property", name)?;
            if let PropertyValue::String(value) = value {
                check_xml_text(&format!("document property {name}"), value)?;
            }
        }
        Ok(())
    }
}

/// The limit of the text `value` of the property `name`.
fn check_text(name: &str, value: &str) -> Result<()> {
    if value.encode_utf16().count() > MAX_STRING_UNITS {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            format!("document property {name} is longer than {MAX_STRING_UNITS} UTF-16 code units"),
        ));
    }
    Ok(())
}

/// The range of the date `value` of the property `name`.
fn check_date(name: &str, value: Timestamp) -> Result<()> {
    if !(Timestamp::MIN_UNIX_SECONDS..=Timestamp::MAX_UNIX_SECONDS).contains(&value.seconds) {
        return Err(Error::new(
            ErrorKind::InvalidValue,
            format!(
                "document property {name} is outside 1601-01-01T00:00:00Z..=9999-12-31T23:59:59Z"
            ),
        ));
    }
    Ok(())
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
        let (hour, minute, second) = crate::serial::clock(of_day);
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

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
