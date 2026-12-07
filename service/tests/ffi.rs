//! The C entry points an Android app loads (run here on the computer; the Java VM and context
//! arguments are only used on Android).

use std::{
    ffi::{CStr, CString},
    io::{Read, Write},
    net::TcpStream,
    time::Duration,
};

use holo_torrentio_service::ffi::{holo_torrentio_free, holo_torrentio_start, holo_torrentio_stop};

fn start(config: &str) -> serde_json::Value {
    let c = CString::new(config).unwrap();
    let out = unsafe { holo_torrentio_start(c.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut()) };
    let v = serde_json::from_str(unsafe { CStr::from_ptr(out) }.to_str().unwrap()).unwrap();
    unsafe { holo_torrentio_free(out) };
    v
}

#[test]
fn the_exported_start_answers_the_start_line_and_stop_frees_the_port() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    // an unreadable config answers an error, not a crash
    assert!(start("{").get("error").is_some());
    assert!(start("{}").get("error").is_some());

    let line = start(&format!(r#"{{"data":"{}"}}"#, dir.path().display()));
    let (port, secret) = (line["port"].as_u64().unwrap() as u16, line["secret"].as_str().unwrap().to_string());
    assert_eq!(secret.len(), 32);
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(s, "GET /{secret}/settings HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    holo_torrentio_stop();
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "port not freed");
    holo_torrentio_stop(); // a second stop is harmless
}

#[test]
fn the_java_hand_over_is_only_tried_when_complete() {
    use holo_torrentio_service::ffi::java_hand_over_is_complete as complete;
    let x = 8usize as *mut std::ffi::c_void;
    assert!(!complete(std::ptr::null_mut(), std::ptr::null_mut()));
    assert!(!complete(x, std::ptr::null_mut()));
    assert!(!complete(std::ptr::null_mut(), x));
    assert!(complete(x, x));
}
