//! `LibreOffice` headless as a black-box oracle (spec §12): the `soffice`
//! of `CELLSTREAM_SOFFICE`, shared by the oracle tests.
#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test crate: a failure is a failing test"
)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// `soffice`, with the profile of the user or with one of its own.
pub(crate) struct Soffice {
    program: String,
    profile: Option<PathBuf>,
}

impl Soffice {
    /// The `soffice` of `CELLSTREAM_SOFFICE`; `None`, and the test is
    /// skipped, when the variable is not set.
    pub(crate) fn from_env() -> Option<Self> {
        let Ok(program) = std::env::var("CELLSTREAM_SOFFICE") else {
            eprintln!("CELLSTREAM_SOFFICE not set: skipped");
            return None;
        };
        Some(Self {
            program,
            profile: None,
        })
    }

    /// The same `soffice` with a profile of its own in the folder
    /// `profile`, written with `settings` (a `registrymodifications.xcu`).
    pub(crate) fn with_profile(self, profile: &Path, settings: &str) -> Self {
        std::fs::create_dir_all(profile.join("user")).unwrap();
        std::fs::write(profile.join("user/registrymodifications.xcu"), settings).unwrap();
        Self {
            profile: Some(profile.to_owned()),
            ..self
        }
    }

    /// Converts the workbook at `path` with the export `filter` into the
    /// folder `out`, one conversion at a time: two `soffice` processes
    /// compete for the profile.
    pub(crate) fn convert(&self, filter: &str, path: &Path, out: &Path) {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let mut command = std::process::Command::new(&self.program);
        if let Some(profile) = &self.profile {
            command.arg(format!("-env:UserInstallation={}", file_url(profile)));
        }
        let status = command
            .args(["--headless", "--convert-to", filter, "--outdir"])
            .arg(file_url(out))
            .arg(file_url(path))
            .status()
            .unwrap();
        assert!(status.success(), "soffice: {status}");
    }
}

/// The URL `LibreOffice` reads for a local path: a bare path with `%` in
/// its name would be decoded as a URL.
fn file_url(path: &Path) -> String {
    let absolute = std::path::absolute(path).unwrap();
    let text = absolute.to_string_lossy().replace('\\', "/");
    let mut url = "file:///".to_owned();
    for byte in text.trim_start_matches('/').bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            url.push(char::from(byte));
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}
