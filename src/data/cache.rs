//! The keyed file cache: one file per key, bounded by size and by count.
//!
//! Ported from `app/src/main/java/gh/shizkmoon/yawworld/data/location/KeyedFileCache.kt`
//! with the on-disk layout unchanged, so a build of the client that hands this cache its old
//! `filesDir` reads the documents the Kotlin cache wrote, and vice versa:
//!
//! - the entry is `<root>/<name>.json` and its content is the value, raw, with no header and no envelope;
//! - `<name>` comes from [`KeyPolicy`], applied in one place, so no cache can forget to validate a
//!   key before it becomes a path;
//! - an entry shorter than 2 bytes or longer than `max_bytes` is a miss: an empty or truncated
//!   file is a half-written value, not a document;
//! - the directory is not `.tmp`-and-rename. Kotlin writes straight to the entry and lets a
//!   truncated file come back as a miss, and the `2..=max_bytes` bound is what catches it. A cache
//!   is disposable; a second file per entry is more state than the guarantee is worth.
//!
//! **Freshness is the caller's.** Kotlin's `KeyedFileCache` records no TTL, and its one time-based
//! rule cannot be one: `RemoteCampusBasemapRepository.build`
//! (`data/location/RemoteCampusBasemapRepository.kt:39-47`) re-believes an "this campus really has
//! no roads in OSM" answer for `CampusBasemapCache.EMPTY_RETRY_MILLIS` (seven days) by reading the
//! `fetchedAtMillis` the *document* carries, and believes a good document forever. The decision is a
//! property of the content, not of the entry, so a per-entry file TTL could not express it, and
//! storing one would mean a sidecar file and a second partial-write mode. So the entry's
//! last-modified time is the clock and [`Freshness`] is the caller's: pass `None` to believe an
//! entry forever (what the basemap and the road network do today), or a ttl to make an old value a
//! miss.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use super::Frame;

/// Which strings may become a file name.
///
/// This is the `fileNameFor` lambda each Kotlin cache passes to `KeyedFileCache`, collapsed into
/// the two rules that exist today. A key the policy rejects is a miss and a refused write; it is
/// never an error and never a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPolicy {
    /// Letters, digits and `-`, 6 to 40 characters.
    ///
    /// The basemap's `campus_30250-120113-30263-120129` and the geocode key
    /// `geo-22479-113417` both live here. Note what the rule does to the first one: `_` is not in the
    /// accepted set, so its file is `campus30250-120113-30263-120129.json` and `keys()` reports that
    /// stem. That is the client's own behaviour (`FileCampusBasemapCache.fileNameFor`), kept so an
    /// existing cache keeps being read after the swap; the geocode key avoids the `_` so that its
    /// key and its file stem are the same string.
    Slug,
    /// Exactly 64 lowercase hex characters: the school-name digest.
    HexDigest,
}

impl KeyPolicy {
    /// The labels the JSON exports take: `"slug"` and `"digest"`.
    pub fn parse(label: &str) -> Option<KeyPolicy> {
        match label {
            "slug" => Some(KeyPolicy::Slug),
            "digest" => Some(KeyPolicy::HexDigest),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            KeyPolicy::Slug => "slug",
            KeyPolicy::HexDigest => "digest",
        }
    }

    /// The file stem for `key`, or `None` when this policy does not accept it.
    pub fn file_name(self, key: &str) -> Option<String> {
        match self {
            KeyPolicy::Slug => {
                // Kotlin filters first and checks the *filtered* length, so `a/b` and `ab` are the
                // same entry. Kept as-is: the point is that only these characters reach the disk.
                let kept: String = key
                    .chars()
                    .filter(|c| c.is_alphanumeric() || *c == '-')
                    .collect();
                (6..=40).contains(&kept.chars().count()).then_some(kept)
            }
            KeyPolicy::HexDigest => {
                let hex = key.len() == 64
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
                hex.then(|| key.to_string())
            }
        }
    }
}

/// Whether an entry is still believed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryState {
    /// Present, within the size bound, and inside the caller's TTL.
    Fresh,
    /// Present and readable, but older than the caller's TTL.
    Stale,
    /// Absent, unreadable, out of the size bound, or not a key this policy accepts.
    Missing,
}

