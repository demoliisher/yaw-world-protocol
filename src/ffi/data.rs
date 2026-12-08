//! The data layer (`data/`): pure data semantics over caller-owned paths.
//!
//! Every export here takes and returns a UTF-8 JSON document, and answers `{"error":...}` for an
//! input the layer refused before doing any work. A document that parsed but produced nothing (a
//! GeoJSON with no drawable feature) is not an error: it answers `{"ok":false}`, because "this is
//! not a road network" is an answer. None of these send a request — the caller owns the bytes and
//! the cache root.

use serde_json::json;

use super::{err, number_of, parse_str};

/// `NativeCore.schoolKey`: normalise and digest a school name.
pub fn school_key_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let name = match request["name"].as_str() {
        Some(name) => name,
        None => return err("missing name"),
    };
    json!({
        "normalized": crate::data::school_key::normalize(name),
        "digest": crate::data::school_key::digest_of(name),
    })
    .to_string()
}

/// `NativeCore.schoolRoads`: a GeoJSON document → the road network the run judges against.
pub fn school_roads_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let geojson = match request["geojson"].as_str() {
        Some(text) => text,
        None => return err("missing geojson"),
    };
    let network = crate::data::school_roads::parse(
        geojson,
        request["digest"].as_str().unwrap_or(""),
        request["label"].as_str().unwrap_or(""),
        request["url"].as_str().unwrap_or(""),
    );
    let Some(network) = network else {
        return json!({ "ok": false }).to_string();
    };
    match serde_json::to_value(&network) {
        Ok(mut value) => {
            value["ok"] = json!(true);
            value.to_string()
        }
        Err(cause) => err(&format!("school roads: {cause}")),
    }
}

/// `NativeCore.calorie`: the MET table's answer for one run.
pub fn calorie_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let weight = match number_of(&request, "profileWeightKg") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let male = match boolean_of(&request, "male") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let distance = match number_of(&request, "distanceMeters") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let duration = match seconds_of(&request, "durationSeconds") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    json!({ "kcal": crate::data::calorie::calorie(weight, male, distance, duration) }).to_string()
}

/// `NativeCore.weight`: the profile weight the calorie cut uses.
pub fn weight_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let weight = match number_of(&request, "profileWeightKg") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let male = match boolean_of(&request, "male") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    json!({ "weightKg": crate::data::calorie::weight_of(weight, male) }).to_string()
}

/// `NativeCore.cacheRead`: an entry if fresh, otherwise its state.
pub fn cache_read_json(input: &str) -> String {
    use crate::data::cache::EntryState;
    use base64::Engine as _;

    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let cache = match cache_of(&request) {
        Ok(cache) => cache,
        Err(message) => return err(&message),
    };
    let key = match request["key"].as_str() {
        Some(key) => key,
        None => return err("missing key"),
    };
    let freshness = match freshness_of(&request) {
        Ok(freshness) => freshness,
        Err(message) => return err(&message),
    };
    match cache.read(key, freshness) {
        Some(bytes) => {
            let mut out = json!({
                "state": EntryState::Fresh.label(),
                "text": serde_json::Value::Null,
                "dataBase64": serde_json::Value::Null,
            });
            match String::from_utf8(bytes) {
                Ok(text) => out["text"] = json!(text),
                Err(cause) => {
                    out["dataBase64"] =
                        json!(base64::engine::general_purpose::STANDARD.encode(cause.into_bytes()))
                }
            }
            out.to_string()
        }
        None => json!({
            "state": cache.entry_state(key, freshness).label(),
            "text": serde_json::Value::Null,
            "dataBase64": serde_json::Value::Null,
        })
        .to_string(),
    }
}

/// `NativeCore.cacheWrite`: store `text` or `dataBase64` under one key.
pub fn cache_write_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let cache = match cache_of(&request) {
        Ok(cache) => cache,
        Err(message) => return err(&message),
    };
    let key = match request["key"].as_str() {
        Some(key) => key,
        None => return err("missing key"),
    };
    let bytes = match value_of(&request) {
        Ok(bytes) => bytes,
        Err(message) => return err(&message),
    };
    match cache.write(key, &bytes) {
        Ok(()) => json!({ "ok": true }).to_string(),
        Err(cause) => err(&format!("write {}: {cause}", cache.root().display())),
    }
}

