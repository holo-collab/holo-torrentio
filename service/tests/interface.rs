//! The local interface: paths, secret, catalogue answers, settings, lifetime.

mod common;

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use common::*;
use serde::Deserialize;
use serde_json::Value;

// Local copies of the app's shapes (crates/core/src/model.rs MangaItem, ChapterItem).
#[derive(Debug, Deserialize)]
struct MangaItem {
    #[serde(default)]
    id: i64,
    source_id: i64,
    url: String,
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    genre: String,
    #[serde(default)]
    status: i32,
    #[serde(default)]
    thumbnail_url: String,
    #[serde(default)]
    kind: i32,
}

#[derive(Debug, Deserialize)]
struct ChapterItem {
    url: String,
    name: String,
    #[serde(default)]
    scanlator: String,
    #[serde(default)]
    chapter_number: f32,
    #[serde(default)]
    date_upload: i64,
}

const ANIME: i64 = 7_340_000_001;

#[tokio::test(flavor = "multi_thread")]
async fn a_path_without_the_secret_is_not_found() {
    let r = start_fixtures();
    let port = r.line.port;
    assert_eq!(r.line.secret.len(), 32);
    assert!(r.line.secret.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    let wrong = "0".repeat(32);
    for path in [
        "/feed?source=7340000001&kind=popular".to_string(),
        "/settings".to_string(),
        "/stats?hash=abc".to_string(),
        "/".to_string(),
        format!("/{wrong}/feed?source=7340000001&kind=popular"),
        format!("/{wrong}/settings"),
        format!("/{}x/settings", r.line.secret),
        "/health".to_string(),
        format!("/{}", &r.line.secret[..31]),
    ] {
        let (status, body) = get(&format!("http://127.0.0.1:{port}{path}")).await;
        assert_eq!((status, body.as_str()), (404, ""), "GET {path}");
    }
    // every kind of call, not only GET, and a stop without the secret does nothing
    for path in ["/stop", "/close", "/resolve", "/settings", &format!("/{wrong}/stop")] {
        let (status, body) = post(&format!("http://127.0.0.1:{port}{path}"), "{}").await;
        assert_eq!((status, body.as_str()), (404, ""), "POST {path}");
    }
    let (status, _) = get(&r.url("/settings")).await;
    assert_eq!(status, 200, "the service must still be running");
    r.svc.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_listens_on_this_computer_only() {
    let r = start_fixtures();
    let port = r.line.port;
    // every address of this computer except loopback must refuse the port
    let out = Command::new("hostname").arg("-I").output().ok();
    let mine: Vec<String> = out
        .map(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().map(String::from).collect())
        .unwrap_or_default();
    let mut tried = 0;
    for ip in mine.iter().filter(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok()) {
        tried += 1;
        let addr: std::net::SocketAddr = format!("{ip}:{port}").parse().unwrap();
        assert!(
            TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_err(),
            "reachable on {ip}: the service is not bound to 127.0.0.1 only"
        );
    }
    eprintln!("checked {tried} other addresses");
    TcpStream::connect(("127.0.0.1", port)).expect("loopback must work");
    // and what the socket table says
    let table = std::fs::read_to_string("/proc/net/tcp").unwrap_or_default();
    let hex = format!(":{port:04X}");
    let rows: Vec<&str> = table.lines().filter(|l| l.split_whitespace().nth(1).is_some_and(|a| a.ends_with(&hex)) && l.contains(" 0A ")).collect();
    assert!(!rows.is_empty() || table.is_empty(), "no listening row for the port");
    for row in rows {
        let local = row.split_whitespace().nth(1).unwrap();
        assert!(local.starts_with("0100007F:"), "listening on {local}");
    }
    r.svc.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn feed_answers_items_and_more() {
    let r = start_fixtures();
    let (status, body) = get(&r.url("/feed?source=7340000001&kind=popular&page=1")).await;
    assert_eq!(status, 200, "{body}");
    let v = json(&body);
    let items: Vec<MangaItem> = serde_json::from_value(v["items"].clone()).unwrap();
    assert_eq!(items.len(), 20);
    assert_eq!(items[0].source_id, ANIME);
    assert!(items[0].url.starts_with("kitsu:"));
    assert_eq!(items[0].kind, 1);
    assert_eq!(v["more"], Value::Bool(true));

    let (_, body) = get(&r.url("/feed?source=7340000001&kind=popular&page=2")).await;
    assert_eq!(json(&body)["items"].as_array().unwrap().len(), 20);
    let (_, body) = get(&r.url("/feed?source=7340000001&kind=latest")).await;
    assert!(!json(&body)["items"].as_array().unwrap().is_empty(), "latest with no page means page one");
    let (status, body) = get(&r.url("/feed?source=7340000001&kind=search&query=frieren")).await;
    assert_eq!(status, 200, "{body}");
    assert!(!json(&body)["items"].as_array().unwrap().is_empty());

    // refusals say a plain sentence
    let (status, body) = get(&r.url("/feed?source=7340000001&kind=bogus")).await;
    assert_eq!(status, 400);
    assert!(json(&body)["error"].as_str().is_some_and(|e| !e.is_empty()));
    let (status, body) = get(&r.url("/feed?source=7340000001&kind=search")).await;
    assert_eq!(status, 400, "{body}");
    let (status, body) = get(&r.url("/feed?source=5&kind=popular")).await;
    assert_eq!(status, 404, "{body}");
    assert!(json(&body)["error"].as_str().is_some());
    r.svc.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn details_and_episodes_answer_the_app_shapes() {
    let r = start_fixtures();
    let (status, body) = get(&r.url("/details?source=7340000001&url=kitsu:46474")).await;
    assert_eq!(status, 200, "{body}");
    let item: MangaItem = serde_json::from_str(&body).unwrap();
    assert_eq!((item.source_id, item.url.as_str(), item.title.as_str()), (ANIME, "kitsu:46474", "Sousou no Frieren"));
    assert_eq!(item.id, 0);
    assert_eq!(item.status, 2);
    assert!(item.thumbnail_url.starts_with("https://"));
    assert!(!item.description.is_empty() && !item.genre.is_empty());

    let (status, body) = get(&r.url("/episodes?source=7340000001&url=kitsu:46474")).await;
    assert_eq!(status, 200, "{body}");
    let eps: Vec<ChapterItem> = serde_json::from_str(&body).unwrap();
    assert!(eps.len() > 20);
    assert!(eps[0].name.starts_with("Episode 28"), "{}", eps[0].name);
    assert!(eps[0].url.starts_with("series/kitsu:46474:"));
    assert_eq!(eps.last().unwrap().chapter_number, 1.0);
    assert!(eps[0].date_upload > 0 && eps[0].scanlator.is_empty());

    // a film is one item
    let (_, body) = get(&r.url("/episodes?source=7340000001&url=kitsu:11614")).await;
    let film: Vec<ChapterItem> = serde_json::from_str(&body).unwrap();
    assert_eq!(film.len(), 1);
    assert_eq!(film[0].url, "movie/kitsu:11614");

    // an id that could redirect the call is refused and nothing is fetched for it
    let before = r.asked.lock().unwrap().len();
    let (status, _) = get(&r.url("/details?source=7340000001&url=kitsu:1/../../x")).await;
    assert_eq!(status, 400);
    assert_eq!(r.asked.lock().unwrap().len(), before);
    r.svc.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn videos_answer_one_server_of_tio_tokens() {
    let r = start_fixtures();
    let (status, body) = get(&r.url("/videos?source=7340000001&url=series/kitsu:46474:1")).await;
    assert_eq!(status, 200, "{body}");
    let v = json(&body);
    let servers = v.as_array().unwrap();
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0]["name"], "Torrentio");
    assert_eq!(servers[0]["lazy"], false);
    let videos = servers[0]["videos"].as_array().unwrap();
    assert!(!videos.is_empty());
    for vid in videos {
        let t = vid["token"].as_str().unwrap();
        let parts: Vec<&str> = t.split('|').collect();
        assert_eq!(parts[0], "tio");
        assert_eq!(parts[1].len(), 40);
        assert!(parts[2].parse::<i64>().is_ok(), "{t}");
        assert_eq!(vid["url"], "");
    }
    assert!(
        r.asked.lock().unwrap().iter().any(|u| u == "https://torrentio.strem.fun/stream/series/kitsu:46474:1.json"),
        "{:?}",
        r.asked.lock().unwrap()
    );
    // a failing catalogue says so in plain words
    let (status, body) = get(&r.url("/videos?source=7340000001&url=series/kitsu:99999:1")).await;
    assert_eq!(status, 502, "{body}");
    assert!(json(&body)["error"].as_str().is_some());
    r.svc.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_keep_what_was_sent_and_refuse_a_foreign_link() {
    let r = start_fixtures();
    let (status, body) = get(&r.url("/settings")).await;
    assert_eq!(status, 200);
    let s = json(&body);
    assert_eq!(s["torrentio_base"], "https://torrentio.strem.fun");
    // defaults: 20 GB kept on computers (5 GB on Android), sharing limited to 500 KB/s, no mobile data
    #[cfg(not(target_os = "android"))]
    assert_eq!(s["store_limit_bytes"], 20_000_000_000u64);
    #[cfg(target_os = "android")]
    assert_eq!(s["store_limit_bytes"], 5_000_000_000u64);
    assert_eq!(s["up_limit_bps"], 500_000);
    assert_eq!(s["mobile_data"], false);

    let (status, body) = post(
        &r.url("/settings"),
        r#"{"store_limit_bytes":5000000000,"up_limit_bps":250000,"torrentio_base":"stremio://torrentio.strem.fun/qualityfilter=4k/manifest.json"}"#,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let kept = json(&body);
    assert_eq!(kept["store_limit_bytes"], 5_000_000_000u64);
    assert_eq!(kept["up_limit_bps"], 250_000);
    assert_eq!(kept["torrentio_base"], "https://torrentio.strem.fun/qualityfilter=4k");
    assert_eq!(json(&get(&r.url("/settings")).await.1), kept);

    // the next versions call uses the new base
    let _ = get(&r.url("/videos?source=7340000001&url=series/kitsu:46474:1")).await;
    assert!(r.asked.lock().unwrap().iter().any(|u| u == "https://torrentio.strem.fun/qualityfilter=4k/stream/series/kitsu:46474:1.json"));

    // a foreign link is refused, and nothing else of that request is kept
    let (status, body) = post(&r.url("/settings"), r#"{"up_limit_bps":1,"torrentio_base":"https://evil.example/x"}"#).await;
    assert_eq!(status, 400);
    assert_eq!(json(&body)["error"], "That is not a link from Torrentio's configure page");
    assert_eq!(json(&get(&r.url("/settings")).await.1), kept);
    let (status, _) = post(&r.url("/settings"), "not json").await;
    assert_eq!(status, 400);

    // it survives a restart
    let dir = r.dir.path().to_path_buf();
    r.svc.stop();
    let (fetch, _) = fixture_fetch();
    let (svc, line) = holo_torrentio_service::Service::start_with(dir, holo_torrentio_service::Options { fetch: Some(fetch), network: false, ..Default::default() }).unwrap();
    let again = json(&get(&format!("http://127.0.0.1:{}/{}/settings", line.port, line.secret)).await.1);
    assert_eq!(again, kept);
    svc.stop();
}

fn read_start_line(child: &mut std::process::Child) -> Value {
    let out = child.stdout.take().unwrap();
    let mut line = String::new();
    BufReader::new(out).read_line(&mut line).unwrap();
    json(&line)
}

#[test]
fn the_program_ends_when_its_input_closes() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_holo-torrentio-service"))
        .args(["serve", "--data"])
        .arg(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let line = read_start_line(&mut child);
    assert_eq!(line["secret"].as_str().unwrap().len(), 32);
    let port = line["port"].as_u64().unwrap() as u16;
    assert_eq!(line["version"], env!("CARGO_PKG_VERSION"));
    TcpStream::connect(("127.0.0.1", port)).unwrap();
    drop(child.stdin.take()); // the app died
    let t = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            break;
        }
        if t.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            panic!("still running 5 s after its input closed");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "port not freed");
}

#[test]
fn the_program_ends_on_a_stop_call() {
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_holo-torrentio-service"))
        .args(["serve", "--data"])
        .arg(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let line = read_start_line(&mut child);
    let (port, secret) = (line["port"].as_u64().unwrap(), line["secret"].as_str().unwrap().to_string());
    let mut s = TcpStream::connect(("127.0.0.1", port as u16)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(s, "POST /{secret}/stop HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    let t = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if t.elapsed() > Duration::from_secs(5) {
            let _ = child.kill();
            panic!("still running 5 s after POST stop");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(child.stdin.take());
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_ends_the_service_and_frees_the_port() {
    let r = start_fixtures();
    let port = r.line.port;
    let (status, _) = get(&r.url("/settings")).await;
    assert_eq!(status, 200);
    let t = Instant::now();
    let (url, svc) = (r.url("/settings"), r.svc);
    tokio::task::spawn_blocking(move || svc.stop()).await.unwrap();
    assert!(t.elapsed() < Duration::from_secs(10));
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "port still open");
    assert!(reqwest::get(&url).await.is_err());
    // the freed port can be taken again
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("port was not freed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_stop_over_http_ends_it_too() {
    let r = start_fixtures();
    let port = r.line.port;
    let (status, _) = post(&r.url("/stop"), "").await;
    assert_eq!(status, 200);
    let t = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_ok() {
        assert!(t.elapsed() < Duration::from_secs(5), "port still open after POST stop");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // stop is still safe afterwards
    tokio::task::spawn_blocking(move || r.svc.stop()).await.unwrap();
}
