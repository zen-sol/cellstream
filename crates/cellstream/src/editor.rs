//! The facade of Editing over every File Format (spec §6, §9.6).

use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use crate::memory::MemoryBudget;
use crate::reader::{detect_format, open_file};
use crate::{
    CellInput, CellRange, DocumentProperties, EditOptions, Error, ErrorKind, Format, Result,
    SaveOptions, SheetInfo, SheetOptions, SheetSelector, Style, StyleId, csv, ods, xls, xlsx,
};

/// The path of an opened Workbook, fixed at the opening (spec §9.6).
pub(crate) struct OpenedPath {
    /// The path, made absolute.
    path: PathBuf,
    /// The file it led to: another one only for a symbolic link.
    file: PathBuf,
}

impl OpenedPath {
    pub(crate) fn of(path: &Path) -> Result<Self> {
        let failed = |source| Error::io(format!("cannot resolve '{}'", path.display()), source);
        let path = std::path::absolute(path).map_err(failed)?;
        let file = if path.symlink_metadata().map_err(failed)?.is_symlink() {
            path.canonicalize().map_err(failed)?
        } else {
            path.clone()
        };
        Ok(Self { path, file })
    }

    /// The file to replace if `to` is the path that was opened.
    pub(crate) fn file_for(self, to: &Path) -> Option<PathBuf> {
        (std::path::absolute(to).ok() == Some(self.path)).then_some(self.file)
    }
}

/// The error of `format`, whose Sheets cannot be changed yet.
fn no_sheets(format: &str) -> Error {
    not_yet("Sheets", format)
}

/// The error of `format`, whose column widths cannot be changed yet.
fn no_widths(format: &str) -> Error {
    not_yet("column widths", format)
}

/// The error of `format`, whose merged Cells cannot be changed yet.
fn no_merges(format: &str) -> Error {
    not_yet("merged Cells", format)
}

/// The error of `format`, whose Document Properties cannot be changed yet.
fn no_properties(format: &str) -> Error {
    not_yet("Document Properties", format)
}

fn not_yet(what: &str, format: &str) -> Error {
    let why = format!("changing the {what} of an existing {format} is not supported yet");
    Error::new(ErrorKind::UnsupportedFormat, why)
}

/// An existing Workbook open for Editing: it is saved as a new file, or over
/// the same one, with what no change touches as it was, also what cellstream
/// does not read, such as charts and macros.
///
/// Saving closes the Editor; dropping it discards the changes. Nothing
/// checks whether another program changed the file in the meantime: the last
/// one that saves wins.
///
/// # Examples
///
/// ```
/// use std::io::Cursor;
///
/// use cellstream::{EditOptions, Editor, Format, SaveOptions, WriteOptions, Writer};
///
/// let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default())?;
/// writer.start_sheet("Data", &[])?;
/// let file = Cursor::new(writer.finish()?);
///
/// let editor = Editor::open(file, EditOptions::default())?;
/// assert_eq!(editor.sheets()[0].name(), "Data");
/// let saved = editor.save(Vec::new(), SaveOptions::default())?;
/// assert!(!saved.is_empty());
/// # Ok::<(), cellstream::Error>(())
/// ```
#[expect(
    clippy::large_enum_variant,
    reason = "one Editor for each Workbook, moved a few times"
)]
#[non_exhaustive]
#[derive(Debug)]
pub enum Editor<R> {
    /// An xlsx Workbook.
    Xlsx(xlsx::Editor<R>),
    /// An ods Workbook.
    Ods(ods::Editor<R>),
    /// An xls Workbook.
    Xls(xls::Editor<R>),
    /// A csv.
    Csv(csv::Editor<R>),
}

