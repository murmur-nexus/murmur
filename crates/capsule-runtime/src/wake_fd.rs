//! An eventfd that wakes a thread blocked in `poll(2)` on it.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

/// A close-on-exec, non-blocking eventfd. [`WakeFd::wake`] makes it readable until
/// [`WakeFd::drain`] resets it.
///
/// Close-on-exec matters: capsule commands are spawned from this process, and the descriptor must
/// never reach one.
#[derive(Debug)]
pub(crate) struct WakeFd(OwnedFd);

#[allow(unsafe_code)]
impl WakeFd {
    /// Errors if the kernel refuses a new eventfd (the process or system descriptor limit).
    pub(crate) fn new() -> io::Result<Self> {
        // SAFETY: `eventfd` takes two integers and returns a fresh descriptor or -1.
        let raw = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` was just returned by a successful `eventfd` and nothing else owns it.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(raw) }))
    }

    /// Adds 1 to the counter, which leaves the eventfd readable. A failed write (the counter
    /// saturated) also leaves it readable.
    pub(crate) fn wake(&self) {
        let one: u64 = 1;
        // SAFETY: the descriptor is the eventfd `self` owns; the buffer is an 8-byte local, the
        // size an eventfd write takes.
        unsafe {
            libc::write(
                self.0.as_raw_fd(),
                std::ptr::addr_of!(one).cast(),
                std::mem::size_of::<u64>(),
            );
        }
    }

    /// Resets the counter to zero, so the eventfd is no longer readable until the next
    /// [`WakeFd::wake`]. A read of an already-zero counter fails with `EAGAIN` and changes nothing.
    pub(crate) fn drain(&self) {
        let mut counter: u64 = 0;
        // SAFETY: an 8-byte read of the eventfd `self` owns into a local `u64`.
        unsafe {
            libc::read(
                self.0.as_raw_fd(),
                std::ptr::addr_of_mut!(counter).cast(),
                std::mem::size_of::<u64>(),
            );
        }
    }
}

impl AsRawFd for WakeFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::WakeFd;
    use std::os::fd::AsRawFd;

    fn readable(fd: &WakeFd) -> bool {
        let mut polled = libc::pollfd {
            fd: fd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `polled` is a live local and the count matches it.
        #[allow(unsafe_code)]
        let rc = unsafe { libc::poll(&mut polled, 1, 0) };
        rc > 0 && polled.revents & libc::POLLIN != 0
    }

    #[test]
    fn a_wake_stays_readable_until_drained() {
        let fd = WakeFd::new().unwrap();
        assert!(!readable(&fd), "a fresh eventfd is not readable");
        fd.wake();
        assert!(readable(&fd), "a wake makes it readable");
        assert!(readable(&fd), "polling does not consume the wake");
        fd.drain();
        assert!(!readable(&fd), "a drain resets it");
        fd.drain();
        assert!(!readable(&fd), "draining an empty counter changes nothing");
    }
}
