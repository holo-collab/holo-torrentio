//! Torrentio (the list of video versions for one episode or film).

use crate::shape::percent_encode;
use serde_json::{Value, json};

/// Used when a row names no trackers.
const BUILT_IN_TRACKERS: &[&str] = &[
    "udp://tracker.opentrackr.org:1337/announce",
    "udp://open.stealth.si:80/announce",
    "udp://tracker.torrent.eu.org:451/announce",
    "udp://open.demonii.com:1337/announce",
    "udp://open.tracker.cl:1337/announce",
    "udp://exodus.desync.com:6969/announce",
    "udp://explodie.org:6969/announce",
    "udp://tracker.nyaa.vc:6969/announce",
];

pub fn streams_url(base: &str, episode_url: &str) -> String {
    format!("{}/stream/{}.json", base.trim_end_matches('/'), episode_url)
}

pub fn magnet(hash: &str, sources: &[String]) -> String {
    let own: Vec<&str> = sources.iter().filter_map(|s| s.strip_prefix("tracker:")).filter(|t| !t.is_empty()).collect();
    let trackers: Vec<&str> = if own.is_empty() { BUILT_IN_TRACKERS.to_vec() } else { own };
    let mut out = format!("magnet:?xt=urn:btih:{hash}");
    for t in trackers {
        out.push_str("&tr=");
        out.push_str(&percent_encode(t));
    }
    out
}

/// Like [magnet], with the row's own trackers first and then the built-in ones.
pub fn magnet_plus(hash: &str, sources: &[String]) -> String {
    let mut all: Vec<&str> = sources.iter().filter_map(|s| s.strip_prefix("tracker:")).filter(|t| !t.is_empty()).collect();
    for t in BUILT_IN_TRACKERS {
        if !all.contains(t) {
            all.push(t);
        }
    }
    let mut out = format!("magnet:?xt=urn:btih:{hash}");
    for t in all {
        out.push_str("&tr=");
        out.push_str(&percent_encode(t));
    }
    out
}

/// 40 hex letters, lower case; anything else is not a torrent hash.
fn clean_hash(s: &Value) -> Option<String> {
    let h = s.get("infoHash").and_then(Value::as_str)?.to_ascii_lowercase();
    (h.len() == 40 && h.chars().all(|c| c.is_ascii_hexdigit())).then_some(h)
}

/// Each row's hash with its `tracker:` entries, for remembering until the version is picked.
pub fn trackers_by_hash(json: &Value) -> Vec<(String, Vec<String>)> {
    let streams = json.get("streams").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    streams
        .iter()
        .filter_map(|s| {
            let hash = clean_hash(s)?;
            let own = s
                .get("sources")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).filter(|x| x.starts_with("tracker:")).map(String::from).collect())
                .unwrap_or_default();
            Some((hash, own))
        })
        .collect()
}

/// The part of a configure link the add-on keeps: `https://torrentio.strem.fun/{options}`.
pub fn base_from_link(link: &str) -> Result<String, String> {
    const HOST: &str = "torrentio.strem.fun";
    let bad = || "That is not a link from Torrentio's configure page".to_string();
    let link = link.trim();
    let rest = link
        .strip_prefix("stremio://")
        .or_else(|| link.strip_prefix("https://"))
        .ok_or_else(bad)?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    if host != HOST {
        return Err(bad());
    }
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix("manifest.json").unwrap_or(path).trim_end_matches('/');
    let path = path.strip_suffix("configure").unwrap_or(path).trim_end_matches('/');
    if path.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#' | '\\')) {
        return Err(bad());
    }
    Ok(if path.is_empty() { format!("https://{HOST}") } else { format!("https://{HOST}/{path}") })
}

/// 2160, 1080, 720, 480, or 0 when the row names no quality.
fn resolution(name: &str) -> u32 {
    let q = name.lines().last().unwrap_or("").to_ascii_lowercase();
    if q.contains("4k") || q.contains("2160") {
        2160
    } else if q.contains("1080") {
        1080
    } else if q.contains("720") {
        720
    } else if q.contains("480") {
        480
    } else {
        0
    }
}

/// `1.45 GB` as written by Torrentio, to bytes (decimal units).
fn size_bytes(size: &str) -> u64 {
    let mut it = size.split_whitespace();
    let (Some(n), Some(unit)) = (it.next(), it.next()) else { return 0 };
    let Ok(n) = n.parse::<f64>() else { return 0 };
    let mult = match unit.to_ascii_uppercase().as_str() {
        "B" => 1.0,
        "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return 0,
    };
    (n * mult).round() as u64
}

/// `(sharers, size text)` from the `👤 54 💾 1.45 GB ⚙️ NyaaSi` line.
fn stats_line(title: &str) -> (u64, String) {
    let Some(line) = title.lines().find(|l| l.contains('👤')) else { return (0, String::new()) };
    let after = |mark: &str| line.split_once(mark).map(|x| x.1).unwrap_or("");
    let sharers = after("👤").split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
    let size = after("💾").split('⚙').next().unwrap_or("").trim().to_string();
    (sharers, size)
}

/// The one-server array the app shows as its version list, best first.
pub fn versions(json: &Value, episode_url: &str) -> Value {
    let streams = json.get("streams").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let mut rows: Vec<(u32, u64, Value)> = Vec::new();
    for s in streams {
        let Some(hash) = clean_hash(s) else { continue };
        let file = s.get("fileIdx").and_then(Value::as_i64).unwrap_or(-1);
        if file < -1 {
            continue;
        }
        let res = resolution(s.get("name").and_then(Value::as_str).unwrap_or(""));
        let title = s.get("title").and_then(Value::as_str).unwrap_or("");
        let (sharers, size) = stats_line(title);
        let mut parts: Vec<String> = Vec::new();
        match res {
            2160 => parts.push("4K".into()),
            0 => {}
            r => parts.push(format!("{r}p")),
        }
        if !size.is_empty() {
            parts.push(size.clone());
        }
        parts.push(if sharers == 1 { "1 sharer".into() } else { format!("{sharers} sharers") });
        let release = title.lines().next().filter(|l| !l.contains('👤')).unwrap_or("");
        let detail = s
            .get("behaviorHints")
            .and_then(|b| b.get("filename"))
            .and_then(Value::as_str)
            .filter(|f| !f.is_empty())
            .unwrap_or(release);
        let marks = crate::language::language_marks(title, s.get("behaviorHints").and_then(|b| b.get("filename")).and_then(Value::as_str).unwrap_or(""));
        rows.push((
            res,
            sharers,
            json!({
                "token": format!("tio|{hash}|{file}"),
                "title": parts.join(" · "),
                "detail": detail,
                "url": "",
                "resolution": res,
                "preferred": false,
                "headers": {},
                "subtitles": [],
                "audio": [],
                "bytes": size_bytes(&size),
                "sharers": sharers,
                // `audio` above is the player's own track list and stays empty; this is the listing's word for it
                "languages": marks.languages,
                "sub_languages": marks.sub_languages,
                "audio_kind": marks.audio,
            }),
        ));
    }
    rows.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    json!([{
        "name": "Torrentio",
        "lazy": false,
        "token": format!("tio|{episode_url}"),
        "videos": rows.into_iter().map(|r| r.2).collect::<Vec<_>>(),
    }])
}
