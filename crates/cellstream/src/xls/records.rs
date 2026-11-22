//! The records of a BIFF8 stream when reading ([MS-XLS] 2.1.4 Record,
//! 2.4.58 Continue), one fragment at a time, without buffering.

use std::io::{self, Read, Seek, SeekFrom};

use super::record::kind;
use crate::{Error, ErrorKind, Result};

/// The reader of the records of a stream. The data of the current record
/// is read in fragments: the record itself, then each Continue record
/// after it.
pub(crate) struct Records<R> {
    source: R,
    /// The header (type, size) of the record after the current fragment,
    /// once read.
    ahead: Option<(u16, u16)>,
    /// Bytes not read yet in the current fragment.
    left: usize,
    /// The stream has no more records.
    at_end: bool,
    /// The stream position of the next byte of `source`.
    position: u64,
    /// The stream position of the current record.
    start: u64,
}

/// Where a [`Records`] is, to come back to it.
pub(crate) struct Mark {
    position: u64,
    start: u64,
    ahead: Option<(u16, u16)>,
    left: usize,
    at_end: bool,
}

impl<R: Read> Records<R> {
    /// A reader of the records in `source`, before the first.
    pub(crate) fn new(source: R) -> Self {
        Self {
            source,
            ahead: None,
            left: 0,
            at_end: false,
            position: 0,
            start: 0,
        }
    }

    /// The stream position of the current record, for `lbPlyPos` and the
    /// Shared Strings Table.
    pub(crate) fn record_start(&self) -> u64 {
        self.start
    }

    /// Where the reader is.
    pub(crate) fn mark(&self) -> Mark {
        Mark {
            position: self.position,
            start: self.start,
            ahead: self.ahead,
            left: self.left,
            at_end: self.at_end,
        }
    }

    /// Moves to the next record, past what is left of the current one and
    /// of its Continue records; its type, or `None` at the end of the
    /// stream.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the stream ends inside a record,
    /// [`ErrorKind::Io`] if reading fails.
    pub(crate) fn next(&mut self) -> Result<Option<u16>> {
        loop {
            self.skip_fragment()?;
            let Some((record, size)) = self.header()? else {
                return Ok(None);
            };
            self.ahead = None;
            self.left = usize::from(size);
            self.start = self.position - 4;
            if record != kind::CONTINUE {
                return Ok(Some(record));
            }
        }
    }

    /// Bytes not read yet in the current fragment.
    pub(crate) fn left(&self) -> usize {
        self.left
    }

    /// Fills `buffer` from the current fragment.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the fragment has fewer bytes left or the
    /// stream ends, [`ErrorKind::Io`] if reading fails.
    pub(crate) fn read(&mut self, buffer: &mut [u8]) -> Result<()> {
        if buffer.len() > self.left {
            return Err(broken(&format!(
                "a record has {} bytes left, not {}",
                self.left,
                buffer.len()
            )));
        }
        self.source.read_exact(buffer).map_err(cut)?;
        self.left -= buffer.len();
        self.position += buffer.len() as u64;
        Ok(())
    }

    /// Moves into the Continue record after the current fragment, past
    /// what is left of it; `false`, at the end of the fragment, if the next
    /// record is not a Continue.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the stream ends inside a record,
    /// [`ErrorKind::Io`] if reading fails.
    pub(crate) fn next_fragment(&mut self) -> Result<bool> {
        self.skip_fragment()?;
        match self.header()? {
            Some((kind::CONTINUE, size)) => {
                self.ahead = None;
                self.left = usize::from(size);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Fills `buffer` from the current fragment and the Continue records
    /// after it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the data ends first,
    /// [`ErrorKind::Io`] if reading fails.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the Formula and String records use it from sub-part 4.32"
        )
    )]
    pub(crate) fn read_across(&mut self, buffer: &mut [u8]) -> Result<()> {
        if self.fill_across(buffer)? {
            Ok(())
        } else {
            Err(broken("the data of a record ends too soon"))
        }
    }

    /// Fills `buffer` from the current fragment and the Continue records
    /// after it; `false` if the data of the record ends first, which leaves
    /// `buffer` partly filled.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the stream ends inside a record,
    /// [`ErrorKind::Io`] if reading fails.
    pub(crate) fn fill_across(&mut self, buffer: &mut [u8]) -> Result<bool> {
        let mut done = 0;
        while done < buffer.len() {
            if self.left == 0 && !self.next_fragment()? {
                return Ok(false);
            }
            let take = self.left.min(buffer.len() - done);
            self.read(&mut buffer[done..done + take])?;
            done += take;
        }
        Ok(true)
    }

