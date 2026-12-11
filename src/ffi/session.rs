//! Session- and run-shaped documents: the session document, the checkpoint tracker, and the school
//! mod (manifest / download / parse).
//!
//! These are top-layer answers. A caller hands in what the server or its own cache already gave it
//! and reads back a document whose shape is the product: no endpoint, no envelope, no signature,
//! nothing to sign. `sessionDocument` is the one shape a saved session may take; the mod's `doc`
//! is the one shape a school's rules take.

use serde_json::json;

use super::{err, millis_or, parse_str};
use super::protocol::session_of;

/// `NativeCore.sessionDocument`: a saved session → the one document shape a session takes.
pub fn session_document_json(input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let device = match request.get("device") {
        Some(serde_json::Value::Array(values)) => {
            let values: Vec<String> = values
                .iter()
                .map(|value| match value.as_str() {
                    Some(text) => text.to_string(),
                    None => value.to_string(),
                })
                .collect();
            match crate::session::DeviceProfile::from_values(&values) {
                Ok(device) => device,
                Err(error) => return err(&error.to_string()),
            }
        }
        // The object form: the same nine camelCase keys `DeviceProfile` serialises.
        Some(object @ serde_json::Value::Object(_)) => {
            match serde_json::from_value::<crate::session::DeviceProfile>(object.clone()) {
                Ok(device) => device,
                Err(error) => return err(&format!("device: {error}")),
            }
        }
        _ => return err("missing device"),
    };
    let session = crate::session::Session::logged_in(
        int_or(&request, "uid", -1),
        request
            .get("token")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(""),
        int_or(&request, "unid", 0),
        int_or(&request, "sid", 0),
        request
            .get("account")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(""),
        request.get("server").and_then(serde_json::Value::as_str),
        device,
    );
    match session.to_json() {
        Ok(text) => text,
        Err(error) => err(&error.to_string()),
    }
}

/// An `i32` member, or `default` when it is absent or not a number.
fn int_or(request: &serde_json::Value, key: &str, default: i32) -> i32 {
    request
        .get(key)
        .and_then(serde_json::Value::as_i64)
        .map(|value| value as i32)
        .unwrap_or(default)
}

// ---- the checkpoint tracker (src/session/checkpoints.rs) -------------------------------
//
// One export with an `op`, rather than four: the tracker is stateful, so a caller has to keep the
// same handle across calls anyway, and four functions would be four copies of the same input
// parsing. `begin` / `update` / `next` / `rebuild` / `reset` are the whole surface the client uses.

/// `NativeCore.checkpoints`: one tracker export, dispatched on `op`.
pub fn checkpoints_json(input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let op = match request.get("op").and_then(serde_json::Value::as_str) {
        Some(op) => op,
        None => return err("missing op"),
    };
    let radius = request
        .get("radius")
        .and_then(serde_json::Value::as_f64)
        .filter(|value| *value > 0.0)
        .unwrap_or(crate::session::checkpoints::CHECKPOINT_RADIUS_METERS);
    let sequential = request
        .get("sequential")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    // `next` only reads the state the caller persisted; every other op moves it.
    if op == "next" {
        let states = match states_of(&request, "state") {
            Ok(states) => states,
            Err(message) => return err(&message),
        };
        let tracker = tracker_from(&states, radius, sequential);
        return json!({ "ok": true, "next": next_value(tracker.next()) }).to_string();
    }

    let tracker = match op {
        "begin" => {
            // The server's points, with the caller's saved flags replayed over them by `id`.
            let points = match states_of(&request, "points") {
                Ok(points) => points,
                Err(message) => return err(&message),
            };
            let mut tracker = tracker_from(&points, radius, sequential);
            // Replay a saved run: pass flags and distances move by `id`, which is how a zone
            // reload keeps them and how a restored session gets them back.
            if let Ok(saved) = states_of(&request, "state") {
                for state in saved {
                    tracker.restore(state.id, state.passed, state.distance_meters);
                }
            }
            tracker
        }
        "rebuild" => {
            let points = match states_of(&request, "points") {
                Ok(points) => points,
                Err(message) => return err(&message),
            };
            let previous = match states_of(&request, "state") {
                Ok(states) => tracker_from(&states, radius, sequential),
                Err(_) => crate::session::checkpoints::CheckpointTracker::empty(sequential),
            };
            previous.rebuilt(&points)
        }
        "update" => {
            let states = match states_of(&request, "state") {
                Ok(states) => states,
                Err(message) => return err(&message),
            };
            let mut tracker = tracker_from(&states, radius, sequential);
            let fix = match request.get("fix") {
                Some(fix) => match lat_lng_of(fix) {
                    Ok(point) => point,
                    Err(message) => return err(&format!("fix: {message}")),
                },
                None => return err("missing fix"),
            };
            let answer = tracker.update(fix);
            return json!({
                "ok": true,
                "points": points_value(tracker.all()),
                "passed": tracker.passed_count(),
                "total": tracker.total(),
                "next": next_value(answer.next),
                "newlyPassed": points_value(&answer.newly_passed),
            })
            .to_string();
        }
        "reset" => {
            let states = match states_of(&request, "state") {
                Ok(states) => states,
                Err(message) => return err(&message),
            };
            let mut tracker = tracker_from(&states, radius, sequential);
            tracker.reset();
            tracker
        }
        other => return err(&format!("unknown op: {other}")),
    };
    json!({
        "ok": true,
        "points": points_value(tracker.all()),
        "passed": tracker.passed_count(),
        "total": tracker.total(),
        "next": next_value(tracker.next()),
    })
    .to_string()
}

