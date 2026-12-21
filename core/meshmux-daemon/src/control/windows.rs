//! The control connection as a named pipe.

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows_sys::Win32::Foundation::{LocalFree, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    FlushFileBuffers, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

pub type Stream = File;

/// `%MESHMUX_SOCKET%`, else the service's pipe.
pub fn socket_path(_: &Path) -> PathBuf {
    std::env::var_os("MESHMUX_SOCKET").map_or_else(|| r"\\.\pipe\meshmux".into(), Into::into)
}

/// Full access for the system, administrators and whoever runs the daemon;
/// read and write for people sitting at the machine (as with the official
/// clients), but nobody over the network.
const ACCESS: &str = "D:P(D;;GA;;;NU)(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;GRGW;;;IU)";

pub fn connect(path: &Path) -> io::Result<Stream> {
    let mut tries = 0;
    loop {
        // The server may learn who we are, but not act as us.
        let flags = SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
        match OpenOptions::new().read(true).write(true).security_qos_flags(flags).open(path) {
            // Between two calls of `accept` nobody listens.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < 40 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

pub struct Listener {
    name: Vec<u16>,
    /// The end the next client will connect to.
    next: File,
}

impl Listener {
    pub fn bind(path: &Path) -> io::Result<Self> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // Fails if somebody else already has a pipe of that name.
        let next = create(&name, FILE_FLAG_FIRST_PIPE_INSTANCE)?;
        Ok(Self { name, next })
    }

    pub fn accept(&mut self) -> io::Result<Stream> {
        // SAFETY: a valid pipe handle, used synchronously.
        if unsafe { ConnectNamedPipe(self.next.as_raw_handle(), std::ptr::null_mut()) } == 0 {
            let e = io::Error::last_os_error();
            // Somebody may connect before we ask, and even be gone again.
            if e.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
                self.next = create(&self.name, 0)?;
                return Err(e);
            }
        }
        Ok(std::mem::replace(&mut self.next, create(&self.name, 0)?))
    }
}

fn create(name: &[u16], flags: u32) -> io::Result<File> {
    let sddl: Vec<u16> = ACCESS.encode_utf16().chain([0]).collect();
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    // SAFETY: NUL-terminated input; the descriptor is freed below.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut())
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attributes =
        SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 };
    // SAFETY: a NUL-terminated name and attributes that outlive the call.
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | flags,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            &attributes,
        )
    };
    let result = if handle == INVALID_HANDLE_VALUE { Err(io::Error::last_os_error()) } else { Ok(handle) };
    // SAFETY: allocated by the conversion above.
    unsafe { LocalFree(descriptor) };
    // SAFETY: a new handle nobody else owns.
    result.map(|h| unsafe { File::from_raw_handle(h) })
}

/// Waits until the client has read the reply, which closing might throw away.
pub fn finish(conn: Stream) {
    // SAFETY: a valid handle.
    unsafe { FlushFileBuffers(conn.as_raw_handle()) };
}
