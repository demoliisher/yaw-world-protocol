//! The run upload packet, ported from the Kotlin client so that the client and this core
//! produce byte-identical bytes.
//!
//! Reference implementation: `app/src/main/java/gh/shizkmoon/yawworld/data/run/upload/`
//! (`RunReportBuilder.kt`, `RunUploadSigner.kt`) and `.../run/track/`
//! (`RowSeries.kt`, `AnalysisSegment.kt`, `AnalysisLap.kt`, `TenSecondRow.kt`). The former
//! `StepDistance.kt` / `StepIntervalDiffs.kt` were deleted from the client — their behavior now
//! lives here (`rows.rs`, `series.rs`). Every device- or server-supplied value is an input here;
//! nothing is hardcoded except the official constants.
//!
//! Layout mirrors the client files:
//! - [`json`] — ordered writer plus `Double.toString`/`Float.toString` compatible formatting;
//! - [`rows`] — `run_data` rows, `RowPoint`, `SegmentClock`;
//! - [`series`] — `queueNumAt`, the 10-second series and its `XorWow` jitter;
//! - [`segments`] — the analysis table, its state bits and `useMobilityTools`;
//! - [`laps`] — the lap table;
//! - [`packet`] — sign fields, the 45-key body, the envelope and the object key.

pub mod json;
pub mod laps;
pub mod packet;
pub mod rows;
pub mod savedrun;
pub mod segments;
pub mod series;

use serde::Deserialize;

pub use crate::crypto::md5_hex;
pub use json::{array_of, java_double, java_float, JObj, JVal};
pub use laps::{laps_of, AnalysisLap};
pub use packet::{
    avg_power, avg_step_freq, body_of, calorie_of, envelope_of, five_point_container, object_key,
    original_sign, pace_minutes_per_km, sign_fields, signature, stored_speed, total_ascent,
    weight_of, FivePoint,
};
pub use crate::geo::GeoPoint;
pub use rows::{rows_of, ReportSample, RowPoint, SegmentClock};
pub use segments::{
    segments_of, status_of, use_mobility_tools_of, AnalysisSegment, SegmentSettlement,
};
pub use series::{
    queue_num_at, ten_second_rows_of, TenSecondRows, Window, STEP_DIFF_AVG, STEP_DIFF_MAX,
    STEP_DIFF_MIN,
};

/// The official `UploadFormatEntity.errorCode` for a run that has not been checked yet.
pub const ERROR_CODE_UNCHECKED: i32 = -999;
/// `AMapLocation`'s "no GPS quality reported" value; the client has no equivalent API.
pub const BDG_UNKNOWN: i32 = -1;
/// `AMapLocation.getGpsAccuracyStatus()`: 1 = GPS_ACCURACY_GOOD.
pub const GPS_ACCURACY_GOOD: i32 = 1;
/// The same column on a GPS fix the receiver could not grade: `GPS_ACCURACY_UNKNOWN`. Eight real
/// rows carry it, every one of them a rejected fix with two or three satellites.
pub const BDG_NO_GRADE: i32 = 0;
/// Below this satellite count a GPS fix carries no accuracy grade. Every real `bdG = 0` row has
/// `count` 2 or 3; all 12,401 rows above 3 satellites carry `1`.
pub const WEAK_FIX_SATELLITES: i32 = 4;
/// `AMapLocation.getLocationType()`: 1 = a fix the GPS produced.
pub const LOCATION_TYPE_GPS: i32 = 1;
/// `AMapLocation`'s "no horizontal accuracy" sentinel.
pub const RADIUS_UNKNOWN: f32 = -1.0;
/// `SpeedPerTenSec.state`: the settling segment was unqualified.
pub const TEN_SECOND_STATE_REJECTED: i32 = 2;
pub const COORD_TYPE_GCJ: &str = "gcj02";
pub const OBJECT_PREFIX: &str = "run_data";
pub const MIN_ANALYSIS_SEGMENT_SECONDS: i32 = 10;
pub const LAP_METERS: f64 = 1000.0;
pub const MAX_HOP_METERS: f64 = 150.0;
pub const MIN_HOP_PACE_MINUTES_PER_KM: f64 = 2.0;
pub const STATE_SPEED_FAST: i32 = 256;
pub const STATE_STEP_SLOW: i32 = 131_072;
pub const STATE_OTHER_512: i32 = 512;
pub const STATE_OTHER_65536: i32 = 65536;
pub const TYPE_VALID: i32 = 0;
pub const TYPE_REJECTED: i32 = -1;
/// `changeInArea(false)`: a valid point that fell outside the run area fence. The official
/// samples still count its distance, so the type is a label rather than a gate.
pub const TYPE_OUT_OF_FENCE: i32 = 3;
pub const TYPE_START: i32 = 5;
pub const TYPE_FINISH: i32 = 6;
pub const TYPE_TOO_FAST: i32 = 7;
pub const TYPE_RESUMED: i32 = 8;
/// Offset of `Asia/Shanghai`, the time zone both official formats use.
const CHINA_OFFSET_SECONDS: i64 = 8 * 3600;

