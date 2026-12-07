//! The range server against a real engine pair on this machine.

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{Router, extract::{Path as UrlPath, State}, http::HeaderMap, routing::get};
use futures_util::StreamExt;
use holo_torrentio_engine::{Config, Engine};
use holo_torrentio_service::stream::{parse_range, serve_file};

#[test]
fn parse_range_cases() {
    let len = 1000;
    assert_eq!(parse_range(Some("bytes=0-"), len), Ok(Some((0, 999))));
    assert_eq!(parse_range(Some("bytes=100-199"), len), Ok(Some((100, 199))));
    assert_eq!(parse_range(Some("bytes=-500"), len), Ok(Some((500, 999))));
    assert_eq!(parse_range(Some("bytes=1000-"), len), Err(()));
    assert_eq!(parse_range(None, len), Ok(None));
    // an end past the file is cut to the file; backwards and junk are refused
    assert_eq!(parse_range(Some("bytes=900-5000"), len), Ok(Some((900, 999))));
    assert_eq!(parse_range(Some("bytes=5-2"), len), Err(()));
    assert_eq!(parse_range(Some("bytes=-5000"), len), Ok(Some((0, 999))));
    assert_eq!(parse_range(Some("lines=1-2"), len), Err(()));
}

fn config(folder: &Path, state: &Path, down_limit: u32) -> Config {
    Config {
        folder: folder.to_path_buf(),
        state_dir: state.to_path_buf(),
        port: 0,
        down_limit,
        up_limit: 0,
        dht: false,
        trackers: false, hash_folders: false,
    }
}

fn make_file(dir: &Path, name: &str, len: usize) -> Vec<u8> {
    let data: Vec<u8> = (0..len).map(|i| ((i * 31 + i / 7) % 251) as u8).collect();
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(name), &data).unwrap();
    data
}

struct Rig {
    _tmp: tempfile::TempDir,
    _seeder: Engine,
    downloader: Arc<Engine>,
    id: usize,
    base: String,
    data: Vec<u8>,
}

/// A seeder, a limited downloader that has the torrent, and the range server in front of it.
fn rig(len: usize, down_limit: u32) -> Rig {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let name = "movie.mkv";
    let share = tmp.path().join("share");
    let data = make_file(&share, name, len);
    let torrent = holo_torrentio_engine::create_torrent_for(&share.join(name)).unwrap();
    let seeder = Engine::start(config(&share, &tmp.path().join("seed-state"), 0)).unwrap();
    let added = seeder.add_bytes(&torrent).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while !seeder.stats().iter().any(|s| s.id == added.id && s.finished) {
        assert!(Instant::now() < end, "seeder never checked its file");
        std::thread::sleep(Duration::from_millis(100));
    }
    let port = seeder.listen_port().expect("seeder has no port");
    let downloader =
        Arc::new(Engine::start(config(&tmp.path().join("down"), &tmp.path().join("down-state"), down_limit)).unwrap());
    let id = downloader.add_bytes_with_peer(&torrent, ("127.0.0.1", port)).unwrap().id;

    async fn handler(
        State(e): State<Arc<Engine>>,
        UrlPath((id, file)): UrlPath<(usize, usize)>,
        headers: HeaderMap,
    ) -> axum::response::Response {
        let range = headers.get("range").and_then(|v| v.to_str().ok());
        serve_file(e, id, file, range).await
    }
    let app = Router::new().route("/f/{id}/{file}", get(handler)).with_state(downloader.clone());
    let listener = downloader.handle().block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    downloader.handle().spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Rig { _tmp: tmp, _seeder: seeder, downloader, id, base, data }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().pool_max_idle_per_host(0).build().unwrap()
}

#[test]
fn a_range_from_the_middle_answers_before_the_download_finishes() {
    let r = rig(40_000_000, 4_000_000);
    let url = format!("{}/f/{}/0", r.base, r.id);
    r.downloader.handle().block_on(async {
        let t = Instant::now();
        let resp = client().get(&url).header("Range", "bytes=20000000-20065535").send().await.unwrap();
        assert_eq!(resp.status(), 206);
        assert_eq!(resp.headers()["content-range"], "bytes 20000000-20065535/40000000");
        assert_eq!(resp.headers()["accept-ranges"], "bytes");
        let body = resp.bytes().await.unwrap();
        assert!(body[..] == r.data[20_000_000..20_065_536], "bytes differ");
        assert!(t.elapsed() < Duration::from_secs(10), "took {:?}", t.elapsed());
    });
    let s = r.downloader.stats().into_iter().find(|s| s.id == r.id).unwrap();
    assert!(!s.finished, "the download had already finished, so this proved nothing");
}