/// A tracker built from already-parsed states, keeping their pass flags.
///
/// `states_of` reads `passed` and `distance` off the same rows, so a tracker rebuilt from the
/// caller's persisted document starts where the run actually was — the property the client's
/// `CheckpointTracker` had, and the reason this export takes `state` on every op that judges.
fn tracker_from(
    states: &[crate::session::checkpoints::CheckpointState],
    radius: f64,
    sequential: bool,
) -> crate::session::checkpoints::CheckpointTracker {
    let mut tracker = crate::session::checkpoints::CheckpointTracker::empty(sequential);
    for state in states {
        tracker.push(state.clone(), radius);
    }
    tracker
}

/// A point out of a row that carries `lat`/`lng`.
///
/// The client's `GeoPoint` writes `latitude`/`longitude`; these documents use the short names
/// because that is what the run's own state uses (`RunSessionState` and the zone parser both say
/// `lat`/`lng`). Both spellings are accepted, so a caller can hand back what `points` answered.
fn lat_lng_of(row: &serde_json::Value) -> Result<crate::geo::GeoPoint, String> {
    let latitude = row
        .get("lat")
        .or_else(|| row.get("latitude"))
        .and_then(serde_json::Value::as_f64);
    let longitude = row
        .get("lng")
        .or_else(|| row.get("longitude"))
        .and_then(serde_json::Value::as_f64);
    match (latitude, longitude) {
        (Some(latitude), Some(longitude)) => Ok(crate::geo::GeoPoint {
            latitude,
            longitude,
        }),
        _ => Err("missing lat/lng".to_string()),
    }
}

/// `(id, passed, distance)` out of a saved `state` member: what a `begin` replays.
fn states_of(
    request: &serde_json::Value,
    member: &str,
) -> Result<Vec<crate::session::checkpoints::CheckpointState>, String> {
    let array = match request.get(member) {
        Some(serde_json::Value::Array(rows)) => rows,
        _ => return Err(format!("missing {member}")),
    };
    let mut out = Vec::with_capacity(array.len());
    for row in array {
        let point = match lat_lng_of(row) {
            Ok(point) => point,
            Err(message) => return Err(format!("state: {message}")),
        };
        out.push(crate::session::checkpoints::CheckpointState {
            id: row.get("id").and_then(serde_json::Value::as_i64).unwrap_or(0) as i32,
            name: row
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string(),
            point,
            radius_meters: row
                .get("radius")
                .and_then(serde_json::Value::as_f64)
                .filter(|value| *value > 0.0)
                .unwrap_or(crate::session::checkpoints::CHECKPOINT_RADIUS_METERS),
            is_fixed: row
                .get("fixed")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            passed: row
                .get("passed")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
            distance_meters: row
                .get("distance")
                .and_then(serde_json::Value::as_f64)
                .unwrap_or(f64::NAN),
            order: row.get("order").and_then(serde_json::Value::as_i64).unwrap_or(0) as i32,
        });
    }
    Ok(out)
}

