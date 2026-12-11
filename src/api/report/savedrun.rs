//! The stored run (`TrackStore.StoredRun`, the app's on-disk shape) → the packet.
//!
//! Ported from the client's `data/run/upload/RunUploadPacket.kt` — `inputOf`'s field mapping and
//! the two clock rules it carries (`stopWallClockMillis`, `flagStamp`). The Kotlin original read
//! the stored run back through its disk codec and re-serialised every field into the packet
//! request by hand; this door takes the stored document **as it sits on disk** and answers with
//! the packet input, the upload snapshot (minted when the run has none, so the caller can persist
//! it for the retries), and the finished packet — one JNI call for the whole build.
//!
//! Porting notes, where the Kotlin original left a seam:
//!
//! - **The document is the disk codec's shape, not the model's.** Kotlin serialises a run through
//!   `TrackStore`'s `StoredRun` mapping (the same one that writes the blob), so every column
//!   name, `null`-for-absent rule and lossy round trip (speed and provider are not persisted;
//!   a rebuilt sample carries the model defaults) is decided in exactly one place on each side.
//! - **`NaN` literals.** Gson writes a NaN accuracy as the bare `NaN` token, which strict JSON
//!   cannot read; the door parses leniently, turning the three special-float tokens into `null`
//!   — the same "the platform did not say" reading the packet layer already gives an absent key.
//! - **Timezone.** The legacy stop fallback resolved `endedAt` in `ZoneId.systemDefault()`;
//!   core has no timezone database, so the caller passes `zoneOffsetSeconds` and the conversion
//!   is fixed-offset arithmetic (China has no DST).

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::series::{windows_of_pairs, SpeedRow, StepsRow};

/// Epoch millis per day, bound on the sanity check in the legacy stop fallback.
const ONE_DAY_MILLIS: i64 = 24 * 60 * 60 * 1000;

/// `flag` 相对 `startTime` 的中心偏移，ms。24 条真机记录的均值是 −3180；3175 让抖动区间 ±490
/// 正好盖住观测到的 −3664..−2686。
const FLAG_OFFSET_MILLIS: i64 = 3_175;

/// One GPS sample as the disk codec stores it (`TrackStore.StoredPoint`). Absent optional
/// columns read back the values the model's reconstruction gives them.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StoredPoint {
    pub lat: f64,
    pub lng: f64,
    pub t: i64,
    /// Gson wrote the bare `NaN` token for a missing accuracy; the lenient read turns it into
    /// `null`, which is the same "not said" reading an absent key gets.
    #[serde(default)]
    pub acc: Option<f64>,
    pub alt: Option<f64>,
    pub seg: Option<bool>,
    pub rt: Option<i64>,
    pub lt: Option<i64>,
    pub rs: Option<i64>,
    pub sat: Option<i64>,
    pub sd: Option<f64>,
}

/// One `step_freq_json` row on disk (`StoredTenSecStep`).
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StoredTenSecStep {
    #[serde(default)]
    pub steps_num: i64,
    #[serde(default)]
    pub begin_time: i64,
    #[serde(default)]
    pub end_time: i64,
    #[serde(default)]
    pub flag: i64,
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub queue_num: i64,
}

/// One `speed_json` row on disk (`StoredTenSecSpeed`).
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StoredTenSecSpeed {
    #[serde(default)]
    pub distance: f64,
    #[serde(default)]
    pub begin_time: i64,
    #[serde(default)]
    pub end_time: i64,
    #[serde(default)]
    pub flag: i64,
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub queue_num: i64,
}

/// One checkpoint as the disk codec stores it (`StoredFivePoint`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredFivePoint {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    pub lat: f64,
    pub lng: f64,
    #[serde(default)]
    pub is_fixed: bool,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub position: i64,
}

/// The upload snapshot as the disk codec stores it (`StoredUpload`).
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StoredUpload {
    #[serde(default)]
    pub uuid: String,
    #[serde(default)]
    pub started_at: i64,
    #[serde(default)]
    pub stopped_at: i64,
    #[serde(default)]
    pub sel_distance: i32,
    #[serde(default)]
    pub policy: i32,
    #[serde(default)]
    pub sel_run_time: i32,
    #[serde(default)]
    pub time_interval: i32,
    #[serde(default)]
    pub unqualified_rate: i32,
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
    #[serde(default)]
    pub teacher_name: String,
}

