//! The add-on's one local http interface, started by the app (a program on computers, a
//! library on Android).

pub mod ffi;
pub mod routes;
pub mod settings;
pub mod store;
pub mod stream;

use std::{
    collections::HashMap,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use holo_torrentio_catalog::Client;
use holo_torrentio_engine::{Config, Engine};
use serde::Serialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use settings::Settings;
use store::Store;

/// Asks a catalogue or Torrentio address and answers its JSON. Blocking; the service calls it
/// from threads meant for waiting.
pub type Fetch = Arc<dyn Fn(&str) -> Result<Value, String> + Send + Sync>;

/// Knobs for tests; [Options::default] is what the app gets.
#[derive(Clone)]
pub struct Options {
    /// Where catalogue answers come from; none = the real sites.
    pub fetch: Option<Fetch>,
    /// How long with no open stream before every torrent is paused.
    pub idle: Duration,
    /// How long after the last video closed (and nothing is being resolved) the engine keeps running.
    pub grace: Duration,
    /// How long a request for a video waits while the connection is blocked before it is answered 409.
    pub block_wait: Duration,
    /// How long `resolve` waits for a torrent's details.
    pub resolve_wait: Duration,
    /// Look for people through the DHT and trackers; tests turn it off so they never leave this computer.
    pub network: bool,
    /// Peers a magnet tries straight away (none in the app; tests name their local seeder).
    pub magnet_peers: Vec<SocketAddr>,
    /// Pretend the disk has this many bytes free.
    pub free_space: Option<u64>,
    /// Like [free_space], asked each time (so deleting something can free room).
    pub free_fn: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
}

impl Default for Options {
    fn default() -> Self {
        Options { fetch: None, idle: Duration::from_secs(60), grace: ENGINE_GRACE, block_wait: Duration::from_secs(300), resolve_wait: Duration::from_secs(90), network: true, magnet_peers: Vec::new(), free_space: None, free_fn: None }
    }
}

/// The most streams one torrent keeps open for its players. A player that gives up on a request
/// often leaves it open, parked on a part nobody reads any more; each one holds one of the engine's
/// places (only eight) and a window of pieces to fetch. A newer request ends the oldest beyond this.
pub const MAX_STREAMS_PER_TORRENT: usize = 5;

/// How long the engine keeps running after the last video was closed, so the next episode starts warm.
pub const ENGINE_GRACE: Duration = Duration::from_secs(15);

/// The first line the program prints, and what the library start answers.
#[derive(Debug, Clone, Serialize)]
pub struct StartLine {
    pub port: u16,
    pub secret: String,
    pub version: String,
}

/// A fetch over the real client. [handle] is the runtime the client's calls run on.
pub fn client_fetch(client: Arc<Client>, handle: tokio::runtime::Handle) -> Fetch {
    Arc::new(move |url: &str| handle.block_on(client.get_json(url)))
}

/// How many versions' trackers are remembered between `videos` and `resolve`.
pub(crate) const REMEMBERED_ROWS: usize = 300;

/// Each recently listed version's own trackers, bounded to the newest [REMEMBERED_ROWS].
#[derive(Default)]
pub(crate) struct Trackers {
    map: HashMap<String, Vec<String>>,
    order: std::collections::VecDeque<String>,
    max: usize,
}

impl Trackers {
    pub fn with_max(max: usize) -> Trackers {
        Trackers { max, ..Default::default() }
    }
    pub fn remember(&mut self, hash: &str, sources: Vec<String>) {
        if self.map.insert(hash.to_string(), sources).is_none() {
            self.order.push_back(hash.to_string());
            while self.order.len() > self.max {
                if let Some(old) = self.order.pop_front() {
                    self.map.remove(&old);
                }
            }
        }
    }
    pub fn get(&self, hash: &str) -> Vec<String> {
        self.map.get(hash).cloned().unwrap_or_default()
    }
}

/// One title being played, from the `resolve` that began it.
#[derive(Clone)]
pub(crate) struct Play {
    pub started: Instant,
    /// The file chosen last.
    pub file: Option<usize>,
    /// Every file chosen in this run: a player may still be reading an earlier one.
    pub served: Vec<usize>,
    pub ready_ms: Option<u64>,
    pub error: Option<String>,
    /// Bytes of the chosen file seen at the last look, and when that number last grew (or the
    /// file was chosen): the age of the last byte that arrived.
    pub last_have: u64,
    pub last_byte: Instant,
}

pub(crate) struct Inner {
    pub data: PathBuf,
    pub fetch: Fetch,
    pub opts: Options,
    pub port: u16,
    pub secret: String,
    pub settings: Mutex<Settings>,
    pub store: Mutex<Store>,
    pub engine: Mutex<Option<Arc<Engine>>>,
    pub plays: Mutex<HashMap<String, Play>>,
    /// Open streams per torrent: what is playing is never deleted, and nothing is paused under it.
    pub open: Mutex<HashMap<String, usize>>,
    pub last_activity: Mutex<Instant>,
    pub paused_idle: AtomicBool,
    pub stop: CancellationToken,
    pub down: AtomicBool,
    /// The last magnet a resolve built (for tests).
    pub last_magnet: Mutex<Option<String>>,
    pub trackers: Mutex<Trackers>,
    /// The connection is metered (the app says so whenever the network changes).
    pub metered: AtomicBool,
    /// Torrents the metered block paused, to resume when it clears.
    pub blocked_paused: Mutex<Vec<String>>,
    /// Counts up each time an engine is taken away (a block, the grace time, a stop), so a read
    /// holding the old one knows to look for the new one.
    pub epoch: tokio::sync::watch::Sender<u64>,
    /// Resolves running now: the engine is not idle while one waits for a file list.
    pub resolving: std::sync::atomic::AtomicUsize,
    /// Counts up at each `close` call: the app says the player is gone, so streams open before it are over.
    pub closed: tokio::sync::watch::Sender<u64>,
    /// The same count, for blocking code that cannot await.
    pub close_count: std::sync::atomic::AtomicU64,
    /// Held while a change of the network state is being applied, so a request does not look at the
    /// engine halfway through its stopping or coming back.
    pub restoring: Mutex<()>,
    /// Each open stream's number, torrent and way to be ended, oldest first.
    pub stream_tokens: Mutex<Vec<(u64, String, CancellationToken)>>,
    pub next_stream: std::sync::atomic::AtomicU64,
}

static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Where the trace goes when it is on: `trace.log` in the data folder.
static SINK: Mutex<Option<std::fs::File>> = Mutex::new(None);

/// Turns the trace on when a file named `trace` sits in [data] (and off otherwise): lines then go to
/// `trace.log` beside it, starting afresh when the old one has grown big. Nothing else changes.
fn trace_switch(data: &std::path::Path) {
    let on = data.join("trace").exists();
    let file = on.then(|| {
        let log = data.join("trace.log");
        if std::fs::metadata(&log).map(|m| m.len() > 2_000_000).unwrap_or(false) {
            let _ = std::fs::remove_file(&log);
        }
        std::fs::OpenOptions::new().create(true).append(true).open(log).ok()
    });
    *SINK.lock().unwrap_or_else(|e| e.into_inner()) = file.flatten();
}

/// Whether the trace file is on now.
pub(crate) fn tracing() -> bool {
    SINK.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Sockets this process holds open (all of the add-on's, since the add-on is the process or its library); 0 where unknown.
pub(crate) fn sockets() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .map(|d| d.flatten().filter(|e| std::fs::read_link(e.path()).map(|l| l.to_string_lossy().starts_with("socket:")).unwrap_or(false)).count())
        .unwrap_or(0)
}

/// A line with the time since the add-on started, in the trace file when the switch is on, and on
/// standard error with HOLO_TIO_TRACE set. Only info-hashes, file indexes, byte ranges and counts
/// are ever written (never a sharer's address or a title). Silent otherwise.
pub(crate) fn trace(what: &str) {
    let ms = T0.get_or_init(Instant::now).elapsed().as_millis();
    {
        use std::io::Write;
        if let Some(f) = SINK.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = writeln!(f, "[+{ms} ms] {what}");
        }
    }
    if std::env::var_os("HOLO_TIO_TRACE").is_some() {
        eprintln!("[trace +{:>6} ms] {what}", ms);
    }
}

pub(crate) fn lk<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Inner {
    /// Streams open now, all torrents together.
    pub fn open_total(&self) -> usize {
        lk(&self.open).values().sum()
    }

    pub fn touch_activity(&self) {
        *lk(&self.last_activity) = Instant::now();
        self.paused_idle.store(false, Ordering::SeqCst);
    }

    /// A metered connection with mobile data not allowed: nothing may download.
    pub fn blocked(&self) -> bool {
        self.metered.load(Ordering::SeqCst) && !lk(&self.settings).mobile_data
    }

    /// While blocked, stops the whole engine (peer finding and listening port included, not only
    /// the torrents), remembering what was running. When not blocked, brings the engine back only if
    /// something was running when the block began. Blocking.
    pub fn apply_block(&self) {
        if self.blocked() {
            // Taking the slot waits for an engine start in flight to finish first.
            let Some(engine) = lk(&self.engine).take() else { return };
            {
                let mut paused = lk(&self.blocked_paused);
                for s in engine.stats() {
                    if s.state != "paused" && !paused.contains(&s.info_hash) {
                        paused.push(s.info_hash.clone());
                    }
                }
            }
            self.retire(engine);
        } else {
            let hashes = std::mem::take(&mut *lk(&self.blocked_paused));
            if hashes.is_empty() {
                return;
            }
            let Ok(engine) = self.start_engine(&hashes) else {
                // blocked again, or stopping: what was running stays remembered
                lk(&self.blocked_paused).extend(hashes);
                return;
            };
            // Only tests name sharers by hand; a restarted engine finds them again through the network.
            if !self.opts.magnet_peers.is_empty() {
                for h in &hashes {
                    let file = lk(&self.plays).get(h).and_then(|p| p.file);
                    if let (Some(s), Some(f)) = (engine.stats().into_iter().find(|s| &s.info_hash == h), file) {
                        let _ = engine.remove(s.id, false);
                        let _ = routes::do_resolve(self, h, f as i64);
                    }
                }
            }
            for s in engine.stats() {
                if s.state == "paused" && hashes.contains(&s.info_hash) {
                    trace(&format!("resume {}", s.info_hash));
                    let _ = engine.resume(s.id);
                }
            }
            self.touch_activity();
            if self.blocked() {
                // a block landed while resuming
                self.apply_block();
            }
        }
    }

    pub fn running_engine(&self) -> Option<Arc<Engine>> {
        lk(&self.engine).clone()
    }

    /// The engine, started now if this is the first need. Blocking.
    pub fn engine(&self) -> anyhow::Result<Arc<Engine>> {
        self.start_engine(&[])
    }

    /// Like [Inner::engine]; the torrents named in [keep_running] come back running, the rest paused.
    fn start_engine(&self, keep_running: &[String]) -> anyhow::Result<Arc<Engine>> {
        let mut slot = lk(&self.engine);
        if let Some(e) = slot.as_ref() {
            return Ok(e.clone());
        }
        if self.down.load(Ordering::SeqCst) {
            anyhow::bail!("The add-on is stopping");
        }
        // Checked here, under the slot's lock, right before the start: a block that lands after
        // the caller looked cannot be missed, because `apply_block` waits for this lock.
        if self.blocked() {
            anyhow::bail!("{BLOCKED}");
        }
        let mut cfg = Config::new(self.data.join("store"), self.data.join("state"));
        cfg.up_limit = lk(&self.settings).up_limit_bps;
        cfg.dht = self.opts.network;
        cfg.trackers = self.opts.network;
        cfg.hash_folders = true;
        trace("engine starting");
        let e = Arc::new(Engine::start(cfg)?);
        trace("engine started");
        // torrents brought back from the last run wait until a version is asked for
        for s in e.stats() {
            if !keep_running.contains(&s.info_hash) {
                let _ = e.pause(s.id);
            }
        }
        *slot = Some(e.clone());
        Ok(e)
    }

    /// Pauses every torrent: nobody can take anything from us any more.
    pub fn pause_all(&self) {
        let Some(engine) = self.running_engine() else { return };
        trace("pause all");
        for s in engine.stats() {
            if s.state != "paused" {
                let _ = engine.pause(s.id);
            }
        }
    }

    /// Saves, stops the engine and refuses new work. Blocking, and safe to call twice.
    pub fn shutdown(&self) {
        self.down.store(true, Ordering::SeqCst);
        if let Err(e) = lk(&self.store).save() {
            eprintln!("could not save store.json: {e}");
        }
        let engine = lk(&self.engine).take();
        if let Some(engine) = engine {
            self.retire(engine);
        }
    }

    /// Stops an engine already taken out of its slot, after telling the reads that hold it.
    fn retire(&self, engine: Arc<Engine>) {
        self.epoch.send_modify(|n| *n += 1);
        stop_engine(engine);
    }

    /// Stops the engine when nothing is being watched or resolved and the grace time has passed.
    /// Blocking. Answers whether it stopped one.
    pub fn stop_if_unwatched(&self, grace: Duration) -> bool {
        if !lk(&self.open).is_empty() || self.resolving.load(Ordering::SeqCst) > 0 || lk(&self.last_activity).elapsed() < grace {
            return false;
        }
        let mut slot = lk(&self.engine);
        // looked at again under the lock: a pick may have just started
        if slot.is_none() || !lk(&self.open).is_empty() || self.resolving.load(Ordering::SeqCst) > 0 {
            return false;
        }
        let engine = slot.take().expect("checked");
        drop(slot);
        self.retire(engine);
        true
    }
}

/// Text of the error `Inner::engine` gives while blocked.
pub(crate) const BLOCKED: &str = "mobile data is not allowed";

/// Stops an engine taken out of its slot. Blocking.
fn stop_engine(engine: Arc<Engine>) {
    // The engine owns a runtime, which must not be dropped from inside another one.
    let _ = std::thread::spawn(move || {
        trace(&format!("engine stopping, sockets {}", sockets()));
        match Arc::try_unwrap(engine) {
            Ok(e) => e.stop(),
            // someone still holds it: stop the torrents; the last holder frees the rest
            Err(e) => {
                trace("engine still held: halting only");
                e.halt()
            }
        }
        trace(&format!("engine stopped, sockets {}", sockets()));
    })
    .join();
}

/// The running add-on.
pub struct Service {
    pub(crate) inner: Arc<Inner>,
    rt: Option<tokio::runtime::Runtime>,
}

impl Service {
    /// Starts on a free port of this computer only, with the real catalogue sites.
    pub fn start(data: PathBuf) -> anyhow::Result<(Service, StartLine)> {
        Self::start_with(data, Options::default())
    }

    /// Test hook: catalogue answers come from [fetch].
    pub fn start_with_fetch(data: PathBuf, fetch: Fetch) -> anyhow::Result<(Service, StartLine)> {
        Self::start_with(data, Options { fetch: Some(fetch), ..Options::default() })
    }

    pub fn start_with(data: PathBuf, opts: Options) -> anyhow::Result<(Service, StartLine)> {
        T0.get_or_init(Instant::now);
        std::fs::create_dir_all(&data)?;
        trace_switch(&data);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("holo-torrentio").enable_all().build()?;
        let fetch = match opts.fetch.clone() {
            Some(f) => f,
            None => {
                let client = Client::new().map_err(anyhow::Error::msg)?;
                client_fetch(Arc::new(client), rt.handle().clone())
            }
        };
        let mut raw = [0u8; 16];
        getrandom::fill(&mut raw).map_err(|e| anyhow::anyhow!("no random numbers for the secret: {e}"))?;
        let secret: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        // bound without block_on, so starting also works from inside another runtime
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        std_listener.set_nonblocking(true)?;
        let listener = {
            let _guard = rt.enter();
            tokio::net::TcpListener::from_std(std_listener)?
        };
        let addr: SocketAddr = listener.local_addr()?;
        let inner = Arc::new(Inner {
            data: data.clone(),
            fetch,
            port: addr.port(),
            secret: secret.clone(),
            settings: Mutex::new(Settings::load(&data)),
            store: Mutex::new(Store::load(&data)),
            engine: Mutex::new(None),
            plays: Mutex::new(HashMap::new()),
            open: Mutex::new(HashMap::new()),
            last_activity: Mutex::new(Instant::now()),
            paused_idle: AtomicBool::new(false),
            stop: CancellationToken::new(),
            down: AtomicBool::new(false),
            last_magnet: Mutex::new(None),
            trackers: Mutex::new(Trackers::with_max(REMEMBERED_ROWS)),
            metered: AtomicBool::new(false),
            blocked_paused: Mutex::new(Vec::new()),
            epoch: tokio::sync::watch::channel(0).0,
            resolving: std::sync::atomic::AtomicUsize::new(0),
            closed: tokio::sync::watch::channel(0).0,
            close_count: std::sync::atomic::AtomicU64::new(0),
            restoring: Mutex::new(()),
            stream_tokens: Mutex::new(Vec::new()),
            next_stream: std::sync::atomic::AtomicU64::new(0),
            opts,
        });
        let app = routes::router(inner.clone());
        let token = inner.stop.clone();
        rt.spawn(async move {
            let _ = axum::serve(listener, app).with_graceful_shutdown(token.cancelled_owned()).await;
        });
        rt.spawn(routes::idle_watch(inner.clone()));
        trace("service answers");
        let line = StartLine { port: addr.port(), secret, version: env!("CARGO_PKG_VERSION").to_string() };
        Ok((Service { inner, rt: Some(rt) }, line))
    }

    /// Blocks until a `POST stop` (or [Service::stop_signal]) asks to end.
    pub fn wait_for_stop(&self) {
        if let Some(rt) = &self.rt {
            rt.block_on(self.inner.stop.cancelled());
        }
    }

    /// Asks the service to end; the owner then calls [Service::stop].
    pub fn stop_signal(&self) -> CancellationToken {
        self.inner.stop.clone()
    }

    /// Saves, stops the engine, closes the port and ends every thread.
    pub fn stop(mut self) {
        self.end();
    }

    fn end(&mut self) {
        let Some(rt) = self.rt.take() else { return };
        trace("service stopping");
        let inner = self.inner.clone();
        // From a plain thread, so it also works when the caller is inside a runtime.
        let _ = std::thread::spawn(move || {
            inner.shutdown();
            inner.stop.cancel();
            rt.shutdown_timeout(Duration::from_secs(5));
            trace("service stopped");
            *SINK.lock().unwrap_or_else(|e| e.into_inner()) = None;
        })
        .join();
    }

    /// Test hook: adds a .torrent (without starting its download) and connects to [peer].
    /// Answers its hash. Starts the engine if needed.
    pub fn add_local(&self, torrent: &[u8], peer: SocketAddr) -> String {
        let engine = self.inner.engine().expect("engine");
        let added = engine.add_bytes_with_peer_paused(torrent, peer).expect("add");
        added.info_hash
    }

    /// Test hook: what the engine holds now (empty before it has started).
    pub fn torrents(&self) -> Vec<holo_torrentio_engine::Stat> {
        self.inner.running_engine().map(|e| e.stats()).unwrap_or_default()
    }

    /// Test hook: the last magnet link a resolve built.
    pub fn last_magnet(&self) -> Option<String> {
        lk(&self.inner.last_magnet).clone()
    }

    /// Test hook: how many streams are open now, all torrents together.
    pub fn open_streams(&self) -> usize {
        lk(&self.inner.open).values().sum()
    }

    /// Test hook: the engine, if started.
    pub fn engine(&self) -> Option<Arc<Engine>> {
        self.inner.running_engine()
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_rows_are_remembered() {
        let mut t = Trackers::with_max(3);
        for n in 0..5 {
            t.remember(&format!("h{n}"), vec![format!("tracker:{n}")]);
        }
        assert!(t.get("h0").is_empty() && t.get("h1").is_empty());
        assert_eq!(t.get("h4"), vec!["tracker:4".to_string()]);
        assert_eq!(t.map.len(), 3);
        // listing a row again updates it without pushing others out
        t.remember("h4", vec!["tracker:x".to_string()]);
        assert_eq!(t.get("h2"), vec!["tracker:2".to_string()]);
        assert_eq!(t.get("h4"), vec!["tracker:x".to_string()]);
    }

    #[test]
    fn the_engine_will_not_start_while_blocked_however_late_the_block_arrives() {
        // models the race: the caller saw "not blocked", then a metered /network call landed
        let dir = tempfile::tempdir().unwrap();
        let (svc, _) = Service::start_with(dir.path().to_path_buf(), Options { network: false, ..Options::default() }).unwrap();
        svc.inner.metered.store(true, Ordering::SeqCst);
        assert!(svc.inner.engine().is_err(), "a blocked add-on must not start the engine");
        assert!(svc.engine().is_none());
        svc.inner.metered.store(false, Ordering::SeqCst);
        assert!(svc.inner.engine().is_ok());
        svc.stop();
    }
}
