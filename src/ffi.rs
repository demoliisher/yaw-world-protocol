//! JSON helper layer under the JNI bridge — one Rust function per Kotlin
//! entry point, each taking and returning UTF-8 JSON strings.

use serde_json::json;

/// Version string: `<package version>+<12 hex of the core source hash>`, injected by `build.rs`.
///
/// The JNI bridge returns this same constant. Two literals would let Rust and Kotlin disagree
/// about which source set the loaded `.so` was compiled from, which is the whole point of the
/// string: the `.so` is a checked-in artifact that no build task regenerates.
pub const CORE_VERSION: &str = env!("CORE_VERSION");













/// Body of `campus_build_run_packet`, shared with the JNI `buildRunPacket` export so the Android
/// client and every C caller reach the same implementation.
pub fn build_run_packet_json(input: &str) -> String {
    let request = match serde_json::from_str::<serde_json::Value>(input) {
        Ok(value) => value,
        Err(_) => return err("invalid input"),
    };
    let rrid = match request.get("rrid").and_then(|value| value.as_str()) {
        Some(value) => value.to_string(),
        None => return err("missing rrid"),
    };
    let salt5 = match request.get("salt5").and_then(|value| value.as_str()) {
        Some(value) => value.to_string(),
        None => return err("missing salt5"),
    };
    let report_input = match request.get("input") {
        Some(value) => match serde_json::from_value::<crate::api::report::ReportInput>(value.clone()) {
            Ok(input) => input,
            Err(error) => return err(&format!("input: {error}")),
        },
        None => return err("missing input"),
    };
    packet_json(&crate::api::report::build_report(&report_input, &rrid, &salt5))
}

fn packet_json(report: &crate::api::report::Report) -> String {
    use crate::api::report::json::{JObj, JVal};

    let mut sign_fields = JObj::new();
    for (key, value) in &report.sign_fields {
        sign_fields.put(key, JVal::Str(value.clone()));
    }
    let mut out = JObj::new();
    out.put("ok", JVal::Bool(true))
        .put("body", JVal::Str(report.body_json.clone()))
        .put("envelope", JVal::Str(report.envelope_json.clone()))
        .put("objectKey", JVal::Str(report.object_key.clone()))
        .put("runData", JVal::Str(report.run_data_json.clone()))
        .put("locJson", JVal::Str(report.loc_json.clone()))
        .put("stepsPerTenSec", JVal::Str(report.steps_json.clone()))
        .put("speedPerTenSec", JVal::Str(report.speeds_json.clone()))
        .put("laps", JVal::Str(report.laps_json.clone()))
        .put("segments", JVal::Str(report.segments_json.clone()))
        .put("fivePointJson", JVal::Str(report.five_point_json.clone()))
        .put("signFields", JVal::Raw(sign_fields.to_json()))
        .put("originalSign", JVal::Str(report.original_sign.clone()))
        .put("signature", JVal::Str(report.signature.clone()))
        .put("distanceMeters", JVal::Int(report.distance_meters as i64))
        .put("durationSeconds", JVal::Int(report.duration_seconds))
        .put("steps", JVal::Int(report.steps as i64))
        .put("calorie", JVal::Int(report.calorie as i64))
        .put("speed", JVal::Int(report.speed_stored))
        .put("avgStepFreq", JVal::Int(report.avg_step_freq as i64))
        .put("totalAscent", JVal::Int(report.total_ascent as i64))
        .put(
            "useMobilityTools",
            JVal::Int(report.use_mobility_tools as i64),
        )
        .put(
            "status",
            JVal::Int(crate::api::report::status_of(report.use_mobility_tools) as i64),
        );
    out.to_json()
}




/// Body of `campus_api_call`, shared with the JNI `apiCall` export.
pub fn api_call_json(input: &str) -> String {
    let prepared = match api_prepared(input) {
        Ok(prepared) => prepared,
        Err(error) => return err(&error),
    };
    let client = crate::http::UreqHttpClient::new();
    crate::api::api_call_prepared(&client, &prepared).to_json()
}




