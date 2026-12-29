//! Editing of xls (spec §9.6, ADR 0006): the streams and the storages of the
//! Compound File that no change touches are copied as they are.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::io::{self, BufReader, BufWriter, Read, Seek, Write};
use std::marker::PhantomData;
use std::path::Path;

use super::Reader;
use super::container::STREAM_NAMES;
use crate::cfb::{Stream, StreamReader, compare_names, write_container_with};
use crate::editor::OpenedPath;
use crate::memory::Charge;
use crate::output::SiblingFile;
use crate::reader::find_sheet;
use crate::temp::{TempDir, TempFile};
use crate::zip_archive::CHUNK;
use crate::{
    CellInput, CellRange, EditOptions, Error, ErrorKind, Format, ReadOptions, Result, SaveOptions,
    SheetInfo, SheetKind, SheetSelector, SheetVisibility, Style, StyleId,
};

/// The digital signature of a Workbook: the stream of [MS-OFFCRYPTO] 2.5.1.4
/// or the storage of 2.5.3.
const SIGNATURE_STREAM: &str = "_signatures";
const SIGNATURE_STORAGE: &str = "_xmlsignatures";

/// Editing of an existing xls Workbook: what no change touches is saved as
/// it was, also what cellstream does not read, such as macros.
///
/// For now it is only copied: every change gives
/// [`ErrorKind::UnsupportedFormat`].
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{EditOptions, SaveOptions, WriteOptions};
///
/// let mut writer = cellstream::xls::Writer::create(Vec::new(), WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let file = Cursor::new(writer.finish()?);
///
/// let editor = cellstream::xls::Editor::open(file, EditOptions::default())?;
/// assert_eq!(editor.sheets()[0].name(), "Data");
/// let saved = editor.save(Vec::new(), SaveOptions::default())?;
/// assert!(!saved.is_empty());
/// # Ok::<(), cellstream::Error>(())
/// ```
pub struct Editor<R> {
    /// What the Reader knows of the file, and its Memory Budget; in a box, as
    /// it is much larger than the Editors of the other File Formats.
    reader: Box<Reader<R>>,
    /// The Sheet that the changes go to, `None` without a worksheet.
    current: Option<usize>,
    /// For a Workbook to copy to a URL of the Binding.
    temp: TempDir,
    /// The path the Workbook was opened from, `None` for a source.
    opened: Option<OpenedPath>,
    /// Send but not Sync (spec §4.3).
    _not_sync: PhantomData<Cell<()>>,
}

impl<R> fmt::Debug for Editor<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("xls::Editor")
            .field("sheets", &self.reader.sheets)
            .finish_non_exhaustive()
    }
}

/// What a change, or a Workbook with a password, gives until its box of the
/// Phase 12 is done (spec §9.6).
fn not_yet(what: &str) -> Error {
    Error::new(
        ErrorKind::UnsupportedFormat,
        format!("{what} is not supported yet"),
    )
}

impl<R: Read + Seek> Editor<R> {
    /// Opens the xls Workbook in `source` to change it.
    ///
    /// # Errors
    ///
    /// Those of [`xls::Reader::open`](crate::xls::Reader::open),
    /// [`ErrorKind::EditRefused`] for a Workbook with a digital signature,
    /// which any change makes invalid, and [`ErrorKind::UnsupportedFormat`]
    /// for an encrypted one, which cannot be edited yet.
    pub fn open(source: R, options: EditOptions) -> Result<Self> {
        let temp = options.common.temp_dir(true);
        let options = ReadOptions {
            common: options.common,
            ..ReadOptions::default()
        };
        let mut reader = Box::new(Reader::open(source, options)?);
        let budget = &mut reader.budget;
        let file = reader.stream.compound_file_mut();
        if file.find_stream(SIGNATURE_STREAM, budget)?.is_some()
            || file.has_storage(SIGNATURE_STORAGE, budget)?
        {
            return Err(Error::new(
                ErrorKind::EditRefused,
                "the xls has a digital signature, which any change makes invalid: \
                 save it without one before editing it",
            ));
        }
        if reader.stream.is_encrypted() {
            return Err(not_yet("editing an encrypted xls"));
        }
        // Spec §9.6: the first visible worksheet, or the first of all.
        let sheets = &reader.sheets;
        let worksheet = |s: &SheetInfo| s.kind() == SheetKind::Worksheet;
        let current = sheets
            .iter()
            .position(|s| worksheet(s) && s.visibility() == SheetVisibility::Visible)
            .or_else(|| sheets.iter().position(worksheet));
        Ok(Self {
            reader,
            current,
            temp,
            opened: None,
            _not_sync: PhantomData,
        })
    }

    /// The Sheets of the Workbook in the order of the tabs, also hidden
    /// ones, each with its kind (spec §6, §9.0).
    pub fn sheets(&self) -> &[SheetInfo] {
        &self.reader.sheets
    }

