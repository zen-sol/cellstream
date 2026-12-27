//! `CellStream\Reader` (§7): Streaming Read over the Core.

#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use cellstream::{ReadOptions, SheetInfo, SheetSelector, StyleId};
use ext_php_rs::convert::{FromZvalMut, IntoZval};
use ext_php_rs::exception::PhpException;
use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendClassObject, Zval};
use ext_php_rs::zend::ce;

use crate::coerce::{Coerced, Scalar};
use crate::enums::{Format, PageOrientation, UnreadContent};
use crate::exception::OrThrow;
use crate::sheet::{self, Generation, Generator, Sheet};
use crate::stream::{self, Target};
use crate::style::Style;
use crate::values::{Bytes, Cell, CsvOptions, DocumentProperties, Object, with_password};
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
    #[php(sensitive(password))]
    fn open(
        path: Coerced<Bytes>,
        format: Option<Format>,
        memoryBudget: Coerced<Option<i64>>,
        tempDir: Coerced<Option<Bytes>>,
        rawDates: Coerced<bool>,
        csv: Option<&CsvOptions>,
        password: Coerced<Option<Bytes>>,
    ) -> PhpResult<Self> {
        let Coerced(Bytes(path)) = path;
        let memory_budget = ini::memory_budget(memoryBudget.0)?;
        let temp_dir = ini::temp_dir(tempDir.0)?;
        let mut options = read_options(format, memory_budget, &temp_dir, rawDates.0, csv)?;
        options = with_password(options, password.0, "$password", |options, password| {
            options.password(password)
        })?;
        let reader = match stream::target(path, "$path")? {
            Target::Path(path) => {
                let path = stream::allowed_path(path).or_throw()?;
                Source::File(cellstream::open_path(path, options).or_throw()?)
            }
            Target::Url(url) => {
                let stream = stream::Stream::open(&url, c"rb").or_throw()?;
                if stream.seekable() {
                    Source::Stream(cellstream::Reader::open(stream, options).or_throw()?)
                } else {
                    // A pipe, such as php://stdin (§7.2).
                    let file = cellstream::spool(stream, &temp_dir)
                        .and_then(|file| cellstream::Reader::open(file, options))
                        .or_throw()?;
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
    fn format(&mut self) -> PhpResult<Format> {
        let reader = self.source()?;
        Ok(each!(reader, reader => reader.format().into()))
    }

    /// The names of the Sheets, in their order.
    fn sheet_names(&mut self) -> PhpResult<Vec<String>> {
        let reader = self.source()?;
        let sheets = each!(reader, reader => reader.sheets()
            .map(|sheets| sheets.iter().map(|sheet| sheet.name().to_owned()).collect()));
        sheets.or_throw()
    }

    /// Chooses the Sheet `$nameOrIndex`: the exact name wins, then the first
    /// name equal regardless of case (§6). The Sheet chosen before can no
    /// longer be read (§7.2).
    fn sheet(
        self_: &mut ZendClassObject<Self>,
        nameOrIndex: Coerced<SheetKey>,
    ) -> PhpResult<Sheet> {
        choose(self_, nameOrIndex.0.selector(&mut String::new())?)
    }

    /// Chooses the first Sheet, as `sheet(0)`.
    fn first_sheet(self_: &mut ZendClassObject<Self>) -> PhpResult<Sheet> {
        choose(self_, SheetSelector::Index(0))
    }

    /// Chooses the Sheet that was open when the Workbook was saved (§6).
    fn active_sheet(self_: &mut ZendClassObject<Self>) -> PhpResult<Sheet> {
        let active = each!(self_.source()?, reader => reader.active_sheet()).or_throw()?;
        choose(self_, SheetSelector::Index(active))
    }

    /// The Sheets in their order, keyed by index, each chosen when the
    /// iteration reaches it (§7.2).
    fn sheets(self_: &mut ZendClassObject<Self>) -> PhpResult<Sheets> {
        self_.source()?;
        Ok(Sheets {
            reader: self_.into_zval(false)?,
            next: 0,
            generation: Generation::default(),
        })
    }

    /// The Document Properties of the Workbook.
    fn properties(&mut self) -> PhpResult<DocumentProperties> {
        let reader = self.source()?;
        let properties = each!(reader, reader => reader.properties()).or_throw()?;
        DocumentProperties::read(properties)
    }

    /// What the Workbook holds and cellstream does not read: pairs of a kind
    /// and how many (§6).
    fn unread_contents(&mut self) -> PhpResult<Vec<Vec<Zval>>> {
        let reader = self.source()?;
        unread_pairs(&each!(reader, reader => reader.unread_contents()).or_throw()?)
    }

    /// Closes the file or the stream; a second call does nothing (Q8).
    fn close(&mut self) {
        self.source = None;
        self.styles = HashMap::new();
    }
}

impl Reader {
    /// The Reader of the Core, or the `InvalidUsage` of a closed Reader.
    fn source(&mut self) -> PhpResult<&mut Source> {
        self.source.as_mut().ok_or_else(closed)
    }

    /// Whether the Sheet of the choice `opening` can still be read.
    pub fn check(&mut self, opening: u64) -> PhpResult<()> {
        self.source()?;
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
        // Not `source()`, which would borrow the Styles too.
        let Self { source, styles, .. } = self;
        let reader = source.as_mut().ok_or_else(closed)?;
        each!(reader, reader => loop {
            let Some(row) = reader.next_row().or_throw()? else {
                break Ok(None);
            };
            let (mut values, ids) = row_of(&row)?;
            let index = row.index();
            if !(skip_empty && values.is_empty()) {
                for &(position, id) in &ids {
                    let Some(style) = style_of(styles, reader, id)? else {
                        continue;
                    };
                    let cell = values
                        .get_mut(position)
                        .and_then(<&mut ZendClassObject<Cell>>::from_zval_mut)
                        .ok_or("a Cell of the row is gone")?;
                    cell.set_read_style(style);
                }
                break Ok(Some((index, values.into_zval(false)?)));
            }
        })
    }

    /// The widths of the chosen Sheet in characters from column A, `None`
    /// for the default, up to the last explicit one (§7).
    pub fn column_widths(&mut self) -> PhpResult<Vec<Option<f64>>> {
        let reader = self.source()?;
        let widths = each!(reader, reader => reader.column_widths()).or_throw()?;
        let mut list = Vec::new();
        for (column, width) in widths.iter() {
            list.resize(usize::from(column), None);
            list.push(Some(width));
        }
        Ok(list)
    }

    /// The width in characters of the columns of the chosen Sheet without an
    /// explicit one, `None` for the 8.43 of Excel (§7).
    pub fn default_column_width(&mut self) -> PhpResult<Option<f64>> {
        let reader = self.source()?;
        let widths = each!(reader, reader => reader.column_widths()).or_throw()?;
        Ok(widths.default_width())
    }

    /// The merged ranges of the chosen Sheet in A1 notation, after its last
    /// row (§7).
    pub fn merged_ranges(&mut self) -> PhpResult<Vec<String>> {
        let reader = self.source()?;
        each!(reader, reader => reader.merged_ranges().map(|ranges| ranges.iter().map(ToString::to_string).collect()))
            .or_throw()
    }

    /// The frozen rows and columns of the chosen Sheet, after its last row
    /// (§7).
    pub fn frozen_panes(&mut self) -> PhpResult<(u32, u16)> {
        let reader = self.source()?;
        each!(reader, reader => reader.frozen_panes()).or_throw()
    }

    /// The page orientation of the chosen Sheet, after its last row, `None`
    /// if the file does not say it (§7).
    pub fn page_orientation(&mut self) -> PhpResult<Option<PageOrientation>> {
        let reader = self.source()?;
        let orientation = each!(reader, reader => reader.page_orientation()).or_throw()?;
        Ok(orientation.map(Into::into))
    }

    /// The number of Sheets.
    fn sheet_count(&mut self) -> PhpResult<usize> {
        let reader = self.source()?;
        each!(reader, reader => reader.sheets().map(<[_]>::len)).or_throw()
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
    generation: Generation,
}

impl Generator for Sheets {
    fn generation(&mut self) -> &mut Generation {
        &mut self.generation
    }

    /// Chooses the next Sheet, keyed by its index.
    fn generate(&mut self) -> PhpResult<Option<(i64, Zval)>> {
        let reader = <&mut ZendClassObject<Reader>>::from_zval_mut(&mut self.reader)
            .ok_or("the Reader of the iteration is gone")?;
        if self.next >= reader.sheet_count()? {
            return Ok(None);
        }
        let sheet = choose(reader, SheetSelector::Index(self.next))?;
        let index = exception::int(self.next);
        self.next += 1;
        Ok(Some((index, sheet.into_zval(false)?)))
    }
}

#[php_impl]
impl Sheets {
    fn current(&mut self) -> PhpResult<Option<Zval>> {
        Generator::current(self)
    }

    fn key(&mut self) -> PhpResult<Option<i64>> {
        Generator::key(self)
    }

    fn next(&mut self) -> PhpResult<()> {
        Generator::next(self)
    }

    fn rewind(&mut self) -> PhpResult<()> {
        Generator::rewind(self)
    }

    fn valid(&mut self) -> PhpResult<bool> {
        Generator::valid(self)
    }
}

/// The `string|int $nameOrIndex` of `sheet()`, which ext-php-rs declares
/// `mixed`: another type converts as for an internal function of PHP, or is
/// a `\TypeError`.
#[derive(ZvalConvert)]
pub enum SheetKey {
    Index(i64),
    Name(Bytes),
}

impl SheetKey {
    /// The Sheet for the Core, whose name `name` holds.
    ///
    /// # Errors
    ///
    /// `InvalidUsage` for a negative index.
    pub fn selector(self, name: &mut String) -> PhpResult<SheetSelector<'_>> {
        match self {
            Self::Index(index) => usize::try_from(index)
                .map(SheetSelector::Index)
                .map_err(|_| {
                    exception::usage(&format!("the Workbook has no Sheet at index {index}"))
                }),
            Self::Name(bytes) => {
                // A name that is not UTF-8 matches no Sheet, as the Core says.
                *name = String::from_utf8_lossy(&bytes.0).into_owned();
                Ok(SheetSelector::Name(name))
            }
        }
    }
}

impl Scalar for SheetKey {
    const MASK: u32 = <i64 as Scalar>::MASK | <Bytes as Scalar>::MASK;
}

/// The options of the Core for the arguments of `open`, which `convert` takes
/// too.
///
/// # Errors
///
/// `\ValueError` for an invalid option of `csv`.
pub fn read_options(
    format: Option<Format>,
    memory_budget: usize,
    temp_dir: &Path,
    raw_dates: bool,
    csv: Option<&CsvOptions>,
) -> PhpResult<ReadOptions> {
    let mut options = ReadOptions::default()
        .memory_budget(memory_budget)
        .temp_dir(temp_dir)
        .raw_dates(raw_dates);
    if let Some(format) = format {
        options = options.format(format.into());
    }
    if let Some(csv) = csv {
        options = options.csv(csv.read_options()?);
    }
    Ok(options)
}

/// The unread contents of the Core as pairs of a kind and how many (§7).
///
/// # Errors
///
/// When PHP cannot create the case of a kind.
pub fn unread_pairs(contents: &[(cellstream::UnreadContent, u64)]) -> PhpResult<Vec<Vec<Zval>>> {
    contents
        .iter()
        .map(|&(kind, count)| {
            Ok(vec![
                UnreadContent::from(kind).into_zval(false)?,
                exception::int(count).into_zval(false)?,
            ])
        })
        .collect()
}

/// Chooses the Sheet of `selector` on the Reader `object`.
fn choose(object: &mut ZendClassObject<Reader>, selector: SheetSelector<'_>) -> PhpResult<Sheet> {
    let (index, info) = each!(object.source()?, reader => select(reader, selector))?;
    object.opened += 1;
    let opening = object.opened;
    Ok(Sheet::new(&info, index, object.into_zval(false)?, opening))
}

/// Chooses the Sheet of `selector` on `reader`: its index and itself.
fn select<R: Read + Seek>(
    reader: &mut cellstream::Reader<R>,
    selector: SheetSelector<'_>,
) -> PhpResult<(usize, SheetInfo)> {
    let index = reader.select_sheet(selector).or_throw()?;
    let sheets = reader.sheets().or_throw()?;
    let info = sheets.get(index).ok_or("the chosen Sheet is not listed")?;
    Ok((index, info.clone()))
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
    let style = Style::read(reader.style(id).or_throw()?)?;
    cache.insert(id, style.clone());
    Ok(style)
}

/// The `InvalidUsage` of every method but `close()` after `close()` (Q8).
fn closed() -> PhpException {
    exception::usage("the Reader is closed")
}
