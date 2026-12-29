//! Compound File Binary containers, [MS-CFB] rev. 13.0 (spec §9.2).
//!
//! The writer makes version 3 containers: the whole layout (header, FAT,
//! DIFAT, directory, mini FAT, mini stream and streams) is computed from the
//! declared lengths of the streams, then written in one forward pass to a
//! plain [`Write`]: no seek, memory O(number of streams).
//!
//! The reader opens version 3 and 4 containers keeping in RAM the header,
//! the DIFAT and the sectors of the directory chain (in the Memory Budget)
//! and one FAT sector at a time; the directory is read one entry at a time. A stream is read along its chain,
//! its contiguous sectors with one read.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::DerefMut;

use crate::le::{u16_at, u32_at, u64_at};
use crate::memory::{Charge, MemoryBudget};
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
    /// A stream named `name` of exactly `len` bytes, written by `write`; the
    /// name comes after those of its storages, if any, as in `one/two/name`.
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

/// A storage of a container (spec §9.6).
#[derive(Debug)]
pub(crate) struct Storage {
    /// Its path, as that of a [`Stream`]; empty for the root.
    path: String,
    /// Its CLSID, state bits, creation and modified times ([MS-CFB] 2.6.1),
    /// as a directory entry holds them.
    attributes: Attributes,
}

impl Storage {
    /// This storage of a Compound File that is itself the storage `name` of
    /// another one (spec §9.6): its root becomes `name`.
    pub(crate) fn under(mut self, name: &str) -> Self {
        self.path = if self.path.is_empty() {
            name.to_owned()
        } else {
            format!("{name}/{}", self.path)
        };
        self
    }

    /// Its path, empty for the root.
    pub(crate) fn path(&self) -> &str {
        &self.path
    }
}

/// Checks the names of `streams` and `storages` that did not come from a
/// [`CompoundFile::tree`] alone.
///
/// # Errors
///
/// [`ErrorKind::Corrupt`] for a name that is not valid or not unique.
pub(crate) fn check_names(streams: &[&str], storages: &[Storage]) -> Result<()> {
    let streams: Vec<(&str, u64)> = streams.iter().map(|&path| (path, 0)).collect();
    validate_names(&nodes(&streams, storages)).map_err(|error| corrupt(&error.to_string()))
}

/// The fields of a directory entry from the CLSID to the modified time.
type Attributes = [u8; entry_field::STARTING_SECTOR - entry_field::CLSID];

/// Writes a version 3 container holding `streams`.
///
/// # Errors
///
/// [`ErrorKind::LimitExceeded`] if the container would reach the range lock
/// sector ([MS-CFB] 2.8, 2.9), before writing any byte;
/// [`ErrorKind::Usage`] if a name is not valid or not unique;
/// [`ErrorKind::Io`] if writing fails or a stream breaks its declared length.
pub(crate) fn write_container<W: Write>(sink: &mut W, streams: Vec<Stream<'_>>) -> Result<()> {
    write_container_with(sink, streams, &[])
}

