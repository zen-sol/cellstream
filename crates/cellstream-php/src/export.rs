//! `CellStream\Export` (§7) over the module `export` of the Core.

#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]
#![expect(
    clippy::too_many_arguments,
    reason = "each option is a named argument of §7"
)]

use std::path::PathBuf;

use cellstream::export::{self, ExportOptions};
use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;

use crate::coerce::Coerced;
use crate::convert::{ConversionReport, file};
use crate::enums::{Database, Format};
use crate::exception::OrThrow;
use crate::reader::{self, SheetKey};
use crate::values::{Bytes, CsvOptions, utf8, with_password};
use crate::{ini, writer};

/// Adds the class of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.class::<Export>()
}

/// The exports of a Workbook to a format that is no File Format, a method for
/// each (§6).
#[php_class]
#[php(name = "CellStream\\Export")]
#[php(flags = ClassFlags::Final)]
pub struct Export;

#[php_impl]
impl Export {
    /// Exports one worksheet, or all of them, to JSON.
    #[php(optional = sheet)]
    #[php(defaults(
        strict = false,
        valuesOnly = false,
        rawDates = false,
        removePassword = false
    ))]
    #[php(sensitive(fromPassword))]
    fn json(
        from: Coerced<Bytes>,
        to: Coerced<Bytes>,
        headerRow: Coerced<Option<i64>>,
        sheet: Coerced<Option<SheetKey>>,
        strict: Coerced<bool>,
        valuesOnly: Coerced<bool>,
        fromFormat: Option<Format>,
        memoryBudget: Coerced<Option<i64>>,
        tempDir: Coerced<Option<Bytes>>,
        rawDates: Coerced<bool>,
        fromCsv: Option<&CsvOptions>,
        fromPassword: Coerced<Option<Bytes>>,
        removePassword: Coerced<bool>,
    ) -> PhpResult<ConversionReport> {
        let arguments = arguments(
            from,
            to,
            headerRow,
            strict,
            valuesOnly,
            fromFormat,
            memoryBudget,
            tempDir,
            rawDates,
            fromCsv,
            fromPassword,
            removePassword,
        )?;
        let mut name = String::new();
        let sheet = sheet.0.map(|key| key.selector(&mut name)).transpose()?;
        arguments.run(|from, to, header, options| export::json(from, to, sheet, header, options))
    }

    /// Exports one worksheet to JSON Lines.
    #[php(optional = strict)]
    #[php(defaults(
        strict = false,
        valuesOnly = false,
        rawDates = false,
        removePassword = false
    ))]
    #[php(sensitive(fromPassword))]
    fn json_lines(
        from: Coerced<Bytes>,
        to: Coerced<Bytes>,
        headerRow: Coerced<Option<i64>>,
        sheet: Coerced<SheetKey>,
        strict: Coerced<bool>,
        valuesOnly: Coerced<bool>,
        fromFormat: Option<Format>,
        memoryBudget: Coerced<Option<i64>>,
        tempDir: Coerced<Option<Bytes>>,
        rawDates: Coerced<bool>,
        fromCsv: Option<&CsvOptions>,
        fromPassword: Coerced<Option<Bytes>>,
        removePassword: Coerced<bool>,
    ) -> PhpResult<ConversionReport> {
        let arguments = arguments(
            from,
            to,
            headerRow,
            strict,
            valuesOnly,
            fromFormat,
            memoryBudget,
            tempDir,
            rawDates,
            fromCsv,
            fromPassword,
            removePassword,
        )?;
        let mut name = String::new();
        let sheet = sheet.0.selector(&mut name)?;
        arguments
            .run(|from, to, header, options| export::json_lines(from, to, sheet, header, options))
    }

    /// Exports one worksheet to TSV.
    #[php(optional = strict)]
    #[php(defaults(
        strict = false,
        valuesOnly = false,
        rawDates = false,
        removePassword = false,
        escapeFormulas = false
    ))]
    #[php(sensitive(fromPassword))]
    fn tsv(
        from: Coerced<Bytes>,
        to: Coerced<Bytes>,
        headerRow: Coerced<Option<i64>>,
        sheet: Coerced<SheetKey>,
        strict: Coerced<bool>,
        valuesOnly: Coerced<bool>,
        fromFormat: Option<Format>,
        memoryBudget: Coerced<Option<i64>>,
        tempDir: Coerced<Option<Bytes>>,
        rawDates: Coerced<bool>,
        fromCsv: Option<&CsvOptions>,
        fromPassword: Coerced<Option<Bytes>>,
        removePassword: Coerced<bool>,
        escapeFormulas: Coerced<bool>,
    ) -> PhpResult<ConversionReport> {
        let arguments = arguments(
            from,
            to,
            headerRow,
            strict,
            valuesOnly,
            fromFormat,
            memoryBudget,
            tempDir,
            rawDates,
            fromCsv,
            fromPassword,
            removePassword,
        )?;
        let mut name = String::new();
        let sheet = sheet.0.selector(&mut name)?;
        arguments.run(|from, to, header, options| {
            let options = options.escape_formulas(escapeFormulas.0);
            export::tsv(from, to, sheet, header, options)
        })
    }

    /// Exports one worksheet, or all of them, to tables of Markdown.
    #[php(optional = sheet)]
    #[php(defaults(
        strict = false,
        valuesOnly = false,
        rawDates = false,
        removePassword = false
    ))]
    #[php(sensitive(fromPassword))]
    fn markdown(
        from: Coerced<Bytes>,
        to: Coerced<Bytes>,
        headerRow: Coerced<Option<i64>>,
        sheet: Coerced<Option<SheetKey>>,
        strict: Coerced<bool>,
        valuesOnly: Coerced<bool>,
        fromFormat: Option<Format>,
        memoryBudget: Coerced<Option<i64>>,
        tempDir: Coerced<Option<Bytes>>,
        rawDates: Coerced<bool>,
        fromCsv: Option<&CsvOptions>,
        fromPassword: Coerced<Option<Bytes>>,
        removePassword: Coerced<bool>,
    ) -> PhpResult<ConversionReport> {
        let arguments = arguments(
            from,
            to,
            headerRow,
            strict,
            valuesOnly,
            fromFormat,
            memoryBudget,
            tempDir,
            rawDates,
            fromCsv,
            fromPassword,
            removePassword,
        )?;
        let mut name = String::new();
        let sheet = sheet.0.map(|key| key.selector(&mut name)).transpose()?;
        arguments
            .run(|from, to, header, options| export::markdown(from, to, sheet, header, options))
    }

    /// Exports one worksheet to XML.
    #[php(optional = strict)]
    #[php(defaults(
        strict = false,
        valuesOnly = false,
        rawDates = false,
        removePassword = false
    ))]
    #[php(sensitive(fromPassword))]
    fn xml(
        from: Coerced<Bytes>,
        to: Coerced<Bytes>,
        headerRow: Coerced<Option<i64>>,
        sheet: Coerced<SheetKey>,
        strict: Coerced<bool>,
        valuesOnly: Coerced<bool>,
        fromFormat: Option<Format>,
        memoryBudget: Coerced<Option<i64>>,
        tempDir: Coerced<Option<Bytes>>,
        rawDates: Coerced<bool>,
        fromCsv: Option<&CsvOptions>,
        fromPassword: Coerced<Option<Bytes>>,
        removePassword: Coerced<bool>,
    ) -> PhpResult<ConversionReport> {
        let arguments = arguments(
            from,
            to,
            headerRow,
            strict,
            valuesOnly,
            fromFormat,
            memoryBudget,
            tempDir,
            rawDates,
            fromCsv,
            fromPassword,
            removePassword,
        )?;
        let mut name = String::new();
        let sheet = sheet.0.selector(&mut name)?;
        arguments.run(|from, to, header, options| export::xml(from, to, sheet, header, options))
    }

    /// Exports one worksheet to the `INSERT`s of a table.
    #[php(optional = strict)]
    #[php(defaults(
        strict = false,
        valuesOnly = false,
        rawDates = false,
        removePassword = false
    ))]
    #[php(sensitive(fromPassword))]
    fn sql(
        from: Coerced<Bytes>,
        to: Coerced<Bytes>,
        headerRow: Coerced<Option<i64>>,
        sheet: Coerced<SheetKey>,
        database: Database,
        table: Coerced<Bytes>,
        strict: Coerced<bool>,
        valuesOnly: Coerced<bool>,
        fromFormat: Option<Format>,
        memoryBudget: Coerced<Option<i64>>,
        tempDir: Coerced<Option<Bytes>>,
        rawDates: Coerced<bool>,
        fromCsv: Option<&CsvOptions>,
        fromPassword: Coerced<Option<Bytes>>,
        removePassword: Coerced<bool>,
    ) -> PhpResult<ConversionReport> {
        let arguments = arguments(
            from,
            to,
            headerRow,
            strict,
            valuesOnly,
            fromFormat,
            memoryBudget,
            tempDir,
            rawDates,
            fromCsv,
            fromPassword,
            removePassword,
        )?;
        let Coerced(Bytes(table)) = table;
        let table = utf8(&table, "$table")?;
        let mut name = String::new();
        let sheet = sheet.0.selector(&mut name)?;
        let database = database.into();
        arguments.run(|from, to, header, options| {
            export::sql(from, to, sheet, header, database, table, options)
        })
    }
}