impl<R: Read + Seek> Editor<R> {
    /// Opens the Workbook in `source` to change it, recognising its File
    /// Format from the content; csv must be declared in `options`.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, or a declared
    ///   format other than the content;
    /// - [`ErrorKind::UnsupportedFormat`] for content that is not a Workbook;
    /// - [`ErrorKind::Encrypted`] for an encrypted Workbook that the password
    ///   of `options` does not open;
    /// - [`ErrorKind::EditRefused`] for a Workbook with a digital signature,
    ///   which any change makes invalid;
    /// - [`ErrorKind::Corrupt`] for a Workbook that cannot be read;
    /// - [`ErrorKind::MemoryBudgetExceeded`] if the index of the file or its
    ///   Sheets do not fit in the Memory Budget;
    /// - [`ErrorKind::Io`] if reading the source fails.
    pub fn open(mut source: R, options: EditOptions) -> Result<Self> {
        let declared = options.common.format;
        let format = if declared == Some(Format::Csv) {
            Format::Csv
        } else {
            let mut budget = MemoryBudget::new(options.common.memory_budget)?;
            detect_format(&mut source, &mut budget)?
        };
        match format {
            Format::Xlsx => xlsx::Editor::open(source, options).map(Self::Xlsx),
            Format::Ods => ods::Editor::open(source, options).map(Self::Ods),
            Format::Xls => xls::Editor::open(source, options).map(Self::Xls),
            Format::Csv => csv::Editor::open(source, options).map(Self::Csv),
        }
    }

    /// The Sheets of the Workbook in their order, with their visibility and
    /// their kind (spec §9.0).
    pub fn sheets(&self) -> &[SheetInfo] {
        match self {
            Self::Xlsx(editor) => editor.sheets(),
            Self::Ods(editor) => editor.sheets(),
            Self::Xls(editor) => editor.sheets(),
            Self::Csv(editor) => editor.sheets(),
        }
    }

    /// Chooses the Sheet that the following changes go to, by index or name,
    /// any number of times and in any order, and returns its index among
    /// [`sheets`](Self::sheets). Until then it is the first visible
    /// worksheet, or the first worksheet if all are hidden.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] for no such Sheet, or one that is not a
    /// worksheet.
    pub fn select_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<usize> {
        match self {
            Self::Xlsx(editor) => editor.select_sheet(sheet),
            Self::Ods(editor) => editor.select_sheet(sheet),
            Self::Xls(editor) => editor.select_sheet(sheet),
            Self::Csv(editor) => editor.select_sheet(sheet),
        }
    }

    /// Adds a Sheet named `name` after the others, with the `options` of a
    /// Writer, and returns its index. It becomes the current one, and
    /// [`sheets`](Self::sheets) has it at once: its Cells come with
    /// [`set_cell`](Self::set_cell) and [`append_row`](Self::append_row). The
    /// Workbook opens on it only if `options` make it
    /// [`active`](SheetOptions::active), else where it opened before.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for xls, for now, and those of
    /// [`xlsx::Editor::add_sheet`] and [`ods::Editor::add_sheet`].
    pub fn add_sheet(&mut self, name: &str, options: SheetOptions<'_>) -> Result<usize> {
        match self {
            Self::Xlsx(editor) => editor.add_sheet(name, options),
            Self::Ods(editor) => editor.add_sheet(name, options),
            Self::Xls(_) => Err(no_sheets("xls")),
            Self::Csv(_) => Err(no_sheets("csv")),
        }
    }

