//! JNI glue for `dev.meshmux.core.MeshMux` (see docs/jni.md).
//!
//! A handle is a leaked `Box<Instance>`; `destroy` takes it back. Events are
//! delivered to the Java listener from one dedicated thread, so Go and TUN
//! threads never call into the JVM.

use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use meshmux_host::{go_factory, Config, Controller, ExitChoice, ProfileSpec};
use jni::objects::{GlobalRef, JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::{jint, jlong, jstring};
use jni::JNIEnv;

struct Instance {
    controller: Arc<Controller>,
    // Dropping the sender ends the event thread.
    _events: Mutex<Sender<String>>,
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

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_create(
    mut env: JNIEnv,
    _: JClass,
    config: JString,
    listener: JObject,
) -> jlong {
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
        Ok(controller) => Box::into_raw(Box::new(Instance { controller, _events: Mutex::new(tx) })) as jlong,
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
    // SAFETY: as above.
    if let Err(e) = unsafe { instance(handle) }.controller.runtime.attach_tun(fd) {
        throw(&mut env, "java/lang/IllegalStateException", &format!("attachTun: {e}"));
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_detachTun(_: JNIEnv, _: JClass, handle: jlong) {
    // SAFETY: as above.
    unsafe { instance(handle) }.controller.runtime.detach_tun();
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_setUpstreamDns(
    mut env: JNIEnv,
    _: JClass,
    handle: jlong,
    servers: JObjectArray,
) {
    let len = env.get_array_length(&servers).unwrap_or(0);
    let mut list = Vec::new();
    for i in 0..len {
        let Ok(obj) = env.get_object_array_element(&servers, i) else { continue };
        if let Some(s) = read_string(&mut env, &JString::from(obj)) {
            list.push(s);
        }
    }
    // SAFETY: as above.
    unsafe { instance(handle) }.controller.set_upstream_dns(&list);
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_logout(mut env: JNIEnv, _: JClass, handle: jlong, id: JString) {
    let Some(id) = read_string(&mut env, &id) else { return };
    // SAFETY: as above.
    if let Err(e) = unsafe { instance(handle) }.controller.logout(&id) {
        throw(&mut env, "java/lang/IllegalStateException", &e);
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_status(mut env: JNIEnv, _: JClass, handle: jlong) -> jstring {
    // SAFETY: as above.
    let status = unsafe { instance(handle) }.controller.status();
    to_jstring(&mut env, &status.to_string())
}

#[no_mangle]
pub extern "system" fn Java_dev_meshmux_core_MeshMux_destroy(_: JNIEnv, _: JClass, handle: jlong) {
    if handle == 0 {
        return;
    }
    // SAFETY: handle came from Box::into_raw in create and is destroyed once.
    let instance = unsafe { Box::from_raw(handle as *mut Instance) };
    instance.controller.shutdown();
}
