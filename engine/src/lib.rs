//! The torrent engine: librqbit behind a small API for the add-on.
//!
//! It never ties itself to a network: on Android the whole torrent process
//! is tied to the VPN by the service (`bindProcessToNetwork`), because the
//! phone's kernel refuses SO_BINDTODEVICE to normal apps.

use std::{
    collections::HashSet,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::Context;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ConnectionOptions, CreateTorrentOptions, DhtSessionConfig,
    ListenerMode, ListenerOptions, ManagedTorrent, PeerConnectionOptions, Session, SessionOptions,
    SessionPersistenceConfig, TorrentStatsState,
    api::TorrentIdOrHash, dht::DhtPersistenceConfig, limits::LimitsConfig, spawn_utils::BlockingSpawner,
};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncSeek};
use tokio_util::sync::CancellationToken;

mod safe_names;

pub use safe_names::safe_name;
use librqbit::storage::StorageFactoryExt;

/// How the engine runs.
#[derive(Debug, Clone)]
pub struct Config {
    /// Where downloads are saved.
    pub folder: PathBuf,
    /// Where the engine remembers its torrents across restarts.
    pub state_dir: PathBuf,
    /// The port to listen on; 0 = any free one.
    pub port: u16,
    /// Bytes per second; 0 = no limit.
    pub down_limit: u32,
    pub up_limit: u32,
    /// Find people through the DHT network.
    pub dht: bool,
    /// Ask the torrents' trackers for people.
    pub trackers: bool,
    /// Keep each torrent in its own folder named for its hash, so two never share a file.
    pub hash_folders: bool,
}