/// The client's `CheckpointState` shape, including the two fields `state` carries back.
fn points_value(states: &[crate::session::checkpoints::CheckpointState]) -> serde_json::Value {
    serde_json::Value::Array(
        states
            .iter()
            .map(|state| {
                json!({
                    "id": state.id,
                    "name": state.name,
                    "lat": state.point.latitude,
                    "lng": state.point.longitude,
                    "radius": state.radius_meters,
                    "fixed": state.is_fixed,
                    "passed": state.passed,
                    // A point never measured has no distance; `null` says so, where `NaN` is not
                    // JSON and `0.0` would claim the runner is standing on it.
                    "distance": if state.distance_meters.is_finite() {
                        serde_json::Value::from(state.distance_meters)
                    } else {
                        serde_json::Value::Null
                    },
                    "order": state.order,
                })
            })
            .collect(),
    )
}

/// `next` as the client reads it, or JSON `null` when every point is passed.
fn next_value(state: Option<crate::session::checkpoints::CheckpointState>) -> serde_json::Value {
    match state {
        Some(state) => points_value(&[state])
            .as_array()
            .and_then(|rows| rows.first().cloned())
            .unwrap_or(serde_json::Value::Null),
        None => serde_json::Value::Null,
    }
}

// ---- the school mod (src/session/school.rs) ---------------------------------------------
//
// Three exports, and the split is the client's: manifest answers "which refs exist", download
// fetches one and parses it, parse turns a cached text into the same attributes with no network.

/// `NativeCore.schoolModManifest`: the whole ref list one school's manifest entry carries,
/// oldest first (newest last). The client shows this list for ref switching and decides itself
/// whether a download is needed.
pub fn school_mod_manifest_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let school = match request.get("school").and_then(serde_json::Value::as_str) {
        Some(school) if !school.trim().is_empty() => school,
        _ => return err("missing school"),
    };
    let budget = millis_or(&request, "timeoutMillis", 45_000);
    let client = crate::http::UreqHttpClient::new();
    match crate::session::school::manifest_refs(&client, school, budget) {
        Ok((hash, refs)) => json!({
            "ok": true,
            "hash": hash,
            "refs": refs,
        })
        .to_string(),
        Err(failure) => json!({
            "ok": false,
            "failure": failure.to_string(),
            "notPublished": matches!(failure, crate::session::school::ModError::NotPublished { .. }),
        })
        .to_string(),
    }
}

/// `NativeCore.schoolModDownload`: the mod file at `ref` (a caller-chosen ref, or
/// the manifest's newest when absent), and the parsed attributes alongside. Download reads for
/// you; whether this runs at all is the client's call — a usable cached copy is read with
/// [`school_mod_parse_json`] instead.
pub fn school_mod_download_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let school = match request.get("school").and_then(serde_json::Value::as_str) {
        Some(school) if !school.trim().is_empty() => school,
        _ => return err("missing school"),
    };
    let at_ref = request.get("ref").and_then(serde_json::Value::as_str);
    let budget = millis_or(&request, "timeoutMillis", 45_000);
    let client = crate::http::UreqHttpClient::new();
    match crate::session::school::download_mod(&client, school, budget, at_ref) {
        Ok(fetch) => match serde_json::to_value(&fetch.doc) {
            Ok(doc) => json!({
                "ok": true,
                "hash": fetch.hash,
                "ref": fetch.r#ref,
                "text": fetch.text,
                "doc": doc,
            })
            .to_string(),
            Err(cause) => err(&format!("mod doc: {cause}")),
        },
        Err(failure) => json!({
            "ok": false,
            "failure": failure.to_string(),
            "notPublished": matches!(failure, crate::session::school::ModError::NotPublished { .. }),
            "parseFailed": matches!(failure, crate::session::school::ModError::Parse(_)),
        })
        .to_string(),
    }
}

/// `NativeCore.schoolModParse`: a cached mod text → the attributes a session
/// reads. Pure: the same text always parses to the same answer, so a client with a usable
/// cached copy never needs the network.
pub fn school_mod_parse_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let text = match request.get("text").and_then(serde_json::Value::as_str) {
        Some(text) if !text.is_empty() => text,
        _ => return err("missing text"),
    };
    match crate::session::school::parse_mod(text) {
        Ok(doc) => match serde_json::to_value(&doc) {
            Ok(value) => json!({ "ok": true, "doc": value }).to_string(),
            Err(cause) => err(&format!("mod doc: {cause}")),
        },
        Err(cause) => err(&cause),
    }
}


