//! One file chosen out of a several-file torrent whose files do not start or end on piece
//! boundaries: the chosen file must finish, and its first and last bytes must be readable.

use std::{
    io::SeekFrom,
    path::Path,
    time::{Duration, Instant},
};

use holo_torrentio_engine::{Config, Engine};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

fn config(folder: &Path, state: &Path) -> Config {
    Config {
        folder: folder.to_path_buf(),
        state_dir: state.to_path_buf(),
        port: 0,
        down_limit: 0,
        up_limit: 0,
        dht: false,
        trackers: false,
        hash_folders: false,
    }
}

fn bytes(len: usize, salt: u8) -> Vec<u8> {
    (0..len).map(|i| (((i * 31 + i / 7) % 251) as u8) ^ salt).collect()
}

#[test]
fn the_chosen_file_of_a_pack_finishes_and_its_edges_read_when_files_share_pieces() {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let share = tmp.path().join("share");
    let dir = share.join("Movie.Pack");
    std::fs::create_dir_all(&dir).unwrap();
    // pieces are 256 KiB: none of these sizes is a multiple of that, so the film's first and last
    // pieces also hold bytes of its neighbours
    let files = [("a-extras.bin", 777_001usize, 1u8), ("m-Movie.mkv", 5_000_003, 2), ("z-cover.jpg", 300_017, 3)];
    let mut data = Vec::new();
    for (name, len, salt) in files {
        let d = bytes(len, salt);
        std::fs::write(dir.join(name), &d).unwrap();
        data.push(d);
    }
    let torrent = holo_torrentio_engine::create_torrent_for(&dir).unwrap();
    let seeder = Engine::start(config(&share, &tmp.path().join("seed-state"))).unwrap();
    let s = seeder.add_bytes(&torrent).unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    while !seeder.stats().iter().any(|x| x.id == s.id && x.finished) {
        assert!(Instant::now() < end, "seeder never checked its files");
        std::thread::sleep(Duration::from_millis(100));
    }
    let port = seeder.listen_port().unwrap();

    let down = Engine::start(config(&tmp.path().join("down"), &tmp.path().join("down-state"))).unwrap();
    let added = down.add_bytes_with_peer_paused(&torrent, ("127.0.0.1", port)).unwrap();
    let stat = down.stats().into_iter().find(|x| x.id == added.id).unwrap();
    let film = stat.files.iter().position(|f| f.name.ends_with("m-Movie.mkv")).expect("film in torrent");
    let offset: u64 = stat.files[..film].iter().map(|f| f.size).sum();
    assert!(offset % (256 * 1024) != 0 && (offset + stat.files[film].size) % (256 * 1024) != 0, "the film must not sit on piece edges");
    down.select_files(added.id, &[film]).unwrap();
    down.resume(added.id).unwrap();

    let expect = data[1].clone();
    let h = down.handle();
    let mut stream = h.block_on(async { down.open_stream(added.id, film).await }).unwrap();
    let first_last = h.block_on(async {
        tokio::time::timeout(Duration::from_secs(30), async {
            let mut first = vec![0u8; 65_536];
            stream.read_exact(&mut first).await.unwrap();
            stream.seek(SeekFrom::End(-65_536)).await.unwrap();
            let mut last = Vec::new();
            stream.read_to_end(&mut last).await.unwrap();
            (first, last)
        })
        .await
    });
    let (first, last) = first_last.expect("the first or last bytes of the chosen file never arrived within 30 s");
    assert!(first == expect[..65_536], "first bytes differ");
    assert!(last == expect[expect.len() - 65_536..], "last bytes differ");

    // the whole chosen file completes by itself
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let st = down.stats().into_iter().find(|x| x.id == added.id).unwrap();
        if st.files[film].done == st.files[film].size {
            break;
        }
        assert!(Instant::now() < end, "the chosen file stopped at {} of {} bytes", st.files[film].done, st.files[film].size);
        std::thread::sleep(Duration::from_millis(200));
    }
    drop(stream);
}
