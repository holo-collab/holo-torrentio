//! `Client::get_json` against a local fake http server (never the real sites).

use std::sync::{Arc, Mutex};

use holo_torrentio_catalog::Client;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

/// Answers by path: `/ok` json, `/moved` 307 to `/ok`, `/missing` 404, `/junk` not json, anything else gets no answer.
/// Remembers each request's head.
async fn fake_server() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push(head);
                let reply = match path.as_str() {
                    "/ok" => {
                        let body = "{\"metas\":[{\"id\":1}]}";
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                    }
                    "/moved" => "HTTP/1.1 307 Temporary Redirect\r\nLocation: /ok\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    "/missing" => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                    "/junk" => "HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\n<html>".to_string(),
                    _ => return,
                };
                let _ = sock.write_all(reply.as_bytes()).await;
            });
        }
    });
    (base, seen)
}

#[tokio::test]
async fn get_json_reads_a_json_answer_and_names_itself() {
    let (base, seen) = fake_server().await;
    let client = Client::new().unwrap();
    let v = client.get_json(&format!("{base}/ok")).await;
    assert!(v.is_ok(), "{v:?}");
    assert_eq!(v.unwrap()["metas"][0]["id"], 1);
    let head = seen.lock().unwrap()[0].to_ascii_lowercase();
    assert!(head.contains("user-agent: holomanga-torrentio/0.1"), "{head}");
}

#[tokio::test]
async fn get_json_follows_a_redirect_as_cinemeta_needs() {
    let (base, _) = fake_server().await;
    let v = Client::new().unwrap().get_json(&format!("{base}/moved")).await.unwrap();
    assert_eq!(v["metas"][0]["id"], 1);
}

#[tokio::test]
async fn get_json_says_what_went_wrong_in_plain_words() {
    let (base, _) = fake_server().await;
    let client = Client::new().unwrap();
    assert_eq!(client.get_json(&format!("{base}/missing")).await, Err("The site answered with an error (404)".to_string()));
    assert_eq!(
        client.get_json(&format!("{base}/junk")).await,
        Err("The site sent an answer the add-on could not read".to_string())
    );
    // nothing listening
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/x", dead.local_addr().unwrap());
    drop(dead);
    assert_eq!(
        client.get_json(&url).await,
        Err("The site could not be reached. Check the connection and try again".to_string())
    );
}

#[test]
fn a_redirect_from_https_down_to_http_is_refused() {
    use holo_torrentio_catalog::allow_redirect;
    let u = |s: &str| reqwest::Url::parse(s).unwrap();
    assert!(!allow_redirect(&u("https://a.example/x"), &u("http://a.example/y")));
    assert!(allow_redirect(&u("https://a.example/x"), &u("https://b.example/y")));
    assert!(allow_redirect(&u("http://a.example/x"), &u("http://a.example/y")));
    assert!(allow_redirect(&u("http://a.example/x"), &u("https://a.example/y")));
}

#[tokio::test]
async fn a_huge_answer_is_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let _ = sock.read(&mut buf).await;
                // 6 MB of valid json, once with its length announced and once streamed without
                let body = format!("{{\"a\":\"{}\"}}", "x".repeat(6_000_000));
                let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").await;
                let _ = sock.write_all(body.as_bytes()).await;
            });
        }
    });
    let r = Client::new().unwrap().get_json(&format!("{base}/big")).await;
    assert_eq!(r, Err("The site sent a bigger answer than the add-on accepts".to_string()));
}
