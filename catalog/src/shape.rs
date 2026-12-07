//! Pieces shared by the Kitsu and Torrentio code.

use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Feed {
    Popular,
    Latest,
    Search(String),
}

/// Percent-encodes everything except letters, digits and `-._~`.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `2023-09-29T14:00:00.000Z` to milliseconds since 1970; 0 when it cannot be read.
pub fn iso_to_ms(s: &str) -> i64 {
    fn num(s: &str) -> Option<i64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) { None } else { s.parse().ok() }
    }
    let parse = || -> Option<i64> {
        let (date, time) = match s.split_once('T') {
            Some((d, t)) => (d, t),
            None => (s, ""),
        };
        let mut d = date.split('-');
        let (y, m, day) = (num(d.next()?)?, num(d.next()?)?, num(d.next()?)?);
        if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
            return None;
        }
        let time = time.trim_end_matches('Z');
        let time = time.split(['+', '.']).next().unwrap_or("");
        let mut t = time.split(':');
        let h = t.next().and_then(num).unwrap_or(0);
        let mi = t.next().and_then(num).unwrap_or(0);
        let sec = t.next().and_then(num).unwrap_or(0);
        // days from civil (Howard Hinnant)
        let y2 = if m <= 2 { y - 1 } else { y };
        let era = y2.div_euclid(400);
        let yoe = y2 - era * 400;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        Some(((days * 24 + h) * 60 + mi) * 60 + sec).map(|s| s * 1000)
    };
    parse().unwrap_or(0)
}

/// Kitsu "finished" and Cinemeta "Ended" are 2; "current" and "Continuing" are 1; anything else 0.
pub fn status_code(status: Option<&str>) -> i32 {
    match status.map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("finished") | Some("ended") => 2,
        Some("current") | Some("continuing") => 1,
        _ => 0,
    }
}

/// One title in the app's `MangaItem` shape.
pub fn manga_item(source: i64, meta: &Value, kind: i32) -> Value {
    let text = |k: &str| meta.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let genre = meta
        .get("genres")
        .and_then(Value::as_array)
        .map(|g| g.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    json!({
        "source_id": source,
        "url": text("id"),
        "title": text("name"),
        "author": "",
        "artist": "",
        "description": text("description"),
        "genre": genre,
        "status": status_code(meta.get("status").and_then(Value::as_str)),
        "thumbnail_url": text("poster"),
        "kind": kind,
    })
}