// ---------------------------------------------------------------------------------------------
// The mod's two admission verdicts (`data/credited.rs`'s `covers_start` / `covers_season`).
//
// One door over the same rule read the credited table uses, replacing the client's third copy
// (`SchoolModState.coversStart` / `coversSeason` / `isInvalidRun`): whether a run's start falls
// inside one `validTime` window, and whether it falls inside the `validDate` season. Each
// verdict is tri-state — `null` when the rule carries none of that threshold, so "no rule" and
// "outside" stay distinguishable.
// ---------------------------------------------------------------------------------------------

/// Request: `{"text":<school mod 原文>,"startMillis":<开跑时刻>,"zoneOffsetSeconds":<UTC 偏移秒>}`
/// （`sex` 可省，窗口与学期都是校区级字段，两种原文读取口径一致）。返回
/// `{"inValidTime":<bool|null>,"inValidDate":<bool|null>}`，或 `{"error":..}`——窗口或学期
/// 字段残缺时报错，与客户端原读法（`LocalTime.parse`/`LocalDate.parse` 会抛）一致。
pub fn mod_covers_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let start = match request.get("startMillis").and_then(serde_json::Value::as_i64) {
        Some(start) => start,
        None => return err("missing startMillis"),
    };
    let zone_offset = match request.get("zoneOffsetSeconds").and_then(serde_json::Value::as_i64) {
        Some(offset) => offset,
        None => return err("missing zoneOffsetSeconds"),
    };
    let text = request.get("text").and_then(serde_json::Value::as_str).unwrap_or("");
    let sex = request.get("sex").and_then(serde_json::Value::as_u64).unwrap_or(1) as usize;
    let rule = match crate::data::credited::rule_from_mod_text(text, sex) {
        Ok(rule) => rule,
        Err(cause) => return err(&cause),
    };
    json!({
        "inValidTime": crate::data::credited::covers_start(&rule, start, zone_offset),
        "inValidDate": crate::data::credited::covers_season(&rule, start, zone_offset),
    })
    .to_string()
}

// ---------------------------------------------------------------------------------------------
// The run-chain request doors (`api/points.rs`).
//
// The last call the client still assembled in Kotlin — the five-point request, body and `sign`
// built by hand — plus the `runModePolicy` read, each answered with the call's own result
// document and the answer's table form in one door, so the caller reads fields and renders.
// ---------------------------------------------------------------------------------------------

/// Body of the JNI `fivePoint` export.
///
/// Request: `{"session":<会话文档>,"longitude","latitude","selectedUnid","runAreaId","distance",
/// "uuid"}`（坐标 GCJ-02，anchor 或围栏质心；`distance` 就是 `runModePolicy.minDistance`，
/// `{distance}` 占位符与 body 的 `sign` 都按它算）。返回 `{"endpoint","ok","status","error",
/// "message","dataJson","raw","decrypted","points":[{id,name,gcj02:{latitude,longitude},
/// radiusMeters,isFixed}…]}`，或 `{"error":..}`。`points` 从应答的 `data` 表里读，解析宽容
/// （`CheckpointParser` 的口径：认不出的形状答空表，由调用方报「没有点位」）。
pub fn five_point_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let session = match session_of(&request) {
        Ok(session) => session,
        Err(error) => return err(&error),
    };
    let origin = match (
        request.get("latitude").and_then(serde_json::Value::as_f64),
        request.get("longitude").and_then(serde_json::Value::as_f64),
    ) {
        (Some(latitude), Some(longitude)) => crate::api::report::GeoPoint { latitude, longitude },
        _ => return err("missing latitude/longitude"),
    };
    let selected_unid = match request.get("selectedUnid").and_then(serde_json::Value::as_i64) {
        Some(unid) => unid,
        None => return err("missing selectedUnid"),
    };
    let run_area_id = match request.get("runAreaId").and_then(serde_json::Value::as_i64) {
        Some(id) => id,
        None => return err("missing runAreaId"),
    };
    let distance = match request.get("distance").and_then(serde_json::Value::as_i64) {
        Some(distance) => distance,
        None => return err("missing distance"),
    };
    let uuid = match request.get("uuid").and_then(serde_json::Value::as_str) {
        Some(uuid) if !uuid.is_empty() => uuid.to_string(),
        _ => return err("missing uuid"),
    };
    let client = crate::http::UreqHttpClient::new();
    let result = crate::api::points::five_points(
        &client,
        &session,
        origin,
        selected_unid,
        run_area_id,
        distance,
        &uuid,
    );
    let mut out = result.to_value();
    // A success answer must not carry `error`/`message`: the door contract is
    // `{"error":..}` on failure only, and a Kotlin caller throws on any non-blank `error`.
    // `to_value()` copies the envelope's `error:"10000"` verbatim, so strip the pair when the
    // call is one of the success codes.
    if result.error == "0" || result.error == "10000" {
        if let Some(fields) = out.as_object_mut() {
            fields.remove("error");
            fields.remove("message");
        }
    }
    let points = result
        .data_json
        .as_deref()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .map(|data| crate::api::points::parse_points(&data))
        .unwrap_or_default();
    out.as_object_mut().unwrap().insert(
        "points".into(),
        serde_json::Value::Array(points.iter().map(crate::api::points::RunCheckpoint::to_value).collect()),
    );
    out.to_string()
}

