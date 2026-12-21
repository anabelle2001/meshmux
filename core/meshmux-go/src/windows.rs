//! `meshmux_go.dll`, from the directory the program is in.

use std::ffi::{c_char, c_int, c_void};
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;

use windows_sys::core::PCSTR;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};

macro_rules! api {
    ($(fn $name:ident($($arg:ident: $type:ty),*) $(-> $ret:ty)?;)*) => {
        pub struct Api {
            $($name: unsafe extern "C" fn($($type),*) $(-> $ret)?,)*
        }

        impl Api {
            /// `find` returns the address of a function, never null.
            unsafe fn new(find: impl Fn(PCSTR) -> Result<*const c_void, String>) -> Result<Self, String> {
                Ok(Self {
                    // SAFETY: the signatures are those of go/meshmux_go.h.
                    $($name: unsafe { std::mem::transmute::<*const c_void, unsafe extern "C" fn($($type),*) $(-> $ret)?>(
                        find(concat!(stringify!($name), "\0").as_ptr())?
                    ) },)*
                })
            }
        }

        $(pub unsafe fn $name($($arg: $type),*) $(-> $ret)? {
            let api = load().expect("checked before the first call");
            // SAFETY: the caller keeps the contract of go/meshmux_go.h.
            unsafe { (api.$name)($($arg),*) }
        })*
    };
}

api! {
    fn mmgo_init(on_packet: extern "C" fn(u64, *const u8, usize), on_event: extern "C" fn(u64, *const c_char));
    fn mmgo_new(config_json: *const c_char) -> u64;
    fn mmgo_start(handle: u64) -> c_int;
    fn mmgo_stop(handle: u64) -> c_int;
    fn mmgo_free(handle: u64);
    fn mmgo_send(handle: u64, packet: *const u8, len: usize);
    fn mmgo_logout(handle: u64) -> c_int;
    fn mmgo_login(handle: u64) -> c_int;
    fn mmgo_set_exit_node(handle: u64, id: *const c_char) -> c_int;
    fn mmgo_last_error() -> *mut c_char;
    fn mmgo_free_string(s: *mut c_char);
}

pub fn load() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(open).as_ref().map_err(Clone::clone)
}

fn open() -> Result<Api, String> {
    let path = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("meshmux_go.dll");
    let fail = |e: std::io::Error| format!("loading {}: {e}", path.display());
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: an absolute, NUL-terminated path. The library is never unloaded.
    let library = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if library.is_null() {
        return Err(fail(std::io::Error::last_os_error()));
    }
    // SAFETY: a valid library and NUL-terminated names.
    unsafe {
        Api::new(|name| GetProcAddress(library, name).map(|f| f as *const c_void).ok_or_else(|| fail(std::io::Error::last_os_error())))
    }
}
