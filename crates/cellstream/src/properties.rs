//! Document Properties.

/// The Document Properties of a Workbook. Every field is optional.
///
/// When writing, an empty `DocumentProperties` writes no properties at all:
/// no application name and never an automatic date.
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
    /// The instant `seconds` after 1970-01-01T00:00:00Z, negative before it.
    pub fn from_unix_seconds(seconds: i64) -> Self {
        Self { seconds }
    }

    /// The seconds since 1970-01-01T00:00:00Z, negative before it.
    pub fn unix_seconds(self) -> i64 {
        self.seconds
    }
}
