//! The submission chain: one fabricated record on its way to the server.
//!
//! A record that was never run on a device still crosses the same four wire steps as a real one —
//! `gmttime`, the OBS ticket, the OBS `PUT`, `save/record` — but its states are decided offline,
//! before anything leaves the process. This module owns that offline half: the caller hands over a
//! draft (everything [`ReportInput`] needs, minus the two clocks this layer owns) plus the school's
//! `validTime` window, and answers the questions the ywa record page used to decide ad hoc:
//!
//! 1. **Where does `startTime` land?** The default anchor is `now − total seconds` (the record
//!    describes a run that just ended). When that anchor falls after the window's close, the run
//!    cannot have happened inside today's window, so `start_millis` is drawn uniformly from the
//!    window's last hour — the same fallback the workspace TODO records for start_millis
//!    settled on. `Fix.t` in the sim crate is relative seconds, and this is the caller that
//!    stamps the absolute clock over them.
//! 2. **Is the record admissible at all?** The window is an admission test, not a stamp: `start`
//!    must sit inside a `[begin, end]` window (both on the millisecond clock, inclusive at the
//!    edges the same way `<=` admits the radius in `checkpoints.rs`), and the window that admits
//!    the start must also hold `stop`. A stop outside the window is not clipped — the record is
//!    refused (a stop past the window is not judged), because a run that ended after the window closed is the server's
//!    11016 answer, not a shiftable clock.
//! 3. **What leaves the process?** The packet, built once through [`build_report`] — the same
//!    single path the live client uses, so a byte-identical body is the compiler's problem, not a
//!    second builder's.
//!
//! The wire half lives in [`submit_with`]: it takes an [`HttpClient`] and a [`Session`], runs the
//! four steps in the order the official chain does (the upload chain of run-session-contract), and
//! reports per-step outcomes as data. Every step returns its own [`StepOutcome`]; a failed step
//! stops the chain and carries the [`ApiResult`] it died on, so a caller can always say *which
//! step* and *what the server said* — the same rule `RunUploadRepository` documents on the Kotlin
//! side.
//!
//! **No clock and no RNG of its own.** `now_millis` is a parameter and `rand` is a seed, so the
//! whole chain is a `cargo test` subject and one seed reproduces one submission.

use serde::{Deserialize, Serialize};

use crate::api::call::{ApiResult, CallRequest};
use crate::api::endpoints;
use crate::api::report::{build_report, format_object_hour, Report, ReportInput};
use crate::http::{HttpClient, HttpRequest, HttpMethod};
use crate::session::{Session, SessionError};

/// One `validTime` window as the rule sends it: `[06:00:00, 21:00:00]` of the record's day.
///
/// The two fields are milliseconds since the Unix epoch, already resolved onto a concrete day —
/// the caller owns the day arithmetic (the server sends `HH:mm:ss`, this layer does not guess
/// which day). `begin <= end` is the only invariant; an empty window means the rule sent none,
/// and a chain without a window is refused rather than sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidWindow {
    pub begin_millis: i64,
    pub end_millis: i64,
}

impl ValidWindow {
    /// `validTime [{06:00:00–21:00:00}]` read into absolute milliseconds: the window of the
    /// Beijing day `epoch_millis` falls in. This is the one place the wall-clock form the rule
    /// sends becomes a comparable interval; a caller holding the server's literal sends both
    /// times through here with the same reference instant.
    pub fn of_day(epoch_millis: i64, begin_hms: (i64, i64, i64), end_hms: (i64, i64, i64)) -> Self {
        const CHINA_OFFSET_MILLIS: i64 = 8 * 3600 * 1000;
        const DAY_MILLIS: i64 = 86_400_000;
        // Midnight of the record's own local day, on the epoch clock.
        let local = epoch_millis + CHINA_OFFSET_MILLIS;
        let day_start = local.div_euclid(DAY_MILLIS) * DAY_MILLIS - CHINA_OFFSET_MILLIS;
        let at = |(h, m, s): (i64, i64, i64)| day_start + (h * 3600 + m * 60 + s) * 1000;
        Self {
            begin_millis: at(begin_hms),
            end_millis: at(end_hms),
        }
    }

    /// A moment inside the window, edges inclusive.
    fn holds(&self, millis: i64) -> bool {
        (self.begin_millis..=self.end_millis).contains(&millis)
    }
}

/// The clocks of one record, before and after the admission decision.
///
/// `start_millis` and `stop_millis` on a [`ReportInput`] are not caller choices any more: this
/// layer computes them from `now_millis`, the record's duration and the window, by the rules the
/// workspace TODO settled. A caller that needs a different anchor (a replay, a diagnostic) has
/// the explicit [`Draft::with_clocks`] escape hatch, which skips the window fallback but never
/// the admission test.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Draft {
    /// Everything the packet needs that does not move with the clock. Serialized as the same
    /// camelCase document [`ReportInput`] reads, so a client can forward what it already holds
    /// without re-spelling the 30 fields.
    pub input: Input,
    /// The instant the chain runs at: the anchor `now − total` measures from, and the day the
    /// window is read on when the caller did not hand one over.
    pub now_millis: i64,
    /// The record's run clock in seconds (`run_duration_millis` in the packet). Pauses excluded.
    pub duration_seconds: i64,
    /// The window the record must land inside. Absent is a refusal, not a free pass.
    pub window: Option<ValidWindow>,
    /// Seed for the `random(end−1h, end)` fallback. One seed draws one `start_millis`.
    pub fallback_seed: u64,
    /// The caller's clock pair when [`Draft::with_clocks`] fixed one; `None` reads as the
    /// computed clocks. Kept on the draft rather than folded into [`CoreInput`], whose wire
    /// shape must stay the flat document `ReportInput` reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_clocks: Option<(i64, i64)>,
}

