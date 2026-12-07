//! Saving torrents under names Android's shared storage accepts.
//!
//! Android refuses to create files or folders whose names contain
//! `" * / : < > ? \ |` or control characters ("Operation not permitted"), and
//! torrent names often have them ("Part 1: The Start"). This storage works
//! like librqbit's own, but swaps each of those for a look-alike that is
//! allowed (`:` → `：`), and keeps every name within 255 bytes.

use std::{
    any::TypeId,
    fs::{File, OpenOptions},
    path::{Component, Path, PathBuf},
    sync::RwLock,
};

use anyhow::Context;
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{
        BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage, filesystem::FilesystemStorageFactory,
    },
};

/// One file or folder name, made acceptable to Android.
pub fn safe_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| match c {
            ':' => '：',
            '*' => '＊',
            '?' => '？',
            '"' => '＂',
            '<' => '＜',
            '>' => '＞',
            '|' => '｜',
            '\\' => '＼',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    // Windows refuses names ending in a dot or space, and ".." must never climb out of a folder
    let kept = out.trim_end_matches(['.', ' ']).len();
    out.replace_range(kept.., &"_".repeat(out.len() - kept));
    // and device names (CON, NUL, COM1 ...), with or without a file type
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && matches!(stem.as_bytes()[3], b'1'..=b'9'));
    if device {
        out.insert(0, '_');
    }
    // Names are limited to 255 bytes; keep the ending (it holds the file type)
    if out.len() > MAX_NAME {
        let ext = out.rfind('.').filter(|&i| out.len() - i <= 16).map(|i| out[i..].to_string()).unwrap_or_default();
        let mut cut = MAX_NAME - ext.len();
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out.truncate(cut);
        out.push_str(&ext);
    }
    out
}

const MAX_NAME: usize = 255;

/// Fills [buf] from [file] at [offset] without moving a shared position.
#[cfg(unix)]
fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::read_exact_at(file, buf, offset)
}

/// Writes all of [buf] into [file] at [offset] without moving a shared position.
#[cfg(unix)]
fn write_all_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<()> {
    std::os::unix::fs::FileExt::write_all_at(file, buf, offset)
}

/// Windows has no whole-buffer calls: each call may read or write less, so loop.
#[cfg(windows)]
fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(windows)]
fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> std::io::Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        match file.seek_write(buf, offset) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                buf = &buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// [path] with every part made safe; parts like ".." are dropped.
pub fn safe_relative(path: &Path) -> PathBuf {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(safe_name(&s.to_string_lossy())),
            _ => None,
        })
        .collect()
}

