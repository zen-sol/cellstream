//! Output to a path through a hidden sibling file.
//!
//! The Writer writes to `.<name>.cellstream-<random>.tmp` in the directory of
//! the destination and renames it over the destination at `finish()`. The
//! destination never holds a partial file, and an existing one stays intact
//! if anything fails. Dropping without [`SiblingFile::persist`] deletes the
//! sibling; only a `kill -9` or a power cut leaves it behind. The child of a
//! `fork` never deletes it.

use std::fs::File;
use std::path::{Path, PathBuf};

use tempfile::{NamedTempFile, TempPath};

use crate::process::Process;
use crate::{Error, ErrorKind, Result};

/// The sibling file of a destination path, deleted when dropped.
#[derive(Debug)]
pub(crate) struct SiblingFile {
    file: NamedTempFile,
    destination: PathBuf,
}

impl SiblingFile {
    /// Creates the sibling of `destination`. The destination is not touched.
    ///
    /// On Unix the sibling gets the permission bits of an existing
    /// destination, not its owner, group or ACL; without one, those of a file
    /// made by [`File::create`] (`0o666` less the umask). On Windows the
    /// directory gives them. The leading dot hides it on Unix only.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Usage`] if `destination` has no file name;
    /// [`ErrorKind::Io`] if the sibling cannot be created, or the permissions
    /// of the destination cannot be read or given to it.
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
        let replaced = replaced_permissions(destination)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Already at the opening: whoever opened a sibling more readable
            // than the destination could read what is written later.
            let new_file = std::fs::Permissions::from_mode(0o666);
            builder.permissions(replaced.clone().unwrap_or(new_file));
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
        #[cfg(unix)]
        if let Some(permissions) = replaced {
            // The umask took some of the bits away at the opening.
            file.as_file()
                .set_permissions(permissions)
                .map_err(|source| {
                    Error::io(
                        format!(
                            "cannot give the output file the permissions of '{}'",
                            destination.display()
                        ),
                        source,
                    )
                })?;
        }
        Ok(Self {
            file,
            destination: destination.to_path_buf(),
        })
    }

    /// The open sibling and its pending rename. Dropping the
    /// [`PendingRename`] deletes the sibling.
    pub(crate) fn split(self) -> (File, PendingRename) {
        let (file, path) = self.file.into_parts();
        (
            file,
            PendingRename {
                path: Some(path),
                destination: self.destination,
                process: Process::current(),
            },
        )
    }
}

