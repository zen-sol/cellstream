//! What the fuzz targets of `fuzz/` reach inside the crate (spec §12): it
//! exists only under `cfg(fuzzing)`, set by cargo-fuzz, and is not part of
//! the public API.

use std::io::{self, Cursor, Read, Seek};

use crate::cfb::{CompoundFile, StreamReader};
use crate::formula::{MAX_FORMULA_UNITS, emit, from_ods, from_xlsx, parse};
use crate::memory::MemoryBudget;
use crate::row::Shift;
use crate::xls::container::STREAM_NAMES;
use crate::{Error, Format, ReadOptions, Reader, Result};

/// The streams the Readers look for besides the Workbook stream of xls
/// ([`STREAM_NAMES`]): the two of the Document Properties, the one that has
/// them encrypted and the two of an encrypted xlsx.
const OTHER_STREAMS: [&str; 5] = [
    "\u{5}SummaryInformation",
    "\u{5}DocumentSummaryInformation",
    "encryption",
    crate::xlsx::INFO_STREAM,
    crate::xlsx::PACKAGE_STREAM,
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
    for name in STREAM_NAMES.into_iter().chain(OTHER_STREAMS) {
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

/// Reads `data` as each of the three descriptions of an encryption (spec
/// §9.5), with a Memory Budget of `budget` bytes: the `FilePass` record of an
/// xls, the `EncryptionInfo` stream of an xlsx and the manifest of an ods. A
/// password is tried on one that asks for few rounds, never with Argon2id,
/// whose memory is outside the budget.
///
/// # Errors
///
/// Only for a `budget` below the minimum (spec §10.1).
pub fn encryption(data: &[u8], budget: usize) -> Result<()> {
    crate::xls::fuzz_file_pass(data);
    crate::xlsx::fuzz_info(data, &mut MemoryBudget::new(budget)?);
    crate::ods::fuzz_manifest(data, &mut MemoryBudget::new(budget)?);
    Ok(())
}

/// Opens the Workbook in `source` with the Reader of `format`, not the one
/// recognised from the content, so that a mutated input always reaches the
/// Reader of its seeds (#523, 8.18, decision of the user).
///
/// # Errors
///
/// Those of [`Reader::open`], or of [`Reader::open_csv`] for csv.
pub fn open<R: Read + Seek>(source: R, format: Format, options: ReadOptions) -> Result<Reader<R>> {
    Ok(match format {
        Format::Xlsx => Reader::Xlsx(crate::xlsx::Reader::open(source, options)?),
        Format::Xls => Reader::Xls(crate::xls::Reader::open(source, options)?),
        Format::Ods => Reader::Ods(crate::ods::Reader::open(source, options)?),
        Format::Csv => Reader::open_csv(source, options)?,
    })
}

/// Parses `text` as a Formula in Canonical Formula Syntax, translates it as
/// the text of an xlsx `<f>` and of an ods `table:formula`, and compiles it
/// for xls with a Memory Budget of `budget` bytes.
///
/// # Errors
///
/// Only for a `budget` below the minimum (spec §10.1).
///
/// # Panics
///
/// If a Formula that parses does not parse back to itself from its
/// canonical text or from its xlsx text read back by [`from_xlsx`]:
/// `parse(emit(ast)) == ast` (spec §12). A text emitted past the 8,192
/// UTF-16 units, which no Writer writes, does not have to (#807).
pub fn formula(text: &str, budget: usize) -> Result<()> {
    if let Ok(formula) = parse(text) {
        let canonical = emit::canonical(&formula);
        // Without its `=`.
        if !too_long(&canonical[1..]) {
            assert_eq!(
                parse(&canonical).ok().as_ref(),
                Some(&formula),
                "{text:?} -> {canonical:?}"
            );
        }
        // Read as a Reader reads `<f>` (spec §5.2), prefixes taken off.
        let xlsx = emit::xlsx(&formula);
        if !too_long(&xlsx) {
            let read = from_xlsx(&xlsx, Shift::default());
            assert_eq!(
                read.as_deref().and_then(|read| parse(read).ok()).as_ref(),
                Some(&formula),
                "{text:?} -> {xlsx:?} -> {read:?}"
            );
        }
    }
    // A shift moves the references too, the path of a shared Formula.
    let _ = from_xlsx(
        text,
        Shift {
            rows: 1,
            columns: 1,
        },
    );
    let _ = from_ods(text);
    crate::xls::fuzz_compile(text, &mut MemoryBudget::new(budget)?);
    Ok(())
}

fn too_long(body: &str) -> bool {
    body.encode_utf16().count() > MAX_FORMULA_UNITS
}

/// Decodes `data`, an [MS-XLS] 2.5.198.4 `CellParsedFormula` (`cce`, then
/// `rgce` and its `RgbExtra`), as the Formula of a Cell and as a shared
/// Formula read for another Cell; a `cce` past the end takes all the rest.
pub fn rgce(data: &[u8]) {
    let Some((cce, rest)) = data.split_first_chunk::<2>() else {
        return;
    };
    let cce = usize::from(u16::from_le_bytes(*cce)).min(rest.len());
    let (rgce, rgb_extra) = rest.split_at(cce);
    crate::xls::fuzz_decompile(rgce, rgb_extra);
}