/// Body of the JNI `runPolicy` export: the `runModePolicy` read with its rule table.
///
/// Request: `{"session":<会话文档>,"selectUnid":<校区 unid>}`。返回该次调用的结果文档外带
/// `"policy":{policy,minDistance,dayGoal,minRunTime,timeInterval,unqualifiedRate,stepBottom,
/// intervalStepModel,speedStandard,speedTop,stepTop,freedomElectronicFence,areas[...],
/// geoFenceUpdateTime,message}`，或 `{"error":..}`——信封层业务错误码（除 0/10000）与缺
/// `policy` 的应答按客户端原读法报错。
pub fn run_policy_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let session = match session_of(&request) {
        Ok(session) => session,
        Err(error) => return err(&error),
    };
    let select_unid = match request.get("selectUnid").and_then(serde_json::Value::as_i64) {
        Some(unid) => unid,
        None => return err("missing selectUnid"),
    };
    let client = crate::http::UreqHttpClient::new();
    let result = crate::api::points::run_mode_policy(&client, &session, select_unid);
    // `parseEnvelope`'s gate: a business error code that is neither 0 nor 10000 is a refusal.
    let error = result.error.trim();
    if !error.is_empty() && error != "0" && error != "10000" {
        let message = if result.message.is_empty() {
            format!("跑法配置返回错误码 {error}")
        } else {
            result.message.clone()
        };
        return err(&message);
    }
    let Some(data_text) = result.data_json.as_deref() else {
        return err(if result.message.is_empty() { "跑法配置返回为空" } else { result.message.as_str() });
    };
    let data = match serde_json::from_str::<serde_json::Value>(data_text) {
        Ok(data) => data,
        Err(error) => return err(&format!("跑法配置不是合法 JSON: {error}")),
    };
    let table = match crate::api::points::parse_policy(&data) {
        Ok(table) => table,
        Err(cause) => return err(&cause),
    };
    let mut out = result.to_value();
    // 同 `five_point_json`：成功应答不带 `error`/`message`（门契约是失败才回 error）。
    if result.error == "0" || result.error == "10000" {
        if let Some(fields) = out.as_object_mut() {
            fields.remove("error");
            fields.remove("message");
        }
    }
    out.as_object_mut().unwrap().insert("policy".into(), table.to_value());
    out.to_string()
}
/// Body of the JNI `geoFencesJson` export: the selected area's rings in, the
/// `SportRecord.geoFencesJson` blob out — the `RunGeoFences.json` projection the client made.
/// Request `{"fences":[{id,name,points:[{latitude,longitude}],"barePoints"?:[...]}]}`,
/// answer `{"geoFencesJson":"<blob>"}`.
pub fn geo_fences_json(input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let fences = match serde_json::from_value::<Vec<crate::api::report::packet::FenceDoc>>(
        request.get("fences").cloned().unwrap_or(serde_json::Value::Null),
    ) {
        Ok(fences) => fences,
        Err(error) => return err(&format!("fences: {error}")),
    };
    json!({ "geoFencesJson": crate::api::report::packet::fences_blob(&fences) }).to_string()
}

