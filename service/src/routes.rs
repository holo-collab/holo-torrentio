//! The routes of the local interface. Everything lives under `/{secret}`; any other path
//! answers 404 with an empty body.

use std::{
    collections::HashMap,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
    routing::{get, post},
};
use futures_util::StreamExt;
use holo_torrentio_catalog::{Feed, cinemeta, kitsu, shape::percent_encode, torrentio};
use holo_torrentio_engine::{CANCELLED, Engine, GAVE_UP};
use serde_json::{Value, json};

use crate::{
    Inner, Play, lk, sockets, trace, tracing,
    settings::{Change, Settings},
    store::{self, to_evict},
    stream::serve_file,
};

/// The id of the anime catalogue (Kitsu); films and series come with their own tasks.
pub const TORRENTIO_ANIME: i64 = 7_340_000_001;
pub const TORRENTIO_FILMS: i64 = 7_340_000_002;
pub const TORRENTIO_SERIES: i64 = 7_340_000_003;

/// A version counts as ready once this much of its file is on disk (or all of it, if smaller).
pub const READY_BYTES: u64 = 2_000_000;

type S = State<Arc<Inner>>;

pub(crate) fn router(inner: Arc<Inner>) -> Router {
    let api = Router::new()
        .route("/feed", get(feed))
        .route("/details", get(details))
        .route("/episodes", get(episodes))
        .route("/videos", get(videos))
        .route("/resolve", post(resolve))
        .route("/stream/{hash}/{file}/{name}", get(stream))
        .route("/stats", get(stats))
        .route("/settings", get(settings_get).post(settings_post))
        .route("/network", post(network))
        .route("/warmup", post(warmup))
        .route("/close", post(close))
        .route("/stop", post(stop))
        .fallback(not_found)
        .with_state(inner.clone());
    Router::new().nest(&format!("/{}", inner.secret), api).fallback(not_found)
}

async fn not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}

fn err(status: StatusCode, message: &str) -> Response {
    let mut r = Response::new(Body::from(json!({ "error": message }).to_string()));
    *r.status_mut() = status;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

fn ok(v: Value) -> Response {
    let mut r = Response::new(Body::from(v.to_string()));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

const SOMETHING_WRONG: &str = "Something went wrong inside the add-on. Try again.";

/// Runs [f] on a thread meant for waiting.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Response> {
    tokio::task::spawn_blocking(f).await.map_err(|_| err(StatusCode::INTERNAL_SERVER_ERROR, SOMETHING_WRONG))
}

async fn fetch(i: &Arc<Inner>, url: String) -> Result<Value, Response> {
    let f = i.fetch.clone();
    blocking(move || f(&url)).await?.map_err(|e| err(StatusCode::BAD_GATEWAY, &e))
}

/// Which site a source's titles come from.
#[derive(Clone, Copy, PartialEq)]
enum Catalogue {
    Anime,
    Films,
    Series,
}

impl Catalogue {
    /// The Cinemeta type, for the two that use it.
    fn cinemeta(self) -> Option<cinemeta::Type> {
        match self {
            Catalogue::Anime => None,
            Catalogue::Films => Some(cinemeta::Type::Movie),
            Catalogue::Series => Some(cinemeta::Type::Series),
        }
    }
}

/// The three catalogues: anime (Kitsu), films and series (Cinemeta).
fn check_source(q: &HashMap<String, String>) -> Result<(i64, Catalogue), Response> {
    let source: i64 = q
        .get("source")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "The request names no catalogue."))?;
    let which = match source {
        TORRENTIO_ANIME => Catalogue::Anime,
        TORRENTIO_FILMS => Catalogue::Films,
        TORRENTIO_SERIES => Catalogue::Series,
        _ => return Err(err(StatusCode::NOT_FOUND, "This catalogue is not available in this version of the add-on.")),
    };
    Ok((source, which))
}

fn param<'a>(q: &'a HashMap<String, String>, name: &str) -> Result<&'a str, Response> {
    q.get(name).map(String::as_str).filter(|s| !s.is_empty()).ok_or_else(|| err(StatusCode::BAD_REQUEST, "The request is missing something."))
}

