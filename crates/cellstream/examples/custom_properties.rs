//! The custom Document Properties of cellstream that Excel opens
//! (`make-fixtures.ps1 -Only custom-properties`): `written` in xlsx, xls and
//! ods, with a property of each kind.
//!
//! `cargo run --example custom_properties -- <folder>`

#![expect(clippy::panic, reason = "an example: bad arguments end it")]

use std::path::Path;

use cellstream::{DocumentProperties, PropertyValue, Result, Timestamp, WriteOptions, create_path};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [folder] = args.as_slice() else {
        panic!("usage: custom_properties <folder>");
    };
    let text = |text: &str| PropertyValue::String(text.to_owned());
    let mut properties = DocumentProperties::default();
    properties.title = Some("Title".into());
    properties.custom = [
        ("Text", text("è 日本語 😀 <&>\r\nline")),
        ("Escape", text("a_x0041_b")),
        ("Empty", text("")),
        ("Long", text(&"x".repeat(32_767))),
        ("Integer", PropertyValue::Number(42.0)),
        ("Large", PropertyValue::Number(-1.5e300)),
        ("Decimal", PropertyValue::Number(0.1)),
        ("Yes", PropertyValue::Bool(true)),
        ("No", PropertyValue::Bool(false)),
        (
            "Date",
            PropertyValue::Timestamp(Timestamp::from_unix_seconds(1_798_104_600)),
        ),
        ("è \"日本語\" <&> _x0041_", text("name")),
        ("Title", text("custom")),
        (&"n".repeat(255), text("longest name")),
    ]
    .map(|(name, value)| (name.to_owned(), value))
    .into();
    for extension in ["xlsx", "xls", "ods"] {
        let path = Path::new(folder).join(format!("written.{extension}"));
        let options = WriteOptions::default().properties(properties.clone());
        let mut writer = create_path(path, options)?;
        writer.start_sheet("custom", &[])?;
        writer.finish()?;
    }
    Ok(())
}
