//! The official-protocol door: the exports under `NativeCore.apiCall` / `login` / `pathSign` /
//! `buildRunPacket` / `obsPut` / `obsRunRead` / `obsReadTicketBody`.
//!
//! This is the bottom layer every other submodule is built on. Using it means knowing the
//! protocol: which endpoint, which body, which session, which OBS object. The run packet export is
//! the protocol artifact itself — a 45-key upload document plus its envelope and signature — not
//! an answer derived from one.
//!
//! Each function has a `*_with` twin that takes an `HttpClient`, so the request half can be
//! inspected offline; the public name is the twin wired to `UreqHttpClient`.

use serde_json::json;

use super::err;

/// `NativeCore.buildRunPacket`: a `ReportInput` and its ids → the upload body, envelope, object
/// key and every total the client displays. The only copy of the packet construction there is.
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

/// `NativeCore.apiCall`: one prepared gateway request, request and answer both formed here.
pub fn api_call_json(input: &str) -> String {
    let prepared = match api_prepared(input) {
        Ok(prepared) => prepared,
        Err(error) => return err(&error),
    };
    let client = crate::http::UreqHttpClient::new();
    crate::api::api_call_prepared(&client, &prepared).to_json()
}

/// `NativeCore.obsPut`: PUT one presigned OBS object.
pub fn obs_put_json(input: &str) -> String {
    obs_put_with(&crate::http::UreqHttpClient::new(), input)
}

/// `NativeCore.obsReadTicketBody`: the request body that reads one OBS object back.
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

/// `NativeCore.obsRunRead`: read one run's track object back and parse it by column. The decoding
/// lives in [`crate::api::obs_read::run_read_with`], which takes an `HttpClient`; this is the
/// export wired to a real one — the same pair `obsPut` uses.
pub fn obs_run_read_json(input: &str) -> String {
    crate::api::obs_read::run_read_with(&crate::http::UreqHttpClient::new(), input)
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

/// `NativeCore.pathSign`: the per-path signature, for a caller that signs something itself.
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

/// `NativeCore.login`: the login flow — request, result, and the session it produced.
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

