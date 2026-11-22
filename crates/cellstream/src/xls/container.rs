//! The Workbook stream of an xls when reading: the Compound File, the name
//! of the stream and the BIFF version (spec §9.2).

use std::io::{Read, Seek};

use super::records::{Records, broken};
use crate::{Error, ErrorKind, Result};

/// The names of the Workbook stream ([MS-XLS] 2.1.7.20), `Book` for BIFF5;
/// the Compound File compares names without case ([MS-CFB] 2.6.4).
const STREAM_NAMES: [&str; 2] = ["/Workbook", "/Book"];

/// [MS-XLS] 2.4.21 BOF: the record and the values of BIFF8.
pub(super) const BOF: u16 = 0x0809;
/// The BOF records of BIFF2, BIFF3 and BIFF4.
const OLD_BOFS: [u16; 3] = [0x0009, 0x0209, 0x0409];
const BIFF8: u16 = 0x0600;
/// `dt` of the Globals Substream.
const GLOBALS: u16 = 0x0005;
/// `dt` of a worksheet or dialog sheet substream.
pub(super) const WORKSHEET: u16 = 0x0010;

/// The Workbook stream of a Compound File.
pub(super) struct WorkbookStream<R> {
    /// The Compound File: the Workbook stream reads through it, and the
    /// Document Properties are in another of its streams.
    pub(super) compound_file: ::cfb::CompoundFile<R>,
    pub(super) records: Records<::cfb::Stream<R>>,
}

/// The Workbook stream of the Compound File in `source`, after the BOF of
/// its BIFF8 Globals Substream.
///
/// # Errors
///
/// - [`ErrorKind::UnsupportedFormat`] without a Workbook stream, or for
///   BIFF5 or earlier;
/// - [`ErrorKind::Corrupt`] for a Compound File that cannot be read or a
///   stream that does not start with the BOF of the Globals Substream;
/// - [`ErrorKind::Io`] if reading fails.
pub(super) fn open_workbook_stream<R: Read + Seek>(source: R) -> Result<WorkbookStream<R>> {
    let mut compound_file = ::cfb::CompoundFile::open(source).map_err(|error| {
        if error.kind() == std::io::ErrorKind::InvalidData {
            broken(&format!("the Compound File cannot be read: {error}"))
        } else {
            Error::io("cannot read the Compound File of the input", error)
        }
    })?;
    let Some(name) = STREAM_NAMES
        .into_iter()
        .find(|name| compound_file.is_stream(name))
    else {
        return Err(Error::new(
            ErrorKind::UnsupportedFormat,
            "the Compound File has no Workbook stream: it is not an xls",
        ));
    };
    let stream = compound_file
        .open_stream(name)
        .map_err(|error| Error::io("cannot open the Workbook stream", error))?;
    let mut records = Records::new(stream);
    let first = records.next()?;
    if first.is_some_and(|record| OLD_BOFS.contains(&record)) {
        return Err(old_biff());
    }
    match read_bof(&mut records, first)? {
        Some(GLOBALS) => Ok(WorkbookStream {
            compound_file,
            records,
        }),
        Some(_) => Err(broken("the first substream is not the Globals Substream")),
        None => Err(old_biff()),
    }
}

/// The `dt` of the BOF record `record` just reached, `None` for a version
/// other than BIFF8.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] if the record is not a BOF;
/// [`ErrorKind::Io`] if reading fails.
pub(super) fn read_bof<R: Read>(
    records: &mut Records<R>,
    record: Option<u16>,
) -> Result<Option<u16>> {
    if record != Some(BOF) || records.left() < 4 {
        return Err(broken("a substream does not start with a BOF record"));
    }
    let mut bof = [0; 4];
    records.read(&mut bof)?;
    Ok((u16::from_le_bytes([bof[0], bof[1]]) == BIFF8)
        .then(|| u16::from_le_bytes([bof[2], bof[3]])))
}

/// The error for BIFF5 or earlier (spec §9.2).
fn old_biff() -> Error {
    Error::new(
        ErrorKind::UnsupportedFormat,
        "the xls is BIFF5 or earlier: only BIFF8 (Excel 97 and later) is read",
    )
}
