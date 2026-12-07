//! Reading a file through librqbit's stream while it is still downloading.

use std::{
    io::SeekFrom,
    path::Path,
    time::{Duration, Instant},
};

use holo_torrentio_engine::{Config, Engine};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

fn config(folder: &Path, state: &Path, down_limit: u32) -> Config {
    Config {
        folder: folder.to_path_buf(),
        state_dir: state.to_path_buf(),
        port: 0,
        down_limit,
        up_limit: 0,
        // Only the peer we name: nothing from the internet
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

struct Pair {
    _tmp: tempfile::TempDir,
    seeder: Engine,
    downloader: Engine,
    torrent: Vec<u8>,
    data: Vec<u8>,
}

/// A seeder sharing one file of [len] bytes, and a downloader limited to [down_limit] bytes a second.
fn pair(name: &str, len: usize, down_limit: u32) -> Pair {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let share = tmp.path().join("share");
    // The .torrent carries the real name; the seeder's engine keeps (and finds) the file under its safe name
    let data = make_file(&share, &holo_torrentio_engine::safe_name(name), len);
    let orig = tmp.path().join("orig");
    make_file(&orig, name, len);
    let torrent = holo_torrentio_engine::create_torrent_for(&orig.join(name)).unwrap();
    let seeder = Engine::start(config(&share, &tmp.path().join("seed-state"), 0)).unwrap();
    let added = seeder.add_bytes(&torrent).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while !seeder.stats().iter().any(|s| s.id == added.id && s.finished) {
        assert!(Instant::now() < end, "seeder never checked its file");
        std::thread::sleep(Duration::from_millis(100));
    }
    let downloader =
        Engine::start(config(&tmp.path().join("down"), &tmp.path().join("down-state"), down_limit)).unwrap();
    Pair { _tmp: tmp, seeder, downloader, torrent, data }
}

#[test]
fn a_stream_reads_the_middle_and_the_end_before_the_download_finishes() {
    let started = Instant::now();
    let name = "Ep 01: Start?.mkv";
    let p = pair(name, 40_000_000, 4_000_000);
    let port = p.seeder.listen_port().expect("seeder has no port");
    let added = p.downloader.add_bytes_with_peer(&p.torrent, ("127.0.0.1", port)).unwrap();
    let file = p.downloader.largest_video_file(added.id).expect("no video file found");
    assert_eq!(file, 0);

    let mut stream = p.downloader.handle().block_on(async { p.downloader.open_stream(added.id, file).await }).unwrap();
    let data = p.data.clone();
    let (mid_took, end_took) = p.downloader.handle().block_on(async move {
        let t = Instant::now();
        stream.seek(SeekFrom::Start(20_000_000)).await.unwrap();
        let mut mid = vec![0u8; 65_536];
        stream.read_exact(&mut mid).await.unwrap();
        assert!(mid == data[20_000_000..20_000_000 + 65_536], "middle bytes differ");
        let mid_took = t.elapsed();

        let t = Instant::now();
        stream.seek(SeekFrom::End(-65_536)).await.unwrap();
        let mut end = Vec::new();
        stream.read_to_end(&mut end).await.unwrap();
        assert!(end == data[data.len() - 65_536..], "end bytes differ");
        (mid_took, t.elapsed())
    });
    eprintln!("middle read {mid_took:?}, end read {end_took:?}");

    let s = p.downloader.stats().into_iter().find(|s| s.id == added.id).unwrap();
    assert!(!s.finished, "the download had already finished, so this proved nothing (done {} of {})", s.done, s.total);
    assert!(started.elapsed() < Duration::from_secs(30), "took {:?}", started.elapsed());
}

#[test]
fn nine_streams_opened_and_dropped_leave_room_for_a_tenth() {
    let p = pair("movie.mkv", 3_000_000, 0);
    let port = p.seeder.listen_port().expect("seeder has no port");
    let added = p.downloader.add_bytes_with_peer(&p.torrent, ("127.0.0.1", port)).unwrap();
    let h = p.downloader.handle();
    for i in 0..9 {
        let s = h.block_on(async { p.downloader.open_stream(added.id, 0).await }).unwrap_or_else(|e| panic!("stream {i}: {e}"));
        drop(s);
    }
    let t = Instant::now();
    let tenth = h.block_on(async {
        tokio::time::timeout(Duration::from_secs(2), p.downloader.open_stream(added.id, 0)).await
    });
    assert!(tenth.expect("the tenth stream waited more than 2 s").is_ok());
    assert!(t.elapsed() < Duration::from_secs(2));
}

#[test]
fn the_ninth_stream_held_open_waits_so_the_limit_is_real() {
    let p = pair("movie.mkv", 3_000_000, 0);
    let port = p.seeder.listen_port().expect("seeder has no port");
    let added = p.downloader.add_bytes_with_peer(&p.torrent, ("127.0.0.1", port)).unwrap();
    let h = p.downloader.handle();
    let mut held = Vec::new();
    for _ in 0..8 {
        held.push(h.block_on(async { p.downloader.open_stream(added.id, 0).await }).unwrap());
    }
    let ninth = h.block_on(async { tokio::time::timeout(Duration::from_secs(1), p.downloader.open_stream(added.id, 0)).await });
    assert!(ninth.is_err(), "a ninth stream opened while eight were held");
    drop(held);
}
