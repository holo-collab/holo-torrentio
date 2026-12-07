use holo_torrentio_catalog::{Feed, kitsu, torrentio};
use serde_json::{Value, json};

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

const FRIEREN_FILE: &str =
    "[Feibanyama] Frieren Beyond Journeys End - 01 [IQIYI WebRip 2160p HEVC OPUS Multi-Subs].mkv";

#[test]
fn kitsu_page_two_skips_twenty() {
    assert_eq!(
        kitsu::feed_url(&Feed::Popular, 1),
        "https://anime-kitsu.strem.fun/catalog/anime/kitsu-anime-popular.json"
    );
    assert_eq!(
        kitsu::feed_url(&Feed::Popular, 2),
        "https://anime-kitsu.strem.fun/catalog/anime/kitsu-anime-popular/skip=20.json"
    );
    assert_eq!(
        kitsu::feed_url(&Feed::Latest, 3),
        "https://anime-kitsu.strem.fun/catalog/anime/kitsu-anime-airing/skip=40.json"
    );
    assert_eq!(
        kitsu::feed_url(&Feed::Search("sousou no frieren".into()), 1),
        "https://anime-kitsu.strem.fun/catalog/anime/kitsu-anime-list/search=sousou%20no%20frieren.json"
    );
    // a full page means there may be another; a short one means the end
    let (items, more) = kitsu::items(&fixture("kitsu_popular_2.json"), 7_340_000_001);
    assert_eq!(items.len(), 20);
    assert!(more);
    let (items, more) = kitsu::items(&fixture("kitsu_search_frieren.json"), 7_340_000_001);
    assert_eq!(items.len(), 3);
    assert!(!more);
}

#[test]
fn a_kitsu_title_becomes_an_anime_item() {
    let meta = fixture("kitsu_meta_46474.json");
    let description = meta["meta"]["description"].as_str().unwrap();
    let expected = json!({
        "source_id": 7340000001i64,
        "url": "kitsu:46474",
        "title": "Sousou no Frieren",
        "author": "",
        "artist": "",
        "description": description,
        "genre": "Adventure, Comedy",
        "status": 2,
        "thumbnail_url": "https://media.kitsu.app/anime/46474/poster_image/medium-23e1293e41a0b54b6621eb589c3f0d62.jpeg",
        "kind": 1
    });
    assert_eq!(kitsu::details(&meta, 7_340_000_001), expected);
    // the same title in a catalogue row has no status, so it reads as unknown
    let (items, _) = kitsu::items(&fixture("kitsu_search_frieren.json"), 7_340_000_001);
    assert_eq!(items[0]["url"], "kitsu:46474");
    assert_eq!(items[0]["status"], 0);
    assert_eq!(items[0]["kind"], 1);
    assert_eq!(items[0]["genre"], "Adventure, Comedy");
}

#[test]
fn kitsu_episodes_come_newest_first_with_names() {
    let eps = kitsu::episodes(&fixture("kitsu_meta_46474.json"));
    assert_eq!(eps.len(), 28);
    assert_eq!(eps[0]["name"], "Episode 28 · It Would Be Embarrassing When We Met Again");
    assert_eq!(eps[0]["url"], "series/kitsu:46474:28");
    assert_eq!(eps[0]["chapter_number"], 28.0);
    assert_eq!(eps[0]["date_upload"], 1711116000000i64);
    assert_eq!(eps[27]["name"], "Episode 1 · The Journey's End");
    assert_eq!(eps[27]["url"], "series/kitsu:46474:1");
    assert_eq!(eps[27]["chapter_number"], 1.0);
    assert_eq!(eps[27]["date_upload"], 1695996000000i64);
    assert_eq!(eps[27]["scanlator"], "");
}

#[test]
fn a_kitsu_film_has_one_episode() {
    let eps = kitsu::episodes(&fixture("kitsu_meta_11614.json"));
    assert_eq!(eps.len(), 1);
    assert_eq!(eps[0]["name"], "Kimi no Na wa.");
    assert_eq!(eps[0]["url"], "movie/kitsu:11614");
    assert_eq!(eps[0]["chapter_number"], 1.0);
    assert_eq!(eps[0]["date_upload"], 1472169600000i64);
}