    /// Gives the Sheet `sheet`, of any kind, the name `new_name`:
    /// [`sheets`](Self::sheets) has it at once, and it changes wherever the
    /// Workbook cites the Sheet, but not in texts and macros. The Cached
    /// Results go.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for xls, for now, and those of
    /// [`xlsx::Editor::rename_sheet`] and [`ods::Editor::rename_sheet`].
    pub fn rename_sheet<'a>(
        &mut self,
        sheet: impl Into<SheetSelector<'a>>,
        new_name: &str,
    ) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.rename_sheet(sheet, new_name),
            Self::Ods(editor) => editor.rename_sheet(sheet, new_name),
            Self::Xls(_) => Err(no_sheets("xls")),
            Self::Csv(_) => Err(no_sheets("csv")),
        }
    }

    /// Removes the Sheet `sheet`, of any kind, with all that is in it:
    /// [`sheets`](Self::sheets) loses it at once, and those after it go down by
    /// one index. [`save`](Self::save) refuses it if something else in the
    /// Workbook cites the Sheet. The Cached Results go.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for xls, for now, and those of
    /// [`xlsx::Editor::remove_sheet`] and [`ods::Editor::remove_sheet`].
    pub fn remove_sheet<'a>(&mut self, sheet: impl Into<SheetSelector<'a>>) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.remove_sheet(sheet),
            Self::Ods(editor) => editor.remove_sheet(sheet),
            Self::Xls(_) => Err(no_sheets("xls")),
            Self::Csv(_) => Err(no_sheets("csv")),
        }
    }

    /// Changes the Cell at `row` and `column`, 0-based, of the current Sheet,
    /// which keeps its Style. Changes come in any order, and on a Cell the
    /// last one counts.
    ///
    /// # Errors
    ///
    /// See the Editor of each File Format, for example
    /// [`xlsx::Editor::set_cell`].
    pub fn set_cell(&mut self, row: u32, column: u16, cell: CellInput<'_>) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.set_cell(row, column, cell),
            Self::Ods(editor) => editor.set_cell(row, column, cell),
            Self::Xls(editor) => editor.set_cell(row, column, cell),
            Self::Csv(editor) => editor.set_cell(row, column, cell),
        }
    }

    /// Adds a row at the end of the current Sheet, with `cells` by strictly
    /// increasing 0-based column; without Cells it leaves a blank row. The
    /// rows wait in a temporary file, and start after the last one with a
    /// Value or a Formula once every other change is made.
    ///
    /// # Errors
    ///
    /// See the Editor of each File Format, for example
    /// [`xlsx::Editor::append_row`].
    ///
    /// # Examples
    ///
    /// ```
    /// use cellstream::{CellInput, EditOptions, SaveOptions, edit_path};
    ///
    /// fn log(path: &str, what: &str, total: f64) -> cellstream::Result<()> {
    ///     let mut editor = edit_path(path, EditOptions::default())?;
    ///     editor.append_row([(0, CellInput::new(what)), (1, CellInput::new(total))])?;
    ///     editor.save_path(path, SaveOptions::default())
    /// }
    /// # let _ = log;
    /// ```
    pub fn append_row<'a>(
        &mut self,
        cells: impl IntoIterator<Item = (u16, CellInput<'a>)>,
    ) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.append_row(cells),
            Self::Ods(editor) => editor.append_row(cells),
            Self::Xls(editor) => editor.append_row(cells),
            Self::Csv(editor) => editor.append_row(cells),
        }
    }

    /// Registers a Style for [`CellInput::with_style`]; equal ones have one
    /// [`StyleId`], which holds only for this Editor.
    ///
    /// # Errors
    ///
    /// See the Editor of each File Format, for example
    /// [`xlsx::Editor::add_style`].
    pub fn add_style(&mut self, style: &Style) -> Result<StyleId> {
        match self {
            Self::Xlsx(editor) => editor.add_style(style),
            Self::Ods(editor) => editor.add_style(style),
            Self::Xls(editor) => editor.add_style(style),
            Self::Csv(editor) => editor.add_style(style),
        }
    }

    /// Changes the Style of the Cells of `range` in the current Sheet, only in
    /// what `style` says; the changes add up in the order they are given. The
    /// Cells that the file does not have are made, empty: in an xlsx
    /// `A1:A1048576` writes a million Cells.
    ///
    /// # Errors
    ///
    /// See the Editor of each File Format, for example
    /// [`xlsx::Editor::set_style`].
    pub fn set_style(&mut self, range: CellRange, style: &Style) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.set_style(range, style),
            Self::Ods(editor) => editor.set_style(range, style),
            Self::Xls(editor) => editor.set_style(range, style),
            Self::Csv(editor) => editor.set_style(range, style),
        }
    }

    /// Takes the whole Style away from the Cells of `range` in the current
    /// Sheet, which take the default one of the Workbook. No Cell is made.
    ///
    /// # Errors
    ///
    /// See the Editor of each File Format, for example
    /// [`xlsx::Editor::clear_style`].
    pub fn clear_style(&mut self, range: CellRange) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.clear_style(range),
            Self::Ods(editor) => editor.clear_style(range),
            Self::Xls(editor) => editor.clear_style(range),
            Self::Csv(editor) => editor.clear_style(range),
        }
    }

    /// Changes the widths of the columns given, by 0-based index, in the
    /// current Sheet: in characters, where 0 hides the column, another width
    /// shows it again and `None` takes it back to the default width of the
    /// Sheet. The other columns stay as they are.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for xls, for now, and those of
    /// [`xlsx::Editor::set_column_widths`] and
    /// [`ods::Editor::set_column_widths`].
    pub fn set_column_widths(&mut self, widths: &[(u16, Option<f64>)]) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.set_column_widths(widths),
            Self::Ods(editor) => editor.set_column_widths(widths),
            Self::Xls(_) => Err(no_widths("xls")),
            Self::Csv(_) => Err(no_widths("csv")),
        }
    }

    /// Changes the default column width of the current Sheet, in characters,
    /// which the columns without a width of their own have; `None` is the
    /// standard one, and 0 hides those columns.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for xls, for now, and those of
    /// [`xlsx::Editor::set_default_column_width`] and
    /// [`ods::Editor::set_default_column_width`].
    pub fn set_default_column_width(&mut self, width: Option<f64>) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.set_default_column_width(width),
            Self::Ods(editor) => editor.set_default_column_width(width),
            Self::Xls(_) => Err(no_widths("xls")),
            Self::Csv(_) => Err(no_widths("csv")),
        }
    }

    /// Merges the Cells of `range` in the current Sheet, which then shows only
    /// the first one. A Value in another one is refused by
    /// [`save`](Self::save), unless [`set_cell`](Self::set_cell) empties that
    /// Cell, before or after this call.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for xls, for now, and those of
    /// [`xlsx::Editor::merge_cells`] and [`ods::Editor::merge_cells`].
    pub fn merge_cells(&mut self, range: CellRange) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.merge_cells(range),
            Self::Ods(editor) => editor.merge_cells(range),
            Self::Xls(_) => Err(no_merges("xls")),
            Self::Csv(_) => Err(no_merges("csv")),
        }
    }

    /// Splits every merge of the current Sheet that shares a Cell with
    /// `range`, also one that is not all in it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for xls, for now, and those of
    /// [`xlsx::Editor::unmerge_cells`] and [`ods::Editor::unmerge_cells`].
    pub fn unmerge_cells(&mut self, range: CellRange) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.unmerge_cells(range),
            Self::Ods(editor) => editor.unmerge_cells(range),
            Self::Xls(_) => Err(no_merges("xls")),
            Self::Csv(_) => Err(no_merges("csv")),
        }
    }

    /// Changes the Document Properties of the Workbook that `properties` has,
    /// the custom ones one by one, by name; the others stay as they are.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for xls, for now, and those of
    /// [`xlsx::Editor::set_properties`] and [`ods::Editor::set_properties`].
    pub fn set_properties(&mut self, properties: DocumentProperties) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.set_properties(properties),
            Self::Ods(editor) => editor.set_properties(properties),
            Self::Xls(_) => Err(no_properties("xls")),
            Self::Csv(_) => Err(no_properties("csv")),
        }
    }

    /// Takes away every Document Property of the Workbook, dates and custom
    /// ones included. In ods the name of who printed the file
    /// (`meta:printed-by`) and the date of that (`meta:print-date`) stay.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::UnsupportedFormat`] for xls, for now, and those of
    /// [`xlsx::Editor::clear_properties`] and
    /// [`ods::Editor::clear_properties`].
    pub fn clear_properties(&mut self) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.clear_properties(),
            Self::Ods(editor) => editor.clear_properties(),
            Self::Xls(_) => Err(no_properties("xls")),
            Self::Csv(_) => Err(no_properties("csv")),
        }
    }

    /// Writes the Workbook to `sink`, which it returns. The Editor is closed
    /// even if saving fails, and `sink` can then hold a part of the file.
    ///
    /// An encrypted Workbook keeps the password that opened it, unless
    /// `options` give another one or remove it.
    ///
    /// # Errors
    ///
    /// See the Editor of each File Format, for example
    /// [`xlsx::Editor::save`].
    pub fn save<W: Write>(self, sink: W, options: SaveOptions) -> Result<W> {
        match self {
            Self::Xlsx(editor) => editor.save(sink, options),
            Self::Ods(editor) => editor.save(sink, options),
            Self::Xls(editor) => editor.save(sink, options),
            Self::Csv(editor) => editor.save(sink, options),
        }
    }

    /// Writes the Workbook to the file at `path`, replacing the one that is
    /// there, also the one that is open: `path` stays as it was if anything
    /// fails (spec §10.4). The Editor is closed even if saving fails.
    ///
    /// The path [`edit_path`] opened is fixed then: saving on it follows a
    /// symbolic link and replaces the file that was read. On another path the
    /// extension must not say something else than the file, or saving is
    /// [`ErrorKind::Usage`] before the destination is touched.
    ///
    /// # Errors
    ///
    /// See the Editor of each File Format, for example
    /// [`xlsx::Editor::save_path`].
    pub fn save_path(self, path: impl AsRef<Path>, options: SaveOptions) -> Result<()> {
        match self {
            Self::Xlsx(editor) => editor.save_path(path, options),
            Self::Ods(editor) => editor.save_path(path, options),
            Self::Xls(editor) => editor.save_path(path, options),
            Self::Csv(editor) => editor.save_path(path, options),
        }
    }

    /// For the Binding: the saved Workbook to copy to `name`, a URL of PHP,
    /// from an encrypted temporary file, so that nothing reaches the
    /// destination, which may be the source too, if saving fails. The
    /// extension of `name` is checked as by [`save_path`](Self::save_path).
    #[doc(hidden)]
    pub fn save_temporary(self, name: &Path, options: SaveOptions) -> Result<impl Read + use<R>> {
        match self {
            Self::Xlsx(editor) => editor.save_temporary(name, options),
            Self::Ods(editor) => editor.save_temporary(name, options),
            Self::Xls(editor) => editor.save_temporary(name, options),
            Self::Csv(editor) => editor.save_temporary(name, options),
        }
    }

    /// For the Binding: the name of the current Sheet, for the errors of the
    /// values that it refuses, or the error of an Editor that takes no change.
    #[doc(hidden)]
    pub fn current_sheet_name(&self) -> Result<&str> {
        match self {
            Self::Xlsx(editor) => editor.current_name().map(|(_, name)| name),
            Self::Ods(editor) => editor.current_name(),
            Self::Xls(editor) => editor.current_name(),
            Self::Csv(editor) => editor.current_name(),
        }
    }
}

