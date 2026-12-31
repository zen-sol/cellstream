//! Where a `$path` leads (§7.2): a filesystem path for the Core, or a URL
//! opened through PHP's stream layer. The only module that calls the stream
//! functions of PHP (§7.3).

use std::ffi::{CStr, CString};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::mem::ManuallyDrop;
use std::os::raw::c_int;
use std::path::PathBuf;
use std::ptr::{self, NonNull};

use ext_php_rs::alloc::efree;
use ext_php_rs::ffi::{self, php_stream, zend_off_t, zend_resource};
use ext_php_rs::prelude::*;

use crate::exception;

// The whence of C and PHP, the same on every platform.
pub const SEEK_SET: c_int = 0;
pub const SEEK_CUR: c_int = 1;
pub const SEEK_END: c_int = 2;

/// Closes and frees `stream`, as `fclose()` does.
///
/// # Safety
///
/// `stream` is open, and nothing uses it after this.
unsafe fn free(stream: *mut php_stream) -> c_int {
    // SAFETY: as the caller promises.
    unsafe {
        ffi::_php_stream_free(
            stream,
            c_int::try_from(ffi::PHP_STREAM_FREE_CLOSE).unwrap_or_default(),
        )
    }
}

/// A `$path` of `Reader::open` or `Writer::create`.
pub enum Target {
    /// A filesystem path, `file://` already removed.
    Path(CString),
    /// Any other URL, for PHP's stream layer.
    Url(CString),
}

/// Reads the argument `name`, such as `$path`, as §7.2 does: a URL starts with
/// `scheme://` and a scheme of two characters or more, so that `C:\x` and
/// `C:/x` stay paths on Windows.
///
/// # Errors
///
/// `\ValueError` for a NUL byte, as `fopen()`; `IoFailure` for a `file://`
/// URL with a host other than `localhost`.
pub fn target(path: Vec<u8>, name: &str) -> PhpResult<Target> {
    let path = CString::new(path)
        .map_err(|_| exception::value_error(format!("{name} must not contain any null bytes")))?;
    let bytes = path.as_bytes();
    // The characters of a scheme for PHP's php_stream_locate_url_wrapper.
    let scheme = bytes
        .iter()
        .take_while(|&&byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
        .count();
    if scheme < 2 || !bytes[scheme..].starts_with(b"://") {
        return Ok(Target::Path(path));
    }
    if bytes[..scheme].eq_ignore_ascii_case(b"file") {
        // As php_stream_locate_url_wrapper: `localhost/` goes, another host
        // fails, and the slashes in front become one; on Windows a `:` as
        // second character is a drive, with no host and no slash in front.
        let drive = |path: &[u8]| cfg!(windows) && path.get(1) == Some(&b':');
        let mut rest = &bytes[scheme + 3..];
        if rest.len() >= 10 && rest[..10].eq_ignore_ascii_case(b"localhost/") {
            rest = &rest[9..];
        }
        if !rest.starts_with(b"/") && !drive(rest) {
            return Err(exception::io(&io::Error::other(format!(
                "remote host file access not supported: {}",
                path.to_string_lossy()
            ))));
        }
        let slashes = rest.iter().take_while(|&&byte| byte == b'/').count();
        let start = if drive(&rest[slashes..]) {
            slashes
        } else {
            slashes - 1
        };
        // A part of a CString has no NUL either: never the default.
        return Ok(Target::Path(
            CString::new(&rest[start..]).unwrap_or_default(),
        ));
    }
    Ok(Target::Url(path))
}

/// A filesystem path of [`target`] for the Core, when `open_basedir` allows
/// it (Q5).
///
/// # Errors
///
/// `PermissionDenied` outside `open_basedir`, after PHP's warning as for
/// `fopen()`; `InvalidInput` for a path that is not UTF-8 on Windows, where PHP
/// wants UTF-8 too.
pub fn allowed_path(path: CString) -> io::Result<PathBuf> {
    // SAFETY: the string ends with NUL and PHP is running a script.
    if unsafe { ffi::php_check_open_basedir(path.as_ptr()) } != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is outside open_basedir", path.to_string_lossy()),
        ));
    }
    os_path(path.into_bytes())
}

