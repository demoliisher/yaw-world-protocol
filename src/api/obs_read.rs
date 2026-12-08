//! The read side of the OBS track object.
//!
//! The detail call (`recordDetail`) never carries the track (`jsonFromObs: 1`, `allLocJson: null`):
//! the only carrier is the OBS object `run_data/<yyyyMMddHH of startTime>/<uuid>.json`, whose body
//! is a JSON object with one `Base64(GZIP(text))` value per column. Records made before the OBS
//! migration answer `jsonFromObs: 0` with `allLocJson` filled in and no ticket needed.
//!
//! The module is transport-free at its core: [`run_read_with`] takes a [`HttpClient`], so tests
//! inject a stub and the only wired-up caller is `ffi::obs_run_read_json`.

use serde_json::json;

use crate::http::HttpClient;

/// Bucket the tickets name; mirrors `ObsUploader.BUCKET` / `ObsUpload.BUCKET`.
pub const BUCKET: &str = "iydsj-hbase-hot";

/// Content type the Get ticket names. The official read path (`ObsClient$download$2`) asks for
/// `application/json`, unlike the write path's `text/plain`.
pub const READ_CONTENT_TYPE: &str = "application/json";

/// Content type the write path's ticket names (`ObsClient$putObst$2` puts the body as
/// `text/plain`).
pub const PUT_CONTENT_TYPE: &str = "text/plain";

/// The write path's presigned-PUT ticket body (`HttpRunUploadGateway.fetchPutTicket`): the four
/// keys the official client sends, in its order.
pub fn put_ticket_body(object_key: &str) -> String {
    crate::api::call::ordered_object(&[
        ("bucketName", json!(BUCKET)),
        ("objectKey", json!(object_key)),
        ("method", json!("Put")),
        ("contentType", json!(PUT_CONTENT_TYPE)),
    ])
}

/// The ticket the server's `obs/temporary/url` `data` describes, in its two shapes: the Dart
/// object `{signedUrl, actualSignedRequestHeaders}` (the OBS upload needs the headers, or the
/// signature is missing from the request) and the bare-URL string, accepted only when it has no
/// query — anything else would be a PUT OBS rejects. Ported from `ObsTicketCodec.parse`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ObsTicket {
    pub signed_url: String,
    pub headers: Vec<(String, String)>,
}

pub fn parse_ticket(data: &str) -> (Option<ObsTicket>, String) {
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return (None, "obs ticket 为空".to_string());
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(obj) = value.as_object() {
            let url = obj
                .get("signedUrl")
                .and_then(serde_json::Value::as_str)
                .or_else(|| obj.get("url").and_then(serde_json::Value::as_str))
                .unwrap_or("");
            let headers: Vec<(String, String)> = obj
                .get("actualSignedRequestHeaders")
                .and_then(serde_json::Value::as_object)
                .map(|headers| {
                    headers
                        .iter()
                        .map(|(name, value)| (name.clone(), value.as_str().unwrap_or_default().to_string()))
                        .collect()
                })
                .unwrap_or_default();
            return if url.is_empty() {
                (None, "obs ticket 缺少 signedUrl".to_string())
            } else if headers.is_empty() {
                (None, "obs ticket 缺少 actualSignedRequestHeaders".to_string())
            } else {
                (Some(ObsTicket { signed_url: url.to_string(), headers }), "obj".to_string())
            };
        }
    }
    // Not an object: the bare-URL shape. A query in it carries a signature this client would
    // not know how to keep, so anything with one is refused.
    let url = serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| trimmed.to_string());
    if url.starts_with("http") && !url.contains('?') {
        (Some(ObsTicket { signed_url: url.clone(), headers: Vec::new() }), "string".to_string())
    } else {
        (
            None,
            format!(
                "obs ticket 是字符串但不像可直接 PUT 的地址：{}",
                url.chars().take(60).collect::<String>()
            ),
        )
    }
}

/// The eleven columns a packet object carries. Three recordings reproduce the write order to the
/// key; a column the client never filled is absent from the object rather than present and empty.
pub const PACKET_COLUMNS: [&str; 11] = [
    "rrid",
    "uid",
    "uuid",
    "run_data",
    "step_freq_json",
    "speed_json",
    "segment_json",
    "fixed_point_json",
    "runFaceCheck",
    "extension_json",
    "laps_json",
];

