//! The run collector: the judgment layer of a real run, moved out of Kotlin.
//!
//! A run's rows used to be produced by four framework-free Kotlin classes —
//! `RunSessionMachine.ingest`, `RunTrack.append`, `TrackPointScore.score` and `TenSecondSampler` —
//! which meant the client carried its own copy of rules the packet chain already knows
//! (`core/src/api/report/rows.rs` recomputes `totalDis` from the same pace gate). This module is that
//! layer in Rust: Kotlin pushes sensor events, the engine holds the run state and answers with the
//! row it produced.
//!
//! **Clock authority stays in Kotlin.** Every entry point takes "now" from the caller:
//! `nowElapsedMillis` is `SystemClock.elapsedRealtime()` and `nowWallMillis` is
//! `System.currentTimeMillis()`. Nothing here reads a platform clock, so the state machine is
//! testable in `cargo test` and a paused run's arithmetic is reproducible.
//!
//! **The exit shape is the packet's own.** A row is a [`ReportSample`] — the exact 11 keys
//! `report/rows.rs` reads back (`lat/lng/timestampMillis/accuracyMeters?/altitudeMeters?/satellites/
//! rowType/startsNewSegment/locType/rowState/stepDistance`). The two columns the packet derives
//! (`bdG` from `locType` + `satellites`, `speed` from the hop geometry) are deliberately absent:
//! the collector never invents a value the packet can compute from what it already has.
//!
//! **Two judgments, never merged.** Whether a fix becomes a row at all is the official
//! `isValidPoint` score plus the GPS-provider and duplicate-coordinate conditions. Whether the hop
//! to it counts toward `totalDis` is the official pace gate (`hop <= 150 m` and `pace >= 2.0`
//! min/km), which lives in `api/report/rows.rs` and is shared with the packet chain, so the two cannot
//! drift. A row can be valid with its hop uncounted (`rowType = 7`); a rejected row (`-1`) never
//! counts.
//!
//! **The columns the official client reads off its location SDK are written honestly or not at
//! all.** `locType` comes from the platform provider, `rowState` from the screen broadcasts, and
//! `stepDistance` stays `0.0` because Android has no receiver step-distance API — deriving one from
//! the step counter would be a new number, not a measurement.
//!
//! See ``.agents/knowledge/collect-engine.md`` for the column-by-column disposition of the gaps the
//! Kotlin layer had.

pub mod sampler;
pub mod score;

use std::sync::{Mutex, MutexGuard, OnceLock};

use serde::{Deserialize, Serialize};

use crate::geo::point_in_ring;
use crate::api::report::rows::{counts_toward_distance, hop_distance_meters};
use crate::api::report::{
    ReportSample, TYPE_OUT_OF_FENCE, TYPE_REJECTED, TYPE_RESUMED, TYPE_TOO_FAST, TYPE_VALID,
};

pub use sampler::{SpeedRow, StepRow, TEN_SECOND_INTERVAL_MILLIS};
pub use score::{
    ACCEPT_THRESHOLD, GPS_PROVIDER, GPS_STATUS_POINTS, LOCATION_TYPE_CACHE, LOCATION_TYPE_GPS,
    LOCATION_TYPE_NETWORK,
};

/// `MyLocation.state` 1: the screen was on when this row was written.
pub const ROW_STATE_SCREEN_ON: i32 = 1;
/// `MyLocation.state` 2: the screen went off.
pub const ROW_STATE_SCREEN_OFF: i32 = 2;
/// `MyLocation.state` 3: the screen stayed off for [SCREEN_OFF_LONG_MILLIS].
pub const ROW_STATE_SCREEN_OFF_LONG: i32 = 3;
/// How long the screen has to stay off before the column steps to 3. The official client's own
/// threshold was not recovered from the dex; 60 s is this client's product decision, recorded in
/// the doc.
pub const SCREEN_OFF_LONG_MILLIS: i64 = 60_000;

/// `RunSessionStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    #[serde(rename = "IDLE")]
    Idle,
    #[serde(rename = "RUNNING")]
    Running,
    #[serde(rename = "PAUSED")]
    Paused,
    #[serde(rename = "FINISHED")]
    Finished,
}

impl Status {
    /// RUNNING or PAUSED: a run the runner can still act on.
    pub fn live(self) -> bool {
        matches!(self, Status::Running | Status::Paused)
    }
}

/// Why a fix did not become a counted hop. The names are the client's `SampleRejection` values so
/// the runner-facing event mapping needs no translation table.
pub const REJECTION_NONE: &str = "NONE";
pub const REJECTION_MOCK: &str = "MOCK";
pub const REJECTION_SIGNAL: &str = "SIGNAL";
pub const REJECTION_IMPLAUSIBLE: &str = "IMPLAUSIBLE";
pub const REJECTION_SAME_AS_LAST: &str = "SAME_AS_LAST";
pub const REJECTION_TOO_FAST: &str = "TOO_FAST";
/// Not a `SampleRejection`: the fix arrived while the run was not running, so no row exists.
pub const REJECTION_NOT_RUNNING: &str = "NOT_RUNNING";

/// `AnalysisQueueNum.analysisQueueNum`: the analysis-segment index a row ending at
/// `running_seconds` belongs to. Official segmentation is switched off below a 10-second interval,
/// and the number is the integer quotient, so a row that lands exactly on a boundary already
/// belongs to the next segment. `report::series`' `queue_num_at` is the *other* function — it reads
/// the numbers back out of the packet rows — and the two are not interchangeable.
pub fn analysis_queue_num(running_seconds: i64, time_interval_seconds: i32) -> i32 {
    if time_interval_seconds < crate::api::report::MIN_ANALYSIS_SEGMENT_SECONDS || running_seconds <= 0 {
        return 0;
    }
    (running_seconds / time_interval_seconds as i64).min(i32::MAX as i64) as i32
}

