//! The Document Properties that the Editor changes and takes away in an xls
//! (spec §5.6, §9.6; #889 12.8r): the two property set streams of
//! [MS-OLEPS], over the fixtures that Excel saved.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::{Cursor, Read, Write};

use cellstream::{
    DocumentProperties, EditOptions, Editor, ErrorKind, Format, PropertyValue, Result, SaveOptions,
    Timestamp, WriteOptions, Writer,
};

use crate::editor::files::fixture;
use crate::helpers::open;

type Edited = Editor<Cursor<Vec<u8>>>;

const SUMMARY: &str = "\u{5}SummaryInformation";
const DOCUMENT: &str = "\u{5}DocumentSummaryInformation";

fn saved(name: &str) -> Vec<u8> {
    fs::read(fixture(&format!("{name}.xls"))).unwrap()
}

/// `file` after `change`.
fn save(file: Vec<u8>, change: impl FnOnce(&mut Edited) -> Result<()>) -> Result<Vec<u8>> {
    let mut editor = Editor::open(Cursor::new(file), EditOptions::default())?;
    change(&mut editor)?;
    editor.save(Vec::new(), SaveOptions::default())
}

fn set(file: Vec<u8>, properties: DocumentProperties) -> Vec<u8> {
    save(file, |editor| editor.set_properties(properties)).unwrap()
}

fn properties(file: &[u8]) -> DocumentProperties {
    open(file.to_vec()).properties().unwrap()
}

fn titled(title: &str) -> DocumentProperties {
    let mut properties = DocumentProperties::default();
    properties.title = Some(title.into());
    properties
}

fn custom(entries: &[(&str, PropertyValue)]) -> DocumentProperties {
    let mut properties = DocumentProperties::default();
    properties.custom = entries
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.clone()))
        .collect();
    properties
}

fn text(value: &str) -> PropertyValue {
    PropertyValue::String(value.into())
}

