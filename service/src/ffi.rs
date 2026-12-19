//! The entry points the Android app loads from the `.so`. Nothing may panic across this
//! boundary: each call catches and answers with an error instead.
//!
//! `holo_torrentio_start(config, java_vm, context)`: [config] is `{"data":"<dir>"}`; answers the
//! start line `{"port":..,"secret":"..","version":".."}` or `{"error":".."}` as a text the caller
//! frees with `holo_torrentio_free`. On Android it hands the Java VM and the app context to the
//! certificate checker if both are given (best effort); null is fine everywhere.

use std::{
    ffi::{CStr, CString, c_char, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::Mutex,
};

use crate::Service;

static RUNNING: Mutex<Option<Service>> = Mutex::new(None);

fn text(s: String) -> *mut c_char {
    CString::new(s.replace('\0', " ")).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

fn error(message: &str) -> *mut c_char {
    text(serde_json::json!({ "error": message }).to_string())
}

/// Whether the app handed over both the Java VM and a context. Without them the add-on runs
/// the same: it trusts bundled root certificates and needs no Java class of the app.
pub fn java_hand_over_is_complete(java_vm: *mut c_void, context: *mut c_void) -> bool {
    !java_vm.is_null() && !context.is_null()
}

/// Best effort: gives the Java VM and the app context to the platform certificate checker, which
/// only the engine's own https calls (https trackers) could use. A failure is ignored.
#[cfg(target_os = "android")]
fn init_android(java_vm: *mut c_void, context: *mut c_void) {
    if !java_hand_over_is_complete(java_vm, context) {
        return;
    }
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // Safety: the app passes its own live VM and a context reference valid for this call.
        let vm = unsafe { jni::JavaVM::from_raw(java_vm as *mut jni::sys::JavaVM) };
        let _ = vm.attach_current_thread(|env| -> Result<(), jni::errors::Error> {
            let ctx = unsafe { jni::objects::JObject::from_raw(env, context as _) };
            let r = rustls_platform_verifier::android::init_with_env(env, ctx);
            if r.is_err() {
                // a missing Java class leaves an exception pending: never leave it for the app
                env.exception_clear();
            }
            r
        });
    }));
}

#[cfg(not(target_os = "android"))]
fn init_android(_java_vm: *mut c_void, _context: *mut c_void) {}

/// Starts the add-on (an add-on already running is stopped first).
///
/// # Safety
/// [config] is a NUL-ended text or null; [java_vm] and [context] are the app's own pointers (or null off Android).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn holo_torrentio_start(config: *const c_char, java_vm: *mut c_void, context: *mut c_void) -> *mut c_char {
    let r = catch_unwind(AssertUnwindSafe(|| -> Result<String, String> {
        if config.is_null() {
            return Err("No settings were given".to_string());
        }
        let config = unsafe { CStr::from_ptr(config) }.to_str().map_err(|_| "The settings are not text".to_string())?;
        let v: serde_json::Value = serde_json::from_str(config).map_err(|_| "The settings could not be read".to_string())?;
        let data = v.get("data").and_then(|d| d.as_str()).filter(|d| !d.is_empty()).ok_or("The settings name no data folder")?;
        init_android(java_vm, context);
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = running.take() {
            old.stop();
        }
        let (service, line) = Service::start(PathBuf::from(data)).map_err(|e| format!("The add-on could not start: {e:#}"))?;
        *running = Some(service);
        serde_json::to_string(&line).map_err(|e| e.to_string())
    }));
    match r {
        Ok(Ok(line)) => text(line),
        Ok(Err(m)) => error(&m),
        Err(_) => error("The add-on failed while starting"),
    }
}

/// Stops the add-on: saves, stops the torrents, closes the port. Safe when it is not running.
#[unsafe(no_mangle)]
pub extern "C" fn holo_torrentio_stop() {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let old = RUNNING.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(s) = old {
            s.stop();
        }
    }));
}

/// Frees a text returned by `holo_torrentio_start`.
///
/// # Safety
/// [s] came from `holo_torrentio_start` and is freed once, or is null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn holo_torrentio_free(s: *mut c_char) {
    if !s.is_null() {
        drop(unsafe { CString::from_raw(s) });
    }
}
