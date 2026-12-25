//! The validation of `CsvOptions` when opening and creating (spec §9.4,
//! "Opzioni valide").

use std::io::Cursor;

use cellstream::{
    CsvOptions, DateOrder, ErrorKind, Format, LineEnding, ReadOptions, Reader, WriteOptions,
    Writer, create_path,
};

/// The kind of error that `open_csv` gives with `csv`, if any.
fn open_csv_error(csv: CsvOptions) -> Option<ErrorKind> {
    let options = ReadOptions::default().csv(csv);
    Reader::open_csv(Cursor::new(b"a,b\r\n"), options)
        .err()
        .map(|error| error.kind())
}

const USAGE: Option<ErrorKind> = Some(ErrorKind::Usage);

/// What valid options give: an open csv.
const VALID: Option<ErrorKind> = None;

// Spec §9.4: the default options are valid.
#[test]
fn the_default_options_are_valid() {
    assert_eq!(open_csv_error(CsvOptions::default()), VALID);
}

// Spec §9.4: the delimiter is an ASCII character.
#[test]
fn a_delimiter_outside_ascii_is_usage() {
    assert_eq!(open_csv_error(CsvOptions::default().delimiter('§')), USAGE);
}

// Spec §9.4: never CR or LF.
#[test]
fn a_delimiter_cr_or_lf_is_usage() {
    assert_eq!(open_csv_error(CsvOptions::default().delimiter('\r')), USAGE);
    assert_eq!(open_csv_error(CsvOptions::default().delimiter('\n')), USAGE);
}

// Spec §9.4: enclosure and escape follow the rules of the delimiter.
#[test]
fn an_enclosure_or_escape_outside_ascii_or_cr_lf_is_usage() {
    for character in ['«', '\r', '\n'] {
        assert_eq!(
            open_csv_error(CsvOptions::default().enclosure(character)),
            USAGE
        );
        assert_eq!(
            open_csv_error(CsvOptions::default().escape(character)),
            USAGE
        );
    }
}

// Spec §9.4: delimiter, enclosure and escape differ from one another.
#[test]
fn equal_delimiter_enclosure_or_escape_is_usage() {
    let options = CsvOptions::default();
    assert_eq!(open_csv_error(options.clone().delimiter('"')), USAGE);
    assert_eq!(open_csv_error(options.clone().escape('"')), USAGE);
    let semicolon = options.delimiter(';');
    assert_eq!(open_csv_error(semicolon.clone().escape(';')), USAGE);
    assert_eq!(open_csv_error(semicolon.enclosure(';')), USAGE);
}

// Spec §9.4: a null delimiter is checked as `,`, even if the file has a
// `sep=` line.
#[test]
fn a_null_delimiter_counts_as_a_comma() {
    let options = CsvOptions::default();
    assert_eq!(open_csv_error(options.clone().enclosure(',')), USAGE);
    assert_eq!(open_csv_error(options.escape(',')), USAGE);
}

// Spec §9.4: the decimal separator is `.` or `,`, even the delimiter.
#[test]
fn a_decimal_separator_other_than_dot_or_comma_is_usage() {
    assert_eq!(
        open_csv_error(CsvOptions::default().decimal_separator(';')),
        USAGE
    );
    assert_eq!(
        open_csv_error(CsvOptions::default().decimal_separator(',')),
        VALID
    );
}

/// The day first, then `separator`.
fn dates(separator: char) -> CsvOptions {
    CsvOptions::default().date_order(DateOrder::DayMonthYear, separator)
}

/// `,` for the decimals and `separator` for the thousands.
fn thousands(separator: char) -> CsvOptions {
    CsvOptions::default()
        .decimal_separator(',')
        .thousands_separator(separator)
}

// Spec §9.4 (#323): the separators of the local forms, checked also with
// Type Inference off; the one of the thousands is not the decimal one.
#[test]
fn the_separators_of_the_local_forms_are_checked() {
    for separator in ['/', '-', '.'] {
        assert_eq!(open_csv_error(dates(separator)), VALID, "{separator:?}");
    }
    for separator in [' ', ',', ':', '1', '\u{2215}'] {
        assert_eq!(open_csv_error(dates(separator)), USAGE, "{separator:?}");
    }
    for separator in ['.', '\'', ' ', '\u{a0}', '\u{202f}'] {
        assert_eq!(open_csv_error(thousands(separator)), VALID, "{separator:?}");
    }
    for separator in [',', '_', '\t', '\u{2009}', '’'] {
        assert_eq!(open_csv_error(thousands(separator)), USAGE, "{separator:?}");
    }
    let dot = CsvOptions::default().thousands_separator('.');
    assert_eq!(open_csv_error(dot), USAGE);
    let comma = CsvOptions::default().thousands_separator(',');
    assert_eq!(open_csv_error(comma), VALID);
}

// Spec §9.4 (#323): the local forms are for reading only.
#[test]
fn writing_ignores_the_local_forms() {
    assert_eq!(create_csv_error(dates(':')), VALID);
    assert_eq!(create_csv_error(thousands(',')), VALID);
}