/// `GeoMath.isPlausible`: rejects the "no fix yet" values as well as out-of-range input.
pub fn point_is_plausible(latitude: f64, longitude: f64) -> bool {
    if !latitude.is_finite() || !longitude.is_finite() {
        return false;
    }
    if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
        return false;
    }
    // (0, 0) is in the Gulf of Guinea and is what a broken provider emits before a fix.
    !(latitude == 0.0 && longitude == 0.0)
}

// ---- requests -----------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BeginRequest {
    pub now_elapsed_millis: i64,
    /// Also the run's start stamp: `SportRecord.timestamp`, the `flag` of every row.
    pub now_wall_millis: i64,
    #[serde(default)]
    pub time_interval_seconds: i32,
    /// The run area fence in GCJ-02, first vertex not repeated. `None` or fewer than three vertices
    /// means "this run has no fence", which is also what the official client does when its run area
    /// carries none: no row is ever labelled as out of bounds.
    #[serde(default)]
    pub fence: Option<Vec<[f64; 2]>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreRequest {
    pub now_elapsed_millis: i64,
    pub now_wall_millis: i64,
    pub status: Status,
    pub accumulated_millis: i64,
    pub running_since_millis: i64,
    pub saved_at_elapsed_millis: i64,
    pub started_at_epoch_millis: i64,
    #[serde(default)]
    pub distance_meters: f64,
    #[serde(default)]
    pub steps_so_far: i64,
    #[serde(default)]
    pub time_interval_seconds: i32,
    /// The screen column the run had reached (`MyLocation.state`). Persisted because the last
    /// stored row may predate the last screen broadcast; without it a restart would step the
    /// column back from `2` to `1`. Absent falls back to the last row's column.
    #[serde(default)]
    pub row_state: Option<i32>,
    #[serde(default)]
    pub fence: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    pub samples: Vec<ReportSample>,
    #[serde(default)]
    pub step_rows: Vec<StepRow>,
    #[serde(default)]
    pub speed_rows: Vec<SpeedRow>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FixRequest {
    pub now_elapsed_millis: i64,
    /// GCJ-02, converted by the caller: the datum shift is a platform-coordinate concern.
    pub lat: f64,
    pub lng: f64,
    pub timestamp_millis: i64,
    #[serde(default)]
    pub accuracy_meters: Option<f32>,
    #[serde(default)]
    pub altitude_meters: Option<f64>,
    #[serde(default)]
    pub satellites: i32,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub speed_meters_per_second: f32,
    #[serde(default)]
    pub is_mock: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TickRequest {
    pub now_elapsed_millis: i64,
    pub now_wall_millis: i64,
    #[serde(default)]
    pub steps_so_far: i64,
    /// `RunRuleModel.timeInterval`; absent keeps the value the run was begun (or restored) with.
    #[serde(default)]
    pub time_interval_seconds: Option<i32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenStateRequest {
    /// `true` for `ACTION_SCREEN_OFF`, `false` for `ACTION_SCREEN_ON` / `ACTION_USER_PRESENT`.
    pub screen_off: bool,
    pub now_wall_millis: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NowRequest {
    pub now_elapsed_millis: i64,
}

// ---- answers ------------------------------------------------------------

/// The run's published state after any entry point. `elapsedMillis` is the run clock (pauses
/// excluded); `windowRows` is how many 10-second row pairs exist.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub status: Status,
    pub elapsed_millis: i64,
    pub accumulated_millis: i64,
    pub distance_meters: f64,
    pub sample_count: u64,
    pub window_rows: usize,
    pub row_state: i32,
}

/// One closed 10-second window: the two rows that share it.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowRows {
    pub steps: StepRow,
    pub speed: SpeedRow,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixAnswer {
    #[serde(flatten)]
    pub run: Snapshot,
    /// The point joined the track: row type `0`, `8` or `3`. A `3` row is a valid point that fell
    /// outside the run area, so it counts like any other row (`TrackAppendResult.appended` had no
    /// `3` to answer for in Kotlin; labelling it a rejection would raise the runner-facing "weak
    /// signal" hint for a point the engine accepted). A `7` row and a `-1` row report `false`.
    pub appended: bool,
    pub rejection: String,
    pub row_type: i32,
    pub added_meters: f64,
    /// The row this fix produced, or `null` for a mock fix (no row at all) and for a fix that
    /// arrived while the run was not running.
    pub row: Option<ReportSample>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TickAnswer {
    #[serde(flatten)]
    pub run: Snapshot,
    pub wrote_window: bool,
    pub row: Option<WindowRows>,
}

// ---- the engine ---------------------------------------------------------

pub struct Collector {
    status: Status,
    started_at_epoch_millis: i64,
    accumulated_millis: i64,
    running_since_millis: i64,
    elapsed_millis: i64,
    distance_meters: f64,
    /// The last row that is not `-1`: the baseline every hop and duplicate check measures from.
    /// Official `Oooo0O0O(sWLatLng)` is only called in the `isValidPoint` branch, so a rejected
    /// point must never become the baseline or it would eat the next hop's distance.
    accepted: Option<ReportSample>,
    /// True between a resume and the first fix that becomes a valid row: that fix is stamped
    /// `startsNewSegment` and typed `8`, and its hop adds no distance.
    segment_boundary_pending: bool,
    sample_count: u64,
    row_state: i32,
    screen_off_at_wall_millis: Option<i64>,
    fence: Option<Vec<[f64; 2]>>,
    time_interval_seconds: i32,
    sampler: sampler::Sampler,
}

impl Default for Collector {
    fn default() -> Self {
        Collector::new()
    }
}

impl Collector {
    pub fn new() -> Self {
        Collector {
            status: Status::Idle,
            started_at_epoch_millis: 0,
            accumulated_millis: 0,
            running_since_millis: 0,
            elapsed_millis: 0,
            distance_meters: 0.0,
            accepted: None,
            segment_boundary_pending: false,
            sample_count: 0,
            row_state: ROW_STATE_SCREEN_ON,
            screen_off_at_wall_millis: None,
            fence: None,
            time_interval_seconds: 0,
            sampler: sampler::Sampler::new(),
        }
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn distance_meters(&self) -> f64 {
        self.distance_meters
    }

    pub fn elapsed_at(&self, now_elapsed_millis: i64) -> i64 {
        if self.status == Status::Running {
            self.accumulated_millis + (now_elapsed_millis - self.running_since_millis).max(0)
        } else {
            self.accumulated_millis
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            status: self.status,
            elapsed_millis: self.elapsed_millis,
            accumulated_millis: self.accumulated_millis,
            distance_meters: self.distance_meters,
            sample_count: self.sample_count,
            window_rows: self.sampler.step_rows().len(),
            row_state: self.row_state,
        }
    }

    /// Begin a run from zero. Clears whatever the previous run left behind, so a finished or
    /// abandoned session needs no separate teardown call.
    pub fn begin(&mut self, request: &BeginRequest) {
        let interval = request.time_interval_seconds;
        let fence = request
            .fence
            .as_ref()
            .filter(|ring| ring.len() >= 3)
            .cloned();
        *self = Collector {
            status: Status::Running,
            started_at_epoch_millis: request.now_wall_millis,
            accumulated_millis: 0,
            running_since_millis: request.now_elapsed_millis,
            elapsed_millis: 0,
            distance_meters: 0.0,
            accepted: None,
            segment_boundary_pending: false,
            sample_count: 0,
            row_state: ROW_STATE_SCREEN_ON,
            screen_off_at_wall_millis: None,
            fence,
            time_interval_seconds: interval,
            sampler: sampler::Sampler::new(),
        };
        self.sampler.begin(
            0,
            self.started_at_epoch_millis,
            0,
            0.0,
            self.started_at_epoch_millis,
            Vec::new(),
            Vec::new(),
            interval,
        );
    }

    /// Rebuild a run from what the foreground service persisted before the process died.
    ///
    /// A RUNNING session only counts time up to its last write: the span while the process was dead
    /// is not run time, and the clock restarts at `nowElapsedMillis`. Rows come back exactly as they
    /// were stored — re-judging them against today's thresholds would let a rule change silently
    /// reshape a run the runner already finished.
    pub fn restore(&mut self, request: &RestoreRequest) {
        let running = request.status == Status::Running;
        let survived = if running {
            (request.saved_at_elapsed_millis - request.running_since_millis).max(0)
        } else {
            0
        };
        let accumulated = (request.accumulated_millis + survived).max(0);
        let interval = request.time_interval_seconds;
        let fence = request
            .fence
            .as_ref()
            .filter(|ring| ring.len() >= 3)
            .cloned();
        // The screen column is a phase counter, so the session carries it: the last stored row may
        // be older than the last screen broadcast. A session persisted before the engine had the
        // field falls back to that row's column, and an empty run to `1`.
        let row_state = request
            .row_state
            .filter(|state| *state > 0)
            .or_else(|| request.samples.last().map(|row| row.row_state))
            .filter(|state| *state > 0)
            .unwrap_or(ROW_STATE_SCREEN_ON);
        *self = Collector {
            status: request.status,
            started_at_epoch_millis: request.started_at_epoch_millis,
            accumulated_millis: accumulated,
            running_since_millis: if running {
                request.now_elapsed_millis
            } else {
                0
            },
            elapsed_millis: accumulated,
            distance_meters: request.distance_meters,
            accepted: request
                .samples
                .iter()
                .rev()
                .find(|row| row.row_type != TYPE_REJECTED)
                .cloned(),
            segment_boundary_pending: false,
            sample_count: request.samples.len() as u64,
            row_state,
            screen_off_at_wall_millis: None,
            fence,
            time_interval_seconds: interval,
            sampler: sampler::Sampler::new(),
        };
        self.sampler.begin(
            accumulated,
            request.now_wall_millis,
            request.steps_so_far,
            request.distance_meters,
            self.started_at_epoch_millis,
            request.step_rows.clone(),
            request.speed_rows.clone(),
            interval,
        );
    }

    /// Judge one fix: does it become a row, and does the hop to it count?
    pub fn fix(&mut self, request: &FixRequest) -> FixAnswer {
        if self.status != Status::Running {
            return self.without_row(REJECTION_NOT_RUNNING, TYPE_REJECTED);
        }
        self.elapsed_millis = self.elapsed_at(request.now_elapsed_millis);
        let row_state = self.row_state;
        let loc_type = score::location_type_of(&request.provider);
        let row = |row_type: i32, starts_new_segment: bool| ReportSample {
            lat: request.lat,
            lng: request.lng,
            timestamp_millis: request.timestamp_millis,
            accuracy_meters: request.accuracy_meters,
            altitude_meters: request.altitude_meters,
            satellites: request.satellites,
            row_type,
            starts_new_segment,
            loc_type,
            row_state,
            step_distance: 0.0,
        };

        // A mock fix produces no row at all. The official client forwards them
        // (`setMockEnable(true)`); this client never uploads a fabricated track, so a fake point is
        // the one thing it refuses to archive. The runner still sees the warning, which the session
        // state carries as `usedMockFix` rather than this answer.
        if request.is_mock {
            return self.without_row(REJECTION_MOCK, TYPE_REJECTED);
        }
        if !point_is_plausible(request.lat, request.lng) {
            return self.store(row(TYPE_REJECTED, false), 0.0, REJECTION_IMPLAUSIBLE);
        }
        if !score::is_gps(&request.provider) {
            return self.store(row(TYPE_REJECTED, false), 0.0, REJECTION_SIGNAL);
        }
        let total = score::score(
            request.satellites,
            request.accuracy_meters,
            request.speed_meters_per_second,
        );
        if !score::accepts(total) {
            return self.store(row(TYPE_REJECTED, false), 0.0, REJECTION_SIGNAL);
        }

        let accepted_type = if self.segment_boundary_pending {
            TYPE_RESUMED
        } else {
            TYPE_VALID
        };
        let candidate = row(accepted_type, self.segment_boundary_pending);
        let previous = match self.accepted.clone() {
            // The first valid point of the run: a row with no hop behind it.
            None => return self.store(candidate, 0.0, REJECTION_NONE),
            Some(previous) => previous,
        };
        // The resume branch precedes the pace gate (`PluginableLocationManager.java:170-180`): the
        // first valid fix after a pause is typed 8 unconditionally and its hop adds nothing.
        if self.segment_boundary_pending {
            return self.store(candidate, 0.0, REJECTION_NONE);
        }
        // Official hard condition: identical coordinates to the last accepted point
        // (`sWLatLng.equals`, component-wise `==`).
        if previous.lat == candidate.lat && previous.lng == candidate.lng {
            return self.store(row(TYPE_REJECTED, false), 0.0, REJECTION_SAME_AS_LAST);
        }
        let elapsed = candidate.timestamp_millis - previous.timestamp_millis;
        if !counts_toward_distance(&previous, &candidate, elapsed) {
            // The official jump branch: the point is kept, the row is `7`, the baseline advances,
            // `totalDis` does not move.
            return self.store(row(TYPE_TOO_FAST, false), 0.0, REJECTION_TOO_FAST);
        }
        let counted = hop_distance_meters(&previous, &candidate, elapsed);
        self.store(candidate, counted, REJECTION_NONE)
    }

    /// Advance the published clock and close a 10-second window if one is due.
    pub fn tick(&mut self, request: &TickRequest) -> TickAnswer {
        if self.status != Status::Running {
            return TickAnswer {
                run: self.snapshot(),
                wrote_window: false,
                row: None,
            };
        }
        self.elapsed_millis = self.elapsed_at(request.now_elapsed_millis);
        self.promote_row_state(request.now_wall_millis);
        let interval = request
            .time_interval_seconds
            .unwrap_or(self.time_interval_seconds);
        let wrote = self.sampler.on_elapsed(
            self.elapsed_millis,
            request.steps_so_far,
            self.distance_meters,
            request.now_wall_millis,
            interval,
        );
        if wrote.is_some() {
            self.time_interval_seconds = interval;
        }
        TickAnswer {
            run: self.snapshot(),
            wrote_window: wrote.is_some(),
            row: wrote.map(|(steps, speed)| WindowRows { steps, speed }),
        }
    }

    /// The screen went off or came back on. The column never steps back: the official client's
    /// `state` is a phase counter (`1` → `2` → `3`) within one run, not a per-fix verdict.
    pub fn screen_state(&mut self, request: &ScreenStateRequest) {
        if request.screen_off {
            self.row_state = self.row_state.max(ROW_STATE_SCREEN_OFF);
            self.screen_off_at_wall_millis = Some(request.now_wall_millis);
        } else {
            // Coming back on cancels a pending promotion but does not undo the `2` already written.
            self.screen_off_at_wall_millis = None;
        }
    }

    pub fn pause(&mut self, now_elapsed_millis: i64) {
        if self.status != Status::Running {
            return;
        }
        let elapsed = self.elapsed_at(now_elapsed_millis);
        self.status = Status::Paused;
        self.accumulated_millis = elapsed;
        self.running_since_millis = 0;
        self.elapsed_millis = elapsed;
    }

    pub fn resume(&mut self, now_elapsed_millis: i64) {
        if self.status != Status::Paused {
            return;
        }
        self.status = Status::Running;
        self.running_since_millis = now_elapsed_millis;
        self.segment_boundary_pending = true;
    }

    pub fn finish(&mut self, now_elapsed_millis: i64) {
        if !self.status.live() {
            return;
        }
        let elapsed = self.elapsed_at(now_elapsed_millis);
        self.status = Status::Finished;
        self.accumulated_millis = elapsed;
        self.running_since_millis = 0;
        self.elapsed_millis = elapsed;
    }

    // -- internals

    fn promote_row_state(&mut self, now_wall_millis: i64) {
        if self.row_state != ROW_STATE_SCREEN_OFF {
            return;
        }
        if let Some(off_at) = self.screen_off_at_wall_millis {
            if now_wall_millis - off_at >= SCREEN_OFF_LONG_MILLIS {
                self.row_state = ROW_STATE_SCREEN_OFF_LONG;
            }
        }
    }

    fn outside_fence(&self, row: &ReportSample) -> bool {
        match &self.fence {
            None => false,
            Some(ring) => {
                !point_in_ring(ring.len(), |i| (ring[i][0], ring[i][1]), row.lat, row.lng)
            }
        }
    }

    /// Store one row and answer with what it did.
    ///
    /// Refused rows are archived and uploaded like any other: the official `getLocList` has no type
    /// filter, so a packet missing them would not match the server's own view of the track. They
    /// add no distance and never move the baseline.
    fn store(&mut self, mut row: ReportSample, counted: f64, rejection: &str) -> FixAnswer {
        // `changeInArea(false)`: a valid point outside the run area is typed `3`. The official
        // samples still count its distance (`Oooo` only zeroes `d3` for the pace branch), so this
        // is a label, not a gate.
        if matches!(row.row_type, TYPE_VALID | TYPE_RESUMED) && self.outside_fence(&row) {
            row.row_type = TYPE_OUT_OF_FENCE;
        }
        // `appended` answers "did this point join the track", which a `3` label does not change:
        // the row is a valid one that happens to sit outside the run area.
        let appended = !matches!(row.row_type, TYPE_REJECTED | TYPE_TOO_FAST);
        let rejection = if row.row_type == TYPE_TOO_FAST {
            REJECTION_TOO_FAST
        } else {
            rejection
        };
        if row.row_type == TYPE_REJECTED {
            // A rejected point produced a row, but it is not part of the track and must not become
            // the baseline or consume the resume flag.
        } else {
            self.accepted = Some(row.clone());
            self.segment_boundary_pending = false;
        }
        self.distance_meters += counted;
        self.sample_count += 1;
        FixAnswer {
            run: self.snapshot(),
            appended,
            rejection: rejection.to_string(),
            row_type: row.row_type,
            added_meters: counted,
            row: Some(row),
        }
    }

    /// A fix that produced no row: a mock fix, or one that arrived while nothing was running.
    fn without_row(&self, rejection: &str, row_type: i32) -> FixAnswer {
        FixAnswer {
            run: self.snapshot(),
            appended: false,
            rejection: rejection.to_string(),
            row_type,
            added_meters: 0.0,
            row: None,
        }
    }
}

// ---- the one live run ---------------------------------------------------

/// One process hosts one run. The client is a single-activity app with a single foreground
/// service, and every entry point is called from the main thread, so a single slot is the whole
/// contract: there is no session lookup and no way for two runs to write each other's state.
static SESSION: OnceLock<Mutex<Option<Collector>>> = OnceLock::new();

fn session() -> MutexGuard<'static, Option<Collector>> {
    SESSION
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn error(message: impl AsRef<str>) -> String {
    serde_json::json!({ "error": message.as_ref() }).to_string()
}

fn answer<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|cause| error(format!("collector: {cause}")))
}

fn refused(what: &str, cause: serde_json::Error) -> String {
    error(format!("collector {what}: {cause}"))
}

/// Start a run: `{"nowElapsedMillis","nowWallMillis","timeIntervalSeconds"?,"fence"?}` in, a
/// [`Snapshot`] out.
pub fn begin_json(input: &str) -> String {
    let request: BeginRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused("begin", cause),
    };
    let mut guard = session();
    let mut collector = Collector::new();
    collector.begin(&request);
    let snapshot = collector.snapshot();
    *guard = Some(collector);
    answer(&snapshot)
}

/// Rebuild the live run after a process death; the persisted session in, a [`Snapshot`] out.
pub fn restore_json(input: &str) -> String {
    let request: RestoreRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused("restore", cause),
    };
    let mut guard = session();
    let mut collector = Collector::new();
    collector.restore(&request);
    let snapshot = collector.snapshot();
    *guard = Some(collector);
    answer(&snapshot)
}

/// Judge one fix; a [`FixAnswer`] out.
pub fn fix_json(input: &str) -> String {
    let request: FixRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused("fix", cause),
    };
    let mut guard = session();
    match guard.as_mut() {
        Some(collector) => answer(&collector.fix(&request)),
        None => error("collector fix: no run"),
    }
}

