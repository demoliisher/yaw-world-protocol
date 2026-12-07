//! The signed field set, the 45-key body, the envelope and the object key.
//!
//! Ported from `app/src/main/java/gh/shizkmoon/yawworld/data/run/upload/RunReportBuilder.kt`
//! (`signFields`, `bodyOf`, `fivePointContainer`, `envelope`, `objectKey`, `totalAscent`,
//! `caloriesByTenSecondSegments`, `avgPower`, `paceMinutesPerKm`, `storedSpeed`) and
//! `.../upload/RunUploadSigner.kt`.

use std::collections::HashMap;
use std::io::Write;

use base64::Engine;

use super::json::{JObj, JVal};
use super::rows::GeoPoint;
use super::{
    bd_a_of, ceil2, decimal_round_half_up, format_object_hour, median3, ReportInput,
    ERROR_CODE_UNCHECKED, OBJECT_PREFIX,
};

/// One checkpoint of the run rule. `PointJsonEntity`'s inner `FivePoint` in the official client.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FivePoint {
    pub id: i64,
    pub name: String,
    pub gcj02_lat: f64,
    pub gcj02_lng: f64,
    #[serde(default)]
    pub is_fixed: bool,
    #[serde(default)]
    pub passed: bool,
    #[serde(default)]
    pub position: i64,
}

impl FivePoint {
    fn point(&self) -> GeoPoint {
        GeoPoint {
            latitude: self.gcj02_lat,
            longitude: self.gcj02_lng,
        }
    }
}

/// One fence ring as the caller sends it (`RunFence`): the GCJ-02 boundary plus the bare pair
/// the server itself delivered, kept so the blob quotes the server's numbers instead of a
/// re-conversion of them.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FenceDoc {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    pub points: Vec<GeoPoint>,
    #[serde(default)]
    pub bare_points: Vec<GeoPoint>,
}

/// `RunGeoFences.json`: `SportRecord.geoFencesJson`, the blob the official app posts back with
/// `save/record` — `[{distance, id, name, points[{glat, glng, lat, lng}]}]` in declaration
/// order, every vertex carrying both datums (`glat/glng` GCJ-02, `lat/lng` the bare pair).
/// A vertex that arrived with only the GCJ pair gets its `lat/lng` backfilled from
/// `gcj02ToBd09`; the server re-reads this field when it checks the run.
pub fn fences_blob(fences: &[FenceDoc]) -> String {
    if fences.is_empty() {
        return String::new();
    }
    let rows: Vec<String> = fences
        .iter()
        .map(|fence| {
            let mut points = Vec::with_capacity(fence.points.len());
            for (index, gcj) in fence.points.iter().enumerate() {
                // The bare pair wins when it is a usable BD-09 coordinate, the way the client
                // took the server's own numbers; a backfill is for a ring received GCJ-only.
                let bare = fence
                    .bare_points
                    .get(index)
                    .copied()
                    .filter(|bare| bare.latitude.is_finite() && bare.longitude.is_finite())
                    .unwrap_or_else(|| gcj.to_bd09());
                let mut row = JObj::new();
                row.put("glat", JVal::F64(gcj.latitude))
                    .put("glng", JVal::F64(gcj.longitude))
                    .put("lat", JVal::F64(bare.latitude))
                    .put("lng", JVal::F64(bare.longitude));
                points.push(row.to_json());
            }
            let mut fence_row = JObj::new();
            // `GeoFencesBean.distance`: the official client only reads it to sort and never
            // sets it, so it stays the field default of 0.
            fence_row
                .put("distance", JVal::F64(0.0))
                .put("id", JVal::Int(fence.id))
                .put("name", JVal::Str(fence.name.clone()))
                .put("points", JVal::Raw(format!("[{}]", points.join(","))));
            fence_row.to_json()
        })
        .collect();
    // Gson's `JsonArray.toString()` separators are bare commas: the blob is stored in the
    // record and posted back, and the official client wrote it with Gson.
    format!("[{}]", rows.join(","))
}

