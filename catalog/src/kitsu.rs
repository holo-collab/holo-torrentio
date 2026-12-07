//! The Kitsu add-on (anime titles and episodes).

use crate::shape::{Feed, iso_to_ms, manga_item, percent_encode};
use serde_json::{Value, json};

pub const BASE: &str = "https://anime-kitsu.strem.fun";
/// Kitsu answers 20 titles per page.
const PAGE: u32 = 20;

/// Anime titles are `kind` 1 in the app.
const ANIME: i32 = 1;

pub fn feed_url(feed: &Feed, page: u32) -> String {
    let skip = PAGE * page.max(1).saturating_sub(1);
    match feed {
        Feed::Popular | Feed::Latest => {
            let id = if *feed == Feed::Popular { "kitsu-anime-popular" } else { "kitsu-anime-airing" };
            if skip == 0 {
                format!("{BASE}/catalog/anime/{id}.json")
            } else {
                format!("{BASE}/catalog/anime/{id}/skip={skip}.json")
            }
        }
        Feed::Search(q) => {
            let q = percent_encode(q.trim());
            if skip == 0 {
                format!("{BASE}/catalog/anime/kitsu-anime-list/search={q}.json")
            } else {
                format!("{BASE}/catalog/anime/kitsu-anime-list/search={q}&skip={skip}.json")
            }
        }
    }
}

/// The address of one title's `/meta` answer. An id with anything but letters, digits and
/// `:-_.` is refused, so it cannot change where the address points.
pub fn meta_url(id: &str) -> Result<String, String> {
    let ok = !id.is_empty()
        && !id.contains("..")
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_' | '.'));
    if ok { Ok(format!("{BASE}/meta/anime/{id}.json")) } else { Err("That title is not one the add-on knows".to_string()) }
}

/// The titles of one catalogue page, and whether another page may follow.
pub fn items(json: &Value, source: i64) -> (Vec<Value>, bool) {
    let metas = json.get("metas").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let items: Vec<Value> =
        metas.iter().filter(|m| m.get("id").and_then(Value::as_str).is_some()).map(|m| manga_item(source, m, ANIME)).collect();
    let more = metas.len() >= PAGE as usize;
    (items, more)
}

/// One title from a `/meta` answer.
pub fn details(meta: &Value, source: i64) -> Value {
    manga_item(source, meta.get("meta").unwrap_or(&Value::Null), ANIME)
}

/// The episodes of a title, newest first. A film gives one item named as the film.
pub fn episodes(meta: &Value) -> Vec<Value> {
    let m = meta.get("meta").unwrap_or(&Value::Null);
    let id = m.get("id").and_then(Value::as_str).unwrap_or("");
    let videos = m.get("videos").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    if m.get("type").and_then(Value::as_str) == Some("movie") {
        let released = videos.first().and_then(|v| v.get("released")).and_then(Value::as_str).unwrap_or("");
        return vec![json!({
            "url": format!("movie/{id}"),
            "name": m.get("name").and_then(Value::as_str).unwrap_or(""),
            "scanlator": "",
            "chapter_number": 1.0,
            "date_upload": iso_to_ms(released),
        })];
    }
    let mut rows: Vec<(i64, i64, Value)> = videos
        .iter()
        .filter_map(|v| {
            let vid = v.get("id").and_then(Value::as_str)?;
            let season = v.get("season").and_then(Value::as_i64).unwrap_or(1);
            let ep = v.get("episode").and_then(Value::as_i64)?;
            let title = v.get("title").and_then(Value::as_str).unwrap_or("").trim();
            let plain = format!("Episode {ep}");
            let name = if title.is_empty() || title == plain { plain } else { format!("{plain} · {title}") };
            let released = v.get("released").and_then(Value::as_str).unwrap_or("");
            Some((
                season,
                ep,
                json!({
                    "url": format!("series/{vid}"),
                    "name": name,
                    "scanlator": "",
                    "chapter_number": ep as f64,
                    "date_upload": iso_to_ms(released),
                }),
            ))
        })
        .collect();
    rows.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    rows.into_iter().map(|r| r.2).collect()
}