impl EntryState {
    pub fn label(self) -> &'static str {
        match self {
            EntryState::Fresh => "fresh",
            EntryState::Stale => "stale",
            EntryState::Missing => "missing",
        }
    }
}

/// How long a value is believed, and what "now" is; both in whole seconds since the Unix epoch.
///
/// The clock comes from the caller for the same reason the collector takes `nowElapsedMillis`
/// from Kotlin: nothing in this crate reads a platform clock, so the freshness rule is testable
/// and reproducible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Freshness {
    pub ttl_secs: u64,
    pub now_secs: u64,
}

/// One cache over one directory.
#[derive(Debug, Clone)]
pub struct FileCache {
    root: PathBuf,
    max_bytes: u64,
    max_entries: usize,
    policy: KeyPolicy,
}

impl FileCache {
    pub fn new(
        root: impl Into<PathBuf>,
        max_bytes: u64,
        max_entries: usize,
        policy: KeyPolicy,
    ) -> FileCache {
        FileCache {
            root: root.into(),
            max_bytes,
            max_entries,
            policy,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn policy(&self) -> KeyPolicy {
        self.policy
    }

    /// The value for `key`, when the entry is present, inside the size bound and still fresh.
    ///
    /// A miss and an expired entry both answer `None`; use [`FileCache::entry_state`] to tell them
    /// apart when the caller wants to report "this was cached but aged out" instead of "never
    /// had it".
    pub fn read(&self, key: &str, freshness: Option<Freshness>) -> Option<Vec<u8>> {
        let path = self.entry_path(key)?;
        let metadata = fs::metadata(&path).ok()?;
        if !metadata.is_file() || !self.is_document_size(metadata.len()) {
            return None;
        }
        if expired(&metadata, freshness) {
            return None;
        }
        fs::read(&path).ok()
    }

    pub fn entry_state(&self, key: &str, freshness: Option<Freshness>) -> EntryState {
        let Some(path) = self.entry_path(key) else {
            return EntryState::Missing;
        };
        let Ok(metadata) = fs::metadata(&path) else {
            return EntryState::Missing;
        };
        if !metadata.is_file() || !self.is_document_size(metadata.len()) {
            return EntryState::Missing;
        }
        if expired(&metadata, freshness) {
            EntryState::Stale
        } else {
            EntryState::Fresh
        }
    }

    /// Write `bytes` under `key`, then evict down to `max_entries`.
    ///
    /// A key the policy rejects writes nothing and is not an error: the value has no file name, the
    /// same way Kotlin's `fileFor(key)?.writeText(...)` does nothing for a null name. Only a real
    /// filesystem failure (a full disk, a directory that cannot be made) is returned, because that
    /// one is worth logging.
    pub fn write(&self, key: &str, bytes: &[u8]) -> io::Result<()> {
        let Some(path) = self.entry_path(key) else {
            return Ok(());
        };
        fs::create_dir_all(&self.root)?;
        fs::write(&path, bytes)?;
        self.evict_oldest();
        Ok(())
    }

    /// Remove one entry. A key that was never written, or a key the policy rejects, is not an
    /// error: the caller asked for it to be absent, and it is.
    pub fn delete(&self, key: &str) -> io::Result<()> {
        let Some(path) = self.entry_path(key) else {
            return Ok(());
        };
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(cause) if cause.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(cause) => Err(cause),
        }
    }

    /// The keys currently on disk, sorted. An unreadable directory is an empty list, not an error
    /// (`KeyedFileCache.keys()`).
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = entry_files(&self.root)
            .into_iter()
            .filter_map(|(_, _, name)| name.strip_suffix(".json").map(str::to_string))
            .collect();
        keys.sort();
        keys
    }

    fn entry_path(&self, key: &str) -> Option<PathBuf> {
        let name = self.policy.file_name(key)?;
        Some(self.root.join(format!("{name}.json")))
    }

    /// `2..=max_bytes`: an empty or single-byte file is a truncated write, not a document, and a
    /// file past the bound belongs to somebody else.
    fn is_document_size(&self, length: u64) -> bool {
        (2..=self.max_bytes).contains(&length)
    }

