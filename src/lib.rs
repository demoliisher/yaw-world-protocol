#![recursion_limit = "256"]
//! Yaw World client core.
//!
//! Signs requests in the same way the official client does, encrypts the {d,h,k,p,t} envelope,
//! builds the run upload packet, judges a run, and answers the data/document exports. Designed for
//! FFI — the `.so` surface is JSON-string in, JSON-string out.
//!
//! Layout, top to bottom: `api/` is the official-protocol layer (endpoints, signatures, envelopes,
//! packet, track, OBS read-back); `source/` is third-party HTTP; `data/` is pure data semantics;
//! `collect/` is the checkpoint/step judging engine; `session/` is the session state. `http.rs`
//! (transport), `geo.rs` (geometry and the shared `GeoPoint`) and `crypto.rs` (hash/AES/RSA
//! primitives) are the shared bases both the protocol and the third-party layers stand on.
//! `jni.rs` is the JNI door for Android and `ffi/` the JSON helpers under it, one file per layer
//! (see `ffi/mod.rs` for the Kotlin↔Rust table); both compile only with the `jni-bridge` feature.

pub mod api;
pub mod collect;
pub mod crypto;
pub mod data;
#[cfg(feature = "jni-bridge")]
mod ffi;
mod geo;
pub mod http;
#[cfg(feature = "jni-bridge")]
mod jni;
pub mod session;
pub mod source;