async fn feed(State(i): S, Query(q): Query<HashMap<String, String>>) -> Response {
    let (source, which) = match check_source(&q) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let page: u32 = q.get("page").and_then(|p| p.parse().ok()).unwrap_or(1).max(1);
    let feed = match q.get("kind").map(String::as_str) {
        Some("popular") => Feed::Popular,
        Some("latest") => Feed::Latest,
        Some("search") => match q.get("query").map(|s| s.trim()).filter(|s| !s.is_empty()) {
            Some(text) => Feed::Search(text.to_string()),
            None => return err(StatusCode::BAD_REQUEST, "Type something to search for."),
        },
        _ => return err(StatusCode::BAD_REQUEST, "That kind of list does not exist."),
    };
    let Some(t) = which.cinemeta() else {
        return match fetch(&i, kitsu::feed_url(&feed, page)).await {
            Ok(json) => {
                let (items, more) = kitsu::items(&json, source);
                ok(json!({ "items": items, "more": more }))
            }
            Err(e) => e,
        };
    };
    if let Feed::Search(text) = &feed {
        // The first page also asks the wider list, which has the short films the top list leaves
        // out. One failing is fine while the other answers.
        let top = fetch(&i, cinemeta::feed_url(t, &feed, page)).await;
        let wide = if page == 1 { Some(fetch(&i, cinemeta::wide_search_url(t, text)).await) } else { None };
        let empty = json!({ "metas": [] });
        return match (top, wide) {
            (Err(e), None | Some(Err(_))) => e,
            (top, wide) => {
                let a = top.unwrap_or_else(|_| empty.clone());
                let b = wide.and_then(Result::ok).unwrap_or(empty);
                let (items, more) = cinemeta::search_items(&a, &b, source, text);
                ok(json!({ "items": items, "more": more }))
            }
        };
    }
    match fetch(&i, cinemeta::feed_url(t, &feed, page)).await {
        Ok(json) => {
            let (items, more) = cinemeta::items(&json, source);
            ok(json!({ "items": items, "more": more }))
        }
        Err(e) => e,
    }
}

/// The `/meta` answer of a title, or the response that says why not.
async fn meta(i: &Arc<Inner>, q: &HashMap<String, String>) -> Result<(i64, Catalogue, Value), Response> {
    let (source, which) = check_source(q)?;
    let id = param(q, "url")?;
    let url = match which.cinemeta() {
        None => kitsu::meta_url(id),
        Some(t) => cinemeta::meta_url(t, id),
    }
    .map_err(|e| err(StatusCode::BAD_REQUEST, &e))?;
    let json = fetch(i, url).await?;
    if json.get("meta").and_then(|m| m.get("id")).and_then(Value::as_str).is_none() {
        return Err(err(StatusCode::NOT_FOUND, "That title was not found."));
    }
    Ok((source, which, json))
}

async fn details(State(i): S, Query(q): Query<HashMap<String, String>>) -> Response {
    match meta(&i, &q).await {
        Ok((source, Catalogue::Anime, json)) => ok(kitsu::details(&json, source)),
        Ok((source, _, json)) => ok(cinemeta::details(&json, source)),
        Err(e) => e,
    }
}

async fn episodes(State(i): S, Query(q): Query<HashMap<String, String>>) -> Response {
    match meta(&i, &q).await {
        Ok((_, which, json)) => ok(Value::Array(match which.cinemeta() {
            None => kitsu::episodes(&json),
            Some(t) => cinemeta::episodes(&json, t),
        })),
        Err(e) => e,
    }
}

/// `series/kitsu:46474:1` or `movie/kitsu:11614`; nothing that could change the address.
fn episode_ok(url: &str) -> bool {
    let Some((kind, id)) = url.split_once('/') else { return false };
    matches!(kind, "series" | "movie")
        && !id.is_empty()
        && !id.contains("..")
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.'))
}

async fn videos(State(i): S, Query(q): Query<HashMap<String, String>>) -> Response {
    if let Err(e) = check_source(&q) {
        return e;
    }
    let url = match param(&q, "url") {
        Ok(u) if episode_ok(u) => u.to_string(),
        Ok(_) => return err(StatusCode::BAD_REQUEST, "That episode is not one the add-on knows."),
        Err(e) => return e,
    };
    let base = lk(&i.settings).torrentio_base.clone();
    match fetch(&i, torrentio::streams_url(&base, &url)).await {
        Ok(json) => {
            let mut memory = lk(&i.trackers);
            for (hash, sources) in torrentio::trackers_by_hash(&json) {
                memory.remember(&hash, sources);
            }
            drop(memory);
            ok(torrentio::versions(&json, &url))
        }
        Err(e) => e,
    }
}

async fn settings_get(State(i): S) -> Response {
    ok(serde_json::to_value(&*lk(&i.settings)).unwrap_or(Value::Null))
}

async fn settings_post(State(i): S, body: Bytes) -> Response {
    let Ok(change) = serde_json::from_slice::<Change>(&body) else {
        return err(StatusCode::BAD_REQUEST, "The settings could not be read.");
    };
    let next = {
        let current = lk(&i.settings);
        match current.with(change) {
            Ok(n) => n,
            Err(e) => return err(StatusCode::BAD_REQUEST, &e),
        }
    };
    if let Err(e) = next.save(&i.data) {
        return err(StatusCode::INTERNAL_SERVER_ERROR, &format!("The settings could not be saved: {e}"));
    }
    let (lowered, mobile_changed) = {
        let old = lk(&i.settings);
        (next.store_limit_bytes != old.store_limit_bytes, next.mobile_data != old.mobile_data)
    };
    set_settings(&i, next.clone());
    if lowered || mobile_changed {
        let inner = i.clone();
        let _ = blocking(move || {
            if mobile_changed {
                inner.apply_block();
            }
            // a changed limit takes hold now, not at the next resolve
            if let Some(engine) = inner.running_engine() {
                evict(&inner, &engine, None);
            }
        })
        .await;
    }
    ok(serde_json::to_value(&next).unwrap_or(Value::Null))
}

