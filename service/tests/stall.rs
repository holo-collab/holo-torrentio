//! A video that stops getting bytes while it plays: `stats` must say so, and a read of a part
//! that never arrives keeps waiting (a player may sit paused) instead of failing.

mod common;

use std::time::{Duration, Instant};

use common::*;

#[test]
fn stats_say_how_long_since_the_last_byte_while_the_download_is_stuck() {
    let t = tmp();
    let seeder = seed(t.path(), "one", &[("a.mkv", MB30)], 7);
    // slow enough that the sharer can be taken away part-way
    seeder.engine.set_limits(0, 1_000_000);
    let (svc, _, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();

    // while bytes are arriving the field is small
    wait_until(30, "some bytes", || api.stats(&hash)["have_bytes"].as_u64().unwrap() >= 3_000_000);
    let s = api.stats(&hash);
    assert!(s["since_last_byte_ms"].is_u64(), "since_last_byte_ms missing in {s}");
    assert!(s["since_last_byte_ms"].as_u64().unwrap() < 1_500, "{s}");

    // the only sharer goes away; a player asks for a part far ahead
    seeder.engine.halt();
    let got = api.rt.block_on(async {
        let client = api.client.clone();
        let url = url.clone();
        tokio::spawn(async move {
            let r = client.get(&url).header("Range", "bytes=20000000-20065535").send().await.unwrap();
            let status = r.status().as_u16();
            let n = r.bytes().await.map(|b| b.len()).unwrap_or(0);
            (status, n)
        })
    });

    // the truth while it waits: nothing flows, nobody shares, and the clock since the last byte runs
    let start = Instant::now();
    let mut first_have = None;
    loop {
        let s = api.stats(&hash);
        let have = s["have_bytes"].as_u64().unwrap();
        let first = *first_have.get_or_insert(have);
        if have == first && s["down_bps"].as_u64().unwrap() == 0 && s["since_last_byte_ms"].as_u64().unwrap() >= 2_500 {
            assert_eq!(s["sharers"], 0, "{s}");
            assert!(s["since_last_byte_ms"].as_u64().unwrap() < 30_000, "{s}");
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(40), "stats never told the stall: {s}");
        std::thread::sleep(Duration::from_millis(300));
    }
    // and the read is still waiting, with no limit of the add-on's own
    std::thread::sleep(Duration::from_secs(1));
    assert!(!got.is_finished(), "the read of a missing part gave up by itself");
    got.abort();
    svc.stop();
}
