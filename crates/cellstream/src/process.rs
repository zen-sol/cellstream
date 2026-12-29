//! The process a Writer belongs to: the child of a `fork` gets a copy of the
//! Writer whose files are still those of the parent (spec §6, #563).

use std::fmt;
use std::io::{self, Write};

use crate::{Error, Result};

/// The process that created a Writer.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Process(u32);

impl Process {
    /// The process that runs.
    pub(crate) fn current() -> Self {
        #[cfg(test)]
        if tests::forked() {
            return Self(0);
        }
        Self(std::process::id())
    }

    /// Whether this is the process that runs. It asks the system: not for
    /// each row.
    pub(crate) fn is_current(self) -> bool {
        self.0 == Self::current().0
    }

    /// An error, which [`Error::io`](crate::Error::io) says as it is, unless
    /// this is the process that runs.
    pub(crate) fn check(self) -> io::Result<()> {
        if self.is_current() {
            Ok(())
        } else {
            Err(io::Error::other(OtherProcess))
        }
    }

    /// [`check`](Self::check) for the `finish` of a Writer.
    pub(crate) fn check_finish(self) -> Result<()> {
        self.check()
            .map_err(|e| Error::io("cannot write the output", e))
    }
}

/// A Writer used by a process that did not create it.
#[derive(Debug)]
pub(crate) struct OtherProcess;

impl fmt::Display for OtherProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            "the Writer belongs to the process that created it: \
             create another one in the child process",
        )
    }
}

impl std::error::Error for OtherProcess {}

/// A sink that only the process that created it writes: the buffer a child
/// drops does not end up in the file of the parent.
pub(crate) struct Owned<W> {
    sink: W,
    process: Process,
}

impl<W> Owned<W> {
    pub(crate) fn new(sink: W) -> Self {
        Self {
            sink,
            process: Process::current(),
        }
    }

    pub(crate) fn into_inner(self) -> W {
        self.sink
    }

    /// The sink, to read it.
    pub(crate) fn get_ref(&self) -> &W {
        &self.sink
    }

    /// The sink, to read it back.
    pub(crate) fn get_mut(&mut self) -> &mut W {
        &mut self.sink
    }
}

impl<W: Write> Write for Owned<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.process.check()?;
        self.sink.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.process.check()?;
        self.sink.flush()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;

    thread_local! {
        static FORKED: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn forked() -> bool {
        FORKED.get()
    }

    /// Runs `f` as the child of a `fork` would, for the checks of this
    /// module: the real `fork` is in the tests of the Binding.
    pub(crate) fn in_a_child<T>(f: impl FnOnce() -> T) -> T {
        FORKED.set(true);
        let result = f();
        FORKED.set(false);
        result
    }
}
