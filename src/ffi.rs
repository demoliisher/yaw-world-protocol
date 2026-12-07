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
    let mut report_input = match request.get("input") {
        Some(value) => match serde_json::from_value::<crate::api::report::ReportInput>(value.clone()) {
            Ok(input) => input,
            Err(error) => return err(&format!("input: {error}")),
        },
        None => return err("missing input"),
    };
    // The stored two-column rows (`step_freq_json` / `speed_json`) merge into windows here, the
    // projection `CoreRunPacket.windowsOf` used to make in Kotlin. A caller that still sends the
    // merged `windows` keeps working; a self-contradicting column pair refuses the whole packet.
    if let Some(steps) = request.get("stepsPerTenSec") {
        let speeds = match request.get("speedsPerTenSec") {
            Some(speeds) => speeds,
            None => return err("stepsPerTenSec without speedsPerTenSec"),
        };
        let steps = match serde_json::from_value::<Vec<crate::api::report::series::StepsRow>>(steps.clone()) {
            Ok(steps) => steps,
            Err(error) => return err(&format!("stepsPerTenSec: {error}")),
        };
        let speeds = match serde_json::from_value::<Vec<crate::api::report::series::SpeedRow>>(speeds.clone()) {
            Ok(speeds) => speeds,
            Err(error) => return err(&format!("speedsPerTenSec: {error}")),
        };
        report_input.windows = match crate::api::report::series::windows_of_pairs(&steps, &speeds) {
            Ok(windows) => windows,
            Err(cause) => return err(&cause),
        };
    }
    packet_json(&crate::api::report::build_report(&report_input, &rrid, &salt5))
}

/// Body of the JNI `savedRunPacket` export: a stored run as it sits on disk
/// (`TrackStore.StoredRun`) + the upload context → the packet, with the packet input document
/// and the minted snapshot carried alongside so the caller can persist the latter for retries.
///
/// Request: `{"savedRun":<StoredRun 原样 JSON>,"context":{uid,unauthorized,address,
/// zoneOffsetSeconds,selDistance,policy,selMinRunTimeSeconds,timeInterval,unqualifiedRate,
/// stepBottom,intervalStepModel,speedStandard,speedTop,stepTop,teacherName,weightKg,male,
/// "uuid"?,"nowMillis"?},"rrid","salt5"}`. The answer is `{"reportInput":..,"snapshot":<null 或
/// 铸造的快照>,"ok":true,"body",..}` — the same packet fields `buildRunPacket` answers with —
/// or `{"error":..}`. The `snapshot` is present only when the run had none and one was minted;
/// on the reuse path the caller keeps the stored one.
pub fn saved_run_packet_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let rrid = match request.get("rrid").and_then(|value| value.as_str()) {
        Some(value) => value.to_string(),
        None => return err("missing rrid"),
    };
    let salt5 = match request.get("salt5").and_then(|value| value.as_str()) {
        Some(value) => value.to_string(),
        None => return err("missing salt5"),
    };
    let saved_run = match request.get("savedRun") {
        Some(value) => value,
        None => return err("missing savedRun"),
    };
    let context = match request.get("context") {
        Some(value) => value,
        None => return err("missing context"),
    };
    // Gson 写出的存档可能带 NaN 字面量（精度列），宽容读进严格 JSON 再解析。成员是
    // 「装着文档的字符串」时先解一层——调用方用 addProperty 递进来的就是这种形状。
    let saved_run = match saved_run {
        serde_json::Value::String(text) => match crate::api::report::savedrun::parse_lenient(&text) {
            Ok(value) => value,
            Err(cause) => return err(&format!("savedRun: {cause}")),
        },
        other => match serde_json::to_string(&other).map_err(|cause| format!("savedRun: {cause}")) {
            Ok(text) => match crate::api::report::savedrun::parse_lenient(&text) {
                Ok(value) => value,
                Err(cause) => return err(&format!("savedRun: {cause}")),
            },
            Err(cause) => return err(&cause),
        },
    };
    let run = match serde_json::from_value::<crate::api::report::savedrun::StoredRun>(saved_run) {
        Ok(run) => run,
        Err(error) => return err(&format!("savedRun: {error}")),
    };
    let context =
        match serde_json::from_value::<crate::api::report::savedrun::RunContext>(context.clone()) {
            Ok(context) => context,
            Err(error) => return err(&format!("context: {error}")),
        };
    let (report_input, minted) = match crate::api::report::savedrun::saved_run_input(&run, &context) {
        Ok(pair) => pair,
        Err(cause) => return err(&cause),
    };
    let parsed_input = match serde_json::from_value::<crate::api::report::ReportInput>(report_input.clone()) {
        Ok(parsed) => parsed,
        Err(error) => return err(&format!("input: {error}")),
    };
    let report = crate::api::report::build_report(&parsed_input, &rrid, &salt5);
    let mut out = packet_value(&report);
    let fields = out.as_object_mut().unwrap();
    fields.insert("reportInput".into(), report_input);
    fields.insert("snapshot".into(), serde_json::to_value(minted).unwrap_or(serde_json::Value::Null));
    out.to_string()
}

