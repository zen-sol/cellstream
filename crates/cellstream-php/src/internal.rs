//! `CellStream\Internal\`: hooks for the tests of `PHPUnit`, only with the cargo
//! feature `test-hooks`, never in a released binary and absent from the stub
//! (§7.3, Q12).

use std::ffi::{CString, c_int};
use std::io::{Read, Seek, SeekFrom, Write};

use ext_php_rs::prelude::*;

use crate::editor::Editor;
use crate::exception::guarded;
use crate::stream::{self, Target};
use crate::values::{Bytes, CsvOptions};
use crate::writer::Writer;

/// Adds the functions of this module.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module
        .function(wrap_function!(panic))
        .function(wrap_function!(memory_budget))
        .function(wrap_function!(temp_dir))
        .function(wrap_function!(csv_read_options))
        .function(wrap_function!(csv_write_options))
        .function(wrap_function!(filesystem_path))
        .function(wrap_function!(row_written))
        .function(wrap_function!(panic_in))
        .function(wrap_function!(panic_in_editor))
        .class::<Stream>()
}

/// A URL opened through the streams of PHP, as `Reader::open` and
/// `Writer::create` open it.
#[php_class]
#[php(name = "CellStream\\Internal\\Stream")]
pub struct Stream(stream::Stream);

#[php_impl]
impl Stream {
    /// Opens `$url` with `$mode` of `fopen()`.
    pub fn __construct(url: Bytes, mode: Bytes) -> PhpResult<Self> {
        let Target::Url(url) = stream::target(url.0, "$url")? else {
            return Err("a filesystem path, not a URL".into());
        };
        let mode = CString::new(mode.0).map_err(|error| error.to_string())?;
        Ok(Self(
            stream::Stream::open(&url, &mode).map_err(|error| error.to_string())?,
        ))
    }

    /// Up to `$length` bytes, fewer at the end of the stream.
    pub fn read(&mut self, length: u64) -> PhpResult<Bytes> {
        let mut bytes = Vec::new();
        (&mut self.0)
            .take(length)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        Ok(Bytes(bytes))
    }

    /// Writes all of `$data`.
    pub fn write(&mut self, data: Bytes) -> PhpResult<()> {
        let Bytes(data) = data;
        Ok(self.0.write_all(&data).map_err(|error| error.to_string())?)
    }

    /// Whether the stream can seek, or goes through spool.
    pub fn seekable(&self) -> bool {
        self.0.seekable()
    }

    /// Moves to `$offset` from `SEEK_SET`, `SEEK_CUR` or `SEEK_END`, and
    /// returns the new position.
    pub fn seek(&mut self, offset: i64, whence: i64) -> PhpResult<u64> {
        let position = match c_int::try_from(whence) {
            Ok(stream::SEEK_SET) => {
                SeekFrom::Start(u64::try_from(offset).map_err(|error| error.to_string())?)
            }
            Ok(stream::SEEK_CUR) => SeekFrom::Current(offset),
            _ => SeekFrom::End(offset),
        };
        Ok(self.0.seek(position).map_err(|error| error.to_string())?)
    }
}

/// The Writer goes on as if `addRow` had written the row numbered `$row`:
/// the row 4,294,967,296 of a csv takes 8.6 GB of empty records.
#[php_function]
#[php(name = "CellStream\\Internal\\row_written")]
pub fn row_written(writer: &mut Writer, row: u64) {
    writer.next_row = row;
}

/// Panics inside a method of `$writer`, for the test that a panic on an open
/// Writer poisons it (§7.3, Q12).
#[php_function]
#[php(name = "CellStream\\Internal\\panic_in")]
#[expect(clippy::panic, reason = "the hook exists to panic")]
pub fn panic_in(writer: &mut Writer) -> PhpResult<()> {
    guarded(writer, |_| {
        panic!("CellStream\\Internal\\panic_in() was called")
    })
}

/// As [`panic_in`], inside a method of `$editor`.
#[php_function]
#[php(name = "CellStream\\Internal\\panic_in_editor")]
#[expect(clippy::panic, reason = "the hook exists to panic")]
pub fn panic_in_editor(editor: &mut Editor) -> PhpResult<()> {
    guarded(editor, |_| {
        panic!("CellStream\\Internal\\panic_in_editor() was called")
    })
}

/// The filesystem path `Reader::open` would open for `$path`, checked
/// against `open_basedir`, or `null` for a URL.
#[php_function]
#[php(name = "CellStream\\Internal\\path")]
pub fn filesystem_path(path: Bytes) -> PhpResult<Option<Bytes>> {
    Ok(match stream::target(path.0, "$path")? {
        Target::Path(path) => {
            let path = stream::allowed_path(path).map_err(|error| error.to_string())?;
            Some(Bytes(path.into_os_string().into_encoded_bytes()))
        }
        Target::Url(_) => None,
    })
}

/// The check `Reader::open` would make of the csv options.
#[php_function]
#[php(name = "CellStream\\Internal\\csv_read_options")]
pub fn csv_read_options(options: &CsvOptions) -> PhpResult<()> {
    options.read_options().map(drop)
}

/// The check `Writer::create` would make of the csv options.
#[php_function]
#[php(name = "CellStream\\Internal\\csv_write_options")]
pub fn csv_write_options(options: &CsvOptions) -> PhpResult<()> {
    options.write_options().map(drop)
}

/// The budget `Reader::open` would take from `cellstream.memory_budget`.
#[php_function]
#[php(name = "CellStream\\Internal\\memory_budget")]
pub fn memory_budget() -> PhpResult<usize> {
    crate::ini::memory_budget(None)
}

/// The directory `Reader::open` would take from `cellstream.temp_dir`.
#[php_function]
#[php(name = "CellStream\\Internal\\temp_dir")]
pub fn temp_dir() -> PhpResult<Bytes> {
    Ok(Bytes(
        crate::ini::temp_dir(None)?
            .into_os_string()
            .into_encoded_bytes(),
    ))
}

/// Panics, for the test that a panic reaches PHP as `\Error`.
#[php_function]
#[php(name = "CellStream\\Internal\\panic")]
#[expect(clippy::panic, reason = "the hook exists to panic")]
pub fn panic() {
    panic!("CellStream\\Internal\\panic() was called");
}
