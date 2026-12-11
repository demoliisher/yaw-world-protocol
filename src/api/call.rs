//! The one request pipeline: endpoint row + session + body -> signed request -> `ApiResult`.
//!
//! Order of operations, which is the order the server checks and the order a dump records
//! (`net/CommonEncryptionInterceptor.java:432-447`):
//!
//! 1. fill the `{name}` slots of the path and query;
//! 2. build the 23 common headers (`NativeNetworkCommonHeaders.build()` order), append
//!    `Authorization` for the rows that carry one, so it is the 24th header and part of the
//!    signed map;
//! 3. `tokenSign` is already inside that block (`crate::api::headers::common_headers`);
//! 4. `headerSign` = whitebox channel 0 envelope of the Gson-serialised header map, appended
//!    as the 25th header and therefore not part of its own pre-image;
//! 5. encrypt the body with the same channel, unless the URL is on [`endpoints::NORMAL_URL`];
//! 6. send through [`HttpClient`], then open the answer:
//!    `{r,s,v}` through the whitebox, Base64-of-JSON as-is, plain JSON as-is.
//!
//! A GET carries no body and no redirect following: the app's API client is
//! `HttpClient.Redirect.NEVER`, unlike the OBS download in [`crate::http`].
//!
//! The login path of this phase stops at the body builders ([`login_body`],
//! [`basic_authorization`]) plus their tests. Sending them is the same [`api_call`] as every
//! other row once a session exists to sign with. The `checkGeeUse`/`geevalidate` bodies are
//! built by the client's auth layer (see `.agents/knowledge/login-flow-contract.md`).

use crate::api::endpoints::{self, Endpoint, Method};
use crate::api::envelope;
use crate::api::headers::{common_headers, nonce_v4, HeaderBlock};
use crate::http::{HttpClient, HttpRequest, HttpResponse};
use crate::session::Session;
use serde_json::{json, Value};

/// The whitebox channel both the header envelope and the body envelope use.
const CHANNEL: &str = envelope::CHANNEL_0;

/// `pageSize` of `api/v70230/runnings/records`: hardcoded in the client
/// (`RunHistoryPImpl.java:2046`).
pub const RECORDS_PAGE_SIZE: u32 = 20;

/// `type` of the records body: 1 = all, 2 = by month, 3 = by week
/// (`RunHistoryFragment.java:226-228`).
pub const RECORD_TYPE_ALL: i32 = 1;
pub const RECORD_TYPE_MONTH: i32 = 2;
pub const RECORD_TYPE_WEEK: i32 = 3;

/// One call's inputs, before any header exists.
///
/// `params_json` is the plaintext body exactly as it should be parsed by the server, not a
/// [`Value`] that gets re-serialised: `serde_json::Value` orders object members alphabetically,
/// and the bodies here are pinned member by member against the official client. A GET ignores
/// it. `vars` fills the `{name}` slots of [`Endpoint::path`] and [`Endpoint::query`]; `uid`,
/// `unid` and `sid` fall back to the session when a caller does not override them.
pub struct CallRequest<'a> {
    pub endpoint: &'static Endpoint,
    pub params_json: &'a str,
    pub vars: Vec<(&'a str, &'a str)>,
    pub authorization: Option<&'a str>,
    /// Fixed nonce and clock. `None` takes a fresh UUIDv4 and the wall clock, which is what
    /// every production call wants; tests pin both so a header dump is reproducible.
    pub nonce: Option<&'a str>,
    pub time_stamp_ms: Option<u64>,
    /// Keep the wrapper plaintext of both envelopes, for a caller that has to check the
    /// `keyData` fields of what it just sealed. Off by default: a wrapper is only useful to a
    /// dump, and on a production call it would sit in memory for no reason.
    pub debug: bool,
}

impl<'a> CallRequest<'a> {
    pub fn new(endpoint: &'static Endpoint, params_json: &'a str) -> Self {
        Self {
            endpoint,
            params_json,
            vars: Vec::new(),
            authorization: None,
            nonce: None,
            time_stamp_ms: None,
            debug: false,
        }
    }

    pub fn var(mut self, name: &'a str, value: &'a str) -> Self {
        self.vars.push((name, value));
        self
    }

    pub fn authorization(mut self, value: &'a str) -> Self {
        self.authorization = Some(value);
        self
    }

    /// Pin the nonce and the clock, for tests and for replaying a recorded header block.
    pub fn at(mut self, nonce: &'a str, time_stamp_ms: u64) -> Self {
        self.nonce = Some(nonce);
        self.time_stamp_ms = Some(time_stamp_ms);
        self
    }

    /// Keep the wrapper plaintext of both envelopes in the [`PreparedCall`].
    pub fn debug(mut self) -> Self {
        self.debug = true;
        self
    }
}

/// A request that is ready to go out, with the pieces a dump or a test needs.
#[derive(Debug, Clone)]
pub struct PreparedCall {
    pub endpoint: &'static Endpoint,
    /// What [`HttpClient::execute`] gets: method, URL, headers in wire order, wire body.
    pub request: HttpRequest,
    /// The header block including `Authorization` and `headerSign`, in wire order.
    pub headers: HeaderBlock,
    pub url: String,
    /// The body before encryption, as the caller wrote it.
    pub plaintext_body: String,
    /// The body as it goes on the wire: an `{p,d,t,h,k}` envelope, the plaintext itself when
    /// the URL is exempt, or `None` when there is no body at all.
    pub wire_body: Option<String>,
    /// The exact string `headerSign` covers.
    pub header_sign_plaintext: String,
    pub encrypted: bool,
    /// The wrapper plaintext of each envelope the request carries.
    ///
    /// The response key is not in the answer: the server derives it from the four `keyData`
    /// members of a request wrapper, so opening `{r,s,v}` needs these. See
    /// [`interpret_prepared`].
    pub envelopes: RequestEnvelopes,
    /// Whether each wrapper reads back to the body it carries; present only when
    /// [`CallRequest::debug`] asked.
    pub debug: Option<EnvelopesOpen>,
}

/// The wrapper plaintext of the two envelopes a gateway call sends, in seal order.
///
/// A wrapper is the AES plaintext: `{"data":"<base64 body>","keyDataOne":..,
/// "keyDataTwo":..,"keyDataThree":..,"keyDataFour":..,"platform":2,"timeStamp":..}`
/// plus a trailing newline. `k` only the server can open, so the wrapper is the one place the
/// `keyData` fields exist in the clear; `keyDataFour` has to be 8..=12 characters or the server
/// never derives a response key and answers an empty 200.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RequestEnvelopes {
    /// Absent when the call has no body, or when the URL is exempt from encryption.
    pub body: Option<String>,
    pub header: String,
}

/// The two self-checks of [`CallRequest::debug`]: `d` decrypts with the key the envelope was
/// sealed with, `h` is the wrapper's MD5, and the wrapper's `data` decodes to the body that
/// went in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnvelopesOpen {
    pub body: bool,
    pub header: bool,
}

/// One envelope's wrapper and, when a self-check was asked for, whether it reads back.
struct EnvelopeSeal {
    wrapper: String,
    opens: Option<bool>,
}

