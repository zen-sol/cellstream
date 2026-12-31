//! What an xls holds and the Reader does not read (spec §6, §9.2; #835).

use std::io::{Read, Seek};

use super::container::{CHART, MACRO_SHEET, WorkbookStream, read_bof};
use super::link_table::F_BUILTIN;
use super::record::kind;
use super::records::Records;
use crate::le::u16_at;
use crate::memory::MemoryBudget;
use crate::unread::{UnreadContent, UnreadCounts};
use crate::{ErrorKind, Result};

/// The storage of the VBA project ([MS-XLS] 2.1.7.18).
pub(super) const VBA_STORAGE: &str = "_VBA_PROJECT_CUR";

/// The `fHidden` and `fOB` bits of [MS-XLS] 2.4.150 `Lbl`: a name that the
/// user does not see, and one that stands for a VBA macro.
const F_HIDDEN: u16 = 0x0001;
const F_OB: u16 = 0x0004;

/// The bytes of `FtCmo` ([MS-XLS] 2.5.143), the start of an `Obj` (2.4.181).
const COMMON_LEN: usize = 22;
/// `ot` of a picture in `FtCmo`.
const PICTURE: u16 = 0x0008;
/// `ft` of `FtPioGrbit` (2.5.151), the flags of a picture, and its `fCamera`
/// bit: the picture of a range.
const FT_PIO_GRBIT: u16 = 0x0008;
const F_CAMERA: u16 = 0x0080;
/// `ft` of `FtPictFmla` (2.5.150), of an `Obj` with data elsewhere: an
/// `ActiveX` control, an embedded document or the range of a camera picture.
const FT_PICT_FMLA: u16 = 0x0009;

/// Counts what the Workbook of `stream` holds and the Reader does not read,
/// in one pass over the records, then goes back to where the stream was.
///
/// # Errors
///
/// `MemoryBudgetExceeded` if the search of the VBA storage does not fit,
/// `Io` if reading fails; a broken record is in the counts, without what comes
/// after it.
pub(super) fn count<R: Read + Seek>(
    stream: &mut WorkbookStream<R>,
    budget: &mut MemoryBudget,
) -> Result<UnreadCounts> {
    let mut counts = UnreadCounts::default();
    let mark = stream.records.mark();
    let counted = count_records(&mut stream.records, &mut counts);
    let macros = stream.compound_file_mut().has_storage(VBA_STORAGE, budget);
    // Always, since the Reader goes on from there.
    stream.records.restore(&mark)?;
    counts.keep_broken(counted)?;
    if counts.keep_broken(macros)? {
        counts.add(UnreadContent::Macro, 1);
    }
    Ok(counts)
}

