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
//! | `NativeData` | `schoolKey`, `schoolRoads`, `calorie`, `weight`, `cache*` | [`data`] | pure data semantics over caller-owned paths |
//! | `NativeSource` | `geojson` | [`source`] | third-party HTTP |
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
//!
//! The surface, by object (44 entries):
//!
//! | Kotlin object | Entries | Layer |
//! | --- | --- | --- |
//! | `NativeProtocol` (10) | apiCall, login, pathSign, buildRunPacket, savedRunPacket, obsPut, obsRunRead, obsPutTicketBody, obsReadTicketBody, obsTicketParse | official protocol + packet building |
//! | `NativeRun` (8) | begin, restore, fix, tick, screenState, pause, resume, finish | the run judging engine |
//! | `NativeData` (14) | schoolKey, schoolRoads, calorie, weight, cache*, historyTable, creditedToday, recordDetailForm, historyForm, semesterCard, runVerdict | pure data semantics + display/verdict shaping |
//! | `NativeSource` (1) | geojson | third-party HTTP |
//! | `NativeSession` (9) | sessionDocument, checkpoints, fivePoint, runPolicy, geoFencesJson, schoolMod* , modCovers | session- and run-shaped documents |
//! | `NativeCore` (2) | version, setHttpProxy | build stamp and process-wide transport config |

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

/// One required number member. Shared by the `data` layer (weights, distances): every missing key
/// answers the same sentence.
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

#[cfg(test)]
mod door_tests {
    use super::*;

    /// `2026-12-06T<time>` in UTC+8, as epoch millis — the engine tests' same fixture.
    fn at(time: &str) -> i64 {
        let day = crate::data::credited::days_from_civil(2026, 12, 6);
        let mut parts = time.split(':');
        let hour: i64 = parts.next().unwrap().parse().unwrap();
        let minute: i64 = parts.next().unwrap().parse().unwrap();
        let second: i64 = parts.next().unwrap_or("0").parse().unwrap();
        day * 86_400_000 - 8 * 3600 * 1000 + (hour * 3600 + minute * 60 + second) * 1000
    }

    fn covers(request: serde_json::Value) -> serde_json::Value {
        serde_json::from_str(&mod_covers_json(&request.to_string())).unwrap()
    }

