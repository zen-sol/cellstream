//! Editing of xlsx (spec §9.6, ADR 0006): the entries of the package that no
//! change touches are copied as the archive stores them.

use std::cell::Cell;
use std::fmt;
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use super::decrypt::Package;
use super::package::{CONTENT_TYPES, CONTENT_TYPES_NS};
use super::reader::Opened;
use crate::memory::MemoryBudget;
use crate::output::SiblingFile;
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_archive::ZipArchive;
use crate::zip_source::ZipSource;
use crate::{EditOptions, Error, ErrorKind, Result, SaveOptions, SheetInfo, WriteOptions};

/// Editing of an existing xlsx Workbook: what no change touches is saved as
/// it was.
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{EditOptions, SaveOptions, WriteOptions};
///
/// let mut writer = cellstream::xlsx::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let file = Cursor::new(writer.finish()?);
///
/// let editor = cellstream::xlsx::Editor::open(file, EditOptions::default())?;
/// assert_eq!(editor.sheets()[0].name(), "Data");
/// let saved = editor.save(Vec::new(), SaveOptions::default())?;
/// assert!(!saved.is_empty());
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Editor<R> {
    zip: ZipSource<Package<R>>,
    budget: MemoryBudget,
    sheets: Vec<SheetInfo>,
    /// The Workbook part.
    workbook: String,
    /// The path the Workbook was opened from, `None` for a source.
    opened: Option<OpenedPath>,
    /// The Workbook was encrypted.
    encrypted: bool,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

/// The path of an opened Workbook, fixed at the opening (spec §9.6).
struct OpenedPath {
    /// The path, made absolute.
    path: PathBuf,
    /// The file it led to: another one only for a symbolic link.
    file: PathBuf,
}

impl<R> fmt::Debug for Editor<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("xlsx::Editor")
            .field("sheets", &self.sheets)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> Editor<R> {
    /// Opens the xlsx Workbook in `source` to change it.
    ///
    /// # Errors
    ///
    /// Those of [`xlsx::Reader::open`](crate::xlsx::Reader::open).
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like xlsx::Reader::open"
    )]
    pub fn open(source: R, options: EditOptions) -> Result<Self> {
        let mut budget = MemoryBudget::new(options.common.memory_budget)?;
        let opened = Opened::open(source, &options.common, &mut budget)?;
        Ok(Self {
            zip: opened.zip,
            budget,
            sheets: opened.book.sheets,
            workbook: opened.workbook,
            opened: None,
            encrypted: opened.encrypted,
            _not_sync: PhantomData,
        })
    }

    /// The Sheets of the Workbook in the order of the tabs, also hidden
    /// ones, each with its kind (spec §6, §9.0).
    pub fn sheets(&self) -> &[SheetInfo] {
        &self.sheets
    }

    /// Writes the Workbook to `sink`, which it returns. The Editor is closed
    /// even if saving fails, and `sink` can then hold a part of the file.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::UnsupportedFormat`] with a password in `options`, or
    ///   for an encrypted Workbook without
    ///   [`remove_password`](SaveOptions::remove_password): cellstream does
    ///   not save an edited Workbook encrypted yet;
    /// - [`ErrorKind::Corrupt`] for a part that ends past the file;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the index of the new package
    ///   does not fit;
    /// - [`ErrorKind::Io`] if reading the source or writing `sink` fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, as the options of every other call"
    )]
    pub fn save<W: Write>(mut self, sink: W, options: SaveOptions) -> Result<W> {
        if options.password.is_some() || (self.encrypted && !options.remove_password) {
            return Err(Error::new(
                ErrorKind::UnsupportedFormat,
                "an edited xlsx cannot be saved with a password yet",
            ));
        }
        // Spec §6: the parts written anew have the default level.
        let level = WriteOptions::default().deflate_level()?;
        let mut copy = ZipArchive::with_level(BufWriter::new(sink), level);
        for index in 0..self.zip.names().count() {
            copy.add_raw_entry(self.zip.raw_entry(index)?, &mut self.budget)?;
        }
        copy.finish()?
            .into_inner()
            .map_err(|error| Error::io("cannot write the output", error.into_error()))
    }

    /// Remembers that the Workbook was opened from `path`.
    pub(crate) fn opened_from(&mut self, path: &Path) -> Result<()> {
        let failed = |source| Error::io(format!("cannot resolve '{}'", path.display()), source);
        let path = std::path::absolute(path).map_err(failed)?;
        let file = if path.symlink_metadata().map_err(failed)?.is_symlink() {
            path.canonicalize().map_err(failed)?
        } else {
            path.clone()
        };
        self.opened = Some(OpenedPath { path, file });
        Ok(())
    }

    /// Writes the Workbook to the file at `path`, replacing the one that is
    /// there, also the one that is open: through a hidden file next to it,
    /// so that `path` stays as it was if anything fails (spec §10.4). The
    /// Editor is closed even if saving fails.
    ///
    /// On the path the Workbook was opened from
    /// ([`edit_path`](crate::edit_path)), a symbolic link is followed and the
    /// file it led to at the opening is replaced. On any other path a link is
    /// itself replaced, and the extension must not say something else than
    /// the file: `xlsx`, `xlsm`, `xltx` and `xltm` each want their own type
    /// of Workbook, and `xls`, `xlt`, `ods`, `ots` and `csv` are other File
    /// Formats. Any other extension, or none, is accepted.
    ///
    /// # Errors
    ///
    /// Those of [`save`](Self::save), [`ErrorKind::Usage`] if `path` has no
    /// file name or such an extension, before the destination is touched,
    /// [`ErrorKind::Corrupt`] if the type of the Workbook cannot be read, and
    /// [`ErrorKind::Io`] if the file cannot be created or replaced.
    pub fn save_path(mut self, path: impl AsRef<Path>, options: SaveOptions) -> Result<()> {
        let path = path.as_ref();
        let absolute = std::path::absolute(path).ok();
        let destination = match self.opened.take() {
            Some(opened) if absolute.as_ref() == Some(&opened.path) => opened.file,
            _ => {
                self.check_extension(path)?;
                path.to_path_buf()
            }
        };
        let (file, pending) = SiblingFile::create(&destination)?.split();
        // `save` closes the source, which Windows may refuse to replace.
        let file = self.save(file, options)?;
        pending.persist(&file)
    }

    /// Checks that the extension of `path` does not say something else than
    /// the type written in the file (spec §9.6).
    fn check_extension(&mut self, path: &Path) -> Result<()> {
        let Some(extension) = path.extension().and_then(|e| e.to_str()) else {
            return Ok(());
        };
        let wanted = match extension.to_ascii_lowercase().as_str() {
            "xlsx" => Some(concat!(
                "application/vnd.openxmlformats-officedocument.",
                "spreadsheetml.sheet.main+xml"
            )),
            "xlsm" => Some("application/vnd.ms-excel.sheet.macroEnabled.main+xml"),
            "xltx" => Some(concat!(
                "application/vnd.openxmlformats-officedocument.",
                "spreadsheetml.template.main+xml"
            )),
            "xltm" => Some("application/vnd.ms-excel.template.macroEnabled.main+xml"),
            "xls" | "xlt" | "ods" | "ots" | "csv" => None,
            _ => return Ok(()),
        };
        if let Some(wanted) = wanted
            && self
                .workbook_type()?
                .is_some_and(|found| found.eq_ignore_ascii_case(wanted))
        {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Usage,
            format!(
                "the extension of '{}' says another file than the xlsx Workbook being saved",
                path.display()
            ),
        ))
    }

    /// The media type of the Workbook part: its `Override`, or else the
    /// `Default` of its extension ([ECMA-376-2] §7.3.7); `None` if the
    /// package gives none.
    fn workbook_type(&mut self) -> Result<Option<String>> {
        let Some(entry) = self.zip.entry(CONTENT_TYPES)? else {
            return Ok(None);
        };
        let extension = self.workbook.rsplit_once('.').map_or("", |(_, e)| e);
        let mut xml = XmlReader::new(BufReader::new(entry), CONTENT_TYPES);
        let mut default = None;
        let found = loop {
            match xml.next(&mut self.budget)? {
                XmlEvent::Start(element) => {
                    let is_override = element.is(CONTENT_TYPES_NS, "Override");
                    let matches = if is_override {
                        element.attribute(None, "PartName")?.is_some_and(|name| {
                            name.strip_prefix('/')
                                .is_some_and(|name| name.eq_ignore_ascii_case(&self.workbook))
                        })
                    } else {
                        element.is(CONTENT_TYPES_NS, "Default")
                            && element
                                .attribute(None, "Extension")?
                                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
                    };
                    if matches {
                        let media = element.attribute(None, "ContentType")?.map(String::from);
                        if is_override {
                            break media;
                        }
                        default = default.or(media);
                    }
                }
                XmlEvent::Eof => break default,
                XmlEvent::End | XmlEvent::Text(_) | XmlEvent::Other => {}
            }
        };
        xml.release(&mut self.budget);
        Ok(found)
    }
}
