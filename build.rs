//! Stamps `CORE_VERSION` = `<package version>+<12 hex of the core source hash>`.
//!
//! Why the source hash: the `libyaw_world_protocol.so` is checked into
//! `app/src/main/jniLibs/` and no Gradle task ever compiles it, so the crate version
//! alone cannot tell an APK built today from one built five source edits ago. This string
//! pins the source those bytes came from, and `NativeCore` reads it
//! back at runtime (`expectedCoreVersion` / `assertCoreVersion`).

use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let src = root.join("src");

    let mut files = Vec::new();
    collect_rust_sources(&src, &src, &mut files);
    // The simulator crate rides into the artifact as a path dependency: its
    // source is as much a part of what the `.so` executes as this crate's
    // own, so it hashes into the same digest (its `src/` re-rooted, paths
    // prefixed `simulator/` to keep them distinct from ours).
    let sim_src = root
        .parent()
        .expect("build.rs: crate has no parent directory")
        .join("yaw-world-running-simulator/src");
    if sim_src.is_dir() {
        let mut sim_files = Vec::new();
        collect_rust_sources(&sim_src, &sim_src, &mut sim_files);
        for rel in sim_files {
            files.push(format!("simulator/{rel}"));
        }
    }
    files.sort();

    // (relative path, absolute file): simulator entries live outside this
    // crate's src/, so each file keeps its own read path alongside the
    // digest path.
    let reads: Vec<(String, PathBuf)> = {
        let sim_root = root
            .parent()
            .expect("build.rs: crate has no parent directory")
            .join("yaw-world-running-simulator/src");
        files
            .into_iter()
            .map(|rel| {
                let base = if let Some(rest) = rel.strip_prefix("simulator/") {
                    sim_root.join(rest)
                } else {
                    src.join(&rel)
                };
                (rel, base)
            })
            .collect()
    };

    let mut hasher = Sha256::new();
    for (rel, path) in &reads {
        let bytes = std::fs::read(path)
            .unwrap_or_else(|e| panic!("build.rs: cannot read {}: {e}", path.display()));
        // Line endings are **not** part of the source. A checkout with `core.autocrlf=true`
        // (Windows) has CRLF on disk, one with `false` has LF, and both are the same commit. Hashing
        // the raw bytes would make `CORE_VERSION` — and therefore the startup check in
        // `NativeCore.assertCoreVersion` — depend on how the tree happened to be checked out, so a
        // `.so` built on Windows would refuse to start against a pin computed on Linux. Normalise
        // first; the digest then describes the source, which is what the string claims to describe.
        let normalized = normalize_line_endings(bytes);
        // Path, separator, length, bytes: a rename or a byte swap changes the digest, so two
        // different trees cannot hash to the same value by reordering files.
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update((normalized.len() as u64).to_le_bytes());
        hasher.update(&normalized);
    }

    let mut hex = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(hex, "{byte:02x}").expect("write to String");
    }

    let version = std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    println!("cargo:rustc-env=CORE_VERSION={version}+{}", &hex[..12]);

    // A directory path here means "watch this whole subtree", which is what keeps the version
    // string from silently describing the previous source set after an edit under src/.
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../yaw-world-running-simulator/src");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
}

/// `bytes` with every CRLF turned into LF, and a lone CR left alone (it is not a line ending this
/// project produces, and rewriting it would hide a genuinely different file).
///
/// This is the one place the digest is allowed to see a platform difference, and it removes it
/// rather than tolerating it: the two checkouts hash the same because the two files *are* the same.
fn normalize_line_endings(bytes: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\r' && bytes.get(index + 1) == Some(&b'\n') {
            index += 1;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    out
}

/// Push every `*.rs` under `dir` as a `/`-separated path relative to `root`, sorted by the caller.
fn collect_rust_sources(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let entries = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("build.rs: cannot read_dir {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.expect("build.rs: unreadable dir entry");
        let path = entry.path();
        if entry
            .file_type()
            .expect("build.rs: unreadable file type")
            .is_dir()
        {
            collect_rust_sources(root, &path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let rel = path
                .strip_prefix(root)
                .expect("build.rs: source outside src/")
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
}
