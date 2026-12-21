//! Fail-closed outbound internet blocking via Windows Filtering Platform (WFP).
//!
//! Filters are non-dynamic and non-persistent: they survive a daemon crash or
//! Wintun disappearance (matching Linux's `ip rule`s) and clear automatically
//! on reboot so a broken install cannot leave a PC permanently offline.
//!
//! `fwpuclnt.dll` is loaded on first use with `GetProcAddress` so unrelated CLI
//! commands and Wine tests don't depend on static WFP imports.

use std::ffi::c_void;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;

use windows_sys::core::{GUID, PCSTR, PCWSTR};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, FWP_E_ALREADY_EXISTS, FWP_E_FILTER_NOT_FOUND, FWP_E_PROVIDER_NOT_FOUND,
    FWP_E_SUBLAYER_NOT_FOUND, HANDLE,
};
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::{
    FWPM_ACTION0, FWPM_CONDITION_ALE_APP_ID, FWPM_CONDITION_FLAGS, FWPM_CONDITION_IP_LOCAL_INTERFACE, FWPM_CONDITION_IP_LOCAL_PORT,
    FWPM_CONDITION_IP_PROTOCOL, FWPM_CONDITION_IP_REMOTE_ADDRESS, FWPM_CONDITION_IP_REMOTE_PORT, FWPM_DISPLAY_DATA0, FWPM_FILTER0,
    FWPM_FILTER_CONDITION0, FWPM_FILTER_ENUM_TEMPLATE0, FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_PROVIDER0,
    FWPM_SESSION0, FWPM_SUBLAYER0, FWP_ACTION_BLOCK, FWP_ACTION_PERMIT, FWP_BYTE_BLOB, FWP_BYTE_BLOB_TYPE, FWP_CONDITION_FLAG_IS_LOOPBACK,
    FWP_CONDITION_VALUE0, FWP_FILTER_ENUM_OVERLAPPING, FWP_MATCH_EQUAL, FWP_MATCH_FLAGS_ALL_SET, FWP_UINT16, FWP_UINT32, FWP_UINT64,
    FWP_UINT8, FWP_V4_ADDR_AND_MASK, FWP_V4_ADDR_MASK, FWP_V6_ADDR_AND_MASK, FWP_V6_ADDR_MASK, FWP_VALUE0,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows_sys::Win32::System::Rpc::RPC_C_AUTHN_DEFAULT;
use windows_sys::Win32::System::Threading::CreateMutexW;

use super::underlay::{RemotePermitV4, RemotePermitV6};

/// Fixed GUIDs owned exclusively by meshmux.
const PROVIDER_KEY: GUID = GUID::from_u128(0x5d4c3b2a_1908_4f7e_8c6d_6d6573686d78);
const SUBLAYER_KEY: GUID = GUID::from_u128(0x6e5d4c3b_2a19_408f_9d7e_6d6573686d78);
const SUBLAYER_WEIGHT: u16 = 0xE000;

const PROTO_UDP: u8 = 17;
const PROTO_ICMPV6: u8 = 58;
/// Required ICMPv6 NDP / Router Discovery types (RS, RA, NS, NA).
const ICMPV6_NDP_TYPES: [u16; 4] = [133, 134, 135, 136];

/// Filter weights within our sublayer (`FWP_UINT8` accepts `0..=15`).
const W_LOOPBACK: u8 = 15;
const W_ANTI_LOOP: u8 = 14;
const W_SELF: u8 = 13;
const W_TUNNEL: u8 = 12;
const W_LOCAL_PROTO: u8 = 11;
const W_REMOTE_PERMIT: u8 = 10;
const W_BLOCK_ALL: u8 = 0;

struct Api {
    engine_open: unsafe extern "system" fn(PCWSTR, u32, *const c_void, *const FWPM_SESSION0, *mut HANDLE) -> u32,
    engine_close: unsafe extern "system" fn(HANDLE) -> u32,
    txn_begin: unsafe extern "system" fn(HANDLE, u32) -> u32,
    txn_commit: unsafe extern "system" fn(HANDLE) -> u32,
    txn_abort: unsafe extern "system" fn(HANDLE) -> u32,
    provider_add: unsafe extern "system" fn(HANDLE, *const FWPM_PROVIDER0, *const c_void) -> u32,
    provider_delete: unsafe extern "system" fn(HANDLE, *const GUID) -> u32,
    sublayer_add: unsafe extern "system" fn(HANDLE, *const FWPM_SUBLAYER0, *const c_void) -> u32,
    sublayer_get: unsafe extern "system" fn(HANDLE, *const GUID, *mut *mut FWPM_SUBLAYER0) -> u32,
    sublayer_delete: unsafe extern "system" fn(HANDLE, *const GUID) -> u32,
    filter_add: unsafe extern "system" fn(HANDLE, *const FWPM_FILTER0, *const c_void, *mut u64) -> u32,
    filter_delete_by_id: unsafe extern "system" fn(HANDLE, u64) -> u32,
    filter_create_enum: unsafe extern "system" fn(HANDLE, *const FWPM_FILTER_ENUM_TEMPLATE0, *mut HANDLE) -> u32,
    filter_enum: unsafe extern "system" fn(HANDLE, HANDLE, u32, *mut *mut *mut FWPM_FILTER0, *mut u32) -> u32,
    filter_destroy_enum: unsafe extern "system" fn(HANDLE, HANDLE) -> u32,
    get_app_id: unsafe extern "system" fn(PCWSTR, *mut *mut FWP_BYTE_BLOB) -> u32,
    free_memory: unsafe extern "system" fn(*mut *mut c_void),
}

#[allow(clippy::missing_transmute_annotations)]
fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    let load = || {
        let dll = wide("fwpuclnt.dll");
        // SAFETY: NUL-terminated system DLL name; never unloaded.
        let lib = unsafe { LoadLibraryExW(dll.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if lib.is_null() {
            return Err(format!("loading fwpuclnt.dll: {}", io::Error::last_os_error()));
        }
        let find = |name: PCSTR| -> Result<*const c_void, String> {
            // SAFETY: valid module handle and NUL-terminated ASCII symbol name.
            unsafe { GetProcAddress(lib, name) }
                .map(|f| f as *const c_void)
                .ok_or_else(|| format!("fwpuclnt.dll missing export: {}", io::Error::last_os_error()))
        };
        // SAFETY: signatures match Windows SDK fwpmu.h.
        unsafe {
            Ok(Api {
                engine_open: std::mem::transmute(find(c"FwpmEngineOpen0".as_ptr().cast())?),
                engine_close: std::mem::transmute(find(c"FwpmEngineClose0".as_ptr().cast())?),
                txn_begin: std::mem::transmute(find(c"FwpmTransactionBegin0".as_ptr().cast())?),
                txn_commit: std::mem::transmute(find(c"FwpmTransactionCommit0".as_ptr().cast())?),
                txn_abort: std::mem::transmute(find(c"FwpmTransactionAbort0".as_ptr().cast())?),
                provider_add: std::mem::transmute(find(c"FwpmProviderAdd0".as_ptr().cast())?),
                provider_delete: std::mem::transmute(find(c"FwpmProviderDeleteByKey0".as_ptr().cast())?),
                sublayer_add: std::mem::transmute(find(c"FwpmSubLayerAdd0".as_ptr().cast())?),
                sublayer_get: std::mem::transmute(find(c"FwpmSubLayerGetByKey0".as_ptr().cast())?),
                sublayer_delete: std::mem::transmute(find(c"FwpmSubLayerDeleteByKey0".as_ptr().cast())?),
                filter_add: std::mem::transmute(find(c"FwpmFilterAdd0".as_ptr().cast())?),
                filter_delete_by_id: std::mem::transmute(find(c"FwpmFilterDeleteById0".as_ptr().cast())?),
                filter_create_enum: std::mem::transmute(find(c"FwpmFilterCreateEnumHandle0".as_ptr().cast())?),
                filter_enum: std::mem::transmute(find(c"FwpmFilterEnum0".as_ptr().cast())?),
                filter_destroy_enum: std::mem::transmute(find(c"FwpmFilterDestroyEnumHandle0".as_ptr().cast())?),
                get_app_id: std::mem::transmute(find(c"FwpmGetAppIdFromFileName0".as_ptr().cast())?),
                free_memory: std::mem::transmute(find(c"FwpmFreeMemory0".as_ptr().cast())?),
            })
        }
    };
    API.get_or_init(load).as_ref().map_err(Clone::clone)
}

/// Machine-wide lock ensuring only one meshmux process owns the WFP rules.
/// Uses the existence of a named kernel object (`CreateMutexW` with
/// `bInitialOwner = FALSE` + `ERROR_ALREADY_EXISTS`), so it is neither
/// recursive on the same thread nor tied to a specific thread, and the kernel
/// automatically destroys it if the process crashes.
pub struct CaptureLock {
    handle: HANDLE,
}

impl CaptureLock {
    pub fn acquire() -> Result<Option<Self>, String> {
        let name = wide(r"Global\meshmux-internet");
        // SAFETY: valid NUL-terminated name; handle is checked before use.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(format!("acquiring internet lock: {}", io::Error::last_os_error()));
        }
        // SAFETY: immediately inspecting the last error set by CreateMutexW.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: valid handle; we didn't create the object, so close it.
            unsafe { CloseHandle(handle) };
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }

    pub fn release_internet(self) -> Result<(), String> {
        let res = clear_block();
        drop(self);
        res
    }
}

impl Drop for CaptureLock {
    fn drop(&mut self) {
        // SAFETY: valid kernel handle owned exclusively by this guard.
        unsafe { CloseHandle(self.handle) };
    }
}

/// Removes WFP filters left behind by a crash, unless another running meshmux
/// owns `CaptureLock`.
pub fn release_internet() -> Result<(), String> {
    match CaptureLock::acquire()? {
        Some(lock) => lock.release_internet(),
        None => Ok(()), // another running meshmux owns the rules
    }
}

/// Returns whether our WFP sublayer is currently present in the engine, so
/// `apply()` can detect BFE restarts or external removal and heal itself.
pub fn is_sublayer_present() -> bool {
    let Ok(engine) = Engine::open() else { return false };
    let mut ptr: *mut FWPM_SUBLAYER0 = std::ptr::null_mut();
    // SAFETY: valid engine handle and output pointer; freed with FwpmFreeMemory0.
    let code = unsafe { (engine.api.sublayer_get)(engine.handle, &SUBLAYER_KEY, &mut ptr) };
    if code == ERROR_SUCCESS && !ptr.is_null() {
        let mut raw = ptr.cast::<c_void>();
        // SAFETY: allocated by FwpmSubLayerGetByKey0.
        unsafe { (engine.api.free_memory)(&mut raw) };
        true
    } else {
        false
    }
}

struct Engine {
    api: &'static Api,
    handle: HANDLE,
}

impl Engine {
    fn open() -> Result<Self, String> {
        let api = api()?;
        let mut handle: HANDLE = std::ptr::null_mut();
        // Non-dynamic session so filters survive a daemon crash (matching Linux).
        let session = FWPM_SESSION0 { flags: 0, txnWaitTimeoutInMSec: 10_000, ..Default::default() };
        // SAFETY: valid session pointer and output handle.
        let code = unsafe { (api.engine_open)(std::ptr::null(), RPC_C_AUTHN_DEFAULT as u32, std::ptr::null(), &session, &mut handle) };
        check(code, "FwpmEngineOpen0")?;
        Ok(Self { api, handle })
    }

    fn transact<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        // SAFETY: valid engine handle.
        check(unsafe { (self.api.txn_begin)(self.handle, 0) }, "FwpmTransactionBegin0")?;
        match f() {
            Ok(v) => {
                // SAFETY: active transaction on valid engine handle.
                check(unsafe { (self.api.txn_commit)(self.handle) }, "FwpmTransactionCommit0")?;
                Ok(v)
            }
            Err(e) => {
                // SAFETY: aborting failed transaction.
                unsafe { (self.api.txn_abort)(self.handle) };
                Err(e)
            }
        }
    }

    fn delete_our_filters(&self) -> Result<(), String> {
        let mut ids = Vec::new();
        for layer in [FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6] {
            let mut provider = PROVIDER_KEY;
            let template = FWPM_FILTER_ENUM_TEMPLATE0 {
                providerKey: &mut provider,
                layerKey: layer,
                enumType: FWP_FILTER_ENUM_OVERLAPPING,
                actionMask: 0xFFFF_FFFF,
                ..Default::default()
            };
            let mut enum_handle: HANDLE = std::ptr::null_mut();
            // SAFETY: valid engine handle and template.
            let code = unsafe { (self.api.filter_create_enum)(self.handle, &template, &mut enum_handle) };
            check(code, "FwpmFilterCreateEnumHandle0")?;
            let result = self.collect_filter_ids(enum_handle, &mut ids);
            // SAFETY: valid enum handle.
            unsafe { (self.api.filter_destroy_enum)(self.handle, enum_handle) };
            result?;
        }
        for id in ids {
            // SAFETY: valid engine handle and filter ID from enumeration.
            let del = unsafe { (self.api.filter_delete_by_id)(self.handle, id) };
            if del != ERROR_SUCCESS && del != FWP_E_FILTER_NOT_FOUND as u32 {
                return Err(fmt_err("FwpmFilterDeleteById0", del));
            }
        }
        Ok(())
    }

    fn collect_filter_ids(&self, enum_handle: HANDLE, out: &mut Vec<u64>) -> Result<(), String> {
        loop {
            let mut entries: *mut *mut FWPM_FILTER0 = std::ptr::null_mut();
            let mut count: u32 = 0;
            // SAFETY: valid handles; `entries` freed via `FwpmFreeMemory0`.
            let code = unsafe { (self.api.filter_enum)(self.handle, enum_handle, 256, &mut entries, &mut count) };
            check(code, "FwpmFilterEnum0")?;
            if count == 0 || entries.is_null() {
                break;
            }
            // SAFETY: `entries` holds `count` valid `*mut FWPM_FILTER0` pointers.
            unsafe {
                let slice = std::slice::from_raw_parts(entries, count as usize);
                for &filter_ptr in slice {
                    if !filter_ptr.is_null() && guid_eq((*filter_ptr).subLayerKey, SUBLAYER_KEY) {
                        out.push((*filter_ptr).filterId);
                    }
                }
                let mut raw = entries.cast::<c_void>();
                (self.api.free_memory)(&mut raw);
            }
        }
        Ok(())
    }

    fn add_filter(
        &self,
        name: &str,
        layer: GUID,
        action_type: u32,
        weight: u8,
        conditions: &mut [FWPM_FILTER_CONDITION0],
    ) -> Result<(), String> {
        let mut name_w = wide(name);
        let mut provider = PROVIDER_KEY;
        let mut w = FWP_VALUE0 { r#type: FWP_UINT8, ..Default::default() };
        w.Anonymous.uint8 = weight;
        let mut filter = FWPM_FILTER0 {
            displayData: FWPM_DISPLAY_DATA0 { name: name_w.as_mut_ptr(), description: std::ptr::null_mut() },
            providerKey: &mut provider,
            layerKey: layer,
            subLayerKey: SUBLAYER_KEY,
            weight: w,
            numFilterConditions: conditions.len() as u32,
            filterCondition: if conditions.is_empty() { std::ptr::null_mut() } else { conditions.as_mut_ptr() },
            action: FWPM_ACTION0 { r#type: action_type, ..Default::default() },
            ..Default::default()
        };
        let mut id = 0u64;
        // SAFETY: all pointers inside `filter` live for the duration of the call.
        let code = unsafe { (self.api.filter_add)(self.handle, &mut filter, std::ptr::null(), &mut id) };
        check(code, name)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // SAFETY: valid engine handle.
        unsafe { (self.api.engine_close)(self.handle) };
    }
}

struct AppId {
    api: &'static Api,
    blob: *mut FWP_BYTE_BLOB,
}

impl AppId {
    fn current_exe(api: &'static Api) -> Result<Self, String> {
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let exe_w = wide(exe);
        let mut blob: *mut FWP_BYTE_BLOB = std::ptr::null_mut();
        // SAFETY: NUL-terminated path; `blob` is freed in Drop.
        let code = unsafe { (api.get_app_id)(exe_w.as_ptr(), &mut blob) };
        check(code, "FwpmGetAppIdFromFileName0")?;
        Ok(Self { api, blob })
    }
}

impl Drop for AppId {
    fn drop(&mut self) {
        if !self.blob.is_null() {
            let mut raw = self.blob.cast::<c_void>();
            // SAFETY: allocated by `FwpmGetAppIdFromFileName0`.
            unsafe { (self.api.free_memory)(&mut raw) };
        }
    }
}

/// Replaces all meshmux WFP filters transactionally to enforce fail-closed
/// outbound blocking outside `wintun_luid` while permitting `meshmux.exe`,
/// loopback, DHCP/NDP, and active non-default routes scoped to their LUIDs.
pub fn apply_block(wintun_luid: u64, v4_permits: &[RemotePermitV4], v6_permits: &[RemotePermitV6]) -> Result<(), String> {
    let engine = Engine::open()?;
    let app_id = AppId::current_exe(engine.api)?;
    let mut luid_val = wintun_luid;

    engine.transact(|| {
        ensure_provider_and_sublayer(&engine)?;
        engine.delete_our_filters()?;

        for layer in [FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6] {
            // 15: permit loopback
            engine.add_filter("meshmux permit loopback", layer, FWP_ACTION_PERMIT, W_LOOPBACK, &mut [cond_loopback()])?;
            // 14: block meshmux.exe from sending into its own Wintun adapter (anti-loop)
            engine.add_filter(
                "meshmux block self-loop",
                layer,
                FWP_ACTION_BLOCK,
                W_ANTI_LOOP,
                &mut [cond_app_id(app_id.blob), cond_local_interface(&mut luid_val)],
            )?;
            // 13: permit meshmux.exe on physical underlay interfaces
            engine.add_filter("meshmux permit service", layer, FWP_ACTION_PERMIT, W_SELF, &mut [cond_app_id(app_id.blob)])?;
            // 12: permit all traffic routed through Wintun
            engine.add_filter("meshmux permit tunnel", layer, FWP_ACTION_PERMIT, W_TUNNEL, &mut [cond_local_interface(&mut luid_val)])?;
            // 0: block all other outbound internet traffic
            engine.add_filter("meshmux block internet", layer, FWP_ACTION_BLOCK, W_BLOCK_ALL, &mut [])?;
        }

        // 11: DHCPv4 (UDP 68 -> 67)
        engine.add_filter(
            "meshmux permit DHCPv4",
            FWPM_LAYER_ALE_AUTH_CONNECT_V4,
            FWP_ACTION_PERMIT,
            W_LOCAL_PROTO,
            &mut [cond_protocol(PROTO_UDP), cond_port(FWPM_CONDITION_IP_LOCAL_PORT, 68), cond_port(FWPM_CONDITION_IP_REMOTE_PORT, 67)],
        )?;
        // 11: DHCPv6 (UDP 546 -> 547)
        engine.add_filter(
            "meshmux permit DHCPv6",
            FWPM_LAYER_ALE_AUTH_CONNECT_V6,
            FWP_ACTION_PERMIT,
            W_LOCAL_PROTO,
            &mut [cond_protocol(PROTO_UDP), cond_port(FWPM_CONDITION_IP_LOCAL_PORT, 546), cond_port(FWPM_CONDITION_IP_REMOTE_PORT, 547)],
        )?;
        // 11: ICMPv6 NDP / Router Discovery (types 133..=136) restricted to link-local / multicast scopes.
        // At ALE_AUTH_CONNECT_V6, WFP matches ICMPv6 type via FWPM_CONDITION_IP_LOCAL_PORT.
        let ndp_scopes = [
            FWP_V6_ADDR_AND_MASK { addr: Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0).octets(), prefixLength: 10 },
            FWP_V6_ADDR_AND_MASK { addr: Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0).octets(), prefixLength: 16 },
        ];
        for icmp_type in ICMPV6_NDP_TYPES {
            for mut scope in ndp_scopes {
                engine.add_filter(
                    "meshmux permit ICMPv6 NDP",
                    FWPM_LAYER_ALE_AUTH_CONNECT_V6,
                    FWP_ACTION_PERMIT,
                    W_LOCAL_PROTO,
                    &mut [cond_protocol(PROTO_ICMPV6), cond_port(FWPM_CONDITION_IP_LOCAL_PORT, icmp_type), cond_remote_v6(&mut scope)],
                )?;
            }
        }

        // 10: active specific remote prefixes on other interfaces, scoped to their originating LUID.
        for permit in v4_permits {
            let mut mask = v4_addr_mask(permit.ip, permit.len);
            let mut permit_luid = permit.luid;
            engine.add_filter(
                "meshmux permit non-default v4",
                FWPM_LAYER_ALE_AUTH_CONNECT_V4,
                FWP_ACTION_PERMIT,
                W_REMOTE_PERMIT,
                &mut [cond_remote_v4(&mut mask), cond_local_interface(&mut permit_luid)],
            )?;
        }
        for permit in v6_permits {
            let mut mask = FWP_V6_ADDR_AND_MASK { addr: permit.ip.octets(), prefixLength: permit.len };
            let mut permit_luid = permit.luid;
            engine.add_filter(
                "meshmux permit non-default v6",
                FWPM_LAYER_ALE_AUTH_CONNECT_V6,
                FWP_ACTION_PERMIT,
                W_REMOTE_PERMIT,
                &mut [cond_remote_v6(&mut mask), cond_local_interface(&mut permit_luid)],
            )?;
        }
        Ok(())
    })
}

