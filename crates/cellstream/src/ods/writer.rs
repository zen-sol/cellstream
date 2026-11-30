//! Streaming Write of an ods (ODF 1.4 Parts 2 and 3; spec §9.3).
//!
//! The body of `content.xml` goes to an uncompressed temporary file while
//! the rows come; [`finish`](Writer::finish) writes the package: `mimetype`,
//! the manifest, `styles.xml` and `content.xml`, with the body compressed
//! after the automatic styles (spec §9.3, Q13).

use std::cell::Cell;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::marker::PhantomData;

use crate::memory::MemoryBudget;
use crate::sheet_name::same_sheet_name;
use crate::temp::temp_file;
use crate::xml::{check_xml_text, push_attribute};
use crate::zip_archive::ZipArchive;
use crate::{Error, ErrorKind, Format, Result, WriteOptions};

/// The media type of an ods (ODF 1.4 Part 2 §3.3, Part 3 Appendix C).
const MEDIA_TYPE: &str = "application/vnd.oasis.opendocument.spreadsheet";
/// The XML declaration of every part (spec §9.3).
const DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
/// The 16,384 columns of the grid (spec §9.0), without a width.
const GRID_COLUMNS: &str = "<table:table-column table:number-columns-repeated=\"16384\"/>";
/// Bytes kept for a Sheet until `finish` besides its name.
const SHEET_ESTIMATE: usize = 64;

/// The manifest (ODF 1.4 Part 2 §4): the entry `/` and one per part.
const MANIFEST: &str = concat!(
    "<manifest:manifest xmlns:manifest=\"urn:oasis:names:tc:opendocument:xmlns:manifest:1.0\"",
    " manifest:version=\"1.4\">",
    "<manifest:file-entry manifest:full-path=\"/\" manifest:version=\"1.4\"",
    " manifest:media-type=\"application/vnd.oasis.opendocument.spreadsheet\"/>",
    "<manifest:file-entry manifest:full-path=\"styles.xml\" manifest:media-type=\"text/xml\"/>",
    "<manifest:file-entry manifest:full-path=\"content.xml\" manifest:media-type=\"text/xml\"/>",
    "</manifest:manifest>",
);

/// The namespaces of the document parts (ODF 1.4 Part 3 §3.1.3, Table 1).
const NAMESPACES: &str = concat!(
    " xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\"",
    " xmlns:style=\"urn:oasis:names:tc:opendocument:xmlns:style:1.0\"",
    " xmlns:text=\"urn:oasis:names:tc:opendocument:xmlns:text:1.0\"",
    " xmlns:table=\"urn:oasis:names:tc:opendocument:xmlns:table:1.0\"",
    " xmlns:number=\"urn:oasis:names:tc:opendocument:xmlns:datastyle:1.0\"",
    " xmlns:fo=\"urn:oasis:names:tc:opendocument:xmlns:xsl-fo-compatible:1.0\"",
    " xmlns:svg=\"urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0\"",
    " xmlns:of=\"urn:oasis:names:tc:opendocument:xmlns:of:1.2\"",
);

/// The function that renames the output of
/// [`create_path`](crate::create_path) at `finish`.
type Rename<W> = Box<dyn FnOnce(&W) -> Result<()> + Send>;

/// Streaming Write of an ods Workbook.
///
/// The rows go to an uncompressed temporary file in
/// [`WriteOptions::temp_dir`]; [`finish`](Self::finish), which is
/// mandatory, writes the whole package to the sink. Every limit is checked
/// in the method that would break it, before anything is written: the
/// Writer stays usable.
///
/// # Examples
///
/// ```
/// use cellstream::WriteOptions;
///
/// let mut writer = cellstream::ods::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let bytes = writer.finish()?;
/// assert_eq!(&bytes[30..38], b"mimetype");
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Writer<W: Write> {
    sink: W,
    rename: Option<Rename<W>>,
    budget: MemoryBudget,
    /// The body of `content.xml`: the `table:table` of the Sheets.
    body: BufWriter<File>,
    /// The names of the Sheets, the current one last.
    sheets: Vec<String>,
    /// Whether a Sheet is open.
    open: bool,
    poisoned: Option<Error>,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

impl<W: Write> std::fmt::Debug for Writer<W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ods::Writer")
            .field("sheets", &self.sheets.len())
            .field("poisoned", &self.poisoned.is_some())
            .finish_non_exhaustive()
    }
}

