#![recursion_limit = "256"]
//! Yaw World client core.
//!
//! Generates run track data, encrypts the {d,h,k,p,t} envelope, signs
//! requests in the same way the official client does, and builds the run
//! upload packet. Designed for FFI — every public function is `extern "C"`
//! with a plain data interface.
//!
//! Layout, top to bottom: `api/` is the official-protocol layer (endpoints,
//! signatures, envelopes, packet, track, OBS read-back); `source/` is
//! third-party HTTP; `data/` is pure data semantics; `collect/` is the
//! checkpoint/step judging engine; `session/` is the session state. `http.rs`
//! (transport) and `geo.rs` (geometry) are the shared bases both the protocol
//! and the third-party layers stand on. `jni.rs` is the JNI door for Android
//! and `ffi.rs` holds the JSON helpers under it; both compile only with the
//! `jni-bridge` feature.

pub mod api;
pub mod collect;
pub mod data;
#[cfg(feature = "jni-bridge")]
mod ffi;
mod geo;
pub mod http;
#[cfg(feature = "jni-bridge")]
mod jni;
pub mod session;
pub mod source;
