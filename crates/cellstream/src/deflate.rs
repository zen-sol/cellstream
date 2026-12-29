//! The deflate stream of xlsx and ods in writing: compressed on a thread of
//! its own while the caller makes the XML (spec §4.6, #563).
//!
//! Only the compression is on the thread: the sink is written by the thread
//! of the caller, so it need not be `Send` and its errors come out of the
//! next call. The blocks in flight are a fixed number, so the memory is
//! constant (spec §10.1).

use std::io::{self, Write};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{Builder, JoinHandle};

use flate2::{Compress, CompressError, Compression, FlushCompress, Status};

use crate::process::Process;

/// The uncompressed bytes compressed at a time. A stream no longer than this
/// starts no thread.
const BLOCK: usize = 64 * 1024;
/// The blocks at the thread, besides the one being filled.
const IN_FLIGHT: usize = 3;
/// The room for the compressed bytes of a block, more than it needs: `zlib-rs`
/// ends its blocks elsewhere when the room runs out, and the same Workbook
/// would give other bytes with the thread and without.
const OUTPUT_ROOM: usize = 2 * BLOCK;

/// A raw deflate stream (RFC 1951) written to `W`.
pub(crate) struct DeflateWriter<W> {
    sink: W,
    /// The block being filled.
    block: Block,
    /// Shared with the thread, which is the only one to use it once started.
    compress: Arc<Mutex<Compress>>,
    thread: Thread,
}

/// The state of the thread that compresses.
enum Thread {
    NotStarted,
    /// It could not start: the caller compresses.
    Refused,
    Running(Worker),
}

/// Some bytes of the stream, and what they compress to.
#[derive(Default)]
struct Block {
    input: Vec<u8>,
    output: Vec<u8>,
    /// Whether the stream ends after them.
    last: bool,
}

impl Block {
    /// Compresses the input to the output, the end of the stream included
    /// after the last block.
    fn compress(&mut self, compress: &Mutex<Compress>) -> Result<(), CompressError> {
        let mut compress = compress
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let flush = if self.last {
            FlushCompress::Finish
        } else {
            FlushCompress::None
        };
        let start = compress.total_in();
        #[cfg(test)]
        assert!(!self.input.starts_with(tests::PANIC), "the test panic");
        loop {
            if self.output.len() == self.output.capacity() {
                self.output.reserve(OUTPUT_ROOM);
            }
            // At most `BLOCK`, so it fits.
            let read = usize::try_from(compress.total_in() - start).unwrap_or(usize::MAX);
            let rest = self.input.get(read..).unwrap_or_default();
            let status = compress.compress_vec(rest, &mut self.output, flush)?;
            // Room left in the output means that all the input was taken.
            let done = if self.last {
                status == Status::StreamEnd
            } else {
                self.output.len() < self.output.capacity()
            };
            if done {
                return Ok(());
            }
        }
    }

    /// Writes the output to `sink` and empties the block, to use it again.
    fn drain_to(&mut self, sink: &mut impl Write) -> io::Result<()> {
        sink.write_all(&self.output)?;
        self.input.clear();
        self.output.clear();
        Ok(())
    }
}

impl<W: Write> DeflateWriter<W> {
    /// An empty stream that writes to `sink`, deflated at `level`.
    pub(crate) fn new(sink: W, level: Compression) -> Self {
        Self {
            sink,
            block: Block::default(),
            compress: Arc::new(Mutex::new(Compress::new(level, false))),
            thread: Thread::NotStarted,
        }
    }

    pub(crate) fn sink(&mut self) -> &mut W {
        &mut self.sink
    }

    /// Compresses `bytes` into the stream. An error may be of bytes given
    /// before; after one the stream is unusable.
    pub(crate) fn write_all(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            if self.block.input.len() == BLOCK {
                self.end_block()?;
            }
            let room = BLOCK - self.block.input.len();
            let (now, later) = bytes.split_at(room.min(bytes.len()));
            self.block.input.extend_from_slice(now);
            bytes = later;
        }
        Ok(())
    }

    /// Ends the stream with its last block and returns the sink.
    pub(crate) fn finish(mut self) -> io::Result<W> {
        self.block.last = true;
        if let Thread::Running(worker) = &mut self.thread {
            worker.send(self.block)?;
            while worker.in_flight > 0 {
                worker.receive()?.drain_to(&mut self.sink)?;
            }
        } else {
            self.block.compress(&self.compress)?;
            self.block.drain_to(&mut self.sink)?;
        }
        Ok(self.sink)
    }

    /// Compresses the full block, here or on the thread, and leaves an empty
    /// one in its place.
    fn end_block(&mut self) -> io::Result<()> {
        if matches!(self.thread, Thread::NotStarted) {
            self.thread = Worker::start(&self.compress).map_or(Thread::Refused, Thread::Running);
        }
        let Thread::Running(worker) = &mut self.thread else {
            self.block.compress(&self.compress)?;
            return self.block.drain_to(&mut self.sink);
        };
        let empty = if worker.in_flight < IN_FLIGHT {
            Block::default()
        } else {
            let mut block = worker.receive()?;
            block.drain_to(&mut self.sink)?;
            block
        };
        worker.send(std::mem::replace(&mut self.block, empty))
    }
}

