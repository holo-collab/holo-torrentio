//! Stopping while a player is mid-read must neither panic nor hang. Own test file, so the
//! process-wide panic hook sees nothing but this scenario.

mod common;

use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};

use common::*;

static PANICS: AtomicUsize = AtomicUsize::new(0);

#[test]
fn stop_with_a_stream_open_mid_read_does_not_panic() {
    std::panic::set_hook(Box::new(|info| {
        eprintln!("PANIC: {info}");
        PANICS.fetch_add(1, Ordering::SeqCst);
    }));
    let t = tmp();
    let seeder = seed(t.path(), "slow", &[("a.mkv", 40_000_000)], 121);
    seeder.engine.set_limits(0, 1_000);
    let (svc, line, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, 0);
    // two players parked on pieces that are not there
    let first = api.open(v["url"].as_str().unwrap(), Some("bytes=20000000-"));
    let second = api.open(v["url"].as_str().unwrap(), Some("bytes=30000000-"));
    std::thread::sleep(Duration::from_millis(500));
    let t0 = Instant::now();
    svc.stop();
    assert!(t0.elapsed() < Duration::from_secs(15), "stop took {:?}", t0.elapsed());
    drop((first, second));
    std::thread::sleep(Duration::from_millis(500));
    assert!(std::net::TcpStream::connect(("127.0.0.1", line.port)).is_err(), "port still open");
    assert_eq!(PANICS.load(Ordering::SeqCst), 0, "something panicked while stopping");
    seeder.engine.halt();
}
