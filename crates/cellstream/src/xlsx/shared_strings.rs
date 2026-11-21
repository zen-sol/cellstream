//! The Shared Strings Table of xlsx when reading ([ECMA-376-1] §18.4.9 sst,
//! §18.4.8 si; spec §9.1, §10.2): loaded into the string store at the first
//! Cell that uses it, kept until the Reader closes.

use std::borrow::Cow;
use std::io::{BufRead, BufReader, Read, Seek};
use std::path::PathBuf;

use super::package::MAIN_NS;
use super::sst::decode_xstring;
use crate::memory::MemoryBudget;
use crate::string_store::StringStore;
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{Error, ErrorKind, Location, Result};

/// The Shared Strings Table, loaded on demand.
pub(super) struct SharedStrings {
    /// The part, none when the Workbook has no Shared Strings Table.
    part: Option<String>,
    temp_dir: PathBuf,
    store: Option<StringStore>,
}

impl SharedStrings {
    /// The Shared Strings Table at `part`, not loaded yet; it spills to
    /// `temp_dir`.
    pub(super) fn new(part: Option<String>, temp_dir: PathBuf) -> Self {
        Self {
            part,
            temp_dir,
            store: None,
        }
    }

    /// The string at `index`, loading the table the first time (spec
    /// §10.2).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Corrupt`] for an index past the table, a missing table
    /// (spec §9.1) or one that is not well formed;
    /// [`ErrorKind::MemoryBudgetExceeded`] if a string does not fit;
    /// [`ErrorKind::Io`] if reading fails.
    pub(super) fn get<R: Read + Seek>(
        &mut self,
        index: u32,
        zip: &mut ZipSource<R>,
        budget: &mut MemoryBudget,
    ) -> Result<Cow<'_, str>> {
        let store = match &mut self.store {
            Some(store) => store,
            store @ None => {
                let mut loaded = StringStore::new(&self.temp_dir);
                if let Some(part) = &self.part {
                    load(zip, part, &mut loaded, budget)?;
                }
                store.insert(loaded)
            }
        };
        store.get(index)
    }
}

/// Reads the part `part` into `store`; a missing part leaves it empty.
fn load<R: Read + Seek>(
    zip: &mut ZipSource<R>,
    part: &str,
    store: &mut StringStore,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let Some(entry) = zip.entry(part)? else {
        return Ok(());
    };
    let mut xml = XmlReader::new(BufReader::new(entry), part);
    let mut text = String::new();
    let mut reserved = 0;
    let read = parse(&mut xml, part, store, &mut text, &mut reserved, budget);
    xml.release(budget);
    budget.release(reserved);
    read.map_err(|error| {
        if error.location().part().is_some() {
            error
        } else {
            error.with_location(Location::default().with_part(part))
        }
    })
}

fn parse<B: BufRead>(
    xml: &mut XmlReader<B>,
    part: &str,
    store: &mut StringStore,
    text: &mut String,
    reserved: &mut usize,
    budget: &mut MemoryBudget,
) -> Result<()> {
    let mut depth = 0_usize;
    // Inside a `<t>` that counts, and inside `<rPh>`.
    let mut in_si = false;
    let mut in_t = false;
    let mut in_phonetic = false;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                match depth {
                    1 if !element.is(MAIN_NS, "sst") => {
                        return Err(Error::new(
                            ErrorKind::Corrupt,
                            "the xlsx is broken: the root is not sst",
                        )
                        .with_location(Location::default().with_part(part)));
                    }
                    2 if element.is(MAIN_NS, "si") => {
                        in_si = true;
                        text.clear();
                    }
                    // [ECMA-376-1] §18.4.12 t, §18.4.4 r; §18.4.6 rPh is a
                    // phonetic guide, not part of the text (spec §9.1).
                    3 if element.is(MAIN_NS, "rPh") => in_phonetic = true,
                    3 | 4 if element.is(MAIN_NS, "t") && !in_phonetic => in_t = true,
                    _ => {}
                }
            }
            XmlEvent::Text(piece) => {
                if in_si && in_t {
                    let need = text.len().saturating_add(piece.len());
                    if need > *reserved {
                        let grown = need.max(reserved.saturating_mul(2));
                        budget.reserve(grown - *reserved)?;
                        *reserved = grown;
                        text.reserve(grown.saturating_sub(text.len()));
                    }
                    text.push_str(&piece);
                }
            }
            XmlEvent::End => {
                match depth {
                    2 if in_si => {
                        in_si = false;
                        store.push(&decode_xstring(text), budget)?;
                    }
                    3 => {
                        in_phonetic = false;
                        in_t = false;
                    }
                    4 => in_t = false,
                    _ => {}
                }
                depth = depth.saturating_sub(1);
            }
            XmlEvent::Eof => return Ok(()),
            XmlEvent::Other => {}
        }
    }
}