/// Assemble the request. `Err` only for caller mistakes: a `{name}` with no value, or a body
/// that is not JSON.
pub fn prepare(session: &Session, call: &CallRequest<'_>) -> Result<PreparedCall, String> {
    let endpoint = call.endpoint;
    let path = fill_placeholders(endpoint.path, &call.vars, session)?;
    let mut url = format!("{}{}", session.base_url(), path);
    if let Some(query) = endpoint.query {
        url.push('?');
        url.push_str(&fill_placeholders(query, &call.vars, session)?);
    }

    let plaintext_body = call.params_json.to_string();
    let has_body = endpoint.method != Method::Get && !plaintext_body.is_empty();
    if has_body {
        serde_json::from_str::<Value>(&plaintext_body)
            .map_err(|error| format!("body is not JSON: {error}"))?;
    }
    // `@ApiCrypto(encryptBody)` decides the default; `CommonServerManager` exempts the URLs that
    // are sent in the clear in both directions. No row of the table matches the list today, so
    // the second test only fires for a caller-supplied row.
    let encrypted = has_body && endpoint.encrypt_body && !endpoints::is_normal_url(&url);
    let body_seal = encrypted.then(|| seal(&plaintext_body, call.debug));
    let wire_body = if !has_body {
        None
    } else {
        match &body_seal {
            Some((sealed, _)) => Some(envelope::to_json(sealed)),
            None => Some(plaintext_body.clone()),
        }
    };

    let time_stamp_ms = call.time_stamp_ms.unwrap_or_else(now_ms);
    let nonce = match call.nonce {
        Some(nonce) => nonce.to_string(),
        None => nonce_v4(),
    };
    let mut headers = common_headers(Some(session), &session.device, time_stamp_ms, &nonce);
    if let Some(authorization) = call.authorization {
        headers.set("Authorization", authorization);
    }
    let header_sign_plaintext = headers.sign_plaintext();
    let (header_envelope, header_seal) = seal(&header_sign_plaintext, call.debug);
    headers.push("headerSign", envelope::to_json(&header_envelope));

    let body_bytes = wire_body.clone().unwrap_or_default().into_bytes();
    let mut request = match endpoint.method {
        // The API client never follows a redirect; a 3xx is an answer the caller must see.
        Method::Get => HttpRequest::get(url.clone()).follow_redirects(false),
        Method::Post => HttpRequest::post(url.clone(), body_bytes),
        Method::Put => HttpRequest::put(url.clone(), body_bytes),
    };
    request.headers = headers.pairs().to_vec();
    Ok(PreparedCall {
        endpoint,
        request,
        headers,
        url,
        plaintext_body,
        wire_body,
        header_sign_plaintext,
        encrypted,
        envelopes: RequestEnvelopes {
            body: body_seal.as_ref().map(|(_, seal)| seal.wrapper.clone()),
            header: header_seal.wrapper,
        },
        debug: match (&body_seal, &header_seal.opens) {
            (Some((_, seal)), Some(header)) => seal.opens.map(|body| EnvelopesOpen {
                body,
                header: *header,
            }),
            (None, Some(header)) => Some(EnvelopesOpen {
                body: true,
                header: *header,
            }),
            _ => None,
        },
    })
}

/// Encrypt one envelope, and when a dump was asked for, keep the wrapper it was built from
/// together with whether that wrapper reads back to `body`.
///
/// `encrypt_envelope_debug` is the same build as [`crate::api::crypto::encrypt_envelope`] with the
/// session key handed back, so sealing here and sealing in the production path cannot drift.
fn seal(body: &str, debug: bool) -> (envelope::Envelope, EnvelopeSeal) {
    let (key, wrapper, sealed) = crate::api::crypto::encrypt_envelope_debug(body, CHANNEL);
    let opens = debug.then(|| opens_to(&key, &sealed, body, &wrapper));
    (sealed, EnvelopeSeal { wrapper, opens })
}

/// Self-solve one envelope from the key it was sealed with: `h` is the wrapper's MD5, `d` is
/// AES-128-CBC of the wrapper under that key with a zero IV, and the wrapper's `data` member is
/// the base64 of the body. Only public core pieces are used; `k` stays sealed for the server.
fn opens_to(key: &str, sealed: &envelope::Envelope, body: &str, wrapper: &str) -> bool {
    use base64::{engine::general_purpose::STANDARD, Engine};
    if crate::crypto::md5_hex(wrapper.as_bytes()) != sealed.h {
        return false;
    }
    let Some(key_bytes) = key.as_bytes().get(..16) else {
        return false;
    };
    let Ok(key_16) = <[u8; 16]>::try_from(key_bytes) else {
        return false;
    };
    let Ok(d) = STANDARD.decode(&sealed.d) else {
        return false;
    };
    let Some(plain) = crate::api::crypto::aes128_cbc_decrypt(&key_16, &[0u8; 16], &d) else {
        return false;
    };
    if plain != wrapper.as_bytes() {
        return false;
    }
    let Ok(value) = serde_json::from_str::<Value>(wrapper) else {
        return false;
    };
    value
        .get("data")
        .and_then(Value::as_str)
        .and_then(|data| STANDARD.decode(data).ok())
        .map(|bytes| bytes == body.as_bytes())
        .unwrap_or(false)
}

/// Prepare, send, and open the answer. Never returns `Err`: a caller mistake or a transport
/// failure is an [`ApiResult`] with `status` 0, so one code path reads every outcome.
pub fn api_call(client: &dyn HttpClient, session: &Session, call: &CallRequest<'_>) -> ApiResult {
    let prepared = match prepare(session, call) {
        Ok(prepared) => prepared,
        Err(error) => return ApiResult::failed(call.endpoint.name, &error),
    };
    api_call_prepared(client, &prepared)
}

/// Send a request [`prepare`] already assembled, and open the answer. The seam the C ABI uses
/// when it has to hand the assembled request back before it sends anything.
pub fn api_call_prepared(client: &dyn HttpClient, prepared: &PreparedCall) -> ApiResult {
    match client.execute(&prepared.request) {
        Ok(response) => interpret_prepared(prepared, &response),
        Err(error) => ApiResult::failed(prepared.endpoint.name, &error.to_string()),
    }
}

/// Open an answer with the key the request's own wrappers derive, then fall back to
/// [`interpret`].
///
/// The server keys an `{r,s,v}` answer off the four `keyData` members of one request wrapper: it
/// recomputes the response key from the wrapper it received and encrypts with it, so only the
/// request can open the reply. `s` carries a key candidate of its own, which is all [`interpret`]
/// has when there is no request context; on live answers it does not open.
pub fn interpret_prepared(prepared: &PreparedCall, response: &HttpResponse) -> ApiResult {
    let raw = response.text_lossy();
    if let Some(sealed) = envelope::parse_response(raw.trim()) {
        // Outer loop: the 24 candidate orders of a wrapper's `keyData`; inner loop: the wrappers
        // the request sent, the header one first. Nesting it this way means no candidate of one
        // wrapper is exhausted before the other wrapper has had the same order tried, so neither
        // wrapper can be starved by the other's order count.
        let wrappers: Vec<[String; 4]> = [
            Some(&prepared.envelopes.header),
            prepared.envelopes.body.as_ref(),
        ]
        .into_iter()
        .flatten()
        .filter_map(|wrapper| wrapper_key_data(wrapper))
        .collect();
        for order in key_orders() {
            for fields in &wrappers {
                if let Some(plain) = open_with_fields(&sealed, fields, order) {
                    let mut result = result_head(prepared.endpoint, response, &raw);
                    result.decrypted = Some(plain.clone());
                    return finish(result, &plain);
                }
            }
        }
    }
    interpret(prepared.endpoint, response)
}

