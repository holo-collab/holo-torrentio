//! Playing through the service: resolve, stream, stats, close, idle, store. A seeder engine on
//! this computer stands in for the people sharing; nothing leaves the machine.

mod common;

use std::{
    net::SocketAddr,
    path::PathBuf,
    time::{Duration, Instant},
};

use common::*;
use holo_torrentio_engine::Engine;
use holo_torrentio_service::{Options, Service};

#[test]
fn resolve_answers_a_stream_address_with_the_secret() {
    let t = tmp();
    let seeder = two_files(t.path());
    let (svc, line, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);

    let (a, b) = (idx(&seeder, "a.mkv"), idx(&seeder, "b.mkv"));
    let (status, v) = api.resolve(&hash, a as i64);
    assert_eq!(status, 200, "{v}");
    let url = v["url"].as_str().unwrap().to_string();
    let prefix = format!("http://127.0.0.1:{}/{}/stream/{hash}/{a}/", line.port, line.secret);
    assert!(url.starts_with(&prefix), "{url}");
    assert!(url.ends_with("a.mkv"), "{url}");
    assert_eq!(v["token"], format!("tio|{hash}|{a}"));
    assert_eq!(v["bytes"], MB30 as u64);
    assert_eq!(v["headers"], serde_json::json!({}));

    // the address plays: a range from the middle comes back as the right bytes
    let resp = api.open(&url, Some("bytes=10000000-10065535"));
    assert_eq!(resp.status(), 206);
    assert_eq!(resp.headers()["content-range"], "bytes 10000000-10065535/30000000");
    assert_eq!(resp.headers()["content-type"], "video/x-matroska");
    assert_eq!(resp.headers()["accept-ranges"], "bytes");
    assert!(api.body(resp)[..] == data(&seeder, "a.mkv")[10_000_000..10_065_536]);
    // without a range: 200 and the whole length is promised
    let resp = api.open(&url, None);
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-length"], "30000000");
    drop(resp);

    // the other file was never chosen, so it is not served; neither is a wrong secret
    let (s, _) = api.get(&format!("/stream/{hash}/{b}/b.mkv"));
    assert_eq!(s, 404);
    let wrong = url.replace(&line.secret, &"0".repeat(32));
    let resp = api.open(&wrong, None);
    assert_eq!(resp.status(), 404);
    assert!(api.body(resp).is_empty());
    // a token that is not ours is refused in plain words
    for bad in ["", "tio|zz|0", "x|0123456789012345678901234567890123456789|0", "tio|0123456789012345678901234567890123456789|-2"] {
        let (s, v) = api.post("/resolve", &format!(r#"{{"token":"{bad}"}}"#));
        assert_eq!(s, 400, "{bad}: {v}");
        assert!(v["error"].as_str().is_some());
    }
    svc.stop();
}

#[test]
fn only_the_chosen_file_downloads() {
    let t = tmp();
    let seeder = two_files(t.path());
    let (svc, _, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (a, b) = (idx(&seeder, "a.mkv"), idx(&seeder, "b.mkv"));
    let (status, v) = api.resolve(&hash, b as i64);
    assert_eq!(status, 200, "{v}");
    assert!(v["url"].as_str().unwrap().ends_with("b.mkv"), "{v}");
    // nothing is downloaded before a file is chosen, and the other one stays out
    let body = api.body(api.open(v["url"].as_str().unwrap(), None));
    assert!(body == data(&seeder, "b.mkv"), "b.mkv bytes differ");
    wait_until(20, "b.mkv to be complete on disk", || {
        let (done, size) = file_done(&svc, &hash, b);
        done == size
    });
    std::thread::sleep(Duration::from_millis(500));
    let (a_done, a_size) = file_done(&svc, &hash, a);
    eprintln!("a.mkv downloaded {a_done} of {a_size}");
    assert!(a_done < a_size, "a.mkv was downloaded too");
    assert!(a_done < a_size / 10, "a.mkv was mostly downloaded: {a_done}");
    svc.stop();
}

#[test]
fn file_minus_one_plays_the_largest_video() {
    let t = tmp();
    // a smaller video, a bigger video, and a bigger file that is not a video
    let seeder = seed(t.path(), "season", &[("e1.mkv", 10_000_000), ("e2.mp4", 20_000_000), ("extras.zip", 25_000_000)], 3);
    let (svc, _, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (status, v) = api.resolve(&hash, -1);
    assert_eq!(status, 200, "{v}");
    let url = v["url"].as_str().unwrap().to_string();
    let e2 = idx(&seeder, "e2.mp4");
    assert!(url.contains(&format!("/stream/{hash}/{e2}/")) && url.ends_with("e2.mp4"), "{url}");
    assert_eq!(v["bytes"], 20_000_000u64);
    let resp = api.open(&url, Some("bytes=0-99999"));
    assert_eq!(resp.headers()["content-type"], "video/mp4");
    assert!(api.body(resp)[..] == data(&seeder, "e2.mp4")[..100_000]);
    // only that file is wanted
    std::thread::sleep(Duration::from_millis(500));
    assert!(file_done(&svc, &hash, idx(&seeder, "e1.mkv")).0 < 10_000_000);
    assert!(file_done(&svc, &hash, idx(&seeder, "extras.zip")).0 < 25_000_000 / 10);
    svc.stop();
}

#[test]
fn stats_report_sharers_and_bytes() {
    let t = tmp();
    let seeder = two_files(t.path());
    let (svc, _, api) = start(&t.path().join("data"), options());
    // a version nobody asked for
    let (_, v) = api.get(&format!("/stats?hash={}", "ab".repeat(20)));
    assert_eq!(v["state"], "error");
    assert_eq!(api.get("/stats?hash=nothex").0, 400);

    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, idx(&seeder, "a.mkv") as i64);
    let url = v["url"].as_str().unwrap().to_string();
    // reading a little keeps the first part flowing
    let resp = api.open(&url, Some("bytes=0-4999999"));
    let _ = api.body(resp);
    wait_until(20, "state ready", || api.stats(&hash)["state"] == "ready");
    let s = api.stats(&hash);
    assert_eq!(s["file_bytes"], MB30 as u64);
    assert!(s["have_bytes"].as_u64().unwrap() >= 2_000_000, "{s}");
    assert!(s["sharers"].as_u64().unwrap() >= 1, "{s}");
    assert_eq!(s["error"], "");
    assert!(s["waited_ms"].as_u64().unwrap() < 20_000);
    for key in ["down_bps", "up_bps", "waited_ms"] {
        assert!(s[key].is_u64(), "{key} missing in {s}");
    }
    let waited = s["waited_ms"].clone();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(api.stats(&hash)["waited_ms"], waited, "the wait stops counting once ready");
    svc.stop();
}

#[test]
fn close_pauses_every_torrent_and_sharing_stops() {
    let t = tmp();
    let seeder = seed(t.path(), "one", &[("a.mkv", MB30)], 5);
    let (svc, _, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, 0);
    assert!(api.body(api.open(v["url"].as_str().unwrap(), None)) == seeder.files[0].1);
    wait_until(20, "the whole file on disk", || {
        let (d, s) = file_done(&svc, &hash, 0);
        d == s
    });
    // someone else takes it from us, slowly
    let leech = Engine::start(engine_config(&t.path().join("leech"), &t.path().join("leech-state"), 1_500_000)).unwrap();
    let port = svc.engine().unwrap().listen_port().unwrap();
    let added = leech.add_bytes_with_peer(&seeder.torrent, SocketAddr::from(([127, 0, 0, 1], port))).unwrap();
    wait_until(20, "sharing to start", || api.stats(&hash)["up_bps"].as_u64().unwrap() > 0);
    let before = leech.stats().iter().find(|s| s.id == added.id).unwrap().done;
    assert!(before > 0);

    let (status, _) = api.post("/close", "");
    assert_eq!(status, 200);
    assert!(svc.torrents().iter().all(|s| s.state == "paused"), "{:?}", svc.torrents().iter().map(|s| &s.state).collect::<Vec<_>>());
    wait_until(5, "up_bps to reach 0", || api.stats(&hash)["up_bps"] == 0);
    // what the other side holds stops growing
    std::thread::sleep(Duration::from_millis(500));
    let a = leech.stats().iter().find(|s| s.id == added.id).unwrap().done;
    std::thread::sleep(Duration::from_millis(1500));
    let b = leech.stats().iter().find(|s| s.id == added.id).unwrap().done;
    assert_eq!(a, b, "the leech kept receiving after close");
    assert!(b < MB30 as u64, "the leech finished before the close took hold, test too slow to prove anything");
    svc.stop();
    leech.stop();
}

#[test]
fn no_reader_for_a_minute_pauses_too() {
    let t = tmp();
    let seeder = seed(t.path(), "idle", &[("a.mkv", MB30)], 7);
    // the minute is one second here
    let (svc, _, api) = start(&t.path().join("data"), Options { idle: Duration::from_secs(1), ..options() });
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    let all_paused = |svc: &Service| svc.torrents().iter().all(|s| s.state == "paused");

    // while a stream is open nothing is paused, however long it is quiet
    let held = api.open(&url, None);
    assert_eq!(held.status(), 200);
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!all_paused(&svc), "paused under an open stream");
    // closing the stream starts the countdown
    drop(held);
    wait_until(8, "everything to pause after the stream closed", || all_paused(&svc));

    // a player that comes back wakes it up and gets its bytes
    let resp = api.open(&url, Some("bytes=5000000-5009999"));
    assert_eq!(resp.status(), 206);
    assert!(api.body(resp)[..] == seeder.files[0].1[5_000_000..5_010_000]);
    assert!(!all_paused(&svc));
    svc.stop();
}

#[test]
fn resolve_evicts_old_files_over_the_limit_but_not_the_playing_one() {
    let t = tmp();
    let a = seed(t.path(), "packa", &[("a.mkv", MB30)], 11);
    let b = seed(t.path(), "packb", &[("b.mkv", MB30)], 13);
    let data = t.path().join("data");
    let (svc, _, api) = start(&data, options());
    let (s, v) = api.post("/settings", r#"{"store_limit_bytes":40000000}"#);
    assert_eq!(s, 200, "{v}");

    // A is watched first and nothing holds it open
    let ha = svc.add_local(&a.torrent, a.addr);
    let (_, va) = api.resolve(&ha, 0);
    assert!(api.body(api.open(va["url"].as_str().unwrap(), None)) == a.files[0].1);
    wait_until(20, "A complete on disk", || {
        let (d, s) = file_done(&svc, &ha, 0);
        d == s
    });
    let a_file: PathBuf = data.join("store").join(&ha).join("a.mkv");
    assert!(a_file.exists());
    std::thread::sleep(Duration::from_millis(20));
    let hb = svc.add_local(&b.torrent, b.addr);
    let (s, vb) = api.resolve(&hb, 0);
    assert_eq!(s, 200, "{vb}");
    // 60 MB kept against a 40 MB limit: the oldest goes, the new one stays
    assert!(svc.torrents().iter().all(|s| s.info_hash != ha), "A is still in the engine");
    assert!(svc.torrents().iter().any(|s| s.info_hash == hb));
    assert!(!a_file.exists(), "A's file is still on disk");
    let index = std::fs::read_to_string(data.join("store.json")).unwrap();
    assert!(index.contains(&hb) && !index.contains(&ha), "{index}");

    // Now B is open in a player; A comes back and is resolved: B must survive although the store is over
    let held = api.open(vb["url"].as_str().unwrap(), None);
    assert_eq!(held.status(), 200);
    let ha2 = svc.add_local(&a.torrent, a.addr);
    assert_eq!(ha2, ha);
    let (s, v) = api.resolve(&ha, 0);
    assert_eq!(s, 200, "{v}");
    assert!(svc.torrents().iter().any(|s| s.info_hash == hb), "the playing file was evicted");
    assert!(svc.torrents().iter().any(|s| s.info_hash == ha), "the one just asked for was evicted");
    drop(held);
    svc.stop();
}

#[test]
fn a_second_resolve_of_a_kept_file_reuses_what_is_on_disk() {
    let t = tmp();
    let seeder = seed(t.path(), "keep", &[("a.mkv", MB30)], 17);
    let data = t.path().join("data");
    let (svc, _, api) = start(&data, options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, 0);
    assert!(api.body(api.open(v["url"].as_str().unwrap(), None)) == seeder.files[0].1);
    wait_until(20, "the file complete", || {
        let (d, s) = file_done(&svc, &hash, 0);
        d == s
    });
    let uploaded = || seeder.engine.stats()[0].uploaded;
    std::thread::sleep(Duration::from_millis(300));
    let first = uploaded();
    assert!(first >= MB30 as u64, "the seeder gave {first}");

    // asked again in the same run, then after a restart with no seeder address handed in
    let (s, _) = api.resolve(&hash, 0);
    assert_eq!(s, 200);
    svc.stop();
    let (svc, _, api) = start(&data, options());
    let (s, v) = api.resolve(&hash, 0);
    assert_eq!(s, 200, "{v}");
    let stats = api.stats(&hash);
    assert_eq!(stats["have_bytes"], MB30 as u64, "{stats}");
    assert_eq!(stats["state"], "ready");
    let resp = api.open(v["url"].as_str().unwrap(), Some("bytes=29000000-29999999"));
    assert!(api.body(resp)[..] == seeder.files[0].1[29_000_000..]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(uploaded(), first, "bytes were fetched again");
    svc.stop();
}

#[test]
fn the_upload_limit_reaches_the_engine() {
    let t = tmp();
    let seeder = seed(t.path(), "lim", &[("a.mkv", 5_000_000)], 19);
    let (svc, _, api) = start(&t.path().join("data"), options());
    // set before the engine exists: it starts with it
    let (s, _) = api.post("/settings", r#"{"up_limit_bps":123456}"#);
    assert_eq!(s, 200);
    assert!(svc.engine().is_none(), "the engine must not start before the first play");
    svc.add_local(&seeder.torrent, seeder.addr);
    assert_eq!(svc.engine().unwrap().limits(), (0, 123_456));
    // changed while it runs
    let (s, _) = api.post("/settings", r#"{"up_limit_bps":7777}"#);
    assert_eq!(s, 200);
    assert_eq!(svc.engine().unwrap().limits(), (0, 7_777));
    api.post("/settings", r#"{"up_limit_bps":0}"#);
    assert_eq!(svc.engine().unwrap().limits(), (0, 0));
    svc.stop();
}

#[test]
fn a_resolve_with_nobody_sharing_says_so() {
    let t = tmp();
    // the one peer it tries is a port nobody listens on
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let (svc, _, api) =
        start(&t.path().join("data"), Options { resolve_wait: Duration::from_secs(2), magnet_peers: vec![dead], ..options() });
    let hash = "cd".repeat(20);
    let started = Instant::now();
    let h = hash.clone();
    let seen = std::thread::scope(|sc| {
        let apiref = &api;
        let worker = sc.spawn(move || apiref.resolve(&h, 0));
        // while it waits, the stats say it is still finding people
        let mut seen = Vec::new();
        while !worker.is_finished() {
            seen.push(api.stats(&hash)["state"].as_str().unwrap().to_string());
            std::thread::sleep(Duration::from_millis(100));
        }
        let (status, v) = worker.join().unwrap();
        assert_eq!(status, 504, "{v}");
        assert_eq!(v["error"], "Nobody is sharing this version right now. Pick another one.");
        seen
    });
    let took = started.elapsed();
    assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(10), "{took:?}");
    assert!(seen.iter().any(|s| s == "finding"), "{seen:?}");
    let after = api.stats(&hash);
    assert_eq!(after["state"], "error");
    assert_eq!(after["error"], "Nobody is sharing this version right now. Pick another one.");
    svc.stop();
}

#[test]
fn a_magnet_resolves_through_a_known_peer_and_plays() {
    let t = tmp();
    let seeder = two_files(t.path());
    // the add-on is never told about the torrent: it has only the hash, as from the app
    let hash = {
        let h = seeder.engine.stats()[0].info_hash.clone();
        assert_eq!(h.len(), 40);
        h
    };
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: vec![seeder.addr], ..options() });
    assert!(svc.torrents().is_empty());
    let (s, v) = api.resolve(&hash, -1);
    assert_eq!(s, 200, "{v}");
    assert!(v["url"].as_str().unwrap().ends_with(".mkv"));
    let resp = api.open(v["url"].as_str().unwrap(), Some("bytes=15000000-15099999"));
    assert_eq!(resp.status(), 206);
    let idx = if v["url"].as_str().unwrap().ends_with("a.mkv") { 0 } else { 1 };
    assert!(api.body(resp)[..] == seeder.files[idx].1[15_000_000..15_100_000]);
    svc.stop();
}

#[test]
fn a_disk_without_room_answers_a_plain_error_before_any_download() {
    let t = tmp();
    let seeder = two_files(t.path());
    // 100 MB free is not 30 MB plus 200 MB spare
    let (svc, _, api) = start(&t.path().join("data"), Options { free_space: Some(100_000_000), ..options() });
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (s, v) = api.resolve(&hash, 0);
    assert_eq!(s, 507, "{v}");
    assert_eq!(v["error"], "Not enough free space: this version needs 30 MB");
    std::thread::sleep(Duration::from_millis(500));
    let all: u64 = svc.torrents().iter().flat_map(|s| s.files.iter()).map(|f| f.done).sum();
    assert_eq!(all, 0, "bytes were downloaded");
    let index = std::fs::read_to_string(t.path().join("data/store.json")).unwrap_or_default();
    assert!(!index.contains(&hash), "a refused version must not be kept");
    svc.stop();
}

#[test]
fn ten_dropped_requests_through_the_service_leave_the_eleventh_working() {
    let t = tmp();
    let seeder = seed(t.path(), "drop", &[("a.mkv", 40_000_000)], 23);
    let (svc, _, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    for _ in 0..10 {
        let resp = api.open(&url, None);
        assert_eq!(resp.status(), 200);
        let mut resp = resp;
        let first = api.rt.block_on(resp.chunk()).unwrap();
        assert!(first.is_some());
        drop(resp);
    }
    let t0 = Instant::now();
    let resp = api.open(&url, Some("bytes=30000000-30000999"));
    assert_eq!(resp.status(), 206);
    assert!(api.body(resp)[..] == seeder.files[0].1[30_000_000..30_001_000]);
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    svc.stop();
}

#[test]
fn stop_with_a_download_running_frees_both_ports() {
    let t = tmp();
    let seeder = seed(t.path(), "stopme", &[("a.mkv", MB30)], 29);
    let (svc, line, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, 0);
    let held = api.open(v["url"].as_str().unwrap(), None); // a player still attached
    let engine_port = svc.engine().unwrap().listen_port().unwrap();
    assert!(std::net::TcpStream::connect(("127.0.0.1", engine_port)).is_ok());
    let t0 = Instant::now();
    svc.stop();
    assert!(t0.elapsed() < Duration::from_secs(15), "{:?}", t0.elapsed());
    drop(held);
    assert!(std::net::TcpStream::connect(("127.0.0.1", line.port)).is_err(), "interface port still open");
    assert!(std::net::TcpStream::connect(("127.0.0.1", engine_port)).is_err(), "torrent port still open");
    // what was saved lets the next start keep the video
    assert!(std::fs::read_to_string(t.path().join("data/store.json")).unwrap().contains(&hash));
}

#[test]
fn a_kept_video_keeps_its_size_in_the_list_after_a_restart() {
    let t = tmp();
    let a = seed(t.path(), "packa", &[("a.mkv", MB30)], 21);
    let b = seed(t.path(), "packb", &[("b.mkv", MB30)], 23);
    let data = t.path().join("data");
    let kept = |hash: &str| -> u64 {
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(data.join("store.json")).unwrap()).unwrap();
        v["kept"].as_array().unwrap().iter().find(|k| k["hash"] == hash).map(|k| k["bytes"].as_u64().unwrap()).unwrap_or(u64::MAX)
    };
    let (svc, _, api) = start(&data, options());
    let ha = svc.add_local(&a.torrent, a.addr);
    let (_, va) = api.resolve(&ha, 0);
    assert!(api.body(api.open(va["url"].as_str().unwrap(), None)) == a.files[0].1);
    wait_until(20, "A complete on disk", || {
        let (d, s) = file_done(&svc, &ha, 0);
        d == s
    });
    svc.stop();
    assert_eq!(kept(&ha), MB30 as u64);

    // after a restart A is back in the engine paused and says it has nothing; another resolve must not wipe A's size
    let (svc, _, api) = start(&data, options());
    let hb = svc.add_local(&b.torrent, b.addr);
    let (s, v) = api.resolve(&hb, 0);
    assert_eq!(s, 200, "{v}");
    svc.stop();
    assert_eq!(kept(&ha), MB30 as u64, "A's size was lost");
}

#[test]
fn stats_say_what_the_wait_is_for() {
    let t = tmp();
    // nobody answers: the whole wait is "getting the file list"
    let dead = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap()
    };
    let (svc, _, api) = start(&t.path().join("data-a"), Options { resolve_wait: Duration::from_secs(2), magnet_peers: vec![dead], ..options() });
    let hash = "cd".repeat(20);
    let h = hash.clone();
    let seen = std::thread::scope(|sc| {
        let apiref = &api;
        let worker = sc.spawn(move || apiref.resolve(&h, 0));
        let mut seen = Vec::new();
        while !worker.is_finished() {
            seen.push(api.stats(&hash)["stage"].as_str().unwrap_or("MISSING").to_string());
            std::thread::sleep(Duration::from_millis(100));
        }
        worker.join().unwrap();
        seen
    });
    assert!(seen.iter().any(|s| s == "getting file list"), "{seen:?}");
    assert_eq!(api.stats(&hash)["stage"], "", "a failed resolve has no stage");
    svc.stop();

    // a seeder: once the first bytes are in, the stage is "receiving"
    let seeder = two_files(t.path());
    let (svc, _, api) = start(&t.path().join("data-b"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, idx(&seeder, "a.mkv") as i64);
    let url = v["url"].as_str().unwrap().to_string();
    let resp = api.open(&url, Some("bytes=0-4999999"));
    let _ = api.body(resp);
    wait_until(20, "stage receiving", || api.stats(&hash)["stage"] == "receiving");
    svc.stop();
}

#[test]
fn the_engine_starts_when_a_version_is_picked_never_at_start_or_by_a_warm_up() {
    let t = tmp();
    let (svc, _, api) = start(&t.path().join("data-a"), options());
    assert!(svc.engine().is_none());
    // the app calls these at start or on a title page: they answer, and touch no network
    let (s, v) = api.post("/warmup", "{}");
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["warm"], serde_json::json!(false), "a warm-up does nothing: {v}");
    let (s, v) = api.post("/network", r#"{"metered":false}"#);
    assert_eq!((s, &v["blocked"]), (200, &serde_json::json!(false)), "{v}");
    std::thread::sleep(Duration::from_millis(700));
    assert!(svc.engine().is_none(), "the engine (peer finding, listening port) must wait for a pick");
    svc.stop();

    // a version picked: now it starts
    let seeder = two_files(t.path());
    let (svc, _, api) = start(&t.path().join("data-b"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    assert!(svc.engine().is_some());
    assert_eq!(api.resolve(&hash, idx(&seeder, "a.mkv") as i64).0, 200);
    svc.stop();
}

#[test]
fn on_mobile_data_with_the_setting_off_the_engine_never_starts_even_when_picked() {
    let t = tmp();
    let (svc, _, api) = start(&t.path().join("data"), options());
    api.post("/network", r#"{"metered":true}"#);
    let (s, _) = api.resolve(&"ab".repeat(20), 0);
    assert_eq!(s, 409);
    assert_eq!(api.post("/warmup", "{}").1["blocked"], serde_json::json!(true));
    std::thread::sleep(Duration::from_millis(300));
    assert!(svc.engine().is_none(), "no torrent part may start on mobile data");
    svc.stop();
}

#[test]
fn becoming_metered_silences_the_engine_completely_and_unblocking_brings_it_back() {
    let t = tmp();
    let seeder = two_files(t.path());
    let (svc, _, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, idx(&seeder, "a.mkv") as i64);
    let url = v["url"].as_str().unwrap().to_string();
    let port = svc.engine().unwrap().listen_port().expect("the engine listens");
    assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
    // a player holds a stream open across the change
    let held = api.open(&url, Some("bytes=0-"));

    api.post("/network", r#"{"metered":true}"#);
    assert!(svc.engine().is_none(), "the whole engine (listener and peer finding too) is stopped, not only paused");
    wait_until(5, "the listening port to close", || std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    drop(held);

    api.post("/network", r#"{"metered":false}"#);
    wait_until(10, "the engine to come back for the torrent that was playing", || svc.torrents().iter().any(|s| s.state == "live"));
    assert_eq!(api.open(&url, Some("bytes=0-99")).status(), 206);
    svc.stop();
}

#[test]
fn a_player_that_comes_back_after_a_block_restarts_the_engine() {
    let t = tmp();
    let seeder = two_files(t.path());
    let (svc, _, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, idx(&seeder, "a.mkv") as i64);
    let url = v["url"].as_str().unwrap().to_string();
    // everything is paused (idle), then the connection becomes metered and back
    api.post("/close", "{}");
    api.post("/network", r#"{"metered":true}"#);
    assert!(svc.engine().is_none());
    api.post("/network", r#"{"metered":false}"#);
    assert!(svc.engine().is_none(), "nothing was playing, nothing needs the network yet");
    assert_eq!(api.open(&url, Some("bytes=0-99")).status(), 206, "the player asking is the need");
    assert!(svc.engine().is_some());
    svc.stop();
}

#[test]
fn an_address_that_never_answers_is_given_up_on_after_a_few_seconds() {
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    let t = tmp();
    let seeder = two_files(t.path());
    // One listener whose waiting line is full: a connection to it just hangs, so every address
    // 127.0.0.n:port behaves like a machine that never answers.
    let hole = TcpListener::bind("0.0.0.0:0").unwrap();
    let port = hole.local_addr().unwrap().port();
    let mut filler = Vec::new();
    for _ in 0..600 {
        if let Ok(s) = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_millis(30)) {
            filler.push(s);
        }
    }
    // Asking for a torrent's details tries 128 addresses at a time: the real sharer is the 129th
    // and starts only when one of the others gives up.
    let mut peers: Vec<SocketAddr> = (2..=129u8).map(|n| SocketAddr::from(([127, 0, 0, n], port))).collect();
    peers.push(seeder.addr);
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: peers, ..options() });
    let hash = seeder.engine.stats()[0].info_hash.clone();
    let started = Instant::now();
    let (s, v) = api.resolve(&hash, -1);
    let took = started.elapsed();
    assert_eq!(s, 200, "{v}");
    assert!(took < Duration::from_secs(8), "the real sharer waited for addresses that never answer: {took:?}");
    drop(filler);
    svc.stop();
}

/// Reads the next piece of a response body, giving up after [wait]: `None` = nothing came.
fn next_chunk(api: &Api, resp: &mut reqwest::Response, wait: Duration) -> Option<Vec<u8>> {
    api.rt.block_on(async { tokio::time::timeout(wait, resp.chunk()).await.ok().and_then(|r| r.ok()).flatten().map(|b| b.to_vec()) })
}

fn port_open(port: u16) -> bool {
    std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
}

#[test]
fn a_read_waits_through_a_block_and_carries_on_from_the_same_byte() {
    let t = tmp();
    let seeder = seed(t.path(), "wait", &[("a.mkv", 12_000_000)], 9);
    seeder.engine.set_limits(0, 1_500_000);
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: vec![seeder.addr], ..options() });
    let hash = hash_of(&seeder);
    let (s, v) = api.resolve(&hash, 0);
    assert_eq!(s, 200, "{v}");
    let url = v["url"].as_str().unwrap().to_string();
    let port = svc.engine().unwrap().listen_port().unwrap();
    let want = data(&seeder, "a.mkv");

    let mut resp = api.open(&url, None);
    let mut got: Vec<u8> = Vec::new();
    while got.len() < 1_000_000 {
        got.extend(next_chunk(&api, &mut resp, Duration::from_secs(20)).expect("bytes before the block"));
    }
    assert!(got[..] == want[..got.len()]);

    api.post("/network", r#"{"metered":true}"#);
    assert!(svc.engine().is_none(), "no engine while blocked");
    wait_until(5, "the engine's port to close", || !port_open(port));
    assert_eq!(api.stats(&hash)["state"], "blocked");
    // the read waits: whatever was already in flight may still arrive, then nothing, and no failure
    while let Some(c) = next_chunk(&api, &mut resp, Duration::from_millis(1200)) {
        got.extend(c);
    }
    let held_at = got.len();
    assert!(held_at < want.len(), "the whole file came through a block");
    assert!(svc.engine().is_none());

    api.post("/network", r#"{"metered":false}"#);
    seeder.engine.set_limits(0, 0);
    loop {
        match next_chunk(&api, &mut resp, Duration::from_secs(40)) {
            Some(c) => got.extend(c),
            None => break,
        }
    }
    assert_eq!(got.len(), want.len(), "the read did not carry on to the end");
    assert!(got[..] == want[..], "bytes differ after the block");
    // and a far seek after the block works too
    let far = api.open(&url, Some("bytes=9000000-9100000"));
    assert_eq!(far.status(), 206);
    assert!(api.body(far)[..] == want[9_000_000..9_100_001]);
    svc.stop();
}

#[test]
fn a_request_made_while_blocked_waits_and_is_served_after() {
    let t = tmp();
    let seeder = seed(t.path(), "waitnew", &[("a.mkv", 6_000_000)], 11);
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: vec![seeder.addr], ..options() });
    let hash = hash_of(&seeder);
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    api.post("/network", r#"{"metered":true}"#);
    assert!(svc.engine().is_none());
    let want = data(&seeder, "a.mkv");
    std::thread::scope(|sc| {
        let waiting = sc.spawn(|| {
            let r = api.open(&url, Some("bytes=3000000-3100000"));
            (r.status().as_u16(), api.body(r))
        });
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!waiting.is_finished(), "a request made while blocked must wait, not fail");
        api.post("/network", r#"{"metered":false}"#);
        let (status, body) = waiting.join().unwrap();
        assert_eq!(status, 206);
        assert!(body[..] == want[3_000_000..3_100_001]);
    });
    svc.stop();
}

#[test]
fn after_the_last_video_closes_the_engine_stops_within_the_grace_time() {
    let t = tmp();
    let seeder = seed(t.path(), "grace", &[("a.mkv", 6_000_000)], 13);
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: vec![seeder.addr], grace: Duration::from_secs(2), ..options() });
    let hash = hash_of(&seeder);
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    let first = svc.engine().unwrap();
    let port = first.listen_port().unwrap();
    drop(first);
    let resp = api.open(&url, Some("bytes=0-99999"));
    assert_eq!(api.body(resp).len(), 100_000);
    api.post("/close", "{}");
    // a pick inside the grace time finds the engine still running
    let (s, _) = api.resolve(&hash, 0);
    assert_eq!(s, 200);
    let again = svc.engine().expect("engine kept inside the grace time");
    assert_eq!(again.listen_port().unwrap(), port, "the same engine");
    drop(again);
    api.post("/close", "{}");
    wait_until(10, "the engine to stop after the grace time", || svc.engine().is_none());
    wait_until(5, "the listening port to close", || !port_open(port));
    // the next pick starts it again
    let (s, v) = api.resolve(&hash, 0);
    assert_eq!(s, 200, "{v}");
    assert!(svc.engine().is_some());
    svc.stop();
}

#[test]
fn a_video_being_watched_keeps_the_engine_past_the_grace_time() {
    let t = tmp();
    let seeder = seed(t.path(), "watched", &[("a.mkv", 12_000_000)], 15);
    seeder.engine.set_limits(0, 1_000_000);
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: vec![seeder.addr], grace: Duration::from_secs(1), ..options() });
    let hash = hash_of(&seeder);
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    let mut resp = api.open(&url, None);
    let _ = next_chunk(&api, &mut resp, Duration::from_secs(20));
    std::thread::sleep(Duration::from_secs(4));
    assert!(svc.engine().is_some(), "a stream is open: the engine stays");
    drop(resp);
    svc.stop();
}

#[test]
fn a_waiting_read_resumes_when_the_path_to_the_sharer_comes_back() {
    let t = tmp();
    let seeder = seed(t.path(), "path", &[("a.mkv", 12_000_000)], 17);
    seeder.engine.set_limits(0, 4_000_000);
    let relay = Relay::new(seeder.addr);
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: vec![relay.addr], ..options() });
    let hash = hash_of(&seeder);
    let (s, v) = api.resolve(&hash, 0);
    assert_eq!(s, 200, "{v}");
    let url = v["url"].as_str().unwrap().to_string();
    let want = data(&seeder, "a.mkv");
    let mut resp = api.open(&url, None);
    let mut got: Vec<u8> = Vec::new();
    while got.len() < 1_000_000 {
        got.extend(next_chunk(&api, &mut resp, Duration::from_secs(20)).expect("bytes before the cut"));
    }
    relay.cut();
    // the network is away: what was in flight arrives, then nothing
    while let Some(c) = next_chunk(&api, &mut resp, Duration::from_millis(1500)) {
        got.extend(c);
    }
    assert!(got.len() < want.len());
    let cut_at = got.len();
    std::thread::sleep(Duration::from_secs(3));
    relay.restore();
    let back = Instant::now();
    // the app says so whenever the network changes: that is the add-on's cue to look for sharers again now
    api.post("/network", r#"{"metered":false}"#);
    loop {
        match next_chunk(&api, &mut resp, Duration::from_secs(60)) {
            Some(c) => got.extend(c),
            None => break,
        }
    }
    eprintln!("MEASURE resumed {:?} after the path returned, {} bytes were held", back.elapsed(), cut_at);
    assert_eq!(got.len(), want.len(), "the read never resumed after the path came back");
    assert!(back.elapsed() < Duration::from_secs(8), "the sharer was only retried after its backoff: {:?}", back.elapsed());
    assert!(got[..] == want[..]);
    svc.stop();
}

#[test]
fn the_close_call_ends_streams_a_player_left_open_and_the_engine_follows_soon() {
    let t = tmp();
    let seeder = seed(t.path(), "leftopen", &[("a.mkv", 12_000_000)], 19);
    seeder.engine.set_limits(0, 500_000);
    let grace = Duration::from_secs(2);
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: vec![seeder.addr], grace, ..options() });
    let hash = hash_of(&seeder);
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    let port = svc.engine().unwrap().listen_port().unwrap();
    // a player that left without closing its connection (a read blocked on a part that never came):
    // the request stays open on its side and nobody reads the body
    let _left_open = api.open(&url, None);
    wait_until(10, "the stream to be open", || svc.open_streams() == 1);
    let closed_at = Instant::now();
    api.post("/close", "{}");
    wait_until(3, "the open stream to end", || svc.open_streams() == 0);
    wait_until(20, "the engine to be fully stopped", || svc.engine().is_none() && !port_open(port));
    let took = closed_at.elapsed();
    eprintln!("MEASURE last stream closed to fully stopped: {took:?}");
    assert!(took < grace + Duration::from_secs(4), "too slow to go quiet: {took:?}");
    svc.stop();
}

/// A stream that never got its first part (the sharers do not answer), left by the player.
fn waiting_for_the_first_part(leave: impl Fn(&Api, reqwest::Response)) -> Duration {
    let t = tmp();
    let seeder = seed(t.path(), "firstpart", &[("a.mkv", 12_000_000)], 23);
    let relay = Relay::new(seeder.addr);
    let grace = Duration::from_secs(2);
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: vec![relay.addr], grace, ..options() });
    let hash = hash_of(&seeder);
    let (s, v) = api.resolve(&hash, 0);
    assert_eq!(s, 200, "{v}");
    let url = v["url"].as_str().unwrap().to_string();
    let engine = svc.engine().unwrap();
    let port = engine.listen_port().unwrap();
    let weak = std::sync::Arc::downgrade(&engine);
    drop(engine);
    // the sharer goes away before anything of the file arrived
    relay.cut();
    std::thread::sleep(Duration::from_millis(500));
    let resp = api.open(&url, Some("bytes=6000000-"));
    wait_until(10, "the stream to be open", || svc.open_streams() == 1);
    std::thread::sleep(Duration::from_secs(2));
    let left_at = Instant::now();
    leave(&api, resp);
    wait_until(30, "the engine to be fully stopped", || svc.engine().is_none() && !port_open(port));
    // and really gone: nothing still holds it (its sockets and threads go with it)
    wait_until(30, "nothing to hold the stopped engine any more", || weak.upgrade().is_none());
    let took = left_at.elapsed();
    svc.stop();
    took
}