/// Removes all meshmux WFP filters, sublayer, and provider. Idempotent.
pub fn clear_block() -> Result<(), String> {
    let engine = Engine::open()?;
    engine.transact(|| {
        engine.delete_our_filters()?;
        // SAFETY: valid engine handle and fixed GUIDs.
        unsafe {
            let code = (engine.api.sublayer_delete)(engine.handle, &SUBLAYER_KEY);
            if code != ERROR_SUCCESS && code != FWP_E_SUBLAYER_NOT_FOUND as u32 {
                return Err(fmt_err("FwpmSubLayerDeleteByKey0", code));
            }
            let code = (engine.api.provider_delete)(engine.handle, &PROVIDER_KEY);
            if code != ERROR_SUCCESS && code != FWP_E_PROVIDER_NOT_FOUND as u32 {
                return Err(fmt_err("FwpmProviderDeleteByKey0", code));
            }
        }
        Ok(())
    })
}

fn ensure_provider_and_sublayer(engine: &Engine) -> Result<(), String> {
    let mut name = wide("meshmux");
    let mut desc = wide("meshmux exit-node fail-closed protection");
    let provider = FWPM_PROVIDER0 {
        providerKey: PROVIDER_KEY,
        displayData: FWPM_DISPLAY_DATA0 { name: name.as_mut_ptr(), description: desc.as_mut_ptr() },
        ..Default::default()
    };
    // SAFETY: valid engine handle and initialized struct.
    let code = unsafe { (engine.api.provider_add)(engine.handle, &provider, std::ptr::null()) };
    if code != ERROR_SUCCESS && code != FWP_E_ALREADY_EXISTS as u32 && code != ERROR_ALREADY_EXISTS {
        return Err(fmt_err("FwpmProviderAdd0", code));
    }

    let mut provider_key = PROVIDER_KEY;
    let sublayer = FWPM_SUBLAYER0 {
        subLayerKey: SUBLAYER_KEY,
        displayData: FWPM_DISPLAY_DATA0 { name: name.as_mut_ptr(), description: desc.as_mut_ptr() },
        providerKey: &mut provider_key,
        weight: SUBLAYER_WEIGHT,
        ..Default::default()
    };
    // SAFETY: valid engine handle and initialized struct.
    let code = unsafe { (engine.api.sublayer_add)(engine.handle, &sublayer, std::ptr::null()) };
    if code != ERROR_SUCCESS && code != FWP_E_ALREADY_EXISTS as u32 && code != ERROR_ALREADY_EXISTS {
        return Err(fmt_err("FwpmSubLayerAdd0", code));
    }
    Ok(())
}

