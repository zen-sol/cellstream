//! The custom Document Properties and those of Office in xlsx, xls and ods
//! (spec §5.6, #827 11.4a and 11.4b).
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::io::{Cursor, Read, Write};

use cellstream::{
    DocumentProperties, ErrorKind, Format, PropertyValue, ReadOptions, Reader, Timestamp,
    WriteOptions, Writer,
};

#[path = "common/files.rs"]
#[expect(dead_code, reason = "only the fixtures here")]
mod files;
#[path = "common/package.rs"]
mod package;

use files::fixture;
use package::parts;

const FORMATS: [Format; 3] = [Format::Xlsx, Format::Xls, Format::Ods];

fn string(text: &str) -> PropertyValue {
    PropertyValue::String(text.into())
}

fn at(seconds: i64) -> PropertyValue {
    PropertyValue::Timestamp(Timestamp::from_unix_seconds(seconds))
}

fn custom<const N: usize>(properties: [(&str, PropertyValue); N]) -> DocumentProperties {
    let mut all = DocumentProperties::default();
    all.custom = properties
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value))
        .collect();
    all
}

fn create(format: Format, properties: DocumentProperties) -> cellstream::Result<Vec<u8>> {
    let options = WriteOptions::default().properties(properties);
    let mut writer = Writer::create(Vec::new(), format, options)?;
    writer.start_sheet("S", &[])?;
    writer.finish()
}

fn read(file: Vec<u8>) -> cellstream::Result<DocumentProperties> {
    Reader::open(Cursor::new(file), ReadOptions::default())?.properties()
}

/// A copy of the ZIP `file` with the part `name` holding `text`.
fn with_part(file: &[u8], name: &str, text: &str) -> Vec<u8> {
    let mut archive = zip::ZipArchive::new(Cursor::new(file)).unwrap();
    let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let entry_name = entry.name().unwrap().into_owned();
        out.start_file(&*entry_name, zip::write::SimpleFileOptions::default())
            .unwrap();
        if entry_name == name {
            out.write_all(text.as_bytes()).unwrap();
        } else {
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            out.write_all(&bytes).unwrap();
        }
    }
    out.finish().unwrap().into_inner()
}

/// What an xlsx whose `docProps/custom.xml` holds `body` reads.
fn xlsx(body: &str) -> Vec<(String, PropertyValue)> {
    let file = create(Format::Xlsx, custom([("a", string("b"))])).unwrap();
    let text = format!(
        "<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/custom-properties\" \
         xmlns:vt=\"http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes\">{body}</Properties>"
    );
    read(with_part(&file, "docProps/custom.xml", &text))
        .unwrap()
        .custom
}

/// What an ods whose `<office:meta>` holds `body` reads.
fn ods(body: &str) -> Vec<(String, PropertyValue)> {
    let file = create(Format::Ods, custom([("a", string("b"))])).unwrap();
    let text = format!(
        "<office:document-meta xmlns:office=\"urn:oasis:names:tc:opendocument:xmlns:office:1.0\" \
         xmlns:meta=\"urn:oasis:names:tc:opendocument:xmlns:meta:1.0\"><office:meta>{body}\
         </office:meta></office:document-meta>"
    );
    read(with_part(&file, "meta.xml", &text)).unwrap().custom
}

fn every_kind() -> DocumentProperties {
    custom([
        ("Text", string("è <&> 日本語 😀\r\nline")),
        ("Empty", string("")),
        ("Literal", string("a_x0041_b")),
        ("N_x0041_ & \"q\"", string(" v ")),
        ("Integer", PropertyValue::Number(42.0)),
        ("Large", PropertyValue::Number(-3e300)),
        ("Decimal", PropertyValue::Number(0.1)),
        ("Yes", PropertyValue::Bool(true)),
        ("No", PropertyValue::Bool(false)),
        ("First", at(-11_644_473_600)),
        ("Last", at(253_402_300_799)),
        // A standard property has its own field: this name is free.
        ("Title", string("custom")),
        ("è 日本語", string("name")),
    ])
}