/// The bytes of a PHP string as a path for the Core. A relative one starts
/// from the directory of PHP: in a ZTS build each thread has its own, and the
/// Core only knows that of the process. An empty path stays empty.
///
/// # Errors
///
/// `InvalidInput` for a path that is not UTF-8 on Windows.
pub fn os_path(bytes: Vec<u8>) -> io::Result<PathBuf> {
    let path = native_path(bytes)?;
    if path.is_absolute() || path.as_os_str().is_empty() {
        return Ok(path);
    }
    // Without a directory, such as a deleted one, the system says the error.
    Ok(match current_dir() {
        Some(dir) => dir.join(path),
        None => path,
    })
}

/// The directory `getcwd()` returns, even where `disable_functions` has it.
fn current_dir() -> Option<PathBuf> {
    // SAFETY: the string ends with NUL, a null buffer asks PHP to allocate the
    // result, and PHP is running a script.
    let dir = unsafe {
        ffi::expand_filepath_with_mode(
            c".".as_ptr(),
            ptr::null_mut(),
            ptr::null(),
            0,
            c_int::try_from(ffi::CWD_EXPAND).unwrap_or_default(),
        )
    };
    if dir.is_null() {
        return None;
    }
    // SAFETY: the string PHP just allocated, which ends with NUL.
    let bytes = unsafe { CStr::from_ptr(dir) }.to_bytes().to_vec();
    // SAFETY: allocated by PHP's memory manager, and not used after this.
    unsafe { efree(dir.cast()) };
    native_path(bytes).ok()
}

/// The bytes of a PHP string as they are: the path itself on Unix.
#[cfg(unix)]
#[expect(clippy::unnecessary_wraps, reason = "fails on Windows")]
fn native_path(bytes: Vec<u8>) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    Ok(std::ffi::OsString::from_vec(bytes).into())
}

/// The bytes of a PHP string as they are: UTF-8 on Windows.
#[cfg(not(unix))]
fn native_path(bytes: Vec<u8>) -> io::Result<PathBuf> {
    String::from_utf8(bytes)
        .map(PathBuf::from)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
}

/// A stream of PHP, closed on drop.
pub struct Stream {
    stream: NonNull<php_stream>,
    /// Kept apart from the stream, which PHP may free first (see `Drop`).
    resource: *mut zend_resource,
}

