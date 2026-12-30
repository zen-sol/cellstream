//! `CellStream\Editor` (§7, §9.6): Editing of an existing Workbook over the
//! Core.

#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]

use std::ffi::CString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use cellstream::{CellInput, EditOptions, SaveOptions, StyleId, WriteOptions};
use ext_php_rs::error::php_error;
use ext_php_rs::flags::{ClassFlags, ErrorType};
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendHashTable, Zval};

use crate::coerce::Coerced;
use crate::enums::{Format, PageOrientation, SheetVisibility};
use crate::exception::{OrThrow, Poison, Poisonable, Refused, guarded, type_error, value_error};
use crate::reader::SheetKey;
use crate::stream::{self, Stream, Target};
use crate::style::Style;
use crate::values::{Bytes, CsvOptions, DocumentProperties, Object, utf8, with_password};
use crate::writer::{
    LastStyle, a1_range, check_password, column, input_of, row_cells, sheet_options, sheet_widths,
    width,
};
use crate::{exception, ini};

/// Adds the class of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.class::<Editor>()
}

/// A Workbook open for Editing.
#[php_class]
#[php(name = "CellStream\\Editor")]
#[php(flags = ClassFlags::Final)]
pub struct Editor {
    /// `None` after `save()`, also one that failed.
    source: Option<Source>,
    /// The file of `open()`, absolute, `None` for a URL.
    path: Option<PathBuf>,
    /// Whether a change waits for `save()`.
    changed: bool,
    /// The id of the process that opened the Editor, as for the Writer (§7.2).
    process: u32,
    /// The error of a `save()` that failed, or a panic (§7.2, §7.3, §8.2).
    poison: Option<Poison>,
    style: LastStyle,
}

/// The Editor of the Core over a file, or over a stream of PHP that can seek.
enum Source {
    File(cellstream::Editor<File>),
    Stream(cellstream::Editor<Stream>),
}

/// `$body` with `$editor` bound to the Editor of the Core in `$source`.
macro_rules! each {
    ($source:expr, $editor:ident => $body:expr) => {
        match $source {
            Source::File($editor) => $body,
            Source::Stream($editor) => $body,
        }
    };
}

#[php_impl]
impl Editor {
    /// Opens the Workbook at `$path` to change it: a filesystem path for the
    /// Core, any other URL through the streams of PHP (§7.2).
    #[php(optional = format)]
    #[php(sensitive(password))]
    fn open(
        path: Coerced<Bytes>,
        format: Option<Format>,
        memoryBudget: Coerced<Option<i64>>,
        tempDir: Coerced<Option<Bytes>>,
        csv: Option<&CsvOptions>,
        password: Coerced<Option<Bytes>>,
    ) -> PhpResult<Self> {
        let Coerced(Bytes(path)) = path;
        let temp_dir = ini::temp_dir(tempDir.0)?;
        let mut options = EditOptions::default()
            .memory_budget(ini::memory_budget(memoryBudget.0)?)
            .temp_dir(&temp_dir);
        if let Some(format) = format {
            options = options.format(format.into());
        }
        if let Some(csv) = csv {
            options = options.csv(csv.read_options()?);
        }
        options = with_password(options, password.0, "$password", |options, password| {
            options.password(password)
        })?;
        let mut file = None;
        let source = match stream::target(path, "$path")? {
            Target::Path(path) => {
                let path = stream::allowed_path(path).or_throw()?;
                // As the Core fixes it: `save()` goes there after a `chdir()`.
                let path = std::path::absolute(path).or_throw()?;
                let editor = cellstream::edit_path(&path, options).or_throw()?;
                file = Some(path);
                Source::File(editor)
            }
            Target::Url(url) => {
                let stream = Stream::open(&url, c"rb").or_throw()?;
                if stream.seekable() {
                    Source::Stream(cellstream::Editor::open(stream, options).or_throw()?)
                } else {
                    let editor = cellstream::spool(stream, &temp_dir)
                        .and_then(|file| cellstream::Editor::open(file, options))
                        .or_throw()?;
                    Source::File(editor)
                }
            }
        };
        Ok(Self {
            source: Some(source),
            path: file,
            changed: false,
            process: std::process::id(),
            poison: None,
            style: LastStyle::default(),
        })
    }

