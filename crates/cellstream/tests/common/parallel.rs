//! The files of a test read on every core: the corpus has some 1600 files,
//! and read one at a time they made `scripts/check` take two and a half
//! minutes (phase 6 retro).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

/// `read` of each of `paths`, in the order of `paths`. Each thread takes
/// the next path when it is done, the biggest file first: one of the last
/// would leave the other cores idle. A panic in `read` is the panic of the
/// test.
pub(crate) fn map<T: Send>(paths: &[PathBuf], read: impl Fn(&Path) -> T + Sync) -> Vec<T> {
    let mut by_size: Vec<_> = paths
        .iter()
        .enumerate()
        .map(|(at, path)| (path.metadata().map_or(0, |file| file.len()), at, path))
        .collect();
    by_size.sort_unstable_by_key(|&(size, ..)| std::cmp::Reverse(size));
    let next = AtomicUsize::new(0);
    let threads = thread::available_parallelism().map_or(1, usize::from);
    let mut done: Vec<(usize, T)> = thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let turn = next.fetch_add(1, Ordering::Relaxed);
                        let Some(&(_, at, path)) = by_size.get(turn) else {
                            return done;
                        };
                        done.push((at, read(path)));
                    }
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    done.sort_unstable_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, value)| value).collect()
}