/// `paceMinutesPerKm`: whole-run pace in minutes per kilometre, unrounded.
pub fn pace_minutes_per_km(distance_meters: f64, duration_seconds: i64) -> f64 {
    if distance_meters <= 0.0 || duration_seconds <= 0 {
        return 0.0;
    }
    let metres = ceil2(distance_meters);
    if metres <= 0.0 {
        return 0.0;
    }
    (duration_seconds as f64 / metres) * 50.0 / 3.0
}

/// `storedSpeed`: the pace rounded to two decimals, then truncated to metre-pace units.
pub fn stored_speed(distance_meters: f64, duration_seconds: i64) -> i64 {
    let pace = pace_minutes_per_km(distance_meters, duration_seconds);
    if pace <= 0.0 {
        return 0;
    }
    (decimal_round_half_up(pace, 2) * 1000.0) as i64
}

/// `weightOf`: the profile weight, else the official 67/54 kg fallback. Thin alias over
/// [`crate::data::calorie::weight_of`], the one implementation (this used to be a second copy).
pub fn weight_of(profile_weight_kg: f64, male: bool) -> f64 {
    crate::data::calorie::weight_of(profile_weight_kg, male)
}

/// `avgPower`: `(weight * 1.1 * 60 / pace / 3.6)` on the **unrounded** pace, truncated.
pub fn avg_power(input: &ReportInput, duration: i64) -> i32 {
    let pace = pace_minutes_per_km(input.distance_meters, duration);
    if pace <= 0.0 {
        return 0;
    }
    let weight = weight_of(input.weight_kg, input.male);
    (((weight * 1.1 * 60.0) / pace) / 3.6) as i32
}

/// `avgStepFreq`: `Math.round(stepsNum * 60.0f / duration.toFloat())`, all in the float domain.
pub fn avg_step_freq(steps_num: i32, duration: i64) -> i32 {
    if duration <= 0 {
        return 0;
    }
    ((steps_num as f32) * 60.0f32 / duration as f32).round() as i32
}

/// `totalAscent`: the median-3 envelope of the row altitudes, `(int) max(0, max - min)`.
pub fn total_ascent(input: &ReportInput) -> i32 {
    let samples = &input.samples;
    if samples.len() < 2 {
        return 0;
    }
    let altitudes: Vec<f64> = samples.iter().map(bd_a_of).collect();
    let envelope: Vec<f64> = (0..altitudes.len())
        .map(|index| {
            let previous = if index == 0 {
                altitudes[index]
            } else {
                altitudes[index - 1]
            };
            let next = if index + 1 == altitudes.len() {
                altitudes[index]
            } else {
                altitudes[index + 1]
            };
            median3(previous, altitudes[index], next)
        })
        .collect();
    let max = envelope.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let min = envelope.iter().copied().fold(f64::INFINITY, f64::min);
    (max - min).max(0.0) as i32
}

/// `caloriesByTenSecondSegments`: the packet's calorie figure. Thin alias over
/// [`crate::data::calorie::calories_by_ten_second_segments`], the one implementation of the MET /
/// kilocalorie arithmetic (this used to be a verbatim second copy).
pub fn calorie_of(
    distances: &[f64],
    duration_seconds: i64,
    profile_weight_kg: f64,
    male: bool,
) -> i32 {
    crate::data::calorie::calories_by_ten_second_segments(
        distances,
        duration_seconds.max(0) as u64,
        profile_weight_kg,
        male,
    ) as i32
}

