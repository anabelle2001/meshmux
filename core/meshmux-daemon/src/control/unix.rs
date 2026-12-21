//! The control connection as a Unix socket.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Where the NixOS module (and any other system service) puts the socket.
const SYSTEM_SOCKET: &str = "/run/meshmux/control.sock";

pub type Stream = UnixStream;

/// `$MESHMUX_SOCKET`, else the one next to the configuration, else the system
/// service's if it exists.
pub fn socket_path(dir: &Path) -> PathBuf {
    if let Some(p) = std::env::var_os("MESHMUX_SOCKET") {
        return p.into();
    }
    let own = dir.join("control.sock");
    let system = PathBuf::from(SYSTEM_SOCKET);
    if !own.exists() && system.exists() {
        return system;
    }
    own
}

pub fn connect(path: &Path) -> io::Result<Stream> {
    let s = UnixStream::connect(path)?;
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    Ok(s)
}

pub struct Listener(UnixListener);

impl Listener {
    pub fn bind(path: &Path) -> io::Result<Self> {
        let _ = std::fs::remove_file(path); // left over from a crash
                                            // `run` set a umask that keeps others out until the next line.
        let listener = UnixListener::bind(path)?;
        // Whoever can write here controls the machine's network: owner and group only.
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
        Ok(Self(listener))
    }

    pub fn accept(&mut self) -> io::Result<Stream> {
        let (s, _) = self.0.accept()?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        s.set_write_timeout(Some(Duration::from_secs(5)))?;
        Ok(s)
    }
}

/// Ends a connection whose reply has been written.
pub fn finish(_: Stream) {}