async fn network(State(i): S, body: Bytes) -> Response {
    let Some(metered) = serde_json::from_slice::<Value>(&body).ok().and_then(|v| v.get("metered").and_then(Value::as_bool)) else {
        return err(StatusCode::BAD_REQUEST, "The request must say whether the connection is metered.");
    };
    let inner = i.clone();
    let applied = blocking(move || {
        let _applying = lk(&inner.restoring);
        inner.metered.store(metered, Ordering::SeqCst);
        inner.apply_block();
        // The app says this whenever the network changes: sharers lost while it was away are tried again now.
        if !inner.blocked() {
            if let Some(engine) = inner.running_engine() {
                engine.retry_peers_now();
            }
        }
    })
    .await;
    if let Err(e) = applied {
        return e;
    }
    trace(&format!("network metered={metered} blocked={}", i.blocked()));
    ok(json!({ "metered": metered, "blocked": i.blocked() }))
}

/// Kept so a newer app can call it: it answers at once and starts nothing. The engine (and its
/// peer-finding network) starts only when a version is picked.
async fn warmup(State(i): S) -> Response {
    ok(json!({ "warm": false, "blocked": i.blocked() }))
}

fn set_settings(i: &Inner, next: Settings) {
    let up = next.up_limit_bps;
    *lk(&i.settings) = next;
    if let Some(engine) = i.running_engine() {
        engine.set_limits(0, up);
    }
}

/// Splits `tio|{hash}|{file}`; the hash must be 40 hex letters.
fn parse_token(token: &str) -> Option<(String, i64)> {
    let mut parts = token.split('|');
    if parts.next()? != "tio" {
        return None;
    }
    let hash = parts.next()?.to_ascii_lowercase();
    let file: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || hash.len() != 40 || !hash.chars().all(|c| c.is_ascii_hexdigit()) || file < -1 {
        return None;
    }
    Some((hash, file))
}

fn find_id(engine: &Engine, hash: &str) -> Option<usize> {
    engine.stats().into_iter().find(|s| s.info_hash == hash).map(|s| s.id)
}

const METERED: &str = "You are on mobile data. Allow mobile data for the add-on, or connect to Wi-Fi.";

const NOBODY: &str = "Nobody is sharing this version right now. Pick another one.";

async fn resolve(State(i): S, body: Bytes) -> Response {
    let token = serde_json::from_slice::<Value>(&body).ok().and_then(|v| v.get("token").and_then(Value::as_str).map(String::from));
    let Some((hash, file)) = token.as_deref().and_then(parse_token) else {
        return err(StatusCode::BAD_REQUEST, "That version is not one the add-on knows.");
    };
    if i.blocked() {
        return err(StatusCode::CONFLICT, METERED);
    }
    let inner = i.clone();
    let h = hash.clone();
    let result = match blocking(move || {
        let _busy = Busy::new(&inner);
        do_resolve(&inner, &h, file)
    })
    .await
    {
        Ok(r) => r,
        Err(e) => return e,
    };
    match result {
        Ok(v) => ok(v),
        Err((status, message)) => {
            if let Some(p) = lk(&i.plays).get_mut(&hash) {
                p.error = Some(message.clone());
            }
            err(status, &message)
        }
    }
}

/// Counts a resolve as running while it lives, so the engine is not stopped under it.
struct Busy<'a>(&'a Inner);