    /// Skips `count` bytes of the current fragment and the Continue records
    /// after it.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] if the data ends first,
    /// [`ErrorKind::Io`] if reading fails.
    pub(crate) fn skip_across(&mut self, count: usize) -> Result<()> {
        let mut left = count;
        while left > 0 {
            if self.left == 0 && !self.next_fragment()? {
                return Err(broken("the data of a record ends too soon"));
            }
            let take = self.left.min(left);
            let skipped = io::copy(&mut (&mut self.source).take(take as u64), &mut io::sink())
                .map_err(|error| Error::io("cannot read the Workbook stream", error))?;
            self.position += skipped;
            if skipped < take as u64 {
                return Err(broken("the stream ends inside a record"));
            }
            self.left -= take;
            left -= take;
        }
        Ok(())
    }

    /// Skips what is left of the current fragment.
    fn skip_fragment(&mut self) -> Result<()> {
        let wanted = self.left as u64;
        let skipped = io::copy(&mut (&mut self.source).take(wanted), &mut io::sink())
            .map_err(|error| Error::io("cannot read the Workbook stream", error))?;
        self.left = 0;
        self.position += skipped;
        if skipped < wanted {
            return Err(broken("the stream ends inside a record"));
        }
        Ok(())
    }

    /// The header of the record after the current fragment, read once;
    /// `None` at the end of the stream.
    fn header(&mut self) -> Result<Option<(u16, u16)>> {
        if self.ahead.is_none() && !self.at_end {
            let mut header = [0; 4];
            let mut got = 0;
            while got < header.len() {
                match self.source.read(&mut header[got..]) {
                    Ok(0) => break,
                    Ok(n) => {
                        got += n;
                        self.position += n as u64;
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(error) => {
                        return Err(Error::io("cannot read the Workbook stream", error));
                    }
                }
            }
            match got {
                0 => self.at_end = true,
                4 => {
                    self.ahead = Some((
                        u16::from_le_bytes([header[0], header[1]]),
                        u16::from_le_bytes([header[2], header[3]]),
                    ));
                }
                _ => return Err(broken("the stream ends inside the header of a record")),
            }
        }
        Ok(self.ahead)
    }
}

impl<R: Read + Seek> Records<R> {
    /// Moves to the byte `position` of the stream, before the record that
    /// starts there.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for a position past the stream, which the
    /// Compound File refuses; [`ErrorKind::Io`] if seeking fails.
    pub(crate) fn seek(&mut self, position: u64) -> Result<()> {
        self.source
            .seek(SeekFrom::Start(position))
            .map_err(|error| {
                if error.kind() == io::ErrorKind::InvalidInput {
                    broken(&format!("the position {position} is past the stream"))
                } else {
                    Error::io("cannot read the Workbook stream", error)
                }
            })?;
        self.ahead = None;
        self.left = 0;
        self.at_end = false;
        self.position = position;
        self.start = position;
        Ok(())
    }

