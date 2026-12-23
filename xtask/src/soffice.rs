//! `LibreOffice` headless, the `soffice` of `CELLSTREAM_SOFFICE`: the
//! conversions of `corpus compare` and of the `libreoffice` commands.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `soffice` with a profile of its own: en-US, Formulas never computed
/// again on load.
pub struct Soffice {
    program: String,
    profile: PathBuf,
}

impl Soffice {
    /// The `soffice` of `CELLSTREAM_SOFFICE`, with its profile in the folder
    /// `profile`; an error when the variable is not set.
    pub fn from_env(profile: PathBuf) -> Result<Self, String> {
        let program = std::env::var("CELLSTREAM_SOFFICE")
            .map_err(|_| "CELLSTREAM_SOFFICE must be the path of soffice".to_owned())?;
        Ok(Self { program, profile })
    }

    /// The same `soffice` with its profile in the folder `profile`: two
    /// processes on one profile compete for it.
    pub fn with_profile(&self, profile: PathBuf) -> Self {
        Self {
            program: self.program.clone(),
            profile,
        }
    }

    /// Converts the workbook at `path` with the export `filter` into the
    /// folder `out`; killed after `TIMEOUT`.
    pub fn convert(&self, filter: &str, path: &Path, out: &Path) -> Result<(), String> {
        // Written before each run: `LibreOffice` rewrites the file.
        std::fs::create_dir_all(self.profile.join("user"))
            .and_then(|()| {
                std::fs::write(
                    self.profile.join("user/registrymodifications.xcu"),
                    SETTINGS,
                )
            })
            .map_err(|error| format!("{}: {error}", self.profile.display()))?;
        let mut command = Command::new(&self.program);
        // On Unix soffice leads a process group of its own, so a timeout
        // kills the process it starts too.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .arg(format!(
                "-env:UserInstallation={}",
                file_url(&self.profile)?
            ))
            .args(["--headless", "--convert-to", filter, "--outdir"])
            .arg(file_url(out)?)
            .arg(file_url(path)?)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("soffice: {error}"))?;
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
                if !status.success() {
                    return Err(format!("LibreOffice: {status}"));
                }
                return Ok(());
            }
            if started.elapsed() > TIMEOUT {
                // soffice starts a process of its own: the whole tree goes.
                let pid = child.id().to_string();
                let tree = if cfg!(windows) {
                    Command::new("taskkill")
                        .args(["/F", "/T", "/PID", &pid])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                } else {
                    Command::new("kill")
                        .args(["-KILL", "--", &format!("-{pid}")])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                };
                drop(tree);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "LibreOffice: no output after {} s",
                    TIMEOUT.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Converts the workbook at `path` with the export `filter` into the
    /// file `target`, which `filter` names in the folder of `target`; an
    /// error when `LibreOffice` writes no `target`.
    pub fn convert_to(&self, filter: &str, path: &Path, target: &Path) -> Result<(), String> {
        // Removed first: soffice may end without error and without a file.
        let _ = std::fs::remove_file(target);
        self.convert(filter, path, target.parent().unwrap_or(Path::new(".")))?;
        if target.is_file() {
            Ok(())
        } else {
            Err(format!("LibreOffice wrote no {}", target.display()))
        }
    }
}

/// How long a conversion may take: some files of the corpus are built to
/// exhaust a reader.
const TIMEOUT: Duration = Duration::from_secs(120);

/// The settings of a profile: the en-US locale, for numbers with a decimal
/// point and dates as `MM/DD/YYYY`, the interface in en-US (`UILocale`), for
/// the names of the Error Values, and Formulas never computed again on load
/// (1), so an export holds the Cached Results of the file.
const SETTINGS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<item oor:path="/org.openoffice.Setup/L10N"><prop oor:name="ooSetupSystemLocale" oor:op="fuse"><value>en-US</value></prop></item>
<item oor:path="/org.openoffice.Setup/L10N"><prop oor:name="ooLocale" oor:op="fuse"><value>en-US</value></prop></item>
<item oor:path="/org.openoffice.Office.Linguistic/General"><prop oor:name="UILocale" oor:op="fuse"><value>en-US</value></prop></item>
<item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="OOXMLRecalcMode" oor:op="fuse"><value>1</value></prop></item>
<item oor:path="/org.openoffice.Office.Calc/Formula/Load"><prop oor:name="ODFRecalcMode" oor:op="fuse"><value>1</value></prop></item>
</oor:items>
"#;

/// The URL `LibreOffice` reads for a local path: a bare path with `%` in
/// its name would be decoded as a URL.
fn file_url(path: &Path) -> Result<String, String> {
    let absolute = std::path::absolute(path).map_err(|error| error.to_string())?;
    let text = absolute.to_string_lossy().replace('\\', "/");
    let mut url = "file:///".to_owned();
    for byte in text.trim_start_matches('/').bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            url.push(char::from(byte));
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_reaches_libreoffice_as_a_url_with_its_percent_encoded() {
        let url = file_url(Path::new("/corpus/maldives%20august è.xls")).unwrap();
        assert!(
            url.starts_with("file:///")
                && url.ends_with("/corpus/maldives%2520august%20%C3%A8.xls"),
            "{url}"
        );
    }
}
