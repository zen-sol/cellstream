//! `CellStream\Reader` (§7): Streaming Read over the Core.

#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek};

use cellstream::{ReadOptions, SheetInfo, SheetSelector, StyleId};
use ext_php_rs::convert::{FromZvalMut, IntoZval};
use ext_php_rs::exception::PhpException;
use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendClassObject, Zval};
use ext_php_rs::zend::ce;

use crate::enums::Format;
use crate::sheet::{self, Sheet};
use crate::stream::{self, Target};
use crate::style::Style;
use crate::values::{Bytes, Cell, CsvOptions, DocumentProperties, Object};
use crate::{exception, ini};

/// Adds the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.class::<Reader>().class::<Sheets>()
}

/// A Workbook open for Streaming Read.
#[php_class]
#[php(name = "CellStream\\Reader")]
#[php(flags = ClassFlags::Final)]
pub struct Reader {
    /// `None` after `close()`; a Reader dropped without it closes silently.
    source: Option<Source>,
    /// How many times a Sheet was chosen: a Sheet keeps the count of its own
    /// choice, and reads only while it is still the last (§7.2).
    opened: u64,
    /// The Styles given so far, until `close()` (Q9).
    styles: HashMap<StyleId, Option<Object<Style>>>,
}

/// The Reader of the Core over a file, or over a stream of PHP that can seek.
enum Source {
    File(cellstream::Reader<File>),
    Stream(cellstream::Reader<stream::Stream>),
}

/// `$body` with `$reader` bound to the Reader of the Core in `$source`.
macro_rules! each {
    ($source:expr, $reader:ident => $body:expr) => {
        match $source {
            Source::File($reader) => $body,
            Source::Stream($reader) => $body,
        }
    };
}

#[php_impl]
impl Reader {
    /// Opens the Workbook at `$path`: a filesystem path for the Core, any
    /// other URL through the streams of PHP (§7.2).
    #[php(optional = format)]
    #[php(defaults(rawDates = false))]
    fn open(
        path: Bytes,
        format: Option<Format>,
        memoryBudget: Option<i64>,
        tempDir: Option<Bytes>,
        rawDates: bool,
        csv: Option<&CsvOptions>,
    ) -> PhpResult<Self> {
        let memory_budget = match memoryBudget {
            Some(bytes) => usize::try_from(bytes)
                .ok()
                .filter(|&bytes| bytes >= ini::MIN_BUDGET)
                .ok_or_else(|| {
                    PhpException::new(
                        format!(
                            "$memoryBudget must be at least {} bytes, {bytes} given",
                            ini::MIN_BUDGET
                        ),
                        0,
                        ce::value_error(),
                    )
                })?,
            None => ini::memory_budget()?,
        };
        let temp_dir = match tempDir {
            Some(dir) => stream::os_path(dir.0).map_err(|e| exception::io(&e))?,
            None => ini::temp_dir()?.into(),
        };
        let mut options = ReadOptions::default()
            .memory_budget(memory_budget)
            .temp_dir(&temp_dir)
            .raw_dates(rawDates);
        if let Some(format) = format {
            options = options.format(format.into());
        }
        if let Some(csv) = csv {
            options = options.csv(csv.read_options()?);
        }
        let reader = match stream::target(path.0)? {
            Target::Path(path) => {
                let path = stream::allowed_path(path).map_err(|e| exception::io(&e))?;
                Source::File(
                    cellstream::open_path(path, options).map_err(|e| exception::throw(&e))?,
                )
            }
            Target::Url(url) => {
                let stream = stream::Stream::open(&url, c"rb").map_err(|e| exception::io(&e))?;
                if stream.seekable() {
                    Source::Stream(
                        cellstream::Reader::open(stream, options)
                            .map_err(|e| exception::throw(&e))?,
                    )
                } else {
                    // A pipe, such as php://stdin (§7.2).
                    let file = cellstream::spool(stream, &temp_dir)
                        .and_then(|file| cellstream::Reader::open(file, options))
                        .map_err(|e| exception::throw(&e))?;
                    Source::File(file)
                }
            }
        };
        Ok(Self {
            source: Some(reader),
            opened: 0,
            styles: HashMap::new(),
        })
    }

    /// The File Format of the Workbook.
    fn format(&self) -> PhpResult<Format> {
        let reader = self.source.as_ref().ok_or_else(closed)?;
        Ok(each!(reader, reader => reader.format().into()))
    }

    /// The names of the Sheets, in their order.
    fn sheet_names(&mut self) -> PhpResult<Vec<String>> {
        let reader = self.source.as_mut().ok_or_else(closed)?;
        let sheets = each!(reader, reader => reader.sheets()
            .map(|sheets| sheets.iter().map(|sheet| sheet.name().to_owned()).collect()));
        sheets.map_err(|e| exception::throw(&e))
    }