    /// Comes back to `mark`.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if seeking fails.
    pub(crate) fn restore(&mut self, mark: &Mark) -> Result<()> {
        self.seek(mark.position)?;
        self.start = mark.start;
        self.ahead = mark.ahead;
        self.left = mark.left;
        self.at_end = mark.at_end;
        Ok(())
    }
}

/// An [`ErrorKind::Corrupt`] error of the Workbook stream.
pub(super) fn broken(why: &str) -> Error {
    Error::new(ErrorKind::Corrupt, format!("the xls is broken: {why}"))
}

/// The error of a read that could not fill its buffer.
fn cut(error: io::Error) -> Error {
    if error.kind() == io::ErrorKind::UnexpectedEof {
        broken("the stream ends inside a record")
    } else {
        Error::io("cannot read the Workbook stream", error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes of records given as (type, data).
    fn stream(records: &[(u16, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (kind, data) in records {
            bytes.extend(kind.to_le_bytes());
            bytes.extend(u16::try_from(data.len()).unwrap().to_le_bytes());
            bytes.extend(*data);
        }
        bytes
    }

    // [MS-XLS] 2.1.4: a record is its type, its size and its data; moving
    // on skips what is left of the record and of its Continue records.
    #[test]
    fn records_come_one_after_the_other() {
        let bytes = stream(&[
            (0x0809, &[1, 2, 3, 4]),
            (0x003C, &[5]),
            (0x0085, &[6, 7]),
            (0x000A, &[]),
        ]);
        let mut records = Records::new(&bytes[..]);
        assert_eq!(records.next().unwrap(), Some(0x0809));
        let mut two = [0; 2];
        records.read(&mut two).unwrap();
        assert_eq!(two, [1, 2]);
        assert_eq!(records.next().unwrap(), Some(0x0085));
        assert_eq!(records.left(), 2);
        assert_eq!(records.next().unwrap(), Some(0x000A));
        assert_eq!(records.left(), 0);
        assert_eq!(records.next().unwrap(), None);
        assert_eq!(records.next().unwrap(), None);
    }

    // [MS-XLS] 2.4.58: the data of a record goes on in the Continue records
    // after it, which a reader enters one at a time (a string restarts
    // with its flag byte there) or reads across.
    #[test]
    fn continue_records_go_on_with_the_data() {
        let bytes = stream(&[
            (0x00FC, &[1, 2, 3]),
            (0x003C, &[4]),
            (0x003C, &[]),
            (0x003C, &[5, 6]),
            (0x00FF, &[7]),
        ]);
        let mut records = Records::new(&bytes[..]);
        assert_eq!(records.next().unwrap(), Some(0x00FC));
        let mut one = [0; 1];
        records.read(&mut one).unwrap();
        // Entering a Continue skips what is left of the fragment.
        assert!(records.next_fragment().unwrap());
        assert_eq!(records.left(), 1);
        let mut two = [0; 2];
        records.read_across(&mut two).unwrap();
        assert_eq!(two, [4, 5]);
        assert_eq!(records.left(), 1);
        assert!(!records.next_fragment().unwrap());
        assert_eq!(records.left(), 0);
        assert_eq!(records.next().unwrap(), Some(0x00FF));
        // Reading across stops at a record that is not a Continue.
        let error = records.read_across(&mut two).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt);
    }

    // Spec §9.2 (user decision, 4.25): a stream that ends inside a record
    // is broken; a record over the 8,224 bytes of [MS-XLS] 2.1.4 is read
    // with its size.
    #[test]
    fn a_stream_cut_inside_a_record_is_corrupt() {
        let whole = stream(&[(0x0809, &[1, 2, 3, 4]), (0x000A, &[])]);
        for cut in [2, 6, 7] {
            let mut records = Records::new(&whole[..cut]);
            let mut error = records.next().err();
            if error.is_none() {
                error = records.next().err();
            }
            assert_eq!(error.map(|error| error.kind()), Some(ErrorKind::Corrupt));
        }
        let mut records = Records::new(&whole[..6]);
        assert_eq!(records.next().unwrap(), Some(0x0809));
        let mut four = [0; 4];
        assert_eq!(
            records.read(&mut four).unwrap_err().kind(),
            ErrorKind::Corrupt
        );
        let big = vec![9; 9_000];
        let bytes = stream(&[(0x00FC, &big), (0x000A, &[])]);
        let mut records = Records::new(&bytes[..]);
        assert_eq!(records.next().unwrap(), Some(0x00FC));
        assert_eq!(records.left(), 9_000);
        assert_eq!(records.next().unwrap(), Some(0x000A));
    }

    // Spec §10.2 (4.26c): the reader knows where each record starts, and
    // can go elsewhere (the Shared Strings Table, loaded in the middle of a
    // Sheet) and come back to the byte it left.
    #[test]
    fn a_reader_comes_back_where_it_was() {
        let bytes = stream(&[
            (0x00FC, &[1, 2]),
            (0x003C, &[3]),
            (0x0085, &[4, 5, 6]),
            (0x000A, &[]),
        ]);
        let mut records = Records::new(std::io::Cursor::new(bytes));
        assert_eq!(records.next().unwrap(), Some(0x00FC));
        assert_eq!(records.record_start(), 0);
        assert_eq!(records.next().unwrap(), Some(0x0085));
        assert_eq!(records.record_start(), 11);
        let mut one = [0; 1];
        records.read(&mut one).unwrap();
        let mark = records.mark();
        records.seek(0).unwrap();
        assert_eq!(records.next().unwrap(), Some(0x00FC));
        assert!(records.next_fragment().unwrap());
        records.restore(&mark).unwrap();
        let mut two = [0; 2];
        records.read(&mut two).unwrap();
        assert_eq!(two, [5, 6]);
        assert_eq!(records.next().unwrap(), Some(0x000A));
        assert_eq!(records.record_start(), 18);
    }
}
