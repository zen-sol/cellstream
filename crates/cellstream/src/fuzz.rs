//! What the fuzz targets of `fuzz/` reach inside the crate (spec §12): it
//! exists only under `cfg(fuzzing)`, set by cargo-fuzz, and is not part of
//! the public API.

use std::io::{self, Cursor};

use crate::cfb::{CompoundFile, StreamReader};
use crate::memory::MemoryBudget;
use crate::{Error, Result};

/// The streams the Readers look for: the Workbook stream of xls under its
/// two names, the SummaryInformation and the one of an encrypted xlsx.
const STREAMS: [&str; 4] = [
    "Workbook",
    "Book",
    "\u{5}SummaryInformation",
    "EncryptionInfo",
];

/// Opens the Compound File in `data` with a Memory Budget of `budget` bytes
/// and reads to the end each of its streams that the Readers look for.
///
/// # Errors
///
/// Those of the Compound File (spec §9.2).
pub fn compound_file(data: &[u8], budget: usize) -> Result<()> {
    let mut budget = MemoryBudget::new(budget)?;
    let mut file = CompoundFile::open(Cursor::new(data), &mut budget)?;
    for name in STREAMS {
        if let Some(entry) = file.find_stream(name, &mut budget)? {
            io::copy(&mut StreamReader::new(&mut file, entry), &mut io::sink()).map_err(
                |error| {
                    Error::carried_by(&error)
                        .unwrap_or_else(|| Error::io("cannot read a stream", error))
                },
            )?;
        }
    }
    Ok(())
}