/// One tick of the run clock; a [`TickAnswer`] out.
pub fn tick_json(input: &str) -> String {
    let request: TickRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused("tick", cause),
    };
    let mut guard = session();
    match guard.as_mut() {
        Some(collector) => answer(&collector.tick(&request)),
        None => error("collector tick: no run"),
    }
}

/// A screen on/off broadcast; a [`Snapshot`] out.
pub fn screen_state_json(input: &str) -> String {
    let request: ScreenStateRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused("screenState", cause),
    };
    let mut guard = session();
    match guard.as_mut() {
        Some(collector) => {
            collector.screen_state(&request);
            answer(&collector.snapshot())
        }
        None => error("collector screenState: no run"),
    }
}

fn clock_command(input: &str, what: &str, mut apply: impl FnMut(&mut Collector, i64)) -> String {
    let request: NowRequest = match serde_json::from_str(input) {
        Ok(value) => value,
        Err(cause) => return refused(what, cause),
    };
    let mut guard = session();
    match guard.as_mut() {
        Some(collector) => {
            apply(collector, request.now_elapsed_millis);
            answer(&collector.snapshot())
        }
        None => error(format!("collector {what}: no run")),
    }
}

/// Freeze the run clock.
pub fn pause_json(input: &str) -> String {
    clock_command(input, "pause", |collector, now| collector.pause(now))
}

