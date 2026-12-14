//! The test corpus: `corpus/manifest.toml` and the files it lists (spec §12).

use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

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
    /// The SPDX license of the repo, as GitHub reports it.
    pub license: String,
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
                    license: string(source, "license")?,
                    files,
                })
            })
            .collect::<Option<_>>()
            .ok_or_else(|| error("a source or a file misses a key"))?;
        Ok(Self { source })
    }

    /// The text of `corpus/manifest.toml`: the header, then one section
    /// per source.
    pub fn render(&self) -> String {
        let quote = |text: &str| Value::String(text.to_owned()).to_string();
        let mut text = HEADER.to_owned();
        for source in &self.source {
            let _ = write!(
                text,
                "\n[[source]]\nname = {}\nrepo = {}\ncommit = {}\nlicense = {}\nfiles = [\n",
                quote(&source.name),
                quote(&source.repo),
                quote(&source.commit),
                quote(&source.license),
            );
            for file in &source.files {
                let _ = writeln!(
                    text,
                    "    {{ path = {}, sha256 = {} }},",
                    quote(&file.path),
                    quote(&file.sha256)
                );
            }
            text.push_str("]\n");
        }
        text
    }
}

const HEADER: &str = "\
# The test corpus (spec §12): the xlsx, xlsm, xls, ods and csv files of other projects,
# downloaded into corpus/files/<name>/<path> by `cargo xtask corpus fetch`.
# Only the files, never their test code nor their expected values.
#
# Written by `cargo xtask corpus pin <owner/repo>`, one [[source]] per
# project, pinned to the head of its default branch; never edited by hand.
";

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
    /// The raw URL of the file at `path` at the pinned commit.
    fn url(&self, path: &str) -> String {
        let mut url = format!(
            "https://raw.githubusercontent.com/{}/{}/",
            self.repo, self.commit
        );
        for byte in path.bytes() {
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
/// others go on, and the error lists every failure, in the order of the
/// manifest. Eight downloads run at once.
pub fn fetch(
    manifest: &Manifest,
    dir: &Path,
    download: impl Fn(&str) -> Result<Vec<u8>, String> + Sync,
) -> Result<(), String> {
    let files: Vec<(&Source, &File)> = manifest
        .source
        .iter()
        .flat_map(|source| source.files.iter().map(move |file| (source, file)))
        .collect();
    let fetch_one = |(source, file): (&Source, &File)| -> Result<(), String> {
        let target =
            target(dir, source, &file.path).ok_or_else(|| "not a relative path".to_owned())?;
        if std::fs::read(&target).is_ok_and(|bytes| sha256(&bytes) == file.sha256) {
            return Ok(());
        }
        let bytes = download(&source.url(&file.path))?;
        let actual = sha256(&bytes);
        if actual != file.sha256 {
            return Err(format!("sha256 {actual}, expected {}", file.sha256));
        }
        save(&target, &bytes)
    };
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&(source, file)) = files.get(at) else {
                        break;
                    };
                    if let Err(error) = fetch_one((source, file)) {
                        let failure = format!("{}/{}: {error}", source.name, file.path);
                        failed
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((at, failure));
                    }
                }
            });
        }
    });
    let mut failed = failed.into_inner().unwrap_or_else(PoisonError::into_inner);
    failed.sort();
    let failures: Vec<String> = failed.into_iter().map(|(_, failure)| failure).collect();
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

/// Writes the section of `repo` into `manifest`, pinned to the head of its
/// default branch, with every xlsx, xlsm, xls, ods and csv of its tree; saves the
/// files into `dir` on the way. GitHub lists only the paths: no file other
/// than a spreadsheet or a csv is downloaded (clean-room, spec §3). `license`
/// replaces the one of GitHub, and is needed when GitHub cannot tell it.
/// The section is named after the repo, in lower case: a name already taken
/// by another repo (a fork) is an error.
pub fn pin(
    manifest: &mut Manifest,
    repo: &str,
    license: Option<&str>,
    dir: &Path,
    download: impl Fn(&str) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    let name = repo.rsplit('/').next().unwrap_or(repo).to_ascii_lowercase();
    if let Some(other) = manifest
        .source
        .iter()
        .find(|other| other.name == name && !other.repo.eq_ignore_ascii_case(repo))
    {
        return Err(format!(
            "{repo}: the name `{name}` is taken by {}",
            other.repo
        ));
    }
    let api = |path: &str| -> Result<serde_json::Value, String> {
        let url = format!("https://api.github.com/repos/{repo}{path}");
        serde_json::from_slice(&download(&url)?).map_err(|error| format!("{url}: {error}"))
    };
    let missing = |key: &str| format!("{repo}: GitHub gave no {key}");
    let info = api("")?;
    let license = license
        .or_else(|| info["license"]["spdx_id"].as_str())
        .filter(|license| *license != "NOASSERTION")
        .ok_or_else(|| {
            format!(
                "GitHub cannot tell the license of {repo}: \
                 give it as `cargo xtask corpus pin {repo} <SPDX>`"
            )
        })?
        .to_owned();
    let branch = info["default_branch"]
        .as_str()
        .ok_or_else(|| missing("default branch"))?;
    let commit = api(&format!("/commits/{branch}"))?["sha"]
        .as_str()
        .ok_or_else(|| missing("commit"))?
        .to_owned();
    let tree = api(&format!("/git/trees/{commit}?recursive=1"))?;
    if tree["truncated"] != false {
        return Err(format!("{repo}: GitHub truncated the tree"));
    }
    let mut paths: Vec<&str> = tree["tree"]
        .as_array()
        .ok_or_else(|| missing("tree"))?
        .iter()
        .filter(|entry| entry["type"] == "blob")
        .filter_map(|entry| entry["path"].as_str())
        .filter(|path| {
            let extension = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
            matches!(
                extension.as_deref(),
                Some("xlsx" | "xlsm" | "xls" | "ods" | "csv")
            )
        })
        .collect();
    paths.sort_unstable();

    let mut source = Source {
        name,
        repo: repo.to_owned(),
        commit,
        license,
        files: Vec::new(),
    };
    for path in paths {
        let failed = |error: String| format!("{}/{path}: {error}", source.name);
        let target =
            target(dir, &source, path).ok_or_else(|| failed("not a relative path".to_owned()))?;
        let bytes = download(&source.url(path)).map_err(failed)?;
        save(&target, &bytes).map_err(failed)?;
        source.files.push(File {
            path: path.to_owned(),
            sha256: sha256(&bytes),
        });
    }
    manifest.source.retain(|other| other.name != source.name);
    manifest.source.push(source);
    manifest.source.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(())
}