/// The [`ReportInput`] fields this layer does not derive, kept verbatim for the round-trip.
///
/// A mirror struct because [`ReportInput`] carries the two clocks this layer computes; keeping
/// the rest in one document means a client forwards what it already holds instead of listing 30
/// fields again. `serde(flatten)` keeps the wire shape the camelCase one `ReportInput` reads.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Input {
    /// The packet's own fields, clocks excluded. Flat on the wire. The two fields
    /// `ReportInput` requires verbatim (`uuid`, the identity clocks) default here too, so a
    /// caller forwarding a partial document fails at admission, not at read-back.
    #[serde(flatten)]
    pub core: CoreInput,
    /// The salt the signature needs. Lives here rather than in a call argument because the
    /// packet is built once, and whoever holds the draft is the one who captured the salt.
    pub salt5: String,
/// `rrid` of the packet build: the literal `"0"` the device writes (the record has no server id
/// before `save/record` answers).
    pub rrid: String,
}

/// [`ReportInput`] minus `start_millis` / `stop_millis`, flattened inside [`Input`].
///
/// Mirroring by field list (not by embedding `ReportInput` with the two clocks `#[serde(skip)]`ed)
/// because `ReportInput` is `Deserialize` only: a draft has to survive a round-trip into storage,
/// and a skip would silently drop the clocks it does carry on a re-read.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoreInput {
    pub uuid: String,
    pub uid: i32,
    pub unid: i32,
    #[serde(default)]
    pub run_duration_millis: Option<i64>,
    #[serde(default)]
    pub flag_millis: Option<i64>,
    #[serde(default)]
    pub samples: Vec<crate::api::report::ReportSample>,
    #[serde(default)]
    pub distance_meters: f64,
    #[serde(default)]
    pub total_steps: i32,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub five_points: Vec<crate::api::report::FivePoint>,
    #[serde(default)]
    pub geo_fences_json: String,
    #[serde(default = "minus_one")]
    pub run_area_id: i64,
    #[serde(default)]
    pub freedom_electronic_fence: bool,
    #[serde(default)]
    pub sel_distance: i32,
    #[serde(default)]
    pub policy: i32,
    #[serde(default)]
    pub sel_run_time: i32,
    #[serde(default)]
    pub time_interval_seconds: i32,
    #[serde(default = "default_true")]
    pub complete: bool,
    #[serde(default)]
    pub un_complete_reason: i32,
    #[serde(default)]
    pub unauthorized: i32,
    #[serde(default)]
    pub room_id: i64,
    #[serde(default = "minus_one")]
    pub theme_id: i64,
    #[serde(default)]
    pub goal_id: i64,
    #[serde(default = "one")]
    pub sport_type: i32,
    #[serde(default)]
    pub weight_kg: f64,
    #[serde(default)]
    pub male: bool,
    #[serde(default)]
    pub windows: Vec<crate::api::report::Window>,
    #[serde(default)]
    pub unqualified_rate: i32,
    #[serde(default)]
    pub open_time_interval: bool,
    #[serde(default)]
    pub step_bottom: f64,
    #[serde(default)]
    pub interval_step_model: i32,
    #[serde(default)]
    pub speed_standard: i32,
    #[serde(default)]
    pub speed_top: f64,
    #[serde(default)]
    pub step_top: i32,
}

fn minus_one() -> i64 {
    -1
}

fn one() -> i32 {
    1
}

fn default_true() -> bool {
    true
}

impl Draft {
    /// A draft over the caller's packet fields, at one instant.
    pub fn new(core: CoreInput, now_millis: i64, duration_seconds: i64, salt5: &str) -> Self {
        Self {
            input: Input {
                core,
                salt5: salt5.to_string(),
                rrid: "0".to_string(),
            },
            now_millis,
            duration_seconds,
            window: None,
            fallback_seed: 0,
            fixed_clocks: None,
        }
    }

    /// A caller-fixed clock: the two millis the chain would otherwise compute.
    ///
    /// For replays and diagnostics only — the admission test still runs, so a pair that falls
    /// outside the window is still refused. The pair rides on the [`Draft`] itself, read back
    /// by [`stamp`] before the computed clocks would overwrite it.
    pub fn with_clocks(mut self, start_millis: i64, stop_millis: i64) -> Self {
        self.fixed_clocks = Some((start_millis, stop_millis));
        self
    }

    /// The caller's clock pair, when [`Draft::with_clocks`] set one.
    pub fn fixed_clocks(&self) -> Option<(i64, i64)> {
        self.fixed_clocks
    }
}

/// Why a draft was refused before anything was built or sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// The rule sent no window: admission cannot be judged, so nothing is judged.
    NoWindow,
    /// `start = now − total` and the drawn fallback both fell outside the window.
    StartOutsideWindow { start_millis: i64 },
    /// The start is admissible but the run's own end is not. Not clipped: a run that ends after
    /// the window closed is the server's 11016, not a shiftable clock.
    StopOutsideWindow { start_millis: i64, stop_millis: i64 },
    /// A caller-fixed clock pair with `stop` before `start`.
    BackwardsClocks { start_millis: i64, stop_millis: i64 },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::NoWindow => write!(f, "rule carries no validTime window"),
            Refusal::StartOutsideWindow { start_millis } => {
                write!(f, "start {start_millis} falls outside the validTime window")
            }
            Refusal::StopOutsideWindow {
                start_millis,
                stop_millis,
            } => write!(
                f,
                "stop {stop_millis} falls outside the validTime window (start {start_millis})"
            ),
            Refusal::BackwardsClocks {
                start_millis,
                stop_millis,
            } => write!(f, "stop {stop_millis} before start {start_millis}"),
        }
    }
}

