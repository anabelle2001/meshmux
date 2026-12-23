//! JNI glue for `dev.meshmux.core.MeshMux` (see docs/jni.md).
//!
//! A handle is a leaked `Box<Instance>`; `destroy` takes it back. Events are
//! delivered to the Java listener from one dedicated thread, so Go and TUN
//! threads never call into the JVM.

use std::net::{IpAddr, SocketAddr};
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use jni::objects::{GlobalRef, JByteArray, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{jint, jlong, jstring};
use jni::JNIEnv;
use meshmux_host::{go_factory, Config, Controller, ExitChoice, ExitPolicy, ProfileSpec};

struct Instance {
    controller: Arc<Controller>,
    // Dropping every sender ends the event thread.
    events: Mutex<Sender<String>>,
}

fn throw(env: &mut JNIEnv, class: &str, msg: &str) {
    let _ = env.throw_new(class, msg);
}

fn read_string(env: &mut JNIEnv, s: &JString) -> Option<String> {
    env.get_string(s).ok().map(Into::into)
}

/// # Safety
/// `handle` must come from `create` and not have been destroyed.
unsafe fn instance<'a>(handle: jlong) -> &'a Instance {
    &*(handle as *const Instance)
}

fn spawn_event_thread(vm: jni::JavaVM, listener: GlobalRef) -> Sender<String> {
    let (tx, rx) = channel::<String>();
    thread::Builder::new()
        .name("meshmux-events".into())
        .spawn(move || {
            let Ok(mut env) = vm.attach_current_thread() else { return };
            for event in rx {
                let Ok(s) = env.new_string(&event) else { continue };
                let _ = env.call_method(listener.as_obj(), "onEvent", "(Ljava/lang/String;)V", &[JValue::Object(&s)]);
                if env.exception_check().unwrap_or(false) {
                    let _ = env.exception_describe();
                    let _ = env.exception_clear();
                }
                let _ = env.delete_local_ref(s);
            }
        })
        .expect("spawning event thread");
    tx
}

/// Sends this process's stderr, where the Go clients log, to Android's log.
#[cfg(target_os = "android")]
fn log_stderr() {
    use std::ffi::{c_char, c_int, CString};
    use std::io::{BufRead, BufReader};
    #[link(name = "log")]
    extern "C" {
        fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let mut fds = [0; 2];
        // SAFETY: fds has room for two descriptors; both calls are checked.
        if unsafe { libc::pipe(fds.as_mut_ptr()) < 0 || libc::dup2(fds[1], 2) < 0 } {
            return;
        }
        // SAFETY: the pipe's read end is ours alone.
        let reader = BufReader::new(unsafe { std::fs::File::from_raw_fd(fds[0]) });
        let _ = thread::Builder::new().name("meshmux-log".into()).spawn(move || {
            for line in reader.split(b'\n').map_while(Result::ok) {
                if let Ok(line) = CString::new(line) {
                    // SAFETY: both are valid C strings. 4 is ANDROID_LOG_INFO.
                    unsafe { __android_log_write(4, c"meshmux-go".as_ptr(), line.as_ptr()) };
                }
            }
        });
    });
}

