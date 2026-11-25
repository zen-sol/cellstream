//! The csv through the facade: `Writer::create` with [`Format::Csv`] and
//! `create_path` with a `.csv` path (spec §6, §9.4).

use cellstream::{
    CellInput, CsvOptions, Format, ReadOptions, Value, WriteOptions, Writer, create_path, open_path,
};

// Spec §6, §9.4: the facade writes a csv with the variant `Writer::Csv`.
#[test]
fn the_facade_writes_a_csv() {
    let options = WriteOptions::default().csv(CsvOptions::default().delimiter(';'));
    let mut writer = Writer::create(Vec::new(), Format::Csv, options).unwrap();
    assert!(matches!(writer, Writer::Csv(_)));
    writer.start_sheet("Data", &[]).unwrap();
    let cells = [(0, CellInput::new("a;b")), (2, CellInput::new(true))];
    writer.add_row(1, cells, None).unwrap();
    assert_eq!(writer.finish().unwrap(), b"\r\n\"a;b\";;TRUE\r\n");
}

// Spec §6, §9.4: `create_path` writes a `.csv` path, in any case, to a
// sibling renamed at `finish`, and the csv reads back.
#[test]
fn create_path_writes_a_csv() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.CSV");
    let mut writer = create_path(&path, WriteOptions::default()).unwrap();
    writer.start_sheet("Sheet1", &[]).unwrap();
    writer.add_row(0, [(0, CellInput::new(1.5))], None).unwrap();
    assert!(!path.exists());
    writer.finish().unwrap();
    let names: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["out.CSV"]);

    let options = ReadOptions::default()
        .format(Format::Csv)
        .csv(CsvOptions::default().infer_types(true));
    let mut reader = open_path(&path, options).unwrap();
    reader.select_sheet(0).unwrap();
    let row = reader.next_row().unwrap().unwrap();
    assert_eq!(row.get(0).unwrap().value(), Value::Number(1.5));
}
