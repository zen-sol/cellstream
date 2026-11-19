//! Sequential writer of version 3 Compound File Binary containers.
//!
//! [MS-CFB] rev. 13.0. The whole layout (header, FAT, DIFAT, directory, mini
//! FAT, mini stream and streams) is computed from the declared lengths of the
//! streams, then written in one forward pass to a plain [`Write`]: no seek,
//! memory O(number of streams).

use std::io::{self, Write};

use crate::{Error, ErrorKind, Result};

/// A stream to put in the container: its name, its exact length and the
/// function that writes its bytes.
pub(crate) struct Stream<'a> {
    name: &'a str,
    len: u64,
    write: WriteFn<'a>,
}

/// The function that writes the bytes of a [`Stream`].
type WriteFn<'a> = Box<dyn FnOnce(&mut dyn Write) -> Result<()> + 'a>;

impl<'a> Stream<'a> {
    /// A stream named `name` of exactly `len` bytes, written by `write`.
    ///
    /// `write` must write exactly `len` bytes: more or fewer is an
    /// [`ErrorKind::Io`] error of the container.
    pub(crate) fn new(
        name: &'a str,
        len: u64,
        write: impl FnOnce(&mut dyn Write) -> Result<()> + 'a,
    ) -> Self {
        Self {
            name,
            len,
            write: Box::new(write),
        }
    }
}

/// Writes a version 3 container holding `streams` at its root.
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] if the container would reach the range lock
/// sector ([MS-CFB] 2.8, 2.9), before writing any byte;
/// [`ErrorKind::Usage`] if a name is not valid or not unique;
/// [`ErrorKind::Io`] if writing fails or a stream breaks its declared length.
pub(crate) fn write_container<W: Write>(sink: &mut W, streams: Vec<Stream<'_>>) -> Result<()> {
    let specs: Vec<(&str, u64)> = streams.iter().map(|s| (s.name, s.len)).collect();
    let layout = Layout::new(&specs)?;
    let mut out = Output { sink };
    layout.write_header(&mut out)?;
    layout.write_fat(&mut out)?;
    layout.write_difat(&mut out)?;
    layout.write_directory(&mut out, &specs)?;
    layout.write_mini_fat(&mut out)?;
    // [MS-CFB] 2.4: the mini stream holds the small streams, in their order,
    // each padded to a mini sector; then the regular streams follow.
    let (small, regular): (Vec<_>, Vec<_>) = streams
        .into_iter()
        .zip(&layout.placements)
        .partition(|(_, placement)| placement.mini);
    for (stream, _) in small {
        write_stream(&mut out, stream, MINI_SECTOR)?;
    }
    out.pad(layout.mini_stream_len, SECTOR)?;
    for (stream, _) in regular {
        write_stream(&mut out, stream, SECTOR)?;
    }
    Ok(())
}

// [MS-CFB] 2.1 Compound File Sector Numbers and Types.
const DIFSECT: u32 = 0xFFFF_FFFC;
const FATSECT: u32 = 0xFFFF_FFFD;
const ENDOFCHAIN: u32 = 0xFFFF_FFFE;
const FREESECT: u32 = 0xFFFF_FFFF;
// [MS-CFB] 2.6.1: the empty stream ID.
const NOSTREAM: u32 = 0xFFFF_FFFF;

/// Version 3 sector size ([MS-CFB] 2.2 Sector Shift 0x0009).
const SECTOR: u64 = 512;
/// [MS-CFB] 2.2 Mini Sector Shift 0x0006.
const MINI_SECTOR: u64 = 64;
/// [MS-CFB] 2.2 Mini Stream Cutoff Size.
const MINI_CUTOFF: u64 = 4096;
/// Sector numbers in one FAT or mini FAT sector ([MS-CFB] 2.3, 2.4).
const IDS_PER_SECTOR: u64 = SECTOR / 4;
/// FAT sector locations in the header ([MS-CFB] 2.2 DIFAT).
const DIFAT_IN_HEADER: u64 = 109;
/// FAT sector locations in one DIFAT sector ([MS-CFB] 2.5).
const DIFAT_PER_SECTOR: u64 = IDS_PER_SECTOR - 1;
/// Directory entries in one sector ([MS-CFB] 2.6.1).
const ENTRIES_PER_SECTOR: u64 = SECTOR / 128;
/// [MS-CFB] 2.8, 2.9: a version 3 file stays within 2 GB and never reaches
/// the range lock sector, which covers 0x7FFFFF00..=0x7FFFFFFF.
const MAX_FILE_LEN: u64 = 0x7FFF_FE00;
/// [MS-CFB] 2.6.1: 32 UTF-16 code units with the terminating null.
const MAX_NAME_UNITS: usize = 31;