/// The four `keyData` members of one wrapper, in declared order. `None` when the wrapper is not
/// the JSON object it has to be, which is a request this process built and so a bug, not an
/// answer to guess at: the other wrapper still gets its turn.
fn wrapper_key_data(wrapper: &str) -> Option<[String; 4]> {
    let parsed: Value = serde_json::from_str(wrapper).ok()?;
    let mut fields = [String::new(), String::new(), String::new(), String::new()];
    for (slot, name) in
        fields
            .iter_mut()
            .zip(["keyDataOne", "keyDataTwo", "keyDataThree", "keyDataFour"])
    {
        *slot = parsed.get(name)?.as_str()?.to_string();
    }
    Some(fields)
}

/// Try one declared field order of one wrapper against the answer. The declared order is the
/// first candidate; the other 23 follow because which wrapper member maps onto which derivation
/// argument is not documented (`HybridSigner.java:76-118` searches the same space).
fn open_with_fields(
    sealed: &envelope::ResponseEnvelope,
    fields: &[String; 4],
    order: [usize; 4],
) -> Option<String> {
    let key = crate::api::crypto::derive_response_key(
        &fields[order[0]],
        &fields[order[1]],
        &fields[order[2]],
        &fields[order[3]],
    );
    let hex = crate::crypto::hex_encode(&key);
    crate::api::crypto::decrypt_response_with_key(&sealed.r, &hex)
}

/// The 24 orderings of four indices, the wrapper's declared order first.
fn key_orders() -> Vec<[usize; 4]> {
    let mut orders = vec![[0, 1, 2, 3]];
    for a in 0..4 {
        for b in 0..4 {
            for c in 0..4 {
                for d in 0..4 {
                    let order = [a, b, c, d];
                    let distinct = a != b && a != c && a != d && b != c && b != d && c != d;
                    if distinct && order != [0, 1, 2, 3] {
                        orders.push(order);
                    }
                }
            }
        }
    }
    orders
}

/// One gateway answer, in the shape every layer above reads.
///
/// `error` keeps the member as the server sent it, rendered as text: `"10000"` on success,
/// `"Unauthorized"` on a 401. That is the `requireOk` semantics: a numeric 10000 is success,
/// anything else is a refusal, and a non-numeric `error` is a refusal too, not a parse failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiResult {
    /// Row name of [`Endpoint::name`], so a log line says which call failed.
    pub endpoint: &'static str,
    /// HTTP status. `0` when the request never left the process.
    pub status: u16,
    /// The `error` member as text, empty when the body carries none.
    pub error: String,
    /// The `message` member, empty when the body carries none.
    pub message: String,
    /// The `data` member, compact JSON text. `None` when absent or `null`.
    pub data_json: Option<String>,
    /// The body as received, before any unwrapping. Always populated for a real answer.
    pub raw: String,
    /// The whitebox plaintext when the answer was an `{r,s,v}` envelope that opened.
    pub decrypted: Option<String>,
}

impl ApiResult {
    /// A request that was never sent, or one the gateway refused.
    pub fn failed(endpoint: &'static str, message: &str) -> Self {
        Self {
            endpoint,
            status: 0,
            error: String::new(),
            message: message.to_string(),
            data_json: None,
            raw: String::new(),
            decrypted: None,
        }
    }

    /// 2xx status and `error == 10000`.
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status) && self.error == "10000"
    }

    /// The `error` member as a number, when it is one.
    pub fn error_code(&self) -> Option<i64> {
        self.error.parse().ok()
    }

    /// The `data` member parsed, when it is present and valid JSON.
    pub fn data(&self) -> Option<Value> {
        self.data_json
            .as_ref()
            .and_then(|text| serde_json::from_str(text).ok())
    }

    /// The FFI/JSON shape. `ok` rides along because a Kotlin caller would otherwise compare
    /// strings to answer the same question.
    pub fn to_value(&self) -> Value {
        json!({
            "endpoint": self.endpoint,
            "ok": self.ok(),
            "status": self.status,
            "error": self.error,
            "message": self.message,
            "dataJson": self.data_json,
            "raw": self.raw,
            "decrypted": self.decrypted,
        })
    }

    pub fn to_json(&self) -> String {
        self.to_value().to_string()
    }
}

/// Open a response: the three shapes the gateway answers with, in the order they are tried.
///
/// `{r,s,v}` is tried on the text rather than on a prefix, because a body that merely starts
/// with `{"r"` and is not an envelope must still be readable as plain JSON.
pub fn interpret(endpoint: &'static Endpoint, response: &HttpResponse) -> ApiResult {
    let raw = response.text_lossy();
    let trimmed = raw.trim();
    let mut result = result_head(endpoint, response, &raw);
    if trimmed.is_empty() {
        result.message = "empty response body".to_string();
        return result;
    }

    // `{r,s,v}`: whitebox channel 0, the only branch that can fail closed.
    if let Some(envelope) = envelope::parse_response(trimmed) {
        match crate::api::crypto::decrypt_envelope(&envelope.r, &envelope.s, &envelope.v.to_string()) {
            Some(plain) => {
                result.decrypted = Some(plain.clone());
                return finish(result, &plain);
            }
            None => {
                result.message =
                    "response is whitebox-encrypted ({r,s,v}) and the envelope did not open"
                        .to_string();
                return result;
            }
        }
    }

    // Base64 of plain JSON: short answers such as `checkGeeUse`.
    if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
        if let Some(decoded) = base64_json(trimmed) {
            return finish(result, &decoded);
        }
        result.message = format!("response is not JSON: {}", preview(trimmed));
        return result;
    }

    finish(result, trimmed)
}

/// Fill `error` / `message` / `data` out of one JSON body.
fn result_head(endpoint: &'static Endpoint, response: &HttpResponse, raw: &str) -> ApiResult {
    ApiResult {
        endpoint: endpoint.name,
        status: response.status,
        error: String::new(),
        message: String::new(),
        data_json: None,
        raw: raw.to_string(),
        decrypted: None,
    }
}

fn finish(mut result: ApiResult, body: &str) -> ApiResult {
    let value: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(error) => {
            result.message = format!("response is not JSON: {error}");
            return result;
        }
    };
    if let Some(error) = value.get("error") {
        result.error = match error {
            Value::String(text) => text.clone(),
            Value::Null => String::new(),
            other => other.to_string(),
        };
    }
    if let Some(message) = value.get("message").and_then(Value::as_str) {
        result.message = message.to_string();
    }
    if let Some(data) = value.get("data") {
        if !data.is_null() {
            result.data_json = Some(data.to_string());
        }
    }
    result
}