/// The stored run as the disk codec writes it (`TrackStore.StoredRun`); absent keys read back
/// the model's reconstruction values.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StoredRun {
    #[serde(default)]
    pub started_at_epoch_millis: i64,
    #[serde(default)]
    pub calibrated_start_epoch_millis: i64,
    #[serde(default)]
    pub stopped_at_epoch_millis: i64,
    /// The device-local wall clock the row was finished at, `ISO_LOCAL_DATE_TIME` — the legacy
    /// stop fallback's only clock.
    pub ended_at: Option<String>,
    #[serde(default)]
    pub duration_millis: i64,
    #[serde(default)]
    pub distance_meters: i64,
    #[serde(default)]
    pub total_steps: i64,
    /// The campus the run belongs to; −1 on rows written before the field.
    #[serde(default = "minus_one")]
    pub unid: i64,
    #[serde(default)]
    pub points: Vec<StoredPoint>,
    #[serde(default)]
    pub steps_per_ten_sec: Vec<StoredTenSecStep>,
    #[serde(default)]
    pub speed_per_ten_sec: Vec<StoredTenSecSpeed>,
    #[serde(default)]
    pub five_points: Vec<StoredFivePoint>,
    #[serde(default)]
    pub geo_fences_json: String,
    /// −1 when absent, the model's own default (never 0).
    #[serde(default = "minus_one")]
    pub run_area_id: i64,
    #[serde(default)]
    pub freedom_electronic_fence: bool,
    /// Rows written before the verdict existed were sent `complete=true`; reading them back that
    /// way keeps a stored row's packet identical to what was already signed.
    #[serde(default = "default_true")]
    pub complete: bool,
    #[serde(default)]
    pub un_complete_reason: i32,
    pub upload: Option<StoredUpload>,
}

fn default_true() -> bool {
    true
}

fn minus_one() -> i64 {
    -1
}

/// `RunUploadPacket.flagStamp`: `start − 3175 + floorMod((start/1000)·2_654_435_761, 979) − 489`.
///
/// The `flag` column is `SportRecord.timestamp` — the phone clock at the moment the record was
/// written — and the official packets always carry it a fixed jitter **earlier** than `startTime`
/// (the `gmttime`-calibrated `createTime`): 24 real records sit 2686..3664 ms early. Equal
/// fields were the fingerprint every upload carried.
pub fn flag_stamp(start_millis: i64) -> i64 {
    let jitter = ((start_millis / 1000) * 2_654_435_761).rem_euclid(979) - 489;
    start_millis - FLAG_OFFSET_MILLIS + jitter
}

/// `RunUploadPacket.stopWallClockMillis`: the wall clock the run finished at.
///
/// 官方口径（优先，新记录只走这一条）：结束瞬间写 `System.currentTimeMillis()`，落库为
/// `stoppedAtEpochMillis`，原样使用。兼容路径（0.3.0 之前的行没有这个字段）：按设备时区放回
/// [ended_at] 的时间轴；若它不可能是结束瞬间（早于开跑/最后一条样本，或比 now 晚一天以上），
/// 退回 `startedAt + durationMillis`。
pub fn stop_wall_clock_millis(run: &StoredRun, started_at: i64, now_millis: i64, zone_offset_seconds: i64) -> i64 {
    if run.stopped_at_epoch_millis > 0 {
        return run.stopped_at_epoch_millis;
    }
    let last_sample = run.points.last().map(|point| point.t).unwrap_or(started_at);
    let floor = started_at.max(last_sample);
    if let Some(candidate) = run.ended_at.as_ref().and_then(|text| local_millis(text, zone_offset_seconds)) {
        if candidate >= floor && candidate - now_millis <= ONE_DAY_MILLIS {
            return candidate;
        }
    }
    started_at + run.duration_millis.max(0)
}

