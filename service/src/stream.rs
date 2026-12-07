//! The range server: plays a file of a torrent while it downloads.
//!
//! Each open stream holds one of the engine's eight places. So opening waits at most
//! [OPEN_LIMIT], and the place goes back as soon as the player drops the connection:
//! the body owns the stream, and dropping the body drops the stream.

use std::{sync::Arc, time::Duration};

use axum::{
    body::Body,
    http::{HeaderValue, StatusCode, header},
    response::Response,
};
use holo_torrentio_engine::Engine;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;

/// How long opening a stream may wait for a free place before the player is told to try again.
pub const OPEN_LIMIT: Duration = Duration::from_secs(10);

/// One `Range` header against a file of [len] bytes. `Ok(None)` = no range (send it all);
/// `Ok(Some((start, end)))` has an inclusive end; `Err` = answer 416. Only one range is served.
pub fn parse_range(header: Option<&str>, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(h) = header else { return Ok(None) };
    let spec = h.trim().strip_prefix("bytes=").ok_or(())?.trim();
    if spec.contains(',') || len == 0 {
        return Err(());
    }
    let (a, b) = spec.split_once('-').ok_or(())?;
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        // the last [n] bytes
        let n: u64 = b.parse().map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        return Ok(Some((len.saturating_sub(n), len - 1)));
    }
    let start: u64 = a.parse().map_err(|_| ())?;
    let end = if b.is_empty() { len - 1 } else { b.parse::<u64>().map_err(|_| ())?.min(len - 1) };
    if start >= len || start > end {
        return Err(());
    }
    Ok(Some((start, end)))
}

fn error(status: StatusCode, message: &str) -> Response {
    let body = serde_json::json!({ "error": message }).to_string();
    let mut r = Response::new(Body::from(body));
    *r.status_mut() = status;
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    r
}

fn content_type(name: &str) -> &'static str {
    match name.rsplit('.').next().map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("mkv") => "video/x-matroska",
        Some("mp4" | "m4v") => "video/mp4",
        Some("webm") => "video/webm",
        Some("avi") => "video/x-msvideo",
        Some("mov") => "video/quicktime",
        Some("ts") => "video/mp2t",
        _ => "application/octet-stream",
    }
}

/// Answers a request for file [file] of torrent [id], from the part named by [range].
/// Must run on the engine's runtime (see `Engine::handle`).
pub async fn serve_file(engine: Arc<Engine>, id: usize, file: usize, range: Option<&str>) -> Response {
    serve_file_within(engine, id, file, range, OPEN_LIMIT).await
}

/// As [serve_file], with the open limit chosen (for tests that cannot wait the full time).
pub async fn serve_file_within(engine: Arc<Engine>, id: usize, file: usize, range: Option<&str>, limit: Duration) -> Response {
    let Some((name, len)) = engine
        .stats()
        .into_iter()
        .find(|s| s.id == id)
        .and_then(|s| s.files.into_iter().nth(file))
        .map(|f| (f.name, f.size))
    else {
        return error(StatusCode::NOT_FOUND, "That file is not in this download.");
    };
    let (start, end, partial) = match parse_range(range, len) {
        Ok(None) => (0, len.saturating_sub(1), false),
        Ok(Some((s, e))) => (s, e, true),
        Err(()) => {
            let mut r = error(StatusCode::RANGE_NOT_SATISFIABLE, "That part of the video does not exist.");
            if let Ok(v) = HeaderValue::from_str(&format!("bytes */{len}")) {
                r.headers_mut().insert(header::CONTENT_RANGE, v);
            }
            return r;
        }
    };
    let opened = tokio::time::timeout(limit, engine.open_stream(id, file)).await;
    let mut stream = match opened {
        Err(_) => {
            let mut r = error(StatusCode::SERVICE_UNAVAILABLE, "The player has too many open requests. Try again in a moment.");
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
            return r;
        }
        Ok(Err(e)) => return error(StatusCode::INTERNAL_SERVER_ERROR, &format!("Could not open the video: {e}")),
        Ok(Ok(s)) => s,
    };
    if len > 0 && start > 0 && stream.seek(std::io::SeekFrom::Start(start)).await.is_err() {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Could not reach that part of the video.");
    }
    let count = if len == 0 { 0 } else { end - start + 1 };
    let body = Body::from_stream(ReaderStream::with_capacity(stream.take(count), 64 * 1024));
    let mut r = Response::new(body);
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type(&name)));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(count));
    if partial {
        *r.status_mut() = StatusCode::PARTIAL_CONTENT;
        if let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{end}/{len}")) {
            r.headers_mut().insert(header::CONTENT_RANGE, v);
        }
    }
    r
}
