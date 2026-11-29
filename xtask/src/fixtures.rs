//! `libreoffice fixtures`: the xlsx fixtures saved by Excel, converted into
//! ods by `LibreOffice` headless, for the dialect of `LibreOffice` (spec
//! §12, Q16 of the phase 6 grilling).

use std::path::{Path, PathBuf};

use crate::libreoffice::{prepare_profile, run};

/// The ods export of `LibreOffice` (`calc8`).
const ODS_FILTER: &str = "ods:calc8";

/// The xlsx in `excel`, sorted by name; only those named in `only` (the
/// name without `.xlsx`) when it is not empty.
pub fn select(excel: &Path, only: &[&str]) -> Result<Vec<PathBuf>, String> {
    let entries =
        std::fs::read_dir(excel).map_err(|error| format!("{}: {error}", excel.display()))?;
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("xlsx"))
        })
        .collect();
    files.sort();
    if only.is_empty() {
        return Ok(files);
    }
    let stem = |path: &PathBuf| {
        path.file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
    };
    if let Some(missing) = only.iter().find(|name| {
        !files
            .iter()
            .any(|path| stem(path).as_deref() == Some(**name))
    }) {
        return Err(format!("{missing}.xlsx is not in {}", excel.display()));
    }
    files.retain(|path| stem(path).is_some_and(|stem| only.contains(&stem.as_str())));
    Ok(files)
}

/// Converts the xlsx of `excel` (only those in `only`, when given) into ods
/// in `out` with `LibreOffice` (`CELLSTREAM_SOFFICE`), through a profile in
/// `work`, one at a time, and lists at the end the files not converted.
pub fn fixtures_command(
    excel: &Path,
    out: &Path,
    work: &Path,
    only: &[&str],
) -> Result<(), String> {
    let soffice = std::env::var("CELLSTREAM_SOFFICE")
        .map_err(|_| "CELLSTREAM_SOFFICE must be the path of soffice".to_owned())?;
    let files = select(excel, only)?;
    let profile = work.join("profile");
    std::fs::create_dir_all(out).map_err(|error| format!("{}: {error}", out.display()))?;
    let mut failed = Vec::new();
    for (at, path) in files.iter().enumerate() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        eprintln!("{}/{} {name}", at + 1, files.len());
        let ods = out.join(path.with_extension("ods").file_name().unwrap_or_default());
        // Removed first: soffice may end without error and without a file.
        let _ = std::fs::remove_file(&ods);
        let outcome = prepare_profile(&profile)
            .and_then(|()| run(&soffice, &profile, ODS_FILTER, path, out))
            .and_then(|()| {
                if ods.is_file() {
                    Ok(())
                } else {
                    Err("LibreOffice wrote no ods".to_owned())
                }
            });
        if let Err(error) = outcome {
            failed.push(format!("{name}: {error}"));
        }
    }
    println!(
        "{} converted into {}",
        files.len() - failed.len(),
        out.display()
    );
    if !failed.is_empty() {
        println!("Not converted:\n{}", failed.join("\n"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(names: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for name in names {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        dir
    }

    fn names(files: &[PathBuf]) -> Vec<String> {
        files
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn select_takes_every_xlsx_in_order_and_nothing_else() {
        let dir = folder(&[
            "values.xlsx",
            "a.XLSX",
            "macro.xlsm",
            "values.ods",
            "README.md",
        ]);
        let files = select(dir.path(), &[]).unwrap();
        assert_eq!(names(&files), ["a.XLSX", "values.xlsx"]);
    }

    #[test]
    fn select_takes_only_the_named_fixtures() {
        let dir = folder(&["values.xlsx", "styles.xlsx", "merged.xlsx"]);
        let files = select(dir.path(), &["styles", "merged"]).unwrap();
        assert_eq!(names(&files), ["merged.xlsx", "styles.xlsx"]);
    }

    #[test]
    fn select_refuses_a_name_without_its_xlsx() {
        let dir = folder(&["values.xlsx"]);
        let error = select(dir.path(), &["valeus"]).unwrap_err();
        assert!(error.starts_with("valeus.xlsx is not in"), "{error}");
    }
}
