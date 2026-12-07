//! Turns the answers of the Kitsu add-on and of Torrentio into the JSON shapes the app uses.

pub mod cinemeta;
pub mod kitsu;
pub mod language;
pub mod shape;
pub mod torrentio;

pub use shape::Feed;

use serde_json::Value;
use std::time::Duration;

/// The agent the add-on names itself with.
pub const USER_AGENT: &str = "HoloManga-Torrentio/0.1";

/// Whether a redirect from [prev] to [next] may be followed: never from https down to http.
pub fn allow_redirect(prev: &reqwest::Url, next: &reqwest::Url) -> bool {
    !(prev.scheme() == "https" && next.scheme() != "https")
}

/// The most an answer may be: a catalogue page is well under this.
pub const MAX_ANSWER: usize = 4_000_000;

pub struct Client {
    http: reqwest::Client,
}

impl Client {
    pub fn new() -> Result<Client, String> {
        let policy = reqwest::redirect::Policy::custom(|attempt| {
            let ok = attempt.previous().last().is_none_or(|prev| allow_redirect(prev, attempt.url()));
            if attempt.previous().len() >= 10 || !ok { attempt.stop() } else { attempt.follow() }
        });
        let builder = reqwest::Client::builder().user_agent(USER_AGENT).timeout(Duration::from_secs(20)).redirect(policy);
        // Android has no certificate store we can read here, so it trusts the bundled list only.
        #[cfg(target_os = "android")]
        let builder = {
            let certs = webpki_root_certs::TLS_SERVER_ROOT_CERTS
                .iter()
                .filter_map(|c| reqwest::Certificate::from_der(c.as_ref()).ok());
            builder.tls_certs_only(certs)
        };
        let http = builder.build().map_err(|_| "The add-on could not set up its network connection".to_string())?;
        Ok(Client { http })
    }

    /// One GET, answered as JSON. Gives up after 20 seconds and says so.
    pub async fn get_json(&self, url: &str) -> Result<Value, String> {
        let mut reply = self.http.get(url).send().await.map_err(|e| {
            if e.is_timeout() {
                "The site did not answer within 20 seconds".to_string()
            } else {
                "The site could not be reached. Check the connection and try again".to_string()
            }
        })?;
        if !reply.status().is_success() {
            return Err(format!("The site answered with an error ({})", reply.status().as_u16()));
        }
        let too_big = || "The site sent a bigger answer than the add-on accepts".to_string();
        if reply.content_length().is_some_and(|n| n > MAX_ANSWER as u64) {
            return Err(too_big());
        }
        let mut body: Vec<u8> = Vec::new();
        loop {
            match reply.chunk().await {
                Ok(Some(c)) => {
                    body.extend_from_slice(&c);
                    if body.len() > MAX_ANSWER {
                        return Err(too_big());
                    }
                }
                Ok(None) => break,
                Err(e) if e.is_timeout() => return Err("The site did not answer within 20 seconds".to_string()),
                Err(_) => return Err("The site could not be reached. Check the connection and try again".to_string()),
            }
        }
        serde_json::from_slice::<Value>(&body).map_err(|_| "The site sent an answer the add-on could not read".to_string())
    }
}