impl<W: Write> Writer<W> {
    /// A Writer of an ods Workbook to `sink`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if the Memory Budget is below 1 MiB or the options
    /// declare another File Format; [`ErrorKind::UnsupportedFormat`] for
    /// Document Properties, not written yet; [`ErrorKind::Io`] if the
    /// temporary file of the body cannot be created in
    /// [`WriteOptions::temp_dir`].
    pub fn create(sink: W, options: WriteOptions) -> Result<Self> {
        Format::Ods.check_declared(options.format)?;
        let budget = MemoryBudget::new(options.memory_budget)?;
        if !options.properties.is_empty() {
            return Err(not_implemented("Document Properties"));
        }
        let dir = options.temp_dir.unwrap_or_else(std::env::temp_dir);
        Ok(Self {
            sink,
            rename: None,
            budget,
            body: BufWriter::new(temp_file(&dir)?),
            sheets: Vec::new(),
            open: false,
            poisoned: None,
            _not_sync: PhantomData,
        })
    }

    /// Renames the output over its destination at `finish`.
    #[expect(dead_code, reason = "used by create_path from 6.16e")]
    pub(crate) fn with_rename(mut self, rename: Rename<W>) -> Self {
        self.rename = Some(rename);
        self
    }

    /// Runs `f`, unless the Writer is poisoned, and poisons it on an error
    /// that poisons (spec §8.2).
    fn guard<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if let Some(error) = &self.poisoned {
            return Err(error.poisoned_by());
        }
        let result = f(self);
        if let Err(error) = &result
            && error.poisons()
        {
            self.poisoned = Some(error.share());
        }
        result
    }

    /// Starts a new Sheet named `name`, closing the previous one.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidValue`] for a name with a character that XML 1.0
    /// cannot hold (spec §9.0); [`ErrorKind::LimitExceeded`] for an empty
    /// name or one already used, regardless of case;
    /// [`ErrorKind::UnsupportedFormat`] for column widths, not written yet;
    /// [`ErrorKind::Io`] if writing the temporary file fails.
    pub fn start_sheet(&mut self, name: &str, column_widths: &[(u16, f64)]) -> Result<()> {
        self.guard(|this| {
            check_xml_text("Sheet name", name)?;
            check_name(name, &this.sheets)?;
            if !column_widths.is_empty() {
                return Err(not_implemented("column widths"));
            }
            this.budget.reserve(name.len() + SHEET_ESTIMATE)?;
            this.close_sheet()?;
            // The schema of `table:table` (ODF 1.4 Part 3 §9.1.2) asks for
            // at least one column; they cover the grid (spec §9.3).
            let mut xml = String::from("<table:table table:name=\"");
            push_attribute(&mut xml, name);
            xml.push_str("\">");
            xml.push_str(GRID_COLUMNS);
            this.write_body(xml.as_bytes())?;
            this.sheets.push(name.to_owned());
            this.open = true;
            Ok(())
        })
    }

    /// Writes the end of the current Sheet; a table without rows gets one
    /// empty row, since the schema of ODF 1.4 Part 3 §9.1.2 asks for at
    /// least one.
    fn close_sheet(&mut self) -> Result<()> {
        if !std::mem::take(&mut self.open) {
            return Ok(());
        }
        self.write_body(b"<table:table-row><table:table-cell/></table:table-row></table:table>")
    }

    fn write_body(&mut self, bytes: &[u8]) -> Result<()> {
        self.body
            .write_all(bytes)
            .map_err(|source| Error::io("cannot write the temporary file of content.xml", source))
    }

    /// Writes the Workbook to the sink and returns it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if no Sheet was started; [`ErrorKind::Io`] if
    /// reading the temporary file or writing the sink fails;
    /// [`ErrorKind::LimitExceeded`] if `content.xml` would reach 4 GiB
    /// uncompressed.
    pub fn finish(mut self) -> Result<W> {
        if let Some(error) = &self.poisoned {
            return Err(error.poisoned_by());
        }
        if self.sheets.is_empty() {
            return Err(Error::new(
                ErrorKind::Usage,
                "a Workbook needs at least one Sheet: call start_sheet before finish",
            ));
        }
        self.close_sheet()?;
        let mut body = self.body.into_inner().map_err(|e| {
            Error::io(
                "cannot write the temporary file of content.xml",
                e.into_error(),
            )
        })?;
        body.seek(SeekFrom::Start(0))
            .map_err(|source| Error::io("cannot read the temporary file of content.xml", source))?;
        let mut zip = ZipArchive::new(BufWriter::new(self.sink));
        zip.add_stored_entry("mimetype", MEDIA_TYPE.as_bytes())?;
        zip.start_entry("META-INF/manifest.xml")?;
        zip.write(DECLARATION.as_bytes())?;
        zip.write(MANIFEST.as_bytes())?;
        zip.start_entry("styles.xml")?;
        zip.write(styles().as_bytes())?;
        zip.start_entry(super::CONTENT)?;
        zip.write(DECLARATION.as_bytes())?;
        zip.write(
            format!(
                "<office:document-content{NAMESPACES} office:version=\"1.4\">\
                 <office:body><office:spreadsheet>"
            )
            .as_bytes(),
        )?;
        let mut chunk = vec![0; 64 * 1024];
        loop {
            let read = body.read(&mut chunk).map_err(|source| {
                Error::io("cannot read the temporary file of content.xml", source)
            })?;
            if read == 0 {
                break;
            }
            zip.write(&chunk[..read])?;
        }
        zip.write(b"</office:spreadsheet></office:body></office:document-content>")?;
        let sink = zip
            .finish()?
            .into_inner()
            .map_err(|e| Error::io("cannot write the output", e.into_error()))?;
        if let Some(rename) = self.rename {
            rename(&sink)?;
        }
        Ok(sink)
    }
}