fn minus_one() -> i64 {
    -1
}

fn one() -> i32 {
    1
}

fn default_true() -> bool {
    true
}

/// `RunReportInput`: everything the packet needs that the builder cannot invent.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportInput {
    pub uuid: String,
    pub uid: i32,
    pub unid: i32,
    pub start_millis: i64,
    pub stop_millis: i64,
    /// The run clock in milliseconds (pauses excluded). `None` falls back to the wall span.
    #[serde(default)]
    pub run_duration_millis: Option<i64>,
    /// `SportRecord.timestamp`: constant for the whole run, and not necessarily `startMillis`.
    #[serde(default)]
    pub flag_millis: Option<i64>,
    pub samples: Vec<ReportSample>,
    pub distance_meters: f64,
    /// Only used when the run has no 10-second rows at all (a run shorter than 10 s).
    #[serde(default)]
    pub total_steps: i32,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub five_points: Vec<FivePoint>,
    #[serde(default)]
    pub geo_fences_json: String,
    /// The selected area's rings as sent (`RunFence`s), for a caller that has the fences rather
    /// than the server's own blob; the blob is then built here. Empty keeps `geoFencesJson`'s
    /// stored text.
    #[serde(default)]
    pub fences: Vec<packet::FenceDoc>,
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
    /// The recorded 10-second windows, in run order.
    #[serde(default)]
    pub windows: Vec<Window>,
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

impl ReportInput {
    /// `flagMillis` defaults to `startMillis` when the record carries no separate stamp.
    pub fn flag_millis(&self) -> i64 {
        self.flag_millis.unwrap_or(self.start_millis)
    }
}

/// Everything the packet exposes: the texts the client uploads plus the derived scalars.
pub struct Report {
    pub body_json: String,
    pub envelope_json: String,
    pub object_key: String,
    pub original_sign: String,
    pub signature: String,
    /// `{"allLocJson": "<rows>", "useZip": false}` — the envelope's `run_data` plaintext.
    pub loc_json: String,
    /// The `run_data` array text on its own.
    pub run_data_json: String,
    pub steps_json: String,
    pub speeds_json: String,
    pub laps_json: String,
    /// Empty when the run has no segments, which is what the official client sends.
    pub segments_json: String,
    /// The 5-key `PointJsonEntity` container.
    pub five_point_json: String,
    pub sign_fields: Vec<(String, String)>,
    pub distance_meters: i32,
    pub duration_seconds: i64,
    pub steps: i32,
    pub calorie: i32,
    pub speed_stored: i64,
    pub avg_step_freq: i32,
    pub total_ascent: i32,
    pub use_mobility_tools: i32,
}

