//! Which state directories are being signed out of and deleted.
//!
//! Process-wide, because such a sign-out outlives its controller: Android can
//! restart the VPN service, and with it the controller, at any moment.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

static HELD: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
static FREED: Condvar = Condvar::new();

/// Keeps others away from a directory until dropped.
pub(crate) struct Lease(PathBuf);

impl Lease {
    pub fn try_take(dir: &Path) -> Option<Self> {
        HELD.lock().unwrap().insert(dir.to_owned()).then(|| Self(dir.to_owned()))
    }

    /// Waits until the directory is free.
    pub fn take(dir: &Path) -> Self {
        let mut held = FREED.wait_while(HELD.lock().unwrap(), |held| held.contains(dir)).unwrap();
        held.insert(dir.to_owned());
        Self(dir.to_owned())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        HELD.lock().unwrap().remove(&self.0);
        FREED.notify_all();
    }
}