/// Where one stream goes.
#[derive(Debug)]
struct Placement {
    mini: bool,
    /// First sector (regular or mini), or [`ENDOFCHAIN`] when empty.
    start: u32,
    /// Sectors (regular or mini) taken.
    sectors: u64,
}

/// The positions of every structure, in sectors. The file is laid out as:
/// header, FAT, DIFAT, directory, mini FAT, mini stream, regular streams.
#[derive(Debug)]
struct Layout {
    fat: u32,
    difat: u32,
    directory: u32,
    mini_fat: u32,
    mini_stream: u32,
    /// Bytes of the mini stream: the small streams, each padded to 64.
    mini_stream_len: u64,
    placements: Vec<Placement>,
}

impl Layout {
    fn new(streams: &[(&str, u64)]) -> Result<Self> {
        validate_names(streams)?;
        let too_large = || {
            Error::new(
                ErrorKind::LimitExceeded,
                "the xls container would exceed 2 GiB, the limit of a version 3 compound file",
            )
        };
        let mut mini_sectors: u64 = 0;
        let mut regular: u64 = 0;
        let mut placements = Vec::with_capacity(streams.len());
        for &(_, len) in streams {
            let mini = len < MINI_CUTOFF;
            let unit = if mini { MINI_SECTOR } else { SECTOR };
            let sectors = len.div_ceil(unit);
            let offset = if mini { mini_sectors } else { regular };
            let start = if sectors == 0 {
                ENDOFCHAIN
            } else {
                // Regular starts are made absolute below.
                u32::try_from(offset).map_err(|_| too_large())?
            };
            placements.push(Placement {
                mini,
                start,
                sectors,
            });
            if mini {
                mini_sectors += sectors;
            } else {
                regular = regular.checked_add(sectors).ok_or_else(too_large)?;
            }
        }
        let mini_stream_len = mini_sectors * MINI_SECTOR;
        let mini_stream = mini_stream_len.div_ceil(SECTOR);
        let mini_fat = mini_sectors.div_ceil(IDS_PER_SECTOR);
        let entries = 1 + streams.len() as u64;
        let directory = entries.div_ceil(ENTRIES_PER_SECTOR);
        let data = [directory, mini_fat, mini_stream, regular]
            .into_iter()
            .try_fold(0_u64, u64::checked_add)
            .ok_or_else(too_large)?;
        if data > MAX_FILE_LEN / SECTOR {
            return Err(too_large());
        }
        // The FAT covers itself and the DIFAT too: grow it to a fixed point.
        let mut fat = data.div_ceil(IDS_PER_SECTOR).max(1);
        let difat = loop {
            let difat = fat
                .saturating_sub(DIFAT_IN_HEADER)
                .div_ceil(DIFAT_PER_SECTOR);
            if fat * IDS_PER_SECTOR >= fat + difat + data {
                break difat;
            }
            fat += 1;
        };
        let total = 1 + fat + difat + data;
        if total * SECTOR > MAX_FILE_LEN {
            return Err(too_large());
        }
        let to_u32 = |n: u64| u32::try_from(n).map_err(|_| too_large());
        let first_regular = to_u32(fat + difat + directory + mini_fat + mini_stream)?;
        for placement in &mut placements {
            if !placement.mini && placement.start != ENDOFCHAIN {
                placement.start += first_regular;
            }
        }
        Ok(Self {
            fat: to_u32(fat)?,
            difat: to_u32(difat)?,
            directory: to_u32(directory)?,
            mini_fat: to_u32(mini_fat)?,
            mini_stream: to_u32(mini_stream)?,
            mini_stream_len,
            placements,
        })
    }

    /// The length of the whole file in bytes.
    #[cfg(test)]
    fn file_len(&self) -> u64 {
        let sectors = 1
            + u64::from(self.fat)
            + u64::from(self.difat)
            + u64::from(self.directory)
            + u64::from(self.mini_fat)
            + u64::from(self.mini_stream)
            + self
                .placements
                .iter()
                .filter(|p| !p.mini)
                .map(|p| p.sectors)
                .sum::<u64>();
        sectors * SECTOR
    }