fn count_records<R: Read + Seek>(
    records: &mut Records<R>,
    counts: &mut UnreadCounts,
) -> Result<()> {
    records.seek(0)?;
    // The substreams open now, and the `dt` of the outermost: of the
    // Globals or of a Sheet.
    let mut depth = 0_usize;
    let mut sheet = None;
    loop {
        let record = match records.next() {
            Ok(Some(record)) => record,
            Ok(None) => return Ok(()),
            // After the last Sheet many files have zeros, not in whole records.
            Err(error) if error.kind() == ErrorKind::Corrupt && depth == 0 && sheet.is_some() => {
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        // A chart inside a Sheet holds images of its own.
        let on_sheet = depth == 1 && sheet != Some(CHART);
        let content = match record {
            kind::BOF => {
                let dt = read_bof(records, Some(record))?;
                if depth == 0 {
                    sheet = dt;
                }
                depth += 1;
                match dt {
                    Some(CHART) => UnreadContent::Chart,
                    Some(MACRO_SHEET) => UnreadContent::Macro,
                    _ => continue,
                }
            }
            kind::EOF => {
                depth = depth.saturating_sub(1);
                continue;
            }
            kind::LBL => {
                let mut flags = [0; 2];
                records.read(&mut flags)?;
                if u16::from_le_bytes(flags) & (F_HIDDEN | F_OB | F_BUILTIN) != 0 {
                    continue;
                }
                UnreadContent::DefinedName
            }
            kind::OBJ if on_sheet && is_image(records)? => UnreadContent::Image,
            kind::BK_HIM => UnreadContent::Image,
            kind::NOTE => UnreadContent::Comment,
            kind::SX_VIEW => UnreadContent::PivotTable,
            kind::DV => UnreadContent::DataValidation,
            // A CF12 is a rule of its own: a CFEx, not a CF12, extends a CF
            // ([MS-XLS] 2.4.44).
            kind::CF | kind::CF12 => UnreadContent::ConditionalFormat,
            kind::FEATURE11 | kind::FEATURE12 => UnreadContent::Table,
            _ => continue,
        };
        counts.add(content, 1);
    }
}

/// Whether the `Obj` just reached is an image: a picture that is neither a
/// control nor an embedded document.
fn is_image<R: Read>(records: &mut Records<R>) -> Result<bool> {
    let mut common = [0; COMMON_LEN];
    if records.left() < common.len() {
        return Ok(false);
    }
    records.read(&mut common)?;
    if u16_at(&common, 4) != PICTURE {
        return Ok(false);
    }
    // The other structures, each with its type and its size; not every
    // program writes the flags.
    let mut flags = [0; 2];
    while records.left() >= 4 {
        let mut head = [0; 4];
        records.read(&mut head)?;
        let mut size = usize::from(u16_at(&head, 2)).min(records.left());
        match u16_at(&head, 0) {
            FT_PIO_GRBIT if size >= flags.len() => {
                records.read(&mut flags)?;
                size -= flags.len();
            }
            FT_PICT_FMLA => return Ok(u16::from_le_bytes(flags) & F_CAMERA != 0),
            _ => {}
        }
        records.skip_across(size)?;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::xls::records::tests::stream;

    const GLOBALS: &[u8] = &[0x00, 0x06, 0x05, 0x00];
    const SHEET: &[u8] = &[0x00, 0x06, 0x10, 0x00];

    /// An `Obj` of the type `ot`, then `more` structures.
    fn obj(ot: u8, more: &[&[u8]]) -> Vec<u8> {
        let mut data = vec![0x15, 0, 0x12, 0, ot, 0];
        data.resize(COMMON_LEN, 0);
        data.extend(more.concat());
        data.extend([0; 4]);
        data
    }

    /// What `records` have, and whether one is broken.
    fn counts(records: &[(u16, &[u8])]) -> (Vec<(UnreadContent, u64)>, bool) {
        let mut counts = UnreadCounts::default();
        let mut records = Records::new(Cursor::new(stream(records)));
        let counted = count_records(&mut records, &mut counts);
        counts.keep_broken(counted).unwrap();
        counts.into_partial()
    }

    // [MS-XLS] 2.4.181 Obj, 2.5.151 FtPioGrbit: a control and an embedded
    // document are pictures too, but with data elsewhere.
    #[test]
    fn a_control_or_an_embedded_document_is_no_image() {
        let formula: &[u8] = &[9, 0, 2, 0, 0, 0];
        let flags = |flags: u8| [7, 0, 2, 0, 0, 0, 8, 0, 2, 0, flags, 0];
        for (data, image) in [
            (obj(8, &[&flags(0x01)]), true),
            // Without the structures of a picture, as some programs write it.
            (obj(8, &[]), true),
            (obj(8, &[&flags(0x80), formula]), true),
            (obj(8, &[&flags(0x31), formula]), false),
            (obj(8, &[&flags(0x01), formula]), false),
            (obj(2, &[]), false),
            (vec![0x15, 0, 0x12, 0, 8, 0], false),
        ] {
            let records = [(kind::BOF, SHEET), (kind::OBJ, &data), (kind::EOF, &[])];
            let expected = if image {
                vec![(UnreadContent::Image, 1)]
            } else {
                vec![]
            };
            assert_eq!(counts(&records), (expected, false), "{data:?}");
        }
    }

    // Spec §9.2: many files have zeros after the last Sheet, whose number is
    // not of whole records (`rk.xls` of Apache POI has 859); a break inside a
    // Sheet still is one.
    #[test]
    fn what_follows_the_last_sheet_is_not_broken() {
        let whole = [
            (kind::BOF, GLOBALS),
            (kind::EOF, &[]),
            (kind::BOF, SHEET),
            (kind::NOTE, &[]),
            (kind::EOF, &[]),
        ];
        for (records, broken) in [(&whole[..], false), (&whole[..4], true)] {
            let mut bytes = stream(records);
            bytes.extend([0; 859]);
            let mut counts = UnreadCounts::default();
            let mut records = Records::new(Cursor::new(bytes));
            let counted = count_records(&mut records, &mut counts);
            counts.keep_broken(counted).unwrap();
            let expected = vec![(UnreadContent::Comment, 1)];
            assert_eq!(counts.into_partial(), (expected, broken));
        }
    }

    // Spec §6: a broken record makes the count incomplete, with what comes
    // before it.
    #[test]
    fn a_broken_stream_counts_up_to_the_break() {
        let name: &[u8] = &[0, 0];
        let records = [
            (kind::BOF, GLOBALS),
            (kind::LBL, name),
            (kind::LBL, &[]),
            (kind::LBL, name),
        ];
        let expected = vec![(UnreadContent::DefinedName, 1)];
        assert_eq!(counts(&records), (expected, true));
    }
}