    /// Oldest first, down to `max_entries`.
    ///
    /// `lastModified` has one-second resolution on some filesystems, so a burst of writes can tie;
    /// ties are broken by name, which keeps eviction deterministic instead of "whichever the OS
    /// happened to list first" (`KeyedFileCache.evictOldest`).
    fn evict_oldest(&self) {
        let files = entry_files(&self.root);
        if files.len() <= self.max_entries {
            return;
        }
        let mut ordered = files;
        ordered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
        let excess = ordered.len() - self.max_entries;
        for (_, path, _) in ordered.into_iter().take(excess) {
            let _ = fs::remove_file(path);
        }
    }
}

/// `FileCampusBasemapCache.keyFor`: the frame rounded to three decimals (~100 m), which is fine to
/// share one cache entry across.
pub fn frame_key(frame: Frame) -> String {
    format!(
        "campus_{}-{}-{}-{}",
        milli(frame.south),
        milli(frame.west),
        milli(frame.north),
        milli(frame.east),
    )
}

/// `Math.round(value * 1000)`: half up, so `-0.0005` rounds to `0` and not to `-1`. Rust's
/// `f64::round` rounds half away from zero, which differs on exactly the negative half-cases.
pub(crate) fn milli(value: f64) -> i64 {
    (value * 1000.0 + 0.5).floor() as i64
}

/// `(last modified, path, file name)` of every `*.json` file in `root`, newest last after sorting.
fn entry_files(root: &Path) -> Vec<(SystemTime, PathBuf, String)> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".json") {
                return None;
            }
            let path = entry.path();
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
            Some((modified, path, name))
        })
        .collect()
}

fn expired(metadata: &fs::Metadata, freshness: Option<Freshness>) -> bool {
    let Some(Freshness { ttl_secs, now_secs }) = freshness else {
        return false;
    };
    let written_secs = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|age| age.as_secs());
    match written_secs {
        // A timestamp this platform cannot read is treated as old rather than as fresh: the caller
        // asked for an expiry, and "I cannot tell how old this is" does not earn a longer life.
        None => true,
        // A write in the future (clock skew) is zero seconds old, not a negative age.
        Some(written_secs) => now_secs.saturating_sub(written_secs) > ttl_secs,
    }
}