/// An xls written without any property, so without the two streams.
fn bare() -> Vec<u8> {
    let options = WriteOptions::default();
    let mut writer = Writer::create(Cursor::new(Vec::new()), Format::Xls, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.finish().unwrap().into_inner()
}

/// The stream `name` of the Compound File `file`, empty without it.
fn stream(file: &[u8], name: &str) -> Vec<u8> {
    let mut compound = cfb::CompoundFile::open(Cursor::new(file)).unwrap();
    let mut bytes = Vec::new();
    if compound.is_stream(name) {
        let mut stream = compound.open_stream(name).unwrap();
        stream.read_to_end(&mut bytes).unwrap();
    }
    bytes
}

/// `file` with the stream `name` as `bytes`.
fn with_stream(file: Vec<u8>, name: &str, bytes: &[u8]) -> Vec<u8> {
    let mut compound = cfb::CompoundFile::open(Cursor::new(file)).unwrap();
    compound
        .create_stream(name)
        .unwrap()
        .write_all(bytes)
        .unwrap();
    compound.flush().unwrap();
    compound.into_inner().into_inner()
}

fn u32_at(bytes: &[u8], at: usize) -> usize {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize
}

/// The properties of the property set `set` of `bytes`, each with its
/// identifier and the bytes from its value to the next one.
fn values(bytes: &[u8], set: usize) -> Vec<(usize, Vec<u8>)> {
    let start = u32_at(bytes, 28 + 20 * set + 16);
    let body = &bytes[start..start + u32_at(bytes, start)];
    let pairs: Vec<(usize, usize)> = (0..u32_at(body, 4))
        .map(|pair| (u32_at(body, 8 + 8 * pair), u32_at(body, 12 + 8 * pair)))
        .collect();
    pairs
        .iter()
        .map(|&(id, at)| {
            let next = pairs.iter().map(|&(_, other)| other).filter(|&o| o > at);
            (id, body[at..next.min().unwrap_or(body.len())].to_vec())
        })
        .collect()
}

/// The code page of the property set `set` of `bytes`.
fn code_page(bytes: &[u8], set: usize) -> u16 {
    let values = values(bytes, set);
    let (_, value) = values.iter().find(|(id, _)| *id == 1).unwrap();
    u16::from_le_bytes([value[4], value[5]])
}

/// The names of the streams of `file`, each with its bytes, but `changed`.
fn others(file: &[u8], changed: &[&str]) -> Vec<(String, Vec<u8>)> {
    let compound = cfb::CompoundFile::open(Cursor::new(file)).unwrap();
    let names: Vec<String> = compound
        .walk()
        .filter(cfb::Entry::is_stream)
        .map(|entry| entry.path().to_string_lossy().replace('\\', "/"))
        .filter(|path| !changed.contains(&path.trim_start_matches('/')))
        .collect();
    names
        .into_iter()
        .map(|path| (path.clone(), stream(file, &path)))
        .collect()
}

#[test]
fn only_the_properties_given_change() {
    let file = saved("office-properties");
    let mut given = titled("New <title>");
    given.company = Some(String::new());
    given.modified = Some(Timestamp::from_unix_seconds(0));
    let edited = set(file.clone(), given);

    let mut expected = properties(&file);
    expected.title = Some("New <title>".into());
    expected.company = Some(String::new());
    expected.modified = Some(Timestamp::from_unix_seconds(0));
    assert_eq!(properties(&edited), expected);
    let changed = [SUMMARY, DOCUMENT];
    assert_eq!(others(&file, &changed), others(&edited, &changed));
    // What is not a Document Property stays byte for byte, such as the name of
    // the application and the list of the Sheets.
    for (name, ids) in [(SUMMARY, [0x12, 0x13]), (DOCUMENT, [0xC, 0xD])] {
        let kept = |file: &[u8]| {
            let mut values = values(&stream(file, name), 0);
            values.retain(|(id, _)| ids.contains(id));
            // A value that was not aligned is padded.
            for (_, value) in &mut values {
                value.resize(value.len().div_ceil(4) * 4, 0);
            }
            values.sort();
            values
        };
        assert_eq!(kept(&file), kept(&edited), "{name}");
    }
}

#[test]
fn custom_properties_change_one_by_one_by_name() {
    let file = saved("custom-properties");
    let before = properties(&file).custom;
    let first = before[1].0.to_uppercase();
    let given = custom(&[
        (&first, text("replaced")),
        ("New", PropertyValue::Bool(false)),
    ]);
    let edited = set(file.clone(), given);

    let mut expected = before;
    expected[1] = (first, text("replaced"));
    expected.push(("New".into(), PropertyValue::Bool(false)));
    assert_eq!(properties(&edited).custom, expected);
}

#[test]
fn a_text_that_the_code_page_does_not_hold_moves_the_set_to_utf_8() {
    let file = saved("office-properties");
    assert_eq!(code_page(&stream(&file, SUMMARY), 0), 1252);
    let edited = set(file.clone(), titled("標題"));
    assert_eq!(code_page(&stream(&edited, SUMMARY), 0), 65001);
    let mut expected = properties(&file);
    expected.title = Some("標題".into());
    assert_eq!(properties(&edited), expected);

    // Also the texts of the file that stay, with letters outside ASCII.
    let mut latin = titled("Città");
    latin.author = Some("Zoë".into());
    let file = set(saved("office-properties"), latin);
    assert_eq!(code_page(&stream(&file, SUMMARY), 0), 1252);
    let edited = set(file, custom(&[("a", text("b"))]));
    let edited = set(edited, {
        let mut given = DocumentProperties::default();
        given.subject = Some("標題".into());
        given
    });
    let read = properties(&edited);
    assert_eq!(read.title.as_deref(), Some("Città"));
    assert_eq!(read.author.as_deref(), Some("Zoë"));
    assert_eq!(read.subject.as_deref(), Some("標題"));
}

#[test]
fn clear_takes_every_property_and_leaves_the_rest() {
    for name in ["custom-properties", "office-properties", "properties"] {
        let file = saved(name);
        let edited = save(file.clone(), Editor::clear_properties).unwrap();
        assert_eq!(properties(&edited), DocumentProperties::default(), "{name}");
        let kept = values(&stream(&edited, SUMMARY), 0);
        assert!(kept.iter().any(|(id, _)| *id == 0x12), "{name}");
        assert_eq!(u32_at(&stream(&edited, DOCUMENT), 24), 1, "{name}");
    }
}

#[test]
fn clear_then_set_and_two_calls() {
    let edited = save(saved("custom-properties"), |editor| {
        editor.set_properties(titled("dropped"))?;
        editor.clear_properties()?;
        editor.set_properties(custom(&[("Only", text("one"))]))?;
        editor.set_properties(titled("kept"))
    })
    .unwrap();
    let mut expected = titled("kept");
    expected.custom = vec![("Only".into(), text("one"))];
    assert_eq!(properties(&edited), expected);
}

#[test]
fn a_missing_stream_is_made() {
    let mut given = titled("T");
    given.manager = Some("M".into());
    given.created = Some(Timestamp::from_unix_seconds(0));
    given.custom = vec![("C".into(), PropertyValue::Number(1.5))];
    let edited = set(bare(), given.clone());
    assert_eq!(properties(&edited), given);

    // Custom properties alone have the first set before theirs.
    let given = custom(&[("C", text("é"))]);
    let edited = set(bare(), given.clone());
    assert_eq!(properties(&edited), given);
    assert_eq!(u32_at(&stream(&edited, DOCUMENT), 24), 2);
    assert_eq!(stream(&edited, SUMMARY), [] as [u8; 0]);

    let cleared = save(bare(), Editor::clear_properties).unwrap();
    assert_eq!(stream(&cleared, SUMMARY), [] as [u8; 0]);
    assert_eq!(stream(&cleared, DOCUMENT), [] as [u8; 0]);
}

#[test]
fn a_stream_that_cannot_be_read_stops_only_its_own_change() {
    let broken = with_stream(saved("office-properties"), SUMMARY, b"broken");
    let error = save(broken.clone(), |e| e.set_properties(titled("T"))).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt);
    let edited = set(broken, custom(&[("a", text("b"))]));
    assert_eq!(stream(&edited, SUMMARY), b"broken");
}

#[test]
fn a_value_past_its_property_set_goes() {
    // As in the xls of some generators, where the Reader gives `None`.
    let file = saved("office-properties");
    let mut summary = stream(&file, SUMMARY);
    let body = u32_at(&summary, 44);
    // The offset of the second property, the author.
    summary[body + 20..body + 24].copy_from_slice(&5000_u32.to_le_bytes());
    let file = with_stream(file, SUMMARY, &summary);
    assert_eq!(properties(&file).author, None);
    let edited = set(file.clone(), titled("T"));
    let mut expected = properties(&file);
    expected.title = Some("T".into());
    assert_eq!(properties(&edited), expected);
}

#[test]
fn an_invalid_value_changes_nothing() {
    let file = saved("office-properties");
    let edited = save(file.clone(), |editor| {
        let given = custom(&[("", text("x"))]);
        let error = editor.set_properties(given).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue);
        Ok(())
    })
    .unwrap();
    assert_eq!(others(&file, &[]), others(&edited, &[]));
}