    /// The names of the Sheets, in their order.
    fn sheet_names(&mut self) -> PhpResult<Vec<String>> {
        let sheets = each!(self.source()?, editor => editor.sheets());
        Ok(sheets.iter().map(|sheet| sheet.name().to_owned()).collect())
    }

    /// Chooses the Sheet of the next changes, as `Reader::sheet()` does, and
    /// returns its index.
    fn select_sheet(&mut self, nameOrIndex: Coerced<SheetKey>) -> PhpResult<usize> {
        guarded(self, |editor| {
            let source = editor.source()?;
            let mut name = String::new();
            let sheet = nameOrIndex.0.selector(&mut name)?;
            each!(source, editor => editor.select_sheet(sheet)).or_throw()
        })
    }

    /// Adds a Sheet after the others with the arguments of
    /// `Writer::addSheet()`, makes it the current one and returns its index.
    #[php(optional = columnWidths)]
    #[php(defaults(
        visibility = SheetVisibility::Visible,
        active = Coerced(false),
        frozenRows = 0,
        frozenColumns = 0
    ))]
    #[expect(clippy::too_many_arguments, reason = "the addSheet() of §7")]
    fn add_sheet(
        &mut self,
        name: Coerced<Bytes>,
        columnWidths: Option<&ZendHashTable>,
        defaultColumnWidth: Coerced<Option<f64>>,
        visibility: SheetVisibility,
        active: Coerced<bool>,
        frozenRows: Coerced<i64>,
        frozenColumns: Coerced<i64>,
        pageOrientation: Option<PageOrientation>,
    ) -> PhpResult<usize> {
        self.change(|editor| {
            let widths = sheet_widths(columnWidths)?;
            let Coerced(Bytes(name)) = name;
            let name = utf8(&name, "the name of a Sheet")?;
            let options = sheet_options(
                &widths,
                defaultColumnWidth.0,
                visibility,
                active.0,
                (frozenRows.0, frozenColumns.0),
                pageOrientation,
            )?;
            each!(editor.source()?, editor => editor.add_sheet(name, options)).or_throw()
        })
    }

    /// Gives a Sheet another name, which changes wherever the Workbook cites
    /// it.
    fn rename_sheet(
        &mut self,
        nameOrIndex: Coerced<SheetKey>,
        newName: Coerced<Bytes>,
    ) -> PhpResult<()> {
        self.change(|editor| {
            let mut name = String::new();
            let sheet = nameOrIndex.0.selector(&mut name)?;
            let Coerced(Bytes(new_name)) = newName;
            let new_name = utf8(&new_name, "the name of a Sheet")?;
            each!(editor.source()?, editor => editor.rename_sheet(sheet, new_name)).or_throw()
        })
    }

    /// Removes a Sheet with all that is in it.
    fn remove_sheet(&mut self, nameOrIndex: Coerced<SheetKey>) -> PhpResult<()> {
        self.change(|editor| {
            let mut name = String::new();
            let sheet = nameOrIndex.0.selector(&mut name)?;
            each!(editor.source()?, editor => editor.remove_sheet(sheet)).or_throw()
        })
    }

    /// Changes the widths of the columns given, by 0-based index; `null` is
    /// the default width of the Sheet.
    fn set_column_widths(&mut self, columnWidths: &ZendHashTable) -> PhpResult<()> {
        self.edit(|editor| {
            let widths = columnWidths.into_iter().map(|(key, value)| {
                let column = column(&key, "$columnWidths")?;
                if value.dereference().is_null() {
                    return Ok((column, None));
                }
                let width = width(value).ok_or_else(|| {
                    type_error(format!(
                        "the value of the key {column} of $columnWidths is not an int, a float \
                         or null"
                    ))
                })?;
                Ok((column, Some(width)))
            });
            let widths = widths.collect::<PhpResult<Vec<_>>>()?;
            each!(editor.source()?, editor => editor.set_column_widths(&widths)).or_throw()
        })
    }

    /// Changes the default column width of the current Sheet.
    fn set_default_column_width(
        &mut self,
        defaultColumnWidth: Coerced<Option<f64>>,
    ) -> PhpResult<()> {
        self.edit(|editor| {
            let width = defaultColumnWidth.0;
            each!(editor.source()?, editor => editor.set_default_column_width(width)).or_throw()
        })
    }

    /// Merges the Cells of `$range`, in A1 notation.
    fn merge_cells(&mut self, range: Coerced<Bytes>) -> PhpResult<()> {
        self.edit(|editor| {
            let Coerced(range) = range;
            let range = a1_range(&range)?;
            each!(editor.source()?, editor => editor.merge_cells(range)).or_throw()
        })
    }

    /// Splits every merge that shares a Cell with `$range`.
    fn unmerge_cells(&mut self, range: Coerced<Bytes>) -> PhpResult<()> {
        self.edit(|editor| {
            let Coerced(range) = range;
            let range = a1_range(&range)?;
            each!(editor.source()?, editor => editor.unmerge_cells(range)).or_throw()
        })
    }

    /// Changes the Document Properties that `$properties` has.
    fn set_properties(&mut self, properties: &DocumentProperties) -> PhpResult<()> {
        self.change(|editor| {
            let properties = properties.write()?;
            each!(editor.source()?, editor => editor.set_properties(properties)).or_throw()
        })
    }

    /// Takes away every Document Property.
    fn clear_properties(&mut self) -> PhpResult<()> {
        self.change(|editor| {
            each!(editor.source()?, editor => editor.clear_properties()).or_throw()
        })
    }

    /// Changes the Cell `$cell`, in A1 notation such as `B5`.
    fn set_cell(&mut self, cell: Coerced<Bytes>, value: &Zval) -> PhpResult<()> {
        self.edit(|editor| {
            let Coerced(text) = cell;
            let range = a1_range(&text)?;
            // `A1:A1` is one Cell, as in `setStyle`.
            if (range.first_row(), range.first_column()) != (range.last_row(), range.last_column())
            {
                return Err(value_error(format!(
                    "$cell must be one Cell, such as B5, not the range \"{range}\""
                )));
            }
            editor.set(range.first_row(), range.first_column(), value)
        })
    }

    /// Changes the Cell at `$row` and `$column`, numbered from 1.
    fn set_cell_at(
        &mut self,
        row: Coerced<i64>,
        column: Coerced<i64>,
        value: &Zval,
    ) -> PhpResult<()> {
        self.edit(|editor| {
            let (row, column) = (index("$row", row.0, 1)?, index("$column", column.0, 1)?);
            editor.set(row, column, value)
        })
    }

    /// Changes the Cell at `$rowIndex` and `$columnIndex`, from 0.
    fn set_cell_at_index(
        &mut self,
        rowIndex: Coerced<i64>,
        columnIndex: Coerced<i64>,
        value: &Zval,
    ) -> PhpResult<()> {
        self.edit(|editor| {
            let row = index("$rowIndex", rowIndex.0, 0)?;
            let column = index("$columnIndex", columnIndex.0, 0)?;
            editor.set(row, column, value)
        })
    }

    /// Changes the Style of the Cells of `$range`, in A1 notation, only in
    /// what `$style` says.
    fn set_style(&mut self, range: Coerced<Bytes>, style: &Style) -> PhpResult<()> {
        self.edit(|editor| {
            let Coerced(range) = range;
            let range = a1_range(&range)?;
            let style = style.write();
            let style = style.map_err(|error| editor.refused(error, None, None))?;
            each!(editor.source()?, editor => editor.set_style(range, &style)).or_throw()
        })
    }

    /// Takes the Style away from the Cells of `$range`, in A1 notation.
    fn clear_style(&mut self, range: Coerced<Bytes>) -> PhpResult<()> {
        self.edit(|editor| {
            let Coerced(range) = range;
            let range = a1_range(&range)?;
            each!(editor.source()?, editor => editor.clear_style(range)).or_throw()
        })
    }

    /// Adds a row at the end of the Sheet, keyed by 0-based column in any
    /// order.
    fn append_row(&mut self, values: &ZendHashTable) -> PhpResult<()> {
        self.edit(|editor| {
            let mut cells = Vec::new();
            row_cells(&mut cells, values, |error, column| {
                editor.refused(error, None, Some(column))
            })?;
            for (column, input, style) in &mut cells {
                editor.give_style(input, *style, None, *column)?;
            }
            let cells = cells.into_iter().map(|(column, input, _)| (column, input));
            each!(editor.source()?, editor => editor.append_row(cells)).or_throw()
        })
    }

    /// Saves the Workbook at `$path`, or over the file it was opened from,
    /// and closes the Editor even if it fails (§9.6).
    #[php(optional = path)]
    #[php(defaults(removePassword = Coerced(false)))]
    #[php(sensitive(password))]
    fn save(
        &mut self,
        path: Coerced<Option<Bytes>>,
        password: Coerced<Option<Bytes>>,
        removePassword: Coerced<bool>,
    ) -> PhpResult<()> {
        guarded(self, |editor| {
            // A closed or poisoned Editor comes before the arguments (§8.5).
            editor.source()?;
            let source = editor.source.take().ok_or("the Editor is open")?;
            editor.style = LastStyle::default();
            let format = each!(&source, editor => editor.format());
            let options = save_options(format, password.0, removePassword.0)?;
            let target = match (path.0, editor.path.take()) {
                (Some(Bytes(path)), _) => stream::target(path, "$path")?,
                (None, Some(path)) => {
                    let path = CString::new(path.into_os_string().into_encoded_bytes());
                    Target::Path(path.map_err(|error| error.to_string())?)
                }
                (None, None) => {
                    return Err(exception::usage(
                        "the Editor was opened from a URL: save() needs a $path",
                    ));
                }
            };
            let failure = match target {
                Target::Path(path) => {
                    let path = stream::allowed_path(path).or_throw()?;
                    each!(source, editor => editor.save_path(path, options))
                        .err()
                        .map(Poison::Core)
                }
                Target::Url(url) => {
                    let name = url.to_string_lossy();
                    each!(source, editor => {
                        match editor.save_temporary(Path::new(&*name), options) {
                            Ok(mut saved) => Stream::open(&url, c"wb")
                                .and_then(|mut stream| {
                                    io::copy(&mut saved, &mut stream)?;
                                    stream.close()
                                })
                                .err()
                                .map(Poison::Io),
                            Err(error) => Some(Poison::Core(error)),
                        }
                    })
                }
            };
            let Some(failure) = failure else {
                return Ok(());
            };
            let exception = failure.throw();
            editor.poison(failure);
            Err(exception)
        })
    }

    /// Discards the changes that were not saved, with `E_WARNING`; silent as
    /// the Writer after a fatal error and in the child of a `fork` (§7.2).
    #[php(name = "__destruct")]
    fn destruct(&mut self) {
        if self.source.take().is_some() && self.changed && self.process == std::process::id() {
            php_error(
                &ErrorType::Warning,
                "the Editor was destroyed without save(): its changes are discarded",
            );
        }
    }
}

