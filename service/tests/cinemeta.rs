//! Films and Series through Cinemeta: sources ...002 and ...003, answered from the fixtures.

mod common;

use std::time::Duration;

use common::*;
use holo_torrentio_service::Options;
use serde_json::Value;

const FILMS: &str = "7340000002";
const SERIES: &str = "7340000003";

fn asked(r: &Running) -> Vec<String> {
    r.asked.lock().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn films_and_series_lists_use_cinemeta_and_page_two_skips_fifty() {
    let r = start_fixtures();
    let (status, body) = get(&r.url(&format!("/feed?source={FILMS}&kind=popular"))).await;
    assert_eq!(status, 200, "{body}");
    let v = json(&body);
    assert_eq!(v["items"].as_array().unwrap().len(), 50);
    assert_eq!(v["more"], Value::Bool(true));
    assert_eq!(v["items"][0]["source_id"], 7_340_000_002i64);
    let (_, body) = get(&r.url(&format!("/feed?source={FILMS}&kind=popular&page=2"))).await;
    assert_eq!(json(&body)["items"].as_array().unwrap().len(), 50);
    let (_, body) = get(&r.url(&format!("/feed?source={FILMS}&kind=latest"))).await;
    assert!(!json(&body)["items"].as_array().unwrap().is_empty());
    let (status, body) = get(&r.url(&format!("/feed?source={SERIES}&kind=popular"))).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["items"][0]["source_id"], 7_340_000_003i64);
    let log = asked(&r);
    for want in [
        "https://v3-cinemeta.strem.io/catalog/movie/top.json",
        "https://v3-cinemeta.strem.io/catalog/movie/top/skip=50.json",
        "https://v3-cinemeta.strem.io/catalog/series/top.json",
    ] {
        assert!(log.iter().any(|u| u == want), "{want} not asked: {log:?}");
    }
    assert!(!log.iter().any(|u| u.contains("kitsu")), "Cinemeta lists must not touch Kitsu: {log:?}");
    r.svc.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn both_free_films_are_found_by_search_in_the_films_source() {
    let r = start_fixtures();
    for (query, id) in [("big%20buck%20bunny", "tt1254207"), ("sintel", "tt1727587")] {
        let (status, body) = get(&r.url(&format!("/feed?source={FILMS}&kind=search&query={query}"))).await;
        assert_eq!(status, 200, "{body}");
        let v = json(&body);
        assert_eq!(v["items"][0]["url"], id, "{query}: {body}");
        assert_eq!(v["more"], Value::Bool(false));
    }
    // a second page of a search asks only the top list (the wide one cannot page)
    let before = asked(&r).len();
    let (status, _) = get(&r.url(&format!("/feed?source={FILMS}&kind=search&query=sintel&page=2"))).await;
    let after: Vec<String> = asked(&r)[before..].to_vec();
    assert!(!after.iter().any(|u| u.contains("/year/")), "{after:?}");
    assert!(status == 200 || status == 502);
    r.svc.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn details_and_episodes_for_a_film_and_a_series() {
    let r = start_fixtures();
    let (status, body) = get(&r.url(&format!("/details?source={FILMS}&url=tt1254207"))).await;
    assert_eq!(status, 200, "{body}");
    let v = json(&body);
    assert_eq!((v["title"].as_str(), v["source_id"].as_i64()), (Some("Big Buck Bunny"), Some(7_340_000_002)));
    let (_, body) = get(&r.url(&format!("/episodes?source={FILMS}&url=tt1254207"))).await;
    let eps = json(&body);
    assert_eq!(eps.as_array().unwrap().len(), 1);
    assert_eq!(eps[0]["url"], "movie/tt1254207");
    assert_eq!(eps[0]["name"], "Big Buck Bunny");
    let (_, body) = get(&r.url(&format!("/episodes?source={FILMS}&url=tt1727587"))).await;
    assert_eq!(json(&body)[0]["url"], "movie/tt1727587");

    let (status, body) = get(&r.url(&format!("/details?source={SERIES}&url=tt0903747"))).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(json(&body)["status"], 2);
    let (_, body) = get(&r.url(&format!("/episodes?source={SERIES}&url=tt0903747"))).await;
    let eps = json(&body);
    assert_eq!(eps.as_array().unwrap().len(), 62);
    assert_eq!(eps[61]["name"], "S1 E1 · Pilot");
    assert_eq!(eps[0]["url"], "series/tt0903747:5:16");
    assert!(asked(&r).iter().any(|u| u == "https://v3-cinemeta.strem.io/meta/series/tt0903747.json"));
    // an id that could redirect the call is refused and nothing is fetched for it
    let before = asked(&r).len();
    let (status, _) = get(&r.url(&format!("/details?source={FILMS}&url=tt1/../../x"))).await;
    assert_eq!(status, 400);
    assert_eq!(asked(&r).len(), before);
    // a source of this range that does not exist is still refused
    let (status, _) = get(&r.url("/feed?source=7340000004&kind=popular")).await;
    assert_eq!(status, 404);
    r.svc.stop();
}

#[tokio::test(flavor = "multi_thread")]
async fn versions_of_both_free_films_and_of_an_episode_come_from_torrentio() {
    let r = start_fixtures();
    for (source, url) in [(FILMS, "movie/tt1254207"), (FILMS, "movie/tt1727587"), (SERIES, "series/tt0903747:2:5")] {
        let (status, body) = get(&r.url(&format!("/videos?source={source}&url={url}"))).await;
        assert_eq!(status, 200, "{url}: {body}");
        let v = json(&body);
        let rows = v[0]["videos"].as_array().unwrap();
        assert!(!rows.is_empty(), "{url}");
        assert_eq!(v[0]["token"], format!("tio|{url}"));
    }
    let log = asked(&r);
    for want in ["/stream/movie/tt1254207.json", "/stream/movie/tt1727587.json", "/stream/series/tt0903747:2:5.json"] {
        assert!(log.iter().any(|u| u.ends_with(want)), "{want}: {log:?}");
    }
    r.svc.stop();
}

#[test]
fn a_picked_version_of_each_free_film_goes_into_resolve() {
    // the add-on understands every token of the lists and, with nobody sharing in this test,
    // says so in plain words instead of refusing it
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let (fetch, _) = fixture_fetch();
    let opts = Options { fetch: Some(fetch), network: false, resolve_wait: Duration::from_secs(2), magnet_peers: vec!["127.0.0.1:9".parse().unwrap()], ..Options::default() };
    let (svc, _, api) = start(dir.path(), opts);
    for url in ["movie/tt1254207", "movie/tt1727587"] {
        let (status, v) = api.get(&format!("/videos?source={FILMS}&url={url}"));
        assert_eq!(status, 200, "{v}");
        let token = v[0]["videos"][0]["token"].as_str().unwrap().to_string();
        let (status, v) = api.post("/resolve", &format!(r#"{{"token":"{token}"}}"#));
        assert_eq!(status, 504, "{token}: {v}");
        assert_eq!(v["error"], "Nobody is sharing this version right now. Pick another one.");
    }
    svc.stop();
}
