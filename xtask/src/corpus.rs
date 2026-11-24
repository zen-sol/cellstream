//! The test corpus: `corpus/manifest.toml` and the files it lists (spec §12).

use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};
use toml::{Table, Value};

/// `corpus/manifest.toml`: one section per project, one line per file.
#[derive(Debug)]
pub struct Manifest {
    pub source: Vec<Source>,
}

/// A project of the corpus, pinned to a commit.
#[derive(Debug)]
pub struct Source {
    /// The folder of its files under `corpus/files/`.
    pub name: String,
    /// `owner/repo` on GitHub.
    pub repo: String,
    pub commit: String,
    pub files: Vec<File>,
}

/// A file of a project, by its path in the repo.
#[derive(Debug)]
pub struct File {
    pub path: String,
    pub sha256: String,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self, String> {
        let error = |message: &str| format!("corpus/manifest.toml: {message}");
        let table: Table = text
            .parse()
            .map_err(|e: toml::de::Error| error(&e.to_string()))?;
        let source = tables(&table, "source")
            .ok_or_else(|| error("`source` is not an array of tables"))?
            .map(|source| {
                let files = tables(source, "files")?
                    .map(|file| {
                        Some(File {
                            path: string(file, "path")?,
                            sha256: string(file, "sha256")?,
                        })
                    })
                    .collect::<Option<_>>()?;
                Some(Source {
                    name: string(source, "name")?,
                    repo: string(source, "repo")?,
                    commit: string(source, "commit")?,
                    files,
                })
            })
            .collect::<Option<_>>()
            .ok_or_else(|| error("a source or a file misses a key"))?;
        Ok(Self { source })
    }
}

/// The tables of the array `key`, none when it is missing.
fn tables<'a>(table: &'a Table, key: &str) -> Option<impl Iterator<Item = &'a Table>> {
    let items = match table.get(key) {
        None => &[][..],
        Some(Value::Array(items)) => items,
        Some(_) => return None,
    };
    items
        .iter()
        .map(Value::as_table)
        .collect::<Option<Vec<_>>>()
        .map(Vec::into_iter)
}

fn string(table: &Table, key: &str) -> Option<String> {
    table.get(key)?.as_str().map(str::to_owned)
}

impl Source {
    /// The raw URL of `file` at the pinned commit.
    fn url(&self, file: &File) -> String {
        let mut url = format!(
            "https://raw.githubusercontent.com/{}/{}/",
            self.repo, self.commit
        );
        for byte in file.path.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
                url.push(char::from(byte));
            } else {
                let _ = write!(url, "%{byte:02X}");
            }
        }
        url
    }
}

/// Downloads the missing files of `root/manifest.toml` into `root/files`.
pub fn fetch_command(root: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(root.join("manifest.toml"))
        .map_err(|error| format!("corpus/manifest.toml: {error}"))?;
    fetch(&Manifest::parse(&text)?, &root.join("files"), curl)
}

/// Saves every file of `manifest` missing from `dir`, or different from its
/// sha256, as `dir/<source>/<path>`. A file that fails is not saved; the
/// others go on, and the error lists every failure.
pub fn fetch(
    manifest: &Manifest,
    dir: &Path,
    download: impl Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let mut failures = Vec::new();
    for source in &manifest.source {
        for file in &source.files {
            let Some(target) = target(dir, source, file) else {
                failures.push(format!(
                    "{}/{}: not a relative path",
                    source.name, file.path
                ));
                continue;
            };
            if std::fs::read(&target).is_ok_and(|bytes| sha256(&bytes) == file.sha256) {
                continue;
            }
            if let Err(error) = fetch_file(&source.url(file), &target, &file.sha256, &download) {
                failures.push(format!("{}/{}: {error}", source.name, file.path));
            }
        }
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} files failed:\n{}",
            failures.len(),
            failures.join("\n")
        ))
    }
}

fn target(dir: &Path, source: &Source, file: &File) -> Option<PathBuf> {
    let path = Path::new(&file.path);
    let relative = |path: &Path| {
        path.components()
            .all(|part| matches!(part, Component::Normal(_)))
    };
    (relative(Path::new(&source.name)) && relative(path)).then(|| dir.join(&source.name).join(path))
}