/// `start_millis` by the settled rule: a caller-fixed pair wins, else `now − duration`, else a
/// draw from the window's last hour.
///
/// The fallback exists because an anchor past the window's close describes a run the server
/// cannot have accepted; the last-hour draw keeps the record inside the same day's window
/// instead of shifting it to another day. `end−1h` and `end` are the bounds; the draw is uniform
/// on the millisecond grid between them.
fn start_millis_of(draft: &Draft) -> i64 {
    if let Some((start, _stop)) = draft.fixed_clocks {
        return start;
    }
    let anchor = draft.now_millis - draft.duration_seconds * 1000;
    match &draft.window {
        // No window here means admission is not judged; the anchor is the whole answer.
        None => anchor,
        Some(window) if window.holds(anchor) => anchor,
        Some(window) => draw_last_hour(window, draft.fallback_seed),
    }
}

/// Uniform in `[end−1h, end]` from a 64-bit seed: a splitmix64 finalizer, so one seed draws one
/// value and nearby seeds draw far-apart ones.
fn draw_last_hour(window: &ValidWindow, seed: u64) -> i64 {
    const HOUR_MILLIS: i64 = 3_600_000;
    let low = (window.end_millis - HOUR_MILLIS).max(window.begin_millis);
    let high = window.end_millis;
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let span = (high - low) as u64;
    low + (z % span.max(1)) as i64
}

/// The draft admitted and stamped: the two clocks are final, the packet is built.
///
/// Built through [`build_report`] and nothing else — the packet layer is the one implementation
/// of the wire format, and a draft that cannot build is a bug in the draft, not a fallback.
/// No derives beyond the basics: [`ReportInput`] is `Deserialize` only and [`Report`] is a
/// plain bag of strings, so equality lives on the [`Draft`] (the caller's document) and the
/// read-back fields the tests pin.
pub struct Stamped {
    pub input: ReportInput,
    pub report: Report,
}

impl Stamped {
    /// The OBS object the envelope goes to: `run_data/<yyyyMMddHH of startTime>/<uuid>.json`.
    pub fn object_key(&self) -> String {
        format!(
            "{}/{}/{}.json",
            crate::api::report::OBJECT_PREFIX,
            format_object_hour(self.input.start_millis),
            self.input.uuid
        )
    }
}

/// Admit the draft and build the packet. The offline half of the chain, in one call.
pub fn stamp(draft: &Draft) -> Result<Stamped, Refusal> {
    let (start, stop) = match draft.window.as_ref() {
        None => return Err(Refusal::NoWindow),
        Some(window) => {
            let (start, stop) = clocks_of(draft);
            if stop < start {
                return Err(Refusal::BackwardsClocks {
                    start_millis: start,
                    stop_millis: stop,
                });
            }
            if !window.holds(start) {
                return Err(Refusal::StartOutsideWindow {
                    start_millis: start,
                });
            }
            if !window.holds(stop) {
                return Err(Refusal::StopOutsideWindow {
                    start_millis: start,
                    stop_millis: stop,
                });
            }
            (start, stop)
        }
    };
    let mut core = draft.input.core.clone();
    core.run_duration_millis = Some(draft.duration_seconds * 1000);
    let input = ReportInput {
        start_millis: start,
        stop_millis: stop,
        ..ReportInput::from(core)
    };
    let report = build_report(&input, &draft.input.rrid, &draft.input.salt5);
    Ok(Stamped { input, report })
}

/// The two clocks the packet carries: the caller's pair when fixed, otherwise the rule's.
fn clocks_of(draft: &Draft) -> (i64, i64) {
    let start = start_millis_of(draft);
    (start, start + draft.duration_seconds * 1000)
}

/// One wire step's answer.
#[derive(Debug, Clone, PartialEq)]
pub enum StepOutcome {
    /// The step went out and the server accepted it.
    Accepted { result: ApiResult },
    /// The step's answer means the chain should stop; the result says why.
    Stopped { result: ApiResult },
    /// The step failed before or without a server answer (transport, or the request could not
    /// be assembled).
    Failed { reason: String },
}

impl StepOutcome {
    /// Whether the chain may continue past this step.
    pub fn continued(&self) -> bool {
        matches!(self, StepOutcome::Accepted { .. })
    }
}

/// Why the wire half never started.
#[derive(Debug)]
pub enum SubmitError {
    /// The draft was never admitted; nothing was built.
    NotStamped(Refusal),
    /// The session is not logged in: every step would go out anonymous.
    NotLoggedIn(SessionError),
}

impl std::fmt::Display for SubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SubmitError::NotStamped(refusal) => write!(f, "draft not admissible: {refusal}"),
            SubmitError::NotLoggedIn(error) => write!(f, "session not logged in: {error}"),
        }
    }
}