// Spec §5.6: text, number, Bool and date, in the order given, with and
// without the standard properties.
#[test]
fn custom_properties_read_back_in_every_format() {
    for format in FORMATS {
        let mut written = every_kind();
        assert_eq!(
            read(create(format, written.clone()).unwrap()).unwrap(),
            written,
            "{format:?}"
        );
        written.title = Some("Title".into());
        assert_eq!(
            read(create(format, written.clone()).unwrap()).unwrap(),
            written,
            "{format:?}"
        );
    }
}

// Spec §5.6, §9.1; [ECMA-376-1] §15.2.12.2, §22.3.2.2: as Excel writes it,
// each number as `vt:r8`, which Excel does not lose saving as ods.
#[test]
fn xlsx_writes_docprops_custom_xml() {
    let properties = custom([
        ("Text", string("a_x0041_<")),
        ("Integer", PropertyValue::Number(42.0)),
        ("Yes", PropertyValue::Bool(true)),
        ("Date", at(0)),
    ]);
    let file = create(Format::Xlsx, properties).unwrap();
    let parts = parts(&file);
    let part = |name: &str| &parts.iter().find(|(part, _)| part == name).unwrap().1;
    let property = |pid: u32, name: &str, value: &str| {
        format!(
            "<property fmtid=\"{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}\" pid=\"{pid}\" \
             name=\"{name}\">{value}</property>"
        )
    };
    let expected = [
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/custom-properties\" \
         xmlns:vt=\"http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes\">"
            .to_owned(),
        property(2, "Text", "<vt:lpwstr>a_x005F_x0041_&lt;</vt:lpwstr>"),
        property(3, "Integer", "<vt:r8>42</vt:r8>"),
        property(4, "Yes", "<vt:bool>true</vt:bool>"),
        property(5, "Date", "<vt:filetime>1970-01-01T00:00:00Z</vt:filetime>"),
        "</Properties>".to_owned(),
    ]
    .concat();
    assert_eq!(*part("docProps/custom.xml"), expected);
    assert!(part("[Content_Types].xml").contains(
        "<Override PartName=\"/docProps/custom.xml\" \
         ContentType=\"application/vnd.openxmlformats-officedocument.custom-properties+xml\"/>"
    ));
    assert!(part("_rels/.rels").contains(
        "Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/custom-properties\" \
         Target=\"docProps/custom.xml\""
    ));
    // Only the parts with properties.
    assert!(!parts.iter().any(|(name, _)| name == "docProps/core.xml"));
}

// Spec §5.6, §9.3; ODF 1.4 Part 3 §4.3.3: as Excel writes them, after the
// standard properties.
#[test]
fn ods_writes_user_defined_metadata() {
    let mut properties = custom([
        ("A \"q\"", string("x_x0041_<")),
        ("Integer", PropertyValue::Number(42.0)),
        ("Yes", PropertyValue::Bool(true)),
        ("Date", at(0)),
    ]);
    properties.title = Some("T".into());
    let file = create(Format::Ods, properties).unwrap();
    let meta = &parts(&file)
        .into_iter()
        .find(|(name, _)| name == "meta.xml")
        .unwrap()
        .1;
    assert!(
        meta.ends_with(
            "<office:meta><dc:title>T</dc:title>\
             <meta:user-defined meta:name=\"A &quot;q&quot;\">x_x0041_&lt;</meta:user-defined>\
             <meta:user-defined meta:name=\"Integer\" meta:value-type=\"float\">42</meta:user-defined>\
             <meta:user-defined meta:name=\"Yes\" meta:value-type=\"boolean\">true</meta:user-defined>\
             <meta:user-defined meta:name=\"Date\" meta:value-type=\"date\">1970-01-01T00:00:00Z</meta:user-defined>\
             </office:meta></office:document-meta>"
        ),
        "{meta}"
    );
}

