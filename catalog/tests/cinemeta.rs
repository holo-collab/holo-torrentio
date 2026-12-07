use holo_torrentio_catalog::{Feed, cinemeta, cinemeta::Type, torrentio};
use serde_json::{Value, json};

const FILMS: i64 = 7_340_000_002;
const SERIES: i64 = 7_340_000_003;

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn cinemeta_pages_follow_the_redirect_host() {
    // the addresses go to the main host; it answers 307 to its catalogue host and the client follows
    assert_eq!(cinemeta::feed_url(Type::Movie, &Feed::Popular, 1), "https://v3-cinemeta.strem.io/catalog/movie/top.json");
    assert_eq!(cinemeta::feed_url(Type::Movie, &Feed::Popular, 2), "https://v3-cinemeta.strem.io/catalog/movie/top/skip=50.json");
    assert_eq!(cinemeta::feed_url(Type::Series, &Feed::Latest, 1), "https://v3-cinemeta.strem.io/catalog/series/year.json");
    assert_eq!(cinemeta::feed_url(Type::Series, &Feed::Latest, 3), "https://v3-cinemeta.strem.io/catalog/series/year/skip=100.json");
    assert_eq!(
        cinemeta::feed_url(Type::Movie, &Feed::Search("big buck bunny".into()), 1),
        "https://v3-cinemeta.strem.io/catalog/movie/top/search=big%20buck%20bunny.json"
    );
    assert_eq!(
        cinemeta::wide_search_url(Type::Movie, "big buck bunny"),
        "https://v3-cinemeta.strem.io/catalog/movie/year/search=big%20buck%20bunny.json"
    );
    assert_eq!(cinemeta::meta_url(Type::Series, "tt0903747").unwrap(), "https://v3-cinemeta.strem.io/meta/series/tt0903747.json");
    assert!(cinemeta::meta_url(Type::Movie, "tt1/../x").is_err());
    // a full page of fifty means there may be another
    let (items, more) = cinemeta::items(&fixture("cinemeta_movie_top_2.json"), FILMS);
    assert_eq!(items.len(), 50);
    assert!(more);
    assert_eq!(items[0]["source_id"], FILMS);
    assert_eq!(items[0]["kind"], 1);
}

#[test]
fn a_cinemeta_title_becomes_an_item() {
    let film = cinemeta::details(&fixture("cinemeta_meta_tt1254207.json"), FILMS);
    assert_eq!(film["url"], "tt1254207");
    assert_eq!(film["title"], "Big Buck Bunny");
    assert_eq!(film["genre"], "Animation, Short, Comedy");
    assert_eq!(film["status"], 0);
    assert_eq!(film["kind"], 1);
    assert_eq!(film["thumbnail_url"], "https://images.metahub.space/poster/small/tt1254207/img");
    let show = cinemeta::details(&fixture("cinemeta_meta_tt0903747.json"), SERIES);
    assert_eq!(show["title"], "Breaking Bad");
    assert_eq!(show["source_id"], SERIES);
    assert_eq!(show["status"], 2); // Ended
}

#[test]
fn a_film_has_one_episode_named_as_the_film() {
    let eps = cinemeta::episodes(&fixture("cinemeta_meta_tt1254207.json"), Type::Movie);
    assert_eq!(
        eps,
        vec![json!({
            "url": "movie/tt1254207",
            "name": "Big Buck Bunny",
            "scanlator": "",
            "chapter_number": 1.0,
            "date_upload": 1_207_774_800_000i64,
        })]
    );
    let sintel = cinemeta::episodes(&fixture("cinemeta_meta_tt1727587.json"), Type::Movie);
    assert_eq!(sintel.len(), 1);
    assert_eq!(sintel[0]["url"], "movie/tt1727587");
    assert_eq!(sintel[0]["name"], "Sintel");
}

#[test]
fn series_episodes_read_s_e_and_leave_out_specials() {
    let eps = cinemeta::episodes(&fixture("cinemeta_meta_tt0903747.json"), Type::Series);
    // 67 videos, 5 of them season 0
    assert_eq!(eps.len(), 62);
    assert_eq!(eps.last().unwrap()["name"], "S1 E1 · Pilot");
    assert_eq!(eps.last().unwrap()["url"], "series/tt0903747:1:1");
    assert_eq!(eps.last().unwrap()["chapter_number"], 1.0);
    assert_eq!(eps[0]["name"], "S5 E16 · Felina");
    assert_eq!(eps[0]["url"], "series/tt0903747:5:16");
    assert_eq!(eps[0]["chapter_number"], 62.0);
    assert!(eps[0]["date_upload"].as_i64().unwrap() > eps.last().unwrap()["date_upload"].as_i64().unwrap());
    assert!(!eps.iter().any(|e| e["url"].as_str().unwrap().contains(":0:")));
}

#[test]
fn series_versions_ask_torrentio_with_season_and_episode() {
    assert_eq!(
        torrentio::streams_url("https://torrentio.strem.fun", "series/tt0903747:2:5"),
        "https://torrentio.strem.fun/stream/series/tt0903747:2:5.json"
    );
    let v = torrentio::versions(&fixture("torrentio_series_tt0903747_2_5.json"), "series/tt0903747:2:5");
    assert_eq!(v[0]["token"], "tio|series/tt0903747:2:5");
    let rows = v[0]["videos"].as_array().unwrap();
    assert!(rows.len() >= 20);
    let res: Vec<i64> = rows.iter().map(|r| r["resolution"].as_i64().unwrap()).collect();
    assert!(res.windows(2).all(|w| w[0] >= w[1]), "best quality first: {res:?}");
}

#[test]
fn both_free_films_are_found_by_search_and_the_exact_name_comes_first() {
    // Cinemeta's own search of "top" leaves short films out; its wider "year" list has them
    for (query, top, wide, id) in [
        ("big buck bunny", "cinemeta_movie_search_bbb.json", "cinemeta_movie_year_search_bbb.json", "tt1254207"),
        ("sintel", "cinemeta_movie_search_sintel.json", "cinemeta_movie_year_search_sintel.json", "tt1727587"),
    ] {
        let (only_top, _) = cinemeta::items(&fixture(top), FILMS);
        assert!(!only_top.iter().any(|i| i["url"] == id), "the top list alone is expected to miss {id}");
        let (items, more) = cinemeta::search_items(&fixture(top), &fixture(wide), FILMS, query);
        assert_eq!(items[0]["url"], id, "{query}");
        assert!(!more);
        let urls: Vec<&str> = items.iter().map(|i| i["url"].as_str().unwrap()).collect();
        let mut sorted = urls.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), urls.len(), "no title twice");
    }
}

#[test]
fn both_free_films_have_version_lists() {
    for (file, url) in [("torrentio_movie_tt1254207.json", "movie/tt1254207"), ("torrentio_movie_tt1727587.json", "movie/tt1727587")] {
        let v = torrentio::versions(&fixture(file), url);
        let rows = v[0]["videos"].as_array().unwrap();
        assert!(!rows.is_empty(), "{url}");
        assert!(rows[0]["token"].as_str().unwrap().starts_with("tio|"));
    }
}
