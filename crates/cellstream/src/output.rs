//! Output to a path through a hidden sibling file.
//!
//! The Writer writes to `.<name>.cellstream-<random>.tmp` in the directory of
//! the destination and renames it over the destination at `finish()`. The
//! destination never holds a partial file, and an existing one stays intact
//! if anything fails. Dropping without [`SiblingFile::persist`] deletes the
//! sibling; only a `kill -9` or a power cut leaves it behind.

use std::fs::File;
use std::path::{Path, PathBuf};

use tempfile::{NamedTempFile, TempPath};

use crate::{Error, ErrorKind, Result};

/// The sibling file of a destination path, deleted when dropped.
#[derive(Debug)]
pub(crate) struct SiblingFile {
    file: NamedTempFile,
    destination: PathBuf,
}

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by create_path from phase 1")
)]
impl SiblingFile {
    /// Creates the sibling of `destination`. The destination is not touched.
    ///
    /// The sibling gets the permissions of a file made by [`File::create`]
    /// (on Unix `0o666` less the umask), not those of an existing destination.
    /// The leading dot hides it on Unix only.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if `destination` has no file name;
    /// [`ErrorKind::Io`] if the sibling cannot be created.
    pub(crate) fn create(destination: &Path) -> Result<Self> {
        let name = destination.file_name().ok_or_else(|| {
            Error::new(
                ErrorKind::Usage,
                format!("output path '{}' has no file name", destination.display()),
            )
        })?;
        let dir = match destination.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        let mut prefix = std::ffi::OsString::from(".");
        prefix.push(name);
        prefix.push(".cellstream-");
        let mut builder = tempfile::Builder::new();
        builder.prefix(&prefix).suffix(".tmp").rand_bytes(6);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o666));
        }
        let file = builder.tempfile_in(dir).map_err(|source| {
            Error::io(
                format!(
                    "cannot create the output file next to '{}'",
                    destination.display()
                ),
                source,
            )
        })?;
        Ok(Self {
            file,
            destination: destination.to_path_buf(),
        })
    }

    /// The sibling, to write to.
    pub(crate) fn file_mut(&mut self) -> &mut File {
        self.file.as_file_mut()
    }

    /// The open sibling and its pending rename. Dropping the
    /// [`PendingRename`] deletes the sibling.
    pub(crate) fn split(self) -> (File, PendingRename) {
        let (file, path) = self.file.into_parts();
        (
            file,
            PendingRename {
                path,
                destination: self.destination,
            },
        )
    }

    /// Flushes the sibling to disk and renames it over the destination.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if flushing or renaming fails; the sibling is then
    /// deleted and the destination left as it was.
    pub(crate) fn persist(self) -> Result<()> {
        let (file, pending) = self.split();
        pending.persist(&file)
    }
}

/// The rename of a sibling file over its destination, done at `finish()`.
#[derive(Debug)]
pub(crate) struct PendingRename {
    path: TempPath,
    destination: PathBuf,
}

impl PendingRename {
    /// Flushes `file`, the sibling, to disk and renames it over the
    /// destination.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if flushing or renaming fails; the sibling is then
    /// deleted and the destination left as it was.
    pub(crate) fn persist(self, file: &File) -> Result<()> {
        let Self { path, destination } = self;
        let failed = |source| {
            Error::io(
                format!("cannot replace '{}' with the output", destination.display()),
                source,
            )
        };
        file.sync_all().map_err(failed)?;
        path.persist(&destination)
            .map_err(|error| failed(error.error))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn sibling_is_named_after_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let _sibling = SiblingFile::create(&dir.path().join("report.xlsx")).unwrap();
        let names = entries(dir.path());
        assert_eq!(names.len(), 1);
        let name = &names[0];
        assert!(name.starts_with(".report.xlsx.cellstream-"), "{name}");
        assert_eq!(name.rsplit_once('.').map(|(_, ext)| ext), Some("tmp"));
        assert_eq!(
            name.len(),
            ".report.xlsx.cellstream-".len() + 6 + ".tmp".len()
        );
    }

    #[test]
    fn persist_replaces_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("out.csv");
        std::fs::write(&destination, b"old").unwrap();
        let mut sibling = SiblingFile::create(&destination).unwrap();
        sibling.file_mut().write_all(b"new").unwrap();
        sibling.persist().unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"new");
        assert_eq!(entries(dir.path()), ["out.csv"]);
    }

    #[test]
    fn drop_deletes_the_sibling_and_keeps_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("out.csv");
        std::fs::write(&destination, b"old").unwrap();
        let mut sibling = SiblingFile::create(&destination).unwrap();
        sibling.file_mut().write_all(b"partial").unwrap();
        drop(sibling);
        assert_eq!(std::fs::read(&destination).unwrap(), b"old");
        assert_eq!(entries(dir.path()), ["out.csv"]);
    }

    #[test]
    fn missing_dir_is_io() {
        let dir = tempfile::tempdir().unwrap();
        let error = SiblingFile::create(&dir.path().join("missing/out.csv")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io);
    }

    #[test]
    fn path_without_file_name_is_usage() {
        let error = SiblingFile::create(Path::new("..")).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Usage);
    }

    #[cfg(unix)]
    #[test]
    fn permissions_are_those_of_file_create() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("reference");
        File::create(&reference).unwrap();
        let destination = dir.path().join("out.csv");
        SiblingFile::create(&destination)
            .unwrap()
            .persist()
            .unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode(&destination), mode(&reference));
    }
}