impl Stream {
    /// Opens `url` as `fopen($url, $mode)` would, without a context.
    ///
    /// # Errors
    ///
    /// When PHP cannot open it, after PHP's own warning.
    pub fn open(url: &CStr, mode: &CStr) -> io::Result<Self> {
        // SAFETY: both strings end with NUL and PHP is running a script.
        let stream = unsafe {
            ffi::_php_stream_open_wrapper_ex(
                url.as_ptr(),
                mode.as_ptr(),
                c_int::try_from(ffi::REPORT_ERRORS).unwrap_or_default(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        let stream = NonNull::new(stream)
            .ok_or_else(|| io::Error::other(format!("cannot open {}", url.to_string_lossy())))?;
        // SAFETY: the stream PHP just opened.
        let resource = unsafe { stream.as_ref() }.res;
        Ok(Self { stream, resource })
    }

    /// Whether the stream can seek: a pipe cannot (`PHP_STREAM_FLAG_NO_SEEK`),
    /// nor a wrapper without a seek, such as `php://output`.
    pub fn seekable(&self) -> bool {
        // SAFETY: the stream is open.
        let stream = unsafe { self.stream.as_ref() };
        // SAFETY: the operations of a stream are static.
        let ops = unsafe { &*stream.ops };
        stream.flags & ffi::PHP_STREAM_FLAG_NO_SEEK == 0 && ops.seek.is_some()
    }

    /// Closes the stream as `fclose()` does, but reports a failure of the
    /// flush that ends its write filters or of the close itself (§7.2).
    ///
    /// # Errors
    ///
    /// When PHP's flush or close fails.
    pub fn close(self) -> io::Result<()> {
        let this = ManuallyDrop::new(self);
        if !this.alive() {
            return Ok(());
        }
        let stream = this.stream.as_ptr();
        // SAFETY: the stream is open; 1 is the flush of closing.
        let flushed = unsafe { ffi::_php_stream_flush(stream, 1) };
        // _php_stream_free flushes the write filters again on closing, and a
        // filter may emit its tail twice: they go now, as it would free them.
        // SAFETY: the stream is open, and each filter of its chain too.
        unsafe {
            while !(*stream).writefilters.head.is_null() {
                ffi::php_stream_filter_remove((*stream).writefilters.head, yes());
            }
        }
        // SAFETY: the stream is open, and `ManuallyDrop` keeps `Drop` from
        // freeing it again.
        let closed = unsafe { free(stream) };
        if flushed != 0 || closed != 0 {
            return Err(io::Error::other("cannot close the PHP stream"));
        }
        Ok(())
    }

    /// Whether PHP has not closed the stream yet: at shutdown it closes every
    /// resource, this stream included, before it frees the objects that may
    /// hold it; the resource itself lives on without its pointer until after
    /// them.
    fn alive(&self) -> bool {
        // SAFETY: the resource of an open stream, still allocated (above).
        !self.resource.is_null() && !unsafe { (*self.resource).ptr.is_null() }
    }
}

/// `true` as the `int` of PHP 8.3 or the `bool` of 8.5.
fn yes<T: From<bool>>() -> T {
    T::from(true)
}

impl Seek for Stream {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let (offset, whence) = match position {
            SeekFrom::Start(offset) => (
                zend_off_t::try_from(offset)
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?,
                SEEK_SET,
            ),
            SeekFrom::Current(offset) => (offset, SEEK_CUR),
            SeekFrom::End(offset) => (offset, SEEK_END),
        };
        // SAFETY: the stream is open.
        if unsafe { ffi::_php_stream_seek(self.stream.as_ptr(), offset, whence) } != 0 {
            return Err(io::Error::other("cannot seek the PHP stream"));
        }
        // SAFETY: the stream is open.
        let position = unsafe { ffi::_php_stream_tell(self.stream.as_ptr()) };
        u64::try_from(position)
            .map_err(|_| io::Error::other("cannot tell the position of the PHP stream"))
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // SAFETY: the stream is open and `buf` is writable for its length.
        let read = unsafe {
            ffi::_php_stream_read(self.stream.as_ptr(), buf.as_mut_ptr().cast(), buf.len())
        };
        usize::try_from(read).map_err(|_| io::Error::other("cannot read the PHP stream"))
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        // SAFETY: the stream is open and `buf` is readable for its length.
        let written =
            unsafe { ffi::_php_stream_write(self.stream.as_ptr(), buf.as_ptr().cast(), buf.len()) };
        usize::try_from(written).map_err(|_| io::Error::other("cannot write the PHP stream"))
    }

    fn flush(&mut self) -> io::Result<()> {
        // SAFETY: the stream is open; 0 is not the flush of closing, which
        // would end the filters too early.
        if unsafe { ffi::_php_stream_flush(self.stream.as_ptr(), 0) } != 0 {
            return Err(io::Error::other("cannot flush the PHP stream"));
        }
        Ok(())
    }
}

/// Closes the stream ignoring the result, as `fclose()` does; `close()`
/// reports it.
impl Drop for Stream {
    fn drop(&mut self) {
        if !self.alive() {
            return;
        }
        // SAFETY: the stream is still open, and nothing uses it after this.
        unsafe {
            free(self.stream.as_ptr());
        }
    }
}
