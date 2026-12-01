//! Options of the Reader and of the Writer.

use std::path::PathBuf;

use crate::csv::Encoding;
use crate::memory::MemoryBudget;
use crate::{DocumentProperties, Error, ErrorKind, Format, Result};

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
    pub(crate) csv: CsvOptions,
}

impl Default for ReadOptions {
    fn default() -> Self {
        Self {
            memory_budget: MemoryBudget::DEFAULT,
            temp_dir: None,
            raw_dates: false,
            format: None,
            csv: CsvOptions::default(),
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

    /// The options of a csv input, ignored for the other File Formats.
    #[must_use]
    pub fn csv(mut self, csv: CsvOptions) -> Self {
        self.csv = csv;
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
    pub(crate) csv: CsvOptions,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self {
            memory_budget: MemoryBudget::DEFAULT,
            temp_dir: None,
            style_fidelity: StyleFidelity::default(),
            properties: DocumentProperties::default(),
            format: None,
            csv: CsvOptions::default(),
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

    /// The options of a csv output, ignored for the other File Formats.
    #[must_use]
    pub fn csv(mut self, csv: CsvOptions) -> Self {
        self.csv = csv;
        self
    }
}

/// The options of csv, for reading and for writing (spec §9.4).
///
/// Nothing is detected automatically except the BOM and the `sep=` line.
/// Opening or creating a csv with invalid options gives
/// [`ErrorKind::Usage`]; the options for writing only are ignored when
/// reading, [`infer_types`](Self::infer_types) is ignored when writing.
///
/// # Examples
///
/// ```
/// use cellstream::{CsvOptions, LineEnding, ReadOptions};
///
/// let csv = CsvOptions::default()
///     .delimiter(';')
///     .decimal_separator(',')
///     .encoding("windows-1252")
///     .line_ending(LineEnding::Lf)
///     .infer_types(true);
/// let options = ReadOptions::default().csv(csv);
/// # let _ = options;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent switches of spec §9.4, set through builders"
)]
pub struct CsvOptions {
    pub(crate) delimiter: Option<char>,
    pub(crate) enclosure: char,
    pub(crate) escape: Option<char>,
    pub(crate) encoding: String,
    pub(crate) line_ending: LineEnding,
    pub(crate) sep_line: bool,
    pub(crate) bom: bool,
    pub(crate) infer_types: bool,
    pub(crate) decimal_separator: char,
    pub(crate) escape_formulas: bool,
}

impl Default for CsvOptions {
    fn default() -> Self {
        Self {
            delimiter: None,
            enclosure: '"',
            escape: None,
            encoding: "UTF-8".to_owned(),
            line_ending: LineEnding::CrLf,
            sep_line: false,
            bom: false,
            infer_types: false,
            decimal_separator: '.',
            escape_formulas: false,
        }
    }
}

impl CsvOptions {
    /// The field delimiter, an ASCII character other than CR and LF. By
    /// default the one of a `sep=` line when reading, otherwise `,`; an
    /// explicit delimiter makes a `sep=` line a data row.
    #[must_use]
    pub fn delimiter(mut self, delimiter: char) -> Self {
        self.delimiter = Some(delimiter);
        self
    }

    /// The enclosure, an ASCII character other than CR and LF; `"` by
    /// default. Inside an enclosed field it is doubled.
    #[must_use]
    pub fn enclosure(mut self, enclosure: char) -> Self {
        self.enclosure = enclosure;
        self
    }

    /// The escape, an ASCII character other than CR and LF; off by default.
    /// Inside an enclosed field it gives the character after it.
    #[must_use]
    pub fn escape(mut self, escape: char) -> Self {
        self.escape = Some(escape);
        self
    }

    /// The WHATWG label of the encoding, or `utf-32`, `utf-32le` or
    /// `utf-32be`; `UTF-8` by default. A BOM wins over it when reading.
    #[must_use]
    pub fn encoding(mut self, label: impl Into<String>) -> Self {
        self.encoding = label.into();
        self
    }

    /// The end of each written record; [`LineEnding::CrLf`] by default.
    /// Writing only.
    #[must_use]
    pub fn line_ending(mut self, line_ending: LineEnding) -> Self {
        self.line_ending = line_ending;
        self
    }

    /// Writes a `sep=` line with the delimiter first. Off by default;
    /// writing only.
    #[must_use]
    pub fn sep_line(mut self, sep_line: bool) -> Self {
        self.sep_line = sep_line;
        self
    }

    /// Writes the BOM of a Unicode encoding (UTF-8, UTF-16, UTF-32). Off by
    /// default; writing only.
    #[must_use]
    pub fn bom(mut self, bom: bool) -> Self {
        self.bom = bom;
        self
    }

    /// Type Inference: recognises the forms the csv writer produces instead
    /// of reading every field as a String. Off by default; reading only.
    #[must_use]
    pub fn infer_types(mut self, infer_types: bool) -> Self {
        self.infer_types = infer_types;
        self
    }

    /// The decimal separator of Numbers, `.` (the default) or `,`.
    #[must_use]
    pub fn decimal_separator(mut self, separator: char) -> Self {
        self.decimal_separator = separator;
        self
    }

    /// Prefixes `'` to a String that starts with `=`, `+`, `-`, `@`, tab or
    /// CR, so that a spreadsheet does not run it as a formula. Off by
    /// default; writing only.
    #[must_use]
    pub fn escape_formulas(mut self, escape_formulas: bool) -> Self {
        self.escape_formulas = escape_formulas;
        self
    }

    /// The delimiter, `,` when it is null: the one written, and the one
    /// read without a `sep=` line (spec §9.4).
    pub(crate) fn delimiter_or_comma(&self) -> char {
        self.delimiter.unwrap_or(',')
    }

    /// Checks the options that apply to reading (spec §9.4), as opening a csv
    /// does.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for an invalid option.
    ///
    /// # Examples
    ///
    /// ```
    /// use cellstream::{CsvOptions, ErrorKind};
    ///
    /// let options = CsvOptions::default().enclosure(',');
    /// assert_eq!(options.validate_read().unwrap_err().kind(), ErrorKind::Usage);
    /// ```
    pub fn validate_read(&self) -> Result<()> {
        self.read_encoding().map(drop)
    }

    /// Checks the options that apply to writing (spec §9.4), as creating a
    /// csv does.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for an invalid option.
    ///
    /// # Examples
    ///
    /// ```
    /// use cellstream::{CsvOptions, ErrorKind};
    ///
    /// let options = CsvOptions::default().encoding("windows-1252").bom(true);
    /// assert!(options.validate_read().is_ok());
    /// assert_eq!(options.validate_write().unwrap_err().kind(), ErrorKind::Usage);
    /// ```
    pub fn validate_write(&self) -> Result<()> {
        self.write_encoding().map(drop)
    }

    /// [`Self::validate_read`], giving the encoding of the label.
    pub(crate) fn read_encoding(&self) -> Result<Encoding> {
        if let Some(delimiter) = self.delimiter {
            check_character("delimiter", delimiter)?;
        }
        check_character("enclosure", self.enclosure)?;
        if let Some(escape) = self.escape {
            check_character("escape", escape)?;
        }
        // A null delimiter is checked as the `,` it falls back to.
        let delimiter = self.delimiter_or_comma();
        let clash = if delimiter == self.enclosure {
            Some("delimiter and enclosure")
        } else if self.escape == Some(delimiter) {
            Some("delimiter and escape")
        } else if self.escape == Some(self.enclosure) {
            Some("enclosure and escape")
        } else {
            None
        };
        if let Some(pair) = clash {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("the csv {pair} are the same character"),
            ));
        }
        if !matches!(self.decimal_separator, '.' | ',') {
            return Err(Error::new(
                ErrorKind::Usage,
                format!(
                    "the csv decimal separator {:?} is neither '.' nor ','",
                    self.decimal_separator
                ),
            ));
        }
        Encoding::for_label(&self.encoding)
    }