    /// Chooses the Sheet that the following changes go to, any number of
    /// times and in any order, and returns its index among
    /// [`sheets`](Self::sheets). Until then it is the first visible
    /// worksheet, or the first worksheet if all are hidden.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for no such Sheet, or one that is not a
    /// worksheet.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<usize> {
        let sheets = &self.reader.sheets;
        let index = find_sheet(sheets, sheet.into())?;
        if sheets.get(index).map(SheetInfo::kind) != Some(SheetKind::Worksheet) {
            return Err(Error::new(
                ErrorKind::Usage,
                "only the Cells of a worksheet can be changed",
            ));
        }
        self.current = Some(index);
        Ok(index)
    }

    /// Not supported yet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`].
    pub fn set_cell(&mut self, _row: u32, _column: u16, _cell: CellInput<'_>) -> Result<()> {
        Err(not_yet("changing the Cells of an xls"))
    }

    /// Not supported yet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`].
    pub fn append_row<'a>(
        &mut self,
        _cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
    ) -> Result<()> {
        Err(not_yet("adding rows to an xls"))
    }

    /// Not supported yet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`].
    pub fn add_style(&mut self, _style: &Style) -> Result<StyleId> {
        Err(not_yet("changing the Styles of an xls"))
    }

    /// Not supported yet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`].
    pub fn set_style(&mut self, _range: CellRange, _style: &Style) -> Result<()> {
        Err(not_yet("changing the Styles of an xls"))
    }

    /// Not supported yet.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`].
    pub fn clear_style(&mut self, _range: CellRange) -> Result<()> {
        Err(not_yet("changing the Styles of an xls"))
    }

    /// Writes the Workbook to `sink`, which it returns. The Editor is closed
    /// even if saving fails, and `sink` can then hold a part of the file.
    ///
    /// Some files hold two copies of the Workbook, the second one, the
    /// `Book` stream, for Excel 5.0 and 95: that one goes, as it would keep
    /// the old Cells.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a password, as cellstream writes no
    ///   encrypted xls, before anything is written;
    /// - [`ErrorKind::Corrupt`] for a stream or a storage of the Compound File
    ///   that cannot be read;
    /// - [`ErrorKind::LimitExceeded`] for a file over 2 GiB, the limit of an
    ///   xls;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the index of the Compound
    ///   File does not fit;
    /// - [`ErrorKind::Io`] if reading the source or writing `sink` fails.
    pub fn save<W: Write>(mut self, sink: W, options: SaveOptions) -> Result<W> {
        options.password_after(None, Format::Xls)?;
        let budget = &mut self.reader.budget;
        let file = self.reader.stream.compound_file_mut();
        let (storages, mut streams) = file.tree(&mut Charge::default(), budget)?;
        // Spec §9.6 (12.0c, D25): the first of the names is the Workbook that
        // was opened.
        let [workbook, book] = STREAM_NAMES;
        let named = |name| move |(path, _): &(String, _)| compare_names(path, name).is_eq();
        if streams.iter().any(named(workbook)) {
            streams.retain(|stream| !named(book)(stream));
        }
        let file = RefCell::new(file);
        let copies = streams
            .iter()
            .map(|(path, entry)| {
                Stream::new(path, entry.size, |out| {
                    let mut file = file.borrow_mut();
                    let stream = StreamReader::new(&mut **file, *entry);
                    let copied = io::copy(&mut BufReader::with_capacity(CHUNK, stream), out);
                    copied.map(drop).map_err(|error| {
                        Error::carried_by(&error)
                            .unwrap_or_else(|| Error::io("cannot write the output", error))
                    })
                })
            })
            .collect();
        let mut out = BufWriter::new(sink);
        write_container_with(&mut out, copies, &storages)?;
        out.into_inner()
            .map_err(|error| Error::io("cannot write the output", error.into_error()))
    }

    /// Remembers that the Workbook was opened from `path`.
    pub(crate) fn opened_from(&mut self, path: &Path) -> Result<()> {
        self.opened = Some(OpenedPath::of(path)?);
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
    /// itself replaced, and the extension must not be that of another File
    /// Format: `xlsx`, `xlsm`, `xltx`, `xltm`, `ods`, `ots` or `csv`. Any
    /// other extension, or none, is accepted.
    ///
    /// # Errors
    ///
    /// Those of [`save`](Self::save), [`ErrorKind::Usage`] if `path` has no
    /// file name or such an extension, before the destination is touched, and
    /// [`ErrorKind::Io`] if the file cannot be created or replaced.
    pub fn save_path(mut self, path: impl AsRef<Path>, options: SaveOptions) -> Result<()> {
        let path = path.as_ref();
        let opened = self.opened.take().and_then(|opened| opened.file_for(path));
        let destination = if let Some(file) = opened {
            file
        } else {
            check_extension(path)?;
            path.to_path_buf()
        };
        let (file, pending) = SiblingFile::create(&destination)?.split();
        // `save` closes the source, which Windows may refuse to replace.
        let file = self.save(file, options)?;
        pending.persist(&file)
    }

    /// Saves to an encrypted temporary file, to copy from its start to `name`,
    /// a URL of the Binding, as [`xlsx::Editor`](crate::xlsx::Editor) does
    /// (spec §9.6).
    pub(crate) fn save_temporary(self, name: &Path, options: SaveOptions) -> Result<TempFile> {
        check_extension(name)?;
        let file = self.temp.file()?;
        let mut file = self.save(file, options)?;
        file.rewind()
            .map_err(|source| Error::io("cannot read a temporary file", source))?;
        Ok(file)
    }

    /// The name of the current Sheet, or the error of a Workbook without a
    /// worksheet.
    pub(crate) fn current_name(&self) -> Result<&str> {
        let Some(sheet) = self.current else {
            let why = "the Workbook has no worksheet to change";
            return Err(Error::new(ErrorKind::Usage, why));
        };
        Ok(self.reader.sheets.get(sheet).map_or("", SheetInfo::name))
    }
}

/// Checks that the extension of `path` is not that of another File Format
/// (spec §9.6).
fn check_extension(path: &Path) -> Result<()> {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    if !matches!(
        extension.to_ascii_lowercase().as_str(),
        "xlsx" | "xlsm" | "xltx" | "xltm" | "ods" | "ots" | "csv"
    ) {
        return Ok(());
    }
    Err(Error::new(
        ErrorKind::Usage,
        format!(
            "the extension of '{}' says another file than the xls Workbook being saved",
            path.display()
        ),
    ))
}
