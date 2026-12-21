//! The network interface, by means of `wintun.dll` (<https://www.wintun.net>).

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;

use meshmux::runtime::TunDevice;
use windows_sys::core::{GUID, PCSTR, PCWSTR};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_ITEMS, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::NetworkManagement::IpHelper::{GetIfEntry2, MIB_IF_ROW2};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForMultipleObjects, INFINITE};

/// Always the same, so that Windows recognises the network instead of calling
/// it "Network 2" and so on.
const ID: GUID = GUID::from_u128(0x8a1f0c52_6d3e_4b7a_9c41_6d6573686d78);
/// Room for packets waiting in each direction. A power of two.
const RING: u32 = 4 * 1024 * 1024;

type Ptr = *mut c_void;

/// The functions of `wintun.h`.
struct Api {
    create: unsafe extern "system" fn(PCWSTR, PCWSTR, *const GUID) -> Ptr,
    close: unsafe extern "system" fn(Ptr),
    luid: unsafe extern "system" fn(Ptr, *mut NET_LUID_LH),
    start: unsafe extern "system" fn(Ptr, u32) -> Ptr,
    end: unsafe extern "system" fn(Ptr),
    read_event: unsafe extern "system" fn(Ptr) -> HANDLE,
    receive: unsafe extern "system" fn(Ptr, *mut u32) -> *mut u8,
    release: unsafe extern "system" fn(Ptr, *const u8),
    allocate: unsafe extern "system" fn(Ptr, u32) -> *mut u8,
    send: unsafe extern "system" fn(Ptr, *const u8),
}

#[allow(clippy::missing_transmute_annotations)] // they are the fields' types
fn api() -> io::Result<&'static Api> {
    static API: OnceLock<Result<Api, i32>> = OnceLock::new();
    let failed = || io::Error::last_os_error().raw_os_error().unwrap_or(0);
    let load = || {
        let path = std::env::current_exe().map_err(|_| failed())?.with_file_name("wintun.dll");
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: an absolute, NUL-terminated path. The library is never unloaded.
        let library = unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
        if library.is_null() {
            return Err(failed());
        }
        // SAFETY: a valid library and NUL-terminated names.
        let find = |name: PCSTR| unsafe { GetProcAddress(library, name) }.ok_or_else(failed);
        // SAFETY: the signatures are those of wintun.h.
        unsafe {
            Ok(Api {
                create: std::mem::transmute(find(c"WintunCreateAdapter".as_ptr().cast())?),
                close: std::mem::transmute(find(c"WintunCloseAdapter".as_ptr().cast())?),
                luid: std::mem::transmute(find(c"WintunGetAdapterLUID".as_ptr().cast())?),
                start: std::mem::transmute(find(c"WintunStartSession".as_ptr().cast())?),
                end: std::mem::transmute(find(c"WintunEndSession".as_ptr().cast())?),
                read_event: std::mem::transmute(find(c"WintunGetReadWaitEvent".as_ptr().cast())?),
                receive: std::mem::transmute(find(c"WintunReceivePacket".as_ptr().cast())?),
                release: std::mem::transmute(find(c"WintunReleaseReceivePacket".as_ptr().cast())?),
                allocate: std::mem::transmute(find(c"WintunAllocateSendPacket".as_ptr().cast())?),
                send: std::mem::transmute(find(c"WintunSendPacket".as_ptr().cast())?),
            })
        }
    };
    API.get_or_init(load).as_ref().map_err(|code| io::Error::from_raw_os_error(*code))
}

/// Whether the interface is still there.
pub fn exists(luid: NET_LUID_LH) -> bool {
    let mut row = MIB_IF_ROW2 { InterfaceLuid: luid, ..Default::default() };
    // SAFETY: a valid row that names an interface.
    unsafe { GetIfEntry2(&mut row) == 0 }
}

/// A Wintun interface. It disappears when this is dropped, or the process ends.
pub struct Adapter {
    api: &'static Api,
    adapter: Ptr,
    session: Ptr,
    readable: HANDLE,
    stopped: HANDLE,
}

// SAFETY: Wintun's functions may be called from any thread. The handles only
// go away in `drop`, when nobody else has a reference.
unsafe impl Send for Adapter {}
// SAFETY: as above.
unsafe impl Sync for Adapter {}

impl Adapter {
    pub fn create(name: &str) -> io::Result<Self> {
        let api = api()?;
        let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // SAFETY: NUL-terminated names, results checked, and everything made
        // before a failure is given back.
        unsafe {
            let adapter = (api.create)(name.as_ptr(), name.as_ptr(), &ID);
            if adapter.is_null() {
                return Err(io::Error::last_os_error());
            }
            let session = (api.start)(adapter, RING);
            if session.is_null() {
                let e = io::Error::last_os_error();
                (api.close)(adapter);
                return Err(e);
            }
            let stopped = CreateEventW(std::ptr::null(), 1, 0, std::ptr::null());
            let new = Self { api, adapter, session, readable: (api.read_event)(session), stopped };
            if stopped.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(new)
        }
    }

    pub fn luid(&self) -> NET_LUID_LH {
        let mut luid = NET_LUID_LH::default();
        // SAFETY: a valid adapter and place for the result.
        unsafe { (self.api.luid)(self.adapter, &mut luid) };
        luid
    }
}

impl TunDevice for Adapter {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        let events = [self.stopped, self.readable];
        loop {
            // SAFETY: valid events; a packet is `len` bytes until it is released.
            unsafe {
                if WaitForMultipleObjects(1, events.as_ptr(), 0, 0) == WAIT_OBJECT_0 {
                    return Err(io::ErrorKind::BrokenPipe.into());
                }
                let mut len = 0;
                let packet = (self.api.receive)(self.session, &mut len);
                if !packet.is_null() {
                    let len = len as usize;
                    let fits = len <= buf.len();
                    if fits {
                        buf[..len].copy_from_slice(std::slice::from_raw_parts(packet, len));
                    }
                    (self.api.release)(self.session, packet);
                    if fits {
                        return Ok(len);
                    }
                    continue;
                }
                let e = io::Error::last_os_error();
                if e.raw_os_error() != Some(ERROR_NO_MORE_ITEMS as i32) {
                    return Err(e);
                }
                WaitForMultipleObjects(2, events.as_ptr(), 0, INFINITE);
            }
        }
    }

    fn write(&self, packet: &[u8]) {
        let Ok(len) = u32::try_from(packet.len()) else { return };
        // SAFETY: Wintun gives us `len` bytes until we send them.
        unsafe {
            let room = (self.api.allocate)(self.session, len);
            if !room.is_null() {
                room.copy_from_nonoverlapping(packet.as_ptr(), packet.len());
                (self.api.send)(self.session, room);
            } // else it is full or going away
        }
    }

    fn stop(&self) {
        // SAFETY: a valid event.
        unsafe { SetEvent(self.stopped) };
    }
}

impl Drop for Adapter {
    fn drop(&mut self) {
        // SAFETY: nobody else uses them any more.
        unsafe {
            (self.api.end)(self.session);
            (self.api.close)(self.adapter);
            if !self.stopped.is_null() {
                CloseHandle(self.stopped);
            }
        }
    }
}
