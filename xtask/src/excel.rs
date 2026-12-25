//! `excel compare`: the Values and the Formulas of the files that
//! `scripts/excel.ps1` opened in Excel desktop against the xlsx copies Excel
//! saved of them after a full recalculation (spec §12, §13, #50).

use std::collections::BTreeMap;
use std::path::Path;

use cellstream::{ReadOptions, Value, open_path};

use crate::libreoffice::{a1, same_number};

/// The Cells of a Sheet that hold something, by row and column (0-based).
type Cells = BTreeMap<(u32, u16), Content>;

/// What a Cell holds.
struct Content {
    /// The Value when it is a Number, compared with a tolerance.
    number: Option<f64>,
    /// The Value in its `Debug` form.
    value: String,
    formula: Option<String>,
}

/// Compares each pair of `list`, a line `<file>\t<copy>` for each file Excel
/// opened, and prints the differences; an error when there are some. With
/// `known`, whose lines are `<file name>: <difference>`, `#` for a comment,
/// a difference it holds is expected, and one that is missing is printed too.
pub fn compare_command(list: &Path, known: Option<&Path>) -> Result<(), String> {
    let read =
        |path: &Path| std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()));
    let text = read(list)?;
    let known = known.map(read).transpose()?.unwrap_or_default();
    let (mut files, mut differing) = (0, 0);
    for line in text.lines() {
        let (file, copy) = line
            .split_once('\t')
            .ok_or_else(|| format!("{}: no tab in {line:?}", list.display()))?;
        files += 1;
        let found = differences(Path::new(file), Path::new(copy))
            .unwrap_or_else(|error| vec![format!("not compared: {error}")]);
        let name = Path::new(file).file_name().unwrap_or_default();
        let found = unexpected(&name.to_string_lossy(), found, &known);
        if !found.is_empty() {
            differing += 1;
            println!("{file}");
            for line in found {
                println!("  {line}");
            }
        }
    }
    println!("{files} files compared, {differing} with differences");
    if differing == 0 {
        Ok(())
    } else {
        Err("Excel does not show what cellstream reads".to_owned())
    }
}

/// The differences `found` in the file `name` that are not in `known`, then
/// those of `known` that are not `found`.
fn unexpected(name: &str, found: Vec<String>, known: &str) -> Vec<String> {
    let mut known: Vec<&str> = known
        .lines()
        .filter_map(|line| line.strip_prefix(name)?.strip_prefix(": "))
        .collect();
    let mut lines = found;
    lines.retain(|line| {
        let at = known.iter().position(|known| known == line);
        if let Some(at) = at {
            known.swap_remove(at);
        }
        at.is_none()
    });
    lines.extend(known.iter().map(|line| format!("no longer: {line}")));
    lines
}

/// One line for each Sheet or Cell that `file` and `copy` do not share:
/// what cellstream reads in `file`, then in `copy`.
fn differences(file: &Path, copy: &Path) -> Result<Vec<String>, String> {
    let (ours, theirs) = (read(file)?, read(copy)?);
    let names = |sheets: &[(String, Cells)]| -> Vec<String> {
        sheets.iter().map(|(name, _)| name.clone()).collect()
    };
    if names(&ours) != names(&theirs) {
        return Ok(vec![format!(
            "Sheets: {:?} | {:?}",
            names(&ours),
            names(&theirs)
        )]);
    }
    let mut found = Vec::new();
    for ((sheet, ours), (_, mut theirs)) in ours.into_iter().zip(theirs) {
        for (at, content) in ours {
            let other = theirs.remove(&at);
            if !other.as_ref().is_some_and(|other| same(&content, other)) {
                found.push(line(&sheet, at, Some(&content), other.as_ref()));
            }
        }
        for (at, other) in theirs {
            found.push(line(&sheet, at, None, Some(&other)));
        }
    }
    Ok(found)
}

fn same(ours: &Content, theirs: &Content) -> bool {
    let value = match (ours.number, theirs.number) {
        (Some(ours), Some(theirs)) => same_number(ours, theirs),
        _ => ours.value == theirs.value,
    };
    value && ours.formula == theirs.formula
}

fn line(sheet: &str, at: (u32, u16), ours: Option<&Content>, theirs: Option<&Content>) -> String {
    let shown = |content: Option<&Content>| {
        content.map_or_else(
            || "nothing".to_owned(),
            |content| {
                // A String can hold 32,767 characters.
                let value: String = content.value.chars().take(100).collect();
                match &content.formula {
                    Some(formula) => {
                        let formula: String = formula.chars().take(100).collect();
                        format!("{value} {formula}")
                    }
                    None => value,
                }
            },
        )
    };
    format!(
        "{sheet}!{}: {} | {}",
        a1(at.0 as usize, usize::from(at.1)),
        shown(ours),
        shown(theirs)
    )
}