/// `NativeCore.cacheKeys`: every key the root holds.
pub fn cache_keys_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let cache = match cache_of(&request) {
        Ok(cache) => cache,
        Err(message) => return err(&message),
    };
    json!({ "keys": cache.keys() }).to_string()
}

/// `NativeCore.cacheDelete`: drop one key.
pub fn cache_delete_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let cache = match cache_of(&request) {
        Ok(cache) => cache,
        Err(message) => return err(&message),
    };
    let key = match request["key"].as_str() {
        Some(key) => key,
        None => return err("missing key"),
    };
    match cache.delete(key) {
        Ok(()) => json!({ "ok": true }).to_string(),
        Err(cause) => err(&format!("delete {}: {cause}", cache.root().display())),
    }
}

/// `true`/`false`, required: a missing sex flag would silently select the 54 kg fallback.
fn boolean_of(request: &serde_json::Value, key: &str) -> Result<bool, String> {
    match request[key].as_bool() {
        Some(value) => Ok(value),
        None => Err(format!("missing {key}")),
    }
}

/// A whole number of seconds. JSON has one number type, so `100` and `100.0` both arrive here and
/// both answer `100`.
fn seconds_of(request: &serde_json::Value, key: &str) -> Result<u64, String> {
    let value = number_of(request, key)?;
    if !value.is_finite() || value < 0.0 {
        return Err(format!("{key} must be a non-negative number"));
    }
    Ok(value.trunc() as u64)
}

/// `{"root","policy","maxBytes","maxEntries"}` → a cache, or the sentence explaining what is
/// missing.
///
/// The bounds are required rather than defaulted: the client owns them per cache (512 KiB and 16
/// schools for the road network), and a bound silently applied to the wrong cache is worse than a
/// refused call.
fn cache_of(request: &serde_json::Value) -> Result<crate::data::cache::FileCache, String> {
    use crate::data::cache::{FileCache, KeyPolicy};

    let root = match request["root"].as_str() {
        Some(root) if !root.is_empty() => root,
        _ => return Err("missing root".to_string()),
    };
    let policy = match request["policy"].as_str() {
        Some(label) => match KeyPolicy::parse(label) {
            Some(policy) => policy,
            None => return Err(format!("unknown policy: {label}")),
        },
        None => return Err("missing policy".to_string()),
    };
    let max_bytes = request["maxBytes"].as_u64().ok_or("missing maxBytes")?;
    let max_entries = request["maxEntries"].as_u64().ok_or("missing maxEntries")?;
    let max_entries = usize::try_from(max_entries).map_err(|_| "maxEntries is too large")?;
    Ok(FileCache::new(root, max_bytes, max_entries, policy))
}

/// `ttlSecs` and `nowSecs` travel together or not at all.
///
/// A TTL without a clock cannot be judged, and nothing in this crate reads a platform clock, so the
/// caller supplies both. No `ttlSecs` means "believe the entry forever", which is what the road
/// network does today.
fn freshness_of(
    request: &serde_json::Value,
) -> Result<Option<crate::data::cache::Freshness>, String> {
    let Some(ttl_secs) = request["ttlSecs"].as_u64() else {
        return Ok(None);
    };
    match request["nowSecs"].as_u64() {
        Some(now_secs) => Ok(Some(crate::data::cache::Freshness { ttl_secs, now_secs })),
        None => Err("missing nowSecs: a ttl needs the caller's clock".to_string()),
    }
}

/// The value a cache write stores: `text` as UTF-8, or `dataBase64` when the caller has bytes.
fn value_of(request: &serde_json::Value) -> Result<Vec<u8>, String> {
    use base64::Engine as _;

    if let Some(text) = request["text"].as_str() {
        return Ok(text.as_bytes().to_vec());
    }
    if let Some(encoded) = request["dataBase64"].as_str() {
        return base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|cause| format!("dataBase64: {cause}"));
    }
    Err("missing text or dataBase64".to_string())
}


