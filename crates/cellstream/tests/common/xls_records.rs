//! The records of a BIFF8 stream ([MS-XLS] 2.1.4), for the unit tests of
//! `xls/` and for `tests/xls.rs`.

/// The largest data of a record ([MS-XLS] 2.1.4).
const MAX_DATA: usize = 8224;

/// The records of `stream`: offset, type and data. Panics on a record
/// larger than [MS-XLS] allows or cut short by the end of the stream.
pub(crate) fn split_records(stream: &[u8]) -> Vec<(usize, u16, Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < stream.len() {
        let kind = u16::from_le_bytes([stream[at], stream[at + 1]]);
        let len = usize::from(u16::from_le_bytes([stream[at + 2], stream[at + 3]]));
        assert!(len <= MAX_DATA, "record {kind:#06x} of {len} bytes");
        out.push((at, kind, stream[at + 4..at + 4 + len].to_vec()));
        at += 4 + len;
    }
    assert_eq!(at, stream.len(), "the stream ends inside a record");
    out
}
