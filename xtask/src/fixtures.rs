//! `libreoffice fixtures`: the xlsx fixtures saved by Excel, converted into
//! ods by `LibreOffice` headless, for the dialect of `LibreOffice` (spec
//! §12, Q16 of the phase 6 grilling).

use std::path::{Path, PathBuf};

use crate::soffice::Soffice;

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
/// `work`, one at a time; an error at the end lists the files not converted.
pub fn fixtures_command(
    excel: &Path,
    out: &Path,
    work: &Path,
    only: &[&str],
) -> Result<(), String> {
    let soffice = Soffice::from_env(work.join("profile"))?;
    let files = select(excel, only)?;
    std::fs::create_dir_all(out).map_err(|error| format!("{}: {error}", out.display()))?;
    let converted = convert_all(&files, out, |path, ods| {
        soffice.convert_to(ODS_FILTER, path, ods)
    })?;
    println!("{converted} converted into {}", out.display());
    Ok(())
}

/// Converts each of `files` into the ods of the same name in `out` with
/// `convert`: a failure does not stop the others, and the error lists
/// every failure at the end, as `corpus fetch` does. The count converted
/// otherwise.
fn convert_all(
    files: &[PathBuf],
    out: &Path,
    convert: impl Fn(&Path, &Path) -> Result<(), String>,
) -> Result<usize, String> {
    let mut failed = Vec::new();
    for (at, path) in files.iter().enumerate() {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        eprintln!("{}/{} {name}", at + 1, files.len());
        let ods = out.join(path.with_extension("ods").file_name().unwrap_or_default());
        if let Err(error) = convert(path, &ods) {
            failed.push(format!("{name}: {error}"));
        }
    }
    if failed.is_empty() {
        Ok(files.len())
    } else {
        Err(format!(
            "{} files not converted:\n{}",
            failed.len(),
            failed.join("\n")
        ))
    }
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
    fn convert_all_goes_on_after_a_failure_and_lists_it_at_the_end() {
        let tried = std::cell::RefCell::new(Vec::new());
        let files = [PathBuf::from("a.xlsx"), PathBuf::from("b.xlsx")];
        let error = convert_all(&files, Path::new("out"), |path, ods| {
            tried.borrow_mut().push(ods.to_path_buf());
            if path.ends_with("a.xlsx") {
                Err("crashed".to_owned())
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert_eq!(
            tried.into_inner(),
            [Path::new("out/a.ods"), Path::new("out/b.ods")]
        );
        assert_eq!(error, "1 files not converted:\na.xlsx: crashed");
    }

    #[test]
    fn convert_all_counts_the_files_converted() {
        let files = [PathBuf::from("a.xlsx")];
        assert_eq!(convert_all(&files, Path::new("out"), |_, _| Ok(())), Ok(1));
    }

    #[test]
    fn select_refuses_a_name_without_its_xlsx() {
        let dir = folder(&["values.xlsx"]);
        let error = select(dir.path(), &["valeus"]).unwrap_err();
        assert!(error.starts_with("valeus.xlsx is not in"), "{error}");
    }
}