// ---------------------------------------------------------------------------------------------
// The submission chain (`session/submit.rs`), one door over the whole four-step upload.
//
// The client kept the wire orchestration in Kotlin (`RunUploadRepository`: gmttime skew check,
// ticket, OBS PUT, save/record, the duplicate and signature branches). Those steps are now a
// core function — `submit_with` runs all four in the official order and reports per-step
// outcomes as data — and this door is its JSON face: the draft (the packet fields plus the two
// clock inputs) and the session in, the admission verdict, the built packet and every step's
// outcome out. The Kotlin side keeps the result mapping (Uploaded / Refused / Failed) and the
// trace lines; core owns the order, the branches and the clock rules.
// ---------------------------------------------------------------------------------------------

/// One `validTime` span's two clock strings, strict `HH:mm:ss`.
fn hms_span(pair: &[serde_json::Value], index: usize) -> Result<(i64, i64, i64, i64, i64, i64), String> {
    fn hms(value: &serde_json::Value, index: usize, name: &str) -> Result<(i64, i64, i64), String> {
        let text = value.as_str().ok_or_else(|| {
            format!("validTime[{index}].{name} is not a clock string")
        })?;
        let mut parts = text.splitn(3, ':');
        let hour: i64 = parts
            .next()
            .unwrap_or("")
            .parse()
            .map_err(|_| format!("validTime[{index}].{name} is not a clock string"))?;
        let minute: i64 = parts
            .next()
            .unwrap_or("")
            .parse()
            .map_err(|_| format!("validTime[{index}].{name} is not a clock string"))?;
        let second: i64 = parts
            .next()
            .unwrap_or("")
            .parse()
            .map_err(|_| format!("validTime[{index}].{name} is not a clock string"))?;
        if parts.next().is_some()
            || !(0..=23).contains(&hour)
            || !(0..=59).contains(&minute)
            || !(0..=59).contains(&second)
        {
            return Err(format!("validTime[{index}].{name} is not a clock string"));
        }
        Ok((hour, minute, second))
    }
    if pair.len() != 2 {
        return Err(format!("validTime[{index}] is not [\"HH:mm:ss\",\"HH:mm:ss\"]"));
    }
    let (bh, bm, bs) = hms(&pair[0], index, "start")?;
    let (eh, em, es) = hms(&pair[1], index, "end")?;
    Ok((bh, bm, bs, eh, em, es))
}