/// Converts `(ip, prefix_len)` into WFP's host-byte-order `FWP_V4_ADDR_AND_MASK`.
fn v4_addr_mask(ip: Ipv4Addr, len: u8) -> FWP_V4_ADDR_AND_MASK {
    let mask = if len >= 32 {
        u32::MAX
    } else if len == 0 {
        0
    } else {
        u32::MAX << (32 - len)
    };
    let addr = u32::from(ip) & mask;
    FWP_V4_ADDR_AND_MASK { addr, mask }
}

fn cond_loopback() -> FWPM_FILTER_CONDITION0 {
    let mut v = FWP_CONDITION_VALUE0 { r#type: FWP_UINT32, ..Default::default() };
    v.Anonymous.uint32 = FWP_CONDITION_FLAG_IS_LOOPBACK;
    FWPM_FILTER_CONDITION0 { fieldKey: FWPM_CONDITION_FLAGS, matchType: FWP_MATCH_FLAGS_ALL_SET, conditionValue: v }
}

fn cond_app_id(blob: *mut FWP_BYTE_BLOB) -> FWPM_FILTER_CONDITION0 {
    let mut v = FWP_CONDITION_VALUE0 { r#type: FWP_BYTE_BLOB_TYPE, ..Default::default() };
    v.Anonymous.byteBlob = blob;
    FWPM_FILTER_CONDITION0 { fieldKey: FWPM_CONDITION_ALE_APP_ID, matchType: FWP_MATCH_EQUAL, conditionValue: v }
}

fn cond_local_interface(luid: &mut u64) -> FWPM_FILTER_CONDITION0 {
    let mut v = FWP_CONDITION_VALUE0 { r#type: FWP_UINT64, ..Default::default() };
    v.Anonymous.uint64 = luid;
    FWPM_FILTER_CONDITION0 { fieldKey: FWPM_CONDITION_IP_LOCAL_INTERFACE, matchType: FWP_MATCH_EQUAL, conditionValue: v }
}

fn cond_protocol(proto: u8) -> FWPM_FILTER_CONDITION0 {
    let mut v = FWP_CONDITION_VALUE0 { r#type: FWP_UINT8, ..Default::default() };
    v.Anonymous.uint8 = proto;
    FWPM_FILTER_CONDITION0 { fieldKey: FWPM_CONDITION_IP_PROTOCOL, matchType: FWP_MATCH_EQUAL, conditionValue: v }
}

fn cond_port(field_key: GUID, port: u16) -> FWPM_FILTER_CONDITION0 {
    let mut v = FWP_CONDITION_VALUE0 { r#type: FWP_UINT16, ..Default::default() };
    v.Anonymous.uint16 = port;
    FWPM_FILTER_CONDITION0 { fieldKey: field_key, matchType: FWP_MATCH_EQUAL, conditionValue: v }
}

fn cond_remote_v4(mask: &mut FWP_V4_ADDR_AND_MASK) -> FWPM_FILTER_CONDITION0 {
    let mut v = FWP_CONDITION_VALUE0 { r#type: FWP_V4_ADDR_MASK, ..Default::default() };
    v.Anonymous.v4AddrMask = mask;
    FWPM_FILTER_CONDITION0 { fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS, matchType: FWP_MATCH_EQUAL, conditionValue: v }
}

fn cond_remote_v6(mask: &mut FWP_V6_ADDR_AND_MASK) -> FWPM_FILTER_CONDITION0 {
    let mut v = FWP_CONDITION_VALUE0 { r#type: FWP_V6_ADDR_MASK, ..Default::default() };
    v.Anonymous.v6AddrMask = mask;
    FWPM_FILTER_CONDITION0 { fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS, matchType: FWP_MATCH_EQUAL, conditionValue: v }
}

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

fn guid_eq(a: GUID, b: GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

fn check(code: u32, op: &str) -> Result<(), String> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(fmt_err(op, code))
    }
}

fn fmt_err(op: &str, code: u32) -> String {
    format!("{op}: 0x{code:08x} ({})", io::Error::from_raw_os_error(code as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v4_mask_uses_host_byte_order_and_clears_host_bits() {
        let m = v4_addr_mask(Ipv4Addr::new(192, 168, 1, 77), 24);
        assert_eq!(m.addr, 0xC0A8_0100);
        assert_eq!(m.mask, 0xFFFF_FF00);
        let z = v4_addr_mask(Ipv4Addr::new(10, 0, 0, 1), 0);
        assert_eq!((z.addr, z.mask), (0, 0));
    }

    #[test]
    fn capture_lock_is_mutually_exclusive_even_on_same_thread() {
        let first = CaptureLock::acquire().unwrap().expect("first lock");
        assert!(CaptureLock::acquire().unwrap().is_none(), "second acquire on same thread must see contention");
        let other_got = std::thread::spawn(|| CaptureLock::acquire().unwrap().is_some()).join().unwrap();
        assert!(!other_got, "second thread must not acquire active lock");
        drop(first);
        let after = std::thread::spawn(|| CaptureLock::acquire().unwrap().is_some()).join().unwrap();
        assert!(after, "lock must be acquirable after release");
    }
}