impl<R> Editor<R> {
    /// The File Format of the Workbook, which saving keeps.
    pub fn format(&self) -> Format {
        match self {
            Self::Xlsx(_) => Format::Xlsx,
            Self::Ods(_) => Format::Ods,
            Self::Xls(_) => Format::Xls,
            Self::Csv(_) => Format::Csv,
        }
    }
}

/// Opens the Workbook at `path` to change it, as [`Editor::open`];
/// [`Editor::save_path`] writes it, also to the same path.
///
/// # Errors
///
/// As [`Editor::open`], and [`ErrorKind::Io`] if the file cannot be opened.
///
/// # Examples
///
/// ```
/// use cellstream::{EditOptions, SaveOptions, edit_path};
///
/// fn copy(from: &str, to: &str) -> cellstream::Result<()> {
///     let editor = edit_path(from, EditOptions::default())?;
///     editor.save_path(to, SaveOptions::default())
/// }
/// # let _ = copy;
/// ```
pub fn edit_path(path: impl AsRef<Path>, options: EditOptions) -> Result<Editor<File>> {
    let path = path.as_ref();
    let mut editor = Editor::open(open_file(path)?, options)?;
    match &mut editor {
        Editor::Xlsx(xlsx) => xlsx.opened_from(path)?,
        Editor::Ods(ods) => ods.opened_from(path)?,
        Editor::Xls(xls) => xls.opened_from(path)?,
        Editor::Csv(csv) => csv.opened_from(path)?,
    }
    Ok(editor)
}