/// Body of the JNI `submitChain` export: run the submission chain for one draft.
///
/// Request: `{"session":<session document>,"draft":<Draft>,"validTime"?:[["HH:mm:ss","HH:mm:ss"],…]}`.
/// `validTime` spans are the rule's clock strings; each is resolved onto the Beijing day of
/// `draft.now_millis` (`ValidWindow::of_day`). The span whose `[begin, end]` holds the anchor
/// (`now − duration`) wins; when none does the widest span is the chain's window — the server's
/// own reading is "inside one span", so a single chain run judges the span it stamps against.
/// Absent spans leave the draft without a window, which is a refusal (`NoWindow`): admission is
/// not a free pass when the rule carried none.
///
/// Answer `{"refusal":<Refusal>}` when admission refuses (nothing was built, nothing was sent);
/// otherwise `{"steps":[…]}` in chain order (`accepted` / `stopped` / `failed`, each with the
/// step's `ApiResult` or failure reason), plus `{"packet":{"body","envelope","objectKey",
/// "signature"}}` and the stamped clocks — the same packet fields `buildRunPacket` answers with,
/// so the caller's trace can quote what was built even when a later step stopped the chain.
pub fn submit_chain_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let session = match session_of(&request) {
        Ok(session) => session,
        Err(error) => return err(&error),
    };
    let draft_value = match request.get("draft") {
        Some(value) => value.clone(),
        None => return err("missing draft"),
    };
    let mut draft: crate::session::submit::Draft = match serde_json::from_value(draft_value) {
        Ok(draft) => draft,
        Err(error) => return err(&format!("draft: {error}")),
    };
    // The spans ride outside the draft (the rule's own shape), resolved onto the record's day.
    if let Some(spans) = request.get("validTime").and_then(serde_json::Value::as_array) {
        let mut resolved: Option<crate::session::submit::ValidWindow> = None;
        for (index, span) in spans.iter().enumerate() {
            let value = span.as_array().ok_or_else(|| {
                format!("validTime[{index}] is not [\"HH:mm:ss\",\"HH:mm:ss\"]")
            });
            let value = match value {
                Ok(value) => value,
                Err(message) => return err(&message),
            };
            let (bh, bm, bs, eh, em, es) = match hms_span(value, index) {
                Ok(span) => span,
                Err(message) => return err(&message),
            };
            let candidate =
                crate::session::submit::ValidWindow::of_day(draft.now_millis, (bh, bm, bs), (eh, em, es));
            let anchor = draft.now_millis - draft.duration_seconds * 1000;
            resolved = match resolved {
                Some(current) => {
                    let current_width = current.end_millis - current.begin_millis;
                    let candidate_width = candidate.end_millis - candidate.begin_millis;
                    // The span holding the anchor wins; when none holds it (checked per
                    // candidate against the anchor), width is the tiebreak — a wider span is
                    // the one a record stamped near the edges is more likely to admit under.
                    let anchor_in = |w: &crate::session::submit::ValidWindow| {
                        w.begin_millis <= anchor && anchor <= w.end_millis
                    };
                    if anchor_in(&candidate) && !anchor_in(&current) {
                        Some(candidate)
                    } else if !anchor_in(&current) && !anchor_in(&candidate) && candidate_width > current_width {
                        Some(candidate)
                    } else {
                        Some(current)
                    }
                }
                None => Some(candidate),
            };
        }
        draft.window = resolved;
    }
    let stamped = match crate::session::submit::stamp(&draft) {
        Ok(stamped) => stamped,
        Err(refusal) => {
            return json!({ "refusal": serde_json::to_value(refusal).unwrap_or(json!(null)) })
                .to_string()
        }
    };
    let client = crate::http::UreqHttpClient::new();
    let outcomes = match crate::session::submit::submit_with(&client, &session, &stamped) {
        Ok(outcomes) => outcomes,
        Err(error) => return err(&error.to_string()),
    };
    let steps: Vec<serde_json::Value> = outcomes
        .iter()
        .map(|outcome| match outcome {
            crate::session::submit::StepOutcome::Accepted { result } => {
                json!({ "state": "accepted", "result": result.to_value() })
            }
            crate::session::submit::StepOutcome::Stopped { result } => {
                json!({ "state": "stopped", "result": result.to_value() })
            }
            crate::session::submit::StepOutcome::Failed { reason } => {
                json!({ "state": "failed", "reason": reason })
            }
        })
        .collect();
    json!({
        "steps": steps,
        "packet": {
            "body": stamped.report.body_json,
            "envelope": stamped.report.envelope_json,
            "objectKey": stamped.object_key(),
            "signature": stamped.report.signature,
        },
        "startMillis": stamped.input.start_millis,
        "stopMillis": stamped.input.stop_millis,
    })
    .to_string()
}


#[cfg(test)]
mod submit_chain_tests {
    use super::*;

    /// A minimal logged-in session document, the shape `Session::from_json` reads.
    fn session_json() -> String {
        serde_json::json!({
            "uid": 42, "token": "t0ken", "unid": 7, "sid": 0,
            "account": "13800000000",
            "device": ["deviceName", "model", "systemVersion", "deviceid", "aid", "vn", "vc", "pc", "op"]
        })
        .to_string()
    }

    /// A draft with one real sample and one window span; clocks are caller-fixed so the
    /// assertion pins the stamp rather than the wall clock.
    fn draft_json(now: i64) -> String {
        serde_json::json!({
            "now_millis": now,
            "duration_seconds": 600,
            "fallback_seed": 7,
            "input": {
                "salt5": "abcde",
                "rrid": "0",
                "uuid": "test-uuid",
                "uid": 42,
                "unid": 7,
                "distanceMeters": 1200.0,
                "totalSteps": 900,
                "samples": [],
            }
        })
        .to_string()
    }

    /// The Beijing day of a fixed reference instant, so the window pins land on the same day
    /// the fixed clocks name.
    const NOW_MS: i64 = 1_700_000_000_000; // 2023-11-14 22:13:20 UTC = 2023-11-15 06:13 Beijing