/// Base64 text that decodes to a JSON object or array. `checkGeeUse` answers
/// `eyJlcnJvciI6MTAwMDAsIm1lc3NhZ2UiOiLmiJDlip8iLCJkYXRhIjpmYWxzZX0=`.
fn base64_json(text: &str) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let bytes = STANDARD.decode(text).ok()?;
    let decoded = String::from_utf8(bytes).ok()?;
    let trimmed = decoded.trim();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn preview(body: &str) -> String {
    const LIMIT: usize = 200;
    match body.char_indices().nth(LIMIT) {
        Some((cut, _)) => format!("{}...", &body[..cut]),
        None => body.to_string(),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Substitute `{name}` in a path or query template.
///
/// Every slot in the table is numeric (`uid`, `unid`, `key`, `distance`), so values go in
/// verbatim; a non-numeric value would need percent-encoding, which no row asks for.
fn fill_placeholders(
    template: &str,
    vars: &[(&str, &str)],
    session: &Session,
) -> Result<String, String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let close = after
            .find('}')
            .ok_or_else(|| format!("unclosed placeholder in {template}"))?;
        let name = &after[..close];
        let value = match vars.iter().find(|(key, _)| *key == name) {
            Some((_, value)) => value.to_string(),
            None => session_value(name, session)
                .ok_or_else(|| format!("no value for placeholder {{{name}}} in {template}"))?,
        };
        out.push_str(&value);
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn session_value(name: &str, session: &Session) -> Option<String> {
    match name {
        "uid" => Some(session.uid.to_string()),
        "unid" => Some(session.unid.to_string()),
        "sid" => Some(session.sid.to_string()),
        _ => None,
    }
}

// ── bodies ─────────────────────────────────────────────────────────────
//
// Every body here is written member by member in the order the official client inserts it.
// `serde_json::Value` sorts keys, and while the server parses JSON rather than comparing text,
// a dump of these bodies is only useful if it lines up with a capture byte for byte.

/// Compact JSON object with the members in the order given.
pub fn ordered_object(fields: &[(&str, Value)]) -> String {
    let mut out = String::from("{");
    for (position, (key, value)) in fields.iter().enumerate() {
        if position > 0 {
            out.push(',');
        }
        out.push_str(&serde_json::to_string(key).unwrap_or_default());
        out.push(':');
        out.push_str(&serde_json::to_string(value).unwrap_or_default());
    }
    out.push('}');
    out
}

/// `{"pageNum":n,"pageSize":20,"sid":s,"type":t}` — `RunHistoryPImpl.java:2044-2049`.
pub fn records_body(page: u32, sid: i32, record_type: i32) -> String {
    ordered_object(&[
        ("pageNum", Value::from(page)),
        ("pageSize", Value::from(RECORDS_PAGE_SIZE)),
        ("sid", Value::from(sid)),
        ("type", Value::from(record_type)),
    ])
}

/// `{"uuid":..,"rrid":..,"calculateBadge":..}` — `RunHistoryDetailPImpl.java:3141-3143`.
///
/// `calculateBadge` is the client's `mNeedShowRunCompleteDialog`: the boolean is only there to
/// ask for the badge dialog, and callers send `false` (``.agents/knowledge/api-endpoint-contracts.md`` §5.2).
pub fn record_detail_body(uuid: &str, rrid: i64) -> String {
    ordered_object(&[
        ("uuid", Value::from(uuid)),
        ("rrid", Value::from(rrid)),
        ("calculateBadge", Value::from(false)),
    ])
}

/// `Utils.OooOo(loginType, uuid, smscode)`: `{"loginType":n,"device_model":..,"os_version":..}`
/// plus `uuid` and, for the SMS flow, `smscode`. Empty members are omitted, exactly as the
/// `TextUtils.isEmpty` guards do (`core/Utils.java:409-415`).
pub fn login_body(
    login_type: i32,
    device: &crate::session::DeviceProfile,
    uuid: &str,
    smscode: Option<&str>,
) -> String {
    let mut fields = vec![
        ("loginType", Value::from(login_type)),
        ("device_model", Value::from(device.device_name.as_str())),
        ("os_version", Value::from(device.os_version.as_str())),
    ];
    if !uuid.is_empty() {
        fields.push(("uuid", Value::from(uuid)));
    }
    if let Some(smscode) = smscode.filter(|code| !code.is_empty()) {
        fields.push(("smscode", Value::from(smscode)));
    }
    ordered_object(&fields)
}

/// `Authorization: Basic base64(account:password)` for the `@Header("Authorization")` overload of
/// `login`.
pub fn basic_authorization(account: &str, password: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine};
    format!(
        "Basic {}",
        STANDARD.encode(format!("{account}:{password}").as_bytes())
    )
}

// ── orchestration ──────────────────────────────────────────────────────

/// `POST api/v70230/runnings/records` — one page of the run history.
pub fn list_records(
    client: &dyn HttpClient,
    session: &Session,
    page: u32,
    sid: i32,
    record_type: i32,
) -> ApiResult {
    api_call(
        client,
        session,
        &CallRequest::new(&endpoints::RECORDS, &records_body(page, sid, record_type)),
    )
}

/// `POST api/v70320/runnings/get_one_record` — one record, 53 fields on the live account.
pub fn record_detail(
    client: &dyn HttpClient,
    session: &Session,
    uuid: &str,
    rrid: i64,
) -> ApiResult {
    api_call(
        client,
        session,
        &CallRequest::new(&endpoints::RECORD_DETAIL, &record_detail_body(uuid, rrid)),
    )
}

/// The current semester id out of `POST api/v77/home/page`.
///
/// This is the only call that answers the right `semesterInfoModel.sid` (``.agents/knowledge/api-endpoint-contracts.md`` §12), and the
/// body must be an explicit `{}`: OkHttp refuses a POST without one.
pub fn fetch_home_sid(client: &dyn HttpClient, session: &Session) -> Result<i32, HomeSidError> {
    let result = api_call(
        client,
        session,
        &CallRequest::new(&endpoints::HOME_PAGE, "{}"),
    );
    if !result.ok() {
        return Err(HomeSidError::Call(Box::new(result)));
    }
    let sid = result
        .data()
        .and_then(|data| data.get("semesterInfoModel").cloned())
        .and_then(|model| model.get("sid").cloned())
        .and_then(|sid| sid.as_i64());
    match sid {
        Some(sid) => Ok(sid as i32),
        None => Err(HomeSidError::Missing(Box::new(result))),
    }
}

/// Why [`fetch_home_sid`] produced no semester id. Both arms keep the exchange.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HomeSidError {
    /// The gateway answered something other than `error == 10000`.
    ///
    /// Boxed because a whole [`ApiResult`] is a hundred-odd bytes and `Result` pays for its
    /// widest arm on every return; the exchange is read once, on failure.
    Call(Box<ApiResult>),
    /// The call succeeded and `semesterInfoModel.sid` is not in the answer.
    Missing(Box<ApiResult>),
}

impl HomeSidError {
    pub fn result(&self) -> &ApiResult {
        match self {
            HomeSidError::Call(result) | HomeSidError::Missing(result) => result,
        }
    }
}

impl std::fmt::Display for HomeSidError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let result = self.result();
        match self {
            HomeSidError::Call(_) => write!(
                f,
                "{} failed: HTTP {} error={} message={}",
                result.endpoint, result.status, result.error, result.message
            ),
            HomeSidError::Missing(_) => write!(
                f,
                "{} answered without semesterInfoModel.sid (HTTP {})",
                result.endpoint, result.status
            ),
        }
    }
}

