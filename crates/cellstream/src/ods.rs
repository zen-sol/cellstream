//! ods: `OpenDocument` spreadsheets in an ODF package (ODF 1.4 Parts 2–4;
//! spec §9.3).

mod reader;

pub use self::reader::Reader;
use crate::{Error, ErrorKind, Location};

/// The [`ErrorKind::Corrupt`] error of the part `part`, for `why`.
fn corrupt(part: &str, why: &str) -> Error {
    Error::new(ErrorKind::Corrupt, format!("the ods is broken: {why}"))
        .with_location(Location::default().with_part(part))
}