/// `Base64(GZIP(text))` back to text. The empty string the client writes for an absent column
/// decodes to zero bytes upstream, so an empty string stays empty.
pub fn decode_column(gzip_base64: &str) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
    if gzip_base64.is_empty() {
        return Ok(String::new());
    }
    let packed = B64.decode(gzip_base64).map_err(|cause| {
        format!("obs column is not base64 ({} chars): {cause}", gzip_base64.len())
    })?;
    let mut out = Vec::with_capacity(packed.len() * 4);
    let mut decoder = flate2::read::GzDecoder::new(&packed[..]);
    std::io::Read::read_to_end(&mut decoder, &mut out)
        .map_err(|cause| format!("obs column is not gzip ({} bytes after base64): {cause}", packed.len()))?;
    String::from_utf8(out).map_err(|cause| format!("obs column is not utf-8: {cause}"))
}

/// `objectKey` from the detail answer's fields: `run_data/<yyyyMMddHH>/<uuid>.json`, or the
/// indoor prefix for `sportType == 5`. Mirrors `FetchBodyCommand.candidates` without the
/// `--try-fallback-keys` archaeology (the canonical key is what every record written after the
/// OBS migration carries).
pub fn object_key_of(start_millis: i64, uuid: &str, sport_type: i64) -> String {
    let prefix = if sport_type == 5 { "indoor_json" } else { crate::api::report::OBJECT_PREFIX };
    format!(
        "{}/{}/{}.json",
        prefix,
        crate::api::report::format_object_hour(start_millis),
        uuid
    )
}

/// `POST api/obs/temporary/url` body for a **Get** ticket over one object. The caller sends it
/// through the ordinary `obsTicket` endpoint row; the answer decodes with the same ticket parser
/// the write path uses.
pub fn read_ticket_body(object_key: &str) -> String {
    json!({
        "bucketName": BUCKET,
        "objectKey": object_key,
        "method": "Get",
        "contentType": READ_CONTENT_TYPE,
    })
    .to_string()
}

/// One decoded packet, ready for a renderer: the track rows, the per-kilometre laps and the
/// ten-second series, each kept as the JSON it arrived as (the renderer reads field names, and
/// re-shaping them here would only add a second schema to keep in step).
#[derive(Debug, Clone, PartialEq)]
pub struct RunRead {
    /// Where the track came from: `"obs object"` or `"detail.allLocJson"`.
    pub source: &'static str,
    /// The `run_data` column parsed into rows (the column is a JSON *string* wrapping the array).
    pub rows: Vec<serde_json::Value>,
    /// `step_freq_json` rows, empty when the column is absent or empty.
    pub steps: Vec<serde_json::Value>,
    /// `speed_json` rows.
    pub speeds: Vec<serde_json::Value>,
    /// `laps_json` rows (per-kilometre analysis).
    pub laps: Vec<serde_json::Value>,
    /// `segment_json` rows (analysis segments).
    pub segments: Vec<serde_json::Value>,
    /// Fixed checkpoints (`fixed_point_json`), empty when the run had none.
    pub fixed_points: Vec<serde_json::Value>,
    /// Every column with its decoded byte length, for diagnostics.
    pub column_bytes: Vec<(String, usize)>,
}

impl RunRead {
    fn to_json(&self) -> serde_json::Value {
        let columns: serde_json::Map<String, serde_json::Value> = self
            .column_bytes
            .iter()
            .map(|(key, bytes)| (key.clone(), json!(bytes)))
            .collect();
        json!({
            "source": self.source,
            "runData": self.rows,
            "steps": self.steps,
            "speeds": self.speeds,
            "laps": self.laps,
            "segments": self.segments,
            "fixedPoints": self.fixed_points,
            "columnBytes": columns,
        })
    }
}

