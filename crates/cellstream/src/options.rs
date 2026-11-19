//! Options of the Reader and of the Writer.

use std::path::PathBuf;

use crate::memory::MemoryBudget;
use crate::{DocumentProperties, Format};

/// Options to open a Workbook for Streaming Read.
///
/// # Examples
///
/// ```
/// use cellstream::{Format, ReadOptions};
///
/// let options = ReadOptions::default()
///     .memory_budget(16 * 1024 * 1024)
///     .temp_dir("/var/tmp")
///     .raw_dates(true)
///     .format(Format::Csv);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct ReadOptions {
    pub(crate) memory_budget: usize,
    pub(crate) temp_dir: Option<PathBuf>,
    pub(crate) raw_dates: bool,
    pub(crate) format: Option<Format>,
}

impl Default for ReadOptions {
    fn default() -> Self {
        Self {
            memory_budget: MemoryBudget::DEFAULT,
            temp_dir: None,
            raw_dates: false,
            format: None,
        }
    }
}

impl ReadOptions {
    /// The Memory Budget in bytes; 64 MiB by default, at least 1 MiB (a
    /// smaller value gives [`ErrorKind::Usage`](crate::ErrorKind::Usage) when
    /// opening).
    #[must_use]
    pub fn memory_budget(mut self, bytes: usize) -> Self {
        self.memory_budget = bytes;
        self
    }

    /// The directory of the temporary files; [`std::env::temp_dir`] by
    /// default. cellstream never creates it.
    #[must_use]
    pub fn temp_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.temp_dir = Some(dir.into());
        self
    }

    /// Keeps the serial dates of xlsx and xls as Numbers instead of
    /// [`Date`](crate::Date), [`DateTime`](crate::DateTime) or
    /// [`Duration`](crate::Duration). Off by default.
    #[must_use]
    pub fn raw_dates(mut self, raw: bool) -> Self {
        self.raw_dates = raw;
        self
    }

    /// The File Format of the input. By default it is recognised from the
    /// content; csv must always be declared.
    #[must_use]
    pub fn format(mut self, format: Format) -> Self {
        self.format = Some(format);
        self
    }
}

/// Options to create a Workbook with Streaming Write.
///
/// # Examples
///
/// ```
/// use cellstream::{DocumentProperties, StyleFidelity, WriteOptions};
///
/// let mut properties = DocumentProperties::default();
/// properties.title = Some("Export".into());
/// let options = WriteOptions::default()
///     .style_fidelity(StyleFidelity::Strict)
///     .properties(properties);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct WriteOptions {
    pub(crate) memory_budget: usize,
    pub(crate) temp_dir: Option<PathBuf>,
    pub(crate) style_fidelity: StyleFidelity,
    pub(crate) properties: DocumentProperties,
    pub(crate) format: Option<Format>,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self {
            memory_budget: MemoryBudget::DEFAULT,
            temp_dir: None,
            style_fidelity: StyleFidelity::default(),
            properties: DocumentProperties::default(),
            format: None,
        }
    }
}

impl WriteOptions {
    /// The Memory Budget in bytes; 64 MiB by default, at least 1 MiB (a
    /// smaller value gives [`ErrorKind::Usage`](crate::ErrorKind::Usage) when
    /// creating).
    #[must_use]
    pub fn memory_budget(mut self, bytes: usize) -> Self {
        self.memory_budget = bytes;
        self
    }

    /// The directory of the temporary files; [`std::env::temp_dir`] by
    /// default. cellstream never creates it.
    #[must_use]
    pub fn temp_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.temp_dir = Some(dir.into());
        self
    }

    /// What to do with a Style the File Format cannot represent;
    /// [`StyleFidelity::Approximate`] by default.
    #[must_use]
    pub fn style_fidelity(mut self, fidelity: StyleFidelity) -> Self {
        self.style_fidelity = fidelity;
        self
    }

    /// The Document Properties to write. Fixed at creation; by default none.
    #[must_use]
    pub fn properties(mut self, properties: DocumentProperties) -> Self {
        self.properties = properties;
        self
    }

    /// The File Format of the output. With [`create_path`](crate::create_path)
    /// it wins over the extension of the path; with
    /// [`Writer::create`](crate::Writer::create) it must match the format
    /// given there, or creating fails with
    /// [`ErrorKind::Usage`](crate::ErrorKind::Usage).
    #[must_use]
    pub fn format(mut self, format: Format) -> Self {
        self.format = Some(format);
        self
    }
}

/// How faithful a written Style must be when the File Format cannot
/// represent it.
///
/// It applies neither to column widths, nor to csv (which drops Styles), nor
/// to the Number Format.
///
/// # Examples
///
/// ```
/// use cellstream::StyleFidelity;
///
/// assert_eq!(StyleFidelity::default(), StyleFidelity::Approximate);
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum StyleFidelity {
    /// Approximates the attribute in a deterministic, documented way.
    #[default]
    Approximate,
    /// Rejects the Style with [`ErrorKind::InvalidValue`](crate::ErrorKind::InvalidValue)
    /// when it is registered.
    Strict,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults() {
        let read = ReadOptions::default();
        assert_eq!(read.memory_budget, MemoryBudget::DEFAULT);
        assert_eq!(read.temp_dir, None);
        assert!(!read.raw_dates);
        assert_eq!(read.format, None);
        let write = WriteOptions::default();
        assert_eq!(write.memory_budget, MemoryBudget::DEFAULT);
        assert_eq!(write.temp_dir, None);
        assert_eq!(write.style_fidelity, StyleFidelity::Approximate);
        assert_eq!(write.properties, DocumentProperties::default());
    }

    #[test]
    fn builders_set_the_fields() {
        let read = ReadOptions::default()
            .memory_budget(2 << 20)
            .temp_dir("tmp")
            .raw_dates(true)
            .format(Format::Ods);
        assert_eq!(read.memory_budget, 2 << 20);
        assert_eq!(read.temp_dir, Some(PathBuf::from("tmp")));
        assert!(read.raw_dates);
        assert_eq!(read.format, Some(Format::Ods));
    }
}
