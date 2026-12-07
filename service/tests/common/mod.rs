//! Shared by the interface tests: fixtures behind a fake catalogue, and a tiny http helper.
#![allow(dead_code)]

use std::{
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use holo_torrentio_engine::{Config, Engine};

use holo_torrentio_service::{Fetch, Options, Service, StartLine};
use serde_json::Value;

pub fn fixture(name: &str) -> Value {
    let path = format!("{}/../catalog/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

pub fn fixture_name(url: &str) -> Option<&'static str> {
    Some(match url {
        "https://anime-kitsu.strem.fun/catalog/anime/kitsu-anime-popular.json" => "kitsu_popular_1.json",
        "https://anime-kitsu.strem.fun/catalog/anime/kitsu-anime-popular/skip=20.json" => "kitsu_popular_2.json",
        "https://anime-kitsu.strem.fun/catalog/anime/kitsu-anime-airing.json" => "kitsu_airing.json",
        "https://anime-kitsu.strem.fun/catalog/anime/kitsu-anime-list/search=frieren.json" => "kitsu_search_frieren.json",
        "https://anime-kitsu.strem.fun/meta/anime/kitsu:46474.json" => "kitsu_meta_46474.json",
        "https://anime-kitsu.strem.fun/meta/anime/kitsu:11614.json" => "kitsu_meta_11614.json",
        "https://v3-cinemeta.strem.io/catalog/movie/top.json" => "cinemeta_movie_top_1.json",
        "https://v3-cinemeta.strem.io/catalog/movie/top/skip=50.json" => "cinemeta_movie_top_2.json",
        "https://v3-cinemeta.strem.io/catalog/movie/year.json" => "cinemeta_movie_year.json",
        "https://v3-cinemeta.strem.io/catalog/series/top.json" => "cinemeta_series_top_1.json",
        "https://v3-cinemeta.strem.io/catalog/movie/top/search=big%20buck%20bunny.json" => "cinemeta_movie_search_bbb.json",
        "https://v3-cinemeta.strem.io/catalog/movie/year/search=big%20buck%20bunny.json" => "cinemeta_movie_year_search_bbb.json",
        "https://v3-cinemeta.strem.io/catalog/movie/top/search=sintel.json" => "cinemeta_movie_search_sintel.json",
        "https://v3-cinemeta.strem.io/catalog/movie/year/search=sintel.json" => "cinemeta_movie_year_search_sintel.json",
        "https://v3-cinemeta.strem.io/meta/series/tt0903747.json" => "cinemeta_meta_tt0903747.json",
        "https://v3-cinemeta.strem.io/meta/movie/tt1254207.json" => "cinemeta_meta_tt1254207.json",
        "https://v3-cinemeta.strem.io/meta/movie/tt1727587.json" => "cinemeta_meta_tt1727587.json",
        u if u.ends_with("/stream/series/tt0903747:2:5.json") => "torrentio_series_tt0903747_2_5.json",
        u if u.ends_with("/stream/movie/tt1727587.json") => "torrentio_movie_tt1727587.json",
        u if u.ends_with("/stream/series/kitsu:46474:1.json") => "torrentio_series_kitsu_46474_1.json",
        u if u.ends_with("/stream/movie/tt1254207.json") => "torrentio_movie_tt1254207.json",
        _ => return None,
    })
}

/// Answers the catalogue addresses from the recorded fixtures and remembers what was asked.
pub fn fixture_fetch() -> (Fetch, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let fetch: Fetch = Arc::new(move |url: &str| {
        log.lock().unwrap().push(url.to_string());
        let Some(name) = fixture_name(url) else { return Err(format!("no fixture for {url}")) };
        Ok(fixture(name))
    });
    (fetch, asked)
}

pub struct Running {
    pub svc: Service,
    pub line: StartLine,
    pub dir: tempfile::TempDir,
    pub asked: Arc<Mutex<Vec<String>>>,
}

impl Running {
    pub fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{}{}", self.line.port, self.line.secret, path)
    }
}

pub fn start_fixtures() -> Running {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (fetch, asked) = fixture_fetch();
    let (svc, line) = Service::start_with(dir.path().to_path_buf(), Options { fetch: Some(fetch), network: false, ..Options::default() }).unwrap();
    Running { svc, line, dir, asked }
}

pub async fn get(url: &str) -> (u16, String) {
    let r = reqwest::get(url).await.unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

pub async fn post(url: &str, body: &str) -> (u16, String) {
    let r = reqwest::Client::new().post(url).header("content-type", "application/json").body(body.to_string()).send().await.unwrap();
    (r.status().as_u16(), r.text().await.unwrap())
}

pub fn json(s: &str) -> Value {
    serde_json::from_str(s).unwrap_or_else(|_| panic!("not json: {s}"))
}

pub fn tmp() -> tempfile::TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

pub fn engine_config(folder: &Path, state: &Path, down: u32) -> Config {
    Config { folder: folder.to_path_buf(), state_dir: state.to_path_buf(), port: 0, down_limit: down, up_limit: 0, dht: false, trackers: false, hash_folders: false }
}

pub fn wait_until(secs: u64, what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "gave up after {secs} s waiting for: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A seeder sharing a folder of files.
pub struct Seeded {
    pub engine: Engine,
    pub torrent: Vec<u8>,
    pub addr: SocketAddr,
    pub folder: String,
    pub files: Vec<(String, Vec<u8>)>,
}

/// `folder` holds [files] (name, length); `salt` makes this torrent's bytes differ from another's.
pub fn seed(tmp: &Path, folder: &str, files: &[(&str, usize)], salt: u8) -> Seeded {
    let share = tmp.join(format!("share-{folder}"));
    let dir = share.join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    let mut made = Vec::new();
    for (name, len) in files {
        let data: Vec<u8> = (0..*len).map(|i| (((i * 31 + i / 7) % 251) as u8) ^ salt).collect();
        std::fs::write(dir.join(name), &data).unwrap();
        made.push((name.to_string(), data));
    }
    // one file is shared as itself, several as a folder
    let (torrent, root) = match files {
        [(name, _)] => (holo_torrentio_engine::create_torrent_for(&dir.join(name)).unwrap(), dir.clone()),
        _ => (holo_torrentio_engine::create_torrent_for(&dir).unwrap(), share.clone()),
    };
    let engine = Engine::start(engine_config(&root, &tmp.join(format!("seed-state-{folder}")), 0)).unwrap();
    let added = engine.add_bytes(&torrent).unwrap();
    wait_until(90, "the seeder to check its files", || engine.stats().iter().any(|s| s.id == added.id && s.finished));
    let addr = SocketAddr::from(([127, 0, 0, 1], engine.listen_port().expect("seeder port")));
    Seeded { engine, torrent, addr, folder: folder.to_string(), files: made }
}

/// The place of a file in the torrent (the torrent decides the order, not us).
pub fn idx(s: &Seeded, name: &str) -> usize {
    s.engine.stats()[0].files.iter().position(|f| f.name.ends_with(name)).expect("file in torrent")
}

pub fn data<'a>(s: &'a Seeded, name: &str) -> &'a [u8] {
    &s.files.iter().find(|(n, _)| n == name).expect("file").1
}

pub struct Api {
    pub rt: tokio::runtime::Runtime,
    pub base: String,
    pub client: reqwest::Client,
}

impl Api {
    pub fn new(line: &StartLine) -> Api {
        Api {
            rt: tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap(),
            base: format!("http://127.0.0.1:{}/{}", line.port, line.secret),
            client: reqwest::Client::builder().pool_max_idle_per_host(0).build().unwrap(),
        }
    }
    pub fn get(&self, path: &str) -> (u16, Value) {
        self.rt.block_on(async {
            let r = self.client.get(format!("{}{path}", self.base)).send().await.unwrap();
            let s = r.status().as_u16();
            let t = r.text().await.unwrap();
            (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
        })
    }
    pub fn post(&self, path: &str, body: &str) -> (u16, Value) {
        self.rt.block_on(async {
            let r = self.client.post(format!("{}{path}", self.base)).body(body.to_string()).send().await.unwrap();
            let s = r.status().as_u16();
            let t = r.text().await.unwrap();
            (s, serde_json::from_str(&t).unwrap_or(Value::String(t)))
        })
    }
    pub fn resolve(&self, hash: &str, file: i64) -> (u16, Value) {
        self.post("/resolve", &format!(r#"{{"token":"tio|{hash}|{file}"}}"#))
    }
    /// Starts a request for a full url; the answer's body is not read yet.
    pub fn open(&self, url: &str, range: Option<&str>) -> reqwest::Response {
        self.rt.block_on(async {
            let mut r = self.client.get(url);
            if let Some(range) = range {
                r = r.header("Range", range);
            }
            r.send().await.unwrap()
        })
    }
    pub fn body(&self, resp: reqwest::Response) -> Vec<u8> {
        self.rt.block_on(async { resp.bytes().await.unwrap().to_vec() })
    }
    pub fn stats(&self, hash: &str) -> Value {
        let (s, v) = self.get(&format!("/stats?hash={hash}"));
        assert_eq!(s, 200, "{v}");
        v
    }
}

pub fn options() -> Options {
    let (fetch, _) = fixture_fetch();
    Options { fetch: Some(fetch), network: false, ..Options::default() }
}

pub fn start(dir: &Path, opts: Options) -> (Service, StartLine, Api) {
    let (svc, line) = Service::start_with(dir.to_path_buf(), opts).unwrap();
    let api = Api::new(&line);
    (svc, line, api)
}

pub const MB30: usize = 30_000_000;

pub fn two_files(t: &Path) -> Seeded {
    seed(t, "pack", &[("a.mkv", MB30), ("b.mkv", MB30)], 0)
}

pub fn file_done(svc: &Service, hash: &str, index: usize) -> (u64, u64) {
    let s = svc.torrents().into_iter().find(|s| s.info_hash == hash).expect("torrent");
    (s.files[index].done, s.files[index].size)
}


pub fn hash_of(s: &Seeded) -> String {
    s.engine.stats()[0].info_hash.clone()
}

/// Bytes really taken on disk below [dir] (not the length of sparse files).
#[cfg(unix)]
pub fn disk_used(dir: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let mut total = 0;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            total += if m.is_dir() { disk_used(&e.path()) } else { m.blocks() * 512 };
        }
    }
    total
}

/// Reads a whole file through the add-on and waits until it is complete on disk.
pub fn play_all(api: &Api, svc: &Service, hash: &str, index: usize, url: &str, expect: &[u8]) {
    assert!(api.body(api.open(url, None)) == expect, "bytes differ");
    wait_until(30, "the file complete on disk", || {
        let s = svc.torrents().into_iter().find(|s| s.info_hash == hash).unwrap();
        s.files[index].done == s.files[index].size
    });
}


/// A loopback relay in front of [target] that can be cut and restored: while cut it refuses new
/// connections and drops the ones it has, like a network that went away. Needs no privileges.
pub struct Relay {
    pub addr: SocketAddr,
    up: Arc<std::sync::atomic::AtomicBool>,
    conns: Arc<Mutex<Vec<std::net::TcpStream>>>,
}

impl Relay {
    pub fn new(target: SocketAddr) -> Relay {
        use std::sync::atomic::{AtomicBool, Ordering};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let up = Arc::new(AtomicBool::new(true));
        let conns: Arc<Mutex<Vec<std::net::TcpStream>>> = Arc::new(Mutex::new(Vec::new()));
        let (u, c) = (up.clone(), conns.clone());
        std::thread::spawn(move || {
            for inc in l.incoming() {
                let Ok(client) = inc else { continue };
                if !u.load(Ordering::SeqCst) {
                    drop(client);
                    continue;
                }
                let Ok(server) = std::net::TcpStream::connect(target) else { continue };
                {
                    let mut g = c.lock().unwrap();
                    g.push(client.try_clone().unwrap());
                    g.push(server.try_clone().unwrap());
                }
                for (mut a, mut b) in [(client.try_clone().unwrap(), server.try_clone().unwrap()), (server, client)] {
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut a, &mut b);
                        let _ = a.shutdown(std::net::Shutdown::Both);
                        let _ = b.shutdown(std::net::Shutdown::Both);
                    });
                }
            }
        });
        Relay { addr, up, conns }
    }
    pub fn cut(&self) {
        self.up.store(false, std::sync::atomic::Ordering::SeqCst);
        for s in self.conns.lock().unwrap().drain(..) {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
    pub fn restore(&self) {
        self.up.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}
