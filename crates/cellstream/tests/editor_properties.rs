//! The Document Properties that the Editor changes and takes away in an xlsx
//! (spec §5.6, §9.6; #889 12.8d), over the fixtures that Excel saved.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::Cursor;

use cellstream::{
    DocumentProperties, EditOptions, Editor, ErrorKind, Format, PropertyValue, Result, SaveOptions,
    Timestamp, WriteOptions, Writer,
};

use crate::editor::files::fixture;
use crate::editor::{changed_part, raw, same};
use crate::helpers::{open, part};

type Edited = Editor<Cursor<Vec<u8>>>;

fn saved(name: &str) -> Vec<u8> {
    fs::read(fixture(&format!("{name}.xlsx"))).unwrap()
}

/// `file` after `change`.
fn save(file: Vec<u8>, change: impl FnOnce(&mut Edited) -> Result<()>) -> Vec<u8> {
    let mut editor = Editor::open(Cursor::new(file), EditOptions::default()).unwrap();
    change(&mut editor).unwrap();
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

fn properties(file: &[u8]) -> DocumentProperties {
    open(file.to_vec()).properties().unwrap()
}

fn set(file: Vec<u8>, properties: DocumentProperties) -> Vec<u8> {
    save(file, |editor| editor.set_properties(properties))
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

/// The default xlsx, which has no part of the properties.
fn bare() -> Vec<u8> {
    let mut writer = Writer::create(Vec::new(), Format::Xlsx, WriteOptions::default()).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.finish().unwrap()
}

fn names(file: &[u8]) -> Vec<String> {
    let names = raw(file).into_iter().map(|entry| entry.0);
    names.map(|name| String::from_utf8(name).unwrap()).collect()
}

#[test]
fn only_the_properties_given_change() {
    let file = saved("office-properties");
    let mut given = titled("New <title> & \"more\"");
    given.company = Some(String::new());
    given.modified = Some(Timestamp::from_unix_seconds(0));
    let edited = set(file.clone(), given);

    let mut expected = properties(&file);
    expected.title = Some("New <title> & \"more\"".into());
    expected.company = Some(String::new());
    expected.modified = Some(Timestamp::from_unix_seconds(0));
    assert_eq!(properties(&edited), expected);
    assert!(part(&edited, "docProps/app.xml").contains("<Application>Microsoft Excel"));
    // The parts that hold none of the properties stay as they were.
    let same_entries = |entry: &crate::editor::RawEntry| !entry.0.starts_with(b"docProps/");
    let kept = |file: &[u8]| {
        raw(file)
            .into_iter()
            .filter(same_entries)
            .collect::<Vec<_>>()
    };
    assert_eq!(kept(&file), kept(&edited));
}

#[test]
fn custom_properties_change_one_by_one_by_name() {
    let file = saved("custom-properties");
    let given = custom(&[
        ("integer", text("x_x0041_")),
        ("New", PropertyValue::Bool(false)),
    ]);
    let edited = set(file.clone(), given);

    let mut expected = properties(&file).custom;
    expected[1] = ("integer".into(), text("x_x0041_"));
    expected.push(("New".into(), PropertyValue::Bool(false)));
    assert_eq!(properties(&edited).custom, expected);
    // The replaced one keeps its `pid`, the new one takes the next.
    let xml = part(&edited, "docProps/custom.xml");
    assert!(xml.contains("pid=\"3\" name=\"integer\""), "{xml}");
    assert!(xml.contains("pid=\"9\" name=\"New\""), "{xml}");
}

#[test]
fn clear_takes_every_property_and_leaves_the_rest() {
    for name in ["properties", "office-properties", "custom-properties"] {
        let edited = save(saved(name), Editor::clear_properties);
        assert_eq!(properties(&edited), DocumentProperties::default(), "{name}");
        let core = part(&edited, "docProps/core.xml");
        assert!(!core.contains("<dc") && !core.contains("<cp:l"), "{core}");
        let app = part(&edited, "docProps/app.xml");
        assert!(app.contains("<TitlesOfParts>"), "{app}");
        assert!(
            !app.contains("<Company") && !app.contains("<Manager"),
            "{app}"
        );
    }
}

#[test]
fn clear_then_set_and_set_then_clear() {
    let file = saved("custom-properties");
    let edited = save(file.clone(), |editor| {
        editor.set_properties(titled("dropped"))?;
        editor.clear_properties()?;
        editor.set_properties(custom(&[("Only", text("one"))]))?;
        editor.set_properties(titled("kept"))
    });
    let mut expected = titled("kept");
    expected.custom = vec![("Only".into(), text("one"))];
    assert_eq!(properties(&edited), expected);
}

#[test]
fn two_calls_add_up_and_the_last_one_counts() {
    let mut first = titled("a");
    first.custom = vec![("A".into(), text("1")), ("B".into(), text("2"))];
    let mut second = DocumentProperties::default();
    second.author = Some("me".into());
    second.custom = vec![("a".into(), text("3"))];
    let edited = save(bare(), |editor| {
        editor.set_properties(first)?;
        editor.set_properties(second)
    });
    let mut expected = titled("a");
    expected.author = Some("me".into());
    expected.custom = vec![("B".into(), text("2")), ("a".into(), text("3"))];
    assert_eq!(properties(&edited), expected);
}

#[test]
fn a_missing_part_is_made_with_its_relationship() {
    let mut given = titled("T");
    given.manager = Some("M".into());
    given.created = Some(Timestamp::from_unix_seconds(0));
    given.custom = vec![("C".into(), PropertyValue::Number(1.5))];
    let edited = set(bare(), given.clone());
    assert_eq!(properties(&edited), given);
    let rels = part(&edited, "_rels/.rels");
    let types = part(&edited, "[Content_Types].xml");
    for name in [
        "docProps/core.xml",
        "docProps/app.xml",
        "docProps/custom.xml",
    ] {
        assert!(rels.contains(&format!("Target=\"/{name}\"")), "{rels}");
        assert!(types.contains(&format!("PartName=\"/{name}\"")), "{types}");
    }
    // Only the parts that have something to hold.
    let edited = set(bare(), titled("T"));
    let made: Vec<_> = names(&edited)
        .into_iter()
        .filter(|name| name.starts_with("docProps/"))
        .collect();
    assert_eq!(made, ["docProps/core.xml"]);
}

#[test]
fn nothing_to_change_leaves_the_file() {
    assert!(same(&bare(), &save(bare(), Editor::clear_properties)));
    let nothing = |editor: &mut Edited| editor.set_properties(DocumentProperties::default());
    let file = saved("custom-properties");
    assert!(same(&file, &save(file.clone(), nothing)));
}

#[test]
fn a_part_without_its_relationship_gets_one() {
    // The Reader finds `core.xml` at its name, Excel by the relationship.
    let file = changed_part(set(bare(), titled("old")), "_rels/.rels", |rels| {
        let at = rels.find("<Relationship Id=\"rId2\"").unwrap();
        let end = at + rels[at..].find("/>").unwrap() + 2;
        format!("{}{}", &rels[..at], &rels[end..])
    });
    let edited = set(file, titled("new"));
    assert_eq!(properties(&edited), titled("new"));
    let rels = part(&edited, "_rels/.rels");
    assert!(rels.contains("metadata/core-properties"), "{rels}");
}

#[test]
fn prefixes_of_the_file_do_not_reach_the_new_elements() {
    // Another prefix for the root, and none of `dc`, `dcterms` and `xsi`.
    let file = changed_part(set(bare(), titled("old")), "docProps/core.xml", |_| {
        "<a:coreProperties \
         xmlns:a=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\">\
         <a:revision>7</a:revision></a:coreProperties>"
            .into()
    });
    let mut given = titled("T");
    given.created = Some(Timestamp::from_unix_seconds(0));
    given.category = Some("c".into());
    let edited = set(file, given.clone());
    assert_eq!(properties(&edited), given);
    let core = part(&edited, "docProps/core.xml");
    assert!(core.contains("<a:revision>7</a:revision>"), "{core}");
}

#[test]
fn a_strict_workbook_gets_strict_parts() {
    let transitional = "http://schemas.openxmlformats.org/";
    let mut given = custom(&[("C", text("v"))]);
    given.company = Some("Co".into());
    // Without its properties first, so that the parts are written anew.
    let edited = set(saved("editing/strict"), given.clone());
    assert_eq!(properties(&edited).company, given.company);
    assert_eq!(properties(&edited).custom, given.custom);
    let rels = part(&edited, "_rels/.rels");
    for part_name in ["docProps/app.xml", "docProps/custom.xml"] {
        let xml = part(&edited, part_name);
        assert!(!xml.contains(transitional), "{xml}");
    }
    assert!(rels.contains("relationships/customProperties\""), "{rels}");
}

#[test]
fn a_broken_part_to_change_is_corrupt() {
    let file = changed_part(saved("custom-properties"), "docProps/custom.xml", |xml| {
        xml.replace("</Properties>", "")
    });
    let mut editor = Editor::open(Cursor::new(file), EditOptions::default()).unwrap();
    editor.clear_properties().unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt);
    assert_eq!(error.location().part(), Some("docProps/custom.xml"));
}

#[test]
fn a_value_that_the_writer_refuses_is_refused_at_once() {
    let mut editor = Editor::open(Cursor::new(bare()), EditOptions::default()).unwrap();
    let long = titled(&"a".repeat(32_768));
    let kind = |result: Result<()>| result.unwrap_err().kind();
    assert_eq!(kind(editor.set_properties(long)), ErrorKind::LimitExceeded);
    let outside = titled("a\u{FFFF}");
    assert_eq!(
        kind(editor.set_properties(outside)),
        ErrorKind::InvalidValue
    );
    let twice = custom(&[("a", text("")), ("A", text(""))]);
    assert_eq!(kind(editor.set_properties(twice)), ErrorKind::InvalidValue);
    let edited = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert!(same(&bare(), &edited));
}
