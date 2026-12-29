//! The Workbook stream of an xls when reading: the Compound File, the name
//! of the stream and the BIFF version (spec §9.2).

use std::io::{BufReader, Read, Seek};

use super::decrypt::{self, Decrypted, Rc4Key};
use super::record::kind;
use super::records::{Records, broken};
use crate::cfb::{CompoundFile, StreamReader};
use crate::memory::MemoryBudget;
use crate::{Error, ErrorKind, Result};

/// The names of the Workbook stream ([MS-XLS] 2.1.7.20), `Book` for BIFF5;
/// the Compound File compares names without case ([MS-CFB] 2.6.4).
pub(crate) const STREAM_NAMES: [&str; 2] = ["Workbook", "Book"];

/// [MS-XLS] 2.4.21 BOF: the BOF records of BIFF2, BIFF3 and BIFF4, and the
/// values of BIFF8.
const OLD_BOFS: [u16; 3] = [0x0009, 0x0209, 0x0409];
pub(super) const BIFF8: u16 = 0x0600;
/// `dt` of the Globals Substream.
pub(super) const GLOBALS: u16 = 0x0005;
/// `dt` of a worksheet or dialog sheet substream.
pub(super) const WORKSHEET: u16 = 0x0010;
/// `dt` of a chart substream, of a Sheet or inside the one it is on.
pub(super) const CHART: u16 = 0x0020;
/// `dt` of a macro sheet substream.
pub(super) const MACRO_SHEET: u16 = 0x0040;
/// The bytes of `vers` and `dt`, the start of a BOF.
pub(super) const BOF_HEAD: usize = 4;

/// The Workbook stream of a Compound File. Its reader owns the Compound
/// File, where the Document Properties are in another stream. The records
/// are read through a buffer (8 KiB, outside the Memory Budget like the
/// buffers of xlsx and ods): a read of the Compound File for each header
/// and each record costs a system call each (#757 24.3).
pub(super) struct WorkbookStream<R> {
    pub(super) records: Records<BufReader<ClearStream<R>>>,
}

/// The bytes of the Workbook stream, decrypted if the Workbook has a
/// password (spec §9.5).
type ClearStream<R> = Decrypted<StreamReader<Box<CompoundFile<R>>>>;

impl<R: Read + Seek> WorkbookStream<R> {
    /// The Compound File that has the stream, to read its other streams.
    pub(super) fn compound_file_mut(&mut self) -> &mut CompoundFile<R> {
        self.records.source_mut().get_mut().source_mut().file_mut()
    }

    /// Decrypts the stream after the current record, a `FilePass`, with
    /// `password` (spec §9.5).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Encrypted`] if the Workbook does not open;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the record does not fit;
    /// [`ErrorKind::Corrupt`] if the stream ends inside the record;
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn decrypt(
        &mut self,
        password: Option<&str>,
        budget: &mut MemoryBudget,
    ) -> Result<()> {
        let len = self.records.left();
        budget.reserve(len)?;
        let mut data = vec![0; len];
        let read = self.records.read(&mut data);
        let cipher = read.and_then(|()| decrypt::cipher(&data, password));
        budget.release(len);
        self.records.source_mut().get_mut().set_cipher(cipher?);
        // The buffer has bytes not decrypted: they are read again.
        self.records
            .seek(self.records.record_start() + 4 + len as u64)
    }

    /// The key of the Document Properties, if they are encrypted.
    pub(super) fn property_key(&mut self) -> Option<Rc4Key> {
        self.records.source_mut().get_mut().property_key()
    }

    /// The layer of the decryption, which knows the password of the Workbook.
    pub(super) fn decrypted(&mut self) -> &ClearStream<R> {
        self.records.source_mut().get_mut()
    }

    /// Whether the Workbook is encrypted, once its Globals are read.
    pub(super) fn is_encrypted(&mut self) -> bool {
        self.records.source_mut().get_mut().is_encrypted()
    }
}

/// The Workbook stream of the Compound File in `source`, after the BOF of
/// its BIFF8 Globals Substream. The DIFAT of the Compound File counts in
/// `budget` as long as the stream lives.
///
/// # Errors
///
/// - [`ErrorKind::UnsupportedFormat`] without a Workbook stream, or for
///   BIFF5 or earlier;
/// - [`ErrorKind::Corrupt`] for a Compound File that cannot be read or a
///   stream that does not start with the BOF of the Globals Substream;
/// - [`ErrorKind::MemoryBudgetExceeded`] if the DIFAT does not fit;
/// - [`ErrorKind::Io`] if reading fails.
pub(super) fn open_workbook_stream<R: Read + Seek>(
    source: R,
    budget: &mut MemoryBudget,
) -> Result<WorkbookStream<R>> {
    let mut compound_file = Box::new(CompoundFile::open(source, budget)?);
    let mut entry = None;
    for name in STREAM_NAMES {
        entry = compound_file.find_stream(name, budget)?;
        if entry.is_some() {
            break;
        }
    }
    let Some(entry) = entry else {
        return Err(Error::new(
            ErrorKind::UnsupportedFormat,
            "the Compound File has no Workbook stream: it is not an xls",
        ));
    };
    let stream = Decrypted::new(StreamReader::new(compound_file, entry));
    let mut records = Records::new(BufReader::new(stream));
    let first = records.next()?;
    if first.is_some_and(|record| OLD_BOFS.contains(&record)) {
        return Err(old_biff());
    }
    match read_bof(&mut records, first)? {
        Some(GLOBALS) => Ok(WorkbookStream { records }),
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
    let mut bof = [0; BOF_HEAD];
    if record != Some(kind::BOF) || records.left() < bof.len() {
        return Err(broken("a substream does not start with a BOF record"));
    }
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
