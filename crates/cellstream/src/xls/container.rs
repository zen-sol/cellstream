//! The Workbook stream of an xls when reading: the Compound File, the name
//! of the stream, the BIFF version and encryption (spec §9.2).

use std::io::{Read, Seek};

use super::record::kind;
use super::records::Records;
use crate::{Error, ErrorKind, Result};

/// The names of the Workbook stream ([MS-XLS] 2.1.7.20), `Book` for BIFF5;
/// the Compound File compares names without case ([MS-CFB] 2.6.4).
const STREAM_NAMES: [&str; 2] = ["/Workbook", "/Book"];

/// [MS-XLS] 2.4.21 BOF: the record and the values of BIFF8.
const BOF: u16 = 0x0809;
/// The BOF records of BIFF2, BIFF3 and BIFF4.
const OLD_BOFS: [u16; 3] = [0x0009, 0x0209, 0x0409];
const BIFF8: u16 = 0x0600;
/// `dt` of the Globals Substream.
const GLOBALS: u16 = 0x0005;
/// [MS-XLS] 2.4.117 `FilePass`.
const FILE_PASS: u16 = 0x002F;

/// Checks the Workbook stream of the Compound File in `source`: a BIFF8
/// Globals Substream, read to its EOF, without `FilePass`.
///
/// # Errors
///
/// - [`ErrorKind::UnsupportedFormat`] without a Workbook stream, or for
///   BIFF5 or earlier;
/// - [`ErrorKind::Encrypted`] with a `FilePass` in the Globals Substream;
/// - [`ErrorKind::Corrupt`] for a Compound File that cannot be read, a
///   stream that does not start with the BOF of the Globals Substream or
///   ends before its EOF;
/// - [`ErrorKind::Io`] if reading fails.
pub(crate) fn check_workbook_stream<R: Read + Seek>(source: R) -> Result<()> {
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
    if first != Some(BOF) || records.left() < 4 {
        return Err(broken("the stream does not start with a BOF record"));
    }
    let mut bof = [0; 4];
    records.read(&mut bof)?;
    if u16::from_le_bytes([bof[0], bof[1]]) != BIFF8 {
        return Err(old_biff());
    }
    if u16::from_le_bytes([bof[2], bof[3]]) != GLOBALS {
        return Err(broken("the first substream is not the Globals Substream"));
    }
    // Spec §9.2 (user decision, 4.25): `FilePass` anywhere in the Globals
    // Substream; the headers of the records stay in clear.
    loop {
        match records.next()? {
            Some(kind::EOF) => return Ok(()),
            Some(FILE_PASS) => {
                return Err(Error::new(
                    ErrorKind::Encrypted,
                    "the xls is encrypted: reading it needs the password",
                ));
            }
            Some(_) => {}
            None => return Err(broken("the Globals Substream has no EOF")),
        }
    }
}

/// The error for BIFF5 or earlier (spec §9.2).
fn old_biff() -> Error {
    Error::new(
        ErrorKind::UnsupportedFormat,
        "the xls is BIFF5 or earlier: only BIFF8 (Excel 97 and later) is read",
    )
}

/// An [`ErrorKind::Corrupt`] error of the xls.
fn broken(why: &str) -> Error {
    Error::new(ErrorKind::Corrupt, format!("the xls is broken: {why}"))
}