/// As [`write_container`], with the `storages` of
/// [`CompoundFile::tree`], also those without a stream.
///
/// # Errors
///
/// Those of [`write_container`].
pub(crate) fn write_container_with<W: Write>(
    sink: &mut W,
    streams: Vec<Stream<'_>>,
    storages: &[Storage],
) -> Result<()> {
    let specs: Vec<(&str, u64)> = streams.iter().map(|s| (s.name, s.len)).collect();
    let nodes = nodes(&specs, storages);
    let layout = Layout::new(&specs, &nodes)?;
    let mut out = Output { sink };
    layout.write_header(&mut out)?;
    layout.write_fat(&mut out)?;
    layout.write_difat(&mut out)?;
    layout.write_directory(&mut out, &specs, &nodes, storages)?;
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
const MINI_SECTOR_SHIFT: u16 = 6;
const MINI_SECTOR: u64 = 1 << MINI_SECTOR_SHIFT;
/// [MS-CFB] 2.2 Mini Stream Cutoff Size.
const MINI_CUTOFF: u32 = 4096;
/// Sector numbers in one FAT or mini FAT sector ([MS-CFB] 2.3, 2.4).
const IDS_PER_SECTOR: u64 = SECTOR / 4;
/// FAT sector locations in the header ([MS-CFB] 2.2 DIFAT).
const DIFAT_IN_HEADER: u32 = 109;
/// FAT sector locations in one DIFAT sector ([MS-CFB] 2.5).
const DIFAT_PER_SECTOR: u64 = IDS_PER_SECTOR - 1;
/// Directory entries in one sector ([MS-CFB] 2.6.1).
const ENTRIES_PER_SECTOR: u64 = SECTOR / 128;
/// [MS-CFB] 2.8, 2.9: a version 3 file stays within 2 GB and never reaches
/// the range lock sector, which covers 0x7FFFFF00..=0x7FFFFFFF.
const MAX_FILE_LEN: u64 = 0x7FFF_FE00;
/// [MS-CFB] 2.6.1: 32 UTF-16 code units with the terminating null.
const MAX_NAME_UNITS: usize = 31;

/// The offsets of the fields of the header ([MS-CFB] 2.2), for the writer
/// and the reader.
mod header_field {
    pub(super) const MINOR_VERSION: usize = 0x18;
    pub(super) const MAJOR_VERSION: usize = 0x1A;
    pub(super) const BYTE_ORDER: usize = 0x1C;
    pub(super) const SECTOR_SHIFT: usize = 0x1E;
    pub(super) const MINI_SECTOR_SHIFT: usize = 0x20;
    pub(super) const FAT_SECTORS: usize = 0x2C;
    pub(super) const FIRST_DIRECTORY_SECTOR: usize = 0x30;
    pub(super) const MINI_STREAM_CUTOFF: usize = 0x38;
    pub(super) const FIRST_MINI_FAT_SECTOR: usize = 0x3C;
    pub(super) const MINI_FAT_SECTORS: usize = 0x40;
    pub(super) const FIRST_DIFAT_SECTOR: usize = 0x44;
    pub(super) const DIFAT_SECTORS: usize = 0x48;
    /// The first 109 FAT sector locations.
    pub(super) const DIFAT: usize = 0x4C;
}

/// The offsets of the fields of a directory entry ([MS-CFB] 2.6.1), for the
/// writer and the reader.
mod entry_field {
    pub(super) const NAME_LENGTH: usize = 0x40;
    pub(super) const OBJECT_TYPE: usize = 0x42;
    pub(super) const COLOR: usize = 0x43;
    pub(super) const LEFT_SIBLING: usize = 0x44;
    pub(super) const RIGHT_SIBLING: usize = 0x48;
    pub(super) const CHILD: usize = 0x4C;
    /// Then the state bits, the creation time and the modified time.
    pub(super) const CLSID: usize = 0x50;
    pub(super) const STARTING_SECTOR: usize = 0x74;
    pub(super) const STREAM_SIZE: usize = 0x78;
}

/// The object types of a directory entry ([MS-CFB] 2.6.1).
mod object_type {
    pub(super) const STORAGE: u8 = 1;
    pub(super) const STREAM: u8 = 2;
    pub(super) const ROOT: u8 = 5;
}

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
    /// The layout of `streams`, whose directory entries are `nodes`.
    fn new(streams: &[(&str, u64)], nodes: &[&str]) -> Result<Self> {
        validate_names(nodes)?;
        let too_large = || {
            Error::new(
                ErrorKind::LimitExceeded,
                "the container would exceed 2 GiB, the limit of a version 3 compound file",
            )
        };
        let mut mini_sectors: u64 = 0;
        let mut regular: u64 = 0;
        let mut placements = Vec::with_capacity(streams.len());
        for &(_, len) in streams {
            let mini = len < u64::from(MINI_CUTOFF);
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
        let entries = 1 + nodes.len() as u64;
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
                .saturating_sub(u64::from(DIFAT_IN_HEADER))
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
        header[..8].copy_from_slice(&CFB_SIGNATURE);
        // Header CLSID: 16 zero bytes.
        put_u16(&mut header, header_field::MINOR_VERSION, 0x003E);
        put_u16(&mut header, header_field::MAJOR_VERSION, 0x0003);
        put_u16(&mut header, header_field::BYTE_ORDER, 0xFFFE);
        put_u16(&mut header, header_field::SECTOR_SHIFT, 0x0009);
        put_u16(
            &mut header,
            header_field::MINI_SECTOR_SHIFT,
            MINI_SECTOR_SHIFT,
        );
        // Reserved (6 bytes) and number of directory sectors: zero in version 3.
        put_u32(&mut header, header_field::FAT_SECTORS, self.fat);
        put_u32(
            &mut header,
            header_field::FIRST_DIRECTORY_SECTOR,
            self.directory_start(),
        );
        // 0x34, transaction signature number: zero, no transactions.
        put_u32(&mut header, header_field::MINI_STREAM_CUTOFF, MINI_CUTOFF);
        put_u32(
            &mut header,
            header_field::FIRST_MINI_FAT_SECTOR,
            Self::chain_start(self.mini_fat_start(), self.mini_fat),
        );
        put_u32(&mut header, header_field::MINI_FAT_SECTORS, self.mini_fat);
        put_u32(
            &mut header,
            header_field::FIRST_DIFAT_SECTOR,
            Self::chain_start(self.difat_start(), self.difat),
        );
        put_u32(&mut header, header_field::DIFAT_SECTORS, self.difat);
        let in_header = self.fat.min(DIFAT_IN_HEADER);
        for i in 0..DIFAT_IN_HEADER {
            // The FAT sectors come first: FAT sector i is sector i.
            let id = if i < in_header { i } else { FREESECT };
            put_u32(&mut header, header_field::DIFAT + 4 * i as usize, id);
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
        let mut next_fat = u64::from(self.fat.min(DIFAT_IN_HEADER));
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
        nodes: &[&str],
        storages: &[Storage],
    ) -> Result<()> {
        let tree = Tree::new(nodes);
        let (root, given): (Vec<&Storage>, Vec<_>) =
            storages.iter().partition(|storage| storage.path.is_empty());
        // `nodes` has them right after the streams, in their order.
        let mut given = given.into_iter();
        let of = |storage: Option<&Storage>| storage.map_or([0; _], |storage| storage.attributes);
        let root_start = if self.mini_stream == 0 {
            ENDOFCHAIN
        } else {
            self.mini_stream_start()
        };
        let mut entries = Vec::with_capacity(nodes.len() + 1);
        // [MS-CFB] 2.6.2 Root Directory Entry.
        entries.push(Entry {
            name: "Root Entry",
            object_type: object_type::ROOT,
            left: NOSTREAM,
            right: NOSTREAM,
            child: tree.root,
            attributes: of(root.first().copied()),
            start: root_start,
            size: self.mini_stream_len,
        });
        for (i, path) in nodes.iter().enumerate() {
            // A storage has neither a sector nor a size, a stream has no
            // attributes.
            let (object_type, attributes, start, size) =
                match (self.placements.get(i), streams.get(i)) {
                    (Some(placement), Some(&(_, len))) => {
                        (object_type::STREAM, [0; _], placement.start, len)
                    }
                    _ => (object_type::STORAGE, of(given.next()), 0, 0),
                };
            entries.push(Entry {
                name: split_path(path).1,
                object_type,
                left: tree.left[i],
                right: tree.right[i],
                child: tree.child[i],
                attributes,
                start,
                size,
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

/// The paths of the directory entries after the root: the streams in their
/// order, the `storages` in theirs, then the others that hold a stream.
fn nodes<'a>(streams: &[(&'a str, u64)], storages: &'a [Storage]) -> Vec<&'a str> {
    let given = storages.iter().map(|storage| storage.path.as_str());
    let given: Vec<&str> = given.filter(|path| !path.is_empty()).collect();
    let mut known: HashSet<&str> = given.iter().copied().collect();
    let mut nodes: Vec<&str> = streams.iter().map(|&(path, _)| path).collect();
    nodes.extend(given);
    for &(path, _) in streams {
        let mut rest = path;
        // A storage that is known has the ones that hold it known too.
        while let Some((storage, _)) = rest.rsplit_once('/')
            && known.insert(storage)
        {
            nodes.push(storage);
            rest = storage;
        }
    }
    nodes
}

/// The storage of `path`, empty for the root, and its name there.
fn split_path(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

/// Every name has 1 to 31 UTF-16 code units, none of `/ \ : !`, and is
/// unique in its storage under the comparison of [MS-CFB] 2.6.4.
fn validate_names(nodes: &[&str]) -> Result<()> {
    let usage = |why| Err(Error::new(ErrorKind::Usage, why));
    for path in nodes {
        let name = split_path(path).1;
        if !is_valid_name(name) {
            return usage(format!("{name:?} is not a valid compound file stream name"));
        }
    }
    match duplicate(nodes, &by_storage(nodes)) {
        Some(name) => usage(format!("stream name {name:?} is not unique")),
        None => Ok(()),
    }
}

/// [MS-CFB] 2.6.1.
fn is_valid_name(name: &str) -> bool {
    let units = name.encode_utf16().count();
    (1..=MAX_NAME_UNITS).contains(&units) && !name.contains(['/', '\\', ':', '!'])
}

/// The indexes of `nodes` storage by storage, each in the order of its tree.
fn by_storage(nodes: &[&str]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by(|&a, &b| {
        let ((storage, name), (other_storage, other)) =
            (split_path(nodes[a]), split_path(nodes[b]));
        storage
            .cmp(other_storage)
            .then_with(|| compare_names(name, other))
    });
    order
}

/// A name that comes twice in a storage, for the `order` of
/// [`by_storage`].
fn duplicate<'a>(nodes: &[&'a str], order: &[usize]) -> Option<&'a str> {
    order.array_windows().find_map(|&[a, b]| {
        let ((storage, name), (other_storage, other)) =
            (split_path(nodes[a]), split_path(nodes[b]));
        (storage == other_storage && compare_names(name, other).is_eq()).then_some(other)
    })
}

/// [MS-CFB] 2.6.4: shorter names first, then the UTF-16 code units
/// uppercased one at a time (surrogates unchanged).
pub(crate) fn compare_names(a: &str, b: &str) -> std::cmp::Ordering {
    let len = |s: &str| s.encode_utf16().count();
    len(a)
        .cmp(&len(b))
        .then_with(|| a.encode_utf16().map(upper).cmp(b.encode_utf16().map(upper)))
}

/// One UTF-16 code unit uppercased, if it stays one code unit.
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

/// The children of every storage as a balanced binary search tree, every
/// node black ([MS-CFB] 2.6.4). Node `i` has stream ID `i + 1`.
struct Tree {
    root: u32,
    left: Vec<u32>,
    right: Vec<u32>,
    child: Vec<u32>,
}

impl Tree {
    fn new(nodes: &[&str]) -> Self {
        let none = vec![NOSTREAM; nodes.len()];
        let mut tree = Self {
            root: NOSTREAM,
            left: none.clone(),
            right: none.clone(),
            child: none,
        };
        let index: HashMap<&str, usize> = nodes.iter().copied().zip(0..).collect();
        let order = by_storage(nodes);
        let storage = |i: usize| split_path(nodes[i]).0;
        for children in order.chunk_by(|&a, &b| storage(a) == storage(b)) {
            let root = tree.build(children);
            match index.get(storage(children[0])) {
                Some(&parent) => tree.child[parent] = root,
                None => tree.root = root,
            }
        }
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
    attributes: Attributes,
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
            entry_field::NAME_LENGTH,
            u16::try_from(2 * (units + 1)).unwrap_or(0),
        );
        entry[entry_field::OBJECT_TYPE] = self.object_type;
        entry[entry_field::COLOR] = 1; // black
        put_u32(&mut entry, entry_field::LEFT_SIBLING, self.left);
        put_u32(&mut entry, entry_field::RIGHT_SIBLING, self.right);
        put_u32(&mut entry, entry_field::CHILD, self.child);
        entry[entry_field::CLSID..entry_field::STARTING_SECTOR].copy_from_slice(&self.attributes);
        put_u32(&mut entry, entry_field::STARTING_SECTOR, self.start);
        put_u64(&mut entry, entry_field::STREAM_SIZE, self.size);
        entry
    }

    /// [MS-CFB] 2.6.3: zero, but for the three IDs set to NOSTREAM.
    fn unallocated() -> [u8; 128] {
        let mut entry = [0_u8; 128];
        put_u32(&mut entry, entry_field::LEFT_SIBLING, NOSTREAM);
        put_u32(&mut entry, entry_field::RIGHT_SIBLING, NOSTREAM);
        put_u32(&mut entry, entry_field::CHILD, NOSTREAM);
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

/// [MS-CFB] 2.2 Header Signature.
pub(crate) const CFB_SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
/// The bytes that a directory entry takes from [`CompoundFile::tree`] to the
/// end of [`write_container_with`], besides its path.
const NODE_ESTIMATE: usize = 512;
/// Sector numbers in the largest sector, of version 4.
const MAX_IDS_PER_SECTOR: usize = 1024;

/// A stream found in the directory ([MS-CFB] 2.6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamEntry {
    /// First sector, regular or mini by the size.
    pub(crate) start: u32,
    pub(crate) size: u64,
}

/// The storages of a container, the root first, and its streams by path.
pub(crate) type Contents = (Vec<Storage>, Vec<(String, StreamEntry)>);

/// A version 3 or 4 Compound File open for reading (spec §9.2).
pub(crate) struct CompoundFile<R> {
    source: R,
    /// Log2 of the sector size: 9 in version 3, 12 in version 4.
    shift: u32,
    /// Sectors after the header, a last partial one included.
    sectors: u64,
    /// The locations of the FAT sectors that cover the file.
    difat: Vec<u32>,
    /// The bytes of `difat` and `directory` in the Memory Budget.
    charge: Charge,
    /// The sectors of the directory chain, in order.
    directory: Vec<u32>,
    /// Entries in the directory chain.
    entries: u64,
    /// Stream ID of the root of the tree of the children of the root.
    root_child: u32,
    /// [MS-CFB] 2.2: the first sector of the mini FAT.
    mini_fat_start: u32,
    /// [MS-CFB] 2.6.2: the mini stream, the stream of the root.
    mini_stream: StreamEntry,
    /// The FAT sector held in `fat`, by its index in `difat`.
    fat_index: Option<usize>,
    fat: [u32; MAX_IDS_PER_SECTOR],
}

impl<R: Read + Seek> CompoundFile<R> {
    /// Opens the Compound File in `source`, checking its header, its DIFAT
    /// and its directory chain.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for the defects of spec §9.2 found in `open`;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the DIFAT or the directory
    /// chain does not fit;
    /// [`ErrorKind::Io`] if reading fails.
    pub(crate) fn open(mut source: R, budget: &mut MemoryBudget) -> Result<Self> {
        let len = source.seek(SeekFrom::End(0)).map_err(read_failed)?;
        let mut header = [0_u8; 512];
        read_at(&mut source, 0, &mut header)?;
        if header[..8] != CFB_SIGNATURE {
            return Err(corrupt("the signature is wrong"));
        }
        // [MS-CFB] 2.2: Major Version with its Sector Shift.
        let shift = match (
            u16_at(&header, header_field::MAJOR_VERSION),
            u16_at(&header, header_field::SECTOR_SHIFT),
        ) {
            (3, 9) => 9,
            (4, 12) => 12,
            (3 | 4, shift) => return Err(corrupt(&format!("the sector shift {shift} is wrong"))),
            (version, _) => {
                return Err(corrupt(&format!("version {version} is not 3 or 4")));
            }
        };
        if u16_at(&header, header_field::MINI_SECTOR_SHIFT) != MINI_SECTOR_SHIFT {
            return Err(corrupt(&format!(
                "the mini sector shift is not {MINI_SECTOR_SHIFT}"
            )));
        }
        if u32_at(&header, header_field::MINI_STREAM_CUTOFF) != MINI_CUTOFF {
            return Err(corrupt(&format!(
                "the mini stream cutoff is not {MINI_CUTOFF}"
            )));
        }
        let size = 1_u64 << shift;
        let mut file = Self {
            source,
            shift,
            sectors: len.saturating_sub(size).div_ceil(size),
            difat: Vec::new(),
            charge: Charge::default(),
            directory: Vec::new(),
            entries: 0,
            root_child: NOSTREAM,
            mini_fat_start: u32_at(&header, header_field::FIRST_MINI_FAT_SECTOR),
            mini_stream: StreamEntry { start: 0, size: 0 },
            fat_index: None,
            fat: [FREESECT; MAX_IDS_PER_SECTOR],
        };
        let checked = file.read_difat(&header, budget).and_then(|()| {
            file.read_directory(
                u32_at(&header, header_field::FIRST_DIRECTORY_SECTOR),
                budget,
            )
        });
        if let Err(error) = checked {
            file.charge.clear(budget);
            return Err(error);
        }
        Ok(file)
    }

    /// The stream named `name`, compared without case ([MS-CFB] 2.6.4),
    /// among the children of the root: the whole tree is visited, so its
    /// order and balance do not matter; streams inside a storage are not seen.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for an ID outside the directory, a cycle or an
    /// object type other than storage or stream;
    /// [`ErrorKind::MemoryBudgetExceeded`] if the stack of the visit does
    /// not fit; [`ErrorKind::Io`] if reading fails.
    pub(crate) fn find_stream(
        &mut self,
        name: &str,
        budget: &mut MemoryBudget,
    ) -> Result<Option<StreamEntry>> {
        self.find(object_type::STREAM, name, budget)
    }

    /// Whether the root has a storage named `name`, as
    /// [`find_stream`](Self::find_stream).
    ///
    /// # Errors
    ///
    /// Those of [`find_stream`](Self::find_stream).
    pub(crate) fn has_storage(&mut self, name: &str, budget: &mut MemoryBudget) -> Result<bool> {
        self.find(object_type::STORAGE, name, budget)
            .map(|found| found.is_some())
    }

    fn find(
        &mut self,
        kind: u8,
        name: &str,
        budget: &mut MemoryBudget,
    ) -> Result<Option<StreamEntry>> {
        let mut stack = Vec::new();
        let mut charge = Charge::default();
        let found = self.visit(kind, name, &mut stack, &mut charge, budget);
        charge.clear(budget);
        found
    }

    fn visit(
        &mut self,
        kind: u8,
        name: &str,
        stack: &mut Vec<u32>,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Option<StreamEntry>> {
        charge.push(stack, self.root_child, budget)?;
        let mut steps = 0_u64;
        while let Some(id) = stack.pop() {
            if id == NOSTREAM {
                continue;
            }
            steps += 1;
            if steps > self.entries {
                return Err(corrupt("the directory tree has a cycle"));
            }
            let entry = self.entry(id)?;
            match entry[entry_field::OBJECT_TYPE] {
                found if found == kind && same_name(&entry, name) => {
                    return Ok(Some(self.stream_entry(&entry)));
                }
                // One of the other type, or with another name.
                object_type::STORAGE | object_type::STREAM => {}
                other => {
                    return Err(corrupt(&format!(
                        "directory entry {id} has object type {other}"
                    )));
                }
            }
            charge.push(stack, u32_at(&entry, entry_field::LEFT_SIBLING), budget)?;
            charge.push(stack, u32_at(&entry, entry_field::RIGHT_SIBLING), budget)?;
        }
        Ok(None)
    }

    /// Every storage of the container, also an empty one, the root first, and
    /// the path of every stream (spec §9.6); what they take, also in
    /// [`write_container_with`], counts in `charge`.
    ///
    /// # Errors
    ///
    /// Those of [`find_stream`](Self::find_stream), and
    /// [`ErrorKind::Corrupt`] for a name that is not valid or not unique.
    pub(crate) fn tree(
        &mut self,
        charge: &mut Charge,
        budget: &mut MemoryBudget,
    ) -> Result<Contents> {
        let mut storages = vec![Storage {
            path: String::new(),
            attributes: attributes(&self.entry(0)?),
        }];
        let mut streams = Vec::new();
        // The entries to visit, each with the index of its storage.
        let mut stack = vec![(self.root_child, 0)];
        let mut steps = 0_u64;
        while let Some((id, storage)) = stack.pop() {
            if id == NOSTREAM {
                continue;
            }
            steps += 1;
            if steps > self.entries {
                return Err(corrupt("the directory tree has a cycle"));
            }
            let entry = self.entry(id)?;
            let Some(name) = entry_name(&entry) else {
                return Err(corrupt(&format!("directory entry {id} has a wrong name")));
            };
            let parent = &storages[storage].path;
            charge.add(budget, NODE_ESTIMATE + parent.len() + name.len())?;
            let path = if parent.is_empty() {
                name
            } else {
                format!("{parent}/{name}")
            };
            for sibling in [entry_field::LEFT_SIBLING, entry_field::RIGHT_SIBLING] {
                stack.push((u32_at(&entry, sibling), storage));
            }
            match entry[entry_field::OBJECT_TYPE] {
                object_type::STREAM => streams.push((path, self.stream_entry(&entry))),
                object_type::STORAGE => {
                    stack.push((u32_at(&entry, entry_field::CHILD), storages.len()));
                    storages.push(Storage {
                        path,
                        attributes: attributes(&entry),
                    });
                }
                other => {
                    return Err(corrupt(&format!(
                        "directory entry {id} has object type {other}"
                    )));
                }
            }
        }
        let paths = streams.iter().map(|(path, _)| path);
        let paths = paths.chain(storages.iter().skip(1).map(|storage| &storage.path));
        let nodes: Vec<&str> = paths.map(String::as_str).collect();
        match duplicate(&nodes, &by_storage(&nodes)) {
            Some(name) => Err(corrupt(&format!("the name {name:?} comes twice"))),
            None => Ok((storages, streams)),
        }
    }

    /// Sector numbers in one sector.
    fn ids_per_sector(&self) -> usize {
        1 << (self.shift - 2)
    }

    /// [MS-CFB] 2.5: reads the locations of the FAT sectors, from the header
    /// and the DIFAT chain. Only those that cover the file stay: what the
    /// FAT says of sectors beyond its end is ignored (spec §9.2, #274).
    fn read_difat(&mut self, header: &[u8; 512], budget: &mut MemoryBudget) -> Result<()> {
        let declared = u64::from(u32_at(header, header_field::FAT_SECTORS));
        if declared > self.sectors {
            return Err(corrupt("the FAT has more sectors than the file"));
        }
        let ids = self.ids_per_sector();
        let covering = self.sectors.div_ceil(ids as u64);
        let mut slots = [FREESECT; MAX_IDS_PER_SECTOR];
        let in_header = &header[header_field::DIFAT..];
        for (slot, bytes) in slots.iter_mut().zip(in_header.as_chunks::<4>().0) {
            *slot = u32::from_le_bytes(*bytes);
        }
        let (mut available, mut used) = (in_header.len() / 4, 0);
        // The loop is bounded by `declared`: a DIFAT chain that loops only
        // repeats FAT sector locations, each checked like the others.
        let mut next = u32_at(header, header_field::FIRST_DIFAT_SECTOR);
        for index in 0..declared {
            if used == available {
                if u64::from(next) >= self.sectors {
                    return Err(corrupt("the DIFAT chain leaves the file"));
                }
                self.read_ids(next, &mut slots[..ids])?;
                (available, used, next) = (ids - 1, 0, slots[ids - 1]);
            }
            let location = slots[used];
            used += 1;
            if u64::from(location) >= self.sectors {
                return Err(corrupt("a FAT sector is outside the file"));
            }
            if index < covering {
                self.charge.push(&mut self.difat, location, budget)?;
            }
        }
        Ok(())
    }

    /// Keeps the directory chain from `start` in `directory`, 4 bytes for
    /// each sector in the Memory Budget, and reads the root.
    fn read_directory(&mut self, start: u32, budget: &mut MemoryBudget) -> Result<()> {
        // The chain is counted first, so that the charge is exact before
        // the vector is allocated, then followed again to fill it.
        let count = self.directory_chain(start, |_| {})?;
        let count = usize::try_from(count).unwrap_or(usize::MAX);
        self.charge.add(budget, count.saturating_mul(4))?;
        let mut directory = Vec::with_capacity(count);
        self.directory_chain(start, |sector| directory.push(sector))?;
        self.directory = directory;
        self.entries = self.directory.len() as u64 * (self.ids_per_sector() as u64 / 32);
        if self.entries == 0 {
            return Err(corrupt("the directory is empty"));
        }
        let root = self.entry(0)?;
        if root[entry_field::OBJECT_TYPE] != object_type::ROOT {
            return Err(corrupt("the first directory entry is not the root"));
        }
        self.root_child = u32_at(&root, entry_field::CHILD);
        self.mini_stream = self.stream_entry(&root);
        Ok(())
    }

    /// Follows the directory chain from `start`, giving each sector to
    /// `each`, and returns its length.
    fn directory_chain(&mut self, start: u32, mut each: impl FnMut(u32)) -> Result<u64> {
        let mut sector = start;
        let mut count = 0_u64;
        while sector != ENDOFCHAIN {
            if u64::from(sector) >= self.sectors || count >= self.sectors {
                return Err(corrupt("the directory chain leaves the file or loops"));
            }
            each(sector);
            count += 1;
            sector = self.next_sector(sector)?;
        }
        Ok(count)
    }

    /// The starting sector and the size of a directory entry.
    fn stream_entry(&self, entry: &[u8; 128]) -> StreamEntry {
        // [MS-CFB] 2.6.3: version 3 ignores the high DWORD.
        let size = if self.shift == 9 {
            u64::from(u32_at(entry, entry_field::STREAM_SIZE))
        } else {
            u64_at(entry, entry_field::STREAM_SIZE)
        };
        StreamEntry {
            start: u32_at(entry, entry_field::STARTING_SECTOR),
            size,
        }
    }

    /// The sector after `sector` in its chain, from the FAT.
    fn next_sector(&mut self, sector: u32) -> Result<u32> {
        let ids = self.ids_per_sector();
        let index = usize::try_from(sector).unwrap_or(usize::MAX) / ids;
        let Some(&location) = self.difat.get(index) else {
            return Err(corrupt(&format!("sector {sector} is outside the FAT")));
        };
        if self.fat_index != Some(index) {
            self.fat_index = None;
            let mut fat = [FREESECT; MAX_IDS_PER_SECTOR];
            self.read_ids(location, &mut fat[..ids])?;
            self.fat = fat;
            self.fat_index = Some(index);
        }
        Ok(self.fat[usize::try_from(sector).unwrap_or(0) % ids])
    }

    /// Directory entry `id`, in its sector of the directory chain.
    fn entry(&mut self, id: u32) -> Result<[u8; 128]> {
        if u64::from(id) >= self.entries {
            return Err(corrupt(&format!("stream ID {id} is outside the directory")));
        }
        let per_sector = self.ids_per_sector() as u64 / 32;
        // `id` is below `entries`: its sector is in `directory`.
        let sector = self.directory[usize::try_from(u64::from(id) / per_sector).unwrap_or(0)];
        let mut entry = [0; 128];
        let offset = (u64::from(sector) + 1) << self.shift;
        read_at(
            &mut self.source,
            offset + u64::from(id) % per_sector * 128,
            &mut entry,
        )?;
        Ok(entry)
    }

    /// The sectors a chain can use: of the file, or of the mini stream.
    fn limit(&self, mini: bool) -> u64 {
        if mini {
            self.mini_stream.size.div_ceil(MINI_SECTOR)
        } else {
            self.sectors
        }
    }

    /// The sector after `sector`, step `step` of a stream chain that must go
    /// on (spec §9.2), in the mini FAT if `mini`.
    fn next_in_chain(&mut self, sector: u32, step: u64, mini: bool) -> Result<u32> {
        if step + 1 >= self.limit(mini) {
            return Err(corrupt("a stream chain has a cycle"));
        }
        let next = if mini {
            self.next_mini_sector(sector)?
        } else {
            self.next_sector(sector)?
        };
        self.check_in_chain(next, mini)?;
        Ok(next)
    }

    /// Spec §9.2: `sector` must be a sector of the file, or of the mini
    /// stream if `mini`.
    fn check_in_chain(&self, sector: u32, mini: bool) -> Result<()> {
        match sector {
            ENDOFCHAIN => Err(corrupt("a stream chain is shorter than the stream")),
            0xFFFF_FFFB.. => Err(corrupt(&format!(
                "a stream chain has the special value {sector:#X}"
            ))),
            _ if u64::from(sector) >= self.limit(mini) => Err(corrupt(&format!(
                "a stream chain has sector {sector}, outside the {}",
                if mini { "mini stream" } else { "file" }
            ))),
            _ => Ok(()),
        }
    }

    /// The mini sector after `sector`, from the mini FAT: its entry is read
    /// on its own along the chain of the mini FAT, so that only one FAT
    /// sector stays in memory (spec §9.2).
    fn next_mini_sector(&mut self, sector: u32) -> Result<u32> {
        let ids = self.ids_per_sector() as u64;
        let mut location = self.mini_fat_start;
        self.check_in_chain(location, false)?;
        for step in 0..u64::from(sector) / ids {
            location = self.next_in_chain(location, step, false)?;
        }
        let mut id = [0; 4];
        let offset = ((u64::from(location) + 1) << self.shift) + u64::from(sector) % ids * 4;
        read_at(&mut self.source, offset, &mut id)?;
        Ok(u32::from_le_bytes(id))
    }

    /// Reads into `buf` at `pos` of stream `entry`, whose chain is at
    /// `chain`: in regular sectors, or in mini sectors inside the mini
    /// stream whose chain is at `mini_stream`. One read of the source per
    /// call: short, or 0 where the file ends inside a last partial sector.
    fn read_chain(
        &mut self,
        entry: StreamEntry,
        chain: &mut Chain,
        mini_stream: Option<&mut Chain>,
        pos: u64,
        buf: &mut [u8],
    ) -> Result<usize> {
        let left = entry.size.saturating_sub(pos);
        let want = usize::try_from(left).map_or(buf.len(), |left| left.min(buf.len()));
        if want == 0 {
            return Ok(0);
        }
        let mini = mini_stream.is_some();
        let shift = if mini {
            u32::from(MINI_SECTOR_SHIFT)
        } else {
            self.shift
        };
        let size = 1_u64 << shift;
        if pos >> shift < chain.step {
            // Spec §9.2: backwards, the chain is followed again from its start.
            *chain = Chain::new(entry.start);
        }
        if chain.step == 0 {
            self.check_in_chain(chain.sector, mini)?;
        }
        while chain.step < pos >> shift {
            chain.sector = self.next_in_chain(chain.sector, chain.step, mini)?;
            chain.step += 1;
        }
        // Contiguous sectors are read with one read.
        let within = pos & (size - 1);
        let (mut last, mut run) = (chain.sector, 1);
        while run * size - within < want as u64 {
            let next = self.next_in_chain(last, chain.step + run - 1, mini)?;
            if next != last + 1 {
                break;
            }
            (last, run) = (next, run + 1);
        }
        let len = usize::try_from(run * size - within).map_or(want, |len| len.min(want));
        let read = match mini_stream {
            Some(at) => {
                let offset = (u64::from(chain.sector) << shift) + within;
                self.read_chain(self.mini_stream, at, None, offset, &mut buf[..len])?
            }
            None => self.read_sectors(chain.sector, within, &mut buf[..len])?,
        };
        if read == 0 {
            return Err(corrupt("a stream is cut short by the end of its container"));
        }
        let step = ((pos + read as u64) >> shift).min(chain.step + run - 1);
        chain.sector += u32::try_from(step - chain.step).unwrap_or(0);
        chain.step = step;
        Ok(read)
    }

    /// Reads into `buf` from `within` bytes into sector `first`, with one
    /// read: short, or 0, where the file ends inside a last partial sector.
    fn read_sectors(&mut self, first: u32, within: u64, buf: &mut [u8]) -> Result<usize> {
        let offset = ((u64::from(first) + 1) << self.shift) + within;
        self.source
            .seek(SeekFrom::Start(offset))
            .map_err(read_failed)?;
        loop {
            match self.source.read(buf) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                read => return read.map_err(read_failed),
            }
        }
    }

    /// Reads sector `sector` as sector numbers into `ids`.
    fn read_ids(&mut self, sector: u32, ids: &mut [u32]) -> Result<()> {
        let mut bytes = [0_u8; 4 * MAX_IDS_PER_SECTOR];
        let bytes = &mut bytes[..4 * ids.len()];
        read_at(
            &mut self.source,
            (u64::from(sector) + 1) << self.shift,
            bytes,
        )?;
        for (id, chunk) in ids.iter_mut().zip(bytes.as_chunks::<4>().0) {
            *id = u32::from_le_bytes(*chunk);
        }
        Ok(())
    }
}

/// Where a reader is along a chain: `sector` is step `step` of the chain,
/// the sector of the position or before.
#[derive(Debug, Clone, Copy)]
struct Chain {
    step: u64,
    sector: u32,
}

impl Chain {
    fn new(start: u32) -> Self {
        Self {
            step: 0,
            sector: start,
        }
    }
}

/// A stream read along its chain (spec §9.2): in the FAT, or under 4096
/// bytes in the mini FAT inside the mini stream. `F` is the Compound File,
/// borrowed or owned; its errors come out of [`Read`] carried by
/// [`Error::into_io`].
pub(crate) struct StreamReader<F> {
    file: F,
    entry: StreamEntry,
    pos: u64,
    chain: Chain,
    /// The chain of the mini stream, for a stream under 4096 bytes.
    mini_stream: Option<Chain>,
}

impl<R: Read + Seek, F: DerefMut<Target = CompoundFile<R>>> StreamReader<F> {
    pub(crate) fn new(file: F, entry: StreamEntry) -> Self {
        let mini_stream =
            (entry.size < u64::from(MINI_CUTOFF)).then(|| Chain::new(file.mini_stream.start));
        Self {
            file,
            entry,
            pos: 0,
            chain: Chain::new(entry.start),
            mini_stream,
        }
    }

    /// The Compound File, to read another of its streams.
    pub(crate) fn file_mut(&mut self) -> &mut CompoundFile<R> {
        &mut self.file
    }
}

impl<R: Read + Seek, F: DerefMut<Target = CompoundFile<R>>> Read for StreamReader<F> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self
            .file
            .read_chain(
                self.entry,
                &mut self.chain,
                self.mini_stream.as_mut(),
                self.pos,
                buf,
            )
            .map_err(Error::into_io)?;
        self.pos += read as u64;
        Ok(read)
    }
}

impl<F> Seek for StreamReader<F> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::End(delta) => self.entry.size.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
        };
        self.pos = pos.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start of the stream",
            )
        })?;
        Ok(self.pos)
    }
}

