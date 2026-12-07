//! A video inside a multi-file torrent (a season pack), played the way a player does: ffprobe and
//! ffmpeg reading the stream address stand in for the player. Made-up files only; the sharer is a
//! local engine. Skipped when ffmpeg is not installed.

mod common;

use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use common::*;
use holo_torrentio_engine::Engine;
use holo_torrentio_service::Options;

fn have_ffmpeg() -> bool {
    Command::new("ffmpeg").arg("-version").output().map(|o| o.status.success()).unwrap_or(false)
}

/// A noisy test video of about [mb] megabytes. `moov_at_end` keeps mp4's index at the end of the file.
fn make_video(path: &Path, kind: &str, secs: u32, moov_at_end: bool) {
    let mut c = Command::new("ffmpeg");
    c.args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=1280x720:rate=30", "-f", "lavfi", "-i", "sine=frequency=440"])
        .args(["-t", &secs.to_string(), "-vf", "noise=alls=60:allf=t", "-c:v", "libx264", "-preset", "ultrafast", "-b:v", "10M", "-c:a", "aac"]);
    if kind == "mp4" && !moov_at_end {
        c.args(["-movflags", "+faststart"]);
    }
    c.arg(path);
    assert!(c.status().unwrap().success(), "ffmpeg could not make the test video");
}

/// A pack of [n] episodes of dummy bytes, with the real video as episode [at] (1-based).
fn pack(tmp: &Path, name: &str, video: &Path, ext: &str, at: usize, n: usize) -> (Engine, Vec<u8>, std::net::SocketAddr, String, usize) {
    let dir = tmp.join(format!("share-{name}")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    for e in 1..=n {
        let file = dir.join(format!("ep{e:02}.{ext}"));
        if e == at {
            std::fs::copy(video, &file).unwrap();
        } else {
            let data: Vec<u8> = (0..30_000_000usize).map(|i| ((i * 37 + e * 11 + i / 5) % 251) as u8).collect();
            std::fs::write(&file, data).unwrap();
        }
    }
    let torrent = holo_torrentio_engine::create_torrent_for(&dir).unwrap();
    let root = dir.parent().unwrap().to_path_buf();
    let engine = Engine::start(engine_config(&root, &tmp.join(format!("seed-{name}")), 0)).unwrap();
    let added = engine.add_bytes(&torrent).unwrap();
    wait_until(120, "the seeder to check its files", || engine.stats().iter().any(|s| s.id == added.id && s.finished));
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], engine.listen_port().unwrap()));
    let index = engine.stats()[0].files.iter().position(|f| f.name.ends_with(&format!("ep{at:02}.{ext}"))).unwrap();
    (engine, torrent, addr, added.info_hash, index)
}

/// Seconds until [cmd] (a player stand-in reading [url]) has finished, or None when it took over [limit].
fn timed(cmd: &mut Command, limit: u64) -> Option<f64> {
    let t = Instant::now();
    let mut child = cmd.stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().unwrap();
    loop {
        if child.try_wait().unwrap().is_some() {
            return Some(t.elapsed().as_secs_f64());
        }
        if t.elapsed() > Duration::from_secs(limit) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn run(kind: &str, ext: &str, moov_at_end: bool) -> (Option<f64>, Option<f64>) {
    let t = tmp();
    let video = t.path().join(format!("v.{ext}"));
    make_video(&video, kind, 20, moov_at_end);
    let (seeder, _torrent, addr, hash, index) = pack(t.path(), "season", &video, ext, 4, 8);
    seeder.set_limits(0, 6_000_000);
    let data = t.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("trace"), "").unwrap();
    let (svc, _, api) = start(&data, Options { magnet_peers: vec![addr], ..options() });
    let (s, v) = api.resolve(&hash, index as i64);
    assert_eq!(s, 200, "{v}");
    let url = v["url"].as_str().unwrap().to_string();
    let size = v["bytes"].as_u64().unwrap();
    // time to a known length
    let length = timed(Command::new("ffprobe").args(["-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", &url]), 90);
    // time to the first decoded picture
    let frame = timed(Command::new("ffmpeg").args(["-v", "error", "-i", &url, "-frames:v", "1", "-f", "null", "-"]), 90);
    std::thread::sleep(Duration::from_millis(300));
    let log = std::fs::read_to_string(data.join("trace.log")).unwrap_or_default();
    let ranges: Vec<String> = log.lines().filter(|l| l.contains("stream open")).map(|l| l.split("file").nth(1).unwrap_or("").trim().to_string()).collect();
    let done: u64 = svc.torrents().iter().flat_map(|s| s.files.iter()).map(|f| f.done).sum();
    let files: Vec<(String, u64)> = svc.torrents().iter().flat_map(|s| s.files.iter()).filter(|f| f.done > 0).map(|f| (f.name.clone(), f.done)).collect();
    eprintln!("MEASURE {kind} moov_at_end={moov_at_end} file {size} bytes: length after {length:?} s, first picture after {frame:?} s; asked: {ranges:?}; on disk in all {done} bytes: {files:?}");
    svc.stop();
    seeder.halt();
    (length, frame)
}

#[test]
fn an_mp4_with_its_index_at_the_end_inside_a_pack_starts_quickly() {
    if !have_ffmpeg() {
        return;
    }
    let (length, frame) = run("mp4", "mp4", true);
    assert!(length.is_some_and(|s| s < 12.0), "length known after {length:?}");
    assert!(frame.is_some_and(|s| s < 12.0), "first picture after {frame:?}");
}

#[test]
fn an_mkv_inside_a_pack_starts_quickly() {
    if !have_ffmpeg() {
        return;
    }
    let (length, frame) = run("mkv", "mkv", false);
    assert!(length.is_some_and(|s| s < 12.0), "length known after {length:?}");
    assert!(frame.is_some_and(|s| s < 12.0), "first picture after {frame:?}");
}