/// `RunReportBuilder.build`.
pub fn build_report(input: &ReportInput, rrid: &str, salt5: &str) -> Report {
    let duration = duration_seconds(input);
    let rows = rows_of(input, duration);
    let run_data_json = array_of(&rows.rows);
    let mut loc = JObj::new();
    loc.put("allLocJson", JVal::Str(run_data_json.clone()))
        .put("useZip", JVal::Bool(false));
    let loc_json = loc.to_json();
    let five_point_json = five_point_container(input);

    // The segment table is built once: the envelope, the pace rows' state and the signed
    // `useMobilityTools` must all come from the same settlement.
    let settlement = segments_of(
        &rows.points,
        &input.windows,
        input.flag_millis(),
        input.interval_step_model,
        input.speed_standard,
        input.step_bottom,
        input.step_top,
        input.speed_top,
        input.time_interval_seconds,
    );
    let use_mobility_tools = use_mobility_tools_of(
        &settlement.segments,
        input.unqualified_rate,
        input.open_time_interval,
    );
    let ten_second = ten_second_rows_of(
        &input.windows,
        input.flag_millis(),
        input.time_interval_seconds,
        &rows.points,
        &settlement.speed_row_states,
    );
    let laps = laps_of(&rows.points, &input.windows, input.flag_millis());
    let segments_json = if settlement.segments.is_empty() {
        String::new()
    } else {
        array_of(
            &settlement
                .segments
                .iter()
                .map(AnalysisSegment::to_json)
                .collect::<Vec<JObj>>(),
        )
    };
    let steps_json = ten_second.steps_json();
    let speeds_json = ten_second.speeds_json();
    let laps_json = array_of(&laps.iter().map(AnalysisLap::to_json).collect::<Vec<JObj>>());
    // A record with no full lap drops the whole `laps_json` key from the envelope (the 9-key shape
    // of real device record 1312394412), while `report.laps_json` stays an empty table `[]`:
    // that field is the table itself, not an envelope column.
    let envelope_laps = if laps.is_empty() {
        ""
    } else {
        laps_json.as_str()
    };
    let envelope_json = envelope_of(
        input,
        rrid,
        &loc_json,
        &five_point_json,
        &steps_json,
        &speeds_json,
        &segments_json,
        envelope_laps,
    );

    let distance_meters = input.distance_meters as i32;
    let steps = steps_num_of(input);
    let avg_step_freq = avg_step_freq(steps, duration);
    let speed_stored = stored_speed(input.distance_meters, duration);
    let total_ascent = total_ascent(input);
    let calorie = calorie_of(
        &ten_second.distances(),
        duration,
        input.weight_kg,
        input.male,
    );
    let sign_fields = sign_fields(
        input,
        distance_meters,
        duration,
        steps,
        avg_step_freq,
        speed_stored,
        total_ascent,
        calorie,
        use_mobility_tools,
    );
    let original_sign = original_sign(&sign_fields);
    let signature = signature(&sign_fields, salt5);
    let body = body_of(
        input,
        distance_meters,
        duration,
        steps,
        avg_step_freq,
        speed_stored,
        total_ascent,
        calorie,
        &original_sign,
        &signature,
        use_mobility_tools,
        &five_point_json,
    );

    Report {
        body_json: body.to_json(),
        envelope_json,
        object_key: object_key(input),
        original_sign,
        signature,
        loc_json,
        run_data_json,
        steps_json,
        speeds_json,
        laps_json,
        segments_json,
        five_point_json,
        sign_fields,
        distance_meters,
        duration_seconds: duration,
        steps,
        calorie,
        speed_stored,
        avg_step_freq,
        total_ascent,
        use_mobility_tools,
    }
}

/// `RunReportBuilder.durationSeconds`: the run clock when there is one, else the wall span.
pub fn duration_seconds(input: &ReportInput) -> i64 {
    if let Some(millis) = input.run_duration_millis {
        if millis > 0 {
            return millis / 1000;
        }
    }
    (input.stop_millis - input.start_millis).max(0) / 1000
}

/// `RunReportBuilder.stepsNumOf`: every step row counts, none are filtered by validity.
fn steps_num_of(input: &ReportInput) -> i32 {
    if input.windows.is_empty() {
        return input.total_steps;
    }
    input.windows.iter().map(|window| window.steps_num).sum()
}

/// `AppExtendKt.OooO0o0`: metres rounded **up** to the nearest centimetre.
pub fn ceil2(value: f64) -> f64 {
    (value * 100.0).ceil() / 100.0
}

/// `TrackMath.rowPaceMinutesPerKm`: one segment's pace in min/km, with the impossible-pace guard.
pub fn row_pace_minutes_per_km(hop_meters: f64, elapsed_millis: i64) -> f64 {
    if hop_meters <= 0.0 || elapsed_millis <= 0 {
        return 0.0;
    }
    let metres = ceil2(hop_meters);
    if metres <= 0.0 {
        return 0.0;
    }
    let pace = elapsed_millis as f64 / (metres * 60.0);
    if pace <= 0.0 || pace > 10_000.0 {
        0.0
    } else {
        pace
    }
}

