//! Streaming Read of ods: the package (ODF 1.4 Part 2 §3) and `content.xml`
//! (ODF 1.4 Part 3; spec §9.3).

use std::fmt;
use std::io::{BufRead, BufReader, Read, Seek};

use super::corrupt;
use crate::memory::MemoryBudget;
use crate::xml_reader::{XmlEvent, XmlReader};
use crate::zip_source::ZipSource;
use crate::{Error, ErrorKind, Format, ReadOptions, Result};

/// Streaming Read of an ods Workbook, one Sheet at a time.
///
/// # Examples
///
/// ```
/// use std::fs::File;
///
/// use cellstream::ReadOptions;
///
/// fn open(file: File) -> cellstream::Result<cellstream::ods::Reader<File>> {
///     cellstream::ods::Reader::open(file, ReadOptions::default())
/// }
/// # let _ = open;
/// ```
pub struct Reader<R> {
    #[expect(dead_code, reason = "read by select_sheet and next_row (6.10b, 6.12)")]
    zip: ZipSource<R>,
    #[expect(dead_code, reason = "read by select_sheet and next_row (6.10b, 6.12)")]
    budget: MemoryBudget,
}

impl<R> fmt::Debug for Reader<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ods::Reader").finish_non_exhaustive()
    }
}

impl<R: Read + Seek> Reader<R> {
    /// Opens the ods Workbook in `source`.
    ///
    /// # Errors
    ///
    /// - [`ErrorKind::Usage`] for a Memory Budget below 1 MiB, or a format
    ///   other than ods declared in `options`;
    /// - [`ErrorKind::UnsupportedFormat`] for a package whose mimetype is
    ///   not a spreadsheet or a spreadsheet template, or without one;
    /// - [`ErrorKind::Corrupt`] for a ZIP that cannot be read;
    /// - [`ErrorKind::Io`] if reading the source fails.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the signature of spec §6, like xlsx::Reader::open"
    )]
    pub fn open(source: R, options: ReadOptions) -> Result<Self> {
        let mut budget = MemoryBudget::new(options.memory_budget)?;
        Format::Ods.check_declared(options.format)?;
        let mut zip = ZipSource::new(source)?;
        check_mimetype(&mut zip)?;
        check_manifest(&mut zip, &mut budget)?;
        // ODF 1.4 Part 3 §2.2: a spreadsheet has its cells in `content.xml`.
        if !zip.has(CONTENT) {
            return Err(corrupt(CONTENT, "the part is missing"));
        }
        Ok(Self { zip, budget })
    }
}

/// The part with the body of the document (ODF 1.4 Part 3 §3.1.3.2).
const CONTENT: &str = "content.xml";

/// The manifest of the package (ODF 1.4 Part 2 §3.2).
const MANIFEST: &str = "META-INF/manifest.xml";
/// The namespace of the manifest (ODF 1.4 Part 2 §4).
const MANIFEST_NS: &str = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";

/// The mimetypes of the documents read as ods (spec §9.3, Q2): a
/// spreadsheet and a spreadsheet template (ODF 1.4 Part 2 §3.3, Part 3
/// Appendix C).
const MIMETYPES: [&str; 2] = [
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/vnd.oasis.opendocument.spreadsheet-template",
];

/// Checks that the `mimetype` file of the package (ODF 1.4 Part 2 §3.3)
/// names a spreadsheet.
///
/// # Errors
///
/// [`ErrorKind::UnsupportedFormat`] for another mimetype or none,
/// [`ErrorKind::Corrupt`] for an entry that cannot be read,
/// [`ErrorKind::Io`] if reading fails.
fn check_mimetype<R: Read + Seek>(zip: &mut ZipSource<R>) -> Result<()> {
    let longest = MIMETYPES.iter().map(|mimetype| mimetype.len()).max();
    let mut found = Vec::new();
    if let Some(entry) = zip.entry("mimetype")? {
        // One byte past the longest is enough to tell a longer one apart.
        let limit = longest.unwrap_or_default() as u64 + 1;
        entry.take(limit).read_to_end(&mut found).map_err(|error| {
            Error::carried_by(&error)
                .unwrap_or_else(|| Error::io("cannot read the mimetype of the ods", error))
        })?;
    }
    if MIMETYPES
        .iter()
        .any(|mimetype| mimetype.as_bytes() == found.as_slice())
    {
        Ok(())
    } else {
        Err(Error::new(
            ErrorKind::UnsupportedFormat,
            "the mimetype of the package is not an OpenDocument spreadsheet",
        ))
    }
}