fn fetch_file(
    url: &str,
    target: &Path,
    expected: &str,
    download: impl Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let bytes = download(url)?;
    let actual = sha256(&bytes);
    if actual != expected {
        return Err(format!("sha256 {actual}, expected {expected}"));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(target, bytes).map_err(|error| error.to_string())
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// Downloads `url` with the `curl` of the system (Windows 10 and later,
/// every Linux runner), so that `xtask` needs no TLS stack.
fn curl(url: &str) -> Result<Vec<u8>, String> {
    let output = Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--retry",
            "3",
            url,
        ])
        .output()
        .map_err(|error| format!("curl: {error}"))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"
[[source]]
name = "demo"
repo = "owner/demo"
commit = "0123456789abcdef0123456789abcdef01234567"
license = "MIT"
files = [
    { path = "tests/a b.xlsx", sha256 = "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb" },
    { path = "tests/b.xls", sha256 = "3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d" },
]
"#;

    // sha256("a") and sha256("b"), from the FIPS 180-2 examples' tooling.
    fn serve(url: &str) -> Result<Vec<u8>, String> {
        match url {
            "https://raw.githubusercontent.com/owner/demo/0123456789abcdef0123456789abcdef01234567/tests/a%20b.xlsx" => {
                Ok(b"a".to_vec())
            }
            "https://raw.githubusercontent.com/owner/demo/0123456789abcdef0123456789abcdef01234567/tests/b.xls" => {
                Ok(b"b".to_vec())
            }
            _ => Err(format!("404 {url}")),
        }
    }

    #[test]
    fn fetch_saves_every_file_under_the_source_name() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::parse(MANIFEST).unwrap();

        fetch(&manifest, dir.path(), serve).unwrap();

        assert_eq!(
            std::fs::read(dir.path().join("demo/tests/a b.xlsx")).unwrap(),
            b"a"
        );
        assert_eq!(
            std::fs::read(dir.path().join("demo/tests/b.xls")).unwrap(),
            b"b"
        );
    }

    #[test]
    fn fetch_skips_the_failures_and_lists_them_at_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let text = MANIFEST
            .replace("ca978112", "00000000")
            .replace("b.xls\"", "c.xls\"");
        let manifest = Manifest::parse(&text).unwrap();

        let error = fetch(&manifest, dir.path(), serve).unwrap_err();

        assert!(!dir.path().join("demo/tests/a b.xlsx").exists());
        assert!(!dir.path().join("demo/tests/c.xls").exists());
        assert!(error.starts_with("2 files failed:"), "{error}");
        assert!(
            error.contains("demo/tests/a b.xlsx: sha256 ca978112"),
            "{error}"
        );
        assert!(error.contains("demo/tests/c.xls: 404"), "{error}");
    }

    #[test]
    fn fetch_downloads_only_the_files_missing_or_different() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::parse(MANIFEST).unwrap();
        std::fs::create_dir_all(dir.path().join("demo/tests")).unwrap();
        std::fs::write(dir.path().join("demo/tests/a b.xlsx"), b"a").unwrap();
        std::fs::write(dir.path().join("demo/tests/b.xls"), b"stale").unwrap();
        let asked = std::cell::RefCell::new(Vec::new());

        fetch(&manifest, dir.path(), |url| {
            asked
                .borrow_mut()
                .push(url.rsplit('/').next().unwrap().to_owned());
            serve(url)
        })
        .unwrap();

        assert_eq!(asked.into_inner(), ["b.xls"]);
        assert_eq!(
            std::fs::read(dir.path().join("demo/tests/b.xls")).unwrap(),
            b"b"
        );
    }

    #[test]
    fn fetch_refuses_a_path_outside_the_source_folder() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::parse(&MANIFEST.replace("tests/b.xls", "../b.xls")).unwrap();

        let error = fetch(&manifest, dir.path(), serve).unwrap_err();

        assert!(
            error.contains("demo/../b.xls: not a relative path"),
            "{error}"
        );
        assert!(!dir.path().join("b.xls").exists());
    }
}