impl Poisonable for Editor {
    fn poison(&mut self, poison: Poison) {
        self.source = None;
        self.style = LastStyle::default();
        self.poison = Some(poison);
    }
}

impl Editor {
    /// The Core Editor, or the `InvalidUsage` of an Editor that `save()`
    /// closed or that is poisoned.
    fn source(&mut self) -> PhpResult<&mut Source> {
        if let Some(error) = &self.poison {
            return Err(exception::poisoned(error));
        }
        self.source
            .as_mut()
            .ok_or_else(|| exception::usage("the Editor is closed"))
    }

    /// `change` on an Editor that takes changes: one that does not comes
    /// before the arguments (§8.5).
    fn change<T>(&mut self, change: impl FnOnce(&mut Self) -> PhpResult<T>) -> PhpResult<T> {
        guarded(self, |editor| {
            editor.source()?;
            let done = change(editor)?;
            editor.changed = true;
            Ok(done)
        })
    }

    /// [`Self::change`] of the current Sheet, which must be there.
    fn edit(&mut self, change: impl FnOnce(&mut Self) -> PhpResult<()>) -> PhpResult<()> {
        self.change(|editor| {
            each!(editor.source()?, editor => editor.current_sheet_name().map(drop)).or_throw()?;
            change(editor)
        })
    }