/// The 31 non-null `UploadSignEntity` fields, stringified, in declaration order.
#[allow(clippy::too_many_arguments)]
pub fn sign_fields(
    input: &ReportInput,
    distance: i32,
    duration: i64,
    steps_num: i32,
    avg_step_freq: i32,
    speed_stored: i64,
    ascent: i32,
    calorie: i32,
    use_mobility_tools: i32,
) -> Vec<(String, String)> {
    let mut fields: Vec<(String, String)> = Vec::with_capacity(31);
    let mut push = |key: &str, value: String| fields.push((key.to_string(), value));
    push("address", input.address.clone());
    push("avgPower", avg_power(input, duration).to_string());
    push("avgStepFreq", avg_step_freq.to_string());
    push("calorie", calorie.to_string());
    push("complete", input.complete.to_string());
    push("errorCode", ERROR_CODE_UNCHECKED.to_string());
    push("faceCheck", "0".to_string());
    push("geeToken", String::new());
    push("getPrize", "false".to_string());
    push("goalId", input.goal_id.to_string());
    push("policy", input.policy.to_string());
    push("selDistance", input.sel_distance.to_string());
    push("selRunTime", input.sel_run_time.to_string());
    push("selectedUnid", input.unid.to_string());
    push("speed", speed_stored.to_string());
    push("sportType", input.sport_type.to_string());
    push("startTime", input.start_millis.to_string());
    push(
        "status",
        super::segments::status_of(use_mobility_tools).to_string(),
    );
    push("stopTime", input.stop_millis.to_string());
    push("themeId", input.theme_id.to_string());
    push("totalAscent", ascent.to_string());
    push("totalDis", distance.to_string());
    push("totalSteps", steps_num.to_string());
    push("totalTime", duration.to_string());
    push("uid", input.uid.to_string());
    push("unCompleteReason", input.un_complete_reason.to_string());
    push("unauthorized", input.unauthorized.to_string());
    push("useMobilityTools", use_mobility_tools.to_string());
    push("uuid", input.uuid.clone());
    push("validDis", distance.to_string());
    push("validTime", duration.to_string());
    fields
}

/// `RunUploadSigner.originalSign`: natural key order, `k=v&…`, no salt.
pub fn original_sign(fields: &[(String, String)]) -> String {
    let joined = join_fields(fields, false);
    super::md5_hex(joined.as_bytes())
}

/// `RunUploadSigner.signature`: case-insensitive key order, salt appended verbatim.
pub fn signature(fields: &[(String, String)], salt5: &str) -> String {
    let mut joined = join_fields(fields, true);
    joined.push_str(salt5);
    super::md5_hex(joined.as_bytes())
}

/// `String.CASE_INSENSITIVE_ORDER` / natural order, then `k=v` joined by `&`. A key named
/// `signature` (any case) and any null value are dropped before either digest.
fn join_fields(fields: &[(String, String)], ignore_case: bool) -> String {
    let mut kept: Vec<&(String, String)> = fields
        .iter()
        .filter(|(key, _)| !key.eq_ignore_ascii_case("signature"))
        .collect();
    if ignore_case {
        kept.sort_by(|(left, _), (right, _)| case_insensitive_order(left, right));
    } else {
        kept.sort_by(|(left, _), (right, _)| left.cmp(right));
    }
    kept.iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<String>>()
        .join("&")
}

/// `String.CASE_INSENSITIVE_ORDER`: uppercase first, then lowercase, then length.
fn case_insensitive_order(left: &str, right: &str) -> std::cmp::Ordering {
    let left_chars: Vec<char> = left.chars().collect();
    let right_chars: Vec<char> = right.chars().collect();
    for index in 0..left_chars.len().min(right_chars.len()) {
        let (mut a, mut b) = (left_chars[index], right_chars[index]);
        if a != b {
            a = to_upper(a);
            b = to_upper(b);
            if a != b {
                a = to_lower(a);
                b = to_lower(b);
                if a != b {
                    return (a as u32).cmp(&(b as u32));
                }
            }
        }
    }
    left_chars.len().cmp(&right_chars.len())
}

fn to_upper(c: char) -> char {
    c.to_ascii_uppercase()
}

fn to_lower(c: char) -> char {
    c.to_ascii_lowercase()
}

/// `PointJsonEntity` with its `fivePointJson` holding the Gson text of the checkpoint list.
pub fn five_point_container(input: &ReportInput) -> String {
    // The fence blob: a caller that holds the server's own stored blob keeps sending
    // `geoFencesJson` (quoting the server's numbers beats re-converting them); one that has the
    // rings sends them as `fences` and the blob is built here.
    let geo_fences_json = if input.fences.is_empty() {
        input.geo_fences_json.clone()
    } else {
        fences_blob(&input.fences)
    };
    let mut container = JObj::new();
    container
        .put("fivePointJson", JVal::Str(five_points_json(input)))
        .put(
            "freedomShowFence",
            JVal::Bool(input.freedom_electronic_fence),
        )
        .put("geoFencesJson", JVal::Str(geo_fences_json))
        .put("runAreaId", JVal::Int(input.run_area_id))
        .put("useZip", JVal::Bool(false));
    container.to_json()
}