#[test]
fn the_last_bytes_answer_first_too() {
    let r = rig(40_000_000, 4_000_000);
    let url = format!("{}/f/{}/0", r.base, r.id);
    r.downloader.handle().block_on(async {
        let resp = client().get(&url).header("Range", "bytes=-65536").send().await.unwrap();
        assert_eq!(resp.status(), 206);
        assert_eq!(resp.headers()["content-range"], "bytes 39934464-39999999/40000000");
        let body = resp.bytes().await.unwrap();
        assert!(body[..] == r.data[40_000_000 - 65_536..], "bytes differ");
    });
    let s = r.downloader.stats().into_iter().find(|s| s.id == r.id).unwrap();
    assert!(!s.finished);
}

#[test]
fn a_range_past_the_end_answers_416() {
    let r = rig(3_000_000, 0);
    let url = format!("{}/f/{}/0", r.base, r.id);
    r.downloader.handle().block_on(async {
        let resp = client().get(&url).header("Range", "bytes=3000000-").send().await.unwrap();
        assert_eq!(resp.status(), 416);
        assert_eq!(resp.headers()["content-range"], "bytes */3000000");
        let resp = client().get(format!("{}/f/{}/7", r.base, r.id)).send().await.unwrap();
        assert_eq!(resp.status(), 404);
    });
}

#[test]
fn ten_requests_dropped_halfway_leave_the_eleventh_working() {
    let r = rig(40_000_000, 4_000_000);
    let url = format!("{}/f/{}/0", r.base, r.id);
    r.downloader.handle().block_on(async {
        for i in 0..10u64 {
            let start = i * 3_000_000;
            let resp = client().get(&url).header("Range", format!("bytes={start}-")).send().await.unwrap();
            assert_eq!(resp.status(), 206);
            let mut body = resp.bytes_stream();
            let mut got = 0;
            while got < 1024 {
                got += body.next().await.expect("body ended early").unwrap().len();
            }
            // the body and the connection are dropped here
        }
        let t = Instant::now();
        let resp = client().get(&url).header("Range", "bytes=35000000-").send().await.unwrap();
        let mut body = resp.bytes_stream();
        let first = tokio::time::timeout(Duration::from_secs(5), body.next()).await.expect("no first bytes within 5 s");
        assert!(!first.unwrap().unwrap().is_empty());
        eprintln!("eleventh first bytes after {:?}", t.elapsed());
    });
}

#[test]
fn a_ninth_request_while_eight_are_held_answers_503_and_a_freed_place_works_again() {
    let r = rig(40_000_000, 4_000_000);
    let url = format!("{}/f/{}/0", r.base, r.id);
    r.downloader.handle().block_on(async {
        let mut held = Vec::new();
        for _ in 0..8 {
            let resp = client().get(&url).send().await.unwrap();
            assert_eq!(resp.status(), 200);
            let mut body = resp.bytes_stream();
            let _ = body.next().await.unwrap().unwrap(); // started, not finished
            held.push(body);
        }
        let t = Instant::now();
        let resp = client().get(&url).send().await.unwrap();
        assert_eq!(resp.status(), 503);
        assert!(t.elapsed() < Duration::from_secs(13), "503 took {:?}", t.elapsed());
        assert!(t.elapsed() >= Duration::from_secs(5), "answered 503 too early: {:?}", t.elapsed());
        let text = resp.text().await.unwrap();
        assert!(text.contains("error"), "{text}");

        drop(held.pop());
        let t = Instant::now();
        let resp = tokio::time::timeout(Duration::from_secs(5), client().get(&url).send())
            .await
            .expect("no answer after a place was freed")
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert!(t.elapsed() < Duration::from_secs(5));
    });
}
