//! The trace is off unless a file named `trace` sits in the add-on's data folder; then it writes
//! `trace.log` there. One test file, one process: the switch is global.

mod common;

use std::time::Duration;

use common::*;
use holo_torrentio_service::Options;

fn log_of(data: &std::path::Path) -> String {
    std::fs::read_to_string(data.join("trace.log")).unwrap_or_default()
}

#[test]
fn tracing_is_off_without_the_trace_file_and_on_with_it() {
    let t = tmp();
    let seeder = seed(t.path(), "tr", &[("a.mkv", 6_000_000)], 31);
    let hash = hash_of(&seeder);

    // no file: a whole play leaves no log
    let off = t.path().join("off");
    let (svc, _, api) = start(&off, Options { magnet_peers: vec![seeder.addr], ..options() });
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    assert_eq!(api.open(&url, Some("bytes=0-99")).status(), 206);
    api.post("/close", "{}");
    api.post("/network", r#"{"metered":false}"#);
    svc.stop();
    assert!(!off.join("trace.log").exists(), "a log was written without the switch");

    // the file: the same play is written down
    let on = t.path().join("on");
    std::fs::create_dir_all(&on).unwrap();
    std::fs::write(on.join("trace"), "").unwrap();
    let (svc, _, api) = start(&on, Options { magnet_peers: vec![seeder.addr], ..options() });
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    assert_eq!(api.open(&url, Some("bytes=0-99")).status(), 206);
    std::thread::sleep(Duration::from_millis(300));
    api.post("/network", r#"{"metered":false}"#);
    api.post("/close", "{}");
    std::thread::sleep(Duration::from_millis(300));
    svc.stop();
    let log = log_of(&on);
    for want in ["service answers", "resolve begins", "stream open", "bytes=0-99", "stream closed", "close call", "network metered=false", "engine stopped"] {
        assert!(log.contains(want), "missing {want:?} in:\n{log}");
    }
    assert!(log.contains(&hash), "the info-hash is the only name in the log");
    // nothing about sharers or titles: no addresses, no file names
    assert!(!log.contains("127.0.0.1") && !log.contains("a.mkv") && !log.contains("pack"), "{log}");
    // every line starts with the time
    assert!(log.lines().all(|l| l.starts_with("[+")), "{log}");
}