fn five_points_json(input: &ReportInput) -> String {
    let rows: Vec<JObj> = input
        .five_points
        .iter()
        .map(|point| {
            let bd09 = point.point().to_bd09();
            // Keys in dictionary order and coordinates at the six decimals the location SDK
            // hands out, which is what every archived checkpoint row carries.
            let mut row = JObj::new();
            row.put("flag", JVal::Int(input.flag_millis()))
                .put("glat", JVal::F64(round6(point.gcj02_lat)))
                .put("glon", JVal::F64(round6(point.gcj02_lng)))
                .put("id", JVal::Int(point.id))
                .put("isFixed", JVal::Int(i64::from(point.is_fixed)))
                .put("isPass", JVal::Bool(point.passed))
                .put("lat", JVal::F64(round6(bd09.latitude)))
                .put("lon", JVal::F64(round6(bd09.longitude)))
                .put("pointName", JVal::Str(point.name.clone()))
                .put("position", JVal::Int(point.position))
                .put("state", JVal::Int(0));
            row
        })
        .collect();
    // `joinToString(", ")`: the client's own separator, spaces included.
    let parts: Vec<String> = rows.iter().map(JObj::to_json).collect();
    format!("[{}]", parts.join(", "))
}

/// `UploadFormatEntity` in its own field order: 45 keys, `segmentJson` empty by design.
#[allow(clippy::too_many_arguments)]
pub fn body_of(
    input: &ReportInput,
    distance: i32,
    duration: i64,
    steps_num: i32,
    avg_step_freq: i32,
    speed_stored: i64,
    ascent: i32,
    calorie: i32,
    original_sign: &str,
    signature: &str,
    use_mobility_tools: i32,
    five_point_json: &str,
) -> JObj {
    let mut body = JObj::new();
    body.put("address", JVal::Str(input.address.clone()))
        .put("allLocJson", JVal::Str(String::new()))
        .put("avgPower", JVal::Int(avg_power(input, duration) as i64))
        .put("avgStepFreq", JVal::Int(avg_step_freq as i64))
        .put("calorie", JVal::Int(calorie as i64))
        .put("complete", JVal::Bool(input.complete))
        .put("errorCode", JVal::Int(ERROR_CODE_UNCHECKED as i64))
        .put("faceCheck", JVal::Int(0))
        .put("fivePointJson", JVal::Str(five_point_json.to_string()))
        .put("geeToken", JVal::Str(String::new()))
        .put("getPrize", JVal::Bool(false))
        .put("goalId", JVal::Int(input.goal_id))
        .put("isUpload", JVal::Bool(false))
        .put("latitude", JVal::F64(0.0))
        .put("longitude", JVal::F64(0.0))
        .put("maxRunTime", JVal::Int(0))
        .put("minSteps", JVal::Int(0))
        .put("more", JVal::Bool(true))
        .put("originalSign", JVal::Str(original_sign.to_string()))
        .put("policy", JVal::Int(input.policy as i64))
        .put("roomId", JVal::Int(input.room_id))
        .put("selDistance", JVal::Int(input.sel_distance as i64))
        .put("selRunTime", JVal::Int(input.sel_run_time as i64))
        .put("selectedUnid", JVal::Int(input.unid as i64))
        // The official real-time path clears this field unconditionally; segments travel in the
        // envelope's `segment_json`.
        .put("segmentJson", JVal::Str(String::new()))
        .put("signature", JVal::Str(signature.to_string()))
        .put("speed", JVal::Int(speed_stored))
        .put("speedPerTenSec", JVal::Raw("[]".to_string()))
        .put("sportType", JVal::Int(input.sport_type as i64))
        .put("startTime", JVal::Int(input.start_millis))
        .put(
            "status",
            JVal::Int(super::segments::status_of(use_mobility_tools) as i64),
        )
        .put("stepsPerTenSec", JVal::Raw("[]".to_string()))
        .put("stopTime", JVal::Int(input.stop_millis))
        .put("themeId", JVal::Int(input.theme_id))
        .put("totalAscent", JVal::Int(ascent as i64))
        .put("totalDis", JVal::Int(distance as i64))
        .put("totalSteps", JVal::Int(steps_num as i64))
        .put("totalTime", JVal::Int(duration))
        .put("uid", JVal::Int(input.uid as i64))
        .put(
            "unCompleteReason",
            JVal::Int(input.un_complete_reason as i64),
        )
        .put("unauthorized", JVal::Int(input.unauthorized as i64))
        .put("useMobilityTools", JVal::Int(use_mobility_tools as i64))
        .put("uuid", JVal::Str(input.uuid.clone()))
        .put("validDis", JVal::Int(distance as i64))
        .put("validTime", JVal::Int(duration));
    body
}