/// `ISO_LOCAL_DATE_TIME` (`"2026-12-06T15:55:00"`, seconds optional) in the caller's fixed
/// offset → epoch millis. A malformed string reads as absent — the blob only carries strings
/// the codec wrote, and the fallback keeps the answer honest for anything else.
fn local_millis(text: &str, zone_offset_seconds: i64) -> Option<i64> {
    let (date, time) = text.split_once('T')?;
    let day = crate::data::credited::date_string_to_day(date)?;
    let mut parts = time.split(':');
    let hour: i64 = parts.next()?.parse().ok()?;
    let minute: i64 = parts.next()?.parse().ok()?;
    let second: i64 = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() || !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
        return None;
    }
    Some(day * 86_400_000 - zone_offset_seconds * 1000 + (hour * 3600 + minute * 60 + second) * 1000)
}

/// Strict JSON cannot carry the `NaN`/`Infinity` literals Gson writes for a missing accuracy, so
/// the stored document is read leniently: outside strings the three special-float tokens become
/// `null` — the same "not said" reading an absent key gets everywhere else.
pub fn parse_lenient(input: &str) -> Result<serde_json::Value, String> {
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut chars = input.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if in_string {
            out.push(ch);
            if ch == '\\' {
                if let Some((_, escaped)) = chars.next() {
                    out.push(escaped);
                }
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            continue;
        }
        let rest = &input[index..];
        let token_len = if rest.starts_with("-Infinity") {
            9
        } else if rest.starts_with("Infinity") {
            8
        } else if rest.starts_with("NaN") {
            3
        } else {
            0
        };
        if token_len > 0 {
            for _ in 1..token_len {
                chars.next();
            }
            out.push_str("null");
        } else {
            out.push(ch);
        }
    }
    serde_json::from_str(&out).map_err(|error| format!("not valid JSON: {error}"))
}

/// The rule values the caller captured at run time, quoted as one snapshot object instead of
/// eight hand-carried scalars: the mods repository's folded policy as the zone parser resolved
/// it (`selDistance`/`policy`/`selMinRunTimeSeconds`/`timeInterval`/`unqualifiedRate`/
/// `stepBottom`/`intervalStepModel`/`speedStandard`/`speedTop`/`stepTop`). Absent keys fall
/// back to the `RunContext` scalars, which stay the wire contract for callers that have not
/// switched.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RunRuleSnapshot {
    #[serde(default)]
    pub sel_distance: Option<i32>,
    #[serde(default)]
    pub policy: Option<i32>,
    #[serde(default)]
    pub sel_min_run_time_seconds: Option<i32>,
    #[serde(default)]
    pub time_interval: Option<i32>,
    #[serde(default)]
    pub unqualified_rate: Option<i32>,
    #[serde(default)]
    pub step_bottom: Option<f64>,
    #[serde(default)]
    pub interval_step_model: Option<i32>,
    #[serde(default)]
    pub speed_standard: Option<i32>,
    #[serde(default)]
    pub speed_top: Option<f64>,
    #[serde(default)]
    pub step_top: Option<i32>,
}

/// The account and rule facts the door needs that a stored run does not carry on its own — the
/// caller's `UploadContext` plus the packet-build-time profile facts.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RunContext {
    #[serde(default)]
    pub rules: Option<RunRuleSnapshot>,
    #[serde(default)]
    pub uid: i64,
    /// `SportRecord.unauthorized`, computed from the device's permission state at build time.
    #[serde(default)]
    pub unauthorized: i32,
    /// `SportRecord.address`, the reverse-geocoded start, empty when it did not succeed.
    #[serde(default)]
    pub address: String,
    /// The device's current UTC offset, for the legacy stop fallback only.
    #[serde(default)]
    pub zone_offset_seconds: i64,
    /// Only read when the run has no stored snapshot and one has to be minted.
    pub uuid: Option<String>,
    /// Only read when neither a calibrated nor a sample clock exists for the mint.
    pub now_millis: Option<i64>,
    /// The rule values in force at run time, minted into a missing snapshot; on the reuse path
    /// the stored snapshot's own values win.
    #[serde(default)]
    pub sel_distance: i32,
    #[serde(default)]
    pub policy: i32,
    #[serde(default)]
    pub sel_min_run_time_seconds: i32,
    #[serde(default)]
    pub time_interval: i32,
    #[serde(default)]
    pub unqualified_rate: i32,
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
    #[serde(default)]
    pub teacher_name: String,
    /// Profile weight; 0 means "not read", and the dex fallback applies.
    #[serde(default)]
    pub weight_kg: f64,
    #[serde(default)]
    pub male: bool,
}

