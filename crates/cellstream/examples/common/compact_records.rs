//! `compact-records.xls`: Numbers and empty Cells with a Style, side by side
//! and in alternate Styles, which cellstream writes in `RK`, `MulRk` and
//! `MulBlank` records ([MS-XLS] 2.4.220, 2.4.175, 2.4.174).

use std::path::Path;

use cellstream::{CellInput, Color, Result, Style, Value, WriteOptions, create_path};

/// The Numbers of a row.
pub(crate) const COLUMNS: usize = 10;

/// The Numbers, [`COLUMNS`] per row: the limits of an `RkNumber`, values no
/// `RkNumber` holds, and the hundredths up to 2.
pub(crate) fn numbers() -> Vec<f64> {
    let limit = f64::from(1 << 29);
    let mut numbers = vec![
        0.0,
        limit - 1.0,
        limit,
        -limit,
        -limit - 1.0,
        (limit - 1.0) / 100.0,
        limit / 100.0,
        -limit / 100.0,
        0.1 + 0.2,
        1.0 / 3.0,
        1.5,
        -1.23,
        1e300,
        -1e-300,
        1.005,
        1234.56,
        // The last bit an `RkNumber` holds of a double, and the next one.
        f64::from_bits(0x3FF0_0004_0000_0000),
        f64::from_bits(0x3FF0_0002_0000_0000),
        1e15,
        -7.0,
    ];
    numbers.extend((0..=200).map(|n| f64::from(n) / 100.0));
    numbers
}

/// The fill of the Cells in odd columns, then of those in even ones.
pub(crate) const FILLS: [Color; 2] = [Color::rgb(0xFF, 0xFF, 0), Color::rgb(0, 0xFF, 0xFF)];

/// Writes the File: the Numbers in the Sheet `numbers`, a row of empty Cells
/// in the Sheet `blanks`.
pub(crate) fn write(dir: &Path) -> Result<()> {
    let mut writer = create_path(dir.join("compact-records.xls"), WriteOptions::default())?;
    let mut styles = Vec::new();
    for fill in FILLS {
        let mut style = Style::default();
        style.fill = Some(fill);
        styles.push(writer.add_style(style)?);
    }
    let style = |column: u16| styles[usize::from(column % 2)];
    writer.start_sheet("numbers", &[])?;
    for (row, numbers) in (0..).zip(numbers().chunks(COLUMNS)) {
        let cells = (0..)
            .zip(numbers)
            .map(|(column, &n)| (column, CellInput::new(n).with_style(style(column))));
        writer.add_row(row, cells, None)?;
    }
    writer.start_sheet("blanks", &[])?;
    let blanks = (0..10).map(|c| (c, CellInput::new(Value::Empty).with_style(style(c))));
    writer.add_row(0, blanks, None)?;
    writer.finish()?;
    Ok(())
}
