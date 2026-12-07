//! The service with its real http client, talking to a local fake of the catalogue sites that
//! replays the recorded fixtures. The real sites are never called.

mod common;

use std::sync::Arc;

use common::*;
use holo_torrentio_catalog::Client;
use holo_torrentio_service::{Fetch, Options, Service, client_fetch};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Serves fixtures: `/catalog/..` and `/meta/..` are Kitsu's, `/stream/..` Torrentio's.
async fn fake_sites() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let site = if path.starts_with("/stream") { "https://torrentio.strem.fun" } else { "https://anime-kitsu.strem.fun" };
                let reply = match fixture_name(&format!("{site}{path}")) {
                    Some(name) => {
                        let body = std::fs::read_to_string(format!("{}/../catalog/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap();
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                    }
                    None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                };
                let _ = sock.write_all(reply.as_bytes()).await;
            });
        }
    });
    base
}

#[tokio::test(flavor = "multi_thread")]
async fn the_real_client_path_answers_through_the_service() {
    let fake = fake_sites().await;
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    // The service's own runtime does the http: build its fetch from inside a runtime of ours, then
    // point the two site addresses at the fake.
    let client = Arc::new(Client::new().unwrap());
    let real = client_fetch(client, tokio::runtime::Handle::current());
    let rewrite: Fetch = Arc::new(move |url: &str| {
        let url = url.replace("https://anime-kitsu.strem.fun", &fake).replace("https://torrentio.strem.fun", &fake);
        real(&url)
    });
    let (svc, line) = Service::start_with(dir.path().to_path_buf(), Options { fetch: Some(rewrite), network: false, ..Options::default() }).unwrap();
    let base = format!("http://127.0.0.1:{}/{}", line.port, line.secret);
    let (s, body) = get(&format!("{base}/feed?source=7340000001&kind=popular")).await;
    assert_eq!(s, 200, "{body}");
    assert_eq!(json(&body)["items"].as_array().unwrap().len(), 20);
    let (s, body) = get(&format!("{base}/videos?source=7340000001&url=series/kitsu:46474:1")).await;
    assert_eq!(s, 200, "{body}");
    assert!(!json(&body)[0]["videos"].as_array().unwrap().is_empty());
    // a title the fake does not know gives the site's error, as a plain sentence
    let (s, body) = get(&format!("{base}/details?source=7340000001&url=kitsu:1")).await;
    assert_eq!(s, 502, "{body}");
    assert_eq!(json(&body)["error"], "The site answered with an error (404)");
    tokio::task::spawn_blocking(move || svc.stop()).await.unwrap();
}