/// The UTF-16 code units of the name of a directory entry ([MS-CFB] 2.6.1),
/// `None` for a name length out of 2..=64 bytes.
fn name_units(entry: &[u8; 128]) -> Option<impl Iterator<Item = u16>> {
    let len = usize::from(u16_at(entry, entry_field::NAME_LENGTH));
    if !(2..=64).contains(&len) || len % 2 != 0 {
        return None;
    }
    let units = entry[..len - 2].as_chunks::<2>().0.iter();
    Some(units.map(|&pair| u16::from_le_bytes(pair)))
}

/// [MS-CFB] 2.6.1: whether the name of a directory entry is `name`, by the
/// comparison of 2.6.4. A name of a wrong length matches nothing.
fn same_name(entry: &[u8; 128], name: &str) -> bool {
    name_units(entry).is_some_and(|units| units.map(upper).eq(name.encode_utf16().map(upper)))
}

/// The name of a directory entry, `None` if it is not a valid one.
fn entry_name(entry: &[u8; 128]) -> Option<String> {
    let name: String = char::decode_utf16(name_units(entry)?)
        .collect::<std::result::Result<_, _>>()
        .ok()?;
    is_valid_name(&name).then_some(name)
}

/// The [`Attributes`] of a directory entry.
fn attributes(entry: &[u8; 128]) -> Attributes {
    let mut attributes = [0; _];
    attributes.copy_from_slice(&entry[entry_field::CLSID..entry_field::STARTING_SECTOR]);
    attributes
}