/// Body of [`campus_obs_put`], shared with the JNI `obsPut` export.
pub fn obs_put_json(input: &str) -> String {
    obs_put_with(&crate::http::UreqHttpClient::new(), input)
}



/// Body of [`campus_obs_read_ticket_body`], shared with the JNI `obsReadTicketBody` export.
pub fn obs_read_ticket_body_json(input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let object_key = match request.get("objectKey").and_then(serde_json::Value::as_str) {
        Some(key) if !key.is_empty() => key.to_string(),
        _ => {
            let start = match request.get("startTime").and_then(serde_json::Value::as_i64) {
                Some(start) => start,
                None => return err("missing objectKey (or startTime+uuid)"),
            };
            let uuid = match request.get("uuid").and_then(serde_json::Value::as_str) {
                Some(uuid) if !uuid.is_empty() => uuid,
                _ => return err("missing uuid"),
            };
            let sport = request.get("sportType").and_then(serde_json::Value::as_i64).unwrap_or(1);
            crate::api::obs_read::object_key_of(start, uuid, sport)
        }
    };
    crate::api::obs_read::read_ticket_body(&object_key)
}

fn obs_put_with(client: &dyn crate::http::HttpClient, input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let url = match request.get("url").and_then(serde_json::Value::as_str) {
        Some(url) if !url.is_empty() => url.to_string(),
        _ => return err("missing url"),
    };
    let headers: Vec<(String, String)> = request
        .get("headers")
        .and_then(serde_json::Value::as_object)
        .map(|headers| {
            headers
                .iter()
                .map(|(name, value)| {
                    let value = match value {
                        serde_json::Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    (name.clone(), value)
                })
                .collect()
        })
        .unwrap_or_default();
    let body = request
        .get("body")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    match crate::http::put_bytes(client, &url, &headers, body.as_bytes()) {
        Ok(response) => json!({
            "status": response.status,
            "body": response.text_lossy(),
            "location": response.header("location"),
            "failure": serde_json::Value::Null,
        })
        .to_string(),
        Err(error) => json!({
            "status": 0,
            "body": "",
            "location": serde_json::Value::Null,
            "failure": error.to_string(),
        })
        .to_string(),
    }
}





/// Body of [`campus_path_sign`], shared with the JNI `pathSign` export.
pub fn path_sign_json(input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let path = match request.get("path").and_then(serde_json::Value::as_str) {
        Some(path) if !path.is_empty() => path,
        _ => return err("missing path"),
    };
    let origin = request
        .get("origin")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(crate::session::DEFAULT_BASE_URL);
    let salt = request
        .get("salt")
        .and_then(serde_json::Value::as_str)
        .unwrap_or(crate::api::headers::SALT5);
    json!({ "sign": crate::api::headers::path_sign(origin, path, salt) }).to_string()
}



/// Body of `campus_login`.
pub fn login_json(input: &str) -> String {
    login_with(&crate::http::UreqHttpClient::new(), input)
}

fn login_with(client: &dyn crate::http::HttpClient, input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let session = match session_of(&request) {
        Ok(session) => session,
        Err(error) => return err(&error),
    };
    let account = text_of(&request, "account");
    let prepared = match crate::api::prepare_login(
        &session,
        &account,
        &text_of(&request, "password"),
        request
            .get("loginType")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(1) as i32,
        &text_of(&request, "uuid"),
        request.get("smsCode").and_then(serde_json::Value::as_str),
    ) {
        Ok(prepared) => prepared,
        Err(error) => return err(&error),
    };
    let outcome = crate::api::login_outcome(
        crate::api::api_call_prepared(client, &prepared),
        &account,
        session.device.clone(),
    );
    json!({
        "request": api_request_value(&prepared),
        "result": outcome.result.to_value(),
        "session": outcome.session_value(),
        "sessionError": outcome.session_error,
    })
    .to_string()
}




/// The shared reader of both API exports: endpoint name, body, session, and the optional pins.
fn api_prepared(input: &str) -> Result<crate::api::PreparedCall, String> {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return Err(format!("invalid input: {error}")),
    };
    let name = request
        .get("endpoint")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing endpoint")?;
    let endpoint = crate::api::by_name(name).ok_or_else(|| format!("unknown endpoint {name}"))?;
    let session = session_of(&request)?;

    let params = match request.get("params") {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(value) => value.to_string(),
        None => String::new(),
    };
    let vars: Vec<(String, String)> = request
        .get("vars")
        .and_then(serde_json::Value::as_object)
        .map(|vars| {
            vars.iter()
                .map(|(key, value)| {
                    let value = match value {
                        serde_json::Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    (key.clone(), value)
                })
                .collect()
        })
        .unwrap_or_default();
    let authorization = request
        .get("authorization")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let nonce = request
        .get("nonce")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let time_stamp_ms = request.get("timeStamp").and_then(serde_json::Value::as_u64);
    let debug = request
        .get("debug")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let mut call = crate::api::CallRequest::new(endpoint, &params);
    call.vars = vars
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    call.authorization = authorization.as_deref();
    call.nonce = nonce.as_deref();
    call.time_stamp_ms = time_stamp_ms;
    call.debug = debug;
    crate::api::prepare(&session, &call)
}


/// The `session` member of an input document. Every export needs one and none may invent it.
fn session_of(request: &serde_json::Value) -> Result<crate::session::Session, String> {
    let session_text = request.get("session").ok_or("missing session")?.to_string();
    crate::session::Session::from_json(&session_text).map_err(|error| error.to_string())
}

/// One string member, empty when absent. Credentials are read this way rather than refused here:
/// a blank password is the server's answer to give, not a relay error.
fn text_of(request: &serde_json::Value, name: &str) -> String {
    request
        .get(name)
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn api_request_value(prepared: &crate::api::PreparedCall) -> serde_json::Value {
    let headers: Vec<serde_json::Value> = prepared
        .headers
        .pairs()
        .iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect();
    let mut out = json!({
        "endpoint": prepared.endpoint.name,
        "method": prepared.endpoint.method.as_str(),
        "url": prepared.url,
        "headers": headers,
        "headerSignPlaintext": prepared.header_sign_plaintext,
        "body": prepared.wire_body,
        "plaintextBody": prepared.plaintext_body,
        "encrypted": prepared.encrypted,
    });
    if let Some(debug) = &prepared.debug {
        out["debug"] = json!({
            "bodyWrapper": prepared.envelopes.body.as_deref().unwrap_or(""),
            "bodyOpens": debug.body,
            "headerWrapper": prepared.envelopes.header.as_str(),
            "headerOpens": debug.header,
        });
    }
    out
}









// ---------------------------------------------------------------------------------------------
// The data layer (`core/src/data/`): pure data semantics over caller-owned paths.
//
// Every export here takes and returns the same UTF-8 JSON document shape as the rest of this file:
// `str_of` in, `cstr` out, and `{"error":...}` for an input the layer refused before doing any
// work. A document that parsed but produced nothing (a GeoJSON with no drawable feature) is not an
// error: it answers `{"ok":false}`, because "this is not a road network" is an answer.
// ---------------------------------------------------------------------------------------------


/// Body of campus_data_school_key.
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


/// Body of campus_data_school_roads.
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


/// Body of campus_data_address.
pub fn address_json(input: &str) -> String {
    use crate::data::geocode;

    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let source = match request["source"].as_str() {
        Some(label) => label,
        None => return err("missing source"),
    };
    let response = request.get("response").filter(|value| !value.is_null());
    match source {
        "amap" => match geocode::amap_parts(response) {
            Some(parts) => json!({
                "province": parts.province,
                "city": parts.city,
                "district": parts.district,
            })
            .to_string(),
            None => json!({ "province": "", "city": "", "district": "" }).to_string(),
        },
        "nominatim" => json!({
            "province": "",
            "city": geocode::nominatim_city(response),
            "district": "",
        })
        .to_string(),
        other => err(&format!("unknown source: {other}")),
    }
}




/// Body of campus_data_calorie.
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




/// Body of campus_data_weight.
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




/// Body of campus_data_cache_read.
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


/// Body of campus_data_cache_write.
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




/// Body of campus_data_cache_keys.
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


/// Body of campus_data_cache_delete.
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

/// Parse a request body; a body that is not JSON is the error sentence.
fn parse_str(input: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(input).map_err(|cause| format!("invalid input: {cause}"))
}

fn number_of(request: &serde_json::Value, key: &str) -> Result<f64, String> {
    match request[key].as_f64() {
        Some(value) => Ok(value),
        None => Err(format!("missing {key}")),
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
/// The bounds are required rather than defaulted: the client keeps them per cache (400 KiB and 8
/// campuses for the basemap, 512 KiB and 16 schools for the road network), and one cache's bound
/// silently applied to another is worse than a refused call.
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
/// caller supplies both. No `ttlSecs` means "believe the entry forever", which is what the basemap
/// and the road network do today.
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




fn err(msg: &str) -> String {
    json!({ "error": msg }).to_string()
}

// ---------------------------------------------------------------------------------------------
// The source layer (`core/src/source/`): third-party HTTP.
//
// Unlike `campus_data_*`, these functions **send a request**. They take the same JSON-in /
// JSON-out shape and the same `{"error":...}` for a refused input, but a transport failure is a
// normal answer, not an error object: `{"ok":false,"failure":"..."}`. That split matters to the
// caller — "the input was wrong" is a bug in the app, "the CDN timed out" is a Tuesday.
//
// Every entry point builds its own `UreqHttpClient`; there is no global client and no connection
// pool shared across calls. `ureq` pools per `Agent` and this crate has no long-lived one, so a
// call costs a fresh TLS handshake. That is the same shape the Kotlin layer had (one client per
// budget) and it keeps this layer free of process-wide state, which is what makes it testable.
// ---------------------------------------------------------------------------------------------


/// Body of campus_source_amap.
pub fn source_amap_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let latitude = match number_of(&request, "lat") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let longitude = match number_of(&request, "lng") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let key = match request["key"].as_str() {
        Some(key) if !key.trim().is_empty() => key,
        _ => return err("missing key"),
    };
    let budget = millis_or(&request, "timeoutMillis", 4_000);
    let client = crate::http::UreqHttpClient::new();
    match crate::source::geocode::amap_reverse(&client, key, latitude, longitude, budget) {
        Ok(city) => json!({ "ok": true, "city": city }).to_string(),
        Err(failure) => json!({ "ok": false, "failure": failure.to_string() }).to_string(),
    }
}


/// Body of campus_source_nominatim.
pub fn source_nominatim_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let latitude = match number_of(&request, "lat") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let longitude = match number_of(&request, "lng") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let budget = millis_or(&request, "timeoutMillis", 4_000);
    let client = crate::http::UreqHttpClient::new();
    match crate::source::geocode::nominatim_reverse(&client, latitude, longitude, budget) {
        Ok(city) => json!({ "ok": true, "city": city }).to_string(),
        Err(failure) => json!({ "ok": false, "failure": failure.to_string() }).to_string(),
    }
}

/// Body of campus_source_geojson: one document, fetched as text. Kept for callers that fetch a
/// URL they hold themselves (a debug overlay document); the school mod has its own
/// [`school_mod_download_json`] with parsing included.
pub fn source_geojson_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let url = match request["url"].as_str() {
        Some(url) if !url.is_empty() => url,
        _ => return err("missing url"),
    };
    let budget = millis_or(&request, "timeoutMillis", 45_000);
    let client = crate::http::UreqHttpClient::new();
    match crate::source::fetch_text(
        &client,
        &crate::http::HttpRequest::get(url)
            .timeout(budget)
            .header("Accept", "application/geo+json, application/json")
            .header("User-Agent", crate::source::CDN_USER_AGENT),
    ) {
        Ok(text) => json!({ "ok": true, "geojson": text }).to_string(),
        Err(failure) => json!({ "ok": false, "failure": failure.to_string() }).to_string(),
    }
}

/// A `timeoutMillis` field, or the given default when it is absent, zero or not a number.
fn millis_or(request: &serde_json::Value, key: &str, default_millis: u64) -> std::time::Duration {
    match request[key].as_u64() {
        Some(millis) if millis > 0 => std::time::Duration::from_millis(millis),
        _ => std::time::Duration::from_millis(default_millis),
    }
}

// ---------------------------------------------------------------------------------------------
// The entity layer (`core/src/data/entity.rs`): what an answered `data` member *is*.
//
// Pure functions over text the caller already has -- nothing here sends a request or reads a file,
// so every one of them is a `cargo test` assertion rather than a device check.
// ---------------------------------------------------------------------------------------------




/// Body of [`campus_session_document`].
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

// ---------------------------------------------------------------------------------------------
// The checkpoint tracker (`core/src/session/checkpoints.rs`), through its C entry point.
//
// One export with an `op`, rather than four: the tracker is stateful, so a caller has to keep the
// same handle across calls anyway, and four functions would be four copies of the same input
// parsing. `begin` / `update` / `next` / `rebuild` / `reset` are the whole surface the client uses.
// ---------------------------------------------------------------------------------------------


/// Body of [`campus_checkpoints`].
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
fn lat_lng_of(row: &serde_json::Value) -> Result<crate::api::report::GeoPoint, String> {
    let latitude = row
        .get("lat")
        .or_else(|| row.get("latitude"))
        .and_then(serde_json::Value::as_f64);
    let longitude = row
        .get("lng")
        .or_else(|| row.get("longitude"))
        .and_then(serde_json::Value::as_f64);
    match (latitude, longitude) {
        (Some(latitude), Some(longitude)) => Ok(crate::api::report::GeoPoint {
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

// ---------------------------------------------------------------------------------------------
// The trajectory generator (`yaw-world-running-simulator`), through the same JSON-in/JSON-out
// door as everything else. The sim is its own crate; this entry only adapts its
// `simulate_with_points` to the FFI surface, so the Android client reaches the generator over
// the `.so` it already loads instead of a second native artifact.
// ---------------------------------------------------------------------------------------------

/// Body of `campus_sim_run`, shared with the JNI `simRun` export.
///
/// Request: `{"mod":<school mod JSON as fetched>,"start":[lng,lat],"points":[<SimCheckpoint>…],
/// "sex":<0 female|1 male>,"targetM":<metres>,"seed":<u64>}`. `points` is the server's
/// checkpoint answer parsed into the sim's `SimCheckpoint` shape (GCJ-02, exactly one
/// `is_fixed`); `start` is GCJ-02 `[lng, lat]`. The answer is the sim's `RunRecord` serialized
/// (fixes carry relative seconds in `t`; stamping the absolute clock is the caller's job), or
/// `{"error":..}` for a refused input.
pub fn sim_run_json(input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let mod_value = match request.get("mod") {
        Some(value @ serde_json::Value::Object(_)) => value.clone(),
        _ => return err("missing mod"),
    };
    let m = match yaw_world_running_simulator::SchoolMod::from_value(&mod_value) {
        Ok(m) => m,
        Err(error) => return err(&format!("mod: {error}")),
    };
    let start = match request.get("start").and_then(serde_json::Value::as_array) {
        Some(pair) if pair.len() == 2 => match (pair[0].as_f64(), pair[1].as_f64()) {
            (Some(lng), Some(lat)) => (lng, lat),
            _ => return err("start is not two numbers"),
        },
        _ => return err("missing start"),
    };
    let points = match request.get("points").and_then(serde_json::Value::as_array) {
        Some(rows) => {
            let mut points = Vec::with_capacity(rows.len());
            for row in rows {
                let obj = match row.as_object() {
                    Some(obj) => obj,
                    None => return err("points rows must be objects"),
                };
                let id = match obj.get("id").and_then(serde_json::Value::as_i64) {
                    Some(id) => id,
                    None => return err("point missing id"),
                };
                let name = obj
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let gcj02 = match obj.get("gcj02").and_then(serde_json::Value::as_array) {
                    Some(pair) if pair.len() == 2 => match (pair[0].as_f64(), pair[1].as_f64()) {
                        (Some(lng), Some(lat)) => (lng, lat),
                        _ => return err("point gcj02 is not two numbers"),
                    },
                    _ => return err("point missing gcj02"),
                };
                let radius = obj
                    .get("radiusM")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(crate::session::checkpoints::CHECKPOINT_RADIUS_METERS);
                let is_fixed = obj
                    .get("isFixed")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                points.push(yaw_world_running_simulator::SimCheckpoint {
                    id,
                    name,
                    gcj02,
                    radius_m: radius,
                    is_fixed,
                });
            }
            points
        }
        None => return err("missing points"),
    };
    let sex = request
        .get("sex")
        .and_then(serde_json::Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(1);
    let target = request
        .get("targetM")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0);
    let seed = request
        .get("seed")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let params = match params_of(&request) {
        Ok(params) => params,
        Err(message) => return err(&message),
    };
    match yaw_world_running_simulator::simulate_with_points(
        &m,
        &params,
        start,
        &points,
        seed,
        sex,
        target,
    ) {
        Ok(record) => match serde_json::to_string(&record) {
            Ok(text) => text,
            Err(error) => err(&format!("record serialise: {error}")),
        },
        Err(error) => err(&error),
    }
}

/// The sim's parameter overrides out of a `simRun` request, or the defaults when the caller sent
/// none. Each key is optional and each maps one knob of [`SimParams`]; an out-of-band value is an
/// error naming the knob and its bounds (the sim's own `validate`, surfaced here so a client
/// slider cannot silently bend the model).
///
/// `checkpointLoiter` is the one two-value knob, `[lo, hi]` seconds — each checkpoint draws
/// uniformly from that band.
fn params_of(
    request: &serde_json::Value,
) -> Result<yaw_world_running_simulator::SimParams, String> {
    let mut params = yaw_world_running_simulator::SimParams::default();
    let Some(overrides) = request.get("params") else {
        return Ok(params);
    };
    let obj = overrides
        .as_object()
        .ok_or("params must be a JSON object")?;
    let number = |key: &str| -> Result<Option<f64>, String> {
        match obj.get(key) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(value) => value
                .as_f64()
                .map(Some)
                .ok_or_else(|| format!("params.{key} is not a number")),
        }
    };
    if let Some(v) = number("runSpeedMps")? {
        params.run_speed_mps = v;
    }
    if let Some(v) = number("walkSpeedMps")? {
        params.walk_speed_mps = v;
    }
    if let Some(v) = number("staminaM")? {
        params.stamina_m = v;
    }
    if let Some(v) = number("trackBonus")? {
        params.track_bonus = v;
    }
    if let Some(v) = number("restSec")? {
        params.rest_sec = v;
    }
    if let Some(v) = number("staminaDecay")? {
        params.stamina_decay = v;
    }
    match obj.get("checkpointLoiter") {
        None | Some(serde_json::Value::Null) => {}
        Some(value) => {
            let pair = value.as_array().filter(|a| a.len() == 2).ok_or(
                "params.checkpointLoiter is [lo, hi]",
            )?;
            let lo = pair[0].as_f64().ok_or("params.checkpointLoiter[0] is not a number")?;
            let hi = pair[1].as_f64().ok_or("params.checkpointLoiter[1] is not a number")?;
            params.checkpoint_loiter = (lo, hi);
        }
    }
    params.validate().map_err(|error| format!("params: {error}"))?;
    Ok(params)
}

/// Body of `campus_school_mod_manifest`: manifest check — the whole ref list one school's entry
/// carries, oldest first (newest last). The client shows this list for ref switching and decides
/// itself whether a download is needed.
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

/// Body of `campus_school_mod_download`: download — the mod file at `ref` (a caller-chosen ref, or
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

/// Body of `campus_school_mod_parse`: parse — a cached mod text → the attributes a session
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