/// The door's core: the stored document + the context → the packet input document, and the
/// snapshot the caller should persist when one had to be minted. Errors name the missing piece.
pub fn saved_run_input(
    run: &StoredRun,
    context: &RunContext,
) -> Result<(serde_json::Value, Option<StoredUpload>), String> {
    if run.points.is_empty() {
        return Err("run has no samples".to_string());
    }
    // The snapshot: the stored one wins (a run is sent at most once with a given uuid, and every
    // retry reuses it); a run without one gets a fresh snapshot under the context's rule values.
    let (snapshot, minted) = match &run.upload {
        Some(stored) => (stored.clone(), None),
        None => {
            let uuid = context.uuid.as_deref().filter(|uuid| !uuid.is_empty()).ok_or("missing uuid")?;
            // `startTime` = `SportRecord.createTime`, server-calibrated at start and replaced by
            // the `gmttime` answer once it arrives; a row from before the field existed falls
            // back to the first sample's phone clock, which is the previous behaviour.
            let started_at = [Some(run.calibrated_start_epoch_millis), run.points.first().map(|point| point.t), context.now_millis]
                .into_iter().flatten().find(|value| *value > 0)
                .ok_or("missing nowMillis")?;
            let stopped_at = stop_wall_clock_millis(run, started_at, context.now_millis.unwrap_or(0), context.zone_offset_seconds);
            // The snapshot rules: an attached `rules` object is the run-time capture, so its
            // values win; a missing key falls back to the context scalar it replaces. One
            // mint fills both halves — the door's own snapshot and the caller's persisted copy.
            let rules = context.rules.as_ref();
            macro_rules! rule {
                ($key:ident) => {
                    rules.and_then(|snapshot| snapshot.$key).unwrap_or(context.$key)
                };
            }
            let minted = StoredUpload {
                uuid: uuid.to_string(),
                started_at,
                stopped_at,
                sel_distance: rule!(sel_distance),
                policy: rule!(policy),
                sel_run_time: rule!(sel_min_run_time_seconds),
                time_interval: rule!(time_interval),
                unqualified_rate: rule!(unqualified_rate),
                step_bottom: rule!(step_bottom),
                interval_step_model: rule!(interval_step_model),
                speed_standard: rule!(speed_standard),
                speed_top: rule!(speed_top),
                step_top: rule!(step_top),
                teacher_name: context.teacher_name.clone(),
            };
            (StoredUpload { ..minted.clone() }, Some(minted))
        }
    };

    let samples: Vec<serde_json::Value> = run
        .points
        .iter()
        .map(|point| {
            // 精度与海拔缺测就省略键：serde 的 `Option` 缺省是 `None`，core 的 `ReportSample::accuracy`
            // 把它变成 `NaN`（行里写 `radius = -1`）、`bd_a_of` 把它变成 `0.0`。
            let mut sample = json!({
                "lat": point.lat,
                "lng": point.lng,
                "timestampMillis": point.t,
                "satellites": point.sat.unwrap_or(0),
                "rowType": point.rt.unwrap_or(0),
                "startsNewSegment": point.seg.unwrap_or(false),
                "locType": point.lt.unwrap_or(1),
                "rowState": point.rs.unwrap_or(1),
                "stepDistance": point.sd.unwrap_or(0.0),
            });
            let fields = sample.as_object_mut().unwrap();
            if let Some(acc) = point.acc.filter(|acc| acc.is_finite()) {
                fields.insert("accuracyMeters".into(), json!(acc));
            }
            if let Some(alt) = point.alt.filter(|alt| alt.is_finite()) {
                fields.insert("altitudeMeters".into(), json!(alt));
            }
            sample
        })
        .collect();
    let five_points: Vec<serde_json::Value> = run
        .five_points
        .iter()
        .map(|point| {
            json!({
                "id": point.id,
                "name": point.name,
                "gcj02Lat": point.lat,
                "gcj02Lng": point.lng,
                "isFixed": point.is_fixed,
                "passed": point.passed,
                "position": point.position,
            })
        })
        .collect();
    // `flag` 是开跑时落库的 `SportRecord.timestamp`，不是被 `gmttime` 校准过的 `createTime`：
    // 快照的 `startedAtEpochMillis` 可能已是校准值，而存档的 `startedAtEpochMillis` 仍是原始
    // 手机钟；旧行没有这个字段（0），退回快照值，再按同一式落到观测区间。
    let flag_millis = flag_stamp(if run.started_at_epoch_millis > 0 {
        run.started_at_epoch_millis
    } else {
        snapshot.started_at
    });
    // `openTimeInterval` 按官方口径由 `timeInterval >= 10` 直接判定（`SportRecord.java:263-265`），
    // 规则没给就是 0 ⇒ false。
    // The two stored columns fold into the packet's `windows` (the projection
    // `CoreRunPacket.windowsOf` performed before the door refactor): the packet layer reads the
    // 10-second windows, not the columns — a run without windows would drop its
    // `step_freq_json`/`speed_json` rows, settle zero-step segments and sign `calorie=0`.
    // A self-contradicting column pair is a hard failure the caller reports, the same refusal the
    // Kotlin projection made.
    let windows = windows_of_pairs(
        &run.steps_per_ten_sec.iter().map(|row| StepsRow {
            begin_time: row.begin_time,
            end_time: row.end_time,
            flag: row.flag,
            id: row.id as i32,
            queue_num: row.queue_num as i32,
            steps_num: row.steps_num as i32,
        }).collect::<Vec<_>>(),
        &run.speed_per_ten_sec.iter().map(|row| SpeedRow {
            begin_time: row.begin_time,
            distance: row.distance,
            end_time: row.end_time,
            flag: row.flag,
            id: row.id as i32,
            queue_num: row.queue_num as i32,
        }).collect::<Vec<_>>(),
    ).map_err(|cause| format!("ten-second rows: {cause}"))?;
    let report_input = json!({
        "uuid": snapshot.uuid,
        "uid": context.uid,
        "unid": run.unid,
        "startMillis": snapshot.started_at,
        "stopMillis": snapshot.stopped_at,
        "runDurationMillis": if run.duration_millis > 0 { serde_json::Value::from(run.duration_millis) } else { serde_json::Value::Null },
        "flagMillis": flag_millis,
        "samples": samples,
        "distanceMeters": run.distance_meters,
        "totalSteps": run.total_steps,
        "address": context.address,
        "fivePoints": five_points,
        "geoFencesJson": run.geo_fences_json,
        "runAreaId": run.run_area_id,
        "freedomElectronicFence": run.freedom_electronic_fence,
        "selDistance": snapshot.sel_distance,
        "policy": snapshot.policy,
        "selRunTime": snapshot.sel_run_time,
        "timeIntervalSeconds": snapshot.time_interval,
        "complete": run.complete,
        "unCompleteReason": run.un_complete_reason,
        "unauthorized": context.unauthorized,
        "weightKg": context.weight_kg,
        "male": context.male,
        "stepsPerTenSec": run.steps_per_ten_sec.iter().map(|row| json!({
            "beginTime": row.begin_time, "endTime": row.end_time, "flag": row.flag,
            "id": row.id, "queueNum": row.queue_num, "stepsNum": row.steps_num,
        })).collect::<Vec<_>>(),
        "speedPerTenSec": run.speed_per_ten_sec.iter().map(|row| json!({
            "beginTime": row.begin_time, "distance": row.distance, "endTime": row.end_time,
            "flag": row.flag, "id": row.id, "queueNum": row.queue_num,
        })).collect::<Vec<_>>(),
        "windows": windows,
        "unqualifiedRate": snapshot.unqualified_rate,
        "openTimeInterval": snapshot.time_interval >= 10,
        "stepBottom": snapshot.step_bottom,
        "intervalStepModel": snapshot.interval_step_model,
        "speedStandard": snapshot.speed_standard,
        "speedTop": snapshot.speed_top,
        "stepTop": snapshot.step_top,
    });
    Ok((report_input, minted))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// `2026-12-06T<h>:<m>:<s>` in UTC+8, as epoch millis — the stamp fixtures the engine tests
    /// share, so `endedAt`'s legacy path reads a real instant on the same local day.
    fn stamp(time: &str) -> i64 {
        let day = crate::data::credited::days_from_civil(2026, 12, 6);
        let mut parts = time.split(':');
        let hour: i64 = parts.next().unwrap().parse().unwrap();
        let minute: i64 = parts.next().unwrap().parse().unwrap();
        let second: i64 = parts.next().unwrap_or("0").parse().unwrap();
        day * 86_400_000 - 28_800_000 + (hour * 3600 + minute * 60 + second) * 1000
    }

    fn run_doc() -> Value {
        json!({
            "id": "run-1",
            "startedAt": "2026-12-06T13:30:00",
            "endedAt": "2026-12-06T14:10:00",
            "startedAtEpochMillis": stamp("13:30:00"),
            "calibratedStartEpochMillis": stamp("13:30:03"),
            "stoppedAtEpochMillis": stamp("13:30:50"),
            "durationMillis": 50_000i64,
            "distanceMeters": 120,
            "checkpointsPassed": 1, "checkpointsTotal": 2,
            "coachName": "", "zoneName": "",
            "points": [
                {"lat": 22.47, "lng": 113.41, "t": stamp("13:30:00"), "acc": 8.0},
                {"lat": 22.4701, "lng": 113.4101, "t": stamp("13:30:05"), "acc": 7.0, "alt": 12.5, "lt": 4, "rs": 2, "sat": 12, "sd": 1.5, "seg": true, "rt": -1},
            ],
            "stepsPerTenSec": [
                {"stepsNum": 18, "beginTime": stamp("13:30:00"), "endTime": stamp("13:30:10"), "flag": stamp("13:30:00"), "id": 0, "queueNum": 0},
            ],
            "speedPerTenSec": [
                {"distance": 30.5, "beginTime": stamp("13:30:00"), "endTime": stamp("13:30:10"), "flag": stamp("13:30:00"), "id": 0, "queueNum": 0},
            ],
            "totalSteps": 18,
            "unid": 42,
            "fivePoints": [
                {"id": 7, "name": "p", "lat": 22.5, "lng": 113.5, "isFixed": true, "passed": true, "position": 0},
            ],
            "geoFencesJson": "",
            "runAreaId": 3,
            "freedomElectronicFence": false,
            "complete": false,
            "unCompleteReason": 1,
            "upload": {
                "uuid": "reused-uuid", "state": "PENDING",
                "startedAt": stamp("13:30:03"), "stoppedAt": stamp("13:30:50"),
                "selDistance": 1500, "policy": 0, "selRunTime": 600, "timeInterval": 30,
                "unqualifiedRate": 30, "stepBottom": 60.0, "intervalStepModel": 0,
                "speedStandard": 900, "speedTop": 2.17, "stepTop": 300,
                "teacherName": "T",
            },
        })
    }

    fn context() -> Value {
        json!({
            "uid": 9, "unauthorized": 0, "address": "", "zoneOffsetSeconds": 28800,
            "selDistance": 1500, "policy": 0, "selMinRunTimeSeconds": 600, "timeInterval": 30,
            "unqualifiedRate": 30, "stepBottom": 60.0, "intervalStepModel": 0,
            "speedStandard": 900, "speedTop": 2.17, "stepTop": 300,
            "teacherName": "T", "weightKg": 67.0, "male": true,
        })
    }

    fn input(run: &Value, context: &Value) -> Value {
        let run: StoredRun = serde_json::from_value(run.clone()).unwrap();
        let context: RunContext = serde_json::from_value(context.clone()).unwrap();
        saved_run_input(&run, &context).unwrap().0
    }

    #[test]
    fn the_stored_document_maps_into_the_packet_input() {
        let answer = input(&run_doc(), &context());
        assert_eq!(answer["uuid"], "reused-uuid");
        assert_eq!(answer["unid"], 42);
        assert_eq!(answer["startMillis"], stamp("13:30:03"));
        assert_eq!(answer["stopMillis"], stamp("13:30:50"));
        assert_eq!(answer["runDurationMillis"], 50_000i64);
        // `flag`: the raw phone clock, jittered into the observed −3664..−2686 band.
        let flag_value = flag_stamp(stamp("13:30:00"));
        assert_eq!(answer["flagMillis"], flag_value);
        assert!(flag_value < stamp("13:30:00") && flag_value >= stamp("13:30:00") - 3664, "flag {flag_value}");
        assert_eq!(answer["selDistance"], 1500);
        assert_eq!(answer["selRunTime"], 600);
        assert_eq!(answer["openTimeInterval"], true);
        assert_eq!(answer["complete"], false);
        assert_eq!(answer["unCompleteReason"], 1);
        let samples = answer["samples"].as_array().unwrap();
        assert_eq!(samples.len(), 2);
        // The reconstruction rules: absent columns read back the model defaults, present ones
        // stay; a stored null altitude is the NaN spelling and stays absent.
        assert!(samples[0].get("altitudeMeters").is_none());
        assert_eq!(samples[0]["locType"], 1);
        assert_eq!(samples[1]["locType"], 4);
        assert_eq!(samples[1]["rowState"], 2);
        assert_eq!(samples[1]["satellites"], 12);
        assert_eq!(samples[1]["stepDistance"], 1.5);
        assert_eq!(samples[1]["rowType"], -1);
        assert_eq!(samples[1]["startsNewSegment"], true);
        assert_eq!(answer["fivePoints"][0]["gcj02Lat"], 22.5);
    }

    #[test]
    fn a_missing_snapshot_is_minted_and_returned() {
        let mut run = run_doc();
        run.as_object_mut().unwrap().remove("upload");
        run["calibratedStartEpochMillis"] = json!(0i64);
        run["stoppedAtEpochMillis"] = json!(0i64);
        let mut context = context();
        context["uuid"] = json!("fresh-uuid");
        context["nowMillis"] = json!(stamp("14:20:00"));
        let run_doc: StoredRun = serde_json::from_value(run.clone()).unwrap();
        let ctx: RunContext = serde_json::from_value(context.clone()).unwrap();
        let (answer, minted) = saved_run_input(&run_doc, &ctx).unwrap();
        let snapshot = minted.expect("a minted snapshot");
        // startedAt falls back to the first sample's phone clock; stopTime to the legacy
        // `endedAt` path (14:10 local on the same day, before the now stamp, inside a day).
        assert_eq!(answer["startMillis"], stamp("13:30:00"));
        assert_eq!(snapshot.started_at, stamp("13:30:00"));
        assert_eq!(snapshot.stopped_at, stamp("14:10:00"));
        assert_eq!(snapshot.uuid, "fresh-uuid");
        assert_eq!(snapshot.sel_distance, 1500);
        assert_eq!(snapshot.policy, 0);
        assert_eq!(snapshot.time_interval, 30);
    }

    /// The `rules` snapshot wins over the hand-carried context scalars key by key; a key the
    /// snapshot omits falls back to the scalar it replaced, so old callers stay on the wire.
    #[test]
    fn the_rules_snapshot_wins_and_falls_back_key_by_key() {
        let mut run = run_doc();
        run.as_object_mut().unwrap().remove("upload");
        run["calibratedStartEpochMillis"] = json!(0i64);
        run["stoppedAtEpochMillis"] = json!(0i64);
        let mut context = context();
        context["uuid"] = json!("fresh-uuid");
        context["nowMillis"] = json!(stamp("14:20:00"));
        context["rules"] = json!({
            "timeInterval": 30, "unqualifiedRate": 25, "stepBottom": 55.0,
            "speedStandard": 800, "speedTop": 2.5,
        });
        let run_doc: StoredRun = serde_json::from_value(run).unwrap();
        let ctx: RunContext = serde_json::from_value(context).unwrap();
        let (_, minted) = saved_run_input(&run_doc, &ctx).unwrap();
        let snapshot = minted.expect("a minted snapshot");
        // Snapshot-captured values.
        assert_eq!(snapshot.unqualified_rate, 25);
        assert_eq!(snapshot.step_bottom, 55.0);
        assert_eq!(snapshot.speed_standard, 800);
        assert_eq!(snapshot.speed_top, 2.5);
        // Keys the snapshot omits fall back to the context scalars.
        assert_eq!(snapshot.sel_distance, 1500);
        assert_eq!(snapshot.policy, 0);
        assert_eq!(snapshot.time_interval, 30);
        assert_eq!(snapshot.step_top, 300);
    }

    /// The legacy stop fallback's guards: an implausible `endedAt` falls back to
    /// `startedAt + durationMillis`, and a stored `stoppedAtEpochMillis` always wins.
    #[test]
    fn the_legacy_stop_clock_reads_stopped_at_first_then_the_fallback() {
        assert_eq!(
            stop_wall_clock_millis(
                &serde_json::from_value(json!({"stoppedAtEpochMillis": 555i64})).unwrap(),
                100, 1_000, 28800,
            ),
            555,
        );
        // `endedAt` one day past now is not a finish instant.
        let run: StoredRun = serde_json::from_value(json!({
            "endedAt": "2026-12-06T14:10:00", "durationMillis": 50_000i64,
            "points": [{"lat": 1.0, "lng": 1.0, "t": 300i64, "acc": 5.0}],
        })).unwrap();
        let answer = stop_wall_clock_millis(&run, 100, 100, 28800);
        assert_eq!(answer, 50_100);
    }

    #[test]
    fn a_nan_accuracy_literal_parses_as_absent() {
        let value = parse_lenient(r#"{"acc": NaN, "alt": -Infinity, "n": Infinity, "s": "NaN stays"}"#).unwrap();
        assert!(value["acc"].is_null());
        assert!(value["alt"].is_null());
        assert!(value["n"].is_null());
        assert_eq!(value["s"], "NaN stays");
        assert!(parse_lenient("{").is_err());
    }

    #[test]
    fn refusals_name_the_missing_piece() {
        let empty: StoredRun = serde_json::from_value(json!({})).unwrap();
        let ctx: RunContext = serde_json::from_value(json!({})).unwrap();
        assert_eq!(saved_run_input(&empty, &ctx).unwrap_err(), "run has no samples");
        let mut run = run_doc();
        run.as_object_mut().unwrap().remove("upload");
        let run_doc: StoredRun = serde_json::from_value(run).unwrap();
        let ctx: RunContext = serde_json::from_value(json!({})).unwrap();
        assert_eq!(saved_run_input(&run_doc, &ctx).unwrap_err(), "missing uuid");
    }

    /// The stored columns fold into the packet's `windows` (the projection the door refactor
    /// dropped): one window per 10-second row pair, so the packet settles segments, writes both
    /// envelope columns and sums calories from them. A run without windows would sign `calorie=0`
    /// and ship an empty `step_freq_json`/`speed_json`.
    #[test]
    fn the_ten_second_columns_fold_into_windows() {
        let answer = input(&run_doc(), &context());
        let windows = answer["windows"].as_array().expect("windows present");
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["stepsNum"], 18);
        assert_eq!(windows[0]["distance"], 30.5);
        assert_eq!(windows[0]["beginTime"], stamp("13:30:00"));
        assert_eq!(windows[0]["endTime"], stamp("13:30:10"));
        // The stored rows were never numbered (`id: 0`): the window omits the key and the packet
        // layer numbers rows itself.
        assert!(windows[0].get("id").is_none());
        assert_eq!(windows[0]["flag"], stamp("13:30:00"));
    }

    /// A self-contradicting column pair (unequal lengths here) refuses the whole packet — the
    /// same hard failure the deleted Kotlin projection made.
    #[test]
    fn a_self_contradicting_column_pair_refuses_the_packet() {
        let mut run = run_doc();
        let doc = run.as_object_mut().unwrap();
        doc["speedPerTenSec"] = json!([]);
        let run_value: StoredRun = serde_json::from_value(run).unwrap();
        let ctx: RunContext = serde_json::from_value(context()).unwrap();
        let error = saved_run_input(&run_value, &ctx).unwrap_err();
        assert!(
            error.starts_with("ten-second rows:"),
            "unexpected refusal: {error}"
        );
    }
}