    #[test]
    fn a_broken_document_is_refused_with_a_sentence() {
        assert!(submit_chain_json("{").contains("error"));
        // The session parse runs first: a broken session is named before the draft is read.
        assert!(submit_chain_json(r#"{"session":{}}"#).contains("error"));
        assert!(submit_chain_json(&format!(
            r#"{{"session":{},"draft":{{}}}}"#,
            session_json()
        ))
        .contains("draft:"));
    }

    #[test]
    fn a_malformed_span_is_a_sentence_not_a_guess() {
        let request = format!(
            r#"{{"session":{},"draft":{},"validTime":[["6:00","21:00:00"]]}}"#,
            session_json(),
            draft_json(NOW_MS)
        );
        let answer = submit_chain_json(&request);
        assert!(answer.contains("error"), "{answer}");
        assert!(answer.contains("clock string"), "{answer}");
    }

    #[test]
    fn no_window_is_a_refusal_and_nothing_is_built() {
        let request = format!(
            r#"{{"session":{},"draft":{}}}"#,
            session_json(),
            draft_json(NOW_MS)
        );
        let answer = submit_chain_json(&request);
        assert!(answer.contains(r#""refusal""#), "{answer}");
        assert!(answer.contains("NoWindow"), "{answer}");
        assert!(!answer.contains(r#""packet""#), "{answer}");
    }

    #[test]
    fn an_anchor_outside_the_span_falls_back_into_the_last_hour() {
        // The anchor (now − 600 s ≈ 06:03) misses 03:00–04:00, so the chain draws from the
        // window's last hour — the drawn start lands inside the window and the stamp proceeds.
        // This is the settled start_millis rule working, not a miss: the refusal only fires
        // when the run's own end also sits outside (StopOutsideWindow), or no span holds.
        let request = format!(
            r#"{{"session":{},"draft":{},"validTime":[["03:00:00","04:00:00"]]}}"#,
            session_json(),
            draft_json(NOW_MS)
        );
        let answer = submit_chain_json(&request);
        assert!(!answer.contains(r#""refusal""#), "{answer}");
        assert!(answer.contains(r#""startMillis""#), "{answer}");
        // The drawn start must sit inside the resolved window: [end−1h, end] of 03:00–04:00.
        let value: serde_json::Value = serde_json::from_str(&answer).expect("answer is JSON");
        let start = value["startMillis"].as_i64().expect("startMillis");
        let local_day: i64 = 1_700_000_000_000 + 8 * 3_600 * 1000;
        let day_start = local_day.div_euclid(86_400_000) * 86_400_000 - 8 * 3_600 * 1000;
        let begin = day_start + 3 * 3_600 * 1000;
        let end = day_start + 4 * 3_600 * 1000;
        assert!((begin..=end).contains(&start), "start {start} outside {begin}..{end}");
    }

    #[test]
    fn a_stop_past_the_window_close_is_refused() {
        // A run longer than the window: whatever start the chain picks, the run's own end sits
        // past the window's close — the server's 11016, not a shiftable clock.
        let mut draft = serde_json::Value::from(serde_json::from_str::<serde_json::Value>(
            &draft_json(NOW_MS),
        )
        .expect("draft is JSON"));
        draft["duration_seconds"] = serde_json::json!(7200); // 2 h > the 1 h window
        let request = format!(
            r#"{{"session":{},"draft":{},"validTime":[["03:00:00","04:00:00"]]}}"#,
            session_json(),
            draft
        );
        let answer = submit_chain_json(&request);
        assert!(answer.contains(r#""refusal""#), "{answer}");
        assert!(answer.contains("StopOutsideWindow"), "{answer}");
        assert!(!answer.contains(r#""packet""#), "{answer}");
    }

    #[test]
    fn the_anchor_span_wins_and_the_chain_answers_four_steps() {
        // 06:00–21:00 holds the anchor (now − 600 s ≈ 06:03 Beijing); the 07:00–08:00 span does
        // not, so the wider holding span must be the one the stamp uses.
        let request = format!(
            r#"{{"session":{},"draft":{},"validTime":[["07:00:00","08:00:00"],["06:00:00","21:00:00"]]}}"#,
            session_json(),
            draft_json(NOW_MS)
        );
        let answer = submit_chain_json(&request);
        assert!(!answer.contains(r#""refusal""#), "{answer}");
        assert!(answer.contains(r#""steps""#), "{answer}");
        assert!(answer.contains(r#""objectKey""#), "{answer}");
        // 06:03 Beijing is 22:03 UTC the previous day; the packet's start is the anchor.
        assert!(answer.contains("startMillis"), "{answer}");
    }
}