impl std::error::Error for HomeSidError {}

/// `GET api/v70400/user/info` — the 57-field profile.
pub fn get_user_info(client: &dyn HttpClient, session: &Session) -> ApiResult {
    api_call(
        client,
        session,
        &CallRequest::new(&endpoints::USER_INFO, ""),
    )
}

/// One password login: the answer, and the session it describes.
#[derive(Debug, Clone)]
pub struct LoginOutcome {
    pub result: ApiResult,
    /// Set when the answer was `error == 10000` and its `data` carried a token and a uid.
    pub session: Option<Session>,
    /// Why there is no session although the login succeeded; empty when the call itself failed,
    /// because [`LoginOutcome::result`] then carries the reason.
    pub session_error: String,
}

impl LoginOutcome {
    pub fn ok(&self) -> bool {
        self.result.ok() && self.session.is_some()
    }

    pub fn to_value(&self) -> Value {
        let mut out = serde_json::Map::new();
        out.insert("result".to_string(), self.result.to_value());
        out.insert("session".to_string(), self.session_value());
        out.insert(
            "sessionError".to_string(),
            Value::from(self.session_error.clone()),
        );
        Value::Object(out)
    }

    /// The session as JSON, `null` when the answer produced none.
    pub fn session_value(&self) -> Value {
        self.session
            .as_ref()
            .and_then(|session| session.to_json().ok())
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null)
    }
}

/// `POST api/v70100/login` with `Basic base64(account:password)`, and the session the answer
/// carries.
///
/// `before` is the state the header block is built from, i.e. the anonymous session
/// (`Session::anonymous`) with a real device block: `uid -1` and an empty token is what the app
/// sends before it has one, and the device block is where `device_model`/`os_version` come from.
/// `sms_code` is the other `getLogin` overload; `None` is the password flow.
pub fn login(
    client: &dyn HttpClient,
    before: &Session,
    account: &str,
    password: &str,
    login_type: i32,
    uuid: &str,
    sms_code: Option<&str>,
) -> LoginOutcome {
    match prepare_login(before, account, password, login_type, uuid, sms_code) {
        Ok(prepared) => {
            let result = api_call_prepared(client, &prepared);
            login_outcome(result, account, before.device.clone())
        }
        Err(error) => LoginOutcome {
            result: ApiResult::failed(endpoints::LOGIN.name, &error),
            session: None,
            session_error: String::new(),
        },
    }
}

/// The one request of a password login. Split out so a caller that has to dump the exchange can
/// report the request that actually went out rather than a second assembly.
pub fn prepare_login(
    before: &Session,
    account: &str,
    password: &str,
    login_type: i32,
    uuid: &str,
    sms_code: Option<&str>,
) -> Result<PreparedCall, String> {
    let body = login_body(login_type, &before.device, uuid, sms_code);
    let authorization = basic_authorization(account, password);
    prepare(
        before,
        &CallRequest::new(&endpoints::LOGIN, &body).authorization(&authorization),
    )
}