    fn difat_start(&self) -> u32 {
        self.fat
    }

    fn directory_start(&self) -> u32 {
        self.difat_start() + self.difat
    }

    fn mini_fat_start(&self) -> u32 {
        self.directory_start() + self.directory
    }

    fn mini_stream_start(&self) -> u32 {
        self.mini_fat_start() + self.mini_fat
    }

    /// First sector of a chain of `len` sectors, or [`ENDOFCHAIN`] if empty.
    fn chain_start(start: u32, len: u32) -> u32 {
        if len == 0 { ENDOFCHAIN } else { start }
    }

    // [MS-CFB] 2.2 Compound File Header.
    fn write_header<W: Write>(&self, out: &mut Output<'_, W>) -> Result<()> {
        let mut header = [0_u8; 512];
        header[..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        // Header CLSID: 16 zero bytes.
        put_u16(&mut header, 0x18, 0x003E); // minor version
        put_u16(&mut header, 0x1A, 0x0003); // major version
        put_u16(&mut header, 0x1C, 0xFFFE); // byte order
        put_u16(&mut header, 0x1E, 0x0009); // sector shift
        put_u16(&mut header, 0x20, 0x0006); // mini sector shift
        // Reserved (6 bytes) and number of directory sectors: zero in version 3.
        put_u32(&mut header, 0x2C, self.fat);
        put_u32(&mut header, 0x30, self.directory_start());
        // Transaction signature number: zero, no transactions.
        put_u32(&mut header, 0x38, 4096);
        put_u32(
            &mut header,
            0x3C,
            Self::chain_start(self.mini_fat_start(), self.mini_fat),
        );
        put_u32(&mut header, 0x40, self.mini_fat);
        put_u32(
            &mut header,
            0x44,
            Self::chain_start(self.difat_start(), self.difat),
        );
        put_u32(&mut header, 0x48, self.difat);
        let in_header = self.fat.min(109);
        for i in 0..109 {
            // The FAT sectors come first: FAT sector i is sector i.
            let id = if i < in_header { i } else { FREESECT };
            put_u32(&mut header, 0x4C + 4 * i as usize, id);
        }
        out.write(&header)
    }

    // [MS-CFB] 2.3 Compound File FAT Sectors.
    fn write_fat<W: Write>(&self, out: &mut Output<'_, W>) -> Result<()> {
        let mut ids = IdWriter::new(out);
        for _ in 0..self.fat {
            ids.push(FATSECT)?;
        }
        for _ in 0..self.difat {
            ids.push(DIFSECT)?;
        }
        ids.chain(self.directory_start(), u64::from(self.directory))?;
        ids.chain(self.mini_fat_start(), u64::from(self.mini_fat))?;
        ids.chain(self.mini_stream_start(), u64::from(self.mini_stream))?;
        for placement in self.placements.iter().filter(|p| !p.mini) {
            ids.chain(placement.start, placement.sectors)?;
        }
        ids.finish(FREESECT)
    }

    // [MS-CFB] 2.5 Compound File DIFAT Sectors.
    fn write_difat<W: Write>(&self, out: &mut Output<'_, W>) -> Result<()> {
        let mut next_fat = u64::from(self.fat.min(109));
        for k in 0..self.difat {
            let mut sector = [0xFF_u8; 512];
            let slots = usize::try_from(DIFAT_PER_SECTOR).unwrap_or(0);
            for slot in sector.as_chunks_mut::<4>().0.iter_mut().take(slots) {
                if next_fat < u64::from(self.fat) {
                    let id = u32::try_from(next_fat).unwrap_or(FREESECT);
                    slot.copy_from_slice(&id.to_le_bytes());
                    next_fat += 1;
                }
            }
            let next = if k + 1 < self.difat {
                self.difat_start() + k + 1
            } else {
                ENDOFCHAIN
            };
            put_u32(&mut sector, 508, next);
            out.write(&sector)?;
        }
        Ok(())
    }

    // [MS-CFB] 2.6 Compound File Directory Sectors.
    fn write_directory<W: Write>(
        &self,
        out: &mut Output<'_, W>,
        streams: &[(&str, u64)],
    ) -> Result<()> {
        let tree = Tree::new(streams);
        let root_start = if self.mini_stream == 0 {
            ENDOFCHAIN
        } else {
            self.mini_stream_start()
        };
        let mut entries = Vec::with_capacity(streams.len() + 1);
        // [MS-CFB] 2.6.2 Root Directory Entry.
        entries.push(Entry {
            name: "Root Entry",
            object_type: 5,
            left: NOSTREAM,
            right: NOSTREAM,
            child: tree.root,
            start: root_start,
            size: self.mini_stream_len,
        });
        for (i, (&(name, len), placement)) in streams.iter().zip(&self.placements).enumerate() {
            entries.push(Entry {
                name,
                object_type: 2,
                left: tree.left[i],
                right: tree.right[i],
                child: NOSTREAM,
                start: placement.start,
                size: len,
            });
        }
        let slots = u64::from(self.directory) * ENTRIES_PER_SECTOR;
        for slot in 0..slots {
            let entry = usize::try_from(slot).ok().and_then(|i| entries.get(i));
            out.write(&entry.map_or_else(Entry::unallocated, Entry::encode))?;
        }
        Ok(())
    }

    // [MS-CFB] 2.4 Compound File Mini FAT Sectors.
    fn write_mini_fat<W: Write>(&self, out: &mut Output<'_, W>) -> Result<()> {
        if self.mini_fat == 0 {
            return Ok(());
        }
        let mut ids = IdWriter::new(out);
        for placement in self.placements.iter().filter(|p| p.mini) {
            ids.chain(placement.start, placement.sectors)?;
        }
        ids.finish(FREESECT)
    }
}

/// Every name has 1 to 31 UTF-16 code units, none of `/ \ : !`, and is
/// unique under the comparison of [MS-CFB] 2.6.4.
fn validate_names(streams: &[(&str, u64)]) -> Result<()> {
    for (i, &(name, _)) in streams.iter().enumerate() {
        let units = name.encode_utf16().count();
        if units == 0 || units > MAX_NAME_UNITS || name.contains(['/', '\\', ':', '!']) {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("{name:?} is not a valid compound file stream name"),
            ));
        }
        if streams[..i]
            .iter()
            .any(|&(other, _)| compare_names(other, name).is_eq())
        {
            return Err(Error::new(
                ErrorKind::Usage,
                format!("stream name {name:?} is not unique"),
            ));
        }
    }
    Ok(())
}