// ---------------------------------------------------------------------------------------------
// The credited-mileage table (`core/src/data/credited.rs`).
//
// The server's scored-mileage semantics the client used to re-derive in Kotlin
// (`CreditedMileage` + `SchoolModState.isInvalidRun`): per record, whether the server keeps it
// out of the mileage, and how much of its distance survives the floor and the day's shared cap.
// Two doors over one engine: the history page's whole list, and the "already credited today"
// number the sim page's preview subtracts from the cap. The caller owns the records (its
// accumulated pages, or today's slice) and the device's UTC offset; the mod text is read
// leniently — absent or unparsable means no bounds and no windows, exactly what the Kotlin
// originals rendered while the mod was still loading.
// ---------------------------------------------------------------------------------------------

/// Shared body of [`history_table_json`] and [`credited_today_json`].
///
/// Request: `{"records":[{"id":..,"complete":..,"startMillis":..,"validDistanceMeters":..}…],
/// "mod":<school mod text>,"sex":<0|1>,"zoneOffsetSeconds":<device UTC offset>}`. The answer is
/// `{"rows":{"<id>":{"credited":<metres>,"invalid":<bool>}},"creditedTotal":<metres>}`, or
/// `{"error":..}`.
pub fn credited_table_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let records = match request.get("records").and_then(serde_json::Value::as_array) {
        Some(records) => records,
        None => return err("missing records"),
    };
    let zone_offset = match request.get("zoneOffsetSeconds").and_then(serde_json::Value::as_i64) {
        Some(offset) => offset,
        None => return err("missing zoneOffsetSeconds"),
    };
    let mut parsed = Vec::with_capacity(records.len());
    for record in records {
        let id = match record.get("id").and_then(serde_json::Value::as_str) {
            Some(id) => id.to_string(),
            None => return err("record missing id"),
        };
        let start = match record.get("startMillis").and_then(serde_json::Value::as_i64) {
            Some(start) => start,
            None => return err("record missing startMillis"),
        };
        let complete = record
            .get("complete")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let distance = record
            .get("validDistanceMeters")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        parsed.push((id, complete, start, distance));
    }
    let mod_text = request.get("mod").and_then(serde_json::Value::as_str).unwrap_or("");
    let sex = request.get("sex").and_then(serde_json::Value::as_u64).unwrap_or(1) as usize;
    let rule = match crate::data::credited::rule_from_mod_text(mod_text, sex) {
        Ok(rule) => rule,
        Err(cause) => return err(&cause),
    };
    let rows: Vec<crate::data::credited::Row> = parsed
        .into_iter()
        .map(|(id, complete, start, distance)| crate::data::credited::Row {
            invalid: crate::data::credited::invalid_run(complete, &rule, start, zone_offset),
            id,
            start_millis: start,
            distance_meters: distance,
        })
        .collect();
    let credited = crate::data::credited::of_days(&rows, &rule.bounds, zone_offset);
    let mut credited_by_id = std::collections::HashMap::with_capacity(credited.len());
    for (id, value) in credited {
        credited_by_id.insert(id.to_string(), value);
    }
    let mut rows_out = serde_json::Map::with_capacity(rows.len());
    let mut total = 0i64;
    for row in &rows {
        let value = credited_by_id.get(&row.id).copied().unwrap_or(0);
        total += value;
        rows_out.insert(
            row.id.clone(),
            json!({ "credited": value, "invalid": row.invalid }),
        );
    }
    json!({ "rows": rows_out, "creditedTotal": total }).to_string()
}

/// The history page's per-record stats: the whole loaded list in, every record's credited
/// mileage and validity out — the numbers beside each card.
pub fn history_table_json(input: &str) -> String {
    credited_table_json(input)
}

/// The "already credited today" number the sim page's preview subtracts from the daily cap.
/// The caller sends today's records only; the sum is what the server has already paid out.
pub fn credited_today_json(input: &str) -> String {
    credited_table_json(input)
}
// ---------------------------------------------------------------------------------------------
// The read-side form tables (`api/forms.rs`).
//
// The client's three hand-rolled mappings — the record detail, the history list, the semester
// card — become one door each: the server's own documents in, the display-shaped fields out.
// The client keeps the wording; the tables carry the facts and the unit normalisation.
// ---------------------------------------------------------------------------------------------