/// Read the session out of a login answer. `Err` only for a `data` member that cannot become a
/// session; whether the call itself succeeded is [`ApiResult::ok`]'s answer.
pub fn login_outcome(
    result: ApiResult,
    account: &str,
    device: crate::session::DeviceProfile,
) -> LoginOutcome {
    if !result.ok() {
        return LoginOutcome {
            result,
            session: None,
            session_error: String::new(),
        };
    }
    let parsed = match result.data_json.as_deref() {
        Some(data) => Session::from_login_data(data, account, device),
        None => Err(crate::session::SessionError::Missing("data")),
    };
    match parsed {
        Ok(session) => LoginOutcome {
            result,
            session: Some(session),
            session_error: String::new(),
        },
        Err(error) => LoginOutcome {
            result,
            session: None,
            session_error: error.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::HttpError;
    use crate::session::DeviceProfile;
    use std::cell::RefCell;

    const FIXTURE_NONCE: &str = "00000000-0000-4000-8000-000000000000";
    const FIXTURE_TIME_STAMP: u64 = 1_793_000_000_000;

    fn device() -> DeviceProfile {
        DeviceProfile::reference(
            "0123456789abcdef0123456789abcdef",
            FIXTURE_TIME_STAMP as i64,
        )
    }

    fn session() -> Session {
        Session {
            uid: 12345,
            token: "abc123def456".to_string(),
            unid: 9617,
            sid: 9617,
            account: "13800000000".to_string(),
            server: None,
            device: device(),
        }
    }

    fn prepared(endpoint: &'static Endpoint, body: &str) -> PreparedCall {
        prepare(
            &session(),
            &CallRequest::new(endpoint, body).at(FIXTURE_NONCE, FIXTURE_TIME_STAMP),
        )
        .expect("prepares")
    }

    /// A client that records the request and answers with whatever the test handed it.
    struct ScriptedClient {
        answer: RefCell<Option<Result<HttpResponse, HttpError>>>,
        seen: RefCell<Vec<HttpRequest>>,
    }

    impl ScriptedClient {
        fn new(answer: Result<HttpResponse, HttpError>) -> Self {
            Self {
                answer: RefCell::new(Some(answer)),
                seen: RefCell::new(Vec::new()),
            }
        }

        fn json(body: &str) -> Self {
            Self::new(Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: body.as_bytes().to_vec(),
            }))
        }

        fn last(&self) -> HttpRequest {
            self.seen.borrow().last().cloned().expect("a request")
        }
    }

    impl HttpClient for ScriptedClient {
        fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
            self.seen.borrow_mut().push(request.clone());
            self.answer
                .borrow_mut()
                .take()
                .unwrap_or_else(|| Err(HttpError::Transport("scripted client was asked twice".into())))
        }
    }

    #[test]
    fn records_body_is_the_four_confirmed_fields() {
        assert_eq!(
            records_body(1, 0, RECORD_TYPE_ALL),
            r#"{"pageNum":1,"pageSize":20,"sid":0,"type":1}"#
        );
        assert_eq!(
            records_body(3, 9617, RECORD_TYPE_WEEK),
            r#"{"pageNum":3,"pageSize":20,"sid":9617,"type":3}"#
        );
    }

    #[test]
    fn record_detail_body_is_three_fields_in_official_order() {
        assert_eq!(
            record_detail_body("16be2063-999a-4a1f-b2df-91383aa66a87", 7),
            r#"{"uuid":"16be2063-999a-4a1f-b2df-91383aa66a87","rrid":7,"calculateBadge":false}"#
        );
    }

    #[test]
    fn login_body_follows_the_utils_insert_order() {
        assert_eq!(
            login_body(1, &device(), "uuid-1", None),
            r#"{"loginType":1,"device_model":"Xiaomi M2012K11AC","os_version":"14","uuid":"uuid-1"}"#
        );
        // The SMS overload appends `smscode` after `uuid`.
        assert_eq!(
            login_body(2, &device(), "uuid-1", Some("123456")),
            r#"{"loginType":2,"device_model":"Xiaomi M2012K11AC","os_version":"14","uuid":"uuid-1","smscode":"123456"}"#
        );
    }

    #[test]
    fn login_body_omits_empty_uuid_and_smscode() {
        assert_eq!(
            login_body(1, &device(), "", Some("")),
            r#"{"loginType":1,"device_model":"Xiaomi M2012K11AC","os_version":"14"}"#
        );
    }

    #[test]
    fn basic_authorization_is_base64_of_account_and_password() {
        // base64("13800000000:secret") = MTM4MDAwMDAwMDA6c2VjcmV0
        assert_eq!(
            basic_authorization("13800000000", "secret"),
            "Basic MTM4MDAwMDAwMDA6c2VjcmV0"
        );
    }

    #[test]
    fn prepare_sends_the_23_headers_then_header_sign() {
        let prepared = prepared(&endpoints::RECORDS, &records_body(1, 9617, 1));
        let names: Vec<&str> = prepared
            .headers
            .pairs()
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(names.len(), 24);
        assert_eq!(names[0], "Accept");
        assert_eq!(names[23], "headerSign");
        assert_eq!(
            prepared.headers.get("tokenSign"),
            Some("31a0b027411fc98ce6bc52316c5b4456")
        );
        // The wire headers are the block, in order, and nothing else.
        assert_eq!(prepared.request.headers, prepared.headers.pairs().to_vec());
        assert_eq!(
            prepared.url,
            "https://run.gxapp.iydsj.com/api/v70230/runnings/records"
        );
        assert_eq!(prepared.request.method, crate::http::HttpMethod::Post);
        assert!(!prepared.request.follow_redirects);
    }

    #[test]
    fn authorization_sits_between_token_sign_and_header_sign() {
        let prepared = prepare(
            &session(),
            &CallRequest::new(&endpoints::LOGIN, &login_body(1, &device(), "uuid-1", None))
                .authorization("Basic MTM4MDAwMDAwMDA6c2VjcmV0")
                .at(FIXTURE_NONCE, FIXTURE_TIME_STAMP),
        )
        .expect("prepares");
        let names: Vec<&str> = prepared
            .headers
            .pairs()
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(names[23], "Authorization");
        assert_eq!(names[24], "headerSign");
        // And it is inside the signed map, in the position Java's HashMap gives it.
        assert!(prepared
            .header_sign_plaintext
            .contains(r#""timeStamp":"1793000000000","Authorization":"Basic MTM4MDAwMDAwMDA6c2VjcmV0","uid":"12345""#));
    }

    #[test]
    fn query_placeholders_come_from_the_session() {
        let zone = prepared(&endpoints::ZONELIST, "");
        assert_eq!(
            zone.url,
            "https://run.gxapp.iydsj.com/api/v61101/campus/zonelist?unid=9617"
        );
        let head = prepared(&endpoints::HOME_PAGE_BASE_USER_INFO, "");
        assert!(head
            .url
            .ends_with("api/v76/user/homePageBaseUserInfo?uid=12345"));
        assert_eq!(head.request.method, crate::http::HttpMethod::Get);
        assert!(head.request.body.is_none());
        assert!(!head.request.follow_redirects);
    }

    #[test]
    fn path_placeholders_come_from_vars() {
        let prepared = prepare(
            &session(),
            &CallRequest::new(&endpoints::FIVE_POINT, "{}")
                .var("key", "1")
                .var("distance", "2000")
                .at(FIXTURE_NONCE, FIXTURE_TIME_STAMP),
        )
        .expect("prepares");
        assert_eq!(
            prepared.url,
            "https://run.gxapp.iydsj.com/api/v560/get/1/distance/2000"
        );
        assert_eq!(prepared.plaintext_body, "{}");
        assert!(prepared.encrypted);
    }

    #[test]
    fn a_missing_placeholder_is_a_caller_error() {
        let error = prepare(&session(), &CallRequest::new(&endpoints::FIVE_POINT, "{}"))
            .expect_err("no key and no distance");
        assert!(error.contains("{key}"), "{error}");
    }

    #[test]
    fn a_body_that_is_not_json_is_refused_before_it_is_encrypted() {
        let error = prepare(&session(), &CallRequest::new(&endpoints::RECORDS, "{nope"))
            .expect_err("not JSON");
        assert!(error.starts_with("body is not JSON"), "{error}");
    }

    #[test]
    fn rows_the_dex_declares_without_a_body_send_headers_only() {
        // `CommonServer.cancelChooseTeacher` and `CommonServer.getLogout` have no `@Body`, so the
        // request is the 23 common headers plus `headerSign`: no params key, no envelope, and an
        // empty request body. Callers pass `""` for these two rows; anything else would put a
        // body on the wire that the dex never sends.
        for endpoint in [&endpoints::CANCEL_STUDENT_CLASS, &endpoints::LOGOUT] {
            let prepared = prepared(endpoint, "");
            assert!(
                prepared.plaintext_body.is_empty(),
                "{} plaintext",
                endpoint.name
            );
            // A POST with no `@Body` still carries an empty body on the wire (Content-Length 0),
            // which is what OkHttp does for the dex's two header-only calls.
            assert_eq!(
                prepared.request.body,
                Some(Vec::new()),
                "{} request body",
                endpoint.name
            );
            assert!(prepared.wire_body.is_none(), "{} wire body", endpoint.name);
            assert!(!prepared.encrypted, "{} encrypted", endpoint.name);
            assert!(
                prepared.envelopes.body.is_none(),
                "{} body wrapper",
                endpoint.name
            );
            // The header block is still sealed: only the body is absent.
            assert_eq!(
                prepared.headers.pairs().len(),
                24,
                "{} headers",
                endpoint.name
            );
            assert!(
                prepared.headers.get("headerSign").is_some(),
                "{} headerSign",
                endpoint.name
            );
        }
    }

    #[test]
    fn a_normal_url_row_is_sent_in_the_clear() {
        // No row of the table is exempt, so the exemption is exercised through a local row.
        static PV: Endpoint = Endpoint {
            name: "pv",
            method: Method::Post,
            path: "api/v76/startup/pv",
            query: None,
            encrypt_body: true,
            decrypt_response: true,
            lite_headers: false,
            basic_auth: false,
        };
        let prepared = prepared(&PV, r#"{"a":1}"#);
        assert!(!prepared.encrypted);
        assert_eq!(prepared.wire_body.as_deref(), Some(r#"{"a":1}"#));
    }

    #[test]
    fn an_encrypted_body_is_a_channel_0_envelope() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let prepared = prepared(&endpoints::RECORDS, &records_body(1, 9617, 1));
        assert!(prepared.encrypted);
        let wire = prepared.wire_body.expect("a wire body");
        assert_ne!(wire, prepared.plaintext_body);
        let envelope: envelope::Envelope = serde_json::from_str(&wire).expect("envelope");
        assert_eq!(envelope.p, "101");
        assert_eq!(envelope.t, "0");
        assert_eq!(envelope.h.len(), 32);
        assert!(envelope.h.chars().all(|c| c.is_ascii_hexdigit()));
        // k is the RSA-1024 block of the session key; d is whole AES blocks.
        assert_eq!(
            STANDARD.decode(&envelope.k).expect("k is base64").len(),
            128
        );
        assert_eq!(
            STANDARD.decode(&envelope.d).expect("d is base64").len() % 16,
            0
        );
    }

    #[test]
    fn header_sign_is_an_envelope_of_the_signed_header_map() {
        let prepared = prepared(&endpoints::RECORDS, &records_body(1, 9617, 1));
        let envelope: envelope::Envelope =
            serde_json::from_str(prepared.headers.get("headerSign").expect("headerSign"))
                .expect("envelope");
        assert_eq!(envelope.p, "101");
        assert_eq!(envelope.t, "0");
        assert_eq!(envelope.h.len(), 32);
        // The plaintext is the Gson map of the 23 headers, and it is what the envelope hashes.
        assert_eq!(
            crate::crypto::md5_hex(prepared.header_sign_plaintext.as_bytes()).len(),
            32
        );
        assert!(prepared
            .header_sign_plaintext
            .starts_with(r#"{"physicPixel":"1080x2400""#));
        assert!(!prepared.header_sign_plaintext.contains("headerSign"));
    }

    #[test]
    fn a_debug_build_keeps_wrappers_that_read_back_to_their_bodies() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let prepared = prepare(
            &session(),
            &CallRequest::new(&endpoints::RECORDS, &records_body(1, 9617, 1))
                .at(FIXTURE_NONCE, FIXTURE_TIME_STAMP)
                .debug(),
        )
        .expect("prepares");
        let debug = prepared.debug.expect("debug is on");
        assert!(debug.body, "body envelope does not read back");
        assert!(debug.header, "header envelope does not read back");
        let body_wrapper = prepared.envelopes.body.as_deref().expect("body wrapper");

        // The wrapper's `data` is the base64 of the plaintext that went in.
        let wrapper: Value = serde_json::from_str(body_wrapper).expect("wrapper");
        let data = wrapper["data"].as_str().expect("data");
        assert_eq!(
            STANDARD.decode(data).expect("base64"),
            prepared.plaintext_body.as_bytes()
        );
        assert!(body_wrapper.starts_with(r#"{"data":"#));
        assert!(body_wrapper.ends_with("}\n"));

        // keyDataFour's 8..=12 window is what the server's response-key routine requires;
        // outside it the server decrypts the request and then answers an empty 200.
        for key in ["keyDataOne", "keyDataTwo", "keyDataThree", "keyDataFour"] {
            let length = wrapper[key].as_str().expect(key).chars().count();
            assert!((8..=12).contains(&length), "{key} is {length} characters");
        }
        assert_eq!(wrapper["platform"], Value::from(2));
        assert!(prepared.envelopes.header.contains("\"keyDataFour\""));
    }

    #[test]
    fn a_production_build_keeps_no_wrapper() {
        let prepared = prepared(&endpoints::RECORDS, &records_body(1, 9617, 1));
        assert!(prepared.debug.is_none());
        // The wrapper itself is always kept: the response key is derived from it.
        assert!(prepared.envelopes.body.is_some());
        assert!(prepared.envelopes.header.contains("keyDataFour"));
    }

    #[test]
    fn a_response_keyed_off_the_request_wrapper_opens() {
        let prepared = prepared(&endpoints::RECORDS, &records_body(1, 9617, 1));
        let body = r#"{"error":10000,"message":"成功","data":{"rows":2}}"#;
        let response = wrapped_answer(&prepared.envelopes.header, body, [0, 1, 2, 3]);
        let result = interpret_prepared(&prepared, &response);
        assert_eq!(result.decrypted.as_deref(), Some(body));
        assert!(result.ok());
        assert_eq!(result.data_json.as_deref(), Some(r#"{"rows":2}"#));
    }

    #[test]
    fn a_response_keyed_off_another_field_order_still_opens() {
        let prepared = prepared(&endpoints::RECORDS, &records_body(1, 9617, 1));
        let body = r#"{"error":10000,"message":"ok","data":[1]}"#;
        let response = wrapped_answer(&prepared.envelopes.header, body, [3, 2, 0, 1]);
        assert_eq!(
            interpret_prepared(&prepared, &response)
                .decrypted
                .as_deref(),
            Some(body)
        );
    }

    #[test]
    fn a_response_keyed_off_the_body_wrapper_opens() {
        let prepared = prepared(&endpoints::RECORDS, &records_body(1, 9617, 1));
        let body_wrapper = prepared.envelopes.body.as_deref().expect("a body wrapper");
        let body = r#"{"error":10000,"message":"ok","data":[1]}"#;
        // Sealed off the body wrapper only: the header wrapper derives a different key, so this
        // test fails if the header wrapper's 24 misses end the search before the body's turn.
        let response = wrapped_answer(body_wrapper, body, [0, 1, 2, 3]);
        let result = interpret_prepared(&prepared, &response);
        assert_eq!(result.decrypted.as_deref(), Some(body));
        assert!(result.ok());
    }

    #[test]
    fn a_response_the_wrappers_do_not_open_is_reported_not_guessed() {
        let prepared = prepared(&endpoints::RECORDS, &records_body(1, 9617, 1));
        // Sealed under a key no field order derives, so every candidate must miss.
        let response = wrapped_answer_with_key(&[0x5au8; 16], r#"{"error":10000}"#);
        let result = interpret_prepared(&prepared, &response);
        assert_eq!(result.decrypted, None);
        assert!(
            result.message.contains("did not open"),
            "{}",
            result.message
        );
    }

    /// A server-shaped answer: AES-CBC of `{"data":"<base64 body>","timeStamp":1}` under the
    /// key the wrapper's `keyData` fields derive, wrapped as `{r,s,v}`. `s` is a placeholder:
    /// the wrapper-key path never reads it.
    fn wrapped_answer(wrapper: &str, body: &str, order: [usize; 4]) -> HttpResponse {
        let parsed: Value = serde_json::from_str(wrapper).expect("wrapper");
        let fields: Vec<&str> = ["keyDataOne", "keyDataTwo", "keyDataThree", "keyDataFour"]
            .iter()
            .map(|name| parsed[name].as_str().expect(name))
            .collect();
        let key = crate::api::crypto::derive_response_key(
            fields[order[0]],
            fields[order[1]],
            fields[order[2]],
            fields[order[3]],
        );
        wrapped_answer_with_key(&key, body)
    }

    fn wrapped_answer_with_key(key: &[u8; 16], body: &str) -> HttpResponse {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let inner = serde_json::json!({
            "data": STANDARD.encode(body.as_bytes()),
            "timeStamp": 1,
        })
        .to_string();
        let r = STANDARD.encode(crate::crypto::aes128_cbc_encrypt(
            key,
            &[0u8; 16],
            inner.as_bytes(),
        ));
        HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: serde_json::json!({ "r": r, "s": "AAAA", "v": 101 })
                .to_string()
                .into_bytes(),
        }
    }

    // The request-shape and failure-mode tests for the full pipeline (24 headers, headerSign
    // position, `p=101`, transport failure, unopenable envelope, home-page sid) live once, in
    // `core/tests/api_pipeline.rs`. What remains here covers the prepare/interpret seams they do
    // not reach.

    #[test]
    fn a_caller_error_never_reaches_the_client() {
        let client = ScriptedClient::json("{}");
        let result = api_call(
            &client,
            &session(),
            &CallRequest::new(&endpoints::FIVE_POINT, "{}"),
        );
        assert!(!result.ok());
        assert_eq!(result.status, 0);
        assert!(result.message.contains("{key}"));
        assert!(client.seen.borrow().is_empty());
    }

    #[test]
    fn plain_json_passes_through() {
        let response = HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: r#"{"error":10000,"message":"成功","data":{"a":1}}"#
                .as_bytes()
                .to_vec(),
        };
        let result = interpret(&endpoints::RECORDS, &response);
        assert!(result.ok());
        assert_eq!(result.data_json.as_deref(), Some(r#"{"a":1}"#));
        assert_eq!(result.decrypted, None);
        assert_eq!(
            result.raw,
            r#"{"error":10000,"message":"成功","data":{"a":1}}"#
        );
    }

    #[test]
    fn a_base64_body_is_unwrapped() {
        // The exact answer of checkGeeUse, from `.agents/knowledge/api-endpoint-contracts.md` §1: {"error":10000,"message":"成功","data":false}
        let body = "eyJlcnJvciI6MTAwMDAsIm1lc3NhZ2UiOiLmiJDlip8iLCJkYXRhIjpmYWxzZX0=";
        let response = HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        };
        let result = interpret(&endpoints::CHECK_GEE_USE, &response);
        assert!(result.ok());
        assert_eq!(result.message, "成功");
        assert_eq!(result.data_json.as_deref(), Some("false"));
    }

    #[test]
    fn a_refusal_keeps_the_textual_error_and_the_body_status() {
        let response = HttpResponse {
            status: 401,
            headers: Vec::new(),
            body: r#"{"status":401,"error":"Unauthorized","message":"该用户不存在","data":null}"#
                .as_bytes()
                .to_vec(),
        };
        let result = interpret(&endpoints::USER_INFO, &response);
        assert!(!result.ok());
        assert_eq!(result.status, 401);
        assert_eq!(result.error, "Unauthorized");
        assert_eq!(result.error_code(), None);
        assert_eq!(result.message, "该用户不存在");
        assert_eq!(result.data_json, None);
    }

    #[test]
    fn a_business_error_is_not_ok_but_keeps_its_code() {
        let response = HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: r#"{"error":10121,"message":"此账号已在其他设备登录","data":null}"#
                .as_bytes()
                .to_vec(),
        };
        let result = interpret(&endpoints::USER_INFO, &response);
        assert!(!result.ok());
        assert_eq!(result.error_code(), Some(10121));
        assert_eq!(result.message, "此账号已在其他设备登录");
    }

    #[test]
    fn an_empty_body_says_so() {
        let response = HttpResponse {
            status: 204,
            headers: Vec::new(),
            body: Vec::new(),
        };
        let result = interpret(&endpoints::LOGOUT, &response);
        assert_eq!(result.status, 204);
        assert_eq!(result.message, "empty response body");
        assert!(!result.ok());
    }

    #[test]
    fn a_non_json_body_is_reported_with_a_preview() {
        let response = HttpResponse {
            status: 502,
            headers: Vec::new(),
            body: b"<html>bad gateway</html>".to_vec(),
        };
        let result = interpret(&endpoints::RECORDS, &response);
        assert!(result.message.starts_with("response is not JSON: <html>"));
        assert_eq!(result.status, 502);
    }

    #[test]
    fn fetch_home_sid_passes_a_refusal_through() {
        let client = ScriptedClient::new(Ok(HttpResponse {
            status: 401,
            headers: Vec::new(),
            body: r#"{"status":401,"error":"Unauthorized","message":"该用户不存在"}"#
                .as_bytes()
                .to_vec(),
        }));
        match fetch_home_sid(&client, &session()) {
            Err(HomeSidError::Call(result)) => assert_eq!(result.status, 401),
            other => panic!("expected Call, got {other:?}"),
        }
        assert!(
            HomeSidError::Call(Box::new(ApiResult::failed("homePage", "x")))
                .to_string()
                .contains("homePage failed")
        );
    }

    #[test]
    fn login_sends_the_password_body_and_the_basic_header_and_returns_the_session() {
        let client = ScriptedClient::json(
            r#"{"error":10000,"message":"成功","data":{"token":"t0ken","uid":14689001,"unid":18402}}"#,
        );
        let anonymous = Session::anonymous(device());
        let outcome = login(
            &client,
            &anonymous,
            "13900000000",
            "secret",
            1,
            "uuid-1",
            None,
        );
        assert!(outcome.ok(), "{}", outcome.result.message);
        let session = outcome.session.expect("a session");
        assert_eq!(session.uid, 14689001);
        assert_eq!(session.token, "t0ken");
        assert_eq!(session.unid, 18402);
        assert_eq!(session.account, "13900000000");
        assert_eq!(session.sid, 0);
        assert_eq!(session.device.device_id, anonymous.device.device_id);

        let request = client.last();
        assert!(
            request.url.ends_with("/api/v70100/login"),
            "{}",
            request.url
        );
        let header = |name: &str| {
            request
                .headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        };
        assert_eq!(
            header("Authorization"),
            Some(basic_authorization("13900000000", "secret"))
        );
        // Before login the header block carries the logged-out sentinel, not a zero uid.
        assert_eq!(header("uid").as_deref(), Some("-1"));
        assert_eq!(header("token").as_deref(), Some(""));
        assert_eq!(header("tokenSign").as_deref(), Some(""));
        assert!(request.body.is_some(), "the body row seals its payload");
    }

    #[test]
    fn a_refused_login_keeps_the_code_and_returns_no_session() {
        let client = ScriptedClient::json(r#"{"error":10003,"message":"验证码已过期","data":null}"#);
        let anonymous = Session::anonymous(device());
        let outcome = login(
            &client,
            &anonymous,
            "13900000000",
            "secret",
            1,
            "uuid-1",
            None,
        );
        assert!(!outcome.ok());
        assert!(outcome.session.is_none());
        assert!(
            outcome.session_error.is_empty(),
            "the result carries the reason"
        );
        assert_eq!(outcome.result.error, "10003");
        assert_eq!(outcome.result.message, "验证码已过期");
    }

    #[test]
    fn a_login_answer_without_a_token_is_reported_not_defaulted() {
        let client = ScriptedClient::json(r#"{"error":10000,"message":"成功","data":{"uid":5}}"#);
        let anonymous = Session::anonymous(device());
        let outcome = login(&client, &anonymous, "a", "b", 1, "uuid-1", None);
        assert!(!outcome.ok());
        assert!(outcome.session.is_none());
        assert!(
            outcome.session_error.contains("token"),
            "{}",
            outcome.session_error
        );
        // The exchange itself succeeded, so the code and message stay readable.
        assert!(outcome.result.ok());
        assert_eq!(outcome.result.error, "10000");
        let value = outcome.to_value();
        assert_eq!(value["session"], Value::Null);
        assert_eq!(
            value["sessionError"],
            Value::from(outcome.session_error.clone())
        );
    }

    #[test]
    fn result_json_carries_the_derived_ok() {
        let response = HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: r#"{"error":10000,"message":"成功","data":false}"#.as_bytes().to_vec(),
        };
        let value: Value =
            serde_json::from_str(&interpret(&endpoints::LOGOUT, &response).to_json())
                .expect("json");
        assert_eq!(value["ok"], Value::Bool(true));
        assert_eq!(value["status"], Value::from(200));
        assert_eq!(value["error"], Value::from("10000"));
        assert_eq!(value["dataJson"], Value::from("false"));
    }
}