/// [MS-CFB] 2.6.4: shorter names first, then the UTF-16 code units
/// uppercased one at a time (surrogates unchanged).
fn compare_names(a: &str, b: &str) -> std::cmp::Ordering {
    fn upper(unit: u16) -> u16 {
        char::from_u32(u32::from(unit))
            .and_then(|c| {
                let mut upper = c.to_uppercase();
                match (upper.next(), upper.next()) {
                    (Some(u), None) => u16::try_from(u32::from(u)).ok(),
                    _ => None,
                }
            })
            .unwrap_or(unit)
    }
    let len = |s: &str| s.encode_utf16().count();
    len(a)
        .cmp(&len(b))
        .then_with(|| a.encode_utf16().map(upper).cmp(b.encode_utf16().map(upper)))
}

/// The siblings under the root as a balanced binary search tree, every node
/// black ([MS-CFB] 2.6.4). Stream `i` has stream ID `i + 1`.
struct Tree {
    root: u32,
    left: Vec<u32>,
    right: Vec<u32>,
}

impl Tree {
    fn new(streams: &[(&str, u64)]) -> Self {
        let mut order: Vec<usize> = (0..streams.len()).collect();
        order.sort_by(|&a, &b| compare_names(streams[a].0, streams[b].0));
        let mut tree = Self {
            root: NOSTREAM,
            left: vec![NOSTREAM; streams.len()],
            right: vec![NOSTREAM; streams.len()],
        };
        tree.root = tree.build(&order);
        tree
    }

    /// Builds the subtree of the sorted `order` and returns its stream ID.
    fn build(&mut self, order: &[usize]) -> u32 {
        if order.is_empty() {
            return NOSTREAM;
        }
        let middle = order.len() / 2;
        let node = order[middle];
        self.left[node] = self.build(&order[..middle]);
        self.right[node] = self.build(&order[middle + 1..]);
        stream_id(node)
    }
}