#[test]
fn a_player_leaving_a_stream_still_waiting_for_its_first_part_lets_the_engine_go_via_close() {
    let took = waiting_for_the_first_part(|api, resp| {
        api.post("/close", "{}");
        drop(resp);
    });
    eprintln!("MEASURE close while waiting: {took:?}");
    assert!(took < Duration::from_secs(6), "{took:?}");
}

#[test]
fn a_player_dropping_a_stream_still_waiting_for_its_first_part_lets_the_engine_go_without_close() {
    let took = waiting_for_the_first_part(|_, resp| drop(resp));
    eprintln!("MEASURE dropped while waiting: {took:?}");
    assert!(took < Duration::from_secs(6), "{took:?}");
}

#[test]
fn leaving_while_the_file_list_is_still_being_looked_for_ends_the_wait_and_the_engine_follows() {
    let t = tmp();
    // a sharer that takes the connection and never says anything: a version that never got going
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = silent.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for c in silent.incoming().flatten() {
            held.push(c);
        }
    });
    let grace = Duration::from_secs(2);
    let (svc, _, api) = start(&t.path().join("data"), Options { resolve_wait: Duration::from_secs(60), magnet_peers: vec![dead], grace, ..options() });
    let hash = "ef".repeat(20);
    let started = Instant::now();
    let took = std::thread::scope(|sc| {
        let h = hash.clone();
        let apiref = &api;
        let worker = sc.spawn(move || apiref.resolve(&h, 0));
        std::thread::sleep(Duration::from_secs(2));
        assert!(svc.engine().is_some() && !worker.is_finished());
        let left_at = Instant::now();
        // what the app sends when the player is left
        api.post("/close", "{}");
        wait_until(20, "the engine to be gone", || svc.engine().is_none());
        let took = left_at.elapsed();
        let (status, v) = worker.join().unwrap();
        eprintln!("resolve answered {status} {v} after {:?}", started.elapsed());
        assert_ne!(status, 200);
        took
    });
    eprintln!("MEASURE left while looking for the file list: {took:?} (total {:?})", started.elapsed());
    assert!(took < grace + Duration::from_secs(4), "{took:?}");
    svc.stop();
}