/// The two channels of the thread and the thread, which ends with the error
/// of the compressor.
type Running = (
    Sender<Block>,
    Receiver<Block>,
    JoinHandle<Result<(), CompressError>>,
);

/// The thread that compresses the blocks, in the order they are sent.
struct Worker {
    /// `None` once it ended with an error, and while dropping.
    thread: Option<Running>,
    /// The blocks sent and not yet received.
    in_flight: usize,
    /// The process of the thread: after a `fork` the child has no thread.
    process: Process,
}

impl Worker {
    fn start(compress: &Arc<Mutex<Compress>>) -> io::Result<Self> {
        let (to_thread, blocks) = channel::<Block>();
        let (done, from_thread) = channel();
        let compress = Arc::clone(compress);
        let thread = Builder::new()
            .name("cellstream-deflate".to_owned())
            .spawn(move || {
                while let Ok(mut block) = blocks.recv() {
                    // Ending is how the caller knows of an error.
                    block.compress(&compress)?;
                    if done.send(block).is_err() {
                        break;
                    }
                }
                Ok(())
            })?;
        Ok(Self {
            thread: Some((to_thread, from_thread, thread)),
            in_flight: 0,
            process: Process::current(),
        })
    }

    fn send(&mut self, block: Block) -> io::Result<()> {
        let (to_thread, ..) = self.running()?;
        if to_thread.send(block).is_err() {
            return Err(self.ended());
        }
        self.in_flight += 1;
        Ok(())
    }

    /// The oldest block in flight, compressed: waits for it.
    fn receive(&mut self) -> io::Result<Block> {
        let (_, from_thread, _) = self.running()?;
        let Ok(block) = from_thread.recv() else {
            return Err(self.ended());
        };
        self.in_flight -= 1;
        Ok(block)
    }

    /// The thread, unless this is the child of a `fork`, which would wait
    /// for it forever.
    fn running(&self) -> io::Result<&Running> {
        self.process.check()?;
        self.thread.as_ref().ok_or_else(stopped)
    }

    /// Why the thread ended: its panic goes on in the caller, as without the
    /// thread, and its error is returned.
    fn ended(&mut self) -> io::Error {
        match self.thread.take().map(|(.., thread)| thread.join()) {
            Some(Err(panic)) => std::panic::resume_unwind(panic),
            Some(Ok(Err(error))) => error.into(),
            Some(Ok(Ok(()))) | None => stopped(),
        }
    }
}

impl Drop for Worker {
    /// Waits for the thread: PHP may unload the code it runs right after.
    fn drop(&mut self) {
        let Some(thread) = self.thread.take() else {
            return;
        };
        if !self.process.is_current() {
            // The child of a `fork`: there is no thread to wait for.
            std::mem::forget(thread);
            return;
        }
        let (to_thread, from_thread, thread) = thread;
        drop((to_thread, from_thread));
        // Nothing waits for the blocks left, nor for a panic on them.
        let _ = thread.join();
    }
}