/// Read one run's track object back: JSON in, `RunRead` out as JSON.
///
/// Input JSON (either form):
///
/// 1. `{"ticket": <obsTicket data as received>, "objectKey": "run_data/…/uuid.json"}` — or
///    `{"startTime": <epoch ms>, "uuid": "...", "sportType": 1}` to have the key built.
/// 2. `{"detail": <recordDetail data as received>}` — the `jsonFromObs = 0` legacy branch: the
///    track rides in the detail body's `allLocJson` and no network happens.
///
/// Output JSON: `RunRead::to_json`, or `{"error":"…"}`. A ticket is the raw `data` member of the
/// obsTicket answer (object with `signedUrl` + `actualSignedRequestHeaders`, or a bare URL string)
/// — the same shapes the write path's ticket parser accepts.
///
/// The transport is injected here; `ffi::obs_run_read_json` is the export wired to the real
/// client, the same pair the write path uses.
pub fn run_read_with(client: &dyn HttpClient, input: &str) -> String {
    let request: serde_json::Value = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(error) => return json!({ "error": format!("invalid input: {error}") }).to_string(),
    };
    match run_read_inner(client, &request) {
        Ok(read) => read.to_json().to_string(),
        Err(error) => json!({ "error": error }).to_string(),
    }
}

fn run_read_inner(
    client: &dyn HttpClient,
    request: &serde_json::Value,
) -> Result<RunRead, String> {
    // Legacy branch first: a detail with an inline track needs no network at all.
    if let Some(detail) = request.get("detail") {
        let inline = detail
            .get("allLocJson")
            .and_then(serde_json::Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .ok_or("detail has no allLocJson track (jsonFromObs=1 records go through the OBS object)")?;
        return inline_read(inline);
    }

    let object_key = match request.get("objectKey").and_then(serde_json::Value::as_str) {
        Some(key) if !key.is_empty() => key.to_string(),
        _ => {
            let start = request
                .get("startTime")
                .and_then(serde_json::Value::as_i64)
                .ok_or("missing objectKey (or startTime+uuid to build one)")?;
            let uuid = request
                .get("uuid")
                .and_then(serde_json::Value::as_str)
                .filter(|text| !text.is_empty())
                .ok_or("missing uuid")?;
            let sport = request.get("sportType").and_then(serde_json::Value::as_i64).unwrap_or(1);
            object_key_of(start, uuid, sport)
        }
    };
    let ticket = request
        .get("ticket")
        .ok_or("missing ticket (the data member of the obsTicket answer)")?;
    let (url, headers) = ticket_of(ticket)?;
    // The ticket's own headers travel with the GET, the same way the write path replays
    // `actualSignedRequestHeaders` on its PUT.
    let mut request = crate::http::HttpRequest::get(&url);
    request.headers.extend(headers);
    let response = client
        .execute(&request)
        .map_err(|error| error.to_string())?;
    if !(200..300).contains(&response.status) {
        return Err(format!("obs GET returned {} — the ticket's sentence, not a transport failure", response.status));
    }
    let body = response.text_lossy();
    decode_object(&body)
        .map(|read| read)
        .map_err(|error| format!("{object_key}: {error}"))
}

/// The legacy `jsonFromObs = 0` branch: `allLocJson` is the rows array as a JSON string.
fn inline_read(inline: &str) -> Result<RunRead, String> {
    let rows = parse_rows(inline, "detail.allLocJson")?;
    Ok(RunRead {
        source: "detail.allLocJson",
        rows,
        steps: Vec::new(),
        speeds: Vec::new(),
        laps: Vec::new(),
        segments: Vec::new(),
        fixed_points: Vec::new(),
        column_bytes: vec![("allLocJson".to_string(), inline.len())],
    })
}

/// The ticket parser of the write path, narrowed to what a GET needs: the object form
/// (`signedUrl`/`url` + `actualSignedRequestHeaders`) or a bare URL string. A ticket without a
/// query string is the "no signature" shape the write path accepts for unauthenticated hosts; OBS
/// always signs, so it is kept for parity only.
fn ticket_of(ticket: &serde_json::Value) -> Result<(String, Vec<(String, String)>), String> {
    match ticket {
        serde_json::Value::Object(map) => {
            let url = map
                .get("signedUrl")
                .or_else(|| map.get("url"))
                .and_then(serde_json::Value::as_str)
                .filter(|text| !text.is_empty())
                .ok_or("obs ticket has no signedUrl")?;
            let headers = match map.get("actualSignedRequestHeaders") {
                Some(serde_json::Value::Object(headers)) => headers
                    .iter()
                    .map(|(name, value)| {
                        let value = match value {
                            serde_json::Value::String(text) => text.clone(),
                            other => other.to_string(),
                        };
                        (name.clone(), value)
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Ok((url.to_string(), headers))
        }
        serde_json::Value::String(text) if text.starts_with("http") => Ok((text.clone(), Vec::new())),
        _ => Err("obs ticket is not a usable URL".to_string()),
    }
}

/// The object body as its columns, in the order the server wrote them, with every value decoded.
fn decode_object(body: &str) -> Result<RunRead, String> {
    let raw: serde_json::Value = serde_json::from_str(body.trim())
        .map_err(|cause| format!("obs object is not a JSON object: {cause}"))?;
    let map = raw
        .as_object()
        .ok_or_else(|| "obs object is not a JSON object".to_string())?;
    let mut decoded: Vec<(String, String)> = Vec::with_capacity(map.len());
    for (key, value) in map {
        let text = value
            .as_str()
            .ok_or_else(|| format!("column {key} is not a string"))?;
        decoded.push((key.clone(), decode_column(text)?));
    }

    let column_bytes = decoded.iter().map(|(key, text)| (key.clone(), text.len())).collect();
    let column = |name: &str| -> Option<&String> {
        decoded.iter().find(|(key, _)| key == name).map(|(_, text)| text)
    };

    let rows = match column("run_data") {
        Some(text) if !text.trim().is_empty() => parse_rows(text, "run_data")?,
        _ => Vec::new(),
    };
    let steps = parse_optional_column(column("step_freq_json"), "step_freq_json")?;
    let speeds = parse_optional_column(column("speed_json"), "speed_json")?;
    let laps = parse_optional_column(column("laps_json"), "laps_json")?;
    let segments = parse_optional_column(column("segment_json"), "segment_json")?;
    let fixed_points = parse_optional_column(column("fixed_point_json"), "fixed_point_json")?;

    Ok(RunRead {
        source: "obs object",
        rows,
        steps,
        speeds,
        laps,
        segments,
        fixed_points,
        column_bytes,
    })
}

/// The `run_data` plaintext is the `LocJsonEntity` object `{"allLocJson":"<rows>","useZip":…}`
/// (what `build_report` writes and the official client writes with it); a bare row array or a
/// string wrapping one is also accepted. Rows only; an object column is kept out of the row lists.
fn parse_rows(text: &str, origin: &str) -> Result<Vec<serde_json::Value>, String> {
    let value: serde_json::Value = serde_json::from_str(text.trim())
        .map_err(|cause| format!("{origin} is not JSON: {cause}"))?;
    let rows = match value {
        serde_json::Value::Array(rows) => rows,
        serde_json::Value::String(inner) => {
            let inner: serde_json::Value = serde_json::from_str(inner.trim())
                .map_err(|cause| format!("{origin} wraps a string that is not JSON: {cause}"))?;
            match inner {
                serde_json::Value::Array(rows) => rows,
                _ => return Err(format!("{origin} wrapped value is not an array")),
            }
        }
        serde_json::Value::Object(obj) => match obj.get("allLocJson") {
            Some(serde_json::Value::String(inner)) => {
                let inner: serde_json::Value = serde_json::from_str(inner.trim())
                    .map_err(|cause| format!("{origin} allLocJson is not JSON: {cause}"))?;
                match inner {
                    serde_json::Value::Array(rows) => rows,
                    _ => return Err(format!("{origin} allLocJson is not an array")),
                }
            }
            _ => return Err(format!("{origin} object carries no allLocJson rows")),
        },
        _ => return Err(format!("{origin} is neither an array nor a wrapped array")),
    };
    Ok(rows)
}

/// A column that may be absent or empty (an unfilled column is absent from the object, and the
/// client writes an empty string for one it owns but never filled).
fn parse_optional_column(
    text: Option<&String>,
    origin: &str,
) -> Result<Vec<serde_json::Value>, String> {
    let Some(text) = text else { return Ok(Vec::new()) };
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let value: serde_json::Value = serde_json::from_str(text.trim())
        .map_err(|cause| format!("{origin} is not JSON: {cause}"))?;
    match value {
        serde_json::Value::Array(rows) => Ok(rows),
        serde_json::Value::Object(obj) => Ok(vec![serde_json::Value::Object(obj)]),
        _ => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
    use std::cell::RefCell;

    /// One GET per URL, canned answers keyed by url suffix.
    struct StubClient {
        answers: RefCell<Vec<(String, Result<HttpResponse, HttpError>)>>,
    }

    impl StubClient {
        fn serving(url_part: &str, status: u16, body: &str) -> Self {
            StubClient {
                answers: RefCell::new(vec![(
                    url_part.to_string(),
                    Ok(HttpResponse {
                        status,
                        headers: Vec::new(),
                        body: body.as_bytes().to_vec(),
                    }),
                )]),
            }
        }
    }

    impl HttpClient for StubClient {
        fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
            let mut answers = self.answers.borrow_mut();
            let index = answers
                .iter()
                .position(|(part, _)| request.url.contains(part))
                .expect("unexpected URL");
            let (_, answer) = answers.remove(index);
            answer
        }
    }

    fn gzip_b64(text: &str) -> String {
        use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write as _;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(text.as_bytes()).expect("vec write");
        B64.encode(encoder.finish().expect("gzip"))
    }

    const TICKET: &str = r#"{"signedUrl":"https://obs.test/run_data/2024110800/uuid-1.json?Signature=x",
        "actualSignedRequestHeaders":{"x-obs-foo":"bar"}}"#;

    #[test]
    fn read_ticket_body_names_get_and_the_read_content_type() {
        let body: serde_json::Value =
            serde_json::from_str(&read_ticket_body("run_data/2024110800/u.json")).expect("json");
        assert_eq!(body["method"], "Get");
        assert_eq!(body["contentType"], "application/json");
        assert_eq!(body["bucketName"], BUCKET);
        assert_eq!(body["objectKey"], "run_data/2024110800/u.json");
    }

    #[test]
    fn object_key_matches_the_write_path() {
        // 2026-11-23 19:44 Beijing == the hour bucket the write side stamped.
        assert_eq!(
            object_key_of(1_795_434_240_000, "uuid-1", 1),
            "run_data/2026112319/uuid-1.json"
        );
        // Indoor runs live under indoor_json.
        assert_eq!(
            object_key_of(1_795_434_240_000, "uuid-1", 5),
            "indoor_json/2026112319/uuid-1.json"
        );
    }

    #[test]
    fn decode_column_round_trips_and_keeps_empty() {
        assert_eq!(decode_column("").expect("empty"), "");
        let packed = gzip_b64("hello é中");
        assert_eq!(decode_column(&packed).expect("round trip"), "hello é中");
        assert!(decode_column("not base64!!").is_err());
    }

    #[test]
    fn a_full_object_decodes_into_its_series() {
        let rows = r#"[{"gLat":22.5,"gLng":113.4,"bdA":10.5,"timestamp":1700000000000}]"#;
        let object = serde_json::json!({
            "uid": gzip_b64("9617"),
            "run_data": gzip_b64(rows),
            "step_freq_json": gzip_b64(r#"[{"stepsNum":15,"beginTime":1}]"#),
            "speed_json": gzip_b64(r#"[{"distance":38.5,"beginTime":1}]"#),
            "laps_json": gzip_b64(r#"[{"lapIndex":1,"distance":1000.0}]"#),
            "runFaceCheck": gzip_b64(""),
        })
        .to_string();

        let out: serde_json::Value = serde_json::from_str(&run_read_with(
            &StubClient::serving("obs.test", 200, &object),
            &format!(r#"{{"objectKey":"run_data/2024110800/uuid-1.json","ticket":{TICKET}}}"#),
        ))
        .expect("read");
        assert_eq!(out["source"], "obs object");
        assert_eq!(out["runData"].as_array().expect("rows").len(), 1);
        assert_eq!(out["runData"][0]["gLat"], 22.5);
        assert_eq!(out["steps"].as_array().expect("steps").len(), 1);
        assert_eq!(out["speeds"].as_array().expect("speeds").len(), 1);
        assert_eq!(out["laps"].as_array().expect("laps").len(), 1);
        assert_eq!(out["segments"].as_array().expect("segments").len(), 0);
        // The empty column decodes to empty, not to an error.
        assert_eq!(out["columnBytes"]["runFaceCheck"], 0);
    }

    #[test]
    fn run_data_wrapping_string_is_unwrapped() {
        // `run_data` is the allLocJson *string*, so a column holding it arrives double-wrapped.
        let inner = r#"[{"gLat":1.0}]"#;
        let object = serde_json::json!({ "run_data": gzip_b64(&serde_json::json!(inner).to_string()) })
            .to_string();
        let out: serde_json::Value = serde_json::from_str(&run_read_with(
            &StubClient::serving("obs.test", 200, &object),
            &format!(r#"{{"objectKey":"run_data/x.json","ticket":{TICKET}}}"#),
        ))
        .expect("read");
        assert_eq!(out["runData"].as_array().expect("rows").len(), 1);
    }

    #[test]
    fn run_data_loc_json_entity_object_is_unwrapped() {
        // What `build_report` (and the official client) actually writes: the column plaintext is
        // the LocJsonEntity object, with the row array riding in its `allLocJson` string. Found
        // live on 2026-11-30: every detail read failed until this shape was unwrapped.
        let inner = r#"{"allLocJson":"[{\"gLat\":1.0}]","useZip":false}"#;
        let object = serde_json::json!({ "run_data": gzip_b64(inner) })
            .to_string();
        let out: serde_json::Value = serde_json::from_str(&run_read_with(
            &StubClient::serving("obs.test", 200, &object),
            &format!(r#"{{"objectKey":"run_data/x.json","ticket":{TICKET}}}"#),
        ))
        .expect("read");
        assert_eq!(out["runData"].as_array().expect("rows").len(), 1);
        assert_eq!(out["runData"][0]["gLat"], 1.0);
    }

    #[test]
    fn the_legacy_detail_branch_needs_no_network() {
        let detail = serde_json::json!({
            "jsonFromObs": 0,
            "allLocJson": r#"[{"gLat":22.5,"gLng":113.4}]"#,
        })
        .to_string();
        struct NoNetwork;
        impl HttpClient for NoNetwork {
            fn execute(&self, _: &HttpRequest) -> Result<HttpResponse, HttpError> {
                panic!("the legacy branch must not touch the network");
            }
        }
        let out: serde_json::Value =
            serde_json::from_str(&run_read_with(&NoNetwork, &format!(r#"{{"detail":{detail}}}"#)))
                .expect("read");
        assert_eq!(out["source"], "detail.allLocJson");
        assert_eq!(out["runData"].as_array().expect("rows").len(), 1);
    }

    #[test]
    fn a_non_2xx_is_the_tickets_sentence() {
        let object = serde_json::json!({ "uid": gzip_b64("x") }).to_string();
        let out: serde_json::Value = serde_json::from_str(&run_read_with(
            &StubClient::serving("obs.test", 403, &object),
            &format!(r#"{{"objectKey":"run_data/x.json","ticket":{TICKET}}}"#),
        ))
        .expect("json");
        assert!(out["error"].as_str().expect("error").contains("403"));
    }

    #[test]
    fn missing_columns_read_as_empty_series() {
        let object = serde_json::json!({ "uid": gzip_b64("9617") }).to_string();
        let out: serde_json::Value = serde_json::from_str(&run_read_with(
            &StubClient::serving("obs.test", 200, &object),
            &format!(r#"{{"objectKey":"run_data/x.json","ticket":{TICKET}}}"#),
        ))
        .expect("read");
        assert_eq!(out["runData"].as_array().expect("rows").len(), 0);
        assert_eq!(out["laps"].as_array().expect("laps").len(), 0);
    }
}