impl Config {
    pub fn new(folder: PathBuf, state_dir: PathBuf) -> Self {
        Self { folder, state_dir, port: 0, down_limit: 0, up_limit: 0, dht: true, trackers: true, hash_folders: false }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Added {
    pub id: usize,
    pub info_hash: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileStat {
    pub name: String,
    /// Where it is on disk, from the download folder (names Android refuses are swapped for look-alikes).
    pub path: String,
    pub size: u64,
    pub done: u64,
    pub selected: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Stat {
    pub id: usize,
    pub info_hash: String,
    pub name: String,
    /// "initializing", "live", "paused" or "error".
    pub state: String,
    pub done: u64,
    pub total: u64,
    pub uploaded: u64,
    pub down_bps: u64,
    pub up_bps: u64,
    pub peers: u32,
    pub finished: bool,
    pub error: Option<String>,
    pub files: Vec<FileStat>,
}

pub struct Engine {
    rt: tokio::runtime::Runtime,
    session: Arc<Session>,
    folder: PathBuf,
    hash_folders: bool,
}

/// The error text of [Engine::add_magnet_within] when nobody sent the details in time.
pub const GAVE_UP: &str = "gave up waiting for the torrent's details";

/// The error text of [Engine::add_magnet_unless] when the caller no longer wants the torrent.
pub const CANCELLED: &str = "the wait was cancelled";

/// How long choosing files waits for a new torrent's check of the disk.
const INIT_WAIT: Duration = Duration::from_secs(120);

/// The most people one torrent connects to (or tries to) at the same time.
const PEER_LIMIT: usize = 512;

/// The same on Android, where the add-on lives inside the app and shares its limit on open files.
const PEER_LIMIT_ANDROID: usize = 200;

/// Never fewer than this, however low the limit on open files is.
const PEER_LIMIT_FLOOR: usize = 32;

/// What the library tries at once when the limit on open files is not known.
const PEER_LIMIT_UNKNOWN: usize = 128;

/// Files and sockets kept back for everything else the process opens (the interface, the disk, a player's reads).
const FILES_RESERVED: u64 = 256;

/// How many connection tries one torrent may have at once, from how many files the process may
/// open (`None` = not known). Every try holds a socket, and two titles can be live together, so
/// each gets half of what is left after [FILES_RESERVED].
pub fn connection_tries(open_files: Option<u64>, android: bool) -> usize {
    let cap = if android { PEER_LIMIT_ANDROID } else { PEER_LIMIT };
    let Some(files) = open_files else { return PEER_LIMIT_UNKNOWN.min(cap) };
    let share = (files.saturating_sub(FILES_RESERVED) / 2).min(cap as u64) as usize;
    share.max(PEER_LIMIT_FLOOR)
}

/// Raises the limit on open files as far as the system allows, and answers what it is now.
fn open_file_limit() -> Option<u64> {
    // Windows has no such limit on sockets
    if cfg!(windows) {
        return Some(u64::MAX);
    }
    librqbit::try_increase_nofile_limit().ok()
}

/// How long a try to connect to one person waits for an answer.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

fn limit(bps: u32) -> Option<NonZeroU32> {
    NonZeroU32::new(bps)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StartPlan {
    ipv4_only: bool,
    listen_port: Option<u16>,
    dht: bool,
    dht_port: Option<u16>,
}

fn start_plans(cfg: &Config) -> Vec<StartPlan> {
    let mut plans = vec![StartPlan {
        ipv4_only: false,
        listen_port: Some(cfg.port),
        dht: cfg.dht,
        dht_port: None,
    }];
    // If the requested listen port or the port persisted in dht.json is already in use,
    // retry dual-stack with fresh ephemeral ports before giving up IPv6.
    if cfg.dht || cfg.port != 0 {
        plans.push(StartPlan {
            ipv4_only: false,
            listen_port: Some(0),
            dht: cfg.dht,
            dht_port: cfg.dht.then_some(0),
        });
    }
    // Explicit IPv4-only listener + DHT (covers hosts/sandboxes where [::] dual-stack fails).
    plans.push(StartPlan {
        ipv4_only: true,
        listen_port: Some(0),
        dht: cfg.dht,
        dht_port: cfg.dht.then_some(0),
    });
    // Outbound-only without an inbound listener (covers firewalls/sandboxes blocking bind/listen).
    plans.push(StartPlan {
        ipv4_only: true,
        listen_port: None,
        dht: cfg.dht,
        dht_port: cfg.dht.then_some(0),
    });
    // Last resort when DHT UDP bind is also blocked: outbound-only via trackers.
    if cfg.dht {
        plans.push(StartPlan {
            ipv4_only: true,
            listen_port: None,
            dht: false,
            dht_port: None,
        });
    }
    plans
}

fn is_socket_startup_error(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        let msg = cause.to_string();
        msg.contains("error starting listeners")
            || msg.contains("error initializing persistent DHT")
            || msg.contains("error initializing DHT")
    })
}

fn build_session_opts(cfg: &Config, plan: StartPlan, peer_limit: usize, token: CancellationToken) -> SessionOptions {
    let listen = plan.listen_port.map(|port| {
        let listen_addr: SocketAddr = if plan.ipv4_only {
            (Ipv4Addr::UNSPECIFIED, port).into()
        } else {
            (Ipv6Addr::UNSPECIFIED, port).into()
        };
        ListenerOptions {
            mode: ListenerMode::TcpAndUtp,
            listen_addr,
            ipv4_only: plan.ipv4_only,
            ..Default::default()
        }
    });
    SessionOptions {
        dht: plan.dht.then(|| DhtSessionConfig {
            // Its own default lives under the home folder, which Android apps don't have
            persistence: Some(DhtPersistenceConfig {
                config_filename: Some(cfg.state_dir.join("dht.json")),
                ..Default::default()
            }),
            port: plan.dht_port,
            ..Default::default()
        }),
        persistence: Some(SessionPersistenceConfig::Json { folder: Some(cfg.state_dir.clone()) }),
        fastresume: true,
        disable_trackers: !cfg.trackers,
        // It announces on every local network on purpose, past any VPN: never wanted on a phone
        disable_local_service_discovery: true,
        listen,
        ipv4_only: plan.ipv4_only,
        cancellation_token: Some(token),
        // A tracker's list holds many addresses that never answer; each one holds a place until
        // its connect gives up. With the library's defaults (128 places, 10 s) the sharers that
        // do answer queue behind them for ten seconds.
        peer_limit: Some(peer_limit),
        connect: Some(ConnectionOptions {
            peer_opts: Some(PeerConnectionOptions { connect_timeout: Some(CONNECT_TIMEOUT), ..Default::default() }),
            ..Default::default()
        }),
        ratelimits: LimitsConfig { upload_bps: limit(cfg.up_limit), download_bps: limit(cfg.down_limit) },
        // Android refuses some characters torrent names often have
        default_storage_factory: Some(safe_names::SafeStorageFactory { root: cfg.folder.clone(), by_hash: cfg.hash_folders }.boxed()),
        ..Default::default()
    }
}

impl Engine {
    /// Starts the engine and brings back the torrents it had. Blocking.
    pub fn start(cfg: Config) -> anyhow::Result<Engine> {
        let plans = start_plans(&cfg);
        Self::start_with_plans(cfg, &plans)
    }

    fn start_with_plans(cfg: Config, plans: &[StartPlan]) -> anyhow::Result<Engine> {
        std::fs::create_dir_all(&cfg.folder).with_context(|| format!("can't create {}", cfg.folder.display()))?;
        std::fs::create_dir_all(&cfg.state_dir)?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("torrent")
            .enable_all()
            .build()?;
        let peer_limit = connection_tries(open_file_limit(), cfg!(target_os = "android"));
        let mut last_err: Option<anyhow::Error> = None;
        for (idx, &plan) in plans.iter().enumerate() {
            let token = CancellationToken::new();
            let opts = build_session_opts(&cfg, plan, peer_limit, token.clone());
            match rt.block_on(Session::new_with_opts(cfg.folder.clone(), opts)) {
                Ok(session) => {
                    return Ok(Engine { rt, session, folder: cfg.folder, hash_folders: cfg.hash_folders });
                }
                Err(e) => {
                    // Cancel any background socket tasks spawned before the later startup step failed.
                    token.cancel();
                    let can_retry = idx + 1 < plans.len() && is_socket_startup_error(&e);
                    if !can_retry {
                        return Err(e);
                    }
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no engine startup plans")))
    }

    /// The address people can reach this engine on, once listening.
    pub fn listen_addr(&self) -> Option<SocketAddr> {
        self.session.listen_addr().filter(|a| a.port() != 0)
    }

    /// The port people can reach this engine on, once listening.
    pub fn listen_port(&self) -> Option<u16> {
        self.listen_addr().map(|a| a.port())
    }

    fn add(&self, what: AddTorrent<'_>, opts: AddTorrentOptions) -> anyhow::Result<Added> {
        self.add_within(what, opts, None)
    }

    fn add_within(&self, what: AddTorrent<'_>, opts: AddTorrentOptions, limit: Option<Duration>) -> anyhow::Result<Added> {
        self.add_within_unless(what, opts, limit, &|| false)
    }

    /// As [add_within]; also gives up (error text [CANCELLED]) once [cancelled] says so, checked a few times a second.
    fn add_within_unless(&self, what: AddTorrent<'_>, opts: AddTorrentOptions, limit: Option<Duration>, cancelled: &(dyn Fn() -> bool + Sync)) -> anyhow::Result<Added> {
        // A magnet's lookup isn't tied to the engine's stop on its own: end it when the engine stops
        let stopped = self.session.cancellation_token().clone();
        let r = self.rt.block_on(async {
            let wait = async {
                match limit {
                    Some(l) => tokio::time::sleep(l).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                r = self.session.add_torrent(what, Some(opts)) => r,
                _ = stopped.cancelled() => Err(anyhow::anyhow!("the engine stopped")),
                _ = wait => Err(anyhow::anyhow!("{}", GAVE_UP)),
                _ = async { while !cancelled() { tokio::time::sleep(Duration::from_millis(200)).await } } => Err(anyhow::anyhow!("{}", CANCELLED)),
            }
        })?;
        let (id, h) = match r {
            AddTorrentResponse::Added(id, h) | AddTorrentResponse::AlreadyManaged(id, h) => (id, h),
            AddTorrentResponse::ListOnly(_) => anyhow::bail!("the torrent was only listed"),
        };
        Ok(Added { id, info_hash: h.info_hash().as_string(), name: name_of(&h) })
    }

    fn opts() -> AddTorrentOptions {
        // Picks up what was saved after a restart instead of starting over
        AddTorrentOptions { overwrite: true, ..Default::default() }
    }

    /// A magnet link. Blocks until the torrent's details arrive from other people.
    pub fn add_magnet(&self, uri: &str) -> anyhow::Result<Added> {
        self.add(AddTorrent::from_url(uri), Self::opts())
    }

    /// A magnet link, giving up after [limit] when nobody sends the torrent's details (the
    /// error text is [GAVE_UP]). [paused] adds it without starting the download, so files can
    /// be chosen first.
    /// [peers] are tried at once, besides whatever the DHT and trackers give.
    pub fn add_magnet_within(&self, uri: &str, limit: Duration, paused: bool, peers: &[SocketAddr]) -> anyhow::Result<Added> {
        self.add_magnet_unless(uri, limit, paused, peers, &|| false)
    }

    /// As [add_magnet_within], and the wait also ends (error text [CANCELLED]) when [cancelled] turns true.
    pub fn add_magnet_unless(&self, uri: &str, limit: Duration, paused: bool, peers: &[SocketAddr], cancelled: &(dyn Fn() -> bool + Sync)) -> anyhow::Result<Added> {
        let initial_peers = (!peers.is_empty()).then(|| peers.to_vec());
        self.add_within_unless(AddTorrent::from_url(uri), AddTorrentOptions { paused, initial_peers, ..Self::opts() }, Some(limit), cancelled)
    }

    /// A .torrent file's address. Fetched by the engine.
    pub fn add_url(&self, url: &str) -> anyhow::Result<Added> {
        self.add(AddTorrent::from_url(url), Self::opts())
    }

    /// A .torrent file's contents.
    pub fn add_bytes(&self, bytes: &[u8]) -> anyhow::Result<Added> {
        self.add(AddTorrent::from_bytes(bytes.to_vec()), Self::opts())
    }

    /// A .torrent file, also connecting straight to [peer].
    pub fn add_bytes_with_peer(&self, bytes: &[u8], peer: impl ToSocketAddrs) -> anyhow::Result<Added> {
        let peers = peer.to_socket_addrs()?.collect::<Vec<SocketAddr>>();
        self.add(AddTorrent::from_bytes(bytes.to_vec()), AddTorrentOptions { initial_peers: Some(peers), ..Self::opts() })
    }

    /// Like [add_bytes_with_peer], but paused, so files can be chosen first.
    pub fn add_bytes_with_peer_paused(&self, bytes: &[u8], peer: impl ToSocketAddrs) -> anyhow::Result<Added> {
        let peers = peer.to_socket_addrs()?.collect::<Vec<SocketAddr>>();
        self.add(
            AddTorrent::from_bytes(bytes.to_vec()),
            AddTorrentOptions { initial_peers: Some(peers), paused: true, ..Self::opts() },
        )
    }

    fn torrent(&self, id: usize) -> anyhow::Result<Arc<ManagedTorrent>> {
        self.session.get(TorrentIdOrHash::Id(id)).with_context(|| format!("no torrent {id}"))
    }

    /// The engine's runtime, for reading a stream from outside it.
    pub fn handle(&self) -> tokio::runtime::Handle {
        self.rt.handle().clone()
    }

    /// Opens file [file] of torrent [id] for reading while it downloads. Reading a part that
    /// has not arrived yet waits for it, and the engine fetches that part first. Each open
    /// stream holds one of the engine's eight blocking places until it is dropped.
    /// Call it on the engine's runtime (see [Engine::handle]). librqbit 9.1.0 does not export the
    /// `FileStream` type by name, so the answer is typed by what it can do.
    pub async fn open_stream(&self, id: usize, file: usize) -> anyhow::Result<impl AsyncRead + AsyncSeek + Unpin + Send + 'static> {
        let h = self.torrent(id)?;
        h.stream(file).await
    }

    /// The biggest video file of the torrent (by file type), or none when it has no video.
    pub fn largest_video_file(&self, id: usize) -> Option<usize> {
        const VIDEO: [&str; 10] = ["mkv", "mp4", "avi", "webm", "mov", "m4v", "ts", "wmv", "flv", "mpg"];
        let h = self.torrent(id).ok()?;
        h.with_metadata(|m| {
            m.file_infos
                .iter()
                .enumerate()
                .filter(|(_, f)| {
                    f.relative_filename
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| VIDEO.iter().any(|v| v.eq_ignore_ascii_case(e)))
                })
                .max_by_key(|(_, f)| f.len)
                .map(|(i, _)| i)
        })
        .ok()
        .flatten()
    }

    pub fn pause(&self, id: usize) -> anyhow::Result<()> {
        let h = self.torrent(id)?;
        self.rt.block_on(self.session.pause(&h))
    }

    pub fn resume(&self, id: usize) -> anyhow::Result<()> {
        let h = self.torrent(id)?;
        self.rt.block_on(self.session.unpause(&h))
    }

    /// The network came back: every torrent tries the sharers it lost again now instead of
    /// waiting out their back-off. Answers how many tries were queued.
    pub fn retry_peers_now(&self) -> usize {
        self.session.with_torrents(|it| it.filter_map(|(_, h)| h.live()).map(|l| l.retry_dead_peers_now()).sum())
    }

    /// Forgets a torrent; [delete_files] also removes what it downloaded.
    pub fn remove(&self, id: usize, delete_files: bool) -> anyhow::Result<()> {
        self.rt.block_on(self.session.delete(TorrentIdOrHash::Id(id), delete_files))
    }

    /// Downloads only these files of the torrent (indexes into [Stat::files]).
    pub fn select_files(&self, id: usize, files: &[usize]) -> anyhow::Result<()> {
        let h = self.torrent(id)?;
        let set: HashSet<usize> = files.iter().copied().collect();
        self.rt.block_on(async {
            // A just-added torrent first checks what is already on disk, and can't be changed until then
            tokio::time::timeout(INIT_WAIT, h.wait_until_initialized())
                .await
                .map_err(|_| anyhow::anyhow!("still checking the files already on disk, try again shortly"))??;
            self.session.update_only_files(&h, &set).await
        })
    }

    pub fn set_limits(&self, down: u32, up: u32) {
        self.session.ratelimits.set_download_bps(limit(down));
        self.session.ratelimits.set_upload_bps(limit(up));
    }

    /// The speed limits now in force, `(download, upload)` in bytes per second; 0 = none.
    pub fn limits(&self) -> (u32, u32) {
        let g = |l: Option<NonZeroU32>| l.map_or(0, NonZeroU32::get);
        (g(self.session.ratelimits.get_download_bps()), g(self.session.ratelimits.get_upload_bps()))
    }

    pub fn stats(&self) -> Vec<Stat> {
        let mut v = self.session.with_torrents(|it| it.map(|(id, h)| stat(&self.folder, self.hash_folders, id, h)).collect::<Vec<_>>());
        v.sort_by_key(|s| s.id);
        v
    }

    /// Stops every torrent and saves where each got to; the engine is unusable after.
    pub fn halt(&self) {
        self.rt.block_on(self.session.stop());
    }

    /// Like [halt], then ends the engine's threads.
    pub fn stop(self) {
        self.halt();
        self.rt.shutdown_timeout(Duration::from_secs(5));
    }
}

fn name_of(h: &ManagedTorrent) -> String {
    h.name().unwrap_or_else(|| h.info_hash().as_string())
}

fn stat(root: &Path, by_hash: bool, id: usize, h: &ManagedTorrent) -> Stat {
    let st = h.stats();
    let live = st.live.as_ref();
    let only = h.only_files().map(|v| v.into_iter().collect::<HashSet<_>>());
    let files = h
        .with_metadata(|m| {
            m.file_infos
                .iter()
                .enumerate()
                .map(|(i, f)| FileStat {
                    name: f.relative_filename.to_string_lossy().into_owned(),
                    path: safe_names::on_disk(root, &safe_names::torrent_folder(by_hash, &h.info_hash().as_string(), safe_names::folder_name(m)), &f.relative_filename)
                        .strip_prefix(root)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    size: f.len,
                    done: st.file_progress.get(i).copied().unwrap_or(0),
                    selected: only.as_ref().is_none_or(|o| o.contains(&i)),
                })
                .collect()
        })
        .unwrap_or_default();
    Stat {
        id,
        info_hash: h.info_hash().as_string(),
        name: name_of(h),
        state: match st.state {
            TorrentStatsState::Initializing { .. } => "initializing",
            TorrentStatsState::Live => "live",
            TorrentStatsState::Paused => "paused",
            TorrentStatsState::Error => "error",
        }
        .to_string(),
        done: st.progress_bytes,
        total: st.total_bytes,
        uploaded: st.uploaded_bytes,
        down_bps: live.map(|l| l.download_speed.as_bytes()).unwrap_or(0),
        up_bps: live.map(|l| l.upload_speed.as_bytes()).unwrap_or(0),
        peers: live.map(|l| l.snapshot.peer_stats.live).unwrap_or(0),
        finished: st.finished,
        error: st.error.clone(),
        files,
    }
}

/// A .torrent for a file or folder on disk (for tests and sharing).
pub fn create_torrent_for(path: &Path) -> anyhow::Result<Vec<u8>> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let r = rt.block_on(async {
        librqbit::create_torrent(
            path,
            CreateTorrentOptions { piece_length: Some(256 * 1024), ..Default::default() },
            &BlockingSpawner::new(1),
        )
        .await
    })?;
    Ok(r.as_bytes()?.to_vec())
}

/// A hand-made single-piece .torrent with one file at [path] (for tests).
pub fn torrent_with_path(path: &[&str], len: u64) -> Vec<u8> {
    fn s(out: &mut Vec<u8>, v: &[u8]) {
        out.extend_from_slice(format!("{}:", v.len()).as_bytes());
        out.extend_from_slice(v);
    }
    let mut b = b"d4:infod5:filesld6:lengthi".to_vec();
    b.extend_from_slice(format!("{len}e4:pathl").as_bytes());
    for p in path {
        s(&mut b, p.as_bytes());
    }
    b.extend_from_slice(b"eee4:name");
    s(&mut b, b"evil");
    b.extend_from_slice(format!("12:piece lengthi{len}e6:pieces").as_bytes());
    s(&mut b, &[0u8; 20]);
    b.extend_from_slice(b"ee");
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_tries_follow_what_the_process_may_open() {
        // (open-file limit, android, expected)
        let cases: [(Option<u64>, bool, usize); 10] = [
            (Some(1_048_576), false, 512),
            (Some(1_048_576), true, 200),
            (Some(4096), false, 512),
            (Some(1024), false, 384),
            (Some(1024), true, 200),
            (Some(512), false, 128),
            (Some(256), false, 32),
            (Some(0), true, 32),
            (None, false, 128),
            (None, true, 128),
        ];
        for (limit, android, want) in cases {
            assert_eq!(connection_tries(limit, android), want, "limit {limit:?}, android {android}");
        }
    }

    #[test]
    fn connection_tries_never_leave_the_floor_or_the_cap() {
        for limit in [0, 1, 255, 256, 300, 1000, 2000, 100_000, u64::MAX] {
            for android in [false, true] {
                let n = connection_tries(Some(limit), android);
                assert!((PEER_LIMIT_FLOOR..=if android { PEER_LIMIT_ANDROID } else { PEER_LIMIT }).contains(&n), "{limit} {android} {n}");
            }
        }
    }

    #[test]
    fn start_plans_escalate_from_dualstack_to_ipv4_and_outbound_only() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = Config::new(tmp.path().join("f"), tmp.path().join("s"));
        let plans = start_plans(&cfg);
        assert_eq!(
            plans,
            vec![
                StartPlan { ipv4_only: false, listen_port: Some(0), dht: true, dht_port: None },
                StartPlan { ipv4_only: false, listen_port: Some(0), dht: true, dht_port: Some(0) },
                StartPlan { ipv4_only: true, listen_port: Some(0), dht: true, dht_port: Some(0) },
                StartPlan { ipv4_only: true, listen_port: None, dht: true, dht_port: Some(0) },
                StartPlan { ipv4_only: true, listen_port: None, dht: false, dht_port: None },
            ]
        );

        let mut no_dht = cfg.clone();
        no_dht.dht = false;
        assert_eq!(
            start_plans(&no_dht),
            vec![
                StartPlan { ipv4_only: false, listen_port: Some(0), dht: false, dht_port: None },
                StartPlan { ipv4_only: true, listen_port: Some(0), dht: false, dht_port: None },
                StartPlan { ipv4_only: true, listen_port: None, dht: false, dht_port: None },
            ]
        );
    }

    #[test]
    fn socket_startup_error_classifier_skips_disk_errors() {
        let listen_err = anyhow::anyhow!("EAFNOSUPPORT").context("error starting listeners");
        let dht_err = anyhow::anyhow!("EADDRINUSE").context("error initializing persistent DHT");
        let disk_err = anyhow::anyhow!("permission denied").context("error initializing JsonSessionPersistenceStore");
        assert!(is_socket_startup_error(&listen_err));
        assert!(is_socket_startup_error(&dht_err));
        assert!(!is_socket_startup_error(&disk_err));
    }

    #[test]
    fn engine_recovers_when_requested_port_is_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let occupied = std::net::TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let busy_port = occupied.local_addr().unwrap().port();
        // Also occupy the IPv6 socket on the same port if dual-stack isn't already blocking it.
        let _occupied_v6 = std::net::TcpListener::bind((Ipv6Addr::UNSPECIFIED, busy_port)).ok();

        let mut cfg = Config::new(tmp.path().join("f"), tmp.path().join("s"));
        cfg.port = busy_port;
        cfg.dht = false;
        cfg.trackers = false;
        let engine = Engine::start(cfg).expect("engine should fall back to an ephemeral port");
        let got = engine.listen_port().expect("engine should be listening on a free port");
        assert_ne!(got, busy_port);
        engine.stop();
    }

    #[test]
    fn engine_recovers_when_stored_dht_port_is_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let occupied = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
        let busy_port = occupied.local_addr().unwrap().port();
        let _occupied_v6 = std::net::UdpSocket::bind((Ipv6Addr::UNSPECIFIED, busy_port)).ok();

        // Seed a minimal dht.json pointing at the occupied UDP port (as a previous run would leave).
        let id = "0000000000000000000000000000000000000001";
        let dht_json = format!(r#"{{"addr":"[::]:{busy_port}","table":{{"id":"{id}","buckets":[]}}}}"#);
        std::fs::write(state.join("dht.json"), dht_json).unwrap();

        let mut cfg = Config::new(tmp.path().join("f"), state);
        cfg.dht = true;
        cfg.trackers = false;
        let engine = Engine::start(cfg).expect("engine should recover with an ephemeral DHT port");
        assert!(engine.listen_port().is_some());
        engine.stop();
    }

    #[test]
    fn outbound_only_engine_downloads_from_ipv4_only_seeder() {
        let tmp = tempfile::tempdir().unwrap();
        let share = tmp.path().join("share");
        std::fs::create_dir_all(&share).unwrap();
        let payload: Vec<u8> = (0..128 * 1024).map(|i| (i % 251) as u8).collect();
        let file = share.join("clip.bin");
        std::fs::write(&file, &payload).unwrap();

        let mut seed_cfg = Config::new(share.clone(), tmp.path().join("seed-state"));
        seed_cfg.dht = false;
        seed_cfg.trackers = false;
        let seeder = Engine::start_with_plans(
            seed_cfg,
            &[StartPlan { ipv4_only: true, listen_port: Some(0), dht: false, dht_port: None }],
        )
        .expect("ipv4-only seeder starts");
        let seed_addr = seeder.listen_addr().expect("seeder listens");
        assert!(seed_addr.is_ipv4(), "expected IPv4 listener, got {seed_addr}");
        let torrent = create_torrent_for(&file).unwrap();
        let seed_added = seeder.add_bytes(&torrent).unwrap();
        let seed_deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < seed_deadline {
            if seeder.stats().into_iter().any(|s| s.id == seed_added.id && s.finished) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let down = tmp.path().join("down");
        let mut down_cfg = Config::new(down.clone(), tmp.path().join("down-state"));
        down_cfg.dht = false;
        down_cfg.trackers = false;
        let receiver = Engine::start_with_plans(
            down_cfg,
            &[StartPlan { ipv4_only: true, listen_port: None, dht: false, dht_port: None }],
        )
        .expect("outbound-only receiver starts");
        assert!(receiver.listen_addr().is_none(), "outbound-only engine should have no listener");

        let added = receiver.add_bytes_with_peer(&torrent, ("127.0.0.1", seed_addr.port())).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            if receiver.stats().into_iter().any(|s| s.id == added.id && s.finished) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let got = std::fs::read(down.join("clip.bin")).expect("downloaded file exists");
        assert_eq!(got, payload);
        receiver.stop();
        seeder.stop();
    }
}
