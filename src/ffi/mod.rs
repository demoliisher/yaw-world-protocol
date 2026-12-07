//! JSON helper layer under the JNI bridge — one Rust function per Kotlin
//! entry point, each taking and returning UTF-8 JSON strings.
//!
//! The submodules mirror the layers inside the crate, and each layer is one Kotlin object (the
//! object name is part of the JNI symbol, see `jni.rs`), so the file a Kotlin call lands in is the
//! layer that answers it:
//!
//! | Kotlin object | Kotlin (`object.member`) | Rust | layer |
//! | --- | --- | --- | --- |
//! | `NativeProtocol` | `apiCall`, `login`, `pathSign`, `buildRunPacket`, `obsPut`, `obsRunRead`, `obsReadTicketBody` | [`protocol`] | official protocol: endpoints, envelopes, signatures, the upload packet |
//! | `NativeRun` | `begin`, `restore`, `fix`, `tick`, `screenState`, `pause`, `resume`, `finish` | [`run`] | the run judging engine's one live run |
//! | `NativeData` | `schoolKey`, `schoolRoads`, `address`, `calorie`, `weight`, `cache*` | [`data`] | pure data semantics over caller-owned paths |
//! | `NativeSource` | `amap`, `nominatim`, `geojson` | [`source`] | third-party HTTP |
//! | `NativeSession` | `sessionDocument`, `checkpoints`, `schoolMod*` | [`session`] | session- and run-shaped documents |
//! | `NativeCore` | `version`, `setHttpProxy` | — | build stamp and process-wide transport config |
//!
//! `protocol` is the bottom: everything else is assembled from it or stands beside it as a pure
//! function over documents the caller already holds. A Rust name is the camelCase Kotlin name
//! spelled with underscores plus a `_json` suffix (`cacheRead` ↔ `cache_read_json`); the suffix is
//! the whole contract — UTF-8 JSON string in, UTF-8 JSON string out, `{"error":...}` for an input
//! the layer refused.
//!
//! All of them are re-exported here, so `jni.rs` reaches the entire surface as `crate::ffi::*` and
//! the Kotlin↔Rust table lives in this one file. The two `NativeCore` members have no `*_json`
//! behind them: `version` reads [`CORE_VERSION`], `setHttpProxy` calls `http::set_proxy_url`.

mod data;
mod protocol;
mod run;
mod session;
mod source;

use serde_json::json;

/// Version string: `<package version>+<12 hex of the core source hash>`, injected by `build.rs`.
///
/// The JNI bridge returns this same constant. Two literals would let Rust and Kotlin disagree
/// about which source set the loaded `.so` was compiled from, which is the whole point of the
/// string: the `.so` is a checked-in artifact that no build task regenerates.
pub const CORE_VERSION: &str = env!("CORE_VERSION");

/// Parse a request body; a body that is not JSON is the error sentence.
///
/// Shared by every layer that reads documents rather than the raw protocol members: the wording is
/// part of the contract (`data`, `session` and `source` all answer the same sentence).
pub(crate) fn parse_str(input: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(input).map_err(|cause| format!("invalid input: {cause}"))
}

/// One required number member. Shared by the `data` layer (weights, distances) and the `source`
/// layer (a geocoder's `lat`/`lng`): both answer the same sentence for a missing key.
pub(crate) fn number_of(request: &serde_json::Value, key: &str) -> Result<f64, String> {
    match request[key].as_f64() {
        Some(value) => Ok(value),
        None => Err(format!("missing {key}")),
    }
}

/// A `timeoutMillis` field, or the given default when it is absent, zero or not a number.
pub(crate) fn millis_or(
    request: &serde_json::Value,
    key: &str,
    default_millis: u64,
) -> std::time::Duration {
    match request[key].as_u64() {
        Some(millis) if millis > 0 => std::time::Duration::from_millis(millis),
        _ => std::time::Duration::from_millis(default_millis),
    }
}

/// A refused document: the sentence alone. Every layer answers refusals this way, so a caller can
/// branch on `error` before looking for anything else.
pub(crate) fn err(msg: &str) -> String {
    json!({ "error": msg }).to_string()
}

pub(crate) use self::data::*;
pub(crate) use self::protocol::*;
pub(crate) use self::run::*;
pub(crate) use self::session::*;
pub(crate) use self::source::*;