/// A torrent's own folder below the download folder, as librqbit names it: none for a
/// single file, else the torrent's name (or, without one, its longest file's name).
pub fn folder_name(m: &TorrentMetadata) -> PathBuf {
    if m.file_infos.len() < 2 {
        return PathBuf::new();
    }
    if let Some(name) = m.info.name().filter(|n| !n.is_empty()) {
        return PathBuf::from(name.as_ref());
    }
    m.file_infos
        .iter()
        .max_by_key(|f| f.len)
        .and_then(|f| f.relative_filename.file_stem())
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// The folder a torrent lives in below the download folder: with [by_hash], one named for its
/// hash (so two torrents never share a file), holding [own] as the torrent names it.
pub fn torrent_folder(by_hash: bool, hash: &str, own: PathBuf) -> PathBuf {
    if by_hash { PathBuf::from(hash).join(own) } else { own }
}

/// Where a torrent's file really is, below [root], with every name made safe.
pub fn on_disk(root: &Path, folder: &Path, relative: &Path) -> PathBuf {
    root.join(safe_relative(folder)).join(safe_relative(relative))
}

#[derive(Clone)]
pub struct SafeStorageFactory {
    pub root: PathBuf,
    /// Each torrent in a folder named for its hash.
    pub by_hash: bool,
}

impl StorageFactory for SafeStorageFactory {
    type Storage = SafeStorage;

    fn create(&self, shared: &ManagedTorrentShared, metadata: &TorrentMetadata) -> anyhow::Result<SafeStorage> {
        let folder = torrent_folder(self.by_hash, &shared.info_hash.as_string(), folder_name(metadata));
        Ok(SafeStorage { root: self.root.clone(), folder, files: Vec::new() })
    }

    // librqbit only saves torrents kept by its own file storage; this is that, with other names
    fn is_type_id(&self, type_id: TypeId) -> bool {
        type_id == TypeId::of::<Self>() || type_id == TypeId::of::<FilesystemStorageFactory>()
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

pub struct SafeStorage {
    root: PathBuf,
    /// The torrent's own folder below [root], as the torrent names it.
    folder: PathBuf,
    /// One per file in the torrent; None for padding files and once handed on by [take].
    files: Vec<RwLock<Option<File>>>,
}

impl SafeStorage {
    fn with<T>(&self, id: usize, f: impl FnOnce(&File) -> std::io::Result<T>) -> anyhow::Result<T> {
        let slot = self.files.get(id).context("no such file")?;
        let guard = slot.read().map_err(|_| anyhow::anyhow!("file lock poisoned"))?;
        let file = guard.as_ref().context("file not open")?;
        Ok(f(file)?)
    }

    fn path(&self, relative: &Path) -> PathBuf {
        on_disk(&self.root, &self.folder, relative)
    }
}

impl TorrentStorage for SafeStorage {
    fn init(&mut self, _shared: &ManagedTorrentShared, metadata: &TorrentMetadata) -> anyhow::Result<()> {
        let mut files = Vec::with_capacity(metadata.file_infos.len());
        for fi in metadata.file_infos.iter() {
            if fi.attrs.padding {
                files.push(RwLock::new(None));
                continue;
            }
            let full = self.path(&fi.relative_filename);
            std::fs::create_dir_all(full.parent().context("no parent folder")?)
                .with_context(|| format!("error creating the folder for {full:?}"))?;
            // Existing files are kept and checked: that is how a download resumes
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(&full)
                .with_context(|| format!("error opening {full:?} in read/write mode"))?;
            files.push(RwLock::new(Some(file)));
        }
        self.files = files;
        Ok(())
    }

    fn pread_exact(&self, file_id: usize, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        self.with(file_id, |f| read_exact_at(f, buf, offset))
    }

    fn pwrite_all(&self, file_id: usize, offset: u64, buf: &[u8]) -> anyhow::Result<()> {
        self.with(file_id, |f| write_all_at(f, buf, offset))
    }

    fn remove_file(&self, _file_id: usize, filename: &Path) -> anyhow::Result<()> {
        Ok(std::fs::remove_file(self.path(filename))?)
    }

    fn remove_directory_if_empty(&self, path: &Path) -> anyhow::Result<()> {
        let dir = self.path(path);
        if dir.is_dir() && std::fs::read_dir(&dir)?.next().is_none() {
            std::fs::remove_dir(&dir).with_context(|| format!("error removing {dir:?}"))?;
        }
        Ok(())
    }

    fn ensure_file_length(&self, file_id: usize, length: u64) -> anyhow::Result<()> {
        self.with(file_id, |f| f.set_len(length))
    }

    /// Hands the open files to a new storage and leaves this one empty (used when pausing).
    fn take(&self) -> anyhow::Result<Box<dyn TorrentStorage>> {
        let files = self
            .files
            .iter()
            .map(|slot| RwLock::new(slot.write().ok().and_then(|mut f| f.take())))
            .collect();
        Ok(Box::new(SafeStorage { root: self.root.clone(), folder: self.folder.clone(), files }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_characters_become_look_alikes() {
        assert_eq!(safe_name(r#"a:b*c?d"e<f>g|h\i"#), "a：b＊c？d＂e＜f＞g｜h＼i");
        assert_eq!(safe_name("tab\there"), "tab_here");
        assert_eq!(safe_name("Normal name (1).mkv"), "Normal name (1).mkv");
    }

    #[test]
    fn long_names_are_cut_to_255_bytes_keeping_the_file_type() {
        let long = format!("{}.webp", "あ".repeat(120));
        let safe = safe_name(&long);
        assert!(safe.len() <= 255, "{} bytes", safe.len());
        assert!(safe.ends_with(".webp"));
    }

    #[test]
    fn paths_are_made_safe_inside_the_root() {
        let root = Path::new("/dl");
        assert_eq!(
            on_disk(root, Path::new("Part 1: Start"), Path::new("cd:1/01?.mp3")),
            PathBuf::from("/dl/Part 1： Start/cd：1/01？.mp3")
        );
        assert_eq!(on_disk(root, Path::new(""), Path::new("../x:y")), PathBuf::from("/dl/x：y"));
    }

    #[test]
    fn windows_device_names_and_trailing_dots_are_made_safe_everywhere() {
        for bad in ["NUL.mkv", "nul", "CON", "con.txt", "Prn.a.b", "AUX", "COM1.mkv", "lpt9", "LPT3.srt"] {
            let safe = safe_name(bad);
            assert_ne!(safe.to_ascii_lowercase(), bad.to_ascii_lowercase(), "{bad}");
            assert!(safe.ends_with(&bad[bad.find('.').unwrap_or(bad.len())..]), "{bad} -> {safe}: keeps its file type");
        }
        // names that only look like devices are left alone
        assert_eq!(safe_name("console.mkv"), "console.mkv");
        assert_eq!(safe_name("COM10.mkv"), "COM10.mkv");
        assert_eq!(safe_name("Episode 1."), "Episode 1_");
        assert_eq!(safe_name("name. "), "name__");
        assert_eq!(safe_name("a.b"), "a.b");
        // nothing a name can be lets it climb out of a folder or be empty
        for n in [".", "..", "...", " "] {
            let s = safe_name(n);
            assert!(!s.is_empty() && !s.ends_with('.') && !s.ends_with(' ') && s != "." && s != "..", "{n:?} -> {s:?}");
        }
    }

    #[test]
    fn each_torrent_can_live_in_a_folder_of_its_hash() {
        assert_eq!(torrent_folder(true, "ab12", PathBuf::from("Pack")), PathBuf::from("ab12/Pack"));
        assert_eq!(torrent_folder(true, "ab12", PathBuf::new()), PathBuf::from("ab12"));
        assert_eq!(torrent_folder(false, "ab12", PathBuf::from("Pack")), PathBuf::from("Pack"));
        // a folder called ".." stays inside the hash folder
        let root = Path::new("/dl");
        assert_eq!(on_disk(root, &torrent_folder(true, "ab12", PathBuf::from("..")), Path::new("x.mkv")), PathBuf::from("/dl/ab12/x.mkv"));
    }

    #[test]
    fn reads_and_writes_at_an_offset() {
        let path = std::env::temp_dir().join(format!("safe_names_at_{}", std::process::id()));
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&path).unwrap();
        file.set_len(32).unwrap();
        write_all_at(&file, b"abc", 10).unwrap();
        let mut got = [0u8; 3];
        read_exact_at(&file, &mut got, 10).unwrap();
        assert_eq!(&got, b"abc");
        // past the end is an error, not a short read
        assert!(read_exact_at(&file, &mut [0u8; 8], 28).is_err());
        drop(file);
        std::fs::remove_file(&path).ok();
    }
}