/// The four wire steps of one submission, in the order the official chain runs them.
///
/// 1. `gmttime` — read, recorded, never gating: a failed read or a skew proceeds (the official
///    client's own semantics; the five-minute *blocking* branch is a clock-integrity check the
///    caller may run before reaching for this chain, not a step of it).
/// 2. `obsTicket` (`Put`) — the signed URL for the envelope object.
/// 3. OBS `PUT` — the envelope, no redirects, the ticket's own headers.
/// 4. `save/record` — the 45-key body.
///
/// A duplicate (`10304`) is an acceptance: the record is already on the server, which is what a
/// retried submission wants to hear. A signature-rejection message stops the chain after re-posting the
/// salted signature to `originalSign`, exactly once, like the official client.
pub fn submit_with(
    client: &dyn HttpClient,
    session: &Session,
    stamped: &Stamped,
) -> Result<Vec<StepOutcome>, SubmitError> {
    if !session.is_logged_in() {
        return Err(SubmitError::NotLoggedIn(SessionError::Missing("token")));
    }
    let mut outcomes = Vec::with_capacity(4);

    // 1. gmttime: read and recorded, never gating.
    outcomes.push(match server_time(client, session) {
        Ok(result) => StepOutcome::Accepted { result },
        Err(reason) => StepOutcome::Failed { reason },
    });

    // 2. The OBS ticket for the envelope object.
    let ticket = match put_ticket(client, session, &stamped.object_key()) {
        Ok(result) if result.ok() => match parse_ticket(result.data_json.as_deref()) {
            Some(ticket) => {
                outcomes.push(StepOutcome::Accepted { result });
                ticket
            }
            None => {
                outcomes.push(StepOutcome::Failed {
                    reason: "obs ticket answer carries no usable signedUrl".to_string(),
                });
                return Ok(outcomes);
            }
        },
        Ok(result) => {
            outcomes.push(StepOutcome::Stopped { result });
            return Ok(outcomes);
        }
        Err(reason) => {
            outcomes.push(StepOutcome::Failed { reason });
            return Ok(outcomes);
        }
    };

    // 3. The envelope, no redirects.
    match put_envelope(client, &ticket, &stamped.report.envelope_json) {
        Ok(status) if (200..300).contains(&status) => outcomes.push(StepOutcome::Accepted {
            result: ApiResult::failed(endpoints::OBS_TICKET.name, &format!("obs put {status}")),
        }),
        Ok(status) => {
            outcomes.push(StepOutcome::Failed {
                reason: format!("obs put answered HTTP {status}"),
            });
            return Ok(outcomes);
        }
        Err(reason) => {
            outcomes.push(StepOutcome::Failed { reason });
            return Ok(outcomes);
        }
    }

    // 4. save/record, with the official two branches: duplicate = success, signature failure =
    //    one originalSign re-post, then stop.
    let saved = match save_record(client, session, &stamped.report.body_json) {
        Ok(result) => result,
        Err(reason) => {
            outcomes.push(StepOutcome::Failed { reason });
            return Ok(outcomes);
        }
    };
    if saved.ok() {
        outcomes.push(StepOutcome::Accepted { result: saved });
        return Ok(outcomes);
    }
    if saved.error == DUPLICATE_ERROR {
        outcomes.push(StepOutcome::Accepted { result: saved });
        return Ok(outcomes);
    }
    if saved.message == SIGNATURE_REJECTED_MESSAGE {
        let _ = submit_original_sign(client, session, &stamped.input.uuid, &stamped.report.signature);
    }
    outcomes.push(StepOutcome::Stopped { result: saved });
    Ok(outcomes)
}

/// `GET api/v3/getserver/gmttime`: the server clock as milliseconds.
pub fn server_time(client: &dyn HttpClient, session: &Session) -> Result<ApiResult, String> {
    let prepared = crate::api::prepare(
        session,
        &CallRequest::new(&endpoints::GMT_TIME, ""),
    )?;
    Ok(crate::api::api_call_prepared(client, &prepared))
}

/// The server clock out of a `gmttime` answer, when the `data` member is the milliseconds.
pub fn server_time_of(result: &ApiResult) -> Option<i64> {
    result
        .data()
        .and_then(|data| data.as_i64().or_else(|| data.as_str()?.parse().ok()))
}

/// `POST api/obs/temporary/url` for a `Put` ticket over one object.
///
/// Body is the four fields `HttpRunUploadGateway.fetchPutTicket` sends, in its order.
pub fn put_ticket(
    client: &dyn HttpClient,
    session: &Session,
    object_key: &str,
) -> Result<ApiResult, String> {
    let body = crate::api::ordered_object(&[
        (
            "bucketName",
            serde_json::Value::from(crate::api::obs_read::BUCKET),
        ),
        ("objectKey", serde_json::Value::from(object_key)),
        ("method", serde_json::Value::from("Put")),
        ("contentType", serde_json::Value::from(CONTENT_TYPE)),
    ]);
    let prepared = crate::api::prepare(
        session,
        &CallRequest::new(&endpoints::OBS_TICKET, &body),
    )?;
    Ok(crate::api::api_call_prepared(client, &prepared))
}

/// The content type the envelope is stored under: the value `ObsUpload.CONTENT_TYPE` names.
pub const CONTENT_TYPE: &str = "text/plain";

/// `10304`: the record is already on the server, which is an acceptance.
pub const DUPLICATE_ERROR: &str = "10304";

/// The exact message a signature mismatch answers with — the server's own Chinese wording,
/// matched verbatim, so it stays as-is.
pub const SIGNATURE_REJECTED_MESSAGE: &str = "验证签名失败";