    /// [`Self::validate_write`], giving the encoding of the label.
    pub(crate) fn write_encoding(&self) -> Result<Encoding> {
        let encoding = self.read_encoding()?;
        if self.bom && encoding.bom().is_none() {
            return Err(Error::new(
                ErrorKind::Usage,
                format!(
                    "a BOM needs UTF-8, UTF-16 or UTF-32, but the csv encoding is {:?}",
                    self.encoding
                ),
            ));
        }
        Ok(encoding)
    }
}

/// Checks a delimiter, enclosure or escape: ASCII, never CR or LF.
fn check_character(option: &str, character: char) -> Result<()> {
    if !character.is_ascii() {
        return Err(Error::new(
            ErrorKind::Usage,
            format!("the csv {option} {character:?} is not an ASCII character"),
        ));
    }
    if matches!(character, '\r' | '\n') {
        return Err(Error::new(
            ErrorKind::Usage,
            format!("the csv {option} cannot be CR or LF"),
        ));
    }
    Ok(())
}

/// The end of a written csv record.
///
/// # Examples
///
/// ```
/// use cellstream::LineEnding;
///
/// assert_eq!(LineEnding::default(), LineEnding::CrLf);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LineEnding {
    /// CR LF, as Excel writes.
    #[default]
    CrLf,
    /// LF.
    Lf,
    /// CR.
    Cr,
}

impl LineEnding {
    /// The characters of the line ending.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::CrLf => "\r\n",
            Self::Lf => "\n",
            Self::Cr => "\r",
        }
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