/// `RunReportBuilder.rowAvgSpeedMetersPerSecond`: `50 / (3 * pace)` on the raw pace.
pub fn row_avg_speed_meters_per_second(minutes_per_kilometre: f64) -> f64 {
    if minutes_per_kilometre <= 0.0 {
        0.0
    } else {
        50.0 / (minutes_per_kilometre * 3.0)
    }
}

/// `RunReportBuilder.dexRound2`: two decimals, half up, on `value + 1e-4`, via `BigDecimal`.
pub fn dex_round2(value: f64) -> f64 {
    if !value.is_finite() {
        0.0
    } else {
        decimal_round_half_up(value + 1e-4, 2)
    }
}

/// `BigDecimal(value.toString()).setScale(scale, HALF_UP).doubleValue()`.
///
/// The decimal expansion used is the shortest round-trip one, exactly what `Double.toString`
/// produces, so the result matches the client bit for bit.
pub fn decimal_round_half_up(value: f64, scale: u32) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    let shortest = format!("{:e}", value);
    let (mantissa, exponent) = shortest
        .split_once('e')
        .expect("LowerExp always has an exponent");
    let negative = mantissa.starts_with('-');
    let digits: Vec<u8> = mantissa
        .bytes()
        .filter(|byte| byte.is_ascii_digit())
        .map(|byte| byte - b'0')
        .collect();
    let exp: i32 = exponent.parse().expect("LowerExp exponent is an integer");
    // `{:e}` gives d.ddd * 10^exp, i.e. 0.digits * 10^(exp + 1), so
    // value * 10^scale = 0.digits * 10^(exp + 1 + scale).
    let integer_digits = exp + 1 + scale as i32;
    let mut integer: u128 = 0;
    if integer_digits >= digits.len() as i32 {
        for digit in &digits {
            integer = integer * 10 + *digit as u128;
        }
        for _ in digits.len() as i32..integer_digits {
            integer *= 10;
        }
    } else {
        let kept = digits.len().min(integer_digits.max(0) as usize);
        for digit in &digits[..kept] {
            integer = integer * 10 + *digit as u128;
        }
        let first_dropped = if integer_digits >= 0 {
            digits[integer_digits as usize]
        } else {
            0
        };
        if first_dropped >= 5 {
            integer += 1;
        }
    }
    let rounded = integer as f64 / 10f64.powi(scale as i32);
    if negative {
        -rounded
    } else {
        rounded
    }
}

/// The single `bdA` accessor: a missing altitude is written as `0.0`, like a non-GPS AMap fix.
pub fn bd_a_of(sample: &ReportSample) -> f64 {
    match sample.altitude_meters {
        Some(altitude) if altitude.is_finite() => altitude,
        _ => 0.0,
    }
}

/// `median3`, written the way the official `OooO0O0(a, b, c)` behaves.
pub fn median3(a: f64, b: f64, c: f64) -> f64 {
    a.min(b).max(a.max(b).min(c))
}

/// `GAIN_TIME` (`yyyy-MM-dd HH:mm:ss`) in `Asia/Shanghai`.
pub fn format_gain_time(epoch_millis: i64) -> String {
    let local = epoch_millis.div_euclid(1000) + CHINA_OFFSET_SECONDS;
    let days = local.div_euclid(86_400);
    let seconds = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        year,
        month,
        day,
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60
    )
}

/// `OBJECT_HOUR` (`yyyyMMddHH`) in `Asia/Shanghai`.
pub fn format_object_hour(epoch_millis: i64) -> String {
    let local = epoch_millis.div_euclid(1000) + CHINA_OFFSET_SECONDS;
    let days = local.div_euclid(86_400);
    let seconds = local.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!("{:04}{:02}{:02}{:02}", year, month, day, seconds / 3600)
}