/// The signed URL and its headers, out of the ticket answer's two shapes.
///
/// The `data` member is either the object `{signedUrl, actualSignedRequestHeaders}` the Dart
/// side decodes or a bare URL string; the object is the one a `Put` needs headers for, and a
/// bare string is accepted with an empty header table because the official codec does the same.
/// The server also double-encodes: `data` can be a JSON *string* whose text is one of the two
/// shapes above (observed live 2026-12-12), so a string value is decoded once more before the
/// shapes are told apart — handing the inner text to ureq as-is fails its URI check.
fn parse_ticket(data_json: Option<&str>) -> Option<Ticket> {
    let data: serde_json::Value = serde_json::from_str(data_json?).ok()?;
    let data = if let Some(text) = data.as_str() {
        match serde_json::from_str::<serde_json::Value>(text) {
            Ok(inner @ serde_json::Value::Object(_)) => inner,
            // A plain URL string (or anything that does not re-parse): keep the text.
            _ => serde_json::Value::String(text.to_string()),
        }
    } else {
        data
    };
    if let Some(url) = data.as_str() {
        return Some(Ticket {
            signed_url: url.to_string(),
            headers: Vec::new(),
        });
    }
    let url = data.get("signedUrl")?.as_str()?.to_string();
    let headers = data
        .get("actualSignedRequestHeaders")
        .and_then(|headers| headers.as_object())
        .map(|headers| {
            headers
                .iter()
                .filter_map(|(name, value)| {
                    value
                        .as_str()
                        .map(|value| (name.clone(), value.to_string()))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Ticket {
        signed_url: url,
        headers,
    })
}

/// One OBS ticket: where to `PUT` and with which headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ticket {
    pub signed_url: String,
    pub headers: Vec<(String, String)>,
}

/// `PUT` the envelope to the ticket's URL. No redirects: an OBS answer is the outcome, and a
/// 3xx is a failure like any other status.
fn put_envelope(
    client: &dyn HttpClient,
    ticket: &Ticket,
    envelope_json: &str,
) -> Result<u16, String> {
    let request = HttpRequest {
        method: HttpMethod::Put,
        url: ticket.signed_url.clone(),
        headers: ticket.headers.clone(),
        body: Some(envelope_json.as_bytes().to_vec()),
        timeout: crate::http::DEFAULT_TIMEOUT,
        follow_redirects: false,
    };
    let response = client
        .execute(&request)
        .map_err(|error| format!("obs put: {error}"))?;
    Ok(response.status)
}

/// `POST api/v70260/runnings/save/record` with the packet body.
pub fn save_record(
    client: &dyn HttpClient,
    session: &Session,
    body_json: &str,
) -> Result<ApiResult, String> {
    let prepared = crate::api::prepare(
        session,
        &CallRequest::new(&endpoints::SAVE_RECORD, body_json),
    )?;
    Ok(crate::api::api_call_prepared(client, &prepared))
}

/// The signature-mismatch re-post: `{uuid, originalSign}` with the salted signature.
///
/// `originalSign` is the **salted** `signature` value here, not the unsalted one — the same
/// naming trap the official client has (the upload chain of run-session-contract).
pub fn original_sign_body(uuid: &str, signature: &str) -> String {
    crate::api::ordered_object(&[
        ("uuid", serde_json::Value::from(uuid)),
        ("originalSign", serde_json::Value::from(signature)),
    ])
}

pub fn submit_original_sign(
    client: &dyn HttpClient,
    session: &Session,
    uuid: &str,
    signature: &str,
) -> Result<ApiResult, String> {
    let body = original_sign_body(uuid, signature);
    let prepared = crate::api::prepare(
        session,
        &CallRequest::new(&endpoints::ORIGINAL_SIGN, &body),
    )?;
    Ok(crate::api::api_call_prepared(client, &prepared))
}

/// `Input`'s `core` member, read back out of a flattened document. Internal glue between the
/// wire shape and [`ReportInput`].
impl From<CoreInput> for ReportInput {
    fn from(core: CoreInput) -> Self {
        ReportInput {
            uuid: core.uuid,
            uid: core.uid,
            unid: core.unid,
            start_millis: 0,
            stop_millis: 0,
            run_duration_millis: core.run_duration_millis,
            flag_millis: core.flag_millis,
            samples: core.samples,
            distance_meters: core.distance_meters,
            total_steps: core.total_steps,
            address: core.address,
            five_points: core.five_points,
            geo_fences_json: core.geo_fences_json,
            run_area_id: core.run_area_id,
            freedom_electronic_fence: core.freedom_electronic_fence,
            sel_distance: core.sel_distance,
            policy: core.policy,
            sel_run_time: core.sel_run_time,
            time_interval_seconds: core.time_interval_seconds,
            complete: core.complete,
            un_complete_reason: core.un_complete_reason,
            unauthorized: core.unauthorized,
            room_id: core.room_id,
            theme_id: core.theme_id,
            goal_id: core.goal_id,
            sport_type: core.sport_type,
            weight_kg: core.weight_kg,
            male: core.male,
            windows: core.windows,
            fences: Vec::new(),
            unqualified_rate: core.unqualified_rate,
            open_time_interval: core.open_time_interval,
            step_bottom: core.step_bottom,
            interval_step_model: core.interval_step_model,
            speed_standard: core.speed_standard,
            speed_top: core.speed_top,
            step_top: core.step_top,
        }
    }
}#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::report::ReportSample;
    use std::cell::RefCell;

    const NOW_MS: i64 = 1_793_000_000_000;

    fn window() -> ValidWindow {
        // The live rule, resolved onto the Beijing day of NOW_MS.
        ValidWindow::of_day(NOW_MS, (6, 0, 0), (21, 0, 0))
    }

    fn core_input() -> CoreInput {
        CoreInput {
            uuid: "11111111-2222-3333-4444-555555555555".to_string(),
            uid: 42,
            unid: 7,
            run_duration_millis: None,
            flag_millis: None,
            samples: Vec::new(),
            distance_meters: 2000.0,
            total_steps: 0,
            address: String::new(),
            five_points: Vec::new(),
            geo_fences_json: String::new(),
            run_area_id: -1,
            freedom_electronic_fence: false,
            sel_distance: 2000,
            policy: 0,
            sel_run_time: 0,
            time_interval_seconds: 30,
            complete: true,
            un_complete_reason: 0,
            unauthorized: 0,
            room_id: 0,
            theme_id: -1,
            goal_id: 0,
            sport_type: 1,
            weight_kg: 0.0,
            male: true,
            windows: Vec::new(),
            unqualified_rate: 0,
            open_time_interval: true,
            step_bottom: 0.0,
            interval_step_model: 0,
            speed_standard: 0,
            speed_top: 0.0,
            step_top: 0,
        }
    }

    fn draft(now: i64, duration_seconds: i64) -> Draft {
        let mut draft = Draft::new(core_input(), now, duration_seconds, "salt");
        draft.window = Some(window());
        draft
    }

    #[test]
    fn the_window_resolves_onto_the_records_own_beijing_day() {
        // NOW_MS is 2026-10-26 07:33:20 UTC = 15:33:20 Beijing; the rule's 06:00–21:00 of that day.
        let window = window();
        let begin = window.begin_millis;
        let end = window.end_millis;
        assert_eq!(end - begin, 15 * 3600 * 1000, "six to nine is fifteen hours");
        // The instant itself sits inside its own day's window.
        assert!(window.holds(NOW_MS));
        // 05:00 Beijing the same day is before the window opens.
        let five_am = window.begin_millis - 3_600_000;
        assert!(!window.holds(five_am));
        // 21:00:01 Beijing the same day is past the close.
        assert!(!window.holds(window.end_millis + 1));
    }

    #[test]
    fn the_default_anchor_is_now_minus_the_duration() {
        let d = draft(NOW_MS, 3600);
        let (start, stop) = clocks_of(&d);
        assert_eq!(start, NOW_MS - 3_600_000);
        assert_eq!(stop, NOW_MS);
    }

    #[test]
    fn an_anchor_past_the_window_falls_back_to_the_last_hour() {
        // 22:00 Beijing: now − 1 h lands at 21:00…+ margin, outside the 06:00–21:00 window.
        let evening = window().end_millis + 3_600_000;
        let d = draft(evening, 600);
        let (start, _stop) = clocks_of(&d);
        let w = window();
        assert!(
            start >= w.end_millis - 3_600_000 && start <= w.end_millis,
            "start {start} must sit in the window's last hour"
        );
        // One seed draws one value; a different seed may draw a different one.
        let mut other = d.clone();
        other.fallback_seed = 7;
        let (other_start, _) = clocks_of(&other);
        assert_eq!(other_start, draw_last_hour(&w, 7));
    }

    #[test]
    fn the_fallback_draw_never_leaves_the_last_hour() {
        let w = window();
        for seed in 0..200u64 {
            let drawn = draw_last_hour(&w, seed);
            assert!(
                drawn >= w.end_millis - 3_600_000 && drawn <= w.end_millis,
                "seed {seed} drew {drawn}"
            );
        }
    }

    #[test]
    fn a_stop_past_the_window_close_is_refused_not_clipped() {
        // Start 20:30, run 40 minutes: the stop lands 21:10, past the close.
        let w = window();
        let start = w.end_millis - 30 * 60 * 1000;
        let mut d = draft(NOW_MS, 40 * 60);
        d.window = Some(w.clone());
        d = d.with_clocks(start, start + 40 * 60 * 1000);
        let refusal = match stamp(&d) {
            Err(refusal) => refusal,
            Ok(_) => panic!("stop past the close was admitted"),
        };
        assert!(matches!(
            refusal,
            Refusal::StopOutsideWindow {
                start_millis,
                stop_millis,
            } if start_millis == start && stop_millis == start + 40 * 60 * 1000
        ), "{refusal}");
    }

    #[test]
    fn no_window_is_a_refusal_not_a_free_pass() {
        let mut d = draft(NOW_MS, 600);
        d.window = None;
        assert!(matches!(stamp(&d), Err(Refusal::NoWindow)));
    }

    #[test]
    fn an_admissible_draft_stamps_the_report_with_the_computed_clocks() {
        let d = draft(NOW_MS, 3600);
        let stamped = stamp(&d).expect("admissible");
        assert_eq!(stamped.input.start_millis, NOW_MS - 3_600_000);
        assert_eq!(stamped.input.stop_millis, NOW_MS);
        assert_eq!(stamped.input.run_duration_millis, Some(3_600_000));
        // The packet carries the same start the sign fields do.
        let start = stamped
            .report
            .sign_fields
            .iter()
            .find(|(key, _)| key == "startTime")
            .map(|(_, value)| value.clone())
            .expect("startTime in the sign fields");
        assert_eq!(start, (NOW_MS - 3_600_000).to_string());
    }

    #[test]
    fn the_object_key_sits_in_the_start_hours_bucket() {
        let d = draft(NOW_MS, 3600);
        let stamped = stamp(&d).expect("admissible");
        let key = stamped.object_key();
        let expected_hour = format_object_hour(NOW_MS - 3_600_000);
        assert_eq!(
            key,
            format!("run_data/{expected_hour}/11111111-2222-3333-4444-555555555555.json")
        );
    }

    #[test]
    fn a_draft_round_trips_through_json_with_its_window_and_seed() {
        let mut d = draft(NOW_MS, 600);
        d.fallback_seed = 42;
        let text = serde_json::to_string(&d).expect("serialize");
        let back: Draft = serde_json::from_str(&text).expect("deserialize");
        // Field-by-field, not struct equality: the input member mirrors `ReportInput`, whose
        // vectors have no `PartialEq` worth deriving on a wire document.
        assert_eq!(back.now_millis, d.now_millis);
        assert_eq!(back.duration_seconds, d.duration_seconds);
        assert_eq!(back.window, d.window);
        assert_eq!(back.fallback_seed, 42);
        assert_eq!(back.input.salt5, "salt");
        assert_eq!(back.input.rrid, "0");
        assert_eq!(back.input.core.uuid, d.input.core.uuid);
        assert_eq!(back.input.core.distance_meters, d.input.core.distance_meters);
        assert_eq!(back.input.core.uid, d.input.core.uid);
    }

    #[test]
    fn a_report_input_document_forwards_through_the_core_member() {
        // The exact minimal document `report/mod.rs` tests with, clocks included: a caller that
        // already holds a `ReportInput` JSON forwards it without re-spelling fields.
        let text = serde_json::json!({
            "uuid": "u-1", "uid": 1, "unid": 2,
            "startMillis": 1000, "stopMillis": 61_000,
            "distanceMeters": 500.0
        });
        let core: CoreInput = serde_json::from_value(text).expect("reads");
        assert_eq!(core.uuid, "u-1");
        assert_eq!(core.distance_meters, 500.0);
        // The clocks `CoreInput` does not carry default out; the chain computes its own.
        assert_eq!(core.run_duration_millis, None);
    }

    // ---- wire half ---------------------------------------------------------

    struct ScriptedClient {
        answers: RefCell<Vec<Result<crate::http::HttpResponse, crate::http::HttpError>>>,
        seen: RefCell<Vec<HttpRequest>>,
    }

    impl ScriptedClient {
        fn json(bodies: Vec<&str>) -> Self {
            Self {
                answers: RefCell::new(
                    bodies
                        .into_iter()
                        .map(|body| {
                            Ok(crate::http::HttpResponse {
                                status: 200,
                                headers: Vec::new(),
                                body: body.as_bytes().to_vec(),
                            })
                        })
                        .collect(),
                ),
                seen: RefCell::new(Vec::new()),
            }
        }
    }

    impl HttpClient for ScriptedClient {
        fn execute(&self, request: &HttpRequest) -> Result<crate::http::HttpResponse, crate::http::HttpError> {
            self.seen.borrow_mut().push(request.clone());
            let mut answers = self.answers.borrow_mut();
            if answers.is_empty() {
                return Err(crate::http::HttpError::Transport(
                    "scripted client has no answer left".to_string(),
                ));
            }
            answers.remove(0)
        }
    }

    fn session() -> Session {
        Session {
            uid: 42,
            token: "t0ken".to_string(),
            unid: 7,
            sid: 0,
            account: "13800000000".to_string(),
            server: None,
            device: crate::session::DeviceProfile::reference(
                "0123456789abcdef",
                NOW_MS,
            ),
        }
    }

    fn stamped() -> Stamped {
        stamp(&draft(NOW_MS, 600)).expect("admissible")
    }

    const TICKET_JSON: &str = r#"{"error":10000,"message":"成功","data":{"signedUrl":"https://obs.example.test/put","actualSignedRequestHeaders":{"Content-Type":"text/plain"}}}"#;

    #[test]
    fn the_four_wire_steps_go_out_in_the_official_order() {
        let client = ScriptedClient::json(vec![
            r#"{"error":10000,"data":1793000000000}"#, // gmttime
            TICKET_JSON,                               // obsTicket
            "",                                        // OBS PUT (status 200)
            r#"{"error":10000,"message":"成功"}"#,      // save/record
        ]);
        // The OBS PUT answer is a bare status; the scripted client returns it as an empty 200 body.
        let outcomes = submit_with(&client, &session(), &stamped()).expect("runs");
        assert_eq!(outcomes.len(), 4);
        assert!(
            outcomes.iter().all(|outcome| outcome.continued()),
            "all four accepted: {outcomes:?}"
        );
        let names: Vec<String> = client
            .seen
            .borrow()
            .iter()
            .map(|request| {
                request
                    .url
                    .split("/api/")
                    .nth(1)
                    .unwrap_or(request.url.as_str())
                    .to_string()
            })
            .collect();
        assert!(names[0].starts_with("v3/getserver/gmttime"), "{names:?}");
        assert!(names[1].starts_with("obs/temporary/url"), "{names:?}");
        assert_eq!(client.seen.borrow()[2].url, "https://obs.example.test/put");
        assert!(names[3].starts_with("v70260/runnings/save/record"), "{names:?}");
    }

    #[test]
    fn a_double_encoded_ticket_data_still_yields_the_signed_url() {
        // The live server (2026-12-12) wraps the ticket object in one more JSON encoding: the
        // `data` member is a *string* whose text is the ticket JSON. One `from_str` lands on
        // `Value::String`; decoding again must find the object, or the quoted text goes to the
        // PUT as the URL and ureq answers `invalid uri character`.
        let double_encoded = serde_json::to_string(&serde_json::json!({
            "signedUrl": "https://obs.example.test/put",
            "actualSignedRequestHeaders": {"Content-Type": "text/plain"},
        }))
        .expect("inner json");
        let data_json = serde_json::to_string(&double_encoded).expect("outer json");
        let ticket = parse_ticket(Some(&data_json)).expect("parses");
        assert_eq!(ticket.signed_url, "https://obs.example.test/put");
        assert_eq!(
            ticket.headers,
            vec![("Content-Type".to_string(), "text/plain".to_string())]
        );
    }

    #[test]
    fn the_obs_put_is_a_no_redirect_put_with_the_tickets_headers() {
        let client = ScriptedClient::json(vec![
            r#"{"error":10000,"data":1}"#,
            TICKET_JSON,
            "",
            r#"{"error":10000}"#,
        ]);
        let _ = submit_with(&client, &session(), &stamped()).expect("runs");
        let put = &client.seen.borrow()[2];
        assert!(!put.follow_redirects, "OBS answers are the outcome");
        assert_eq!(put.method, HttpMethod::Put);
        assert!(
            put.headers
                .iter()
                .any(|(name, value)| name == "Content-Type" && value == "text/plain"),
            "the ticket's own headers ride along: {:?}",
            put.headers
        );
        let body = put.body.as_deref().expect("envelope body");
        assert_eq!(std::str::from_utf8(body).expect("utf8"), stamped().report.envelope_json);
    }

    #[test]
    fn a_duplicate_save_is_an_acceptance() {
        let client = ScriptedClient::json(vec![
            r#"{"error":10000,"data":1}"#,
            TICKET_JSON,
            "",
            r#"{"error":10304,"message":"重复提交"}"#,
        ]);
        let outcomes = submit_with(&client, &session(), &stamped()).expect("runs");
        assert_eq!(outcomes.len(), 4);
        assert!(outcomes[3].continued(), "10304 reads as uploaded");
    }

    #[test]
    fn a_signature_rejection_reposts_the_original_sign_once_then_stops() {
        let report = stamped();
        let client = ScriptedClient::json(vec![
            r#"{"error":10000,"data":1}"#,
            TICKET_JSON,
            "",
            r#"{"error":10004,"message":"验证签名失败"}"#,
            r#"{"error":10000,"message":"成功"}"#, // the originalSign re-post
        ]);
        let outcomes = submit_with(&client, &session(), &report).expect("runs");
        assert_eq!(outcomes.len(), 4);
        let last = &outcomes[3];
        assert!(!last.continued(), "the chain stops on the rejection");
        // Exactly one re-post, to the originalSign route. The wire body is the encrypted
        // envelope of a fresh nonce, so the plaintext contract is pinned on the body builder
        // (the next test), not on the captured request.
        let seen = client.seen.borrow();
        assert_eq!(seen.len(), 5, "gmttime, ticket, put, save, re-post");
        let repost = seen.last().expect("re-post sent");
        assert!(repost.url.contains("upload/originalSign"), "{}", repost.url);
    }

    #[test]
    fn the_original_sign_body_carries_the_salted_signature() {
        // `originalSign` on this route is the *salted* signature, the naming trap the official
        // client has; the unsalted `original_sign` value must not appear.
        let report = stamped();
        let body = original_sign_body(&report.input.uuid, &report.report.signature);
        let parsed: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(parsed["uuid"], report.input.uuid.as_str());
        assert_eq!(parsed["originalSign"], report.report.signature.as_str());
        // Field order is the official one: uuid first.
        let uuid_at = body.find("uuid").expect("uuid present");
        let sign_at = body.find("originalSign").expect("sign present");
        assert!(uuid_at < sign_at);
    }

    #[test]
    fn a_refused_ticket_stops_before_any_put() {
        let client = ScriptedClient::json(vec![
            r#"{"error":10000,"data":1}"#,
            r#"{"error":11016,"message":"不在有效跑步时间内"}"#,
        ]);
        let outcomes = submit_with(&client, &session(), &stamped()).expect("runs");
        assert_eq!(outcomes.len(), 2);
        assert!(matches!(outcomes[1], StepOutcome::Stopped { .. }));
        assert_eq!(client.seen.borrow().len(), 2, "no PUT, no save");
    }

    #[test]
    fn an_anonymous_session_never_reaches_the_wire() {
        let client = ScriptedClient::json(vec![]);
        let anonymous = Session::anonymous(crate::session::DeviceProfile::reference("d", NOW_MS));
        let error = submit_with(&client, &anonymous, &stamped()).expect_err("refused");
        assert!(matches!(error, SubmitError::NotLoggedIn(_)), "{error}");
        assert_eq!(client.seen.borrow().len(), 0);
    }

    #[test]
    fn server_time_reads_the_milliseconds_out_of_the_answer() {
        let result = ApiResult {
            endpoint: "gmttime",
            status: 200,
            error: "10000".to_string(),
            message: String::new(),
            data_json: Some("1793000000000".to_string()),
            raw: String::new(),
            decrypted: None,
        };
        assert_eq!(server_time_of(&result), Some(1_793_000_000_000));
    }

    #[test]
    fn a_rejected_fix_in_the_samples_still_stamps_the_same_packet() {
        // A draft with one real sample: the packet rows read back what the draft carried.
        let mut d = draft(NOW_MS, 600);
        d.input.core.samples.push(ReportSample {
            lat: 22.479,
            lng: 113.416,
            timestamp_millis: NOW_MS - 600_000,
            accuracy_meters: Some(8.0),
            altitude_meters: Some(50.0),
            satellites: 12,
            row_type: crate::api::report::TYPE_START,
            starts_new_segment: true,
            loc_type: crate::api::report::LOCATION_TYPE_GPS,
            row_state: 1,
            step_distance: 0.0,
        });
        let stamped = stamp(&d).expect("admissible");
        assert!(stamped.report.run_data_json.contains("22.479"));
    }
}