// Spec §5.6: `create` refuses what no File Format holds; the csv discards.
#[test]
fn custom_properties_outside_the_limits_are_refused_by_create() {
    use ErrorKind::{InvalidValue, LimitExceeded};
    let text = || string("v");
    for (properties, kind) in [
        (custom([("Name", text()), ("nAME", text())]), InvalidValue),
        (custom([("È", text()), ("è", text())]), InvalidValue),
        (custom([("", text())]), InvalidValue),
        (custom([(&"n".repeat(256), text())]), LimitExceeded),
        (custom([("n", string(&"x".repeat(32_768)))]), LimitExceeded),
        (
            custom([("n", PropertyValue::Number(f64::NAN))]),
            InvalidValue,
        ),
        (
            custom([("n", PropertyValue::Number(f64::INFINITY))]),
            InvalidValue,
        ),
        (custom([("n", at(-11_644_473_601))]), InvalidValue),
        (custom([("n", at(253_402_300_800))]), InvalidValue),
    ] {
        for format in FORMATS {
            let error = create(format, properties.clone()).unwrap_err();
            assert_eq!(error.kind(), kind, "{format:?}: {error}");
        }
        create(Format::Csv, properties).unwrap();
    }
    for format in FORMATS {
        let longest = custom([(&"n".repeat(255), string(&"x".repeat(32_767)))]);
        assert_eq!(
            read(create(format, longest.clone()).unwrap()).unwrap(),
            longest
        );
    }
    // Spec §9.0: XML 1.0 cannot hold it; xls can.
    for properties in [
        custom([("n", string("a\u{1}b"))]),
        custom([("a\u{1}b", string("v"))]),
    ] {
        for format in [Format::Xlsx, Format::Ods] {
            let error = create(format, properties.clone()).unwrap_err();
            assert_eq!(error.kind(), InvalidValue, "{format:?}");
        }
        let file = create(Format::Xls, properties.clone()).unwrap();
        assert_eq!(read(file).unwrap(), properties);
    }
}

// Spec §5.6: xlsx reads the types Excel reads; another type, or a value
// that cannot be read, is a property that is not there.
#[test]
fn xlsx_reads_the_types_excel_reads() {
    let property = |name: &str, value: &str| {
        format!(
            "<property fmtid=\"{{D5CDD505-2E9C-101B-9397-08002B2CF9AE}}\" pid=\"2\" name=\"{name}\">{value}</property>"
        )
    };
    for (value, expected) in [
        ("<vt:lpwstr>a_x0001_b</vt:lpwstr>", Some(string("a\u{1}b"))),
        ("<vt:lpwstr/>", Some(string(""))),
        ("<vt:lpstr>a</vt:lpstr>", Some(string("a"))),
        ("<vt:i4> -5 </vt:i4>", Some(PropertyValue::Number(-5.0))),
        ("<vt:r8>1.5</vt:r8>", Some(PropertyValue::Number(1.5))),
        ("<vt:bool>1</vt:bool>", Some(PropertyValue::Bool(true))),
        ("<vt:bool>false</vt:bool>", Some(PropertyValue::Bool(false))),
        (
            "<vt:filetime>1970-01-01T02:00:00+02:00</vt:filetime>",
            Some(at(0)),
        ),
        ("<vt:filetime>1970-01-02</vt:filetime>", Some(at(86_400))),
        ("<vt:r8>NaN</vt:r8>", None),
        ("<vt:i4>abc</vt:i4>", None),
        ("<vt:bool>si</vt:bool>", None),
        ("<vt:filetime>ieri</vt:filetime>", None),
        ("<vt:i8>5</vt:i8>", None),
        ("<vt:empty/>", None),
        (
            "<vt:vector size=\"1\" baseType=\"lpwstr\"><vt:lpwstr>a</vt:lpwstr></vt:vector>",
            None,
        ),
        ("", None),
    ] {
        let body = property("X", value) + &property("After", "<vt:bool>1</vt:bool>");
        let mut all: Vec<_> = expected
            .map(|value| ("X".to_owned(), value))
            .into_iter()
            .collect();
        all.push(("After".into(), PropertyValue::Bool(true)));
        assert_eq!(xlsx(&body), all, "{value}");
    }
    // Of two with the same name the first; none without a name.
    let one = "<vt:lpwstr>1</vt:lpwstr>";
    let two = "<vt:lpwstr>2</vt:lpwstr>";
    let body = [
        property("Name", one),
        property("nAME", two),
        property("", two),
        "<property pid=\"9\"><vt:lpwstr>v</vt:lpwstr></property>".into(),
    ]
    .concat();
    assert_eq!(xlsx(&body), [("Name".into(), string("1"))]);
}