/// Whether this process still has a UDP socket bound to [port] (the engine's uTP socket shares the TCP port).
fn udp_open(port: u16) -> bool {
    let hex = format!(":{port:04X} ");
    ["/proc/net/udp", "/proc/net/udp6"].iter().any(|f| std::fs::read_to_string(f).map(|t| t.lines().skip(1).any(|l| l.split_whitespace().nth(1).is_some_and(|a| format!("{a} ").ends_with(&hex)))).unwrap_or(false))
}

/// A player like ExoPlayer on a slow version: several reads in flight, each reading a little and
/// often waiting for the next part; the sharer gives about a quarter of a megabyte a second.
fn slow_player_leaves(close_call: bool) -> Duration {
    let t = tmp();
    let seeder = seed(t.path(), "trickle", &[("a.mkv", 30_000_000)], 27);
    seeder.engine.set_limits(0, 250_000);
    let relay = Relay::new(seeder.addr);
    let grace = Duration::from_secs(2);
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: vec![relay.addr], grace, ..options() });
    let hash = hash_of(&seeder);
    let (s, v) = api.resolve(&hash, 0);
    assert_eq!(s, 200, "{v}");
    let url = v["url"].as_str().unwrap().to_string();
    let engine = svc.engine().unwrap();
    let port = engine.listen_port().unwrap();
    let weak = std::sync::Arc::downgrade(&engine);
    drop(engine);
    // three requests at once: the start, the middle and the end of the file
    let mut reads: Vec<reqwest::Response> = ["bytes=0-", "bytes=12000000-", "bytes=27000000-"].iter().map(|r| api.open(&url, Some(r))).collect();
    wait_until(10, "three streams open", || svc.open_streams() == 3);
    // read a little from each, slowly, for a few seconds
    let end = Instant::now() + Duration::from_secs(4);
    while Instant::now() < end {
        for r in reads.iter_mut() {
            let _ = next_chunk(&api, r, Duration::from_millis(300));
        }
    }
    let left_at = Instant::now();
    if close_call {
        api.post("/close", "{}");
    }
    drop(reads);
    wait_until(30, "the engine to be gone", || svc.engine().is_none());
    wait_until(30, "every outside socket to be closed", || !port_open(port) && !udp_open(port));
    wait_until(30, "nothing to still hold the engine", || weak.upgrade().is_none());
    let took = left_at.elapsed();
    svc.stop();
    took
}