/// Reads `buf.len()` bytes at `offset`; a file that ends first is broken.
fn read_at<R: Read + Seek>(source: &mut R, offset: u64, buf: &mut [u8]) -> Result<()> {
    source.seek(SeekFrom::Start(offset)).map_err(read_failed)?;
    source.read_exact(buf).map_err(|error| {
        if error.kind() == io::ErrorKind::UnexpectedEof {
            corrupt("a structure is cut short by the end of the file")
        } else {
            read_failed(error)
        }
    })
}

fn read_failed(error: io::Error) -> Error {
    Error::io("cannot read the Compound File of the input", error)
}

fn corrupt(why: &str) -> Error {
    Error::new(
        ErrorKind::Corrupt,
        format!("the Compound File is broken: {why}"),
    )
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
    pub(super) fn pattern(seed: u8, offset: u64) -> u8 {
        u8::try_from((offset * 31 + u64::from(seed)) % 251).unwrap()
    }

    pub(super) fn pattern_stream(name: &str, len: u64, seed: u8) -> Stream<'_> {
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

    pub(super) fn assert_pattern(data: &[u8], len: u64, seed: u8) {
        assert_eq!(data.len() as u64, len);
        for (i, byte) in data.iter().enumerate() {
            assert_eq!(*byte, pattern(seed, i as u64), "byte {i}");
        }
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
    pub(super) fn len_for_fat_sectors(fat: u64) -> u64 {
        let mut best = 0;
        let mut len = 4096;
        let mut step = 1 << 40;
        while step >= 512 {
            if Layout::new(&[("Workbook", len + step)], &["Workbook"])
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

    // [MS-CFB] 2.6.3: a stream of size 0, with no sectors.
    #[test]
    fn empty_stream_is_readable() {
        let bytes = write(vec![pattern_stream("Workbook", 0, 4)]);
        assert_eq!(read_stream(&bytes, "Workbook"), Vec::<u8>::new());
    }

    // [MS-CFB] 2.4: the small streams in the mini stream, the others in
    // regular sectors, in one container (spec §9.2).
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

    // Spec §12: two writes, the same bytes.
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

    // Spec §9.2: bytes different from the declared length are `Io`, naming
    // both lengths.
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

    // Spec §9.2: a stream that fails halfway reports its own error, not the
    // length.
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

    // Spec §9.2: bytes different from the declared length are `Io`.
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

    // Spec §8: a failing sink is `Io`.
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

    // [MS-CFB] 2.6.1: a storage has the tree of its children, and the same
    // name can come back in another one.
    #[test]
    fn a_path_puts_a_stream_in_its_storages() {
        let paths = ["top", "one/leaf", "one/two/leaf", "one/two/other", "big"];
        let lengths = [3, 100, 70, 0, 5000];
        let bytes = write(
            (0..)
                .zip(paths)
                .zip(lengths)
                .map(|((seed, path), len)| pattern_stream(path, len, seed))
                .collect(),
        );
        for ((seed, path), len) in (0..).zip(paths).zip(lengths) {
            assert_pattern(&read_stream(&bytes, path), len, seed);
        }
        let file = ::cfb::CompoundFile::open_strict(Cursor::new(&bytes)).unwrap();
        let storages: Vec<_> = file
            .walk()
            .filter(|entry| entry.is_storage() && !entry.is_root())
            .map(|entry| entry.name().to_owned())
            .collect();
        assert_eq!(storages, ["one", "two"]);
        assert_eq!(file.read_storage("/one").unwrap().count(), 2);
    }

    // Spec §9.6, [MS-CFB] 2.6.1: a container written from the tree of another
    // has its streams and its storages, also the empty ones, with their class,
    // state bits and times.
    #[test]
    fn a_tree_is_written_as_it_was_read() {
        let mut file = ::cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        file.create_storage("/MBD1").unwrap();
        file.create_storage("/MBD1/empty").unwrap();
        for (path, len) in [("/top", 5000), ("/MBD1/\u{1}Ole", 20)] {
            let mut stream = file.create_stream(path).unwrap();
            stream.write_all(&vec![7; len]).unwrap();
        }
        file.flush().unwrap();
        let mut original = file.into_inner().into_inner();
        // The attributes of the root and of the storages, which are contiguous.
        for id in 0..5 {
            let at = entry_at(&original, id);
            if original[at + 0x42] != 2 {
                original[at + 0x50..at + 0x74].fill(u8::try_from(id + 1).unwrap());
            }
        }

        let mut budget = crate::memory::budget();
        let mut file = CompoundFile::open(Cursor::new(&original), &mut budget).unwrap();
        let mut charge = Charge::default();
        let (storages, streams) = file.tree(&mut charge, &mut budget).unwrap();
        assert!(charge.bytes() > 0);
        let streams = streams
            .iter()
            .map(|(path, entry)| {
                Stream::new(path, entry.size, |out| {
                    out.write_all(&vec![7; usize::try_from(entry.size).unwrap()])
                        .map_err(|e| Error::io("w", e))
                })
            })
            .collect();
        let mut copy = Vec::new();
        write_container_with(&mut copy, streams, &storages).unwrap();

        let entries = |bytes: &[u8]| {
            let file = ::cfb::CompoundFile::open_strict(Cursor::new(bytes)).unwrap();
            let mut entries: Vec<_> = file
                .walk()
                .map(|e| {
                    let times = (e.created(), e.modified());
                    (
                        e.path().to_owned(),
                        e.len(),
                        *e.clsid(),
                        e.state_bits(),
                        times,
                    )
                })
                .collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            entries
        };
        assert_eq!(entries(&copy).len(), 5);
        // The length of the root is that of the mini stream.
        assert_eq!(entries(&copy)[1..], entries(&original)[1..]);
        assert_eq!(entries(&copy)[0].2, entries(&original)[0].2);
    }

    // Spec §9.6, §10.1: what the tree of a broken file gives before a copy
    // of it is written, and one that does not fit.
    #[test]
    fn a_broken_tree_is_corrupt() {
        type Break = fn(&mut [u8]);
        let good = write(vec![
            pattern_stream("one/a", 10, 0),
            pattern_stream("one/b", 10, 0),
        ]);
        let tree = |bytes: &[u8], budget: &mut MemoryBudget| {
            let mut file = CompoundFile::open(Cursor::new(bytes), budget).unwrap();
            let tree = file.tree(&mut Charge::default(), budget);
            tree.map(|(storages, streams)| (storages.len(), streams.len()))
        };
        let mut budget = crate::memory::budget();
        assert_eq!(tree(&good, &mut budget).unwrap(), (2, 2));
        let cases: [(&str, Break); 5] = [
            ("wrong name", |entry| entry[0] = b'/'),
            ("wrong name", |entry| entry[0x40] = 0),
            ("comes twice", |entry| entry[0] = b'B'),
            ("object type", |entry| entry[0x42] = 5),
            // The child of a stream is not followed: its sibling is.
            ("cycle", |entry| put_u32(entry, 0x44, 1)),
        ];
        for (why, change) in cases {
            let mut bytes = good.clone();
            let at = entry_at(&bytes, 1);
            change(&mut bytes[at..at + 128]);
            let error = tree(&bytes, &mut budget).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{why}");
            assert!(error.to_string().contains(why), "{error}");
        }
        let mut tight = crate::memory::budget();
        tight.reserve(tight.limit() - 1000).unwrap();
        let error = tree(&good, &mut tight).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
    }

    /// The offset of the directory entry `id`, in one sector or two that
    /// follow each other.
    fn entry_at(bytes: &[u8], id: usize) -> usize {
        let start = usize::try_from(u32_at(bytes, 0x30)).unwrap();
        (start + 1) * 512 + id * 128
    }

    // [MS-CFB] 2.6.1: at most 31 UTF-16 code units, none of `/ \ : !`;
    // 2.6.4: names unique without case.
    #[test]
    fn invalid_or_duplicate_names_are_usage() {
        for names in [
            vec!["a//b"],
            vec!["/a"],
            vec!["a/"],
            vec!["a/B", "a/b"],
            vec!["a/b", "A/c"],
            vec!["a", "a/b"],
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
        while Layout::new(&[("Workbook", len)], &["Workbook"]).is_err() {
            len -= 512;
        }
        let layout = Layout::new(&[("Workbook", len)], &["Workbook"]).unwrap();
        assert_eq!(layout.file_len(), 0x7FFF_FE00);
        let error = Layout::new(&[("Workbook", len + 1)], &["Workbook"]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        let mut bytes = Vec::new();
        let error =
            write_container(&mut bytes, vec![pattern_stream("Workbook", len + 1, 0)]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded);
        assert_eq!(bytes, Vec::<u8>::new());
        assert_eq!(
            Layout::new(&[("Workbook", u64::MAX)], &["Workbook"])
                .unwrap_err()
                .kind(),
            ErrorKind::LimitExceeded
        );
    }

    /// [MS-CFB] 2.8, 2.9: the largest container ends at the range lock
    /// sector. Writes it to a counting sink: slow, run with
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
        while Layout::new(&[("Workbook", len)], &["Workbook"]).is_err() {
            len -= 512;
        }
        let mut sink = Counting(0);
        write_container(&mut sink, vec![pattern_stream("Workbook", len, 0)]).unwrap();
        assert_eq!(sink.0, 0x7FFF_FE00);
    }
}

#[cfg(test)]
mod reader_tests {
    use std::io::Cursor;

    use super::*;
    use crate::memory::budget;

    fn written(streams: &[(&str, u64)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let streams = streams
            .iter()
            .map(|&(name, len)| {
                Stream::new(name, len, move |out| {
                    out.write_all(&vec![7; usize::try_from(len).unwrap()])
                        .map_err(|e| Error::io("w", e))
                })
            })
            .collect();
        write_container(&mut bytes, streams).unwrap();
        bytes
    }

    fn find(bytes: &[u8], name: &str) -> Result<Option<StreamEntry>> {
        let mut budget = budget();
        CompoundFile::open(Cursor::new(bytes), &mut budget)?.find_stream(name, &mut budget)
    }

    // [MS-CFB] 2.6.3: the starting sector and the size of a stream.
    #[test]
    fn finds_a_stream_of_the_writer() {
        let bytes = written(&[("Workbook", 5000)]);
        let entry = find(&bytes, "Workbook").unwrap().unwrap();
        assert_eq!(entry.size, 5000);
        assert_eq!(
            u64::from(entry.start + 1) * 512 + 5000 + 120,
            bytes.len() as u64
        );
    }

    /// A container of the `cfb` crate with `paths` as streams of `len` bytes,
    /// their storages created first.
    fn oracle(version: ::cfb::Version, paths: &[(&str, usize)]) -> Vec<u8> {
        let mut file =
            ::cfb::CompoundFile::create_with_version(version, Cursor::new(Vec::new())).unwrap();
        for &(path, len) in paths {
            if let Some((storage, _)) = path.rsplit_once('/').filter(|(s, _)| !s.is_empty())
                && !file.exists(storage)
            {
                file.create_storage(storage).unwrap();
            }
            file.create_stream(path)
                .unwrap()
                .write_all(&vec![1; len])
                .unwrap();
        }
        file.into_inner().into_inner()
    }

    // [MS-CFB] 2.6.4: names compare without case.
    #[test]
    fn names_compare_without_case() {
        let bytes = written(&[("Workbook", 5000)]);
        assert_eq!(find(&bytes, "WORKBOOK").unwrap().unwrap().size, 5000);
        assert_eq!(find(&bytes, "workbook").unwrap().unwrap().size, 5000);
        assert_eq!(find(&bytes, "Book").unwrap(), None);
    }

    // Spec §9.2: the whole tree of the children of the root is visited.
    #[test]
    fn every_stream_of_a_larger_directory_is_found() {
        let names: Vec<String> = (0..40)
            .map(|i| format!("S{}", "x".repeat(i % 7) + &i.to_string()))
            .collect();
        let specs: Vec<(&str, u64)> = names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.as_str(), 100 + i as u64))
            .collect();
        let bytes = written(&specs);
        for &(name, len) in &specs {
            assert_eq!(find(&bytes, name).unwrap().unwrap().size, len, "{name}");
        }
        assert_eq!(find(&bytes, "Missing").unwrap(), None);
    }

    // Spec §9.2: streams inside a storage are not seen.
    #[test]
    fn a_stream_inside_a_storage_is_not_seen() {
        let bytes = oracle(
            ::cfb::Version::V3,
            &[("/Dir/Workbook", 5000), ("/Other", 10)],
        );
        assert_eq!(find(&bytes, "Workbook").unwrap(), None);
        assert_eq!(find(&bytes, "Other").unwrap().unwrap().size, 10);
        assert_eq!(find(&bytes, "Dir").unwrap(), None);
    }

    // [MS-CFB] 2.2: version 4 has sectors of 4096 bytes.
    #[test]
    fn reads_version_4() {
        let paths: Vec<String> = (0..60).map(|i| format!("/Stream{i}")).collect();
        let specs: Vec<(&str, usize)> = paths
            .iter()
            .enumerate()
            .map(|(i, path)| (path.as_str(), 300 * i))
            .collect();
        let bytes = oracle(::cfb::Version::V4, &specs);
        assert_eq!(u16_at(&bytes, 0x1A), 4);
        for &(path, len) in &specs {
            let entry = find(&bytes, &path[1..]).unwrap().unwrap();
            assert_eq!(entry.size, len as u64, "{path}");
        }
    }

    // [MS-CFB] 2.5: the FAT sector locations past the header are in a chain
    // of DIFAT sectors, before which the directory is unreachable.
    #[test]
    fn reads_the_difat_chain() {
        let len = super::tests::len_for_fat_sectors(109 + 127 + 1);
        let bytes = written(&[("Workbook", len), ("Small", 10)]);
        assert_eq!(u32_at(&bytes, 0x48), 2, "DIFAT sectors");
        assert_eq!(find(&bytes, "Workbook").unwrap().unwrap().size, len);
        assert_eq!(find(&bytes, "Small").unwrap().unwrap().size, 10);
    }

    /// A container with one stream `Workbook` of 5000 bytes: header, FAT in
    /// sector 0, directory in sector 1 (root, then Workbook), Workbook in
    /// sectors 2 to 11.
    fn simple() -> Vec<u8> {
        written(&[("Workbook", 5000)])
    }

    /// Offset of directory entry `id` of [`simple`], plus `field`.
    fn entry_at(id: usize, field: usize) -> usize {
        2 * 512 + 128 * id + field
    }

    /// A broken container: what is broken and how.
    type Case = (&'static str, fn(&mut Vec<u8>));

    fn assert_corrupt(bytes: &[u8], why: &str) {
        let error = find(bytes, "Workbook").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{why}: {error}");
    }

    // Spec §9.2: the header defects that give Corrupt in `open`.
    #[test]
    fn header_defects_are_corrupt() {
        let cases: [Case; 8] = [
            ("signature", |b| b[0] = 0),
            ("version 5", |b| put_u16(b, 0x1A, 5)),
            ("version 4 with sector shift 9", |b| put_u16(b, 0x1A, 4)),
            ("version 3 with sector shift 12", |b| put_u16(b, 0x1E, 12)),
            ("mini sector shift", |b| put_u16(b, 0x20, 7)),
            ("mini stream cutoff", |b| put_u32(b, 0x38, 0)),
            ("shorter than the header", |b| b.truncate(100)),
            ("more FAT sectors than the file", |b| put_u32(b, 0x2C, 1000)),
        ];
        for (why, mutate) in cases {
            let mut bytes = simple();
            mutate(&mut bytes);
            assert_corrupt(&bytes, why);
        }
    }

    // Spec §9.2: Byte Order is ignored (pr.4687.excel.badendian.xls).
    #[test]
    fn byte_order_is_ignored() {
        let mut bytes = simple();
        put_u16(&mut bytes, 0x1C, 0xFEFF);
        assert_eq!(find(&bytes, "Workbook").unwrap().unwrap().size, 5000);
    }

    // Spec §9.2, #274: a FAT entry beyond the end of the file is ignored,
    // free or not, as in Excel.
    #[test]
    fn a_fat_entry_beyond_the_file_is_ignored() {
        // Sector 12 would be the first beyond the file.
        for (sector, next) in [(12, ENDOFCHAIN), (127, 5)] {
            let mut bytes = simple();
            put_u32(&mut bytes, 512 + 4 * sector, next);
            let data = read_all(&bytes, "Workbook").unwrap();
            assert_eq!(data.len(), 5000, "entry {sector}");
        }
    }

    // Spec §9.2, #274: a last partial sector counts as a sector.
    #[test]
    fn a_last_partial_sector_is_in_the_file() {
        let mut bytes = simple();
        bytes.truncate(bytes.len() - 100);
        assert_eq!(find(&bytes, "Workbook").unwrap().unwrap().size, 5000);
    }

    /// [`simple`] with a second FAT sector, sector 12, covering sectors 128
    /// to 255 that the file does not have: as written by the encrypted xlsx
    /// of the corpus with 3 FAT sectors for 30 sectors.
    fn with_extra_fat_sector(fill: u32) -> Vec<u8> {
        let mut bytes = simple();
        put_u32(&mut bytes, 512 + 4 * 12, FATSECT);
        put_u32(&mut bytes, 0x2C, 2);
        put_u32(&mut bytes, 0x4C + 4, 12);
        for _ in 0..128 {
            bytes.extend_from_slice(&fill.to_le_bytes());
        }
        bytes
    }

    // Spec §9.2, #274: FAT sectors beyond the file are ignored, free or not.
    #[test]
    fn fat_sectors_beyond_the_file_are_ignored() {
        for fill in [FREESECT, ENDOFCHAIN] {
            let bytes = with_extra_fat_sector(fill);
            let data = read_all(&bytes, "Workbook").unwrap();
            assert_eq!(data.len(), 5000, "{fill:#X}");
        }
    }

    // Spec §9.2: defects of the DIFAT give Corrupt in `open`.
    #[test]
    fn difat_defects_are_corrupt() {
        let mut bytes = simple();
        put_u32(&mut bytes, 0x4C, 500);
        assert_corrupt(&bytes, "FAT sector outside the file");
        let mut bytes = simple();
        put_u32(&mut bytes, 0x4C, FREESECT);
        assert_corrupt(&bytes, "FAT sector free");
        let len = super::tests::len_for_fat_sectors(110);
        let mut bytes = written(&[("Workbook", len)]);
        put_u32(&mut bytes, 0x44, ENDOFCHAIN);
        assert_corrupt(&bytes, "DIFAT chain too short");
    }

    // Spec §9.2: defects of the directory chain give Corrupt in `open`.
    #[test]
    fn directory_chain_defects_are_corrupt() {
        let cases: [Case; 5] = [
            // #274: the FAT has entry 12, for a sector the file does not have.
            ("beyond the file, in the FAT", |b| {
                put_u32(b, 512 + 4, 12);
                put_u32(b, 512 + 4 * 12, ENDOFCHAIN);
            }),
            ("outside the file", |b| put_u32(b, 0x30, 500)),
            ("empty", |b| put_u32(b, 0x30, ENDOFCHAIN)),
            ("loop", |b| put_u32(b, 512 + 4, 1)),
            ("free sector", |b| put_u32(b, 512 + 4, FREESECT)),
        ];
        for (why, mutate) in cases {
            let mut bytes = simple();
            mutate(&mut bytes);
            let error = CompoundFile::open(Cursor::new(&bytes), &mut budget()).err();
            assert_eq!(error.map(|e| e.kind()), Some(ErrorKind::Corrupt), "{why}");
        }
    }

    // Spec §9.2, [MS-CFB] 2.6.1: defects met by the visit give Corrupt.
    #[test]
    fn tree_defects_are_corrupt() {
        let cases: [Case; 5] = [
            ("root type", |b| b[entry_at(0, 0x42)] = 1),
            ("child outside", |b| put_u32(b, entry_at(0, 0x4C), 50)),
            ("sibling outside", |b| put_u32(b, entry_at(1, 0x48), 4)),
            ("object type", |b| b[entry_at(1, 0x42)] = 18),
            ("unallocated", |b| b[entry_at(1, 0x42)] = 0),
        ];
        // The visit stops at the stream it looks for, so it looks for one
        // that is not there to meet every entry.
        let mut cycle = simple();
        put_u32(&mut cycle, entry_at(1, 0x44), 1);
        let cases = cases.map(|(why, mutate)| {
            let mut bytes = simple();
            mutate(&mut bytes);
            (why, bytes)
        });
        for (why, bytes) in cases.into_iter().chain([("cycle", cycle)]) {
            let error = find(&bytes, "Missing").unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{why}: {error}");
        }
    }

    // [MS-CFB] 2.6.3: version 3 ignores the high DWORD of the size.
    #[test]
    fn version_3_ignores_the_high_size_dword() {
        let mut bytes = simple();
        put_u32(&mut bytes, entry_at(1, 0x7C), 7);
        assert_eq!(find(&bytes, "Workbook").unwrap().unwrap().size, 5000);
    }

    // Spec §10.1: the DIFAT and the stack of the visit are in the Memory
    // Budget, given back on an error and after the visit.
    #[test]
    fn difat_and_stack_are_in_the_budget() {
        let len = super::tests::len_for_fat_sectors(300);
        let bytes = written(&[("Workbook", len)]);
        let mut roomy = budget();
        let mut file = CompoundFile::open(Cursor::new(&bytes), &mut roomy).unwrap();
        let difat = roomy.used();
        assert!(difat >= 4 * 300, "{difat}");
        file.find_stream("Missing", &mut roomy).unwrap();
        assert_eq!(roomy.used(), difat);
        let mut tight = budget();
        tight.reserve(tight.limit() - 1000).unwrap();
        let error = CompoundFile::open(Cursor::new(&bytes), &mut tight)
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(tight.used(), tight.limit() - 1000);
    }

    // Spec §9.2, §10.1: the sectors of the directory chain are in the
    // Memory Budget, 4 bytes each, and an entry is read without following
    // the chain again.
    #[test]
    fn the_directory_chain_is_in_the_budget() {
        // The data of each stream comes before the next directory sector:
        // the chain of 6 sectors goes on beyond the first FAT sector.
        let paths: Vec<String> = (0..20).map(|i| format!("/S{i}")).collect();
        let specs: Vec<(&str, usize)> = paths.iter().map(|path| (path.as_str(), 5000)).collect();
        let bytes = oracle(::cfb::Version::V3, &specs);
        // 2 FAT sectors in the DIFAT, 6 directory sectors.
        let cost = 4 * 2 + 4 * 6;
        let mut budget = budget();
        let source = Counted {
            bytes: Cursor::new(&bytes),
            reads: 0,
        };
        let mut file = CompoundFile::open(source, &mut budget).unwrap();
        assert_eq!(budget.used(), cost);
        let before = file.source.reads;
        file.find_stream("Missing", &mut budget).unwrap();
        // One read for each of the 20 children of the root.
        assert_eq!(file.source.reads - before, 20);
        let mut tight = self::budget();
        tight.reserve(tight.limit() - (cost - 1)).unwrap();
        let error = CompoundFile::open(Cursor::new(&bytes), &mut tight)
            .err()
            .unwrap();
        assert_eq!(error.kind(), ErrorKind::MemoryBudgetExceeded);
        assert_eq!(tight.used(), tight.limit() - (cost - 1));
    }

    /// The bytes of stream `name` in `bytes`, read to the end.
    fn read_all(bytes: &[u8], name: &str) -> Result<Vec<u8>> {
        let mut budget = budget();
        let mut file = CompoundFile::open(Cursor::new(bytes), &mut budget)?;
        let entry = file.find_stream(name, &mut budget)?.unwrap();
        let mut data = Vec::new();
        StreamReader::new(&mut file, entry)
            .read_to_end(&mut data)
            .map_err(|error| Error::carried_by(&error).unwrap())?;
        Ok(data)
    }

    // Spec §9.2: a stream is read along its chain in the FAT.
    #[test]
    fn reads_a_regular_stream() {
        use super::tests::{assert_pattern, pattern_stream};
        for len in [4096, 5000, 100_000] {
            let mut bytes = Vec::new();
            write_container(&mut bytes, vec![pattern_stream("Workbook", len, 3)]).unwrap();
            assert_pattern(&read_all(&bytes, "Workbook").unwrap(), len, 3);
        }
    }

    // Spec §9.2: a stream under 4096 bytes is read along its chain in the
    // mini FAT, inside the mini stream of the root.
    #[test]
    fn reads_a_mini_stream() {
        use super::tests::{assert_pattern, pattern_stream};
        let lens = [1, 63, 64, 65, 1000, 4095];
        let streams = lens
            .iter()
            .zip(["A", "B", "C", "D", "E", "F"])
            .map(|(&len, name)| pattern_stream(name, len, u8::try_from(len % 200).unwrap()))
            .collect();
        let mut bytes = Vec::new();
        write_container(&mut bytes, streams).unwrap();
        for (len, name) in lens.into_iter().zip(["A", "B", "C", "D", "E", "F"]) {
            let data = read_all(&bytes, name).unwrap();
            assert_pattern(&data, len, u8::try_from(len % 200).unwrap());
        }
    }

    /// A container of the `cfb` crate with streams `A` and `B` of `len`
    /// pattern bytes (seeds 1 and 2), written alternately in pieces of
    /// `piece` bytes so that their chains interleave.
    fn interleaved(version: ::cfb::Version, len: u64, piece: u64) -> Vec<u8> {
        use super::tests::pattern;
        let mut file =
            ::cfb::CompoundFile::create_with_version(version, Cursor::new(Vec::new())).unwrap();
        file.create_stream("/A").unwrap();
        file.create_stream("/B").unwrap();
        for start in (0..len).step_by(usize::try_from(piece).unwrap()) {
            for (name, seed) in [("/A", 1), ("/B", 2)] {
                let bytes: Vec<u8> = (start..(start + piece).min(len))
                    .map(|offset| pattern(seed, offset))
                    .collect();
                let mut stream = file.open_stream(name).unwrap();
                stream.seek(SeekFrom::End(0)).unwrap();
                stream.write_all(&bytes).unwrap();
            }
        }
        file.into_inner().into_inner()
    }

    // Spec §9.2: chains that jump, in versions 3 and 4.
    #[test]
    fn reads_interleaved_chains() {
        use super::tests::assert_pattern;
        for (version, len, piece) in [
            (::cfb::Version::V3, 50_000, 1000),
            (::cfb::Version::V4, 50_000, 5000),
            // Mini chains.
            (::cfb::Version::V3, 4000, 100),
            (::cfb::Version::V4, 4000, 100),
        ] {
            let bytes = interleaved(version, len, piece);
            assert_pattern(&read_all(&bytes, "A").unwrap(), len, 1);
            assert_pattern(&read_all(&bytes, "B").unwrap(), len, 2);
        }
    }

    // Spec §9.2: seeks in a mini stream, whose chain and that of the mini
    // stream are followed again from their start when going back.
    #[test]
    fn seeks_in_a_mini_stream() {
        use super::tests::pattern;
        let bytes = interleaved(::cfb::Version::V3, 4000, 100);
        let mut budget = budget();
        let mut file = CompoundFile::open(Cursor::new(&bytes), &mut budget).unwrap();
        let entry = file.find_stream("B", &mut budget).unwrap().unwrap();
        let mut stream = StreamReader::new(&mut file, entry);
        let mut byte = [0];
        for (to, at) in [
            (SeekFrom::Start(3000), 3000),
            (SeekFrom::Current(-2001), 1000),
            (SeekFrom::End(-1), 3999),
            (SeekFrom::Start(63), 63),
        ] {
            assert_eq!(stream.seek(to).unwrap(), at);
            stream.read_exact(&mut byte).unwrap();
            assert_eq!(byte[0], pattern(2, at), "{to:?}");
        }
    }

    // Spec §9.2: seeks forwards and backwards, past the end and not before
    // the start.
    #[test]
    fn seeks_in_a_stream() {
        use super::tests::pattern;
        let bytes = interleaved(::cfb::Version::V3, 50_000, 1000);
        let mut budget = budget();
        let mut file = CompoundFile::open(Cursor::new(&bytes), &mut budget).unwrap();
        let entry = file.find_stream("B", &mut budget).unwrap().unwrap();
        let mut stream = StreamReader::new(&mut file, entry);
        let mut byte = [0];
        for (to, at) in [
            (SeekFrom::Start(30_000), 30_000),
            (SeekFrom::Current(-20_001), 10_000),
            (SeekFrom::End(-1), 49_999),
            (SeekFrom::Start(511), 511),
            (SeekFrom::Current(-1), 511),
        ] {
            assert_eq!(stream.seek(to).unwrap(), at);
            stream.read_exact(&mut byte).unwrap();
            assert_eq!(byte[0], pattern(2, at), "{to:?}");
        }
        assert_eq!(stream.seek(SeekFrom::End(10)).unwrap(), 50_010);
        assert_eq!(stream.read(&mut byte).unwrap(), 0);
        let error = stream.seek(SeekFrom::Current(-50_011)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    // Spec §9.2: defects of a chain met while reading give Corrupt. In
    // `simple`, Workbook is in sectors 2 to 11 and the FAT is sector 0.
    #[test]
    fn chain_defects_are_corrupt() {
        let cases: [Case; 10] = [
            // #274: the FAT has entry 12, for a sector the file does not have.
            ("next beyond the file, in the FAT", |b| {
                put_u32(b, 512 + 4 * 5, 12);
                put_u32(b, 512 + 4 * 12, 6);
            }),
            ("start outside", |b| put_u32(b, entry_at(1, 0x74), 500)),
            ("start free", |b| put_u32(b, entry_at(1, 0x74), FREESECT)),
            ("start end of chain", |b| {
                put_u32(b, entry_at(1, 0x74), ENDOFCHAIN);
            }),
            ("next outside", |b| put_u32(b, 512 + 4 * 5, 500)),
            ("next free", |b| put_u32(b, 512 + 4 * 5, FREESECT)),
            ("next FAT sector", |b| put_u32(b, 512 + 4 * 5, FATSECT)),
            ("shorter than the size", |b| {
                put_u32(b, 512 + 4 * 5, ENDOFCHAIN);
            }),
            ("size beyond the chain", |b| {
                put_u32(b, entry_at(1, 0x78), 100_000);
            }),
            ("cycle", |b| {
                put_u32(b, 512 + 4 * 5, 2);
                put_u32(b, entry_at(1, 0x78), 100_000);
            }),
        ];
        for (why, mutate) in cases {
            let mut bytes = simple();
            mutate(&mut bytes);
            let error = read_all(&bytes, "Workbook").unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{why}: {error}");
        }
    }

    /// Sets the mini FAT entry of mini sector `sector` to `next`, in a
    /// container of the writer whose mini FAT fits one sector.
    fn put_mini_fat(bytes: &mut [u8], sector: usize, next: u32) {
        let offset = (u32_at(bytes, 0x3C) as usize + 1) * 512 + 4 * sector;
        put_u32(bytes, offset, next);
    }

    // Spec §9.2: defects of a chain in the mini FAT, or of the mini stream,
    // give Corrupt while reading, with the bounds of the mini stream. The
    // stream `Small` of 1000 bytes is mini sectors 0 to 15, entry 1.
    #[test]
    fn mini_chain_defects_are_corrupt() {
        let cases: [Case; 12] = [
            ("start outside", |b| put_u32(b, entry_at(1, 0x74), 16)),
            ("start free", |b| put_u32(b, entry_at(1, 0x74), FREESECT)),
            ("next outside", |b| put_mini_fat(b, 5, 16)),
            ("next free", |b| put_mini_fat(b, 5, FREESECT)),
            ("shorter than the size", |b| {
                put_mini_fat(b, 5, ENDOFCHAIN);
            }),
            ("size beyond the chain", |b| {
                put_u32(b, entry_at(1, 0x78), 4000);
            }),
            ("cycle", |b| {
                put_mini_fat(b, 5, 2);
                put_u32(b, entry_at(1, 0x78), 4000);
            }),
            ("mini FAT outside", |b| put_u32(b, 0x3C, 500)),
            ("mini FAT empty", |b| put_u32(b, 0x3C, ENDOFCHAIN)),
            ("mini stream outside", |b| {
                put_u32(b, entry_at(0, 0x74), 500);
            }),
            ("mini stream shorter", |b| put_u32(b, entry_at(0, 0x78), 64)),
            ("mini stream chain shorter", |b| {
                let start = u32_at(b, entry_at(0, 0x74)) as usize;
                put_u32(b, 512 + 4 * start, ENDOFCHAIN);
            }),
        ];
        for (why, mutate) in cases {
            let mut bytes = written(&[("Small", 1000)]);
            assert_eq!(read_all(&bytes, "Small").unwrap().len(), 1000);
            mutate(&mut bytes);
            let error = read_all(&bytes, "Small").unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{why}: {error}");
        }
    }

    // Spec §9.2: the data of a stream in the last partial sector of the
    // file are read as far as they go; a stream cut by the end of the file
    // is Corrupt after the bytes that are there.
    #[test]
    fn a_last_partial_sector_is_read_as_far_as_it_goes() {
        use super::tests::{assert_pattern, pattern_stream};
        let mut bytes = Vec::new();
        write_container(&mut bytes, vec![pattern_stream("Workbook", 5000, 4)]).unwrap();
        // The 120 bytes of padding go.
        bytes.truncate(bytes.len() - 120);
        assert_pattern(&read_all(&bytes, "Workbook").unwrap(), 5000, 4);
        // And 200 bytes of the stream.
        bytes.truncate(bytes.len() - 200);
        let mut budget = budget();
        let mut file = CompoundFile::open(Cursor::new(&bytes), &mut budget).unwrap();
        let entry = file.find_stream("Workbook", &mut budget).unwrap().unwrap();
        let mut stream = StreamReader::new(&mut file, entry);
        let mut data = vec![0; 4800];
        stream.read_exact(&mut data).unwrap();
        assert_pattern(&data, 4800, 4);
        let error = stream.read(&mut [0]).unwrap_err();
        let error = Error::carried_by(&error).unwrap();
        assert_eq!(error.kind(), ErrorKind::Corrupt, "{error}");
    }

    /// A source that counts its reads.
    struct Counted<'a> {
        bytes: Cursor<&'a [u8]>,
        reads: usize,
    }

    impl Read for Counted<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.reads += 1;
            self.bytes.read(buf)
        }
    }

    impl Seek for Counted<'_> {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.bytes.seek(to)
        }
    }

    // Spec §9.2: the 10 contiguous sectors of `simple` are one read, plus
    // at most one for the FAT sector.
    #[test]
    fn contiguous_sectors_are_one_read() {
        let bytes = simple();
        let mut budget = budget();
        let source = Counted {
            bytes: Cursor::new(&bytes),
            reads: 0,
        };
        let mut file = CompoundFile::open(source, &mut budget).unwrap();
        let entry = file.find_stream("Workbook", &mut budget).unwrap().unwrap();
        let before = file.source.reads;
        let mut data = vec![0; 5000];
        StreamReader::new(&mut file, entry)
            .read_exact(&mut data)
            .unwrap();
        assert!(file.source.reads - before <= 2, "{}", file.source.reads);
    }

    /// The Compound Files under `dir`, by their path.
    fn compound_files(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                compound_files(&path, found);
            } else if std::fs::read(&path).unwrap().starts_with(&CFB_SIGNATURE) {
                found.push(path);
            }
        }
    }

    /// How stream `name` read by us differs from the `cfb` crate: the same
    /// bytes, or Corrupt where the crate fails.
    fn compare_stream<R: Read + Seek, S: Read + Seek>(
        ours: &mut CompoundFile<R>,
        entry: StreamEntry,
        oracle: &mut ::cfb::CompoundFile<S>,
        name: &str,
    ) -> Option<String> {
        let mut data = Vec::new();
        let read = StreamReader::new(ours, entry)
            .read_to_end(&mut data)
            .map_err(|error| Error::carried_by(&error).unwrap());
        let mut expected = Vec::new();
        let oracle = oracle
            .open_stream(format!("/{name}"))
            .and_then(|mut stream| stream.read_to_end(&mut expected));
        match (read, oracle) {
            (Ok(_), Ok(_)) if data == expected => None,
            (Err(error), Err(_)) if error.kind() == ErrorKind::Corrupt => None,
            (read, oracle) => Some(format!(
                "{read:?} {} bytes vs {oracle:?} {} bytes",
                data.len(),
                expected.len()
            )),
        }
    }

    /// Corpus files that the `cfb` crate rejects and the reader opens, by
    /// user decision (spec §9.2).
    const OPENED_ONLY_BY_US: [&str; 7] = [
        // Byte Order 0xFEFF is ignored.
        "pr.4687.excel.badendian.xls",
        // The names of the tree are out of order, but the visit is complete.
        "agile-encrypted-excel.xlsx",
        // The broken DIFAT entry comes after the declared FAT sectors.
        "clusterfuzz-testcase-minimized-POIHSSFFuzzer-4734163573080064.xls",
        // The name of `Workbook` has an odd length: it matches no name.
        "clusterfuzz-testcase-minimized-POIHSSFFuzzer-5786329142919168.xls",
        // The broken directory entries are outside the tree of the root.
        "clusterfuzz-testcase-minimized-POIHSSFFuzzer-5889658057523200.xls",
        "clusterfuzz-testcase-minimized-POIHSSFFuzzer-6483562584932352.xls",
        "clusterfuzz-testcase-minimized-POIHSSFFuzzer-6537773940867072.xls",
    ];

    // Spec §9.2: on the corpus, every Compound File that the `cfb` crate
    // opens is opened with the same streams of interest, and the others
    // stay Corrupt. Runs only when `cargo xtask corpus fetch` has filled
    // `corpus/files/`.
    #[test]
    fn the_corpus_opens_as_with_the_cfb_crate() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus/files");
        if !root.is_dir() {
            return;
        }
        let mut paths = Vec::new();
        compound_files(&root, &mut paths);
        assert!(paths.len() > 500, "{}", paths.len());
        let mut differences = Vec::new();
        // Streams read, regular and mini.
        let mut read = [0, 0];
        for path in &paths {
            let bytes = std::fs::read(path).unwrap();
            let name = path.file_name().unwrap().to_str().unwrap();
            let mut budget = budget();
            let ours = CompoundFile::open(Cursor::new(&bytes), &mut budget);
            let oracle = ::cfb::CompoundFile::open(Cursor::new(&bytes));
            match (ours, oracle) {
                (Ok(mut ours), Ok(mut oracle)) => {
                    for stream in [
                        "Workbook",
                        "Book",
                        "EncryptionInfo",
                        "\u{5}SummaryInformation",
                        "\u{5}DocumentSummaryInformation",
                    ] {
                        let expected = oracle
                            .entry(format!("/{stream}"))
                            .ok()
                            .filter(::cfb::Entry::is_stream)
                            .map(|entry| entry.len());
                        let found = ours
                            .find_stream(stream, &mut budget)
                            .map(|entry| entry.map(|entry| entry.size));
                        if found.as_ref().ok() != Some(&expected) {
                            differences.push(format!("{name} {stream}: {found:?} vs {expected:?}"));
                        }
                        if let Ok(Some(entry)) = ours.find_stream(stream, &mut budget) {
                            read[usize::from(entry.size < u64::from(MINI_CUTOFF))] += 1;
                            if let Some(difference) =
                                compare_stream(&mut ours, entry, &mut oracle, stream)
                            {
                                differences.push(format!("{name} {stream}: {difference}"));
                            }
                        }
                    }
                }
                // A defect of the directory outside the path of `open` comes
                // out when the visit meets it, still before reading.
                (Ok(mut ours), Err(error)) if !OPENED_ONLY_BY_US.contains(&name) => {
                    let corrupt = ["EncryptionInfo", "Workbook", "Book"].iter().any(|stream| {
                        ours.find_stream(stream, &mut budget)
                            .is_err_and(|e| e.kind() == ErrorKind::Corrupt)
                    });
                    if !corrupt {
                        differences.push(format!("{name}: opened, cfb says {error}"));
                    }
                }
                (Err(error), Ok(_)) => differences.push(format!("{name}: {error}")),
                (Err(error), _) if error.kind() != ErrorKind::Corrupt => {
                    differences.push(format!("{name}: {error}"));
                }
                (Err(_), Err(_)) if OPENED_ONLY_BY_US.contains(&name) => {
                    differences.push(format!("{name}: not opened"));
                }
                _ => {}
            }
        }
        assert!(differences.is_empty(), "{differences:#?}");
        assert!(read[0] > 400 && read[1] > 400, "{read:?} streams read");
        let sha512 = paths
            .iter()
            .find(|path| path.ends_with("encryptSHA512.xlsx"))
            .unwrap();
        // #274: its FAT uses sectors beyond the end of the file.
        let info = find(&std::fs::read(sha512).unwrap(), "EncryptionInfo").unwrap();
        assert!(info.is_some());
    }
}
