//! Cinemeta (films and series by their IMDb ids).
//!
//! Its catalogue addresses are on the main host; that host answers 307 to its catalogue host and
//! the client follows it.

use crate::shape::{Feed, iso_to_ms, manga_item, percent_encode};
use serde_json::{Value, json};

pub const BASE: &str = "https://v3-cinemeta.strem.io";
/// Cinemeta answers 50 titles per page.
const PAGE: u32 = 50;

/// Films and series are `kind` 1 (video) in the app, like anime.
const VIDEO: i32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    Movie,
    Series,
}

impl Type {
    pub fn path(self) -> &'static str {
        match self {
            Type::Movie => "movie",
            Type::Series => "series",
        }
    }
}

pub fn feed_url(t: Type, feed: &Feed, page: u32) -> String {
    let t = t.path();
    let skip = PAGE * page.max(1).saturating_sub(1);
    let with_skip = |list: &str| {
        if skip == 0 { format!("{BASE}/catalog/{t}/{list}.json") } else { format!("{BASE}/catalog/{t}/{list}/skip={skip}.json") }
    };
    match feed {
        Feed::Popular => with_skip("top"),
        Feed::Latest => with_skip("year"),
        Feed::Search(q) => {
            let q = percent_encode(q.trim());
            if skip == 0 {
                format!("{BASE}/catalog/{t}/top/search={q}.json")
            } else {
                format!("{BASE}/catalog/{t}/top/search={q}&skip={skip}.json")
            }
        }
    }
}

/// Cinemeta's search of its "top" list leaves out short films (Big Buck Bunny, Sintel); its wider
/// "year" list finds them. Asked on the first page of a search, besides [feed_url].
pub fn wide_search_url(t: Type, query: &str) -> String {
    format!("{BASE}/catalog/{}/year/search={}.json", t.path(), percent_encode(query.trim()))
}

/// The address of one title's `/meta` answer. An id with anything but letters, digits and `:-_.`
/// is refused, so it cannot change where the address points.
pub fn meta_url(t: Type, id: &str) -> Result<String, String> {
    let ok = !id.is_empty()
        && !id.contains("..")
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.'));
    if ok { Ok(format!("{BASE}/meta/{}/{id}.json", t.path())) } else { Err("That title is not one the add-on knows".to_string()) }
}

/// The titles of one catalogue page, and whether another page may follow.
pub fn items(json: &Value, source: i64) -> (Vec<Value>, bool) {
    let metas = json.get("metas").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let items: Vec<Value> =
        metas.iter().filter(|m| m.get("id").and_then(Value::as_str).is_some()).map(|m| manga_item(source, m, VIDEO)).collect();
    (items, metas.len() >= PAGE as usize)
}

/// A search: the titles of both lists, each once, those whose name holds the words typed first.
/// A search has one page.
pub fn search_items(top: &Value, wide: &Value, source: i64, query: &str) -> (Vec<Value>, bool) {
    let mut all = items(top, source).0;
    for item in items(wide, source).0 {
        if !all.iter().any(|a| a["url"] == item["url"]) {
            all.push(item);
        }
    }
    let q = query.trim().to_lowercase();
    // `sort_by_key` keeps the order of equal keys
    all.sort_by_key(|i| !i["title"].as_str().unwrap_or("").to_lowercase().contains(&q));
    (all, false)
}

/// One title from a `/meta` answer.
pub fn details(meta: &Value, source: i64) -> Value {
    manga_item(source, meta.get("meta").unwrap_or(&Value::Null), VIDEO)
}

/// A film: one item named as the film. A series: its episodes, newest first, named
/// `S{season} E{episode} · {title}`; season 0 (specials) is left out, and the number is the
/// place in aired order from 1.
pub fn episodes(meta: &Value, t: Type) -> Vec<Value> {
    let m = meta.get("meta").unwrap_or(&Value::Null);
    let id = m.get("id").and_then(Value::as_str).unwrap_or("");
    let text = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    if t == Type::Movie {
        return vec![json!({
            "url": format!("movie/{id}"),
            "name": text(m, "name"),
            "scanlator": "",
            "chapter_number": 1.0,
            "date_upload": iso_to_ms(&text(m, "released")),
        })];
    }
    let videos = m.get("videos").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let mut rows: Vec<(i64, i64, Value)> = videos
        .iter()
        .filter_map(|v| {
            let vid = v.get("id").and_then(Value::as_str)?;
            let season = v.get("season").and_then(Value::as_i64)?;
            let ep = v.get("episode").or_else(|| v.get("number")).and_then(Value::as_i64)?;
            if season < 1 {
                return None;
            }
            let title = v.get("name").or_else(|| v.get("title")).and_then(Value::as_str).unwrap_or("").trim();
            let name = if title.is_empty() { format!("S{season} E{ep}") } else { format!("S{season} E{ep} · {title}") };
            let released = v.get("released").or_else(|| v.get("firstAired")).and_then(Value::as_str).unwrap_or("");
            Some((
                season,
                ep,
                json!({ "url": format!("series/{vid}"), "name": name, "scanlator": "", "chapter_number": 0.0, "date_upload": iso_to_ms(released) }),
            ))
        })
        .collect();
    rows.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    for (n, row) in rows.iter_mut().enumerate() {
        row.2["chapter_number"] = json!((n + 1) as f64);
    }
    rows.into_iter().rev().map(|r| r.2).collect()
}
