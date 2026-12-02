//! `CellStream\Reader` (§7): Streaming Read over the Core.

#![expect(
    non_snake_case,
    reason = "ext-php-rs names a PHP parameter after the Rust one, and named arguments use it"
)]

use std::fs::File;

use cellstream::ReadOptions;
use ext_php_rs::exception::PhpException;
use ext_php_rs::flags::ClassFlags;
use ext_php_rs::prelude::*;
use ext_php_rs::zend::ce;

use crate::enums::Format;
use crate::stream::{self, Target};
use crate::values::{Bytes, CsvOptions, DocumentProperties};
use crate::{exception, ini};

/// Adds the classes of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.class::<Reader>()
}

/// A Workbook open for Streaming Read.
#[php_class]
#[php(name = "CellStream\\Reader")]
#[php(flags = ClassFlags::Final)]
pub struct Reader {
    /// `None` after `close()`; a Reader dropped without it closes silently.
    reader: Option<Source>,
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
            reader: Some(reader),
        })
    }

    /// The File Format of the Workbook.
    fn format(&self) -> PhpResult<Format> {
        let reader = self.reader.as_ref().ok_or_else(closed)?;
        Ok(each!(reader, reader => reader.format().into()))
    }

    /// The names of the Sheets, in their order.
    fn sheet_names(&mut self) -> PhpResult<Vec<String>> {
        let reader = self.reader.as_mut().ok_or_else(closed)?;
        let sheets = each!(reader, reader => reader.sheets()
            .map(|sheets| sheets.iter().map(|sheet| sheet.name().to_owned()).collect()));
        sheets.map_err(|e| exception::throw(&e))
    }

    /// The Document Properties of the Workbook.
    fn properties(&mut self) -> PhpResult<DocumentProperties> {
        let reader = self.reader.as_mut().ok_or_else(closed)?;
        let properties =
            each!(reader, reader => reader.properties()).map_err(|e| exception::throw(&e))?;
        DocumentProperties::read(properties)
    }

    /// Closes the file or the stream; a second call does nothing (Q8).
    fn close(&mut self) {
        self.reader = None;
    }
}

/// The `InvalidUsage` of every method but `close()` after `close()` (Q8).
fn closed() -> PhpException {
    exception::usage("the Reader is closed")
}