// Spec §9.4: WHATWG labels, in any case and with spaces at the ends, and
// our UTF-32 labels.
#[test]
fn whatwg_and_utf_32_labels_are_valid() {
    for label in [
        "utf-8",
        " Windows-1252\t",
        "latin1",
        "shift_jis",
        "UTF-16BE",
        "utf-16",
        "utf-32",
        "UTF-32LE",
        " utf-32be ",
    ] {
        assert_eq!(
            open_csv_error(CsvOptions::default().encoding(label)),
            VALID,
            "{label:?}"
        );
    }
}

// Spec §9.4: an unknown label and the replacement encoding are Usage.
#[test]
fn unknown_and_replacement_labels_are_usage() {
    for label in [
        "klingon",
        "utf32",
        "ucs-4",
        "",
        "replacement",
        "iso-2022-kr",
    ] {
        assert_eq!(
            open_csv_error(CsvOptions::default().encoding(label)),
            USAGE,
            "{label:?}"
        );
    }
}

// Spec §9.4: the options for writing only are ignored when reading.
#[test]
fn reading_ignores_the_options_for_writing() {
    let csv = CsvOptions::default()
        .encoding("windows-1252")
        .bom(true)
        .sep_line(true)
        .line_ending(LineEnding::Cr)
        .escape_formulas(true);
    assert_eq!(open_csv_error(csv), VALID);
}

// Spec §6, §9.4: `open` with csv declared validates like `open_csv`.
#[test]
fn open_with_csv_declared_validates_the_options() {
    let options = ReadOptions::default()
        .format(Format::Csv)
        .csv(CsvOptions::default().delimiter('\n'));
    let error = Reader::open(Cursor::new(b"a\r\n"), options).err();
    assert_eq!(error.map(|error| error.kind()), USAGE);
}

/// Options no csv accepts.
fn invalid() -> CsvOptions {
    CsvOptions::default().delimiter('"').encoding("klingon")
}

// Spec §9.4: `CsvOptions` given for another File Format is ignored.
#[test]
fn other_formats_ignore_the_csv_options() {
    let mut writer = Writer::create(
        Vec::new(),
        Format::Xlsx,
        WriteOptions::default().csv(invalid()),
    )
    .unwrap();
    writer.start_sheet("Sheet1", &[]).unwrap();
    let xlsx = writer.finish().unwrap();
    let reader = Reader::open(Cursor::new(xlsx), ReadOptions::default().csv(invalid()));
    assert!(reader.is_ok());
}

/// The kind of error that `Writer::create` gives for csv with `csv`.
fn create_csv_error(csv: CsvOptions) -> Option<ErrorKind> {
    let options = WriteOptions::default().csv(csv);
    Writer::create(Vec::new(), Format::Csv, options)
        .err()
        .map(|error| error.kind())
}

// Spec §9.4: writing checks the options shared with reading.
#[test]
fn creating_a_csv_validates_the_shared_options() {
    assert_eq!(create_csv_error(CsvOptions::default()), VALID);
    assert_eq!(create_csv_error(CsvOptions::default().escape(',')), USAGE);
    assert_eq!(
        create_csv_error(CsvOptions::default().decimal_separator(' ')),
        USAGE
    );
    assert_eq!(
        create_csv_error(CsvOptions::default().encoding("replacement")),
        USAGE
    );
}

// Spec §9.4: a BOM only with UTF-8, UTF-16 or UTF-32, the BOMs the reader
// removes; GB18030 is not one of them.
#[test]
fn a_bom_needs_a_unicode_encoding() {
    for label in [
        "utf-8", "UTF-16LE", "utf-16be", "utf-16", "utf-32", "utf-32be",
    ] {
        let csv = CsvOptions::default().encoding(label).bom(true);
        assert_eq!(create_csv_error(csv), VALID, "{label:?}");
    }
    for label in ["windows-1252", "gb18030", "shift_jis"] {
        let csv = CsvOptions::default().encoding(label).bom(true);
        assert_eq!(create_csv_error(csv), USAGE, "{label:?}");
    }
}

// Spec §6, §9.4: `create_path` with a csv path validates too, before
// creating anything.
#[test]
fn create_path_validates_the_csv_options() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.csv");
    let error = create_path(&path, WriteOptions::default().csv(invalid())).err();
    assert_eq!(error.map(|error| error.kind()), USAGE);
    assert!(!path.exists());
}

// Spec §9.4: the validation of opening and creating is public, for a binding
// that checks the options before it opens (§7.2).
#[test]
fn the_validation_is_public() {
    let kind = |result: cellstream::Result<()>| result.err().map(|error| error.kind());
    let bom = CsvOptions::default().encoding("windows-1252").bom(true);

    assert_eq!(kind(CsvOptions::default().validate_read()), VALID);
    assert_eq!(kind(CsvOptions::default().validate_write()), VALID);
    assert_eq!(kind(invalid().validate_read()), USAGE);
    assert_eq!(kind(invalid().validate_write()), USAGE);
    assert_eq!(kind(bom.validate_read()), VALID);
    assert_eq!(kind(bom.validate_write()), USAGE);
}