/// The permission bits of the file at `destination`, `None` if there is none;
/// of a link, those of the file it points to (user decision, #792 10.4a).
#[cfg(unix)]
fn replaced_permissions(destination: &Path) -> Result<Option<std::fs::Permissions>> {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(destination) {
        Ok(metadata) => Ok(Some(std::fs::Permissions::from_mode(
            metadata.permissions().mode() & 0o777,
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(Error::io(
            format!("cannot read the permissions of '{}'", destination.display()),
            source,
        )),
    }
}

/// The rename of a sibling file over its destination, done at `finish()`.
#[derive(Debug)]
pub(crate) struct PendingRename {
    /// `None` only in `persist`.
    path: Option<TempPath>,
    destination: PathBuf,
    process: Process,
}

impl Drop for PendingRename {
    /// The child of a `fork` leaves the sibling to its parent.
    fn drop(&mut self) {
        if let Some(path) = &mut self.path
            && !self.process.is_current()
        {
            path.disable_cleanup(true);
        }
    }
}

impl PendingRename {
    /// Flushes `file`, the sibling, to disk and renames it over the
    /// destination.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Io`] if flushing or renaming fails; the sibling is then
    /// deleted and the destination left as it was.
    pub(crate) fn persist(mut self, file: &File) -> Result<()> {
        let failed = |destination: &Path, source| {
            Error::io(
                format!("cannot replace '{}' with the output", destination.display()),
                source,
            )
        };
        file.sync_all()
            .map_err(|source| failed(&self.destination, source))?;
        let Some(path) = self.path.take() else {
            unreachable!("`persist` consumes the only path");
        };
        path.persist(&self.destination)
            .map_err(|error| failed(&self.destination, error.error))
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
        let (mut file, pending) = SiblingFile::create(&destination).unwrap().split();
        file.write_all(b"new").unwrap();
        pending.persist(&file).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"new");
        assert_eq!(entries(dir.path()), ["out.csv"]);
    }

    #[test]
    fn drop_deletes_the_sibling_and_keeps_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("out.csv");
        std::fs::write(&destination, b"old").unwrap();
        let (mut file, pending) = SiblingFile::create(&destination).unwrap().split();
        file.write_all(b"partial").unwrap();
        drop((file, pending));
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
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[cfg(unix)]
    #[test]
    fn permissions_of_a_new_file_are_those_of_file_create() {
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("reference");
        File::create(&reference).unwrap();
        let destination = dir.path().join("out.csv");
        let (file, pending) = SiblingFile::create(&destination).unwrap().split();
        pending.persist(&file).unwrap();
        assert_eq!(mode(&destination), mode(&reference));
    }

    // Spec §10.4: stricter than the umask, looser, read-only, and with a
    // setuid bit, which is not a permission bit.
    #[cfg(unix)]
    #[test]
    fn permissions_of_a_replaced_file_are_kept() {
        use std::os::unix::fs::PermissionsExt;
        for (replaced, expected) in [
            (0o600, 0o600),
            (0o666, 0o666),
            (0o444, 0o444),
            (0o4755, 0o755),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let destination = dir.path().join("out.csv");
            std::fs::write(&destination, b"old").unwrap();
            std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(replaced))
                .unwrap();
            let (mut file, pending) = SiblingFile::create(&destination).unwrap().split();
            let sibling = pending.path.as_ref().unwrap();
            assert_eq!(mode(sibling), expected, "before writing {replaced:o}");
            file.write_all(b"new").unwrap();
            pending.persist(&file).unwrap();
            assert_eq!(
                mode(&destination),
                expected,
                "after the rename {replaced:o}"
            );
            assert_eq!(std::fs::read(&destination).unwrap(), b"new");
        }
    }

    // Spec §10.4: the rename replaces the link, not the file it points to,
    // whose permissions the new file takes, never the 0777 of the link.
    #[cfg(unix)]
    #[test]
    fn a_link_is_replaced_with_the_permissions_of_its_target() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, b"old").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let destination = dir.path().join("out.csv");
        std::os::unix::fs::symlink(&target, &destination).unwrap();
        let (mut file, pending) = SiblingFile::create(&destination).unwrap().split();
        file.write_all(b"new").unwrap();
        pending.persist(&file).unwrap();
        assert!(!destination.is_symlink());
        assert_eq!(mode(&destination), 0o600);
        assert_eq!(std::fs::read(&destination).unwrap(), b"new");
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_no_file_gives_the_permissions_of_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let reference = dir.path().join("reference");
        File::create(&reference).unwrap();
        let destination = dir.path().join("out.csv");
        std::os::unix::fs::symlink(dir.path().join("missing"), &destination).unwrap();
        let (file, pending) = SiblingFile::create(&destination).unwrap().split();
        pending.persist(&file).unwrap();
        assert!(!destination.is_symlink());
        assert_eq!(mode(&destination), mode(&reference));
        assert_eq!(entries(dir.path()), ["out.csv", "reference"]);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_permissions_are_io_and_leave_no_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("out.csv");
        // A link to itself: its metadata fail with ELOOP, not NotFound.
        std::os::unix::fs::symlink(&destination, &destination).unwrap();
        let error = SiblingFile::create(&destination).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Io);
        assert_eq!(entries(dir.path()), ["out.csv"]);
    }
}