/// Continue a paused run; the paused span is not counted.
pub fn resume_json(input: &str) -> String {
    clock_command(input, "resume", |collector, now| collector.resume(now))
}

/// End the run and hand back its final [`Snapshot`].
pub fn finish_json(input: &str) -> String {
    clock_command(input, "finish", |collector, now| collector.finish(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(interval: i32, fence: Option<Vec<[f64; 2]>>) -> Collector {
        let mut collector = Collector::new();
        collector.begin(&BeginRequest {
            now_elapsed_millis: 1_000,
            now_wall_millis: 1_700_000_000_000,
            time_interval_seconds: interval,
            fence,
        });
        collector
    }

    fn fix(collector: &mut Collector, index: i64, lat: f64, lng: f64) -> FixAnswer {
        collector.fix(&FixRequest {
            now_elapsed_millis: 1_000 + index * 5_000,
            lat,
            lng,
            timestamp_millis: 1_700_000_000_000 + index * 5_000,
            accuracy_meters: Some(5.0),
            altitude_meters: Some(12.0),
            satellites: 9,
            provider: "gps".to_string(),
            speed_meters_per_second: 3.0,
            is_mock: false,
        })
    }

    /// 0.0001° of latitude is 11.1 m, so one step is a 5 s hop at 8 km/h.
    const STEP: f64 = 0.0001;
    const BASE_LAT: f64 = 30.5;
    const BASE_LNG: f64 = 114.4;

    #[test]
    fn the_first_fix_opens_the_track_with_no_distance() {
        let mut collector = begin(0, None);
        let answer = fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        assert!(answer.appended);
        assert_eq!(answer.row_type, TYPE_VALID);
        assert_eq!(answer.added_meters, 0.0);
        assert_eq!(answer.run.sample_count, 1);
        let row = answer.row.expect("a valid row");
        assert_eq!(row.row_type, TYPE_VALID);
        assert_eq!(row.loc_type, LOCATION_TYPE_GPS);
        assert_eq!(row.row_state, ROW_STATE_SCREEN_ON);
        assert_eq!(row.step_distance, 0.0);
        assert!(!row.starts_new_segment);
    }

    #[test]
    fn a_normal_hop_adds_its_haversine_distance() {
        let mut collector = begin(0, None);
        fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        let answer = fix(&mut collector, 1, BASE_LAT + STEP, BASE_LNG);
        assert!(answer.appended);
        assert!(
            (answer.added_meters - 11.1).abs() < 0.2,
            "{}",
            answer.added_meters
        );
        assert!((collector.distance_meters() - answer.added_meters).abs() < 1e-9);
    }

    /// The official gate is a pace, not a distance: 200 m in 5 s is 24 s/km, far under 2.0 min/km.
    #[test]
    fn an_impossible_hop_is_row_seven_and_adds_nothing() {
        let mut collector = begin(0, None);
        fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        let answer = fix(&mut collector, 1, BASE_LAT + 0.0018, BASE_LNG);
        assert_eq!(answer.row_type, TYPE_TOO_FAST);
        assert!(!answer.appended);
        assert_eq!(answer.rejection, REJECTION_TOO_FAST);
        assert_eq!(answer.added_meters, 0.0);
        assert_eq!(collector.distance_meters(), 0.0);
        // The 7 row still moves the baseline, so the next hop is measured from it.
        let next = fix(&mut collector, 2, BASE_LAT + 0.0019, BASE_LNG);
        assert_eq!(next.row_type, TYPE_VALID);
        assert!(next.added_meters > 0.0);
    }

    #[test]
    fn a_weak_fix_is_a_rejected_row_and_does_not_move_the_baseline() {
        let mut collector = begin(0, None);
        fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        let weak = collector.fix(&FixRequest {
            now_elapsed_millis: 6_000,
            lat: BASE_LAT + STEP,
            lng: BASE_LNG,
            timestamp_millis: 1_700_000_000_000 + 5_000,
            accuracy_meters: Some(5.0),
            altitude_meters: None,
            satellites: 0,
            provider: "gps".to_string(),
            speed_meters_per_second: 3.0,
            is_mock: false,
        });
        assert_eq!(weak.row_type, TYPE_REJECTED);
        assert_eq!(weak.rejection, REJECTION_SIGNAL);
        assert_eq!(
            weak.row.expect("rejected rows are archived").row_type,
            TYPE_REJECTED
        );
        assert_eq!(collector.distance_meters(), 0.0);
        // The next accepted point is measured from the last accepted one, so its hop covers both
        // steps worth of ground rather than half of it.
        let next = fix(&mut collector, 2, BASE_LAT + 2.0 * STEP, BASE_LNG);
        assert!(
            (next.added_meters - 22.2).abs() < 0.4,
            "{}",
            next.added_meters
        );
    }

    #[test]
    fn a_network_fix_is_rejected_and_carries_loc_type_four() {
        let mut collector = begin(0, None);
        let answer = collector.fix(&FixRequest {
            now_elapsed_millis: 1_000,
            lat: BASE_LAT,
            lng: BASE_LNG,
            timestamp_millis: 1_700_000_000_000,
            accuracy_meters: Some(5.0),
            altitude_meters: None,
            satellites: 9,
            provider: "network".to_string(),
            speed_meters_per_second: 1.0,
            is_mock: false,
        });
        assert_eq!(answer.row_type, TYPE_REJECTED);
        assert_eq!(
            answer.row.expect("archived").loc_type,
            LOCATION_TYPE_NETWORK
        );
    }

    #[test]
    fn a_mock_fix_writes_no_row() {
        let mut collector = begin(0, None);
        let answer = collector.fix(&FixRequest {
            now_elapsed_millis: 1_000,
            lat: BASE_LAT,
            lng: BASE_LNG,
            timestamp_millis: 1_700_000_000_000,
            accuracy_meters: Some(5.0),
            altitude_meters: None,
            satellites: 9,
            provider: "gps".to_string(),
            speed_meters_per_second: 3.0,
            is_mock: true,
        });
        assert_eq!(answer.rejection, REJECTION_MOCK);
        assert!(answer.row.is_none());
        assert_eq!(answer.run.sample_count, 0);
    }

    #[test]
    fn repeated_coordinates_are_rejected() {
        let mut collector = begin(0, None);
        fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        let answer = fix(&mut collector, 1, BASE_LAT, BASE_LNG);
        assert_eq!(answer.rejection, REJECTION_SAME_AS_LAST);
        assert_eq!(answer.row_type, TYPE_REJECTED);
    }

    #[test]
    fn a_fix_arriving_outside_a_running_session_writes_nothing() {
        let mut collector = Collector::new();
        let answer = fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        assert_eq!(answer.rejection, REJECTION_NOT_RUNNING);
        assert!(answer.row.is_none());
    }

    #[test]
    fn the_first_fix_after_a_resume_is_row_eight_and_adds_nothing() {
        let mut collector = begin(0, None);
        fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        fix(&mut collector, 1, BASE_LAT + STEP, BASE_LNG);
        let before = collector.distance_meters();
        collector.pause(12_000);
        collector.resume(600_000);
        let answer = fix(&mut collector, 2, BASE_LAT + 2.0 * STEP, BASE_LNG);
        assert_eq!(answer.row_type, TYPE_RESUMED);
        assert!(answer.appended);
        assert_eq!(answer.added_meters, 0.0);
        assert_eq!(collector.distance_meters(), before);
        let row = answer.row.expect("the resume row is stored");
        assert!(row.starts_new_segment);
        // And the hop after it counts again.
        let next = fix(&mut collector, 3, BASE_LAT + 3.0 * STEP, BASE_LNG);
        assert!(next.added_meters > 0.0);
    }

    #[test]
    fn a_valid_point_outside_the_fence_is_row_three_and_keeps_its_distance() {
        // A 100 m square: the fourth step leaves it.
        let fence = vec![
            [30.4995, 114.3995],
            [30.4995, 114.4005],
            [30.5005, 114.4005],
            [30.5005, 114.3995],
        ];
        let mut collector = begin(0, Some(fence));
        let first = fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        assert_eq!(first.row_type, TYPE_VALID);
        let mut outside = None;
        // 11 m per 5 s hop: fast enough to be a row 0, slow enough not to trip the pace gate.
        for index in 1..10 {
            let answer = fix(
                &mut collector,
                index,
                BASE_LAT + index as f64 * STEP,
                BASE_LNG,
            );
            if answer.row_type == TYPE_OUT_OF_FENCE {
                outside = Some(answer);
                break;
            }
        }
        let outside = outside.expect("a row outside the fence");
        assert_eq!(outside.rejection, REJECTION_NONE);
        assert!(outside.appended, "a row 3 joined the track");
        assert!(
            outside.added_meters > 0.0,
            "row 3 is a label, not a distance gate"
        );
    }

    #[test]
    fn a_run_without_a_fence_never_labels_a_row_three() {
        let mut collector = begin(0, None);
        for index in 0..8 {
            let answer = fix(
                &mut collector,
                index,
                BASE_LAT + index as f64 * 0.002,
                BASE_LNG,
            );
            assert_ne!(answer.row_type, TYPE_OUT_OF_FENCE);
        }
    }

    #[test]
    fn the_published_clock_freezes_across_a_pause() {
        let mut collector = begin(0, None);
        collector.pause(11_000);
        assert_eq!(collector.snapshot().elapsed_millis, 10_000);
        collector.resume(111_000);
        assert_eq!(collector.elapsed_at(112_000), 11_000);
        collector.finish(121_000);
        assert_eq!(collector.snapshot().elapsed_millis, 20_000);
        assert_eq!(collector.status(), Status::Finished);
    }

    #[test]
    fn ticks_write_one_row_per_ten_running_seconds() {
        let mut collector = begin(0, None);
        fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        fix(&mut collector, 1, BASE_LAT + STEP, BASE_LNG);
        let mut written = 0;
        for step in 1..=12 {
            let answer = collector.tick(&TickRequest {
                now_elapsed_millis: 1_000 + step * 1_000,
                now_wall_millis: 1_700_000_000_000 + step * 1_000,
                steps_so_far: step * 2,
                time_interval_seconds: None,
            });
            if answer.wrote_window {
                written += 1;
                let rows = answer.row.expect("a window row pair");
                assert_eq!(rows.steps.id, written);
                assert_eq!(rows.speed.id, written);
                assert_eq!(rows.steps.flag, 1_700_000_000_000);
                assert_eq!(rows.steps.queue_num, 0);
            }
        }
        assert_eq!(written, 1);
        assert_eq!(collector.snapshot().window_rows, 1);
    }

    #[test]
    fn the_screen_column_only_ever_steps_forward() {
        let mut collector = begin(0, None);
        fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        collector.screen_state(&ScreenStateRequest {
            screen_off: true,
            now_wall_millis: 1_700_000_000_000 + 20_000,
        });
        let dark = fix(&mut collector, 1, BASE_LAT + STEP, BASE_LNG);
        assert_eq!(dark.row.expect("row").row_state, ROW_STATE_SCREEN_OFF);
        collector.screen_state(&ScreenStateRequest {
            screen_off: false,
            now_wall_millis: 1_700_000_000_000 + 40_000,
        });
        let lit = fix(&mut collector, 2, BASE_LAT + 2.0 * STEP, BASE_LNG);
        assert_eq!(lit.row.expect("row").row_state, ROW_STATE_SCREEN_OFF);
        // Off again and past the minute: the tick promotes the column to 3.
        collector.screen_state(&ScreenStateRequest {
            screen_off: true,
            now_wall_millis: 1_700_000_000_000 + 50_000,
        });
        collector.tick(&TickRequest {
            now_elapsed_millis: 25_000,
            now_wall_millis: 1_700_000_000_000 + 110_000,
            steps_so_far: 0,
            time_interval_seconds: None,
        });
        let long_off = fix(&mut collector, 3, BASE_LAT + 3.0 * STEP, BASE_LNG);
        assert_eq!(
            long_off.row.expect("row").row_state,
            ROW_STATE_SCREEN_OFF_LONG
        );
    }

    #[test]
    fn a_restore_keeps_the_track_and_only_counts_time_up_to_the_last_write() {
        let mut run = begin(0, None);
        let mut samples = Vec::new();
        for index in 0..4 {
            let answer = fix(&mut run, index, BASE_LAT + index as f64 * STEP, BASE_LNG);
            samples.push(answer.row.expect("row"));
        }
        let persisted = run.snapshot();
        // The process died at 21 s; it comes back four minutes later.
        let mut restored = Collector::new();
        restored.restore(&RestoreRequest {
            now_elapsed_millis: 300_000,
            now_wall_millis: 1_700_000_260_000,
            status: Status::Running,
            accumulated_millis: persisted.accumulated_millis,
            running_since_millis: 1_000,
            saved_at_elapsed_millis: 21_000,
            started_at_epoch_millis: 1_700_000_000_000,
            distance_meters: persisted.distance_meters,
            steps_so_far: 0,
            time_interval_seconds: 0,
            row_state: None,
            fence: None,
            samples: samples.clone(),
            step_rows: Vec::new(),
            speed_rows: Vec::new(),
        });
        // 20 s of run time, not the 279 s the app was closed.
        assert_eq!(restored.snapshot().elapsed_millis, 20_000);
        assert_eq!(restored.snapshot().sample_count, 4);
        assert_eq!(
            restored.snapshot().distance_meters,
            persisted.distance_meters
        );
        // The baseline came back, so the next hop is measured from the last stored row.
        let next = fix(&mut restored, 5, BASE_LAT + 5.0 * STEP, BASE_LNG);
        assert!(
            next.added_meters > 0.0 && next.added_meters < 30.0,
            "{}",
            next.added_meters
        );
        assert_eq!(next.row_type, TYPE_VALID);
    }

    #[test]
    fn a_restore_keeps_the_screen_column_the_session_carried() {
        // The last row was written while the screen was on, then the screen went off and the
        // process died before another fix. The session's own column is the only record of the
        // `2`, and a restore must not step back to `1`.
        let mut restored = Collector::new();
        restored.restore(&RestoreRequest {
            now_elapsed_millis: 300_000,
            now_wall_millis: 1_700_000_260_000,
            status: Status::Running,
            accumulated_millis: 0,
            running_since_millis: 1_000,
            saved_at_elapsed_millis: 5_000,
            started_at_epoch_millis: 1_700_000_000_000,
            distance_meters: 0.0,
            steps_so_far: 0,
            time_interval_seconds: 0,
            row_state: Some(ROW_STATE_SCREEN_OFF),
            fence: None,
            samples: Vec::new(),
            step_rows: Vec::new(),
            speed_rows: Vec::new(),
        });
        let next = fix(&mut restored, 1, BASE_LAT + STEP, BASE_LNG);
        assert_eq!(next.row.expect("row").row_state, ROW_STATE_SCREEN_OFF);
    }

    #[test]
    fn a_restore_without_a_session_column_falls_back_to_the_last_row() {
        // Sessions persisted before the engine had the column decode as `0` and are filtered out;
        // the last archived row is then the only record of the screen having been off.
        let mut restored = Collector::new();
        restored.restore(&RestoreRequest {
            now_elapsed_millis: 300_000,
            now_wall_millis: 1_700_000_260_000,
            status: Status::Running,
            accumulated_millis: 0,
            running_since_millis: 1_000,
            saved_at_elapsed_millis: 5_000,
            started_at_epoch_millis: 1_700_000_000_000,
            distance_meters: 0.0,
            steps_so_far: 0,
            time_interval_seconds: 0,
            row_state: None,
            fence: None,
            samples: vec![ReportSample {
                lat: BASE_LAT,
                lng: BASE_LNG,
                timestamp_millis: 1_700_000_000_000,
                accuracy_meters: Some(5.0),
                altitude_meters: Some(12.0),
                satellites: 9,
                row_type: TYPE_VALID,
                starts_new_segment: false,
                loc_type: 1,
                row_state: ROW_STATE_SCREEN_OFF,
                step_distance: 0.0,
            }],
            step_rows: Vec::new(),
            speed_rows: Vec::new(),
        });
        let next = fix(&mut restored, 1, BASE_LAT + STEP, BASE_LNG);
        assert_eq!(next.row.expect("row").row_state, ROW_STATE_SCREEN_OFF);
    }

    #[test]
    fn a_paused_restore_stays_paused_and_does_not_count_the_dead_span() {
        let mut run = begin(0, None);
        fix(&mut run, 0, BASE_LAT, BASE_LNG);
        run.pause(21_000);
        let persisted = run.snapshot();
        let mut restored = Collector::new();
        restored.restore(&RestoreRequest {
            now_elapsed_millis: 300_000,
            now_wall_millis: 1_700_000_260_000,
            status: Status::Paused,
            accumulated_millis: persisted.accumulated_millis,
            running_since_millis: 0,
            saved_at_elapsed_millis: 21_000,
            started_at_epoch_millis: 1_700_000_000_000,
            distance_meters: 0.0,
            steps_so_far: 0,
            time_interval_seconds: 0,
            row_state: None,
            fence: None,
            samples: Vec::new(),
            step_rows: Vec::new(),
            speed_rows: Vec::new(),
        });
        assert_eq!(restored.status(), Status::Paused);
        assert_eq!(restored.snapshot().elapsed_millis, 20_000);
        let ignored = fix(&mut restored, 1, BASE_LAT + STEP, BASE_LNG);
        assert_eq!(ignored.rejection, REJECTION_NOT_RUNNING);
    }

    #[test]
    fn a_begin_after_a_finished_run_starts_from_zero() {
        let mut collector = begin(0, None);
        fix(&mut collector, 0, BASE_LAT, BASE_LNG);
        fix(&mut collector, 1, BASE_LAT + STEP, BASE_LNG);
        collector.finish(30_000);
        collector.begin(&BeginRequest {
            now_elapsed_millis: 500_000,
            now_wall_millis: 1_700_000_500_000,
            time_interval_seconds: 0,
            fence: None,
        });
        let snapshot = collector.snapshot();
        assert_eq!(snapshot.status, Status::Running);
        assert_eq!(snapshot.sample_count, 0);
        assert_eq!(snapshot.distance_meters, 0.0);
        assert_eq!(snapshot.window_rows, 0);
    }

    #[test]
    fn the_json_surface_refuses_a_broken_document_and_answers_a_real_one() {
        assert!(begin_json("{").contains("error"));
        let started = begin_json(
            r#"{"nowElapsedMillis":1000,"nowWallMillis":1700000000000,"timeIntervalSeconds":0}"#,
        );
        assert!(started.contains(r#""status":"RUNNING""#), "{started}");
        let row = fix_json(
            r#"{"nowElapsedMillis":6000,"lat":30.5,"lng":114.4,"timestampMillis":1700000000000,
                "accuracyMeters":5.0,"satellites":9,"provider":"gps",
                "speedMetersPerSecond":3.0}"#,
        );
        assert!(row.contains(r#""rowType":0"#), "{row}");
        let finished = finish_json(r#"{"nowElapsedMillis":60000}"#);
        assert!(finished.contains(r#""status":"FINISHED""#), "{finished}");
    }
}
