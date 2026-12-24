//! A Workbook read with the smallest Memory Budget beside the default one,
//! shared by the budget and the corpus tests (spec §10.1, §12).

use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
use std::path::Path;
use std::thread;

use cellstream::{ErrorKind, MIN_MEMORY_BUDGET, ReadOptions};

use super::dump::dump;
use super::options::read_options;

/// The hash of each fact of a Workbook, and the kind of the error that
/// stopped them, if any. Hashes, not texts: those of 16 files at a time took
/// 10 GB (#838).
#[derive(Default)]
pub(crate) struct Facts {
    hashes: Vec<u64>,
    pub(crate) error: Option<ErrorKind>,
}

impl Facts {
    pub(crate) fn push(&mut self, line: &str) {
        let hasher = BuildHasherDefault::<DefaultHasher>::default();
        self.hashes.push(hasher.hash_one(line));
    }
}

/// The facts of the Workbook at `path` read with `options`.
pub(crate) fn facts(path: &Path, options: ReadOptions) -> Facts {
    let mut facts = Facts::default();
    let result = dump(path, options, |line| facts.push(&line));
    facts.error = result.err().map(|error| error.kind());
    facts
}

/// The text of the fact `at`, read again for the message of a failure.
fn fact(path: &Path, options: ReadOptions, at: usize) -> Option<String> {
    let mut lines = 0..;
    let mut found = None;
    let _ = dump(path, options, |line| {
        if lines.next() == Some(at) {
            found = Some(line);
        }
    });
    found
}

/// What `default`, the read of the Workbook at `path` with the default
/// budget, gives beside its facts; then whether the smallest budget too
/// reads to the end: false when it stops with `MemoryBudgetExceeded` after a
/// prefix of the same facts, an error when it reads anything else. The two
/// reads go together: one after the other, the biggest file would outlast
/// all the others.
pub(crate) fn reads_the_same<T>(
    path: &Path,
    default: impl FnOnce() -> (T, Facts),
) -> (T, Result<bool, String>) {
    let options = read_options(path);
    let smallest = options.clone().memory_budget(MIN_MEMORY_BUDGET);
    let ((read, default), small) = thread::scope(|scope| {
        let small = scope.spawn(|| facts(path, smallest.clone()));
        let default = default();
        let small = small.join();
        (
            default,
            small.unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        )
    });
    let stopped =
        small.error == Some(ErrorKind::MemoryBudgetExceeded) && default.error != small.error;
    let differs = default
        .hashes
        .iter()
        .zip(&small.hashes)
        .position(|(a, b)| a != b);
    let (count, small_count) = (default.hashes.len(), small.hashes.len());
    let same = if !stopped && small.error != default.error {
        Err(format!("{:?} became {:?}", default.error, small.error))
    } else if let Some(at) = differs {
        let (default, small) = (fact(path, options, at), fact(path, smallest, at));
        Err(format!("{default:?} became {small:?}"))
    } else if small_count > count || (!stopped && small_count < count) {
        Err(format!("{count} facts became {small_count}"))
    } else {
        Ok(!stopped)
    };
    (
        read,
        same.map_err(|error| format!("{}: {error}", path.display())),
    )
}
