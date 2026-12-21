//! Keeping other users out of the service's directory, which holds the keys of
//! every network.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW, SetNamedSecurityInfoW, SetSecurityInfo, SDDL_REVISION_1,
    SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, IsWellKnownSid, WinBuiltinAdministratorsSid, WinLocalSystemSid, ACL,
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

/// Only the system and administrators, also for everything inside.
const ACCESS: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
/// Same as [`ACCESS`], plus read-only access for local interactive users (the
/// same group that can talk to the named pipe) so the UI can show service
/// crash reasons without elevating. Network users are explicitly denied.
const LOG_ACCESS: &str = "O:BAD:P(D;;FA;;;NU)(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;IU)";

/// A security descriptor allocated by Windows.
struct Descriptor(PSECURITY_DESCRIPTOR);

impl Drop for Descriptor {
    fn drop(&mut self) {
        // SAFETY: Windows allocated it with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

/// Creates `dir` if needed and restricts it. Anybody may create directories in
/// `C:\ProgramData`, so one that somebody else made isn't used: it could lead
/// anywhere.
pub fn private_dir(dir: &Path) -> Result<(), String> {
    let fail = |e: io::Error| format!("{}: {e}", dir.display());
    match std::fs::create_dir(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let is_link = std::fs::symlink_metadata(dir).map_err(fail)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
            if is_link || !owned_by_administrators(dir).map_err(fail)? {
                return Err(format!("{} wasn't made by an administrator; delete it first", dir.display()));
            }
        }
        Err(e) => return Err(fail(e)),
    }
    restrict(dir).map_err(fail)
}

/// Lets local interactive users read `file` (for `meshmux.log` diagnostics)
/// while keeping it writable only by SYSTEM and administrators and protected
/// from directory inheritance.
pub fn allow_interactive_read(file: &File) -> io::Result<()> {
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    let (mut owner, mut dacl): (PSID, *mut ACL) = (std::ptr::null_mut(), std::ptr::null_mut());
    let (mut present, mut defaulted) = (0, 0);
    // SAFETY: NUL-terminated SDDL string, valid opened file handle, and valid
    // out-pointers; `owner` and `dacl` borrow from `descriptor`.
    unsafe {
        let ok = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(LOG_ACCESS).as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        );
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let _descriptor = Descriptor(descriptor);
        if GetSecurityDescriptorOwner(descriptor, &mut owner, &mut defaulted) == 0
            || GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) == 0
        {
            return Err(io::Error::last_os_error());
        }
        check(SetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            owner,
            std::ptr::null_mut(),
            dacl,
            std::ptr::null_mut(),
        ))
    }
}

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

fn owned_by_administrators(path: &Path) -> io::Result<bool> {
    let (mut owner, mut descriptor): (PSID, PSECURITY_DESCRIPTOR) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: a NUL-terminated path and valid places for the results; `owner`
    // points into `descriptor`, which lives until the end.
    unsafe {
        check(GetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        ))?;
        let _descriptor = Descriptor(descriptor);
        Ok([WinBuiltinAdministratorsSid, WinLocalSystemSid].iter().any(|sid| IsWellKnownSid(owner, *sid) != 0))
    }
}

fn restrict(path: &Path) -> io::Result<()> {
    let mut descriptor: *mut c_void = std::ptr::null_mut();
    let (mut owner, mut dacl): (PSID, *mut ACL) = (std::ptr::null_mut(), std::ptr::null_mut());
    let (mut present, mut defaulted) = (0, 0);
    // SAFETY: NUL-terminated strings and valid places for the results; `owner`
    // and `dacl` point into `descriptor`, which lives until the end.
    unsafe {
        let ok = ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(ACCESS).as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            std::ptr::null_mut(),
        );
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let _descriptor = Descriptor(descriptor);
        if GetSecurityDescriptorOwner(descriptor, &mut owner, &mut defaulted) == 0
            || GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted) == 0
        {
            return Err(io::Error::last_os_error());
        }
        check(SetNamedSecurityInfoW(
            wide(path).as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            owner,
            std::ptr::null_mut(),
            dacl,
            std::ptr::null_mut(),
        ))
    }
}