fn video_list(v: &Value) -> &Vec<Value> {
    v[0]["videos"].as_array().unwrap()
}

#[test]
fn versions_sort_by_quality_then_sharers() {
    let v = torrentio::versions(&fixture("torrentio_series_kitsu_46474_1.json"), "series/kitsu:46474:1");
    assert_eq!(v.as_array().unwrap().len(), 1);
    assert_eq!(v[0]["name"], "Torrentio");
    assert_eq!(v[0]["lazy"], false);
    assert_eq!(v[0]["token"], "tio|series/kitsu:46474:1");
    let list = video_list(&v);
    assert_eq!(list.len(), 30);
    let mut last = (u64::MAX, u64::MAX);
    for row in list {
        let now = (row["resolution"].as_u64().unwrap(), row["sharers"].as_u64().unwrap());
        assert!(now.0 < last.0 || (now.0 == last.0 && now.1 <= last.1), "{now:?} after {last:?}");
        last = now;
    }
    assert_eq!(list[0]["resolution"], 2160);
    assert_eq!(list[29]["resolution"], 1080);
    // Big Buck Bunny rows: the best 1080p one has the most sharers
    let v = torrentio::versions(&fixture("torrentio_movie_tt1254207.json"), "movie/tt1254207");
    let list = video_list(&v);
    let first_1080 = list.iter().find(|r| r["resolution"] == 1080).unwrap();
    assert_eq!(first_1080["sharers"], 23);
    assert!(list.iter().any(|r| r["resolution"] == 0));
    assert_eq!(list.last().unwrap()["resolution"], 0);
}

#[test]
fn a_version_row_reads_quality_size_sharers() {
    let v = torrentio::versions(&fixture("torrentio_series_kitsu_46474_1.json"), "series/kitsu:46474:1");
    let row = &video_list(&v)[0];
    assert_eq!(
        *row,
        json!({
            "token": "tio|091b1b30d24c4d41759da1b0e24ddfffc89925c4|15",
            "title": "4K · 1.45 GB · 54 sharers",
            "detail": FRIEREN_FILE,
            "url": "",
            "resolution": 2160,
            "preferred": false,
            "headers": {},
            "subtitles": [],
            "audio": [],
            "bytes": 1450000000u64,
            "sharers": 54,
            "languages": [],
            "sub_languages": [],
            "audio_kind": "unknown"
        })
    );
    // a row with no file name: the release line is the detail; no quality: just size and sharers
    let streams = json!({"streams": [{
        "name": "Torrentio\nWEBRip",
        "title": "Some Show S01E01 WEBRip\n👤 1 💾 531.71 MB ⚙️ MagnetDL",
        "infoHash": "ABCDEFABCDEFABCDEFABCDEFABCDEFABCDEFABCD",
        "fileIdx": 3
    }]});
    let v = torrentio::versions(&streams, "series/tt1:1:1");
    let row = &video_list(&v)[0];
    assert_eq!(row["title"], "531.71 MB · 1 sharer");
    assert_eq!(row["detail"], "Some Show S01E01 WEBRip");
    assert_eq!(row["resolution"], 0);
    assert_eq!(row["bytes"], 531710000u64);
    assert_eq!(row["token"], "tio|abcdefabcdefabcdefabcdefabcdefabcdefabcd|3");
}

