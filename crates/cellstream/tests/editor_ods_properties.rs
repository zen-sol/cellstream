//! The Document Properties that the Editor changes and takes away in an ods
//! (spec §5.6, §9.6; #889 12.8k), in `meta.xml`.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fs;
use std::io::{Cursor, Read};

use cellstream::{
    DocumentProperties, EditOptions, Editor, ErrorKind, Format, PropertyValue, ReadOptions, Reader,
    Result, SaveOptions, Timestamp, WriteOptions, Writer,
};

use crate::editor::files::fixture;
use crate::editor::{changed_part, raw, same};
use crate::helpers::part;

type Edited = Editor<Cursor<Vec<u8>>>;

fn saved(name: &str) -> Vec<u8> {
    fs::read(fixture(&format!("{name}.ods"))).unwrap()
}

/// `file` after `change`.
fn save(file: Vec<u8>, change: impl FnOnce(&mut Edited) -> Result<()>) -> Vec<u8> {
    let mut editor = Editor::open(Cursor::new(file), EditOptions::default()).unwrap();
    change(&mut editor).unwrap();
    editor.save(Vec::new(), SaveOptions::default()).unwrap()
}

fn properties_with(file: &[u8], password: Option<&str>) -> DocumentProperties {
    let mut options = ReadOptions::default();
    if let Some(password) = password {
        options = options.password(password);
    }
    let mut reader = Reader::open(Cursor::new(file.to_vec()), options).unwrap();
    reader.properties().unwrap()
}