/// `objectKey`: `run_data/<yyyyMMddHH of startTime>/<uuid>.json`.
pub fn object_key(input: &ReportInput) -> String {
    format!(
        "{}/{}/{}.json",
        OBJECT_PREFIX,
        format_object_hour(input.start_millis),
        input.uuid
    )
}

/// The OBS object: one gzip+Base64 column per key, in the order a real object carries them.
///
/// The order is the official client's `HashMap` iteration order, which three recordings reproduce
/// to the key: `uid, run_data, step_freq_json, [extension_json], speed_json, runFaceCheck,
/// [laps_json], uuid, rrid, segment_json, fixed_point_json`. A column the client never filled is
/// absent from the object rather than present and empty, which is why an incomplete record has no
/// `laps_json` and a record without an extension has no `extension_json`; `runFaceCheck` is the one
/// key the client always puts, empty when there is nothing to check.
///
/// `rrid` is the literal `"0"`: at upload time the record has no server id yet, so that is what the
/// device stores in its own copy of the object.
pub fn envelope_of(
    input: &ReportInput,
    _rrid: &str,
    loc_json: &str,
    five_point_json: &str,
    steps_json: &str,
    speeds_json: &str,
    segments_json: &str,
    laps_json: &str,
) -> String {
    let mut envelope = JObj::new();
    let mut put = |key: &str, plaintext: &str| {
        envelope.put(key, JVal::Str(gzip_base64(plaintext)));
    };
    put("uid", &input.uid.to_string());
    put("run_data", loc_json);
    put("step_freq_json", steps_json);
    put("speed_json", speeds_json);
    put("runFaceCheck", "");
    if !laps_json.is_empty() {
        put("laps_json", laps_json);
    }
    put("uuid", &input.uuid);
    put("rrid", "0");
    // `segment_json` is always present: all three real device records carry the key, and the
    // official empty-table branch writes an empty string (`CreditRunPIml.java:201-205`) rather
    // than dropping the key. Only `extension_json` and an empty-lap `laps_json` are absent.
    put("segment_json", segments_json);
    put("fixed_point_json", five_point_json);
    envelope.to_json()
}

/// Six decimals, the resolution the location SDK stores a checkpoint coordinate at.
fn round6(value: f64) -> f64 {
    (value * 1_000_000.0).round() / 1_000_000.0
}