#[test]
fn a_slow_player_with_reads_in_flight_leaves_and_the_engine_goes_quiet_after_close() {
    let took = slow_player_leaves(true);
    eprintln!("MEASURE slow player, close call and connections dropped: {took:?}");
    assert!(took < Duration::from_secs(6), "{took:?}");
}

#[test]
fn a_slow_player_with_reads_in_flight_leaves_and_the_engine_goes_quiet_without_close() {
    let took = slow_player_leaves(false);
    eprintln!("MEASURE slow player, connections dropped only: {took:?}");
    assert!(took < Duration::from_secs(6), "{took:?}");
}

#[test]
fn a_new_request_is_served_even_when_a_player_left_many_old_ones_open() {
    let t = tmp();
    let seeder = seed(t.path(), "stale", &[("a.mkv", 30_000_000)], 29);
    seeder.engine.set_limits(0, 300_000);
    let (svc, _, api) = start(&t.path().join("data"), Options { magnet_peers: vec![seeder.addr], ..options() });
    let hash = hash_of(&seeder);
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    // a player that gave up on its requests without closing them: eight, each parked on a far part nobody reads
    let stale: Vec<reqwest::Response> = (0..8).map(|n| api.open(&url, Some(&format!("bytes={}-", 10_000_000 + n * 1_500_000)))).collect();
    wait_until(10, "the old streams open", || svc.open_streams() >= 5);
    // the request it needs now: the start of the file
    let t0 = Instant::now();
    let mut resp = api.open(&url, Some("bytes=0-"));
    let status = resp.status().as_u16();
    let first = next_chunk(&api, &mut resp, Duration::from_secs(10));
    eprintln!("MEASURE new request with eight old ones open: status {status}, first bytes after {:?}", t0.elapsed());
    assert_eq!(status, 206);
    assert!(first.is_some() && t0.elapsed() < Duration::from_secs(5), "the request the player needs now waited {:?}", t0.elapsed());
    drop(stale);
    svc.stop();
}
