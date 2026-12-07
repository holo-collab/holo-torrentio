//! The store: which downloaded videos are kept, what to throw away, and whether a new one fits.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Room always left free on the disk, over the file being played.
const SPARE: u64 = 200_000_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kept {
    pub hash: String,
    pub bytes: u64,
    pub last_watched_ms: u64,
}

/// What to delete so the store gets under [limit] bytes: the longest-unwatched first. What is
/// playing is never listed, even when it alone is over the limit (then everything else goes).
pub fn to_evict(kept: &[Kept], limit: u64, playing: &[String]) -> Vec<String> {
    let mut total: u64 = kept.iter().map(|k| k.bytes).sum();
    let mut order: Vec<&Kept> = kept.iter().filter(|k| !playing.contains(&k.hash)).collect();
    order.sort_by_key(|k| k.last_watched_ms);
    let mut out = Vec::new();
    for k in order {
        if total <= limit {
            break;
        }
        total -= k.bytes;
        out.push(k.hash.clone());
    }
    out
}

fn size_words(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{} MB", bytes.div_ceil(1_000_000))
    }
}

/// Whether a file of [file_bytes] fits on a disk with [free_bytes] free, keeping 200 MB spare.
pub fn room_for(free_bytes: u64, file_bytes: u64) -> Result<(), String> {
    if free_bytes >= file_bytes.saturating_add(SPARE) {
        Ok(())
    } else {
        Err(format!("Not enough free space: this version needs {}", size_words(file_bytes)))
    }
}

/// Free bytes on the disk holding [path].
pub fn free_space(path: &Path) -> std::io::Result<u64> {
    fs4::available_space(path)
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Index {
    kept: Vec<Kept>,
}

/// The list of kept videos, saved as `store.json` in the data folder.
pub struct Store {
    file: PathBuf,
    index: Index,
}

impl Store {
    /// Reads `<dir>/store.json`; a missing or unreadable file gives an empty store.
    pub fn load(dir: &Path) -> Store {
        let file = dir.join("store.json");
        let index = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        Store { file, index }
    }

    /// Writes the list through a temporary file, so a crash never leaves half of it.
    pub fn save(&self) -> std::io::Result<()> {
        if let Some(dir) = self.file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(&self.index).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, &self.file)
    }

    pub fn kept(&self) -> &[Kept] {
        &self.index.kept
    }

    /// Marks [hash] as watched at [now_ms]; adds it (size not known yet) when new.
    pub fn touch(&mut self, hash: &str, now_ms: u64) {
        match self.index.kept.iter_mut().find(|k| k.hash == hash) {
            Some(k) => k.last_watched_ms = now_ms,
            None => self.index.kept.push(Kept { hash: hash.to_string(), bytes: 0, last_watched_ms: now_ms }),
        }
    }

    /// Records how many bytes [hash] takes on disk.
    pub fn set_bytes(&mut self, hash: &str, bytes: u64) {
        if let Some(k) = self.index.kept.iter_mut().find(|k| k.hash == hash) {
            k.bytes = bytes;
        }
    }

    pub fn remove(&mut self, hash: &str) {
        self.index.kept.retain(|k| k.hash != hash);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(hash: &str, mb: u64, at: u64) -> Kept {
        Kept { hash: hash.into(), bytes: mb * 1_000_000, last_watched_ms: at }
    }

    #[test]
    fn the_oldest_watched_goes_first_until_under_the_limit() {
        let kept = [k("new", 400, 300), k("old", 400, 100), k("mid", 400, 200)];
        // 1200 MB kept, limit 900: only the oldest has to go
        assert_eq!(to_evict(&kept, 900_000_000, &[]), vec!["old"]);
        // limit 500: oldest, then the middle one
        assert_eq!(to_evict(&kept, 500_000_000, &[]), vec!["old", "mid"]);
        assert!(to_evict(&kept, 1_200_000_000, &[]).is_empty());
    }

    #[test]
    fn what_is_playing_is_never_evicted_even_over_the_limit() {
        let kept = [k("playing", 400, 1), k("other", 400, 500)];
        assert_eq!(to_evict(&kept, 500_000_000, &["playing".into()]), vec!["other"]);
        assert!(to_evict(&kept, 100, &["playing".into(), "other".into()]).is_empty());
    }

    #[test]
    fn one_file_bigger_than_the_limit_still_plays_and_everything_else_goes() {
        let kept = [k("big", 3000, 5), k("a", 100, 1), k("b", 100, 2)];
        let out = to_evict(&kept, 2_000_000_000, &["big".into()]);
        assert_eq!(out, vec!["a", "b"]);
    }

    #[test]
    fn a_disk_without_room_says_so() {
        assert_eq!(
            room_for(1_000_000_000, 1_400_000_000),
            Err("Not enough free space: this version needs 1.4 GB".to_string())
        );
        // keeps 200 MB spare: 1 GB free fits 800 MB, not 801 MB
        assert!(room_for(1_000_000_000, 800_000_000).is_ok());
        assert!(room_for(1_000_000_000, 800_000_001).is_err());
        assert_eq!(room_for(0, 450_000_000), Err("Not enough free space: this version needs 450 MB".to_string()));
    }

    #[test]
    fn the_index_survives_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Store::load(dir.path());
        s.touch("aaa", 10);
        s.set_bytes("aaa", 123);
        s.touch("bbb", 20);
        s.touch("aaa", 30);
        s.remove("bbb");
        s.save().unwrap();
        let again = Store::load(dir.path());
        assert_eq!(again.kept(), &[Kept { hash: "aaa".into(), bytes: 123, last_watched_ms: 30 }]);
        // a damaged file gives an empty store, not a crash
        std::fs::write(dir.path().join("store.json"), b"{not json").unwrap();
        assert!(Store::load(dir.path()).kept().is_empty());
    }

    #[test]
    fn free_space_reads_the_disk() {
        assert!(free_space(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap() > 0);
    }
}
