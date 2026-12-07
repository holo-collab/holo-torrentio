//! After `stop` nothing the add-on started may be left: no service thread, no engine (its
//! runtime and threads go with it), no listening port. A reload of the library in the same
//! process could only work if this holds. Own test file, so no other test's threads are counted.

mod common;

use std::{sync::Arc, time::Duration};

use common::*;
use holo_torrentio_service::Options;

/// How many threads carry this name now (the add-on names its service threads `holo-torrentio`).
fn named(name: &str) -> usize {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .flatten()
        .filter(|e| std::fs::read_to_string(e.path().join("comm")).map(|c| c.trim() == name).unwrap_or(false))
        .count()
}

#[test]
fn stop_leaves_no_thread_engine_or_port_behind() {
    let t = tmp();
    let seeder = seed(t.path(), "clean", &[("a.mkv", 6_000_000)], 21);
    for round in 0..2 {
        assert_eq!(named("holo-torrentio"), 0, "round {round}: threads left from before");
        let (svc, line, api) = start(&t.path().join(format!("data{round}")), Options { magnet_peers: vec![seeder.addr], ..options() });
        let hash = hash_of(&seeder);
        let (_, v) = api.resolve(&hash, 0);
        let url = v["url"].as_str().unwrap().to_string();
        let engine = svc.engine().unwrap();
        let port = engine.listen_port().unwrap();
        let weak = Arc::downgrade(&engine);
        drop(engine);
        // a stream left open when the stop comes
        let _held = api.open(&url, Some("bytes=0-"));
        std::thread::sleep(Duration::from_millis(500));
        assert!(named("holo-torrentio") > 0);
        svc.stop();
        wait_until(15, "the engine to be gone (its threads end with it)", || weak.upgrade().is_none());
        wait_until(10, "the service threads to end", || named("holo-torrentio") == 0);
        assert!(std::net::TcpStream::connect(("127.0.0.1", line.port)).is_err(), "interface port still open");
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "engine port still open");
    }
}
