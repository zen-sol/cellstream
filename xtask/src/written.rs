//! `libreoffice written-formulas`: every Formula of the Excel fixtures
//! `function-names` and `formulas`, written by the ods Writer of cellstream
//! and converted into xlsx by `LibreOffice` headless: the oracle of the
//! function names of OpenFormula (spec §9.3, phase 6, 6.18).

use std::path::Path;

use cellstream::{CellInput, ReadOptions, Value, WriteOptions, create_path, open_path};

use crate::libreoffice::{prepare_profile, run};

/// The fixtures whose Formulas are written.
const FIXTURES: [&str; 2] = ["function-names", "formulas"];

/// The xlsx export of `LibreOffice`.
const XLSX_FILTER: &str = "xlsx:Calc Office Open XML";

/// Writes `written-<fixture>.ods` in `out` for each fixture of `excel`,
/// then converts it into `written-<fixture>.xlsx` with `LibreOffice`
/// (`CELLSTREAM_SOFFICE`) through a profile in `work`.
pub fn written_formulas_command(excel: &Path, out: &Path, work: &Path) -> Result<(), String> {
    let soffice = std::env::var("CELLSTREAM_SOFFICE")
        .map_err(|_| "CELLSTREAM_SOFFICE must be the path of soffice".to_owned())?;
    let profile = work.join("profile");
    std::fs::create_dir_all(out).map_err(|error| format!("{}: {error}", out.display()))?;
    for fixture in FIXTURES {
        let ods = out.join(format!("written-{fixture}.ods"));
        write_formulas(&excel.join(format!("{fixture}.xlsx")), &ods)?;
        let xlsx = ods.with_extension("xlsx");
        // Removed first: soffice may end without error and without a file.
        let _ = std::fs::remove_file(&xlsx);
        prepare_profile(&profile)?;
        run(&soffice, &profile, XLSX_FILTER, &ods, out)?;
        if !xlsx.is_file() {
            return Err(format!("LibreOffice wrote no {}", xlsx.display()));
        }
        println!("{} and {}", ods.display(), xlsx.display());
    }
    Ok(())
}

/// Writes to `ods` every Sheet of the xlsx at `xlsx`, by name, with only
/// its Formulas, each without Cached Result.
fn write_formulas(xlsx: &Path, ods: &Path) -> Result<(), String> {
    let error = |error: cellstream::Error| format!("{}: {error}", xlsx.display());
    let mut reader = open_path(xlsx, ReadOptions::default()).map_err(error)?;
    let names: Vec<String> = reader
        .sheets()
        .map_err(error)?
        .iter()
        .map(|sheet| sheet.name().to_owned())
        .collect();
    let mut writer = create_path(ods, WriteOptions::default()).map_err(error)?;
    for (index, name) in names.iter().enumerate() {
        writer.start_sheet(name, &[]).map_err(error)?;
        reader.select_sheet(index).map_err(error)?;
        while let Some(row) = reader.next_row().map_err(error)? {
            let formulas: Vec<(u16, String)> = row
                .cells()
                .filter_map(|(column, cell)| Some((column, cell.formula()?.into_owned())))
                .collect();
            let cells = formulas
                .iter()
                .map(|(column, text)| (*column, CellInput::new(Value::Empty).with_formula(text)));
            writer.add_row(row.index(), cells, None).map_err(error)?;
        }
    }
    writer.finish().map_err(error)?;
    Ok(())
}