    /// Chooses the Sheet `$nameOrIndex`: the exact name wins, then the first
    /// name equal regardless of case (§6). The Sheet chosen before can no
    /// longer be read (§7.2).
    fn sheet(self_: &mut ZendClassObject<Self>, nameOrIndex: SheetKey) -> PhpResult<Sheet> {
        let name;
        let selector = match nameOrIndex {
            SheetKey::Index(index) => {
                SheetSelector::Index(usize::try_from(index).map_err(|_| {
                    exception::usage(&format!("the Workbook has no Sheet at index {index}"))
                })?)
            }
            SheetKey::Name(bytes) => {
                // A name that is not UTF-8 matches no Sheet, as the Core says.
                name = String::from_utf8_lossy(&bytes.0).into_owned();
                SheetSelector::Name(&name)
            }
        };
        choose(self_, selector)
    }

    /// Chooses the first Sheet, as `sheet(0)`.
    fn first_sheet(self_: &mut ZendClassObject<Self>) -> PhpResult<Sheet> {
        choose(self_, SheetSelector::Index(0))
    }

    /// The Sheets in their order, keyed by index, each chosen when the
    /// iteration reaches it (§7.2).
    fn sheets(self_: &mut ZendClassObject<Self>) -> PhpResult<Sheets> {
        self_.source.as_ref().ok_or_else(closed)?;
        Ok(Sheets {
            reader: self_.into_zval(false)?,
            next: 0,
            current: None,
            moved: false,
        })
    }

    /// The Document Properties of the Workbook.
    fn properties(&mut self) -> PhpResult<DocumentProperties> {
        let reader = self.source.as_mut().ok_or_else(closed)?;
        let properties =
            each!(reader, reader => reader.properties()).map_err(|e| exception::throw(&e))?;
        DocumentProperties::read(properties)
    }

    /// Closes the file or the stream; a second call does nothing (Q8).
    fn close(&mut self) {
        self.source = None;
        self.styles = HashMap::new();
    }
}

impl Reader {
    /// Whether the Sheet of the choice `opening` can still be read.
    pub fn check(&self, opening: u64) -> PhpResult<()> {
        self.source.as_ref().ok_or_else(closed)?;
        if self.opened == opening {
            Ok(())
        } else {
            Err(exception::usage("another Sheet was chosen after this one"))
        }
    }

    /// The next row of the chosen Sheet as the PHP list `row` makes, with its
    /// 0-based index; `None` after the last. An empty list is left out with
    /// `skip_empty`.
    pub fn next_row(
        &mut self,
        skip_empty: bool,
        row_of: sheet::RowOf,
    ) -> PhpResult<Option<(u32, Zval)>> {
        let reader = self.source.as_mut().ok_or_else(closed)?;
        let mut ids = Vec::new();
        each!(reader, reader => loop {
            let Some(row) = reader.next_row().map_err(|e| exception::throw(&e))? else {
                break Ok(None);
            };
            ids.clear();
            let mut values = row_of(&row, &mut ids)?;
            let index = row.index();
            if !(skip_empty && values.is_empty()) {
                for &(position, id) in &ids {
                    let Some(style) = style_of(&mut self.styles, reader, id)? else {
                        continue;
                    };
                    let cell = values
                        .get_mut(position)
                        .and_then(<&mut ZendClassObject<Cell>>::from_zval_mut)
                        .ok_or("a Cell of the row is gone")?;
                    cell.set_style(style);
                }
                break Ok(Some((index, values.into_zval(false)?)));
            }
        })
    }

    /// The widths of the chosen Sheet in characters from column A, `None`
    /// for the default, up to the last explicit one (§7).
    pub fn column_widths(&mut self) -> PhpResult<Vec<Option<f64>>> {
        let reader = self.source.as_mut().ok_or_else(closed)?;
        let widths =
            each!(reader, reader => reader.column_widths()).map_err(|e| exception::throw(&e))?;
        let mut list = Vec::new();
        for (column, width) in widths.iter() {
            list.resize(usize::from(column), None);
            list.push(Some(width));
        }
        Ok(list)
    }

    /// The merged ranges of the chosen Sheet in A1 notation, after its last
    /// row (§7).
    pub fn merged_ranges(&mut self) -> PhpResult<Vec<String>> {
        let reader = self.source.as_mut().ok_or_else(closed)?;
        each!(reader, reader => reader.merged_ranges().map(|ranges| ranges.iter().map(ToString::to_string).collect()))
            .map_err(|e| exception::throw(&e))
    }