/// Pins `repo` in `root/manifest.toml`, saving its files into `root/files`.
pub fn pin_command(root: &Path, repo: &str, license: Option<&str>) -> Result<(), String> {
    let path = root.join("manifest.toml");
    let text =
        std::fs::read_to_string(&path).map_err(|error| format!("corpus/manifest.toml: {error}"))?;
    let mut manifest = Manifest::parse(&text)?;
    pin(&mut manifest, repo, license, &root.join("files"), curl)?;
    std::fs::write(&path, manifest.render())
        .map_err(|error| format!("corpus/manifest.toml: {error}"))
}

/// Where a file of `source` goes under `dir`; `None` for a path that would
/// leave its folder.
pub fn target(dir: &Path, source: &Source, path: &str) -> Option<PathBuf> {
    let relative = |path: &Path| {
        path.components()
            .all(|part| matches!(part, Component::Normal(_)))
    };
    let path = Path::new(path);
    (relative(Path::new(&source.name)) && relative(path)).then(|| dir.join(&source.name).join(path))
}

fn save(target: &Path, bytes: &[u8]) -> Result<(), String> {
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
        // In the order of the manifest, whatever thread failed first.
        assert!(error.find("a b.xlsx") < error.find("c.xls"), "{error}");
    }

    #[test]
    fn fetch_downloads_only_the_files_missing_or_different() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::parse(MANIFEST).unwrap();
        std::fs::create_dir_all(dir.path().join("demo/tests")).unwrap();
        std::fs::write(dir.path().join("demo/tests/a b.xlsx"), b"a").unwrap();
        std::fs::write(dir.path().join("demo/tests/b.xls"), b"stale").unwrap();
        let asked = Mutex::new(Vec::new());

        fetch(&manifest, dir.path(), |url| {
            asked
                .lock()
                .unwrap()
                .push(url.rsplit('/').next().unwrap().to_owned());
            serve(url)
        })
        .unwrap();

        assert_eq!(asked.into_inner().unwrap(), ["b.xls"]);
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

    const PINNED: &str = "89abcdef0123456789abcdef0123456789abcdef";

    // The GitHub REST API: the repo, the head of its default branch, the
    // recursive tree; then the raw files at the pinned commit.
    fn github(url: &str) -> Result<Vec<u8>, String> {
        let raw = format!("https://raw.githubusercontent.com/owner/Demo/{PINNED}/");
        let body = match url {
            "https://api.github.com/repos/owner/Demo" => {
                r#"{"default_branch": "trunk", "license": {"spdx_id": "Apache-2.0"}}"#
            }
            "https://api.github.com/repos/owner/Demo/commits/trunk" => {
                &format!(r#"{{"sha": "{PINNED}"}}"#)
            }
            u if u
                == format!(
                    "https://api.github.com/repos/owner/Demo/git/trees/{PINNED}?recursive=1"
                ) =>
            {
                r#"{"truncated": false, "tree": [
                    {"path": "src/lib.rs", "type": "blob"},
                    {"path": "data/z.xls", "type": "blob"},
                    {"path": "data/b.XLSM", "type": "blob"},
                    {"path": "data/a b.xlsx", "type": "blob"},
                    {"path": "data/sub.xlsx", "type": "tree"},
                    {"path": "data/c.xlsb", "type": "blob"},
                    {"path": "csvs/d.CSV", "type": "blob"},
                    {"path": "data/e.tsv", "type": "blob"},
                    {"path": "data/y.ods", "type": "blob"}
                ]}"#
            }
            u if u == format!("{raw}data/a%20b.xlsx") => "a",
            u if u == format!("{raw}data/b.XLSM") => "b",
            u if u == format!("{raw}data/y.ods") => "ab",
            u if u == format!("{raw}data/z.xls") => "abc",
            u if u == format!("{raw}csvs/d.CSV") => "",
            _ => return Err(format!("404 {url}")),
        };
        Ok(body.as_bytes().to_vec())
    }

    #[test]
    fn pin_writes_the_section_of_the_repo_with_its_spreadsheets_ods_and_csv() {
        let dir = tempfile::tempdir().unwrap();
        let mut manifest = Manifest { source: Vec::new() };

        pin(&mut manifest, "owner/Demo", None, dir.path(), github).unwrap();

        assert_eq!(
            manifest.render(),
            format!(
                r#"{HEADER}
[[source]]
name = "demo"
repo = "owner/Demo"
commit = "{PINNED}"
license = "Apache-2.0"
files = [
    {{ path = "csvs/d.CSV", sha256 = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855" }},
    {{ path = "data/a b.xlsx", sha256 = "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb" }},
    {{ path = "data/b.XLSM", sha256 = "3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d" }},
    {{ path = "data/y.ods", sha256 = "fb8e20fc2e4c3f248c60c39bd652f3c1347298bb977b8b4d5903b85055620603" }},
    {{ path = "data/z.xls", sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad" }},
]
"#
            )
        );
        assert_eq!(
            std::fs::read(dir.path().join("demo/data/z.xls")).unwrap(),
            b"abc"
        );
    }

    #[test]
    fn pin_replaces_the_section_of_the_repo_and_keeps_the_others_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut manifest = Manifest::parse(
            &MANIFEST
                .replace("\"demo\"", "\"zeta\"")
                .replace("owner/demo", "owner/zeta"),
        )
        .unwrap();
        pin(&mut manifest, "owner/Demo", None, dir.path(), github).unwrap();
        manifest.source[0].commit = "old".to_owned();

        pin(&mut manifest, "owner/Demo", None, dir.path(), github).unwrap();

        let names: Vec<_> = manifest
            .source
            .iter()
            .map(|s| (&*s.name, &*s.commit))
            .collect();
        assert_eq!(
            names,
            [
                ("demo", PINNED),
                ("zeta", "0123456789abcdef0123456789abcdef01234567")
            ]
        );
        let again = Manifest::parse(&manifest.render()).unwrap();
        assert_eq!(again.render(), manifest.render());
    }

    // A fork has the name of its upstream: it must not take its section nor
    // write into its folder. The same repo in other case is the same section.
    #[test]
    fn pin_refuses_a_name_taken_by_another_repo() {
        let dir = tempfile::tempdir().unwrap();
        let mut manifest = Manifest::parse(&MANIFEST.replace("owner/demo", "fork/demo")).unwrap();

        let error = pin(&mut manifest, "owner/Demo", None, dir.path(), github).unwrap_err();

        assert!(error.contains("fork/demo"), "{error}");
        assert_eq!(manifest.source[0].repo, "fork/demo");
        assert!(!dir.path().join("demo").exists());

        let mut manifest = Manifest::parse(MANIFEST).unwrap();
        pin(&mut manifest, "owner/Demo", None, dir.path(), github).unwrap();
        assert_eq!(manifest.source.len(), 1);
        assert_eq!(manifest.source[0].repo, "owner/Demo");
    }

    // GitHub cannot always tell the license (NOASSERTION, or none): then it
    // must be given, and a given license wins.
    #[test]
    fn pin_asks_for_the_license_github_cannot_tell() {
        let dir = tempfile::tempdir().unwrap();
        let mut manifest = Manifest { source: Vec::new() };
        let unknown = |url: &str| {
            github(url).map(|body| {
                String::from_utf8(body)
                    .unwrap()
                    .replace("Apache-2.0", "NOASSERTION")
                    .into_bytes()
            })
        };

        let error = pin(&mut manifest, "owner/Demo", None, dir.path(), unknown).unwrap_err();
        assert!(error.contains("corpus pin owner/Demo <SPDX>"), "{error}");
        assert!(manifest.source.is_empty());

        pin(
            &mut manifest,
            "owner/Demo",
            Some("MIT"),
            dir.path(),
            unknown,
        )
        .unwrap();
        pin(&mut manifest, "owner/Demo", Some("MIT"), dir.path(), github).unwrap();
        assert_eq!(manifest.source[0].license, "MIT");
    }

    #[test]
    fn pin_refuses_a_truncated_tree() {
        let dir = tempfile::tempdir().unwrap();
        let mut manifest = Manifest { source: Vec::new() };

        let error = pin(&mut manifest, "owner/Demo", None, dir.path(), |url| {
            github(url).map(|body| {
                String::from_utf8(body)
                    .unwrap()
                    .replace(r#""truncated": false"#, r#""truncated": true"#)
                    .into_bytes()
            })
        })
        .unwrap_err();

        assert!(error.contains("truncated"), "{error}");
        assert!(manifest.source.is_empty());
    }
}