fn properties(file: &[u8]) -> DocumentProperties {
    properties_with(file, None)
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

/// An ods written without any property, so without `meta.xml`.
fn bare(password: Option<&str>) -> Vec<u8> {
    let mut options = WriteOptions::default();
    if let Some(password) = password {
        options = options.password(password);
    }
    let mut writer = Writer::create(Vec::new(), Format::Ods, options).unwrap();
    writer.start_sheet("Data", &[]).unwrap();
    writer.finish().unwrap()
}

/// `bare` with the `elements` in its `office:meta`.
fn with_meta(elements: &str) -> Vec<u8> {
    changed_part(set(bare(None), titled("T")), "meta.xml", |xml| {
        let from = xml.find("<office:meta>").unwrap() + "<office:meta>".len();
        let to = xml.find("</office:meta>").unwrap();
        format!("{}{elements}{}", &xml[..from], &xml[to..])
    })
}

#[test]
fn only_the_properties_given_change() {
    let file = saved("custom-properties");
    let mut given = titled("New <title> & \"more\"");
    given.company = Some(String::new());
    given.modified = Some(Timestamp::from_unix_seconds(0));
    let edited = set(file.clone(), given);

    let mut expected = properties(&file);
    expected.title = Some("New <title> & \"more\"".into());
    expected.company = Some(String::new());
    expected.modified = Some(Timestamp::from_unix_seconds(0));
    assert_eq!(properties(&edited), expected);
    let meta = part(&edited, "meta.xml");
    assert!(meta.contains("<meta:generator>MicrosoftOffice"), "{meta}");
    // The other parts stay as they were.
    let kept = |file: &[u8]| {
        let entries = raw(file).into_iter();
        entries
            .filter(|entry| entry.0 != b"meta.xml")
            .collect::<Vec<_>>()
    };
    assert_eq!(kept(&file), kept(&edited));
}

#[test]
fn custom_properties_change_one_by_one_by_name() {
    let file = saved("custom-properties");
    let given = custom(&[
        ("LARGE", text("x_x0041_")),
        ("New", PropertyValue::Bool(false)),
    ]);
    let edited = set(file.clone(), given);

    let mut expected = properties(&file).custom;
    expected[1] = ("LARGE".into(), text("x_x0041_"));
    expected.push(("New".into(), PropertyValue::Bool(false)));
    assert_eq!(properties(&edited).custom, expected);
}

#[test]
fn clear_takes_every_property_and_leaves_the_rest() {
    let mut names = vec![saved("custom-properties"), saved("properties")];
    // A keyword twice, and a custom property of a type that is not read.
    names.push(with_meta(
        "<meta:keyword>a</meta:keyword><meta:keyword>b</meta:keyword>\
         <meta:user-defined meta:name=\"t\" meta:value-type=\"time\">PT1S</meta:user-defined>\
         <meta:editing-cycles>3</meta:editing-cycles>",
    ));
    for file in names {
        let edited = save(file, Editor::clear_properties);
        assert_eq!(properties(&edited), DocumentProperties::default());
        let meta = part(&edited, "meta.xml");
        assert!(!meta.contains("<dc:"), "{meta}");
        assert!(!meta.contains("<meta:keyword"), "{meta}");
        assert!(!meta.contains("<meta:user-defined"), "{meta}");
        let generator = meta.contains("<meta:generator>");
        assert!(
            generator || meta.contains("<meta:editing-cycles>"),
            "{meta}"
        );
    }
}

#[test]
fn clear_then_set_and_two_calls() {
    let edited = save(saved("custom-properties"), |editor| {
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
fn a_missing_meta_is_made_with_its_entry_in_the_manifest() {
    let mut given = titled("T");
    given.manager = Some("M".into());
    given.created = Some(Timestamp::from_unix_seconds(0));
    given.custom = vec![("C".into(), PropertyValue::Number(1.5))];
    let edited = set(bare(None), given.clone());
    assert_eq!(properties(&edited), given);
    let manifest = part(&edited, "META-INF/manifest.xml");
    assert!(
        manifest.contains("manifest:full-path=\"meta.xml\" manifest:media-type=\"text/xml\""),
        "{manifest}"
    );
}

#[test]
fn an_encrypted_workbook_gets_an_encrypted_meta() {
    let mut editor = Editor::open(
        Cursor::new(bare(Some("pw"))),
        EditOptions::default().password("pw"),
    )
    .unwrap();
    editor.set_properties(titled("T")).unwrap();
    let edited = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert_eq!(properties_with(&edited, Some("pw")), titled("T"));
    // The other parts are not text: they are encrypted.
    let mut zip = zip::ZipArchive::new(Cursor::new(&edited)).unwrap();
    let mut manifest = String::new();
    let mut entry = zip.by_name("META-INF/manifest.xml").unwrap();
    entry.read_to_string(&mut manifest).unwrap();
    let at = manifest.find("full-path=\"meta.xml\"").unwrap();
    assert!(
        manifest[at..].contains("media-type=\"text/xml\""),
        "{manifest}"
    );
}

#[test]
fn nothing_to_change_leaves_the_file() {
    let file = bare(None);
    assert!(same(&file, &save(file.clone(), Editor::clear_properties)));
    let nothing = |editor: &mut Edited| editor.set_properties(DocumentProperties::default());
    let file = saved("custom-properties");
    assert!(same(&file, &save(file.clone(), nothing)));
}

#[test]
fn an_empty_office_meta_takes_the_properties() {
    for meta in ["<office:meta/>", ""] {
        let file = changed_part(set(bare(None), titled("T")), "meta.xml", |xml| {
            let from = xml.find("<office:meta>").unwrap();
            let end = "</office:meta>";
            let to = xml.find(end).unwrap() + end.len();
            format!("{}{meta}{}", &xml[..from], &xml[to..])
        });
        assert_eq!(properties(&set(file, titled("new"))), titled("new"));
    }
}

#[test]
fn an_office_property_and_a_custom_one_with_its_name_replace_each_other() {
    // ods keeps the four properties of Office as custom ones.
    let file = with_meta(
        "<meta:user-defined meta:name=\"manager\" meta:value-type=\"float\">1</meta:user-defined>",
    );
    let mut given = DocumentProperties::default();
    given.manager = Some("M".into());
    assert_eq!(properties(&set(file, given.clone())), given);

    let file = set(bare(None), given.clone());
    let number = custom(&[("MANAGER", PropertyValue::Number(2.0))]);
    assert_eq!(properties(&set(file, number.clone())), number);

    // Between two calls the last one counts.
    let edited = save(bare(None), |editor| {
        editor.set_properties(given.clone())?;
        editor.set_properties(number.clone())
    });
    assert_eq!(properties(&edited), number);
    let edited = save(bare(None), |editor| {
        editor.set_properties(number)?;
        editor.set_properties(given.clone())
    });
    assert_eq!(properties(&edited), given);
}

#[test]
fn a_broken_meta_to_change_is_corrupt() {
    let file = changed_part(saved("custom-properties"), "meta.xml", |xml| {
        xml.replace("</office:document-meta>", "")
    });
    let mut editor = Editor::open(Cursor::new(file), EditOptions::default()).unwrap();
    editor.clear_properties().unwrap();
    let error = editor.save(Vec::new(), SaveOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Corrupt);
    assert_eq!(error.location().part(), Some("meta.xml"));
}

#[test]
fn a_value_that_the_writer_refuses_is_refused_at_once() {
    let file = bare(None);
    let mut editor = Editor::open(Cursor::new(file.clone()), EditOptions::default()).unwrap();
    let kind = |result: Result<()>| result.unwrap_err().kind();
    let outside = titled("a\u{FFFF}");
    assert_eq!(
        kind(editor.set_properties(outside)),
        ErrorKind::InvalidValue
    );
    let mut clash = custom(&[("Manager", text("a"))]);
    clash.manager = Some("b".into());
    assert_eq!(kind(editor.set_properties(clash)), ErrorKind::InvalidValue);
    let edited = editor.save(Vec::new(), SaveOptions::default()).unwrap();
    assert!(same(&file, &edited));
}
