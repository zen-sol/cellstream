//! The Shared Strings Table of xls when reading ([MS-XLS] 2.4.265 SST;
//! spec §9.2, §10.2): loaded in one pass into the string store at the first
//! string asked, kept until the Reader closes.

use std::borrow::Cow;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

use super::record::kind;
use super::records::{Records, broken};
use super::strings::xl_unicode_rich_extended_string;
use crate::Result;
use crate::memory::MemoryBudget;
use crate::string_store::StringStore;

/// The Shared Strings Table, loaded on demand.
pub(super) struct StringTable {
    /// The stream position of the SST record, none without one.
    position: Option<u64>,
    temp_dir: PathBuf,
    store: Option<StringStore>,
}

impl StringTable {
    /// The table of the SST record at `position`, not loaded yet; it spills
    /// to `temp_dir`.
    pub(super) fn new(position: Option<u64>, temp_dir: PathBuf) -> Self {
        Self {
            position,
            temp_dir,
            store: None,
        }
    }

    /// The directory of the temporary files of the Reader.
    pub(super) fn temp_dir(&self) -> &Path {
        &self.temp_dir
    }

    /// The string at `index`, loading the table the first time from
    /// `records`, which come back where they were (spec §10.2).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`](crate::ErrorKind::Corrupt) for an index past
    /// the table, a missing table or one that cannot be read;
    /// [`ErrorKind::MemoryBudgetExceeded`](crate::ErrorKind::MemoryBudgetExceeded)
    /// if a string does not fit; [`ErrorKind::Io`](crate::ErrorKind::Io) if
    /// reading fails.
    pub(super) fn get<R: Read + Seek>(
        &mut self,
        index: u32,
        records: &mut Records<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Cow<'_, str>> {
        let store = match &mut self.store {
            Some(store) => store,
            store @ None => {
                let mut loaded = StringStore::new(&self.temp_dir);
                if let Some(position) = self.position {
                    let mark = records.mark();
                    let read = load(records, position, &mut loaded, budget);
                    records.restore(&mark)?;
                    read?;
                }
                store.insert(loaded)
            }
        };
        store.get(index, budget)
    }
}

/// Reads the SST record at `position` and its Continue records into
/// `store`, up to the end of their data: `cstTotal` and `cstUnique` are
/// not trusted (spec §2, principle 3).
fn load<R: Read + Seek>(
    records: &mut Records<R>,
    position: u64,
    store: &mut StringStore,
    budget: &mut MemoryBudget,
) -> Result<()> {
    records.seek(position)?;
    if records.next()? != Some(kind::SST) {
        return Err(broken(
            "the Shared Strings Table is not where the Globals say",
        ));
    }
    let mut counts = [0; 8];
    records.read(&mut counts)?;
    while records.left() > 0 || records.next_fragment()? {
        let text = xl_unicode_rich_extended_string(records, budget)?;
        store.push(&text, budget)?;
    }
    Ok(())
}