// Spec §5.6: the same rules in ods; `time` is no type of a custom property,
// and a `_xHHHH_` stays as it is.
#[test]
fn ods_reads_the_types_excel_reads() {
    let property = |name: &str, kind: &str, value: &str| {
        let kind = if kind.is_empty() {
            String::new()
        } else {
            format!(" meta:value-type=\"{kind}\"")
        };
        format!("<meta:user-defined meta:name=\"{name}\"{kind}>{value}</meta:user-defined>")
    };
    for (kind, value, expected) in [
        ("", "a_x0041_b", Some(string("a_x0041_b"))),
        ("string", " a ", Some(string(" a "))),
        ("float", "1E3", Some(PropertyValue::Number(1000.0))),
        ("boolean", "true", Some(PropertyValue::Bool(true))),
        ("date", "1970-01-02", Some(at(86_400))),
        ("date", "1970-01-01T00:01:00.5", Some(at(60))),
        ("float", "abc", None),
        ("float", "", None),
        ("boolean", "si", None),
        ("date", "ieri", None),
        ("time", "PT1H15M", None),
        ("percentage", "0.5", None),
    ] {
        let body = property("X", kind, value) + &property("After", "", "v");
        let mut all: Vec<_> = expected
            .map(|value| ("X".to_owned(), value))
            .into_iter()
            .collect();
        all.push(("After".into(), string("v")));
        assert_eq!(ods(&body), all, "{kind} {value}");
    }
    let body = [
        property("Name", "", "1"),
        property("nAME", "", "2"),
        property("", "", "v"),
        "<meta:user-defined>v</meta:user-defined>".into(),
    ]
    .concat();
    assert_eq!(ods(&body), [("Name".into(), string("1"))]);
}

// Spec §5.6: a broken `docProps/custom.xml`, or `DocumentSummaryInformation`
// of xls, gives no custom property, also of those before the break, and the
// standard ones stay.
#[test]
fn a_broken_custom_part_leaves_the_standard_properties() {
    let mut properties = custom([("a", string("b")), ("c", string("d"))]);
    properties.title = Some("T".into());
    let mut expected = DocumentProperties::default();
    expected.title = Some("T".into());

    let file = create(Format::Xlsx, properties.clone()).unwrap();
    let whole = parts(&file)
        .into_iter()
        .find(|(name, _)| name == "docProps/custom.xml")
        .unwrap()
        .1;
    let (first, _) = whole.split_once("</property>").unwrap();
    for text in [&format!("{first}</property>"), "<Properties", "<other/>"] {
        let file = with_part(&file, "docProps/custom.xml", text);
        assert_eq!(read(file).unwrap(), expected, "{text}");
    }

    let file = create(Format::Xls, properties).unwrap();
    for stream in [&b"broken"[..], &[0xFE, 0xFF], &[]] {
        let mut container = cfb::CompoundFile::open(Cursor::new(file.clone())).unwrap();
        container
            .create_stream("/\u{5}DocumentSummaryInformation")
            .unwrap()
            .write_all(stream)
            .unwrap();
        let file = container.into_inner().into_inner();
        assert_eq!(read(file).unwrap(), expected, "{stream:?}");
    }
}

fn office() -> DocumentProperties {
    let mut properties = DocumentProperties::default();
    properties.category = Some("Cat è <&>".into());
    properties.manager = Some(String::new());
    properties.company = Some("Rossi & C.\r\n日本語 😀".into());
    properties.status = Some("Draft".into());
    properties
}

// Spec §5.6: each alone, all four, and with the others.
#[test]
fn office_properties_read_back_in_every_format() {
    let mut all = office();
    all.title = Some("T".into());
    all.custom = every_kind().custom;
    let mut each = vec![office(), all];
    for set in [
        |properties: &mut DocumentProperties| properties.category = Some("v".into()),
        |properties: &mut DocumentProperties| properties.manager = Some("v".into()),
        |properties: &mut DocumentProperties| properties.company = Some("v".into()),
        |properties: &mut DocumentProperties| properties.status = Some("v".into()),
    ] {
        let mut one = DocumentProperties::default();
        set(&mut one);
        each.push(one);
    }
    for format in FORMATS {
        for written in &each {
            let file = create(format, written.clone()).unwrap();
            assert_eq!(read(file).unwrap(), *written, "{format:?}");
        }
    }
}

