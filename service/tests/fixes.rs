//! Fixes after the review of Phase A: store accounting, order of checks, trackers, metered
//! connections, separate folders, retries. Local seeders only; nothing leaves this computer.

mod common;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use common::*;
use holo_torrentio_catalog::{shape::percent_encode, torrentio};
use holo_torrentio_service::{Fetch, Options, Service};
use serde_json::{Value, json};

const MB: usize = 1_000_000;

fn dead_peer() -> std::net::SocketAddr {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap()
}

fn set_limit(api: &Api, bytes: u64) {
    let (s, v) = api.post("/settings", &format!(r#"{{"store_limit_bytes":{bytes}}}"#));
    assert_eq!(s, 200, "{v}");
}

fn present(svc: &Service, hash: &str) -> bool {
    svc.torrents().iter().any(|s| s.info_hash == hash)
}

// 1
#[test]
fn a_pack_played_file_by_file_counts_every_file_it_keeps() {
    let t = tmp();
    let q = seed(t.path(), "single", &[("q.mkv", 12 * MB)], 31);
    let p = seed(t.path(), "pack", &[("p1.mkv", 12 * MB), ("p2.mkv", 12 * MB), ("p3.mkv", 12 * MB)], 33);
    let (svc, _, api) = start(&t.path().join("data"), options());
    set_limit(&api, 30 * MB as u64);
    let hq = svc.add_local(&q.torrent, q.addr);
    let (_, v) = api.resolve(&hq, 0);
    play_all(&api, &svc, &hq, 0, v["url"].as_str().unwrap(), data(&q, "q.mkv"));
    std::thread::sleep(Duration::from_millis(20));
    let hp = svc.add_local(&p.torrent, p.addr);
    let (p1, p2) = (idx(&p, "p1.mkv"), idx(&p, "p2.mkv"));
    let (s, v) = api.resolve(&hp, p1 as i64);
    assert_eq!(s, 200, "{v}");
    play_all(&api, &svc, &hp, p1, v["url"].as_str().unwrap(), data(&p, "p1.mkv"));
    assert!(present(&svc, &hq), "24 MB kept of 30 MB: nothing goes yet");
    // the second episode of the pack: the pack now holds 24 MB, the store 36 MB, so the older single file goes
    let (s, v) = api.resolve(&hp, p2 as i64);
    assert_eq!(s, 200, "{v}");
    assert!(!present(&svc, &hq), "the pack's earlier episode was not counted, so nothing was evicted");
    assert!(present(&svc, &hp));
    let index: Value = serde_json::from_str(&std::fs::read_to_string(t.path().join("data/store.json")).unwrap()).unwrap();
    let kept = index["kept"].as_array().unwrap();
    assert_eq!(kept.len(), 1);
    let bytes = kept[0]["bytes"].as_u64().unwrap();
    assert!((24 * MB as u64..25 * MB as u64).contains(&bytes), "{index}");
    svc.stop();
}

// 2 (the interface test file checks the settings defaults over http)

// 3
#[test]
fn resolve_adds_the_rows_trackers_to_the_built_in_ones_and_forgets_old_rows() {
    let t = tmp();
    // 400 rows, each with its own tracker
    let fetch: Fetch = Arc::new(|_url: &str| {
        let rows: Vec<Value> = (0..400)
            .map(|n| json!({"name": "Torrentio\n720p", "title": "x\n👤 1 💾 1 GB ⚙️ s", "infoHash": format!("{n:040x}"),
                 "sources": [format!("tracker:udp://t{n}.example:1/announce")]}))
            .collect();
        Ok(json!({ "streams": rows }))
    });
    let (svc, _, api) = start(
        &t.path().join("data"),
        Options { fetch: Some(fetch), resolve_wait: Duration::from_secs(1), magnet_peers: vec![dead_peer()], network: false, ..Options::default() },
    );
    let (s, _) = api.get("/videos?source=7340000001&url=series/kitsu:1:1");
    assert_eq!(s, 200);
    // a recent row: its tracker is in the magnet, with the built-in ones after it
    let last = format!("{:040x}", 399);
    let (s, _) = api.resolve(&last, -1);
    assert_eq!(s, 504);
    let m = svc.last_magnet().unwrap();
    assert!(m.contains(&percent_encode("udp://t399.example:1/announce")), "{m}");
    assert!(m.contains("opentrackr"), "{m}");
    assert!(m.find("t399.example").unwrap() < m.find("opentrackr").unwrap());
    // a row long gone from memory: built-in trackers only
    let first = format!("{:040x}", 0);
    let (s, _) = api.resolve(&first, -1);
    assert_eq!(s, 504);
    let m = svc.last_magnet().unwrap();
    assert!(!m.contains("t0.example") && m.contains("opentrackr"), "{m}");
    svc.stop();
}

// 4
#[cfg(unix)]
#[test]
fn old_files_are_evicted_before_the_disk_is_checked() {
    let t = tmp();
    let a = seed(t.path(), "packa", &[("a.mkv", 30 * MB)], 41);
    let b = seed(t.path(), "packb", &[("b.mkv", 30 * MB)], 43);
    let data_dir = t.path().join("data");
    // a disk of 245 MB: a 30 MB file needs 30 MB and 200 MB spare
    let d = data_dir.clone();
    let free_fn: Arc<dyn Fn() -> u64 + Send + Sync> = Arc::new(move || 245 * MB as u64 - disk_used(&d.join("store")).min(245 * MB as u64));
    let (svc, _, api) = start(&data_dir, Options { free_fn: Some(free_fn), ..options() });
    set_limit(&api, 40 * MB as u64);
    let ha = svc.add_local(&a.torrent, a.addr);
    let (s, v) = api.resolve(&ha, 0);
    assert_eq!(s, 200, "{v}");
    play_all(&api, &svc, &ha, 0, v["url"].as_str().unwrap(), data(&a, "a.mkv"));
    std::thread::sleep(Duration::from_millis(20));
    let hb = svc.add_local(&b.torrent, b.addr);
    let (s, v) = api.resolve(&hb, 0);
    assert_eq!(s, 200, "the disk was checked before the old file was deleted: {v}");
    assert!(!present(&svc, &ha));
    svc.stop();
}

// 5
#[test]
fn on_a_metered_connection_without_mobile_data_everything_waits() {
    let t = tmp();
    let seeder = seed(t.path(), "one", &[("a.mkv", 30 * MB)], 51);
    let (svc, _, api) = start(&t.path().join("data"), Options { block_wait: Duration::from_secs(1), ..options() });
    assert_eq!(api.get("/settings").1["mobile_data"], json!(false), "off by default");
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    let _ = api.body(api.open(&url, Some("bytes=0-999999")));

    let (s, v) = api.post("/network", r#"{"metered":true}"#);
    assert_eq!(s, 200, "{v}");
    assert_eq!(v, json!({"metered": true, "blocked": true}));
    assert!(svc.torrents().iter().all(|s| s.state == "paused"), "every torrent is paused");
    let (s, v) = api.resolve(&hash, 0);
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["error"], "You are on mobile data. Allow mobile data for the add-on, or connect to Wi-Fi.");
    let st = api.stats(&hash);
    assert_eq!(st["state"], "blocked", "{st}");
    assert_eq!(st["error"], "You are on mobile data. Allow mobile data for the add-on, or connect to Wi-Fi.");
    let resp = api.open(&url, Some("bytes=0-99"));
    assert_eq!(resp.status(), 409);
    // the catalogue still works
    assert_eq!(api.get("/feed?source=7340000001&kind=popular").0, 200);

    // the connection stops being metered: the playing torrent comes back
    let (_, v) = api.post("/network", r#"{"metered":false}"#);
    assert_eq!(v, json!({"metered": false, "blocked": false}));
    wait_until(5, "the torrent to resume", || svc.torrents().iter().any(|s| s.state == "live"));
    assert_eq!(api.open(&url, Some("bytes=0-99")).status(), 206);

    // metered again, then the person allows mobile data
    api.post("/network", r#"{"metered":true}"#);
    assert!(svc.torrents().iter().all(|s| s.state == "paused"));
    let (s, v) = api.post("/settings", r#"{"mobile_data":true}"#);
    assert_eq!(s, 200);
    assert_eq!(v["mobile_data"], json!(true));
    wait_until(5, "the torrent to resume after allowing mobile data", || svc.torrents().iter().any(|s| s.state == "live"));
    assert_eq!(api.resolve(&hash, 0).0, 200);
    assert_eq!(api.post("/network", "nonsense").0, 400);
    svc.stop();
}

// 7
#[test]
fn two_torrents_with_the_same_file_name_keep_separate_files() {
    let t = tmp();
    let x = seed(t.path(), "xx", &[("movie.mkv", 10 * MB)], 61);
    let y = seed(t.path(), "yy", &[("movie.mkv", 10 * MB)], 63);
    let data_dir = t.path().join("data");
    let (svc, _, api) = start(&data_dir, options());
    let (hx, hy) = (svc.add_local(&x.torrent, x.addr), svc.add_local(&y.torrent, y.addr));
    assert_ne!(hx, hy);
    let (_, vx) = api.resolve(&hx, 0);
    play_all(&api, &svc, &hx, 0, vx["url"].as_str().unwrap(), data(&x, "movie.mkv"));
    let (_, vy) = api.resolve(&hy, 0);
    play_all(&api, &svc, &hy, 0, vy["url"].as_str().unwrap(), data(&y, "movie.mkv"));
    for h in [&hx, &hy] {
        assert!(data_dir.join("store").join(h).join("movie.mkv").exists(), "each torrent has a folder of its hash");
    }
    assert!(!data_dir.join("store/movie.mkv").exists());
    // deleting X leaves what Y plays
    set_limit(&api, 10 * MB as u64);
    let held = api.open(vy["url"].as_str().unwrap(), Some("bytes=0-0"));
    drop(held);
    assert!(!present(&svc, &hx) || !data_dir.join("store").join(&hx).join("movie.mkv").exists());
    let resp = api.open(vy["url"].as_str().unwrap(), Some("bytes=5000000-5009999"));
    assert_eq!(resp.status(), 206);
    assert!(api.body(resp)[..] == data(&y, "movie.mkv")[5_000_000..5_010_000]);
    svc.stop();
}

#[test]
fn a_torrent_named_dot_dot_stays_inside_its_own_folder() {
    let t = tmp();
    let harmless = seed(t.path(), "h", &[("h.mkv", MB)], 1);
    let data_dir = t.path().join("data");
    let (svc, _, _api) = start(&data_dir, options());
    svc.add_local(&harmless.torrent, harmless.addr); // starts the engine
    // a folder torrent whose own name is ".."
    let mut b = b"d4:infod5:filesld6:lengthi1000e4:pathl5:x.mkveee4:name2:..12:piece lengthi1000e6:pieces20:".to_vec();
    b.extend_from_slice(&[7u8; 20]);
    b.extend_from_slice(b"ee");
    let store = data_dir.join("store");
    match svc.engine().unwrap().add_bytes_with_peer_paused(&b, dead_peer()) {
        Ok(added) => assert!(store.join(&added.info_hash).join("x.mkv").exists(), "the file is not in the torrent's own folder"),
        Err(_) => {} // refusing it is fine too, as long as nothing escaped
    }
    assert!(!store.join("x.mkv").exists(), "the file escaped into the store");
    assert!(!data_dir.join("x.mkv").exists(), "the file escaped out of the store");
    svc.stop();
}

// 8
#[cfg(unix)]
#[test]
fn a_delete_that_failed_keeps_the_entry_and_is_retried() {
    use std::os::unix::fs::PermissionsExt;
    let t = tmp();
    let a = seed(t.path(), "pa", &[("a.mkv", 10 * MB)], 71);
    let data_dir = t.path().join("data");
    let (svc, _, api) = start(&data_dir, options());
    let ha = svc.add_local(&a.torrent, a.addr);
    let (_, v) = api.resolve(&ha, 0);
    play_all(&api, &svc, &ha, 0, v["url"].as_str().unwrap(), data(&a, "a.mkv"));
    let dir = data_dir.join("store").join(&ha);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let index = || std::fs::read_to_string(data_dir.join("store.json")).unwrap();
    set_limit(&api, 1);
    assert!(index().contains(&ha), "the entry went although its files are still on disk");
    assert!(dir.join("a.mkv").exists());
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    set_limit(&api, 2);
    assert!(!index().contains(&ha), "never retried");
    assert!(!dir.exists(), "its folder is still on disk");
    svc.stop();
}

// 9
#[test]
fn a_blocked_file_answers_plainly_and_the_next_resolve_recovers() {
    let t = tmp();
    let a = seed(t.path(), "pe", &[("a.mkv", 10 * MB)], 81);
    let data_dir = t.path().join("data");
    let (svc, _, api) = start(&data_dir, Options { magnet_peers: vec![a.addr], ..options() });
    let hash = hash_of(&a);
    let (s, v) = api.resolve(&hash, 0);
    assert_eq!(s, 200, "{v}");
    svc.stop();
    // while the add-on is off, something takes the place of the file; the torrent comes back in error
    let file = data_dir.join("store").join(&hash).join("a.mkv");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    let (svc, _, api) = start(&data_dir, Options { magnet_peers: vec![a.addr], ..options() });
    let (s, v) = api.resolve(&hash, 0);
    assert_ne!(s, 200, "it cannot work while the file is blocked: {v}");
    assert!(v["error"].as_str().is_some_and(|e| !e.is_empty()));
    std::fs::remove_dir(&file).unwrap();
    let (s, v) = api.resolve(&hash, 0);
    assert_eq!(s, 200, "the stuck torrent was never replaced: {v}");
    assert!(api.body(api.open(v["url"].as_str().unwrap(), Some("bytes=0-999")))[..] == data(&a, "a.mkv")[..1000]);
    svc.stop();
}

// 12
#[test]
fn a_second_resolve_does_not_break_the_player_of_the_first() {
    let t = tmp();
    let seeder = seed(t.path(), "pack", &[("a.mkv", 12 * MB), ("b.mkv", 12 * MB)], 91);
    let (svc, _, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (a, b) = (idx(&seeder, "a.mkv"), idx(&seeder, "b.mkv"));
    let (_, va) = api.resolve(&hash, a as i64);
    let url_a = va["url"].as_str().unwrap().to_string();
    play_all(&api, &svc, &hash, a, &url_a, data(&seeder, "a.mkv"));
    let (s, _) = api.resolve(&hash, b as i64);
    assert_eq!(s, 200);
    // the first player is still open on a.mkv, which is on disk
    let resp = api.open(&url_a, Some("bytes=1000-1999"));
    assert_eq!(resp.status(), 206, "the earlier file was forgotten by the second resolve");
    assert!(api.body(resp)[..] == data(&seeder, "a.mkv")[1000..2000]);
    svc.stop();
}

// 15
#[test]
fn lowering_the_limit_deletes_at_once() {
    let t = tmp();
    let a = seed(t.path(), "la", &[("a.mkv", 10 * MB)], 101);
    let b = seed(t.path(), "lb", &[("b.mkv", 10 * MB)], 103);
    let (svc, _, api) = start(&t.path().join("data"), options());
    let (ha, hb) = (svc.add_local(&a.torrent, a.addr), svc.add_local(&b.torrent, b.addr));
    let (_, va) = api.resolve(&ha, 0);
    play_all(&api, &svc, &ha, 0, va["url"].as_str().unwrap(), data(&a, "a.mkv"));
    std::thread::sleep(Duration::from_millis(20));
    let (_, vb) = api.resolve(&hb, 0);
    play_all(&api, &svc, &hb, 0, vb["url"].as_str().unwrap(), data(&b, "b.mkv"));
    assert!(present(&svc, &ha) && present(&svc, &hb));
    set_limit(&api, 12 * MB as u64);
    assert!(!present(&svc, &ha), "the oldest stays until the next resolve");
    assert!(present(&svc, &hb));
    svc.stop();
}

// the reviewer's open questions
#[test]
fn a_player_that_leaves_while_a_piece_is_missing_frees_its_place() {
    let t = tmp();
    let seeder = seed(t.path(), "slow", &[("a.mkv", 40 * MB)], 111);
    seeder.engine.set_limits(0, 1_000); // almost nothing reaches the add-on
    let (svc, _, api) = start(&t.path().join("data"), options());
    let hash = svc.add_local(&seeder.torrent, seeder.addr);
    let (_, v) = api.resolve(&hash, 0);
    let url = v["url"].as_str().unwrap().to_string();
    // more than the engine's eight places, each dropped while its first piece is still missing
    for _ in 0..12 {
        let t0 = Instant::now();
        let resp = api.open(&url, Some("bytes=20000000-"));
        assert_eq!(resp.status(), 206);
        assert!(t0.elapsed() < Duration::from_secs(5), "a place was not freed: {:?}", t0.elapsed());
        std::thread::sleep(Duration::from_millis(100));
        drop(resp);
    }
    wait_until(5, "every stream to be released", || svc.open_streams() == 0);
    svc.stop();
}

#[allow(dead_code)]
fn unused(_: &Mutex<()>) {}
