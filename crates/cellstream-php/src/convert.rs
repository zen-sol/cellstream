//! `CellStream\convert` (§7) over `convert_path` of the Core, and its report.

#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]
#![expect(
    clippy::unused_self,
    reason = "ext-php-rs calls a setter on the object, and these only throw"
)]

use std::path::PathBuf;

use cellstream::{ConvertOptions, convert_path};
use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;
use ext_php_rs::types::Zval;

use crate::coerce::Coerced;
use crate::enums::{Format, LossReason, StyleFidelity};
use crate::exception::{self, OrThrow, value_error};
use crate::reader::{self, SheetKey};
use crate::stream::{self, Target};
use crate::values::{Array, Bytes, CsvOptions, DocumentProperties, Readonly, with_password};
use crate::{ini, writer};

/// Adds the function and the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module
        .function(wrap_function!(convert))
        .class::<ConversionReport>()
        .class::<Losses>()
}

/// Converts the Workbook at `$from` to a new file at `$to` (§6, §7.2).
#[php_function]
#[php(name = "CellStream\\convert")]
#[php(optional = fromFormat)]
#[php(defaults(
    strict = false,
    valuesOnly = false,
    rawDates = false,
    styleFidelity = StyleFidelity::Approximate,
    compression = 5,
    removePassword = false,
))]
#[php(sensitive(fromPassword, toPassword))]
#[expect(clippy::too_many_arguments, reason = "the convert() of §7")]
pub fn convert(
    from: Coerced<Bytes>,
    to: Coerced<Bytes>,
    fromFormat: Option<Format>,
    toFormat: Option<Format>,
    strict: Coerced<bool>,
    valuesOnly: Coerced<bool>,
    csvSheet: Coerced<Option<SheetKey>>,
    memoryBudget: Coerced<Option<i64>>,
    tempDir: Coerced<Option<Bytes>>,
    rawDates: Coerced<bool>,
    styleFidelity: StyleFidelity,
    properties: Option<&DocumentProperties>,
    fromCsv: Option<&CsvOptions>,
    toCsv: Option<&CsvOptions>,
    compression: Coerced<i64>,
    normalFont: Coerced<Option<Bytes>>,
    normalFontSize: Coerced<Option<f64>>,
    fromPassword: Coerced<Option<Bytes>>,
    toPassword: Coerced<Option<Bytes>>,
    removePassword: Coerced<bool>,
) -> PhpResult<ConversionReport> {
    if removePassword.0 && toPassword.0.is_some() {
        return Err(value_error(
            "$toPassword and $removePassword exclude each other",
        ));
    }
    let memory_budget = ini::memory_budget(memoryBudget.0)?;
    let temp_dir = ini::temp_dir(tempDir.0)?;
    let mut read = reader::read_options(fromFormat, memory_budget, &temp_dir, rawDates.0, fromCsv)?;
    read = with_password(read, fromPassword.0, "$fromPassword", |read, password| {
        read.password(password)
    })?;
    let mut write = writer::write_options(
        memory_budget,
        &temp_dir,
        styleFidelity,
        properties,
        toCsv,
        compression.0,
    )?;
    write = with_password(write, toPassword.0, "$toPassword", |write, password| {
        write.password(password)
    })?;
    let from = file(from.0, "$from")?;
    let to = file(to.0, "$to")?;
    let format = match toFormat {
        Some(format) => format.into(),
        None => writer::format_of(&to, "$to", "$toFormat")?,
    };
    writer::check_password(&write, format)?;
    let write = writer::with_normal_font(write, format, normalFont.0, normalFontSize.0)?;
    let mut options = ConvertOptions::default()
        .read(read)
        .write(write.format(format))
        .strict(strict.0)
        .values_only(valuesOnly.0)
        .remove_password(removePassword.0);
    let mut name = String::new();
    // Ignored for the other File Formats, as in the Core.
    if let Some(sheet) = csvSheet.0
        && format == cellstream::Format::Csv
    {
        options = options.csv_sheet(sheet.selector(&mut name)?);
    }
    let report = convert_path(&from, &to, options).or_throw()?;
    ConversionReport::read(&report)
}

