//! The encrypted files of cellstream that `scripts/encrypted_fixtures.py`
//! gives to LibreOffice: the same Workbook in xlsx and in ods.
//!
//! `cargo run --example encrypted -- <folder>`

#![expect(clippy::panic, reason = "an example: bad arguments end it")]

use std::path::Path;

use cellstream::{DocumentProperties, Result, SheetOptions, Value, WriteOptions, create_path};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder] = args.as_slice() else {
        panic!("usage: encrypted <folder>");
    };
    for name in ["written.xlsx", "written.ods"] {
        let mut properties = DocumentProperties::default();
        properties.title = Some("a secret title".into());
        let options = WriteOptions::default()
            .password("pàss€1")
            .properties(properties);
        let mut writer = create_path(Path::new(folder).join(name), options)?;
        writer.start_sheet("secret", SheetOptions::default())?;
        let cells = [
            Value::String("segreto"),
            Value::Number(1234.5),
            Value::Bool(true),
        ];
        let cells = (0..).zip(cells.map(Into::into));
        writer.add_row(0, cells, None)?;
        writer.finish()?;
    }
    Ok(())
}