/// Checks that no entry of the package is encrypted, from the manifest
/// (ODF 1.4 Part 2 §3.4, §4.4); a package without one reads (spec §9.3,
/// user decision in 6.10).
///
/// # Errors
///
/// [`ErrorKind::Encrypted`] for a file entry with `encryption-data`,
/// [`ErrorKind::Corrupt`] for a manifest that is not well formed,
/// [`ErrorKind::MemoryBudgetExceeded`] for an XML event that does not fit,
/// [`ErrorKind::Io`] if reading fails.
fn check_manifest<R: Read + Seek>(zip: &mut ZipSource<R>, budget: &mut MemoryBudget) -> Result<()> {
    let Some(entry) = zip.entry(MANIFEST)? else {
        return Ok(());
    };
    let mut xml = XmlReader::new(BufReader::new(entry), MANIFEST);
    let read = find_encryption(&mut xml, budget);
    xml.release(budget);
    read
}

fn find_encryption<B: BufRead>(xml: &mut XmlReader<B>, budget: &mut MemoryBudget) -> Result<()> {
    let mut depth = 0_usize;
    loop {
        match xml.next(budget)? {
            XmlEvent::Start(element) => {
                depth += 1;
                if depth == 1 && !element.is(MANIFEST_NS, "manifest") {
                    return Err(corrupt(MANIFEST, "the root is not manifest"));
                }
                if element.is(MANIFEST_NS, "encryption-data") {
                    return Err(Error::new(
                        ErrorKind::Encrypted,
                        "the ods is encrypted: reading it needs the password",
                    ));
                }
            }
            XmlEvent::End => depth = depth.saturating_sub(1),
            XmlEvent::Eof => return Ok(()),
            XmlEvent::Text(_) | XmlEvent::Other => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    use super::*;
    use crate::ReadOptions;

    const SPREADSHEET: &str = "application/vnd.oasis.opendocument.spreadsheet";

    fn zip(parts: &[(&str, &str)]) -> Cursor<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in parts {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        let mut file = zip.finish().unwrap();
        file.set_position(0);
        file
    }

    const CONTENT: &str = r#"<office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"><office:body><office:spreadsheet/></office:body></office:document-content>"#;

    /// A package with the mimetype `mimetype` and `content.xml`.
    fn package(mimetype: &str) -> Cursor<Vec<u8>> {
        zip(&[("mimetype", mimetype), ("content.xml", CONTENT)])
    }

    fn open(source: Cursor<Vec<u8>>) -> crate::Result<Reader<Cursor<Vec<u8>>>> {
        Reader::open(source, ReadOptions::default())
    }

    // ODF 1.4 Part 2 §3.3; spec §9.3 (Q2): the mimetype decides, and a
    // template reads as a spreadsheet.
    #[test]
    fn spreadsheets_and_templates_open() {
        open(package(SPREADSHEET)).unwrap();
        open(package(
            "application/vnd.oasis.opendocument.spreadsheet-template",
        ))
        .unwrap();
    }

    fn open_error(source: Cursor<Vec<u8>>) -> crate::Error {
        open(source).err().unwrap()
    }

    // ODF 1.4 Part 2 §3.3; spec §9.3 (Q2): another document, a mimetype
    // that differs at all, or none, is not an ods.
    #[test]
    fn other_mimetypes_are_unsupported() {
        for mimetype in [
            "application/vnd.oasis.opendocument.text",
            "application/vnd.oasis.opendocument.spreadsheetx",
            "application/vnd.oasis.opendocument.spreadsheet\n",
            " application/vnd.oasis.opendocument.spreadsheet",
            "APPLICATION/VND.OASIS.OPENDOCUMENT.SPREADSHEET",
            "",
        ] {
            let error = open_error(package(mimetype));
            assert_eq!(error.kind(), ErrorKind::UnsupportedFormat, "{mimetype:?}");
        }
        let error = open_error(zip(&[("content.xml", CONTENT)]));
        assert_eq!(error.kind(), ErrorKind::UnsupportedFormat);
    }

    // Spec §9.3 (Q2): the cells are in `content.xml` (ODF 1.4 Part 3 §2.2).
    #[test]
    fn a_package_without_content_is_corrupt() {
        let error = open_error(zip(&[("mimetype", SPREADSHEET)]));
        assert_eq!(error.kind(), ErrorKind::Corrupt);
        assert_eq!(error.location().part(), Some("content.xml"));
    }

    /// A manifest with the file entries `entries` (ODF 1.4 Part 2 §4).
    fn manifest(entries: &str) -> String {
        format!(
            r#"<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" manifest:version="1.4"><manifest:file-entry manifest:full-path="/" manifest:media-type="{SPREADSHEET}"/>{entries}</manifest:manifest>"#
        )
    }

    /// A file entry for `path`, encrypted as LibreOffice does (ODF 1.4 Part
    /// 2 §4.4).
    fn encrypted(path: &str) -> String {
        format!(
            r#"<manifest:file-entry manifest:full-path="{path}" manifest:media-type="text/xml" manifest:size="1000"><manifest:encryption-data manifest:checksum-type="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0#sha256-1k" manifest:checksum="AAAA"><manifest:algorithm manifest:algorithm-name="http://www.w3.org/2001/04/xmlenc#aes256-cbc" manifest:initialisation-vector="AAAA"/><manifest:start-key-generation manifest:start-key-generation-name="http://www.w3.org/2000/09/xmldsig#sha256" manifest:key-size="32"/><manifest:key-derivation manifest:key-derivation-name="PBKDF2" manifest:key-size="32" manifest:iteration-count="100000" manifest:salt="AAAA"/></manifest:encryption-data></manifest:file-entry>"#
        )
    }

    // ODF 1.4 Part 2 §3.4, §4.4; spec §9.3 (Q3, user decision in 6.10):
    // `encryption-data` on any file entry, also the single entry of a whole
    // encrypted package without `content.xml`, is an encrypted Workbook.
    #[test]
    fn encrypted_entries_are_encrypted_when_opening() {
        let plain = r#"<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>"#;
        let cases = [
            (encrypted("content.xml"), true),
            (encrypted("styles.xml"), true),
            (encrypted("Pictures/1.png"), true),
            (encrypted("encrypted-package"), false),
        ];
        for (entry, with_content) in cases {
            let manifest = manifest(&format!("{plain}{entry}"));
            let mut parts = vec![
                ("mimetype", SPREADSHEET),
                ("META-INF/manifest.xml", manifest.as_str()),
            ];
            if with_content {
                parts.push(("content.xml", CONTENT));
            }
            let error = open_error(zip(&parts));
            assert_eq!(error.kind(), ErrorKind::Encrypted, "{entry}");
        }
        let manifest = manifest(plain);
        open(zip(&[
            ("mimetype", SPREADSHEET),
            ("META-INF/manifest.xml", &manifest),
            ("content.xml", CONTENT),
        ]))
        .unwrap();
    }

    // ODF 1.4 Part 2 §3.2 asks for the manifest; spec §9.3 (user decision
    // in 6.10): without it the package still reads, but one that is not
    // well formed is broken.
    #[test]
    fn a_missing_manifest_reads_and_a_broken_one_is_corrupt() {
        open(package(SPREADSHEET)).unwrap();
        for broken in ["<manifest:manifest", "<a/><b/>", "<x:manifest/>"] {
            let error = open_error(zip(&[
                ("mimetype", SPREADSHEET),
                ("META-INF/manifest.xml", broken),
                ("content.xml", CONTENT),
            ]));
            assert_eq!(error.kind(), ErrorKind::Corrupt, "{broken}");
            assert_eq!(error.location().part(), Some("META-INF/manifest.xml"));
        }
    }

    // Spec §6: ods::Reader::open reads only ods.
    #[test]
    fn another_declared_format_is_a_usage_error() {
        let options = ReadOptions::default().format(crate::Format::Xlsx);
        let error = Reader::open(package(SPREADSHEET), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
    }

    // The packages of Excel and of LibreOffice open.
    #[test]
    fn excel_and_libreoffice_packages_open() {
        let files = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/files");
        let mut opened = 0;
        for folder in ["excel", "libreoffice"] {
            for entry in std::fs::read_dir(format!("{files}/{folder}")).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_some_and(|extension| extension == "ods") {
                    let file = std::fs::File::open(&path).unwrap();
                    Reader::open(file, ReadOptions::default())
                        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
                    opened += 1;
                }
            }
        }
        assert!(opened > 30, "{opened}");
    }
}