/// Body of the JNI `recordDetailForm` export. Request `{"detail":<recordDetail 的 data>}`,
/// answer `{"record":{...}|null}` — see `api/forms.rs`.
pub fn record_detail_form_json(input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let detail = match request.get("detail") {
        Some(value) if !value.is_null() => value.clone(),
        _ => serde_json::json!({}),
    };
    crate::api::forms::record_detail_form(&detail).to_string()
}

/// Body of the JNI `historyForm` export — the list rows with their credited verdicts. Request
/// `{"records":[…],"mod","sex","zoneOffsetSeconds"}`; the request/answer contract is on
/// [`history_form`].
pub fn history_form_json(input: &str) -> String {
    crate::api::forms::history_form(input)
}

/// Body of the JNI `semesterCard` export — the card's derivations. Request/answer contract is
/// on [`semester_card`].
pub fn semester_card_json(input: &str) -> String {
    crate::api::forms::semester_card(input)
}

// ---------------------------------------------------------------------------------------------
// The run-completion verdicts (`data/verdict.rs`).
//
// The client's `RunCompletion` (`isUploadable` guard + the per-policy status machines
// `CreditRunPIml.getSportRecord` signs from) becomes one door. `uploadable` needs only the two
// run totals — the upload queue and the sim page's gate call it on its own — while the verdict
// additionally takes the checkpoint list and the rule the run was started under. The answer
// carries `complete`/`unCompleteReason` only when a verdict was asked for, so the two callers'
// shapes stay distinct.
// ---------------------------------------------------------------------------------------------

/// Request: `{"durationSeconds","distanceMeters","checkpoints"?:[{"isPass","isFixed","position"}…],
/// "selDistanceMeters"?,"selRunTimeSeconds"?,"policy"?,"destinationDistanceMeters"?}`. A
/// `destinationDistanceMeters` that is absent or not a number (Kotlin cannot serialise `NaN`)
/// reads as "no last fix". The answer is `{"uploadable":<bool>}` plus, when `checkpoints` came
/// in, `{"complete":<bool>,"unCompleteReason":<int>}` — or `{"error":..}`.
pub fn run_verdict_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let duration = match request.get("durationSeconds").and_then(serde_json::Value::as_i64) {
        Some(duration) => duration,
        None => return err("missing durationSeconds"),
    };
    let distance = match request.get("distanceMeters").and_then(serde_json::Value::as_f64) {
        Some(distance) => distance,
        None => return err("missing distanceMeters"),
    };
    let mut out = json!({ "uploadable": crate::data::verdict::uploadable(duration, distance) });
    let checkpoints = match request.get("checkpoints") {
        Some(serde_json::Value::Null) | None => return out.to_string(),
        Some(value) => value,
    };
    let policy = match request.get("policy").and_then(serde_json::Value::as_i64) {
        Some(policy) => policy as i32,
        None => return err("missing policy"),
    };
    let mut parsed = Vec::new();
    for (index, checkpoint) in checkpoints.as_array().map(Vec::as_slice).unwrap_or(&[]).iter().enumerate() {
        let position = match checkpoint.get("position").and_then(serde_json::Value::as_i64) {
            Some(position) => position as i32,
            None => return err(&format!("checkpoint {index} missing position")),
        };
        parsed.push(crate::data::verdict::CheckpointVerdict {
            is_pass: checkpoint.get("isPass").and_then(serde_json::Value::as_bool).unwrap_or(false),
            is_fixed: checkpoint.get("isFixed").and_then(serde_json::Value::as_bool).unwrap_or(false),
            position,
        });
    }
    let sel_distance = request.get("selDistanceMeters").and_then(serde_json::Value::as_i64).unwrap_or(0) as i32;
    let sel_run_time = request.get("selRunTimeSeconds").and_then(serde_json::Value::as_i64).unwrap_or(0) as i32;
    let destination_distance = request.get("destinationDistanceMeters").and_then(serde_json::Value::as_f64).unwrap_or(f64::NAN);
    let verdict = crate::data::verdict::outcome(
        duration,
        distance,
        sel_distance,
        sel_run_time,
        &parsed,
        policy,
        destination_distance,
    );
    let fields = out.as_object_mut().unwrap();
    fields.insert("complete".into(), json!(verdict.complete));
    fields.insert("unCompleteReason".into(), json!(verdict.un_complete_reason));
    out.to_string()
}