    /// The number of Sheets.
    fn sheet_count(&mut self) -> PhpResult<usize> {
        let reader = self.source.as_mut().ok_or_else(closed)?;
        each!(reader, reader => reader.sheets().map(<[_]>::len)).map_err(|e| exception::throw(&e))
    }
}

/// The `\Iterator` of `sheets()`, which behaves as a generator (Q2): it
/// chooses each Sheet when it gets there, and cannot go back.
#[php_class]
#[php(name = "CellStream\\Sheets")]
#[php(flags = ClassFlags::Final)]
#[php(implements(ce = ce::iterator, stub = "\\Iterator"))]
pub struct Sheets {
    /// The `CellStream\Reader`, which this keeps alive.
    reader: Zval,
    /// The index of the Sheet to choose next.
    next: usize,
    /// The Sheet chosen last with its index; `None` before the start and at
    /// the end.
    current: Option<(i64, Zval)>,
    /// Whether `next()` went past the first Sheet.
    moved: bool,
}

impl Sheets {
    /// Chooses the first Sheet, once.
    fn start(&mut self) -> PhpResult<()> {
        if self.next == 0 {
            self.advance()
        } else {
            Ok(())
        }
    }

    /// Chooses the next Sheet, or ends.
    fn advance(&mut self) -> PhpResult<()> {
        let reader = <&mut ZendClassObject<Reader>>::from_zval_mut(&mut self.reader)
            .ok_or("the Reader of the iteration is gone")?;
        self.current = None;
        if self.next < reader.sheet_count()? {
            let sheet = choose(reader, SheetSelector::Index(self.next))?;
            let index = i64::try_from(self.next).unwrap_or(i64::MAX);
            self.current = Some((index, sheet.into_zval(false)?));
        }
        self.next += 1;
        Ok(())
    }
}

#[php_impl]
impl Sheets {
    fn current(&mut self) -> PhpResult<Option<Zval>> {
        self.start()?;
        Ok(self
            .current
            .as_ref()
            .map(|(_, sheet)| sheet.shallow_clone()))
    }

    fn key(&mut self) -> PhpResult<Option<i64>> {
        self.start()?;
        Ok(self.current.as_ref().map(|&(index, _)| index))
    }

    fn next(&mut self) -> PhpResult<()> {
        self.start()?;
        self.moved = true;
        self.advance()
    }

    fn rewind(&mut self) -> PhpResult<()> {
        if self.moved {
            return Err(exception::usage("the iteration cannot go back"));
        }
        self.start()
    }

    fn valid(&mut self) -> PhpResult<bool> {
        self.start()?;
        Ok(self.current.is_some())
    }
}

/// The `string|int $nameOrIndex` of `sheet()`, which ext-php-rs declares
/// `mixed`: another type is a `\TypeError`.
#[derive(ZvalConvert)]
enum SheetKey {
    Index(i64),
    Name(Bytes),
}

/// Chooses the Sheet of `selector` on the Reader `object`.
fn choose(object: &mut ZendClassObject<Reader>, selector: SheetSelector<'_>) -> PhpResult<Sheet> {
    let reader = object.source.as_mut().ok_or_else(closed)?;
    let (index, info) =
        each!(reader, reader => select(reader, selector)).map_err(|e| exception::throw(&e))?;
    object.opened += 1;
    let opening = object.opened;
    Ok(Sheet::new(&info, index, object.into_zval(false)?, opening))
}

/// Chooses the Sheet of `selector` on `reader`: its index and itself.
fn select<R: Read + Seek>(
    reader: &mut cellstream::Reader<R>,
    selector: SheetSelector<'_>,
) -> cellstream::Result<(usize, SheetInfo)> {
    let index = reader.select_sheet(selector)?;
    let sheets = reader.sheets()?;
    // `select_sheet` gives the index of one of `sheets`.
    Ok((index, sheets[index].clone()))
}

/// The Style `id` of `reader` from `cache`, made once: the same object for
/// the same id (Q9); `None` for the default.
fn style_of<R: Read + Seek>(
    cache: &mut HashMap<StyleId, Option<Object<Style>>>,
    reader: &cellstream::Reader<R>,
    id: StyleId,
) -> PhpResult<Option<Object<Style>>> {
    if let Some(style) = cache.get(&id) {
        return Ok(style.clone());
    }
    let style = Style::read(reader.style(id))?;
    cache.insert(id, style.clone());
    Ok(style)
}

/// The `InvalidUsage` of every method but `close()` after `close()` (Q8).
fn closed() -> PhpException {
    exception::usage("the Reader is closed")
}