/// The file `path`, the argument `name` of `convert` or of an export: the Core
/// reads the source twice and renames the target, which a URL cannot do.
///
/// # Errors
///
/// `\ValueError` for a URL, `IoFailure` for a file outside `open_basedir`.
pub fn file(path: Bytes, name: &str) -> PhpResult<PathBuf> {
    match stream::target(path.0, name)? {
        Target::Path(path) => stream::allowed_path(path).or_throw(),
        Target::Url(url) => Err(value_error(format!(
            "{name} must be a file, not the URL {}",
            url.to_string_lossy()
        ))),
    }
}

/// What a conversion or an export lost.
#[php_class]
#[php(name = "CellStream\\ConversionReport")]
#[php(flags = ClassFlags::Final)]
pub struct ConversionReport {
    empty: bool,
    losses: Array,
    unread: Array,
    unread_incomplete: bool,
}

impl ConversionReport {
    /// The report of the Core as a PHP object.
    ///
    /// # Errors
    ///
    /// When PHP cannot create an object of it.
    pub fn read(report: &cellstream::ConversionReport) -> PhpResult<Self> {
        let losses = report
            .losses()
            .iter()
            .map(Losses::read)
            .collect::<PhpResult<Vec<_>>>()?;
        Ok(Self {
            empty: report.is_empty(),
            losses: Array::list(losses)?,
            unread: Array::list(reader::unread_pairs(report.unread_contents())?)?,
            unread_incomplete: report.unread_contents_incomplete(),
        })
    }
}

#[php_impl]
impl ConversionReport {
    /// Whether nothing was lost, unread contents included.
    fn is_empty(&self) -> bool {
        self.empty
    }

    /// The losses by reason, in the order they were first found.
    #[php(getter)]
    fn get_losses(&self) -> Readonly<Array> {
        self.losses.clone().into()
    }

    #[php(setter)]
    fn set_losses(&mut self, _: Readonly<Array>) {
        exception::readonly::<Self>("losses");
    }

    /// Pairs of a kind and how many, as `Reader::unreadContents()`.
    #[php(getter)]
    fn get_unread_contents(&self) -> Readonly<Array> {
        self.unread.clone().into()
    }

    #[php(setter)]
    fn set_unread_contents(&mut self, _: Readonly<Array>) {
        exception::readonly::<Self>("unreadContents");
    }

    /// Whether there may be more than `$unreadContents`.
    #[php(getter)]
    fn get_unread_contents_incomplete(&self) -> Readonly<bool> {
        self.unread_incomplete.into()
    }

    #[php(setter)]
    fn set_unread_contents_incomplete(&mut self, _: Readonly<bool>) {
        exception::readonly::<Self>("unreadContentsIncomplete");
    }
}

/// The losses of one reason.
#[php_class]
#[php(name = "CellStream\\Losses")]
#[php(flags = ClassFlags::Final)]
pub struct Losses {
    reason: LossReason,
    count: i64,
    first: Array,
}

impl Losses {
    fn read(losses: &cellstream::Losses) -> PhpResult<Self> {
        let first = losses
            .first()
            .iter()
            .map(exception::exception)
            .collect::<PhpResult<Vec<Zval>>>()?;
        Ok(Self {
            reason: losses.reason().into(),
            count: exception::int(losses.count()),
            first: Array::list(first)?,
        })
    }
}

#[php_impl]
impl Losses {
    /// What was lost.
    #[php(getter)]
    fn get_reason(&self) -> Readonly<LossReason> {
        self.reason.into()
    }

    #[php(setter)]
    fn set_reason(&mut self, _: Readonly<LossReason>) {
        exception::readonly::<Self>("reason");
    }

    /// How many times.
    #[php(getter)]
    fn get_count(&self) -> Readonly<i64> {
        self.count.into()
    }

    #[php(setter)]
    fn set_count(&mut self, _: Readonly<i64>) {
        exception::readonly::<Self>("count");
    }

    /// The first 10 as the exceptions that `$strict` throws.
    #[php(getter)]
    fn get_first(&self) -> Readonly<Array> {
        self.first.clone().into()
    }

    #[php(setter)]
    fn set_first(&mut self, _: Readonly<Array>) {
        exception::readonly::<Self>("first");
    }
}