fn packet_json(report: &crate::api::report::Report) -> String {
    packet_value(report).to_string()
}

fn packet_value(report: &crate::api::report::Report) -> serde_json::Value {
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
    serde_json::from_str(&out.to_json()).expect("the packet document is strict JSON")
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

/// Body of the JNI `obsPutTicketBody` export: the write path's presigned-PUT ticket body —
/// the four keys the official client sends (`bucketName` the write path's constant,
/// `method: Put`, `contentType: text/plain`), in its order.
pub fn obs_put_ticket_body_json(input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let object_key = match request.get("objectKey").and_then(serde_json::Value::as_str) {
        Some(key) if !key.is_empty() => key.to_string(),
        _ => return err("missing objectKey"),
    };
    // 与其它门同一形状：一个对象包住正文，调用方先查 error 再取 body。
    json!({ "ok": true, "body": crate::api::obs_read::put_ticket_body(&object_key) }).to_string()
}

/// Body of the JNI `obsTicketParse` export: the server's `obs/temporary/url` `data` in, the
/// ticket out — see `api/obs_read.rs`'s `parse_ticket`.
pub fn obs_ticket_parse_json(input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return err(&format!("invalid input: {error}")),
    };
    let data = match request.get("data").and_then(serde_json::Value::as_str) {
        Some(data) => data,
        None => return err("missing data"),
    };
    let (ticket, note) = crate::api::obs_read::parse_ticket(data);
    json!({
        "ticket": ticket.map(|ticket| json!({
            "signedUrl": ticket.signed_url,
            "headers": ticket.headers.iter().map(|(name, value)| json!({"name": name, "value": value})).collect::<Vec<_>>(),
        })),
        "note": note,
    })
    .to_string()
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




pub(crate) fn err(msg: &str) -> String {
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
    out.as_object_mut().unwrap().insert("policy".into(), table.to_value());
    out.to_string()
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

    const MOD_TEXT: &str = r#"{"policy":[
        {"minDistance":1000,"dayGoal":5000.0,
         "validTime":[{"start":"06:00:00","end":"21:00:00"}],
         "validDate":{"start":"2026-09-15","end":"2026-12-27"}}
    ]}"#;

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
        let bad_window = covers(json!({ "text": r#"{"policy":[{"validTime":[{"start":"6am","end":"21:00:00"}]}]}"#, "startMillis": 1, "zoneOffsetSeconds": 28800 }));
        assert_eq!(bad_window["error"], "validTime span is not {\"start\":\"HH:mm:ss\",\"end\":\"HH:mm:ss\"}");
        let bad_date = covers(json!({ "text": r#"{"policy":[{"validDate":{"start":"2026-9-15","end":"2026-12-27"}}]}"#, "startMillis": 1, "zoneOffsetSeconds": 28800 }));
        assert!(bad_date["error"].as_str().unwrap().contains("validDate"));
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
            "speedsPerTenSec": [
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