// Spec §5.6, §9.1; [ECMA-376-1] §15.2.12.3, §22.2: only what is set, each
// part only with its own properties.
#[test]
fn xlsx_writes_the_office_properties_in_core_and_app_xml() {
    let file = create(Format::Xlsx, office()).unwrap();
    let all = parts(&file);
    let part = |name: &str| &all.iter().find(|(part, _)| part == name).unwrap().1;
    assert_eq!(
        *part("docProps/app.xml"),
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\">\
         <Manager></Manager><Company>Rossi &amp; C.&#13;\n日本語 😀</Company></Properties>"
    );
    assert!(part("docProps/core.xml").ends_with(
        "<cp:category>Cat è &lt;&amp;&gt;</cp:category>\
         <cp:contentStatus>Draft</cp:contentStatus></cp:coreProperties>"
    ));
    assert!(part("[Content_Types].xml").contains(
        "<Override PartName=\"/docProps/app.xml\" \
         ContentType=\"application/vnd.openxmlformats-officedocument.extended-properties+xml\"/>"
    ));
    assert!(part("_rels/.rels").contains(
        "Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/extended-properties\" \
         Target=\"docProps/app.xml\""
    ));

    let names = |properties| -> Vec<String> {
        parts(&create(Format::Xlsx, properties).unwrap())
            .into_iter()
            .map(|(name, _)| name)
            .filter(|name| name.starts_with("docProps/"))
            .collect()
    };
    let mut company = DocumentProperties::default();
    company.company = Some("C".into());
    assert_eq!(names(company), ["docProps/app.xml"]);
    let mut status = DocumentProperties::default();
    status.status = Some("S".into());
    assert_eq!(names(status), ["docProps/core.xml"]);
}

// Spec §5.6: a broken `docProps/app.xml` gives neither the manager nor the
// company, and the others stay.
#[test]
fn a_broken_app_xml_leaves_the_other_properties() {
    let mut properties = office();
    properties.custom = vec![("a".into(), string("b"))];
    let file = create(Format::Xlsx, properties.clone()).unwrap();
    properties.manager = None;
    properties.company = None;
    for text in [
        "<Properties xmlns=\"http://schemas.openxmlformats.org/officeDocument/2006/extended-properties\">\
         <Company>C</Company",
        "<other/>",
        "",
    ] {
        let file = with_part(&file, "docProps/app.xml", text);
        assert_eq!(read(file).unwrap(), properties, "{text}");
    }
}

// Spec §5.6: ods has no such properties: they are `meta:user-defined` with
// the names LibreOffice gives them converting an xlsx, before the custom ones.
#[test]
fn ods_writes_the_office_properties_as_user_defined() {
    let mut properties = office();
    properties.custom = vec![("a".into(), string("b"))];
    let file = create(Format::Ods, properties).unwrap();
    let meta = &parts(&file)
        .into_iter()
        .find(|(name, _)| name == "meta.xml")
        .unwrap()
        .1;
    assert!(
        meta.ends_with(
            "<office:meta>\
             <meta:user-defined meta:name=\"OOXMLCorePropertyCategory\">Cat è &lt;&amp;&gt;</meta:user-defined>\
             <meta:user-defined meta:name=\"Manager\"></meta:user-defined>\
             <meta:user-defined meta:name=\"Company\">Rossi &amp; C.&#13;\n日本語 😀</meta:user-defined>\
             <meta:user-defined meta:name=\"OOXMLCorePropertyContentStatus\">Draft</meta:user-defined>\
             <meta:user-defined meta:name=\"a\">b</meta:user-defined>\
             </office:meta></office:document-meta>"
        ),
        "{meta}"
    );
}

