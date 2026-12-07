//! A by-hand probe, never run by `cargo test` (it is ignored and needs the internet). It plays
//! one freely licensed torrent through the engine the way the service does and records what the
//! stall looks like: how much of the file is there, how many sharers, and which parts the sharers
//! say they hold (read from the engine's own trace of the peers' messages).
//!
//!   PROBE_HASH=<40 hex> PROBE_SECS=120 PROBE_LOG=<file> cargo test -p holo-torrentio-service --test real_probe -- --ignored --nocapture

use std::{
    io::{SeekFrom, Write},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use holo_torrentio_engine::{Config, Engine};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

/// Keeps only the lines about what peers hold and whether they let us ask.
#[derive(Clone)]
struct Keep(Arc<Mutex<std::fs::File>>);
impl Write for Keep {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        let s = String::from_utf8_lossy(b);
        if s.contains("Bitfield") || s.contains("Have(") || s.contains("Choke") || s.contains("peer has") || s.contains("dropping") || s.contains("backoff") {
            self.0.lock().unwrap().write_all(b)?;
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Keep {
    type Writer = Keep;
    fn make_writer(&'a self) -> Keep {
        self.clone()
    }
}

#[test]
#[ignore]
fn probe_a_real_torrent() {
    let hash = std::env::var("PROBE_HASH").expect("PROBE_HASH");
    let secs: u64 = std::env::var("PROBE_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(120);
    let log = std::env::var("PROBE_LOG").expect("PROBE_LOG");
    let f = std::fs::File::create(&log).unwrap();
    tracing_subscriber::fmt()
        .with_env_filter("librqbit::peer_connection=trace,librqbit=debug")
        .with_ansi(false)
        .with_writer(Keep(Arc::new(Mutex::new(f))))
        .init();

    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("probe-{hash}"));
    let _ = std::fs::remove_dir_all(&dir);
    let cfg = Config { hash_folders: true, ..Config::new(dir.join("store"), dir.join("state")) };
    let engine = Arc::new(Engine::start(cfg).unwrap());
    let magnet = holo_torrentio_catalog::torrentio::magnet_plus(&hash, &[]);
    let t0 = Instant::now();
    let added = engine.add_magnet_within(&magnet, Duration::from_secs(90), true, &[]).expect("details");
    println!("details after {:?}: {}", t0.elapsed(), added.name);
    let st = engine.stats().into_iter().find(|s| s.id == added.id).unwrap();
    for (i, f) in st.files.iter().enumerate() {
        println!("file {i}: {} bytes  {}", f.size, f.name);
    }
    let file = engine.largest_video_file(added.id).expect("video file");
    engine.select_files(added.id, &[file]).unwrap();
    engine.resume(added.id).unwrap();
    // a player: reads the start, then the middle, then the end, each with its own stream
    let size = st.files[file].size;
    for (n, at) in [0, size / 2, size - 65_536].into_iter().enumerate() {
        let e = engine.clone();
        let id = added.id;
        std::thread::spawn(move || {
            let h = e.handle();
            h.block_on(async {
                let mut s = e.open_stream(id, file).await.unwrap();
                s.seek(SeekFrom::Start(at)).await.unwrap();
                let mut buf = vec![0u8; 65_536];
                let t = Instant::now();
                match s.read_exact(&mut buf).await {
                    Ok(_) => println!("reader {n} at {at}: first 64 KiB arrived after {:?}", t.elapsed()),
                    Err(e) => println!("reader {n}: {e}"),
                }
            });
        });
    }
    let end = Instant::now() + Duration::from_secs(secs);
    let mut last = 0;
    while Instant::now() < end {
        std::thread::sleep(Duration::from_secs(5));
        let s = engine.stats().into_iter().find(|s| s.id == added.id).unwrap();
        let done = s.files[file].done;
        println!("t={:>4}s state={} peers={} down={} B/s done={} (+{})", t0.elapsed().as_secs(), s.state, s.peers, s.down_bps, done, done - last);
        last = done;
        if done == size {
            break;
        }
    }
    let _ = std::io::stdout().flush();
    std::process::exit(0);
}