fn stopped() -> io::Error {
    io::Error::other("the thread that compresses is not running")
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::marker::PhantomData;
    use std::rc::Rc;

    use flate2::read::DeflateDecoder;

    use super::*;
    use crate::process::tests::in_a_child;

    /// `len` bytes that compress to about half.
    fn bytes(len: usize) -> Vec<u8> {
        let mut state = 1_u32;
        (0..len)
            .map(|_| {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                b'a' + u8::try_from((state >> 16) % 16).unwrap()
            })
            .collect()
    }

    fn inflated(deflated: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        DeflateDecoder::new(deflated)
            .read_to_end(&mut bytes)
            .unwrap();
        bytes
    }

    fn stream() -> DeflateWriter<Vec<u8>> {
        DeflateWriter::new(Vec::new(), Compression::new(5))
    }

    // RFC 1951: what is written reads back, whatever the length against the
    // blocks; only a stream longer than one block starts the thread.
    #[test]
    fn reads_back_at_every_length() {
        for len in [0, 1, BLOCK, BLOCK + 1, 5 * BLOCK, 20 * BLOCK + 7] {
            let bytes = bytes(len);
            let mut stream = stream();
            for piece in bytes.chunks(1000) {
                stream.write_all(piece).unwrap();
            }
            let running = matches!(stream.thread, Thread::Running(_));
            assert_eq!(running, len > BLOCK, "{len}");
            assert!(inflated(&stream.finish().unwrap()) == bytes, "{len}");
        }
    }

    // Spec §4.6: where no thread can start the stream is the same.
    #[test]
    fn without_a_thread_the_bytes_are_the_same() {
        let bytes = bytes(10 * BLOCK + 7);
        let mut with = stream();
        with.write_all(&bytes).unwrap();
        let mut without = stream();
        without.thread = Thread::Refused;
        without.write_all(&bytes).unwrap();
        assert!(matches!(without.thread, Thread::Refused));
        assert!(with.finish().unwrap() == without.finish().unwrap());
    }

    /// A sink that is not `Send` and fails after some bytes.
    struct Fails(PhantomData<Rc<()>>, usize);

    impl Write for Fails {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.1 = self
                .1
                .checked_sub(buf.len())
                .ok_or_else(|| io::Error::other("disk full"))?;
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    // Spec §12: an I/O error comes out, at a write or at the latest at the
    // end, as the sink gave it.
    #[test]
    fn an_error_of_the_sink_comes_out() {
        for blocks in [1, 3, 20] {
            let mut stream = DeflateWriter::new(Fails(PhantomData, 10), Compression::new(5));
            let written = stream.write_all(&bytes(blocks * BLOCK));
            let error = written.and_then(|()| stream.finish()).err().unwrap();
            assert_eq!(error.to_string(), "disk full");
        }
    }

    // Spec §10.4: a Writer dropped before `finish` waits for nothing but the
    // blocks in flight.
    #[test]
    fn dropped_before_the_end_it_stops_the_thread() {
        let mut stream = stream();
        stream.write_all(&bytes(5 * BLOCK)).unwrap();
        let compress = Arc::clone(&stream.compress);
        drop(stream);
        assert_eq!(Arc::strong_count(&compress), 1);
    }

    /// A block that starts with these bytes makes the compression panic.
    pub(super) const PANIC: &[u8] = b"the compressor panics here";

    /// Writes `bytes` to the stream, with the thread or without, and ends it.
    fn written(mut stream: DeflateWriter<Vec<u8>>, thread: bool, bytes: &[u8]) -> io::Result<()> {
        if !thread {
            stream.thread = Thread::Refused;
        }
        stream.write_all(bytes)?;
        stream.finish().map(drop)
    }

    // Spec §4.6: a panic of the thread comes out as the panic of the caller
    // that it is without the thread.
    #[test]
    fn a_panic_of_the_compressor_comes_out() {
        for blocks in [2, 20] {
            let mut bytes = bytes(blocks * BLOCK);
            bytes[..PANIC.len()].copy_from_slice(PANIC);
            let [with, without] = [true, false].map(|thread| {
                let panic = std::panic::catch_unwind(|| written(stream(), thread, &bytes));
                *panic.unwrap_err().downcast::<&str>().unwrap()
            });
            assert_eq!(with, without, "{blocks}");
        }
    }

    // Spec §4.6: an error of the compressor comes out with its own text, the
    // same with the thread and without.
    #[test]
    fn an_error_of_the_compressor_comes_out() {
        for blocks in [2, 20] {
            let bytes = bytes(blocks * BLOCK);
            let [with, without] = [true, false].map(|thread| {
                let stream = stream();
                // A compressor that already ended takes no more bytes.
                stream
                    .compress
                    .lock()
                    .unwrap()
                    .compress_vec(&[], &mut Vec::with_capacity(64), FlushCompress::Finish)
                    .unwrap();
                written(stream, thread, &bytes).unwrap_err().to_string()
            });
            assert_eq!(with, without, "{blocks}");
        }
    }

    // A `fork` copies the Writer and not its thread: the child gets an error
    // instead of waiting, and its end does not wait either.
    #[test]
    fn in_another_process_it_is_an_error() {
        let mut stream = stream();
        stream.write_all(&bytes(5 * BLOCK)).unwrap();
        assert!(matches!(stream.thread, Thread::Running(_)));
        assert!(in_a_child(|| stream.finish()).is_err());
    }
}
