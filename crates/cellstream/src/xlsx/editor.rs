//! Editing of xlsx (spec §9.6, ADR 0006): the entries of the package that no
//! change touches are copied as the archive stores them.

use std::cell::Cell;
use std::fmt;
use std::io::{BufWriter, Read, Seek, Write};
use std::marker::PhantomData;
use std::path::Path;

use super::decrypt::Package;
use super::reader::Opened;
use crate::memory::MemoryBudget;
use crate::output::SiblingFile;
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
    /// The Workbook was encrypted.
    encrypted: bool,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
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

    /// Writes the Workbook to the file at `path`, replacing the one that is
    /// there, also the one that is open: through a hidden file next to it,
    /// so that `path` stays as it was if anything fails (spec §10.4). The
    /// Editor is closed even if saving fails.
    ///
    /// # Errors
    ///
    /// Those of [`save`](Self::save), [`ErrorKind::Usage`] if `path` has no
    /// file name, and [`ErrorKind::Io`] if the file cannot be created or
    /// replaced.
    pub fn save_path(self, path: impl AsRef<Path>, options: SaveOptions) -> Result<()> {
        let (file, pending) = SiblingFile::create(path.as_ref())?.split();
        // `save` closes the source, which Windows may refuse to replace.
        let file = self.save(file, options)?;
        pending.persist(&file)
    }
}