// Spec §5.6: in ods a custom property with the name of an Office one is
// that one if it is text, and cannot be there with it.
#[test]
fn a_custom_property_with_the_name_of_an_office_one_in_ods() {
    // Alone: a text reads back as the company, another type or case as it is.
    let named = |name: &str, value| custom([(name, value)]);
    let mut company = DocumentProperties::default();
    company.company = Some("C".into());
    let file = create(Format::Ods, named("Company", string("C"))).unwrap();
    assert_eq!(read(file).unwrap(), company);
    for written in [
        named("Company", PropertyValue::Number(1.0)),
        named("company", string("C")),
        named("Category", string("C")),
    ] {
        let file = create(Format::Ods, written.clone()).unwrap();
        assert_eq!(read(file).unwrap(), written);
    }

    // With it: refused, regardless of case; xlsx and xls keep the two.
    for name in ["Company", "cOMPANY"] {
        let mut both = company.clone();
        both.custom = vec![(name.into(), string("other"))];
        let error = create(Format::Ods, both.clone()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidValue, "{error}");
        assert!(error.to_string().contains(name), "{error}");
        for format in [Format::Xlsx, Format::Xls] {
            let file = create(format, both.clone()).unwrap();
            assert_eq!(read(file).unwrap(), both, "{format:?}");
        }
    }
}

// Spec §5.6: the limits of the other standard texts.
#[test]
fn office_properties_have_the_limits_of_the_standard_ones() {
    for format in FORMATS {
        let mut long = DocumentProperties::default();
        long.company = Some("x".repeat(32_768));
        let error = create(format, long).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::LimitExceeded, "{format:?}");
    }
    for set in [
        |properties: &mut DocumentProperties| properties.status = Some("a\u{1}".into()),
        |properties: &mut DocumentProperties| properties.manager = Some("a\u{1}".into()),
    ] {
        let mut properties = DocumentProperties::default();
        set(&mut properties);
        for format in [Format::Xlsx, Format::Ods] {
            let error = create(format, properties.clone()).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidValue, "{format:?}");
        }
        let file = create(Format::Xls, properties.clone()).unwrap();
        assert_eq!(read(file).unwrap(), properties);
    }
}

// Spec §5.6: the same Workbook saved by Excel in the three formats: it loses
// the four in ods.
#[test]
fn office_properties_of_excel_are_read() {
    let saved = [
        Some("Categoria è"),
        Some("日本語 😀"),
        Some("Rossi & C. <srl>\nMilano"),
        Some("Bozza"),
    ];
    for (extension, expected) in [("xlsx", saved), ("xls", saved), ("ods", [None; 4])] {
        let path = fixture(&format!("office-properties.{extension}"));
        let mut reader = cellstream::open_path(path, ReadOptions::default()).unwrap();
        let read = reader.properties().unwrap();
        assert_eq!(
            [
                read.category.as_deref(),
                read.manager.as_deref(),
                read.company.as_deref(),
                read.status.as_deref()
            ],
            expected,
            "{extension}"
        );
        assert_eq!(read.custom, [], "{extension}");
    }
}

// Spec §5.6: the same Workbook saved by Excel in the three formats; in ods
// Excel loses the `vt:i4` one.
#[test]
fn custom_properties_of_excel_are_read() {
    for (extension, format) in [
        ("xlsx", Format::Xlsx),
        ("xls", Format::Xls),
        ("ods", Format::Ods),
    ] {
        let path = fixture(&format!("custom-properties.{extension}"));
        let mut expected = vec![
            ("Text".to_owned(), string("è 日本語\nline")),
            ("Integer".to_owned(), PropertyValue::Number(42.0)),
            ("Large".to_owned(), PropertyValue::Number(3e9)),
            ("Yes".to_owned(), PropertyValue::Bool(true)),
            ("Date".to_owned(), at(1_798_104_600)),
            ("Empty".to_owned(), string("")),
            ("Long".to_owned(), string(&"x".repeat(300))),
        ];
        if format == Format::Ods {
            expected.remove(1);
        }
        let mut reader = cellstream::open_path(path, ReadOptions::default()).unwrap();
        assert_eq!(reader.properties().unwrap().custom, expected, "{extension}");
    }
}
