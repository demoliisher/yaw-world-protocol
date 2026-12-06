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
//! **Freshness is the caller's.** The entry records no TTL of its own: whether a value is still
//! believed is a property of the content, not of the entry, so a per-entry file TTL could not
//! express it, and storing one would mean a sidecar file and a second partial-write mode. So the
//! entry's last-modified time is the clock and [`Freshness`] is the caller's: pass `None` to
//! believe an entry forever (what the road network does), or a ttl to make an old value a miss.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Which strings may become a file name.
///
/// This is the `fileNameFor` lambda Kotlin's `KeyedFileCache` takes, reduced to the one rule a
/// cache uses today. A key the policy rejects is a miss and a refused write; it is never an error
/// and never a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPolicy {
    /// Exactly 64 lowercase hex characters: the school-name digest.
    HexDigest,
}

impl KeyPolicy {
    /// The label the JSON exports take: `"digest"`.
    pub fn parse(label: &str) -> Option<KeyPolicy> {
        (label == "digest").then_some(KeyPolicy::HexDigest)
    }

    pub fn label(self) -> &'static str {
        "digest"
    }

    /// The file stem for `key`, or `None` when this policy does not accept it.
    pub fn file_name(self, key: &str) -> Option<String> {
        let hex = key.len() == 64
            && key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        hex.then(|| key.to_string())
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
    use super::{EntryState, FileCache, Freshness, KeyPolicy};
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

    /// The road network's cache: its bounds and its key rule.
    fn roads(root: &Path) -> FileCache {
        FileCache::new(root, 512 * 1024, 16, KeyPolicy::HexDigest)
    }

    const DIGEST: &str = "c827ef10144505b65540b30b0a39441f04c54c32fd80d14211e3296d0f63c25e";

    /// A key the digest policy accepts: 64 lowercase hex characters with `index` in the low
    /// digits, so that keys sort in index order.
    fn digest(index: u64) -> String {
        format!("{index:064x}")
    }

    #[test]
    fn a_written_value_reads_back_byte_for_byte() {
        let dir = ScratchDir::new("roundtrip");
        let cache = roads(dir.path());
        cache.write(DIGEST, b"{\"a\":1}").expect("write");
        assert_eq!(cache.read(DIGEST, None), Some(b"{\"a\":1}".to_vec()));
        // A digest is its own file stem: the key and the name on disk are the same string.
        assert_eq!(cache.keys(), vec![DIGEST.to_string()]);
        assert!(dir.path().join(format!("{DIGEST}.json")).is_file());
    }

    #[test]
    fn the_directory_is_made_on_the_first_write_and_not_before() {
        let dir = ScratchDir::new("mkdir");
        let cache = roads(&dir.path().join("school-roads"));
        assert_eq!(cache.read(&digest(1), None), None);
        assert_eq!(cache.keys(), Vec::<String>::new());
        cache.write(&digest(1), b"{}").expect("write");
        assert!(dir.path().join("school-roads").is_dir());
    }

    #[test]
    fn a_key_the_policy_rejects_is_a_miss_and_a_refused_write() {
        let dir = ScratchDir::new("policy");
        let cache = roads(dir.path());
        // The policy refuses anything that is not 64 lowercase hex characters, so neither of
        // these ever becomes a path: one is too short, the other is the right length in the
        // wrong case.
        for key in ["not-a-digest", &DIGEST.to_uppercase()] {
            cache
                .write(key, b"{}")
                .expect("a rejected key is not a failure");
            assert_eq!(cache.read(key, None), None);
            assert_eq!(cache.entry_state(key, None), EntryState::Missing);
        }
        assert_eq!(cache.keys(), Vec::<String>::new());
        cache.write(DIGEST, b"{}").expect("write");
        assert_eq!(cache.keys(), vec![DIGEST.to_string()]);
    }

    #[test]
    fn the_label_round_trips_and_every_other_string_is_refused() {
        let policy = KeyPolicy::HexDigest;
        assert_eq!(KeyPolicy::parse(policy.label()), Some(policy));
        for label in ["slug", "", "Digest", "digests"] {
            assert_eq!(KeyPolicy::parse(label), None, "{label:?}");
        }
    }

    #[test]
    fn a_truncated_or_oversized_file_reads_as_missing() {
        let dir = ScratchDir::new("bounds");
        let cache = roads(dir.path());
        fs::create_dir_all(dir.path()).expect("mkdir");
        fs::write(entry_path(dir.path(), &digest(1)), b"{").expect("write");
        assert_eq!(cache.entry_state(&digest(1), None), EntryState::Missing);
        assert_eq!(cache.read(&digest(1), None), None);

        let small = FileCache::new(dir.path(), 8, 8, KeyPolicy::HexDigest);
        small.write(&digest(2), b"0123456789").expect("write");
        assert_eq!(small.read(&digest(2), None), None);
        assert_eq!(small.entry_state(&digest(2), None), EntryState::Missing);
    }

    #[test]
    fn no_freshness_amount_believes_an_old_entry_forever() {
        let dir = ScratchDir::new("forever");
        let cache = roads(dir.path());
        let key = digest(1);
        cache.write(&key, b"{}").expect("write");
        // 2100-01-01: every real TTL has run out by then, but `None` asks for no expiry at all.
        let far_future = 4_102_444_800;
        assert_eq!(cache.read(&key, None), Some(b"{}".to_vec()));
        assert_eq!(cache.entry_state(&key, None), EntryState::Fresh);
        assert_eq!(
            cache.entry_state(
                &key,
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
        let cache = roads(dir.path());
        let key = digest(1);
        cache.write(&key, b"{}").expect("write");
        // The entry was written "now"; put the reader a week later.
        let written = fs::metadata(entry_path(dir.path(), &key))
            .expect("metadata")
            .modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_secs();
        let week = 7 * 24 * 60 * 60;
        assert_eq!(
            cache.entry_state(
                &key,
                Some(Freshness {
                    ttl_secs: week,
                    now_secs: written
                })
            ),
            EntryState::Fresh
        );
        assert_eq!(
            cache.entry_state(
                &key,
                Some(Freshness {
                    ttl_secs: week,
                    now_secs: written + week + 1
                })
            ),
            EntryState::Stale
        );
        assert_eq!(
            cache.read(
                &key,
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
        let cache = roads(dir.path());
        let (gone, kept) = (digest(1), digest(9));
        cache.write(&gone, b"{}").expect("write");
        cache.write(&kept, b"{}").expect("write");
        cache.delete(&gone).expect("delete");
        assert_eq!(cache.read(&gone, None), None);
        assert_eq!(cache.read(&kept, None), Some(b"{}".to_vec()));
        // A second delete of the same key, and a key the policy never accepted, are both no-ops.
        cache.delete(&gone).expect("delete again");
        cache.delete("not-a-digest").expect("unwritable key");
    }

    #[test]
    fn the_oldest_entries_beyond_the_bound_are_evicted() {
        let dir = ScratchDir::new("evict");
        fs::create_dir_all(dir.path()).expect("mkdir");
        let cache = FileCache::new(dir.path(), 512 * 1024, 3, KeyPolicy::HexDigest);
        // Placed with distinct mtimes first: eviction runs inside `write`, so the age order has to
        // exist before the write that crosses the bound.
        for index in 0..4u64 {
            let path = entry_path(dir.path(), &digest(index));
            fs::write(&path, b"{}").expect("write");
            set_mtime(&path, 1_700_000_000 + index * 10);
        }
        cache.write(&digest(9), b"{}").expect("write");
        let keys = cache.keys();
        assert_eq!(keys.len(), 3, "{keys:?}");
        for index in [2u64, 3, 9] {
            assert!(keys.contains(&digest(index)), "{keys:?}");
        }
        for index in [0u64, 1] {
            assert!(!keys.contains(&digest(index)), "{keys:?}");
        }
    }

    #[test]
    fn eviction_ties_are_broken_by_name() {
        let dir = ScratchDir::new("ties");
        fs::create_dir_all(dir.path()).expect("mkdir");
        let cache = FileCache::new(dir.path(), 512 * 1024, 3, KeyPolicy::HexDigest);
        for key in [digest(2), digest(1), digest(3)] {
            let path = entry_path(dir.path(), &key);
            fs::write(&path, b"{}").expect("write");
            // Same timestamp on every entry: the sort must fall back to the name.
            set_mtime(&path, 1_700_000_000);
        }
        // Placed in the order 2, 1, 3; the three that sort last stay: 2, 3 and the written one.
        cache.write(&digest(26), b"{}").expect("write");
        let keys = cache.keys();
        for index in [2u64, 3, 26] {
            assert!(keys.contains(&digest(index)), "{keys:?}");
        }
        assert!(!keys.contains(&digest(1)), "{keys:?}");
    }

    /// Where the cache puts `key`, computed through the policy.
    fn entry_path(dir: &Path, key: &str) -> PathBuf {
        let name = KeyPolicy::HexDigest.file_name(key).expect("a digest key");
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