    // The folded consumer shape (fcf0ca4): one policy object, `distanceBandBySex` for the two
    // bands, `timeWindows` pairs for the spans, `semesterWindows[0]` for the season.
    const MOD_TEXT: &str = r#"{"policy":{
        "distanceBandBySex":[[1000,5000.0],[1500,8000.0]],
        "timeWindows":[["06:00:00","21:00:00"]],
        "semesterWindows":[["2026-09-15","2026-12-27"]]
    }}"#;

    #[test]
    fn the_two_verdicts_answer_tri_state() {
        let start = at("12:00:00");
        let answer = covers(json!({ "text": MOD_TEXT, "startMillis": start, "zoneOffsetSeconds": 28800 }));
        assert_eq!(answer["inValidTime"], true);
        assert_eq!(answer["inValidDate"], true);

        let answer = covers(json!({ "text": MOD_TEXT, "startMillis": at("05:59:59"), "zoneOffsetSeconds": 28800 }));
        assert_eq!(answer["inValidTime"], false);
        assert_eq!(answer["inValidDate"], true);

        // 2026-12-28, one day past the season's last day.
        let late = at("12:00:00") + 22 * 86_400_000;
        let answer = covers(json!({ "text": MOD_TEXT, "startMillis": late, "zoneOffsetSeconds": 28800 }));
        assert_eq!(answer["inValidTime"], true);
        assert_eq!(answer["inValidDate"], false);

        // No thresholds in the rule at all: both verdicts are null, not false.
        let answer = covers(json!({ "text": "", "startMillis": start, "zoneOffsetSeconds": 28800 }));
        assert!(answer["inValidTime"].is_null());
        assert!(answer["inValidDate"].is_null());
    }

    #[test]
    fn a_malformed_mod_field_is_an_error_and_missing_input_is_named() {
        let bad_window = covers(json!({ "text": r#"{"policy":{"timeWindows":[["6am","21:00:00"]]}}"#, "startMillis": 1, "zoneOffsetSeconds": 28800 }));
        assert_eq!(bad_window["error"], "timeWindows span is not [\"HH:mm:ss\",\"HH:mm:ss\"]");
        let bad_date = covers(json!({ "text": r#"{"policy":{"semesterWindows":[["2026-9-15","2026-12-27"]]}}"#, "startMillis": 1, "zoneOffsetSeconds": 28800 }));
        assert!(bad_date["error"].as_str().unwrap().contains("semesterWindows"));
        let answer = mod_covers_json(&json!({ "text": MOD_TEXT, "zoneOffsetSeconds": 28800 }).to_string());
        assert_eq!(serde_json::from_str::<serde_json::Value>(&answer).unwrap()["error"], "missing startMillis");
    }

    #[test]
    fn the_verdict_door_answers_uploadable_only_without_checkpoints() {
        let answer: serde_json::Value = serde_json::from_str(
            &run_verdict_json(&json!({ "durationSeconds": 600, "distanceMeters": 99.0 }).to_string()),
        ).unwrap();
        assert_eq!(answer["uploadable"], false);
        assert!(answer.get("complete").is_none());

        let answer: serde_json::Value = serde_json::from_str(
            &run_verdict_json(&json!({ "durationSeconds": 600, "distanceMeters": 2000.0 }).to_string()),
        ).unwrap();
        assert_eq!(answer["uploadable"], true);
    }

    #[test]
    fn the_verdict_door_carries_the_status_machine_answer() {
        // The 1499.7 m run the Kotlin fixture pins: complete, against a 1500 m rule.
        let request = json!({
            "durationSeconds": 600, "distanceMeters": 1499.7,
            "selDistanceMeters": 1500, "selRunTimeSeconds": 0, "policy": 0,
            "checkpoints": [
                {"isPass": true, "isFixed": true, "position": 0},
                {"isPass": true, "isFixed": false, "position": 1},
                {"isPass": true, "isFixed": false, "position": 2},
                {"isPass": false, "isFixed": false, "position": 3},
                {"isPass": false, "isFixed": false, "position": 4},
            ],
        });
        let answer: serde_json::Value = serde_json::from_str(&run_verdict_json(&request.to_string())).unwrap();
        assert_eq!(answer["uploadable"], true);
        assert_eq!(answer["complete"], true);
        assert_eq!(answer["unCompleteReason"], 0);

        // No `destinationDistanceMeters` key on a destination run = "no last fix", never complete.
        let request = json!({
            "durationSeconds": 600, "distanceMeters": 2000.0,
            "selDistanceMeters": 1500, "policy": 2,
            "checkpoints": [{"isPass": false, "isFixed": true, "position": 0}],
        });
        let answer: serde_json::Value = serde_json::from_str(&run_verdict_json(&request.to_string())).unwrap();
        assert_eq!(answer["complete"], false);
        assert_eq!(answer["unCompleteReason"], 2);
    }

    /// The stored-run door: the disk document goes in, the packet and a minted snapshot come
    /// out, and the input document it built the packet from rides along for the diagnostics.
    #[test]
    fn the_stored_run_door_builds_the_packet_and_mints_the_snapshot() {
        use crate::data::credited::days_from_civil;
        let stamp = |time: &str| -> i64 {
            let day = days_from_civil(2026, 12, 6);
            let mut parts = time.split(':');
            let hour: i64 = parts.next().unwrap().parse().unwrap();
            let minute: i64 = parts.next().unwrap().parse().unwrap();
            let second: i64 = parts.next().unwrap_or("0").parse().unwrap();
            day * 86_400_000 - 28_800_000 + (hour * 3600 + minute * 60 + second) * 1000
        };
        let run = json!({
            "startedAtEpochMillis": stamp("13:30:00"),
            "calibratedStartEpochMillis": stamp("13:30:03"),
            "stoppedAtEpochMillis": stamp("13:30:50"),
            "endedAt": "2026-12-06T14:10:00",
            "durationMillis": 50_000i64, "distanceMeters": 120, "totalSteps": 18,
            "unid": 42, "runAreaId": 3,
            "points": [
                {"lat": 22.47, "lng": 113.41, "t": stamp("13:30:00"), "acc": 8.0},
                {"lat": 22.4701, "lng": 113.4101, "t": stamp("13:30:05"), "acc": f64::NAN, "alt": null},
            ],
            "stepsPerTenSec": [
                {"stepsNum": 18, "beginTime": stamp("13:30:00"), "endTime": stamp("13:30:10"), "flag": stamp("13:30:00"), "id": 0, "queueNum": 0},
            ],
            "speedPerTenSec": [
                {"distance": 30.5, "beginTime": stamp("13:30:00"), "endTime": stamp("13:30:10"), "flag": stamp("13:30:00"), "id": 0, "queueNum": 0},
            ],
            "complete": true, "unCompleteReason": 0,
        });
        let context = json!({
            "uid": 9, "unauthorized": 0, "address": "", "zoneOffsetSeconds": 28800,
            "selDistance": 1500, "policy": 0, "selMinRunTimeSeconds": 600, "timeInterval": 30,
            "uuid": "fresh-uuid", "nowMillis": stamp("14:20:00"),
            "teacherName": "T", "weightKg": 67.0, "male": true,
        });
        let request = json!({"savedRun": run, "context": context, "rrid": "0", "salt5": "s"});
        let answer_text = saved_run_packet_json(&request.to_string());
        let answer: serde_json::Value = serde_json::from_str(&answer_text).unwrap();
        assert_eq!(answer["ok"], true, "answer: {answer_text}");
        assert_eq!(answer["body"].as_str().map(|body| body.contains("\"uuid\"")), Some(true));
        assert_eq!(answer["snapshot"]["uuid"], "fresh-uuid");
        // The calibrated start exists in this fixture, so the mint uses it.
        assert_eq!(answer["snapshot"]["startedAt"], stamp("13:30:03"));
        assert_eq!(answer["snapshot"]["stoppedAt"], stamp("13:30:50"));
        // The input document the packet was built from, for the diagnostics export.
        assert_eq!(answer["reportInput"]["startMillis"], stamp("13:30:03"));
        assert_eq!(answer["reportInput"]["unid"], 42);
        // The NaN accuracy went through the lenient read as absent, and the two-column rows were
        // carried as the columns, not as merged windows.
        let samples = answer["reportInput"]["samples"].as_array().unwrap();
        assert!(samples[1].get("accuracyMeters").is_none());
        assert!(answer["reportInput"].get("stepsPerTenSec").is_some());
    }
}