#[cfg(not(target_os = "android"))]
fn log_stderr() {}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_create(mut env: JNIEnv, _: JClass, config: JString, listener: JObject) -> jlong {
    log_stderr();
    let Some(config) = read_string(&mut env, &config) else { return 0 };
    let config: Config = match serde_json::from_str(&config) {
        Ok(c) => c,
        Err(e) => {
            throw(&mut env, "java/lang/IllegalArgumentException", &format!("config: {e}"));
            return 0;
        }
    };
    let (Ok(vm), Ok(listener)) = (env.get_java_vm(), env.new_global_ref(listener)) else { return 0 };
    let tx = spawn_event_thread(vm, listener);
    let notify_tx = Mutex::new(tx.clone());
    let notify = Box::new(move |event: serde_json::Value| {
        let _ = notify_tx.lock().unwrap().send(event.to_string());
    });
    match Controller::new(config, go_factory(), notify) {
        Ok(controller) => Box::into_raw(Box::new(Instance { controller, events: Mutex::new(tx) })) as jlong,
        Err(e) => {
            throw(&mut env, "java/lang/IllegalArgumentException", &e);
            0
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_setProfiles(mut env: JNIEnv, _: JClass, handle: jlong, json: JString) {
    let Some(json) = read_string(&mut env, &json) else { return };
    let specs: Vec<ProfileSpec> = match serde_json::from_str(&json) {
        Ok(s) => s,
        Err(e) => return throw(&mut env, "java/lang/IllegalArgumentException", &format!("profiles: {e}")),
    };
    // SAFETY: the Java side only passes live handles.
    if let Err(e) = unsafe { instance(handle) }.controller.set_profiles(specs) {
        throw(&mut env, "java/lang/IllegalArgumentException", &e);
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_setExitNode(mut env: JNIEnv, _: JClass, handle: jlong, json: JString) {
    let choice: Option<ExitChoice> = if json.is_null() {
        None
    } else {
        let Some(json) = read_string(&mut env, &json) else { return };
        match serde_json::from_str(&json) {
            Ok(c) => Some(c),
            Err(e) => return throw(&mut env, "java/lang/IllegalArgumentException", &format!("exit node: {e}")),
        }
    };
    // SAFETY: as above.
    if let Err(e) = unsafe { instance(handle) }.controller.set_exit_node(choice) {
        throw(&mut env, "java/lang/IllegalStateException", &e);
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_setExitPolicy(mut env: JNIEnv, _: JClass, handle: jlong, json: JString) {
    let policy: ExitPolicy = if json.is_null() {
        ExitPolicy::default()
    } else {
        let Some(json) = read_string(&mut env, &json) else { return };
        match serde_json::from_str(&json) {
            Ok(p) => p,
            Err(e) => return throw(&mut env, "java/lang/IllegalArgumentException", &format!("exit policy: {e}")),
        }
    };
    // SAFETY: as above.
    if let Err(e) = unsafe { instance(handle) }.controller.set_exit_policy(policy) {
        throw(&mut env, "java/lang/IllegalStateException", &e);
    }
}

fn to_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_vpnConfig(mut env: JNIEnv, _: JClass, handle: jlong) -> jstring {
    // SAFETY: as above.
    let cfg = unsafe { instance(handle) }.controller.vpn_config();
    to_jstring(&mut env, &serde_json::to_string(&cfg).unwrap_or_default())
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_attachTun(mut env: JNIEnv, _: JClass, handle: jlong, fd: jint) {
    if fd < 0 {
        return throw(&mut env, "java/lang/IllegalArgumentException", "attachTun: bad descriptor");
    }
    // SAFETY: Java detached the descriptor, so it is ours alone.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: as above.
    if let Err(e) = unsafe { instance(handle) }.controller.attach_tun(fd) {
        throw(&mut env, "java/lang/IllegalStateException", &format!("attachTun: {e}"));
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_detachTun(_: JNIEnv, _: JClass, handle: jlong) {
    // SAFETY: as above.
    unsafe { instance(handle) }.controller.detach_tun();
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_setUpstreamDns(mut env: JNIEnv, _: JClass, handle: jlong, servers: JObjectArray) {
    let len = env.get_array_length(&servers).unwrap_or(0);
    let mut list = Vec::new();
    for i in 0..len {
        let Ok(obj) = env.get_object_array_element(&servers, i) else { continue };
        if let Some(s) = read_string(&mut env, &JString::from(obj)) {
            list.extend(s.parse::<SocketAddr>().ok().or_else(|| s.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, 53))));
        }
    }
    // SAFETY: as above.
    unsafe { instance(handle) }.controller.set_upstream_dns(list);
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_measureLatency(mut env: JNIEnv, _: JClass, handle: jlong, id: JString) {
    let Some(id) = read_string(&mut env, &id) else { return };
    // SAFETY: as above.
    unsafe { instance(handle) }.controller.measure_latency(&id);
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_login(mut env: JNIEnv, _: JClass, handle: jlong, id: JString) {
    let Some(id) = read_string(&mut env, &id) else { return };
    // SAFETY: as above.
    if let Err(e) = unsafe { instance(handle) }.controller.login(&id) {
        throw(&mut env, "java/lang/IllegalStateException", &e);
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_forget(mut env: JNIEnv, _: JClass, handle: jlong, id: JString) {
    let Some(id) = read_string(&mut env, &id) else { return };
    // SAFETY: as above.
    unsafe { instance(handle) }.controller.forget(&id);
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_signOut(mut env: JNIEnv, _: JClass, handle: jlong, id: JString) {
    let Some(id) = read_string(&mut env, &id) else { return };
    // SAFETY: as above.
    unsafe { instance(handle) }.controller.sign_out(&id);
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_status(mut env: JNIEnv, _: JClass, handle: jlong) -> jstring {
    // SAFETY: as above.
    let status = unsafe { instance(handle) }.controller.status();
    to_jstring(&mut env, &serde_json::to_string(&status).unwrap_or_default())
}

/// From now on forwarded DNS queries arrive as `{"type":"dns_query","id":N,"query":"<hex>"}`.
#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_answerDnsInHost(_: JNIEnv, _: JClass, handle: jlong) {
    // SAFETY: as above.
    let instance = unsafe { instance(handle) };
    let tx = Mutex::new(instance.events.lock().unwrap().clone());
    instance.controller.set_dns_forwarder(Some(Arc::new(move |id, query: &[u8]| {
        let hex: String = query.iter().map(|b| format!("{b:02x}")).collect();
        let _ = tx.lock().unwrap().send(format!(r#"{{"type":"dns_query","id":{id},"query":"{hex}"}}"#));
    })));
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_dnsAnswer(env: JNIEnv, _: JClass, handle: jlong, id: jlong, reply: JByteArray) {
    let reply = if reply.is_null() { None } else { env.convert_byte_array(&reply).ok() };
    // SAFETY: as above.
    unsafe { instance(handle) }.controller.dns_answer(id as u64, reply.as_deref());
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_diagnostics(mut env: JNIEnv, _: JClass, handle: jlong) -> jstring {
    // SAFETY: as above.
    let d = unsafe { instance(handle) }.controller.diagnostics();
    to_jstring(&mut env, &d.to_string())
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_destroy(_: JNIEnv, _: JClass, handle: jlong) {
    if handle == 0 {
        return;
    }
    // SAFETY: handle came from Box::into_raw in create and is destroyed once.
    let instance = unsafe { Box::from_raw(handle as *mut Instance) };
    instance.controller.set_dns_forwarder(None); // it holds the event thread's sender
    instance.controller.shutdown();
}