/// Howard Hinnant's `civil_from_days`: days since the Unix epoch to a proleptic Gregorian date.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (
        if month <= 2 { year + 1 } else { year },
        month as u32,
        day as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gain_time_is_beijing_time() {
        // 2024-11-08 00:00:00 +08:00 is 2024-11-07 16:00:00 UTC.
        assert_eq!(format_gain_time(1_730_995_200_000), "2024-11-08 00:00:00");
        assert_eq!(format_gain_time(0), "1970-01-01 08:00:00");
        assert_eq!(format_gain_time(-3_600_000), "1970-01-01 07:00:00");
    }

    #[test]
    fn object_hour_is_beijing_time_to_the_hour() {
        assert_eq!(format_object_hour(1_730_995_200_000), "2024110800");
        assert_eq!(format_object_hour(1_730_995_199_999), "2024110723");
    }

    #[test]
    fn decimal_rounding_is_half_up_on_the_java_decimal_expansion() {
        assert_eq!(decimal_round_half_up(7.049_827_704_296_862, 2), 7.05);
        assert_eq!(
            decimal_round_half_up(1.005, 2),
            1.01,
            "the decimal expansion is exactly 1.005"
        );
        assert_eq!(decimal_round_half_up(1.015, 2), 1.02);
        assert_eq!(decimal_round_half_up(-1.015, 2), -1.02);
        assert_eq!(decimal_round_half_up(0.0, 2), 0.0);
        assert_eq!(decimal_round_half_up(1234.5678, 2), 1234.57);
        assert_eq!(decimal_round_half_up(1e6 + 0.005, 2), 1_000_000.01);
    }

    #[test]
    fn dex_round2_adds_the_official_epsilon() {
        assert_eq!(dex_round2(2.345), 2.35);
        assert_eq!(dex_round2(0.0), 0.0);
    }

    #[test]
    fn duration_prefers_the_run_clock_then_the_wall_span() {
        let mut input = minimal_input();
        input.run_duration_millis = None;
        input.start_millis = 1_000_000;
        input.stop_millis = 1_060_000;
        assert_eq!(duration_seconds(&input), 60);
        input.run_duration_millis = Some(55_500);
        assert_eq!(duration_seconds(&input), 55);
        input.run_duration_millis = Some(0);
        assert_eq!(
            duration_seconds(&input),
            60,
            "a zero clock falls back to the span"
        );
    }

    fn minimal_input() -> ReportInput {
        ReportInput {
            uuid: "11111111-2222-3333-4444-555555555555".to_string(),
            uid: 42,
            unid: 7,
            start_millis: 1_730_999_000_000,
            stop_millis: 1_730_999_600_000,
            run_duration_millis: Some(600_000),
            flag_millis: None,
            samples: Vec::new(),
            distance_meters: 2000.0,
            total_steps: 0,
            address: "广东省深圳市南山区".to_string(),
            five_points: Vec::new(),
            geo_fences_json: String::new(),
            fences: Vec::new(),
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

    #[test]
    fn an_empty_run_still_produces_the_full_body() {
        let input = minimal_input();
        let report = build_report(&input, "rrid-1", "salt");
        assert_eq!(report.run_data_json, "[]");
        assert_eq!(report.laps_json, "[]");
        assert_eq!(report.segments_json, "");
        let parsed: serde_json::Value =
            serde_json::from_str(&report.body_json).expect("body is JSON");
        assert_eq!(parsed.as_object().expect("body is an object").len(), 45);
        assert_eq!(report.sign_fields.len(), 31);
        assert_eq!(report.duration_seconds, 600);
        assert_eq!(report.steps, 0);
    }

    #[test]
    fn body_carries_the_signed_values_and_never_a_segment_payload() {
        let input = minimal_input();
        let report = build_report(&input, "rrid-1", "salt");
        assert!(report.body_json.contains("\"segmentJson\":\"\""));
        assert!(report.body_json.contains("\"allLocJson\":\"\""));
        assert!(report
            .body_json
            .contains(&format!("\"originalSign\":\"{}\"", report.original_sign)));
        assert!(report
            .body_json
            .contains(&format!("\"signature\":\"{}\"", report.signature)));
        assert!(report.body_json.contains("\"totalDis\":2000"));
        assert!(report
            .body_json
            .starts_with("{\"address\":\"广东省深圳市南山区\","));
    }

    /// The plaintext of one envelope column: the value is itself gzip+Base64, so a test has to
    /// read values like `rrid` back out of the envelope to assert on them.
    fn envelope_column(envelope: &str, key: &str) -> String {
        use base64::Engine as _;
        use std::io::Read as _;
        let needle = format!("\"{}\":\"", key);
        let start = envelope
            .find(&needle)
            .unwrap_or_else(|| panic!("missing {key}"))
            + needle.len();
        let end = envelope[start..].find('"').expect("closing quote") + start;
        // JObj escapes `=` to `=`; reading it back restores the Base64 character first.
        let raw = envelope[start..end].replace(r"\u003d", "=");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(raw.as_bytes())
            .expect("base64");
        let mut text = String::new();
        flate2::read::GzDecoder::new(&bytes[..])
            .read_to_string(&mut text)
            .expect("gzip");
        text
    }

    #[test]
    fn the_envelope_follows_the_device_key_order_and_drops_empty_columns() {
        // The top-level key order of three real device records (11 / 10 / 9 keys; they differ only
        // in columns with nothing to say).
        let input = minimal_input();
        let report = build_report(&input, "rrid-1", "salt");
        let envelope = &report.envelope_json;
        let keys = [
            "uid",
            "run_data",
            "step_freq_json",
            "speed_json",
            "runFaceCheck",
            "uuid",
            "rrid",
            "fixed_point_json",
        ];
        let mut previous = 0;
        for key in keys {
            let at = envelope
                .find(&format!("\"{}\":", key))
                .unwrap_or_else(|| panic!("missing key {key}"));
            assert!(at >= previous, "key {key} is out of the device order");
            previous = at;
        }
        assert!(
            !envelope.contains("laps_json"),
            "an empty lap table leaves the key out"
        );
        assert!(
            envelope.contains("segment_json"),
            "segment_json is always present, empty string when the table is empty"
        );
        assert!(
            !envelope.contains("extension_json"),
            "the client never fills extension_json"
        );
    }

    #[test]
    fn the_envelope_writes_the_literal_zero_as_the_rrid_plaintext() {
        let input = minimal_input();
        let report = build_report(&input, "rrid-1", "salt");
        assert_eq!(envelope_column(&report.envelope_json, "rrid"), "0");
        assert_eq!(envelope_column(&report.envelope_json, "uuid"), input.uuid);
        assert_eq!(envelope_column(&report.envelope_json, "runFaceCheck"), "");
    }

    #[test]
    fn use_mobility_tools_counts_two_of_four_versus_four_of_four() {
        let mut input = minimal_input();
        input.unqualified_rate = 50;
        input.speed_top = 5.0;
        input.run_duration_millis = Some(120_000);
        input.stop_millis = input.start_millis + 120_000;

        // Two of four segments run at 5 m/s, i.e. 3.33 min/km, faster than the 5 min/km top.
        // 2/4 truncates to 0 percent, which is below the configured 50.
        input.samples = four_segment_run(2);
        input.distance_meters = 360.0;
        let report = build_report(&input, "rrid", "salt");
        assert_eq!(report.use_mobility_tools, 0);
        assert!(report.segments_json.contains("\"state\":256"));

        // All four unqualified: 4/4 is 100 percent and reaches the rate, so status flips to 1.
        input.samples = four_segment_run(4);
        input.distance_meters = 600.0;
        let report = build_report(&input, "rrid", "salt");
        assert_eq!(report.use_mobility_tools, 1);
        assert!(report.body_json.contains("\"status\":1"));
        assert!(report
            .sign_fields
            .contains(&("status".to_string(), "1".to_string())));
    }

    /// Four 30 s segments. The first `unqualified` segments run at 5 m/s (3.33 min/km, faster than
    /// a 5 min/km `speedTop`); the rest walk at 1 m/s (16.67 min/km).
    fn four_segment_run(unqualified: usize) -> Vec<ReportSample> {
        let mut samples = Vec::new();
        let mut travelled = 0.0;
        for segment in 0..4 {
            let speed = if segment < unqualified { 5.0 } else { 1.0 };
            for step in 0..=15 {
                if !(segment == 0 && step == 0) {
                    travelled += speed * 2.0;
                }
                let seconds = segment as f64 * 30.0 + step as f64 * 2.0;
                samples.push(ReportSample {
                    lat: 30.5 + travelled / 111_320.0,
                    lng: 114.3,
                    timestamp_millis: 1_730_999_000_000 + (seconds * 1000.0) as i64,
                    accuracy_meters: Some(8.0),
                    altitude_meters: Some(10.0),
                    satellites: 12,
                    row_type: TYPE_VALID,
                    starts_new_segment: false,
                    loc_type: LOCATION_TYPE_GPS,
                    row_state: 1,
                    step_distance: 0.0,
                });
            }
        }
        samples
    }
}