#[cfg(test)]
mod tests {
    use super::{frame_key, EntryState, FileCache, Freshness, KeyPolicy};
    use crate::data::Frame;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A directory under the system temp dir, removed when the test ends. No `tempfile` dependency:
    /// the process id plus a counter is enough to keep parallel tests apart.
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(tag: &str) -> ScratchDir {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "yaw-world-data-cache-{}-{tag}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed),
            ));
            let _ = fs::remove_dir_all(&path);
            ScratchDir(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn basemap(root: &Path) -> FileCache {
        FileCache::new(root, 400 * 1024, 8, KeyPolicy::Slug)
    }

    const DIGEST: &str = "c827ef10144505b65540b30b0a39441f04c54c32fd80d14211e3296d0f63c25e";

    #[test]
    fn a_written_value_reads_back_byte_for_byte() {
        let dir = ScratchDir::new("roundtrip");
        let cache = basemap(dir.path());
        cache
            .write("campus_30250-120113-30263-120129", b"{\"a\":1}")
            .expect("write");
        assert_eq!(
            cache.read("campus_30250-120113-30263-120129", None),
            Some(b"{\"a\":1}".to_vec())
        );
        // The policy drops the underscore, so the file stem is not the key it was asked for.
        assert_eq!(
            cache.keys(),
            vec!["campus30250-120113-30263-120129".to_string()]
        );
        assert!(dir
            .path()
            .join("campus30250-120113-30263-120129.json")
            .is_file());
    }

    #[test]
    fn the_directory_is_made_on_the_first_write_and_not_before() {
        let dir = ScratchDir::new("mkdir");
        let cache = basemap(&dir.path().join("basemaps"));
        assert_eq!(cache.read("campus_1-2-3-4", None), None);
        assert_eq!(cache.keys(), Vec::<String>::new());
        cache.write("campus_1-2-3-4", b"{}").expect("write");
        assert!(dir.path().join("basemaps").is_dir());
    }

    #[test]
    fn a_key_the_policy_rejects_is_a_miss_and_a_refused_write() {
        let dir = ScratchDir::new("policy");
        let cache = basemap(dir.path());
        // Too short after the filter, so it never becomes a path.
        cache
            .write("a/b", b"{}")
            .expect("a rejected key is not a failure");
        assert_eq!(cache.read("a/b", None), None);
        assert_eq!(cache.keys(), Vec::<String>::new());
        assert_eq!(cache.entry_state("a/b", None), EntryState::Missing);

        // The digest policy refuses anything that is not 64 lowercase hex characters.
        let digest_cache = FileCache::new(
            dir.path().join("school"),
            512 * 1024,
            16,
            KeyPolicy::HexDigest,
        );
        digest_cache
            .write(&DIGEST.to_uppercase(), b"{}")
            .expect("write");
        assert_eq!(digest_cache.read(&DIGEST.to_uppercase(), None), None);
        digest_cache.write(DIGEST, b"{}").expect("write");
        assert_eq!(digest_cache.keys(), vec![DIGEST.to_string()]);
    }

    #[test]
    fn a_truncated_or_oversized_file_reads_as_missing() {
        let dir = ScratchDir::new("bounds");
        let cache = basemap(dir.path());
        fs::create_dir_all(dir.path()).expect("mkdir");
        fs::write(entry_path(dir.path(), "campus_1-2-3-4"), b"{").expect("write");
        assert_eq!(
            cache.entry_state("campus_1-2-3-4", None),
            EntryState::Missing
        );
        assert_eq!(cache.read("campus_1-2-3-4", None), None);

        let small = FileCache::new(dir.path(), 8, 8, KeyPolicy::Slug);
        small.write("campus_1-2-3-5", b"0123456789").expect("write");
        assert_eq!(small.read("campus_1-2-3-5", None), None);
        assert_eq!(
            small.entry_state("campus_1-2-3-5", None),
            EntryState::Missing
        );
    }

    #[test]
    fn no_freshness_amount_believes_an_old_entry_forever() {
        let dir = ScratchDir::new("forever");
        let cache = basemap(dir.path());
        cache.write("campus_1-2-3-4", b"{}").expect("write");
        // 2100-01-01: every real TTL has run out by then, but `None` asks for no expiry at all.
        let far_future = 4_102_444_800;
        assert_eq!(cache.read("campus_1-2-3-4", None), Some(b"{}".to_vec()));
        assert_eq!(cache.entry_state("campus_1-2-3-4", None), EntryState::Fresh);
        assert_eq!(
            cache.entry_state(
                "campus_1-2-3-4",
                Some(Freshness {
                    ttl_secs: u64::MAX - 1,
                    now_secs: far_future
                })
            ),
            EntryState::Fresh
        );
    }

    #[test]
    fn a_value_older_than_its_ttl_is_stale_not_missing() {
        let dir = ScratchDir::new("ttl");
        let cache = basemap(dir.path());
        cache.write("campus_1-2-3-4", b"{}").expect("write");
        // The entry was written "now"; put the reader a week later.
        let written = fs::metadata(entry_path(dir.path(), "campus_1-2-3-4"))
            .expect("metadata")
            .modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_secs();
        let week = 7 * 24 * 60 * 60;
        assert_eq!(
            cache.entry_state(
                "campus_1-2-3-4",
                Some(Freshness {
                    ttl_secs: week,
                    now_secs: written
                })
            ),
            EntryState::Fresh
        );
        assert_eq!(
            cache.entry_state(
                "campus_1-2-3-4",
                Some(Freshness {
                    ttl_secs: week,
                    now_secs: written + week + 1
                })
            ),
            EntryState::Stale
        );
        assert_eq!(
            cache.read(
                "campus_1-2-3-4",
                Some(Freshness {
                    ttl_secs: week,
                    now_secs: written + week + 1
                })
            ),
            None
        );
    }

    #[test]
    fn delete_removes_only_that_entry() {
        let dir = ScratchDir::new("delete");
        let cache = basemap(dir.path());
        cache.write("campus_1-2-3-4", b"{}").expect("write");
        cache.write("campus_9-9-9-9", b"{}").expect("write");
        cache.delete("campus_1-2-3-4").expect("delete");
        assert_eq!(cache.read("campus_1-2-3-4", None), None);
        assert_eq!(cache.read("campus_9-9-9-9", None), Some(b"{}".to_vec()));
        // A second delete of the same key, and a key the policy never accepted, are both no-ops.
        cache.delete("campus_1-2-3-4").expect("delete again");
        cache.delete("x").expect("unwritable key");
    }

    #[test]
    fn the_oldest_entries_beyond_the_bound_are_evicted() {
        let dir = ScratchDir::new("evict");
        fs::create_dir_all(dir.path()).expect("mkdir");
        let cache = FileCache::new(dir.path(), 400 * 1024, 3, KeyPolicy::Slug);
        // Placed with distinct mtimes first: eviction runs inside `write`, so the age order has to
        // exist before the write that crosses the bound.
        for index in 0..4u64 {
            let key = format!("campus-{index}-2-3-4");
            let path = entry_path(dir.path(), &key);
            fs::write(&path, b"{}").expect("write");
            set_mtime(&path, 1_700_000_000 + index * 10);
        }
        cache.write("campus-9-2-3-4", b"{}").expect("write");
        let keys = cache.keys();
        assert_eq!(keys.len(), 3, "{keys:?}");
        assert!(!keys.contains(&"campus-0-2-3-4".to_string()), "{keys:?}");
        assert!(!keys.contains(&"campus-1-2-3-4".to_string()), "{keys:?}");
        assert!(keys.contains(&"campus-2-2-3-4".to_string()), "{keys:?}");
        assert!(keys.contains(&"campus-3-2-3-4".to_string()), "{keys:?}");
        assert!(keys.contains(&"campus-9-2-3-4".to_string()), "{keys:?}");
    }

    #[test]
    fn eviction_ties_are_broken_by_name() {
        let dir = ScratchDir::new("ties");
        fs::create_dir_all(dir.path()).expect("mkdir");
        let cache = FileCache::new(dir.path(), 400 * 1024, 3, KeyPolicy::Slug);
        for key in ["campus-b-2-3-4", "campus-a-2-3-4", "campus-c-2-3-4"] {
            let path = entry_path(dir.path(), key);
            fs::write(&path, b"{}").expect("write");
            // Same timestamp on every entry: the sort must fall back to the name.
            set_mtime(&path, 1_700_000_000);
        }
        cache.write("campus-z-2-3-4", b"{}").expect("write");
        let keys = cache.keys();
        assert!(keys.contains(&"campus-z-2-3-4".to_string()), "{keys:?}");
        assert!(keys.contains(&"campus-c-2-3-4".to_string()), "{keys:?}");
        assert!(keys.contains(&"campus-b-2-3-4".to_string()), "{keys:?}");
        assert!(!keys.contains(&"campus-a-2-3-4".to_string()), "{keys:?}");
    }

    #[test]
    fn a_frame_key_rounds_to_hundred_metre_cells() {
        let frame = Frame {
            south: 22.475312,
            west: 113.411999,
            north: 22.489012,
            east: 113.420444,
        };
        assert_eq!(frame_key(frame), "campus_22475-113412-22489-113420");
        let near = Frame {
            south: 22.475301,
            west: 113.412001,
            north: 22.489012,
            east: 113.420444,
        };
        assert_eq!(frame_key(near), frame_key(frame));
        let far = Frame {
            south: 22.476312,
            ..frame
        };
        assert_ne!(frame_key(far), frame_key(frame));
    }

    #[test]
    fn a_negative_half_rounds_up_like_java_not_away_from_zero() {
        // `Math.round(-0.0005)` is 0; `(-0.5).round()` in Rust is -1.
        assert_eq!(super::milli(-0.0005), 0);
        assert_eq!(super::milli(-0.0006), -1);
        assert_eq!(super::milli(0.0005), 1);
    }

    /// Where the cache puts `key`, computed through the policy so a test never hard-codes the
    /// underscore stripping by hand.
    fn entry_path(dir: &Path, key: &str) -> PathBuf {
        let name = KeyPolicy::Slug.file_name(key).expect("a slug key");
        dir.join(format!("{name}.json"))
    }

    fn set_mtime(path: &Path, seconds: u64) {
        let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        fs::File::options()
            .write(true)
            .open(path)
            .expect("open for mtime")
            .set_modified(stamp)
            .expect("set mtime");
    }
}