impl<'a> Busy<'a> {
    fn new(i: &'a Inner) -> Busy<'a> {
        i.resolving.fetch_add(1, Ordering::SeqCst);
        Busy(i)
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.resolving.fetch_sub(1, Ordering::SeqCst);
        self.0.touch_activity();
    }
}

/// What a torrent takes on disk: what is there of its files, with the file being played counted
/// whole (it is on its way).
fn measure(st: &holo_torrentio_engine::Stat, playing: Option<usize>) -> u64 {
    st.files.iter().enumerate().map(|(n, f)| if Some(n) == playing { f.size } else { f.done }).sum()
}

/// Keeps `plays` small: drops the oldest entries that are neither [keep] nor open in a player.
fn prune_plays(plays: &mut HashMap<String, Play>, keep: &str, open: &HashMap<String, usize>, max: usize) {
    while plays.len() > max {
        let oldest = plays.iter().filter(|(h, _)| h.as_str() != keep && !open.contains_key(*h)).min_by_key(|(_, p)| p.started).map(|(h, _)| h.clone());
        match oldest {
            Some(h) => {
                plays.remove(&h);
            }
            None => break,
        }
    }
}

const MAX_PLAYS: usize = 100;

pub(crate) fn do_resolve(i: &Inner, hash: &str, file: i64) -> Result<Value, (StatusCode, String)> {
    let fail = |s: StatusCode, m: &str| (s, m.to_string());
    i.touch_activity();
    trace(&format!("resolve begins {hash}"));
    {
        // A second resolve of the same hash leaves the first's files served: a player may still read them.
        let open = lk(&i.open).clone();
        let mut plays = lk(&i.plays);
        match plays.get_mut(hash) {
            Some(p) => p.error = None,
            None => {
                plays.insert(hash.to_string(), Play { started: Instant::now(), file: None, served: Vec::new(), ready_ms: None, error: None, last_have: 0, last_byte: Instant::now() });
            }
        }
        prune_plays(&mut plays, hash, &open, MAX_PLAYS);
    }
    let engine = i.engine().map_err(|e| {
        if i.blocked() { fail(StatusCode::CONFLICT, METERED) } else { fail(StatusCode::INTERNAL_SERVER_ERROR, &format!("The torrent part could not start: {e:#}")) }
    })?;

    let mut known = find_id(&engine, hash);
    // a torrent stuck in error (a full disk, say) is taken out and added again
    if let Some(id) = known {
        if engine.stats().into_iter().any(|s| s.id == id && s.state == "error") {
            let _ = engine.remove(id, false);
            known = None;
        }
    }
    let id = match known {
        Some(id) => id,
        None => {
            // Added paused, so only the chosen file is ever downloaded. The version's own trackers
            // (remembered from the list) come before the built-in ones.
            let sources = lk(&i.trackers).get(hash);
            let magnet = torrentio::magnet_plus(hash, &sources);
            *lk(&i.last_magnet) = Some(magnet.clone());
            trace("magnet added, waiting for the file list");
            // the app closing its player ends this wait: nobody is watching what it looks for
            let closes_at_start = i.close_count.load(Ordering::SeqCst);
            let left = || i.close_count.load(Ordering::SeqCst) != closes_at_start;
            match engine.add_magnet_unless(&magnet, i.opts.resolve_wait, true, &i.opts.magnet_peers, &left) {
                Ok(a) => {
                    trace("file list known");
                    a.id
                }
                Err(e) if e.to_string().contains(CANCELLED) => return Err(fail(StatusCode::CONFLICT, "The player was closed.")),
                Err(e) if e.to_string().contains(GAVE_UP) => return Err(fail(StatusCode::GATEWAY_TIMEOUT, NOBODY)),
                Err(e) => return Err(fail(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not start this version: {e:#}"))),
            }
        }
    };
    let stat = engine.stats().into_iter().find(|s| s.id == id).ok_or_else(|| fail(StatusCode::INTERNAL_SERVER_ERROR, SOMETHING_WRONG))?;
    if stat.state == "error" {
        let why = stat.error.clone().unwrap_or_default();
        return Err(fail(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not open this download. {why}")));
    }
    let index = if file >= 0 {
        file as usize
    } else {
        engine.largest_video_file(id).ok_or_else(|| fail(StatusCode::UNPROCESSABLE_ENTITY, "This download has no video file to play."))?
    };
    let Some(f) = stat.files.get(index) else {
        return Err(fail(StatusCode::UNPROCESSABLE_ENTITY, "That file is not in this download."));
    };
    let (name, size, have) = (f.name.rsplit('/').next().unwrap_or(&f.name).to_string(), f.size, f.done);
    if let Some(p) = lk(&i.plays).get_mut(hash) {
        if p.file != Some(index) {
            p.last_have = have;
            p.last_byte = Instant::now();
        }
        p.file = Some(index);
        if !p.served.contains(&index) {
            p.served.push(index);
        }
    }

    // The new download joins the kept list (sized by what is really on disk, this file whole)
    // BEFORE choosing what to evict; the disk is checked AFTER the old files are gone.
    {
        let mut st = lk(&i.store);
        st.touch(hash, now_ms());
        st.set_bytes(hash, measure(&stat, Some(index)));
        let _ = st.save();
    }
    evict(i, &engine, Some(hash));
    let free = match (i.opts.free_space, i.opts.free_fn.as_ref()) {
        (Some(b), _) => b,
        (None, Some(f)) => f(),
        (None, None) => store::free_space(&i.data.join("store")).or_else(|_| store::free_space(&i.data)).unwrap_or(u64::MAX),
    };
    if let Err(m) = store::room_for(free, size.saturating_sub(have)) {
        if stat.files.iter().all(|f| f.done == 0) {
            let mut st = lk(&i.store);
            st.remove(hash);
            let _ = st.save();
        }
        return Err((StatusCode::INSUFFICIENT_STORAGE, m));
    }

    trace("file chosen: selecting");
    engine.select_files(id, &[index]).map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not choose the file: {e}")))?;
    trace("selected");
    if engine.stats().into_iter().any(|s| s.id == id && s.state == "paused") {
        trace(&format!("resume {hash} (resolve)"));
        engine.resume(id).map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not start the download: {e}")))?;
    }
    i.touch_activity();
    trace("resolve answers");
    let peers = engine.stats().into_iter().find(|s| s.id == id).map(|s| s.peers).unwrap_or(0);
    Ok(json!({
        "token": format!("tio|{hash}|{file}"),
        "title": name,
        "detail": "",
        "url": format!("http://127.0.0.1:{}/{}/stream/{hash}/{index}/{}", i.port, i.secret, percent_encode(&name)),
        "resolution": 0,
        "preferred": false,
        "headers": {},
        "subtitles": [],
        "audio": [],
        "bytes": size,
        "sharers": peers,
    }))
}

/// Deletes the longest-unwatched downloads while the store is over its limit; what is playing
/// (and [current]) stays. Sizes are measured again from what is on disk. A delete that fails
/// keeps the entry, so it is tried again next time.
fn evict(i: &Inner, engine: &Engine, current: Option<&str>) {
    let stats = engine.stats();
    {
        let plays = lk(&i.plays);
        let mut st = lk(&i.store);
        for k in st.kept().to_vec() {
            if let Some(s) = stats.iter().find(|s| s.info_hash == k.hash) {
                let now = measure(s, plays.get(&k.hash).and_then(|p| p.file));
                // A torrent brought back after a restart sits paused and reports nothing until it
                // runs again; that is not "nothing on disk", so the size kept before stays.
                if now == 0 && s.state != "live" {
                    continue;
                }
                st.set_bytes(&k.hash, now);
            }
        }
    }
    let kept = lk(&i.store).kept().to_vec();
    let mut playing: Vec<String> = lk(&i.open).iter().filter(|(_, n)| **n > 0).map(|(h, _)| h.clone()).collect();
    playing.extend(current.map(String::from));
    let limit = lk(&i.settings).store_limit_bytes;
    for hash in to_evict(&kept, limit, &playing) {
        let mut removed = match stats.iter().find(|s| s.info_hash == hash) {
            Some(s) => engine.remove(s.id, true).is_ok(),
            None => true, // the engine already forgot it; only files may be left
        };
        if removed {
            let dir = i.data.join("store").join(&hash);
            if dir.exists() && std::fs::remove_dir_all(&dir).is_err() {
                removed = false;
            }
        }
        if removed {
            let mut st = lk(&i.store);
            st.remove(&hash);
            let _ = st.save();
            lk(&i.plays).remove(&hash);
        }
    }
}

async fn stats(State(i): S, Query(q): Query<HashMap<String, String>>) -> Response {
    let hash = q.get("hash").map(|h| h.to_ascii_lowercase()).unwrap_or_default();
    if hash.len() != 40 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return err(StatusCode::BAD_REQUEST, "That version is not one the add-on knows.");
    }
    let inner = i.clone();
    match blocking(move || stats_for(&inner, &hash)).await {
        Ok(v) => ok(v),
        Err(e) => e,
    }
}

/// `stage` while the torrent's details are not known yet (finding people and asking them for the list).
const STAGE_LIST: &str = "getting file list";

fn stats_for(i: &Inner, hash: &str) -> Value {
    let line = |state: &str, error: &str, waited: u64| {
        json!({"state": state, "stage": "", "down_bps": 0, "up_bps": 0, "sharers": 0, "have_bytes": 0, "file_bytes": 0, "waited_ms": waited, "since_last_byte_ms": 0, "error": error})
    };
    let Some(play) = lk(&i.plays).get(hash).cloned() else {
        return line("error", "This version is not being played.", 0);
    };
    let waited = play.started.elapsed().as_millis() as u64;
    if i.blocked() {
        return line("blocked", METERED, waited);
    }
    if let Some(e) = &play.error {
        return line("error", e, waited);
    }
    let st = i.running_engine().and_then(|e| e.stats().into_iter().find(|s| s.info_hash == hash));
    let Some(st) = st else {
        let mut v = line("finding", "", waited);
        v["stage"] = json!(STAGE_LIST);
        return v;
    };
    if st.state == "error" {
        return line("error", st.error.as_deref().unwrap_or("The download failed."), waited);
    }
    let file = play.file.and_then(|f| st.files.get(f));
    let (have, size) = file.map(|f| (f.done, f.size)).unwrap_or((0, 0));
    let ready = play.file.is_some() && size > 0 && have >= size.min(READY_BYTES);
    let (state, waited) = if ready {
        let mut plays = lk(&i.plays);
        let ms = plays.get_mut(hash).map(|p| *p.ready_ms.get_or_insert(waited)).unwrap_or(waited);
        ("ready", ms)
    } else if st.peers == 0 && have == 0 {
        ("finding", waited)
    } else {
        ("loading", waited)
    };
    // How long since a byte of the file last arrived. Only a look moves the clock, so it is as
    // exact as the app's polling; it is 0 for a complete file and before the file is chosen.
    let since = {
        let mut plays = lk(&i.plays);
        match plays.get_mut(hash) {
            Some(p) if play.file.is_some() => {
                if have != p.last_have {
                    p.last_have = have;
                    p.last_byte = Instant::now();
                }
                if size > 0 && have >= size { 0 } else { p.last_byte.elapsed().as_millis() as u64 }
            }
            _ => 0,
        }
    };
    let stage = stage_word(play.file.is_some(), have, size, st.peers as u64, st.down_bps, since);
    json!({
        "state": state, "stage": stage, "down_bps": st.down_bps, "up_bps": st.up_bps, "sharers": st.peers,
        "have_bytes": have, "file_bytes": size, "waited_ms": waited, "since_last_byte_ms": since, "error": "",
    })
}

/// The `stage` word. "receiving" needs bytes arriving now (or just now): a file kept from an
/// earlier run, with nobody sending, is not receiving.
fn stage_word(file_chosen: bool, have: u64, size: u64, sharers: u64, down_bps: u64, since_last_byte_ms: u64) -> &'static str {
    if !file_chosen {
        STAGE_LIST
    } else if size > 0 && have >= size {
        "done"
    } else if have > 0 && (down_bps > 0 || since_last_byte_ms < RECEIVING_GRACE_MS) {
        "receiving"
    } else if sharers > 0 {
        "connecting"
    } else {
        "finding sharers"
    }
}

/// How long after the last byte the stage still says "receiving" with no speed showing.
const RECEIVING_GRACE_MS: u64 = 5_000;

/// Keeps count of a torrent's open streams while alive; the count is what "playing" means.
struct StreamGuard {
    inner: Arc<Inner>,
    hash: String,
    file: usize,
    id: u64,
    /// Cancelled when a newer request pushes this stream out (see [crate::MAX_STREAMS_PER_TORRENT]).
    pushed_out: tokio_util::sync::CancellationToken,
}

impl StreamGuard {
    fn new(inner: Arc<Inner>, hash: &str, file: usize, range: &Option<String>) -> StreamGuard {
        *lk(&inner.open).entry(hash.to_string()).or_insert(0) += 1;
        inner.touch_activity();
        trace(&format!("stream open {hash} file {file} {}", range.as_deref().unwrap_or("no range")));
        let id = inner.next_stream.fetch_add(1, Ordering::SeqCst);
        let pushed_out = tokio_util::sync::CancellationToken::new();
        {
            // the oldest streams of this torrent beyond the limit are over: their player gave up on them
            let mut tokens = lk(&inner.stream_tokens);
            let mine: Vec<usize> = tokens.iter().enumerate().filter(|(_, t)| t.1 == hash).map(|(n, _)| n).collect();
            let surplus = (mine.len() + 1).saturating_sub(crate::MAX_STREAMS_PER_TORRENT);
            for n in mine.into_iter().take(surplus) {
                trace(&format!("stream {} of {hash} pushed out by a newer request", tokens[n].0));
                tokens[n].2.cancel();
            }
            tokens.push((id, hash.to_string(), pushed_out.clone()));
        }
        StreamGuard { inner, hash: hash.to_string(), file, id, pushed_out }
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        trace(&format!("stream closed {} file {}", self.hash, self.file));
        lk(&self.inner.stream_tokens).retain(|t| t.0 != self.id);
        {
            let mut open = lk(&self.inner.open);
            if let Some(n) = open.get_mut(&self.hash) {
                *n = n.saturating_sub(1);
                if *n == 0 {
                    open.remove(&self.hash);
                }
            }
        }
        self.inner.touch_activity();
    }
}

async fn stream(State(i): S, Path((hash, file, _name)): Path<(String, usize, String)>, headers: HeaderMap) -> Response {
    let hash = hash.to_ascii_lowercase();
    // While blocked a request waits (the player sees a slow start, not a failure) until the block
    // lifts; only after the wait runs out is it answered.
    if i.blocked() && !wait_unblocked(&i, i.opts.block_wait).await {
        return err(StatusCode::CONFLICT, METERED);
    }
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).map(String::from);
    let inner = i.clone();
    let h = hash.clone();
    // Only a file that `resolve` chose in this run is served.
    let prepared = blocking(move || -> Result<(Arc<Engine>, usize), Response> {
        // after a block was lifted: wait for the engine to be back before looking for it
        drop(lk(&inner.restoring));
        let known = lk(&inner.plays).get(&h).is_some_and(|p| p.served.contains(&file));
        if !known {
            return Err(err(StatusCode::NOT_FOUND, "That video is not being played."));
        }
        // The engine is gone after a block (or never came back): a player asking for its video is the need.
        let engine = match inner.running_engine() {
            Some(e) => e,
            None => inner.engine().map_err(|_| if inner.blocked() { err(StatusCode::CONFLICT, METERED) } else { err(StatusCode::NOT_FOUND, "That video is not being played.") })?,
        };
        // right after an engine came back the torrent may be put back a moment later
        let mut st = engine.stats().into_iter().find(|s| s.info_hash == h);
        for _ in 0..50 {
            if st.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            st = engine.stats().into_iter().find(|s| s.info_hash == h);
        }
        let st = st.ok_or_else(|| err(StatusCode::NOT_FOUND, "That video is not being played."))?;
        if st.state == "paused" {
            // the player came back after the add-on paused everything
            trace(&format!("resume {h}"));
            engine.resume(st.id).map_err(|_| err(StatusCode::INTERNAL_SERVER_ERROR, SOMETHING_WRONG))?;
        }
        inner.touch_activity();
        {
            let mut store = lk(&inner.store);
            store.touch(&h, now_ms());
        }
        Ok((engine, st.id))
    })
    .await;
    let (engine, id) = match prepared {
        Ok(Ok(x)) => x,
        Ok(Err(e)) | Err(e) => return e,
    };
    let guard = StreamGuard::new(i.clone(), &hash, file, &range);
    pumped(i.clone(), hash, engine, id, file, range, guard).await
}

/// Waits until the connection is no longer blocked; false when [limit] ran out or the add-on is stopping.
async fn wait_unblocked(i: &Inner, limit: Duration) -> bool {
    let end = Instant::now() + limit;
    while i.blocked() {
        if i.down.load(Ordering::SeqCst) || Instant::now() >= end {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    true
}

/// An engine held by a read. Letting go happens on a plain thread: the last holder of an engine
/// drops its runtime, which must not happen inside another runtime (or its own).
struct Held(Option<Arc<Engine>>);

impl Held {
    fn engine(&self) -> &Arc<Engine> {
        self.0.as_ref().expect("held until dropped")
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Some(e) = self.0.take() {
            drop(std::thread::spawn(move || drop(e)));
        }
    }
}

/// One engine's reading of a file: its task (on the engine's own runtime) hands the bytes over.
struct Reader {
    engine: Held,
    task: tokio::task::JoinHandle<()>,
    rx: tokio::sync::mpsc::Receiver<Result<Bytes, std::io::Error>>,
}

impl Reader {
    /// Starts reading [body] on [engine]'s runtime.
    fn start(engine: Arc<Engine>, body: Body) -> Reader {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        let task = engine.handle().spawn(async move {
            let mut data = body.into_data_stream();
            while let Some(next) = data.next().await {
                let failed = next.is_err();
                if tx.send(next.map_err(std::io::Error::other)).await.is_err() || failed {
                    break;
                }
            }
        });
        Reader { engine: Held(Some(engine)), task, rx }
    }

    /// Ends the reading and gives the engine up from a thread that may drop its runtime.
    async fn end(self) {
        self.task.abort();
        let _ = self.task.await;
        // dropping self (the engine and the channel) lets go of the engine from a plain thread
    }
}

/// A new reading of [file] from byte [from] to [end] (inclusive) on the engine that is running now,
/// started if need be and the torrent put back if it is gone. Waits while blocked. None = the player
/// went away or the add-on is stopping.
async fn reconnect(i: &Arc<Inner>, hash: &str, file: usize, from: u64, end: u64, client_gone: impl Fn() -> bool) -> Option<(Reader, Response)> {
    loop {
        if client_gone() || i.down.load(Ordering::SeqCst) {
            return None;
        }
        if i.blocked() {
            tokio::time::sleep(Duration::from_millis(200)).await;
            continue;
        }
        let (inner, h) = (i.clone(), hash.to_string());
        let found = blocking(move || -> Result<(Arc<Engine>, usize), String> {
            let _busy = Busy::new(&inner);
            let engine = inner.engine().map_err(|e| e.to_string())?;
            let known = find_id(&engine, &h);
            let id = match known {
                Some(id) => id,
                None => {
                    do_resolve(&inner, &h, file as i64).map_err(|e| e.1)?;
                    find_id(&engine, &h).ok_or("the torrent did not come back")?
                }
            };
            if engine.stats().into_iter().any(|s| s.id == id && s.state == "paused") {
                engine.resume(id).map_err(|e| e.to_string())?;
            }
            Ok((engine, id))
        })
        .await;
        if let Ok(Ok((engine, id))) = found {
            let range = format!("bytes={from}-{end}");
            let e2 = engine.clone();
            if let Ok(resp) = engine.handle().spawn(async move { serve_file(e2, id, file, Some(&range)).await }).await {
                if resp.status().is_success() {
                    let (parts, body) = resp.into_parts();
                    let reader = Reader::start(engine, body);
                    return Some((reader, Response::from_parts(parts, Body::empty())));
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Answers a request and keeps the body coming across an engine stopping and starting again
/// (a block lifted, the network gone and back): the read waits, then goes on from the same byte.
async fn pumped(i: Arc<Inner>, hash: String, engine: Arc<Engine>, id: usize, file: usize, range: Option<String>, guard: StreamGuard) -> Response {
    let e2 = engine.clone();
    let first = engine.handle().spawn(async move { serve_file(e2, id, file, range.as_deref()).await }).await;
    let resp = match first {
        Ok(r) => r,
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, SOMETHING_WRONG),
    };
    if !resp.status().is_success() {
        return resp;
    }
    let (parts, body) = resp.into_parts();
    let count: u64 = parts.headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).unwrap_or(0);
    let start: u64 = parts
        .headers
        .get(header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes "))
        .and_then(|v| v.split('-').next())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut reader = Some(Reader::start(engine, body));
    let pushed_out = guard.pushed_out.clone();
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    tokio::spawn(async move {
        let _guard = guard;
        let mut sent: u64 = 0;
        let mut epoch = i.epoch.subscribe();
        let mut closed = i.closed.subscribe();
        'read: while sent < count {
            let lost = tokio::select! {
                _ = tx.closed() => break 'read,
                _ = pushed_out.cancelled() => break 'read,
                // the app closed its player: this stream is over even if the connection is still open
                _ = closed.changed() => break 'read,
                changed = epoch.changed() => {
                    // another engine than ours is the current one (or none): ours is being stopped
                    changed.is_ok() && !reader.as_ref().is_some_and(|r| i.running_engine().is_some_and(|e| Arc::ptr_eq(&e, r.engine.engine())))
                }
                next = async { match reader.as_mut() { Some(r) => r.rx.recv().await, None => None } } => match next {
                    Some(Ok(b)) => {
                        sent += b.len() as u64;
                        if tx.send(Ok(b)).await.is_err() { break 'read; }
                        false
                    }
                    // the reading ended early or failed: if our engine is not the current one, that is why
                    other => {
                        let engine_gone = !reader.as_ref().is_some_and(|r| i.running_engine().is_some_and(|e| Arc::ptr_eq(&e, r.engine.engine())));
                        if !engine_gone {
                            if let Some(Err(e)) = other { let _ = tx.send(Err(e)).await; }
                            break 'read;
                        }
                        true
                    }
                },
            };
            if !lost {
                continue;
            }
            // wait for an engine again, and read on from the byte after the last one sent
            if let Some(old) = reader.take() {
                old.end().await;
            }
            match reconnect(&i, &hash, file, start + sent, start + count - 1, || tx.is_closed()).await {
                Some((r, _)) => reader = Some(r),
                None => break 'read,
            }
        }
        if let Some(r) = reader.take() {
            r.end().await;
        }
    });
    let out = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|x| (x, rx)) });
    Response::from_parts(parts, Body::from_stream(out))
}

async fn close(State(i): S) -> Response {
    let inner = i.clone();
    trace(&format!("close call, streams open {}", i.open_total()));
    i.close_count.fetch_add(1, Ordering::SeqCst);
    i.closed.send_modify(|n| *n += 1);
    match blocking(move || {
        inner.pause_all();
        inner.paused_idle.store(true, Ordering::SeqCst);
    })
    .await
    {
        Ok(()) => ok(json!({})),
        Err(e) => e,
    }
}

async fn stop(State(i): S) -> Response {
    let inner = i.clone();
    let done = blocking(move || {
        inner.shutdown();
        inner.stop.cancel();
    })
    .await;
    match done {
        Ok(()) => ok(json!({})),
        Err(e) => e,
    }
}

/// Pauses everything when no stream has been open for the idle time.
pub(crate) async fn idle_watch(i: Arc<Inner>) {
    let idle = i.opts.idle;
    let grace = i.opts.grace;
    let mut ticks = 0u32;
    let tick = (idle / 4).min(grace / 3).clamp(Duration::from_millis(50), Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = i.stop.cancelled() => return,
            _ = tokio::time::sleep(tick) => {}
        }
        if tracing() {
            ticks += 1;
            if ticks % 5 == 0 {
                trace(&format!("sockets {}, engine {}, streams open {}", sockets(), i.running_engine().is_some(), i.open_total()));
            }
        }
        if i.running_engine().is_none() {
            continue;
        }
        // nothing torrent-related runs unless something is being watched
        let inner = i.clone();
        if let Ok(true) = tokio::task::spawn_blocking(move || inner.stop_if_unwatched(grace)).await {
            continue;
        }
        if i.paused_idle.load(Ordering::SeqCst) {
            continue;
        }
        if !lk(&i.open).is_empty() || lk(&i.last_activity).elapsed() < idle {
            continue;
        }
        i.paused_idle.store(true, Ordering::SeqCst);
        let inner = i.clone();
        let _ = tokio::task::spawn_blocking(move || inner.pause_all()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(ms: u64) -> Play {
        Play { started: Instant::now() - Duration::from_millis(1000 - ms), file: None, served: Vec::new(), ready_ms: None, error: None, last_have: 0, last_byte: Instant::now() }
    }

    #[test]
    fn the_stage_word_follows_what_is_arriving() {
        // (file chosen, have, size, sharers, down bps, ms since last byte, word)
        let cases: [(bool, u64, u64, u64, u64, u64, &str); 8] = [
            (false, 0, 0, 0, 0, 0, "getting file list"),
            (true, 0, 100, 0, 0, 0, "finding sharers"),
            (true, 0, 100, 3, 0, 0, "connecting"),
            (true, 10, 100, 3, 500, 0, "receiving"),
            (true, 10, 100, 3, 0, 1_000, "receiving"),
            (true, 10, 100, 0, 0, 60_000, "finding sharers"),
            (true, 10, 100, 2, 0, 60_000, "connecting"),
            (true, 100, 100, 0, 0, 0, "done"),
        ];
        for (chosen, have, size, sharers, bps, since, want) in cases {
            assert_eq!(stage_word(chosen, have, size, sharers, bps, since), want, "{have}/{size}, {sharers} sharers, {bps} bps, {since} ms");
        }
    }

    #[test]
    fn old_plays_are_pruned_but_not_the_current_or_the_open_ones() {
        let mut plays: HashMap<String, Play> = (0..6).map(|n| (format!("h{n}"), play(n * 10))).collect();
        let open: HashMap<String, usize> = [("h0".to_string(), 1)].into();
        prune_plays(&mut plays, "h1", &open, 3);
        assert_eq!(plays.len(), 3);
        assert!(plays.contains_key("h0"), "open in a player");
        assert!(plays.contains_key("h1"), "the one being resolved");
        assert!(plays.contains_key("h5"), "the newest stays");
    }
}
