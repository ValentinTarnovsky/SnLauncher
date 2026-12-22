//! Frees the disk space of game files nothing needs any more. Lunar publishes a new build of a
//! version almost every day, and each one brings hundreds of MB to `store`, `builds` and
//! `natives`; only the last one that ran of each version is ever started again.
//!
//! Kept: everything named by a saved API answer (`cache/launch-*.json`, one per version and
//! module: what an offline launch uses), whatever a running client has on its command line, and
//! anything used in the last day. All of it is downloaded again if it is ever needed.

use crate::download::{self, HashCache};
use crate::error::Result;
use crate::lock::{FileLock, lock_path};
use crate::lunar::api::{self, ArtifactKind, Fetched};
use crate::{natives, store};
use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Nothing used this recently is deleted: a client being started is not on any list yet.
const GRACE: Duration = Duration::from_secs(24 * 60 * 60);

/// Ends of the names of temporary files and folders a crash can leave behind.
const LEFTOVERS: [&str; 3] = [".snl-part", ".snl-staging", ".snl-old"];

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Freed {
    pub items: usize,
    pub bytes: u64,
}

impl Freed {
    fn add(&mut self, bytes: u64) {
        self.items += 1;
        self.bytes += bytes;
    }
}

/// Notes that a build or natives folder was used now, on its marker file.
pub fn mark_used(marker: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(marker) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// What must stay.
#[derive(Default)]
struct Needed {
    builds: HashSet<String>,
    natives: HashSet<String>,
    files: HashSet<String>,
    cache: HashSet<String>,
}

impl Needed {
    fn of(answers: &[Fetched]) -> Self {
        let mut n = Self::default();
        for a in answers {
            n.builds.insert(store::build_key(&a.meta));
            n.natives.insert(natives::key(&a.meta));
            let artifacts = a.meta.launch_type_data.artifacts.iter();
            n.files.extend(
                artifacts
                    .filter(|x| x.kind != ArtifactKind::Other)
                    .map(|x| x.sha1.to_lowercase()),
            );
            n.cache.extend(download::index_files(&a.raw));
            if let Some(hash) = a.meta.base_modpack.as_ref().and_then(|p| p.hash.as_ref()) {
                n.cache.insert(crate::runner::modpack_file(hash));
            }
        }
        n
    }
}

/// Deletes what nothing needs. `in_use`: the paths on the command lines of the clients running
/// now, in lower case. The caller makes sure no launch is preparing files meanwhile.
pub fn sweep(app_dir: &Path, in_use: &[String], now: SystemTime) -> Result<Freed> {
    let cache_dir = app_dir.join("cache");
    if !cache_dir.is_dir() {
        return Ok(Freed::default());
    }
    let needed = Needed::of(&api::all_cached(&cache_dir)?);
    let old = |p: &Path| {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .is_ok_and(|t| now.duration_since(t).is_ok_and(|age| age > GRACE))
    };
    let mut freed = Freed::default();

    for (folder, keep, marker, lock) in [
        ("builds", &needed.builds, store::DONE, "build"),
        ("natives", &needed.natives, natives::DONE_MARKER, "natives"),
    ] {
        for dir in children(&app_dir.join(folder)) {
            let key = name_of(&dir);
            let path = dir.to_string_lossy().to_lowercase();
            // Only folders these modules made and finished; leftovers go below.
            if keep.contains(&key)
                || !old(&dir.join(marker))
                || in_use.iter().any(|a| a.contains(&path))
            {
                continue;
            }
            let Some(_l) = FileLock::try_acquire(&lock_path(app_dir, &format!("{lock}-{key}")))
            else {
                continue;
            };
            // Renamed first: Windows refuses while anything inside is open, and then it stays
            // whole instead of half deleted.
            let aside =
                dir.with_file_name(format!(".{key}.{}.snl-old", uuid::Uuid::new_v4().simple()));
            if std::fs::rename(&dir, &aside).is_ok() {
                let size = own_size(&aside);
                if std::fs::remove_dir_all(&aside).is_ok() {
                    freed.add(size);
                }
            }
        }
    }

    // A file of the store still linked from a build takes no space of its own.
    for shelf in children(&app_dir.join("store")) {
        for file in children(&shelf) {
            let name = name_of(&file);
            let is_sha = name.len() == 40 && name.bytes().all(|b| b.is_ascii_hexdigit());
            if is_sha && !needed.files.contains(&name) && old(&file) && links(&file) == Some(1) {
                remove_file(&file, &mut freed);
            }
        }
        clear_leftovers(&shelf, &old, &mut freed);
        // Goes only when empty.
        let _ = std::fs::remove_dir(&shelf);
    }

    for file in children(&cache_dir) {
        let name = name_of(&file);
        let replaced = ["ui-index-", "textures-index-", "modpack-"]
            .iter()
            .any(|p| name.starts_with(p));
        if replaced && !needed.cache.contains(&name) && old(&file) {
            remove_file(&file, &mut freed);
        }
    }
    for folder in ["builds", "natives", "cache"] {
        clear_leftovers(&app_dir.join(folder), &old, &mut freed);
    }

    if freed.items > 0 {
        let file = download::hash_cache_file(app_dir);
        let mut hashes = HashCache::load(&file);
        hashes.prune();
        hashes.save(&file)?;
    }
    Ok(freed)
}

fn children(dir: &Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

fn name_of(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn remove_file(file: &Path, freed: &mut Freed) {
    let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    if std::fs::remove_file(file).is_ok() {
        freed.add(size);
    }
}

fn clear_leftovers(dir: &Path, old: &dyn Fn(&Path) -> bool, freed: &mut Freed) {
    for p in children(dir) {
        let name = name_of(&p);
        if !LEFTOVERS.iter().any(|end| name.ends_with(end)) || !old(&p) {
            continue;
        }
        if p.is_dir() {
            let size = own_size(&p);
            if std::fs::remove_dir_all(&p).is_ok() {
                freed.add(size);
            }
        } else {
            remove_file(&p, freed);
        }
    }
}

/// What deleting `dir` gives back: its files that are not linked from anywhere else.
fn own_size(dir: &Path) -> u64 {
    children(dir)
        .iter()
        .map(|p| {
            if p.is_dir() {
                own_size(p)
            } else if links(p) == Some(1) {
                std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
            } else {
                0
            }
        })
        .sum()
}

/// How many names the file has on disk, `None` when it cannot be read.
fn links(file: &Path) -> Option<u32> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let f = std::fs::File::open(file).ok()?;
    // SAFETY: zeroed POD struct.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a handle borrowed from a live `File` and a valid out pointer.
    let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle().cast(), &mut info) };
    (ok != 0).then_some(info.nNumberOfLinks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use std::path::PathBuf;

    /// An API answer whose files all hold `text`, as saved after a launch.
    fn answer(text: &str) -> String {
        let sha = sha1_smol::Sha1::from(text).digest().to_string();
        let mut out = api::tests::SAMPLE.to_string();
        for fake in ["aa", "bb", "cc", "dd"] {
            out = out.replace(
                &format!("\"sha1\":\"{fake}\""),
                &format!("\"sha1\":\"{sha}\""),
            );
        }
        out
    }

    /// Makes the store files, the build and a natives folder of `answer`, as a launch does.
    fn install(app: &Path, text: &str) -> (PathBuf, PathBuf, PathBuf) {
        let meta = api::parse(&answer(text)).unwrap();
        let sha = &meta.launch_type_data.artifacts[0].sha1;
        let s = Store::new(app);
        let file = s.path_of(sha).unwrap();
        download::write_atomic(&file, text.as_bytes()).unwrap();
        let mut cache = HashCache::load(&download::hash_cache_file(app));
        let build = s.build_dir(&mut cache, &app.join("builds"), &meta).unwrap();
        cache.save(&download::hash_cache_file(app)).unwrap();
        let n = app.join("natives").join(natives::key(&meta));
        std::fs::create_dir_all(&n).unwrap();
        std::fs::write(n.join("lib.dll"), text).unwrap();
        std::fs::write(n.join(natives::DONE_MARKER), "x").unwrap();
        (file, build, n)
    }

    #[test]
    fn only_what_no_launch_needs_goes() {
        let d = tempfile::tempdir().unwrap();
        let app = d.path();
        let old = install(app, "yesterday's build");
        let running = install(app, "the build a client runs");
        let new = install(app, "today's build");
        let cache = app.join("cache");
        std::fs::write(
            cache.join("launch-1.21.11-fabric.json"),
            answer("today's build"),
        )
        .unwrap();
        std::fs::write(cache.join("textures-index-0123456789abcdef.txt"), "old").unwrap();
        std::fs::write(cache.join("versions-lunar.json"), "{}").unwrap();
        std::fs::create_dir_all(app.join("builds").join(".x.1.snl-staging")).unwrap();
        std::fs::write(cache.join(".a.json.1.snl-part"), "half").unwrap();
        let in_use = [
            format!("-djava.library.path={}", running.2.display()).to_lowercase(),
            running.1.display().to_string().to_lowercase(),
        ];

        // Just used: nothing goes yet.
        let soon = SystemTime::now() + Duration::from_secs(3600);
        assert_eq!(sweep(app, &in_use, soon).unwrap(), Freed::default());

        let later = SystemTime::now() + GRACE + Duration::from_secs(60);
        let freed = sweep(app, &in_use, later).unwrap();
        for gone in [&old.0, &old.1, &old.2] {
            assert!(!gone.exists(), "{}", gone.display());
        }
        for kept in [&running.0, &running.1, &running.2, &new.0, &new.1, &new.2] {
            assert!(kept.exists(), "{}", kept.display());
        }
        assert_eq!(
            std::fs::read(new.1.join("lunar.jar")).unwrap(),
            b"today's build"
        );
        let left: Vec<String> = children(&cache).iter().map(|p| name_of(p)).collect();
        assert!(
            !left
                .iter()
                .any(|n| n.contains("index") || n.ends_with(".snl-part"))
        );
        assert!(left.iter().any(|n| n == "versions-lunar.json"));
        assert_eq!(children(&app.join("builds")).len(), 2, "no staging left");
        // The build, its natives, its store file, the index and two leftovers.
        assert_eq!(freed.items, 6);
        assert!(freed.bytes >= 2 * "yesterday's build".len() as u64);
        assert_eq!(sweep(app, &in_use, later).unwrap(), Freed::default());
    }

    #[test]
    fn a_build_with_an_open_file_stays_whole() {
        let d = tempfile::tempdir().unwrap();
        let (_, build, _) = install(d.path(), "open");
        let held = std::fs::File::open(build.join("lunar.jar")).unwrap();
        let later = SystemTime::now() + GRACE + Duration::from_secs(60);
        sweep(d.path(), &[], later).unwrap();
        assert!(build.join("lunar.jar").is_file() && build.join("common.jar").is_file());
        drop(held);
        sweep(d.path(), &[], later).unwrap();
        assert!(!build.exists());
    }

    #[test]
    fn an_answer_that_cannot_be_read_stops_the_sweep() {
        let d = tempfile::tempdir().unwrap();
        let (_, build, _) = install(d.path(), "x");
        let name = d.path().join("cache").join("launch-9-fabric.json");
        std::fs::create_dir_all(&name).unwrap(); // a folder: reading it fails
        let later = SystemTime::now() + GRACE + Duration::from_secs(60);
        assert!(sweep(d.path(), &[], later).is_err());
        std::fs::remove_dir(&name).unwrap();
        let whole = answer("x");
        std::fs::write(&name, &whole[..whole.len() / 2]).unwrap(); // cut short
        assert!(sweep(d.path(), &[], later).is_err());
        assert!(build.exists());
    }
}