fn stream_id(index: usize) -> u32 {
    // The directory has at most a few entries; a container never holds more
    // than 2^24 of them ([MS-CFB] 2.9).
    u32::try_from(index + 1).unwrap_or(NOSTREAM)
}

/// One directory entry ([MS-CFB] 2.6.1).
struct Entry<'a> {
    name: &'a str,
    object_type: u8,
    left: u32,
    right: u32,
    child: u32,
    start: u32,
    size: u64,
}

impl Entry<'_> {
    fn encode(&self) -> [u8; 128] {
        let mut entry = [0_u8; 128];
        let mut units = 0;
        for (i, unit) in self.name.encode_utf16().enumerate() {
            put_u16(&mut entry, 2 * i, unit);
            units += 1;
        }
        // Name length in bytes, terminating null included.
        put_u16(
            &mut entry,
            0x40,
            u16::try_from(2 * (units + 1)).unwrap_or(0),
        );
        entry[0x42] = self.object_type;
        entry[0x43] = 1; // black
        put_u32(&mut entry, 0x44, self.left);
        put_u32(&mut entry, 0x48, self.right);
        put_u32(&mut entry, 0x4C, self.child);
        // CLSID, state bits, creation and modified time: zero.
        put_u32(&mut entry, 0x74, self.start);
        put_u64(&mut entry, 0x78, self.size);
        entry
    }

    /// [MS-CFB] 2.6.3: zero, but for the three IDs set to NOSTREAM.
    fn unallocated() -> [u8; 128] {
        let mut entry = [0_u8; 128];
        put_u32(&mut entry, 0x44, NOSTREAM);
        put_u32(&mut entry, 0x48, NOSTREAM);
        put_u32(&mut entry, 0x4C, NOSTREAM);
        entry
    }
}

/// The sink, with its errors mapped to [`ErrorKind::Io`].
struct Output<'a, W> {
    sink: &'a mut W,
}

impl<W: Write> Output<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.sink
            .write_all(bytes)
            .map_err(|source| Error::io("cannot write the output", source))
    }

    /// Writes zeros after `written` bytes up to a multiple of `unit`.
    fn pad(&mut self, written: u64, unit: u64) -> Result<()> {
        let rest = (unit - written % unit) % unit;
        let zeros = [0_u8; 512];
        self.write(&zeros[..usize::try_from(rest).unwrap_or(0)])
    }
}

/// Sector numbers written a full sector at a time.
struct IdWriter<'o, 'a, W> {
    out: &'o mut Output<'a, W>,
    sector: [u8; 512],
    used: usize,
}

impl<'o, 'a, W: Write> IdWriter<'o, 'a, W> {
    fn new(out: &'o mut Output<'a, W>) -> Self {
        Self {
            out,
            sector: [0; 512],
            used: 0,
        }
    }

    fn push(&mut self, id: u32) -> Result<()> {
        put_u32(&mut self.sector, self.used, id);
        self.used += 4;
        if self.used == self.sector.len() {
            self.out.write(&self.sector)?;
            self.used = 0;
        }
        Ok(())
    }

    /// A chain of `len` consecutive sectors from `start`.
    fn chain(&mut self, start: u32, len: u64) -> Result<()> {
        let mut next = u64::from(start);
        for k in 0..len {
            next += 1;
            let id = if k + 1 == len {
                ENDOFCHAIN
            } else {
                u32::try_from(next).unwrap_or(ENDOFCHAIN)
            };
            self.push(id)?;
        }
        Ok(())
    }

    /// Fills the last sector with `fill`.
    fn finish(mut self, fill: u32) -> Result<()> {
        while self.used != 0 {
            self.push(fill)?;
        }
        Ok(())
    }
}

/// Lets through at most `remaining` bytes and remembers an overflow.
struct Exact<'a, W> {
    inner: &'a mut W,
    remaining: u64,
    overflow: bool,
}

impl<W: Write> Write for Exact<'_, W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() as u64 > self.remaining {
            self.overflow = true;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "more bytes than the declared stream length",
            ));
        }
        let n = self.inner.write(buf)?;
        self.remaining -= n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Writes one stream and pads it to a multiple of `unit`, checking that it