#[test]
fn version_rows_carry_their_languages() {
    let streams = json!({"streams": [
        {"name": "Torrentio\n1080p", "title": "Made Up Show S01E01 1080p Dual Audio [Hindi - English] ESub\n👤 9 💾 1.2 GB ⚙️ SiteA\nDual Audio / 🇬🇧 / 🇮🇳",
         "infoHash": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "fileIdx": 1},
        {"name": "Torrentio\n720p", "title": "Made Up Show S01E01 720p VOSTFR\n👤 4 💾 400 MB ⚙️ SiteA\n🇫🇷",
         "infoHash": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"},
        {"name": "Torrentio\n480p", "title": "Made Up Show S01E01 480p\n👤 2 💾 200 MB ⚙️ SiteA",
         "infoHash": "cccccccccccccccccccccccccccccccccccccccc"},
    ]});
    let v = torrentio::versions(&streams, "series/tt1:1:1");
    let list = video_list(&v);
    let row = |n: usize| (&list[n]["languages"], &list[n]["sub_languages"], &list[n]["audio_kind"]);
    assert_eq!(row(0), (&json!(["en", "hi"]), &json!(["en"]), &json!("dual")));
    assert_eq!(row(1), (&json!([]), &json!(["fr"]), &json!("unknown")));
    assert_eq!(row(2), (&json!([]), &json!([]), &json!("unknown")));
    // the old fields are all still there, and `audio` is still the list it was
    assert_eq!(list[0]["audio"], json!([]));
    assert_eq!(list[0]["subtitles"], json!([]));
}

#[test]
fn a_row_without_file_index_asks_for_the_largest_file() {
    let json = fixture("torrentio_movie_tt1254207.json");
    let streams = json["streams"].as_array().unwrap();
    let without: Vec<&str> = streams
        .iter()
        .filter(|s| s.get("fileIdx").is_none())
        .map(|s| s["infoHash"].as_str().unwrap())
        .collect();
    assert_eq!(without.len(), 11);
    let v = torrentio::versions(&json, "movie/tt1254207");
    let list = video_list(&v);
    assert_eq!(list.len(), 23);
    for hash in &without {
        let token = format!("tio|{hash}|-1");
        assert!(list.iter().any(|r| r["token"] == token.as_str()), "missing {token}");
    }
    // rows that do have an index keep it
    assert!(list.iter().any(|r| r["token"] == "tio|f181e166e440b355ce73cc8b988f47ad7e8ea6ab|0"));
}

#[test]
fn a_row_without_trackers_still_makes_a_magnet() {
    let hash = "88594aaaf5d0ce3b45e0d9a3c06d6e2f0d7a1b11";
    let bare = torrentio::magnet(hash, &[]);
    assert!(bare.starts_with(&format!("magnet:?xt=urn:btih:{hash}&tr=")), "{bare}");
    assert!(bare.matches("&tr=").count() >= 5);
    // dht entries are not trackers; Torrentio's trackers win over the built-in list
    let magnet = torrentio::magnet(
        hash,
        &["dht:88594aaaf5d0ce3b45e0d9a3c06d6e2f0d7a1b11".to_string(), "tracker:udp://t.example:80/announce".to_string()],
    );
    assert_eq!(magnet, format!("magnet:?xt=urn:btih:{hash}&tr=udp%3A%2F%2Ft.example%3A80%2Fannounce"));
    // a row that has only a dht entry falls back to the built-in list too
    let only_dht = torrentio::magnet(hash, &[format!("dht:{hash}")]);
    assert_eq!(only_dht, bare);
    // the fixtures hold rows with no sources at all
    let json = fixture("torrentio_movie_tt1254207.json");
    assert!(json["streams"].as_array().unwrap().iter().any(|s| s.get("sources").is_none()));
    assert!(torrentio::versions(&json, "movie/tt1254207").is_array());
}

#[test]
fn streams_url_puts_options_before_stream() {
    assert_eq!(
        torrentio::streams_url("https://torrentio.strem.fun", "series/kitsu:46474:1"),
        "https://torrentio.strem.fun/stream/series/kitsu:46474:1.json"
    );
    assert_eq!(
        torrentio::streams_url("https://torrentio.strem.fun/qualityfilter=4k/", "movie/tt1727587"),
        "https://torrentio.strem.fun/qualityfilter=4k/stream/movie/tt1727587.json"
    );
}

#[test]
fn a_configure_link_becomes_the_base() {
    assert_eq!(
        torrentio::base_from_link("stremio://torrentio.strem.fun/qualityfilter=4k/manifest.json").unwrap(),
        "https://torrentio.strem.fun/qualityfilter=4k"
    );
    assert_eq!(
        torrentio::base_from_link("https://torrentio.strem.fun/providers=nyaasi|qualityfilter=4k/manifest.json").unwrap(),
        "https://torrentio.strem.fun/providers=nyaasi|qualityfilter=4k"
    );
    assert_eq!(torrentio::base_from_link("https://torrentio.strem.fun/manifest.json").unwrap(), "https://torrentio.strem.fun");
    assert_eq!(torrentio::base_from_link("  https://torrentio.strem.fun/ ").unwrap(), "https://torrentio.strem.fun");
    let bad = "That is not a link from Torrentio's configure page";
    for link in [
        "stremio://example.com/qualityfilter=4k/manifest.json",
        "https://torrentio.strem.fun.evil.example/manifest.json",
        "https://torrentio.strem.fun@evil.example/manifest.json",
        "http://torrentio.strem.fun/manifest.json",
        "ftp://torrentio.strem.fun/manifest.json",
        "torrentio.strem.fun",
        "",
    ] {
        assert_eq!(torrentio::base_from_link(link), Err(bad.to_string()), "{link}");
    }
}

#[test]
fn a_title_id_makes_the_meta_address() {
    assert_eq!(kitsu::meta_url("kitsu:46474"), Ok("https://anime-kitsu.strem.fun/meta/anime/kitsu:46474.json".to_string()));
    // an id that could change the address is refused
    assert!(kitsu::meta_url("kitsu:1/../x").is_err());
    assert!(kitsu::meta_url("a?b").is_err());
    assert!(kitsu::meta_url("").is_err());
}

#[test]
fn rows_with_a_bad_hash_or_file_index_are_left_out() {
    let good = "091b1b30d24c4d41759da1b0e24ddfffc89925c4";
    let json = json!({"streams": [
        {"name": "Torrentio\n1080p", "title": "x\n👤 3 💾 1 GB ⚙️ s", "infoHash": good, "fileIdx": 2},
        {"name": "Torrentio\n1080p", "title": "x\n👤 3 💾 1 GB ⚙️ s", "infoHash": "not-a-hash", "fileIdx": 2},
        {"name": "Torrentio\n1080p", "title": "x\n👤 3 💾 1 GB ⚙️ s", "infoHash": "abc", "fileIdx": 2},
        {"name": "Torrentio\n1080p", "title": "x\n👤 3 💾 1 GB ⚙️ s", "infoHash": good, "fileIdx": -5},
        {"name": "Torrentio\n1080p", "title": "x\n👤 3 💾 1 GB ⚙️ s", "infoHash": good},
    ]});
    let v = torrentio::versions(&json, "series/kitsu:1:1");
    let tokens: Vec<&str> = v[0]["videos"].as_array().unwrap().iter().map(|r| r["token"].as_str().unwrap()).collect();
    assert_eq!(tokens, vec![format!("tio|{good}|2"), format!("tio|{good}|-1")]);
}

#[test]
fn a_rows_trackers_are_kept_by_hash_and_join_the_built_in_ones() {
    let a = "091b1b30d24c4d41759da1b0e24ddfffc89925c4";
    let json = json!({"streams": [
        {"infoHash": a, "sources": ["tracker:udp://t.example:1/announce", "dht:aaaa", "tracker:http://u.example/a"]},
        {"infoHash": "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB"},
        {"infoHash": "bad", "sources": ["tracker:udp://skip"]},
    ]});
    let map = torrentio::trackers_by_hash(&json);
    assert_eq!(map[0], (a.to_string(), vec!["tracker:udp://t.example:1/announce".to_string(), "tracker:http://u.example/a".to_string()]));
    assert_eq!(map.len(), 2);
    assert!(map[1].1.is_empty());
    assert_eq!(map[1].0, "b".repeat(40));
    let m = torrentio::magnet_plus(a, &map[0].1);
    let own = m.find("t.example").expect("own tracker");
    let built_in = m.find("opentrackr").expect("built-in tracker");
    assert!(own < built_in, "the row's trackers come first: {m}");
    assert!(m.contains("u.example"));
    assert_eq!(m.matches("&tr=").count(), 2 + 8);
}