    /// Changes the Cell at the 0-based `row` and `column` to the PHP `value`.
    fn set(&mut self, row: u32, column: u16, value: &Zval) -> PhpResult<()> {
        let (mut input, style) =
            input_of(value).map_err(|error| self.refused(error, Some(row), Some(column)))?;
        self.give_style(&mut input, style, Some(row), column)?;
        each!(self.source()?, editor => editor.set_cell(row, column, input)).or_throw()
    }

    /// Registers `style`, the one of a `Cell` of PHP, for its `input`.
    fn give_style(
        &mut self,
        input: &mut CellInput<'_>,
        style: Option<&Object<Style>>,
        row: Option<u32>,
        column: u16,
    ) -> PhpResult<()> {
        if let Some(style) = style {
            let id = self.style_id(style);
            input.style = Some(id.map_err(|error| self.refused(error, row, Some(column)))?);
        }
        Ok(())
    }

    /// The `StyleId` of `style`, as that of the Writer.
    fn style_id(&mut self, style: &Object<Style>) -> Result<StyleId, Refused> {
        if let Some(id) = self.style.id(style) {
            return Ok(id);
        }
        let core = style.get()?.write()?;
        let id = each!(self.source()?, editor => editor.add_style(&core)).or_throw()?;
        self.style.keep(style, id);
        Ok(id)
    }