/// has exactly its declared length.
fn write_stream<W: Write>(out: &mut Output<'_, W>, stream: Stream<'_>, unit: u64) -> Result<()> {
    let Stream { name, len, write } = stream;
    let mut exact = Exact {
        inner: &mut *out.sink,
        remaining: len,
        overflow: false,
    };
    let result = write(&mut exact);
    let (remaining, overflow) = (exact.remaining, exact.overflow);
    // An error of the stream itself, such as a full disk, is the cause to
    // report; the length check is for a stream that ended without error.
    if !overflow {
        result?;
    }
    if overflow || remaining != 0 {
        let message = if overflow {
            format!("stream {name:?} got more bytes than its declared length of {len}")
        } else {
            format!(
                "stream {name:?} got {} bytes instead of its declared length of {len}",
                len - remaining
            )
        };
        return Err(Error::io(
            message,
            io::Error::new(io::ErrorKind::InvalidData, "declared stream length not met"),
        ));
    }
    out.pad(len, unit)
}

fn put_u16(buf: &mut [u8], offset: usize, value: u16) {
    buf[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(buf: &mut [u8], offset: usize, value: u32) {
    buf[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(buf: &mut [u8], offset: usize, value: u64) {
    buf[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use super::*;

    /// The byte at `offset` of the test pattern of a stream.
    fn pattern(seed: u8, offset: u64) -> u8 {
        u8::try_from((offset * 31 + u64::from(seed)) % 251).unwrap()
    }

    fn pattern_stream(name: &str, len: u64, seed: u8) -> Stream<'_> {
        Stream::new(name, len, move |out| {
            let mut buf = vec![0; 64 * 1024];
            let mut offset = 0;
            while offset < len {
                let n = usize::try_from((len - offset).min(buf.len() as u64)).unwrap();
                for (i, byte) in buf[..n].iter_mut().enumerate() {
                    *byte = pattern(seed, offset + i as u64);
                }
                out.write_all(&buf[..n])
                    .map_err(|e| Error::io("cannot write", e))?;
                offset += n as u64;
            }
            Ok(())
        })
    }

    fn write(streams: Vec<Stream<'_>>) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_container(&mut bytes, streams).unwrap();
        bytes
    }

    fn read_stream(bytes: &[u8], name: &str) -> Vec<u8> {
        let mut file = ::cfb::CompoundFile::open(Cursor::new(bytes)).unwrap();
        assert_eq!(file.version(), ::cfb::Version::V3);
        let mut data = Vec::new();
        file.open_stream(format!("/{name}"))
            .unwrap()
            .read_to_end(&mut data)
            .unwrap();
        data
    }

    fn assert_pattern(data: &[u8], len: u64, seed: u8) {
        assert_eq!(data.len() as u64, len);
        for (i, byte) in data.iter().enumerate() {
            assert_eq!(*byte, pattern(seed, i as u64), "byte {i}");
        }
    }

    fn u32_at(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    /// Number of FAT sectors, from the header ([MS-CFB] 2.2).
    fn fat_sectors(bytes: &[u8]) -> u32 {
        u32_at(bytes, 0x2C)
    }

    /// Number of DIFAT sectors, from the header ([MS-CFB] 2.2).
    fn difat_sectors(bytes: &[u8]) -> u32 {
        u32_at(bytes, 0x48)
    }

    /// The length of the single stream whose container needs exactly `fat`
    /// FAT sectors and has its last FAT sector as full as possible.
    fn len_for_fat_sectors(fat: u64) -> u64 {
        let mut best = 0;
        let mut len = 4096;
        let mut step = 1 << 40;
        while step >= 512 {
            if Layout::new(&[("Workbook", len + step)])
                .is_ok_and(|layout| u64::from(layout.fat) <= fat)
            {
                len += step;
                best = len;
            } else {
                step /= 2;
            }
        }
        best
    }

    // [MS-CFB] 2.9: a header, one FAT sector and one directory sector.
    #[test]
    fn empty_container_has_three_sectors() {
        let bytes = write(Vec::new());
        assert_eq!(bytes.len(), 3 * 512);
        let file = ::cfb::CompoundFile::open(Cursor::new(&bytes)).unwrap();
        assert_eq!(file.read_root_storage().count(), 0);
    }

    // [MS-CFB] 2.2: the fixed fields of a version 3 header.
    #[test]
    fn header_is_version_3() {
        let bytes = write(vec![pattern_stream("Workbook", 5000, 1)]);
        assert_eq!(bytes[..8], [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
        assert!(bytes[8..24].iter().all(|&b| b == 0));
        assert_eq!(bytes[24..26], [0x3E, 0x00]);
        assert_eq!(bytes[26..28], [0x03, 0x00]);
        assert_eq!(bytes[28..30], [0xFE, 0xFF]);
        assert_eq!(bytes[30..32], [0x09, 0x00]);
        assert_eq!(bytes[32..34], [0x06, 0x00]);
        assert!(bytes[34..44].iter().all(|&b| b == 0));
        assert_eq!(u32_at(&bytes, 0x38), 4096);
        assert_eq!(bytes.len() % 512, 0);
    }

    // [MS-CFB] 2.4, 2.6.3: below the cutoff a stream lives in the mini stream.
    #[test]
    fn stream_of_4095_bytes_is_in_the_mini_stream() {
        let bytes = write(vec![pattern_stream("Workbook", 4095, 2)]);
        assert_ne!(u32_at(&bytes, 0x3C), ENDOFCHAIN, "first mini FAT sector");
        assert_eq!(u32_at(&bytes, 0x40), 1, "mini FAT sectors");
        assert_pattern(&read_stream(&bytes, "Workbook"), 4095, 2);
    }

    // [MS-CFB] 2.2, 2.4: at the cutoff a stream uses regular sectors and no
    // mini FAT is needed.
    #[test]
    fn stream_of_4096_bytes_is_in_regular_sectors() {
        let bytes = write(vec![pattern_stream("Workbook", 4096, 3)]);
        assert_eq!(u32_at(&bytes, 0x3C), ENDOFCHAIN, "first mini FAT sector");
        assert_eq!(u32_at(&bytes, 0x40), 0, "mini FAT sectors");
        assert_pattern(&read_stream(&bytes, "Workbook"), 4096, 3);
    }

    #[test]
    fn empty_stream_is_readable() {
        let bytes = write(vec![pattern_stream("Workbook", 0, 4)]);
        assert_eq!(read_stream(&bytes, "Workbook"), Vec::<u8>::new());
    }

    #[test]
    fn mini_and_regular_streams_together() {
        let bytes = write(vec![
            pattern_stream("Workbook", 70_000, 5),
            pattern_stream("\u{5}SummaryInformation", 300, 6),
            pattern_stream("Small", 64, 7),
            pattern_stream("Tiny", 1, 8),
        ]);
        assert_pattern(&read_stream(&bytes, "Workbook"), 70_000, 5);
        assert_pattern(&read_stream(&bytes, "\u{5}SummaryInformation"), 300, 6);
        assert_pattern(&read_stream(&bytes, "Small"), 64, 7);
        assert_pattern(&read_stream(&bytes, "Tiny"), 1, 8);
    }

    // [MS-CFB] 2.6.4: the siblings form a search tree, so every name of a
    // larger directory must be found.
    #[test]
    fn many_streams_are_all_found() {
        let names: Vec<String> = (0..9)
            .map(|i| format!("S{}", "x".repeat(i % 4) + &i.to_string()))
            .collect();
        let streams = names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                pattern_stream(
                    name,
                    100 * i as u64 + 5000 * (i as u64 % 2),
                    u8::try_from(i).unwrap(),
                )
            })
            .collect();
        let bytes = write(streams);
        for (i, name) in names.iter().enumerate() {
            let len = 100 * i as u64 + 5000 * (i as u64 % 2);
            assert_pattern(&read_stream(&bytes, name), len, u8::try_from(i).unwrap());
        }
    }

    // [MS-CFB] 2.5: 109 FAT sectors fit in the header; the 110th needs a
    // DIFAT sector.
    #[test]
    fn fat_sector_boundaries_108_109_110() {
        for (fat, difat) in [(108, 0), (109, 0), (110, 1)] {
            let len = len_for_fat_sectors(fat);
            let bytes = write(vec![pattern_stream("Workbook", len, 9)]);
            assert_eq!(
                fat_sectors(&bytes),
                u32::try_from(fat).unwrap(),
                "len {len}"
            );
            assert_eq!(difat_sectors(&bytes), difat, "len {len}");
            assert_pattern(&read_stream(&bytes, "Workbook"), len, 9);
        }
    }

    // [MS-CFB] 2.5: past 109 + 127 FAT sectors the DIFAT sectors are chained.
    #[test]
    fn difat_sectors_in_a_chain() {
        let len = len_for_fat_sectors(109 + 127 + 1);
        let bytes = write(vec![pattern_stream("Workbook", len, 10)]);
        assert_eq!(difat_sectors(&bytes), 2);
        assert_pattern(&read_stream(&bytes, "Workbook"), len, 10);
    }

    #[test]
    fn output_is_deterministic() {
        let make = || {
            write(vec![
                pattern_stream("Workbook", 10_000, 11),
                pattern_stream("\u{5}SummaryInformation", 200, 12),
            ])
        };
        assert_eq!(make(), make());
    }

    #[test]
    fn fewer_bytes_than_declared_is_io() {
        let mut bytes = Vec::new();
        let short = Stream::new("Workbook", 5000, |out| {
            out.write_all(&[1; 4999]).map_err(|e| Error::io("w", e))
        });
        let error = write_container(&mut bytes, vec![short]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io);
        assert!(error.to_string().contains("4999"), "{error}");
    }

    // A stream that fails halfway reports its own error, not the length.
    #[test]
    fn error_of_the_stream_wins_over_the_length() {
        let mut bytes = Vec::new();
        let failing = Stream::new("Workbook", 5000, |out| {
            out.write_all(&[1; 10]).map_err(|e| Error::io("w", e))?;
            Err(Error::io(
                "cannot copy a Sheet",
                io::Error::other("disk full"),
            ))
        });
        let error = write_container(&mut bytes, vec![failing]).unwrap_err();
        assert_eq!(error.to_string(), "cannot copy a Sheet");
        let source = std::error::Error::source(&error).unwrap();
        assert_eq!(source.to_string(), "disk full");
    }

    #[test]
    fn more_bytes_than_declared_is_io() {
        let mut bytes = Vec::new();
        let long = Stream::new("Workbook", 100, |out| {
            out.write_all(&[1; 101]).map_err(|e| Error::io("w", e))
        });
        let error = write_container(&mut bytes, vec![long]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io);
        assert!(error.to_string().contains("100"), "{error}");
    }

    #[test]
    fn failing_sink_is_io() {
        struct Failing;
        impl Write for Failing {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("disk full"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let error =
            write_container(&mut Failing, vec![pattern_stream("Workbook", 10, 0)]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io);
    }

    #[test]
    fn invalid_or_duplicate_names_are_usage() {
        for names in [
            vec!["a/b"],
            vec!["a:b"],
            vec!["a!b"],
            vec!["a\\b"],
            vec![""],
            vec!["0123456789012345678901234567890123"],
            vec!["Book", "BOOK"],
        ] {
            let mut bytes = Vec::new();
            let streams = names.iter().map(|n| pattern_stream(n, 1, 0)).collect();
            let error = write_container(&mut bytes, streams).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Usage, "{names:?}");
            assert_eq!(bytes, Vec::<u8>::new());
        }
    }

    // [MS-CFB] 2.8, 2.9: the container ends before the range lock sector at
    // 0x7FFFFE00, checked before any byte is written.
    #[test]
    fn container_up_to_the_range_lock_sector() {
        let mut len = 0x7FFF_FE00;
        while Layout::new(&[("Workbook", len)]).is_err() {
            len -= 512;
        }
        let layout = Layout::new(&[("Workbook", len)]).unwrap();
        assert_eq!(layout.file_len(), 0x7FFF_FE00);
        let error = Layout::new(&[("Workbook", len + 1)]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        let mut bytes = Vec::new();
        let error =
            write_container(&mut bytes, vec![pattern_stream("Workbook", len + 1, 0)]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert_eq!(bytes, Vec::<u8>::new());
        assert_eq!(
            Layout::new(&[("Workbook", u64::MAX)]).unwrap_err().kind(),
            ErrorKind::LimitExceeded
        );
    }

    /// Writes the largest container to a counting sink: slow, run with
    /// `cargo test -- --ignored`.
    #[test]
    #[ignore = "writes 2 GiB"]
    fn largest_container_is_written() {
        struct Counting(u64);
        impl Write for Counting {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0 += buf.len() as u64;
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let mut len = 0x7FFF_FE00;
        while Layout::new(&[("Workbook", len)]).is_err() {
            len -= 512;
        }
        let mut sink = Counting(0);
        write_container(&mut sink, vec![pattern_stream("Workbook", len, 0)]).unwrap();
        assert_eq!(sink.0, 0x7FFF_FE00);
    }
}