/// The Sheets of the workbook at `path`, by name, with their Cells.
fn read(path: &Path) -> Result<Vec<(String, Cells)>, String> {
    let error = |error: cellstream::Error| format!("{}: {error}", path.display());
    let mut reader = open_path(path, ReadOptions::default()).map_err(error)?;
    let names: Vec<String> = reader
        .sheets()
        .map_err(error)?
        .iter()
        .map(|sheet| sheet.name().to_owned())
        .collect();
    let mut sheets = Vec::new();
    for (index, name) in names.into_iter().enumerate() {
        reader.select_sheet(index).map_err(error)?;
        let mut cells = Cells::new();
        while let Some(row) = reader.next_row().map_err(error)? {
            for (column, cell) in row.cells() {
                let (value, formula) = (cell.value(), cell.formula());
                // Only a Style: not compared.
                if formula.is_none() && matches!(value, Value::Empty) {
                    continue;
                }
                let content = Content {
                    number: match value {
                        Value::Number(number) => Some(number),
                        _ => None,
                    },
                    value: format!("{value:?}"),
                    formula: formula.map(std::borrow::Cow::into_owned),
                };
                cells.insert((row.index(), column), content);
            }
        }
        sheets.push((name, cells));
    }
    Ok(sheets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cellstream::{CellInput, WriteOptions, create_path};

    fn write(path: &Path, sheet: &str, cells: &[(u16, Value<'_>, Option<&str>)]) {
        let mut writer = create_path(path, WriteOptions::default()).unwrap();
        writer.start_sheet(sheet, &[]).unwrap();
        let cells = cells.iter().map(|(column, value, formula)| {
            let cell = CellInput::new(value.clone());
            let cell = match formula {
                Some(text) => cell.with_formula(text),
                None => cell,
            };
            (*column, cell)
        });
        writer.add_row(0, cells, None).unwrap();
        writer.finish().unwrap();
    }

    #[test]
    fn a_value_a_formula_or_a_cell_that_changes_is_a_difference() {
        let dir = tempfile::tempdir().unwrap();
        let (file, copy) = (dir.path().join("a.xls"), dir.path().join("b.xlsx"));
        write(
            &file,
            "S",
            &[
                (0, Value::Number(0.1), None),
                (1, Value::String("same"), None),
                (2, Value::Number(5.0), Some("=1+1")),
                (3, Value::Number(2.0), Some("=1+1")),
                (4, Value::Bool(true), None),
            ],
        );
        write(
            &copy,
            "S",
            &[
                // The last digit is not a difference.
                (0, Value::Number(0.1 + f64::EPSILON / 16.0), None),
                (1, Value::String("same"), None),
                (2, Value::Number(2.0), Some("=1+1")),
                (3, Value::Number(2.0), None),
                (5, Value::Bool(true), None),
            ],
        );
        assert_eq!(
            differences(&file, &copy).unwrap(),
            [
                "S!C1: Number(5.0) =1+1 | Number(2.0) =1+1",
                "S!D1: Number(2.0) =1+1 | Number(2.0)",
                "S!E1: Bool(true) | nothing",
                "S!F1: nothing | Bool(true)",
            ]
        );
        assert_eq!(differences(&file, &file).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_known_difference_is_expected_and_missed_when_it_goes() {
        let known = "# why\na.xls: S!A1: 1 | 2\na.xls: S!B1: 3 | 4\nb.xls: S!C1: 5 | 6\n";
        let found = vec!["S!A1: 1 | 2".to_owned(), "S!C1: 5 | 6".to_owned()];
        assert_eq!(
            unexpected("a.xls", found, known),
            ["S!C1: 5 | 6", "no longer: S!B1: 3 | 4"]
        );
    }

    #[test]
    fn sheets_with_other_names_are_a_difference() {
        let dir = tempfile::tempdir().unwrap();
        let (file, copy) = (dir.path().join("a.xlsx"), dir.path().join("b.xlsx"));
        write(&file, "S", &[]);
        write(&copy, "Recovered", &[]);
        assert_eq!(
            differences(&file, &copy).unwrap(),
            [r#"Sheets: ["S"] | ["Recovered"]"#]
        );
    }
}
