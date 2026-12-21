//! TUN devices that are file descriptors.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;

use super::TunDevice;

/// A TUN device given by its file descriptor.
pub struct FdTun {
    device: File,
    /// Closing it makes `stopped` readable, which wakes the reader.
    running: Mutex<Option<UnixStream>>,
    stopped: UnixStream,
}

impl FdTun {
    pub fn new(fd: OwnedFd) -> io::Result<Self> {
        // SAFETY: fcntl on a descriptor we own; failure is reported.
        unsafe {
            let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
            if flags < 0 || libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        let (running, stopped) = UnixStream::pair()?;
        Ok(Self { device: File::from(fd), running: Mutex::new(Some(running)), stopped })
    }
}

impl TunDevice for FdTun {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let poll = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let mut fds = [poll(self.device.as_raw_fd()), poll(self.stopped.as_raw_fd())];
        loop {
            // SAFETY: fds is a valid array of two.
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            if fds[1].revents != 0 || fds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return Err(io::ErrorKind::BrokenPipe.into());
            }
            match (&self.device).read(buf) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                result => return result,
            }
        }
    }

    fn write(&self, packet: &[u8]) {
        // A full or closing device drops packets, like any network.
        let _ = (&self.device).write(packet);
    }

    fn stop(&self) {
        *self.running.lock().unwrap() = None;
    }
}