    /// The exception of a value refused for the current Sheet, with what is
    /// known of its 0-based row and column (§8.3).
    fn refused(&self, error: Refused, row: Option<u32>, column: Option<u16>) -> PhpException {
        let name = self.source.as_ref().and_then(|source| {
            // `edit` has checked that there is one.
            each!(source, editor => editor.current_sheet_name()).ok()
        });
        error.at(name.unwrap_or_default(), row, column)
    }
}

/// The options of the Core for the arguments of `save` and a Workbook of
/// `format`.
///
/// # Errors
///
/// `\ValueError` for a password with `$removePassword`, and those of
/// [`check_password`].
fn save_options(
    format: cellstream::Format,
    password: Option<Bytes>,
    remove_password: bool,
) -> PhpResult<SaveOptions> {
    if remove_password && password.is_some() {
        return Err(value_error(
            "$password and $removePassword exclude each other",
        ));
    }
    let mut write = WriteOptions::default();
    let options = SaveOptions::default().remove_password(remove_password);
    let options = with_password(options, password, "$password", |options, password| {
        write = std::mem::take(&mut write).password(password);
        options.password(password)
    })?;
    check_password(&write, format)?;
    Ok(options)
}

/// The 0-based index of `number`, the argument `name` counted from `first`.
///
/// # Errors
///
/// `\ValueError` for a number below `first`, `LimitExceeded` for one past the
/// last row or column of the API.
fn index<T: TryFrom<i64>>(name: &str, number: i64, first: i64) -> PhpResult<T> {
    if number < first {
        return Err(value_error(format!("{name}: {number} is below {first}")));
    }
    T::try_from(number - first).map_err(|_| {
        exception::limit_exceeded(&format!("{name}: {number} is past the last of the API"))
    })
}