/// The arguments that every export has, for the Core: the two files, the
/// 0-based header and the options.
struct Arguments {
    from: PathBuf,
    to: PathBuf,
    header: Option<u32>,
    options: ExportOptions,
}

impl Arguments {
    /// The body of every method of [`Export`] once its Sheet is chosen:
    /// `export` with the arguments, and its report.
    fn run(
        self,
        export: impl FnOnce(
            PathBuf,
            PathBuf,
            Option<u32>,
            ExportOptions,
        ) -> cellstream::Result<cellstream::ConversionReport>,
    ) -> PhpResult<ConversionReport> {
        let report = export(self.from, self.to, self.header, self.options).or_throw()?;
        ConversionReport::read(&report)
    }
}

fn arguments(
    from: Coerced<Bytes>,
    to: Coerced<Bytes>,
    headerRow: Coerced<Option<i64>>,
    strict: Coerced<bool>,
    valuesOnly: Coerced<bool>,
    fromFormat: Option<Format>,
    memoryBudget: Coerced<Option<i64>>,
    tempDir: Coerced<Option<Bytes>>,
    rawDates: Coerced<bool>,
    fromCsv: Option<&CsvOptions>,
    fromPassword: Coerced<Option<Bytes>>,
    removePassword: Coerced<bool>,
) -> PhpResult<Arguments> {
    let header = headerRow
        .0
        .map(|row| writer::row_index("headerRow", row))
        .transpose()?;
    let memory_budget = ini::memory_budget(memoryBudget.0)?;
    let temp_dir = ini::temp_dir(tempDir.0)?;
    let mut read = reader::read_options(fromFormat, memory_budget, &temp_dir, rawDates.0, fromCsv)?;
    read = with_password(read, fromPassword.0, "$fromPassword", |read, password| {
        read.password(password)
    })?;
    let from = file(from.0, "$from")?;
    let to = file(to.0, "$to")?;
    let options = ExportOptions::default()
        .read(read)
        .strict(strict.0)
        .values_only(valuesOnly.0)
        .remove_password(removePassword.0);
    Ok(Arguments {
        from,
        to,
        header,
        options,
    })
}