/// `styles.xml`: only the default styles of cells, with Liberation Sans 10
/// (spec §5.4), and of columns, 64 px wide (spec §9.3, Q13, Q29).
fn styles() -> String {
    // 64 px at 96 DPI in cm, with the 15 significant digits of spec §9.3.
    const DEFAULT_WIDTH: &str = "1.69333333333333cm";
    format!(
        "{DECLARATION}<office:document-styles{NAMESPACES} office:version=\"1.4\">\
         <office:font-face-decls>{}</office:font-face-decls>\
         <office:styles>\
         <style:default-style style:family=\"table-cell\">\
         <style:text-properties style:font-name=\"Liberation Sans\" fo:font-size=\"10pt\"/>\
         </style:default-style>\
         <style:default-style style:family=\"table-column\">\
         <style:table-column-properties style:column-width=\"{DEFAULT_WIDTH}\"/>\
         </style:default-style>\
         </office:styles></office:document-styles>",
        crate::style::ods::font_face("Liberation Sans")
    )
}

/// Checks a Sheet name of ods: not empty and unique regardless of case,
/// without the limits of Excel (spec §9.3, #356).
fn check_name(name: &str, others: &[String]) -> Result<()> {
    if name.is_empty() {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            "a Sheet name cannot be empty",
        ));
    }
    if let Some(other) = others.iter().find(|other| same_sheet_name(name, other)) {
        return Err(Error::new(
            ErrorKind::LimitExceeded,
            format!("Sheet name {name:?} is already used by Sheet {other:?}"),
        ));
    }
    Ok(())
}

/// The error of a feature of the ods Writer that comes in a later step of
/// Phase 6.
fn not_implemented(what: &str) -> Error {
    Error::new(
        ErrorKind::UnsupportedFormat,
        format!("writing {what} to ods is not implemented yet"),
    )
}