/// `gzipBase64`: gzip the UTF-8 bytes, then Base64 with padding and no line breaks.
fn gzip_base64(text: &str) -> String {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder
        .write_all(text.as_bytes())
        .expect("Vec write does not fail");
    let bytes = encoder.finish().expect("Vec write does not fail");
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// The sign field order as a map, for callers that want to look one value up.
pub fn sign_field_map(fields: &[(String, String)]) -> HashMap<&str, &str> {
    fields
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect()
}

#[cfg(test)]
mod fence_tests {
    use super::*;

    /// A ring that arrived with the server's bare pair quotes those numbers; a GCJ-only ring
    /// gets its `lat/lng` backfilled from the transform; no rings is the empty blob.
    #[test]
    fn the_fence_blob_quotes_the_bare_pair_and_backfills_the_gap() {
        let bare = GeoPoint { latitude: 22.4, longitude: 113.4 }.to_bd09();
        let fences = vec![
            FenceDoc {
                id: 7,
                name: "A".to_string(),
                points: vec![GeoPoint { latitude: 22.4, longitude: 113.4 }],
                bare_points: vec![bare],
            },
            FenceDoc {
                id: 8,
                name: "B".to_string(),
                points: vec![GeoPoint { latitude: 22.41, longitude: 113.41 }],
                bare_points: Vec::new(),
            },
        ];
        let blob = fences_blob(&fences);
        let rows: serde_json::Value = serde_json::from_str(&blob).unwrap();
        assert_eq!(rows[0]["distance"], 0.0);
        assert_eq!(rows[0]["id"], 7);
        assert_eq!(rows[0]["name"], "A");
        assert_eq!(rows[0]["points"][0]["glat"], 22.4);
        assert_eq!(rows[0]["points"][0]["glng"], 113.4);
        assert_eq!(rows[0]["points"][0]["lat"], bare.latitude, "the server's own numbers win");
        assert_eq!(rows[1]["points"][0]["lat"], GeoPoint { latitude: 22.41, longitude: 113.41 }.to_bd09().latitude);
        assert_eq!(fences_blob(&[]), "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> Vec<(String, String)> {
        vec![
            ("address".to_string(), "广东省深圳市".to_string()),
            ("avgPower".to_string(), "174".to_string()),
            ("uuid".to_string(), "abc".to_string()),
            ("selDistance".to_string(), "2000".to_string()),
            ("selectedUnid".to_string(), "12".to_string()),
            ("selRunTime".to_string(), "0".to_string()),
        ]
    }

    #[test]
    fn natural_order_sorts_by_code_unit() {
        let joined = join_fields(&fields(), false);
        assert_eq!(
            joined,
            "address=广东省深圳市&avgPower=174&selDistance=2000&selRunTime=0&selectedUnid=12&uuid=abc"
        );
    }

    #[test]
    fn case_insensitive_order_uppercases_before_comparing() {
        let joined = join_fields(&fields(), true);
        assert_eq!(
            joined,
            "address=广东省深圳市&avgPower=174&selDistance=2000&selectedUnid=12&selRunTime=0&uuid=abc"
        );
    }

    #[test]
    fn the_signature_key_is_dropped_before_hashing() {
        let mut with_signature = fields();
        with_signature.push(("signature".to_string(), "deadbeef".to_string()));
        with_signature.push(("Signature".to_string(), "deadbeef".to_string()));
        assert_eq!(
            join_fields(&with_signature, false),
            join_fields(&fields(), false)
        );
    }

    #[test]
    fn signs_are_md5_hex_of_the_joined_fields() {
        let fields = vec![
            ("b".to_string(), "2".to_string()),
            ("a".to_string(), "1".to_string()),
        ];
        assert_eq!(original_sign(&fields), md5_of("a=1&b=2"));
        assert_eq!(signature(&fields, "salt"), md5_of("a=1&b=2salt"));
    }

    fn md5_of(text: &str) -> String {
        super::super::md5_hex(text.as_bytes())
    }

    #[test]
    fn calorie_of_delegates_to_the_data_layer_arithmetic() {
        // The packet's calorie is the `data::calorie` accumulator behind an `i32` alias; this pins
        // the wiring and the `i64 → i32` cast only. The arithmetic itself is pinned in
        // `core/src/data/calorie.rs`.
        let distances = vec![30.0, 30.0, 30.0];
        assert_eq!(
            calorie_of(&distances, 25, 0.0, true),
            crate::data::calorie::calories_by_ten_second_segments(&distances, 25, 0.0, true) as i32
        );
        assert_eq!(calorie_of(&[], 25, 0.0, true), 0);
        assert_eq!(calorie_of(&distances, 5, 0.0, true), 0);
    }

    #[test]
    fn stored_speed_rounds_the_pace_before_truncating() {
        assert_eq!(stored_speed(6168.0, 2609), 7050);
        assert_eq!(stored_speed(0.0, 100), 0);
    }

    #[test]
    fn pace_ceils_metres_to_the_centimetre() {
        assert_eq!(
            pace_minutes_per_km(6168.0, 2609),
            (2609.0 / 6168.0) * 50.0 / 3.0
        );
        assert!(pace_minutes_per_km(6168.004, 600) < pace_minutes_per_km(6168.0, 600));
    }
}
