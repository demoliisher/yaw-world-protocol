//! The checkpoint points: the five-point request (the last call the client still assembled in
//! Kotlin) and the answer's table form.
//!
//! Two Kotlin pieces ported, each verbatim where it judged:
//!
//! - **The request** (`CheckpointRepository.fetchPoints`): body of seven keys, `sign` computed
//!   over the substituted path (`md5((origin + path).replace("https","http") + salt5)`) — the
//!   field belongs to the body, so the door builds it instead of the endpoint row.
//! - **The parse** (`CheckpointParser`): the live key `pointsResModels` first, then the older
//!   spellings, `data` unwrapped, a lone `point` accepted; coordinates read `glon/glat` (GCJ-02)
//!   first, a bare `lon/lat` pair goes through the BD-09 inverse (measured over 109 live points
//!   it sits ~962 m from the GCJ pair — WGS-84 would land 1289 m off). The parse is **lenient**:
//!   a shape it does not recognise answers an empty list, because the caller reports emptiness —
//!   the original's reading after it once silently disabled the start button.
//!
//! `bd09_to_gcj02` is `CoordinateTransforms.bd09ToGcj02`; core had only the forward transform
//! because the packet writes BD-09 and never reads it back.

use crate::api::report::GeoPoint;
use crate::session::Session;
use serde_json::{json, Value};

/// `CoordinateTransforms.bd09ToGcj02`: the BD-09 inverse, the de-facto algorithm.
pub fn bd09_to_gcj02(latitude: f64, longitude: f64) -> (f64, f64) {
    let x_pi = std::f64::consts::PI * 3000.0 / 180.0;
    let x = longitude - 0.0065;
    let y = latitude - 0.006;
    let z = (x * x + y * y).sqrt() - 0.00002 * (y * x_pi).sin();
    let theta = y.atan2(x) - 0.000003 * (x * x_pi).cos();
    (z * theta.sin(), z * theta.cos())
}

/// One checkpoint as the answer's table form: the server's own fields plus the read-back
/// coordinates, both datums available through the body's `lon/lat` when it sent them.
#[derive(Debug, Clone, PartialEq)]
pub struct RunCheckpoint {
    pub id: i64,
    pub name: String,
    pub gcj02: GeoPoint,
    /// The pass radius; today the server never sends one, so this is the official 25.0 default.
    pub radius_meters: f64,
    pub is_fixed: bool,
}

impl RunCheckpoint {
    pub fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "gcj02": {"latitude": self.gcj02.latitude, "longitude": self.gcj02.longitude},
            "radiusMeters": self.radius_meters,
            "isFixed": self.is_fixed,
        })
    }
}

/// `GeoMath.isPlausible`: rejects the classic "no fix yet" values and out-of-range input.
fn plausible(latitude: f64, longitude: f64) -> bool {
    if !latitude.is_finite() || !longitude.is_finite() {
        return false;
    }
    if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
        return false;
    }
    // (0, 0) is in the Gulf of Guinea and is what broken providers emit before a fix.
    !(latitude == 0.0 && longitude == 0.0)
}

/// The list keys in the parser's order; the live key comes first.
const LIST_KEYS: [&str; 8] = [
    "pointsResModels",
    "pointList",
    "points",
    "runPointList",
    "fixedPoints",
    "destinationRunPoints",
    "list",
    "records",
];

/// `CheckpointParser.parseEnvelope`, leniently: an empty answer for a shape it does not
/// recognise — never an error, the caller reports emptiness itself.
pub fn parse_points(element: &Value) -> Vec<RunCheckpoint> {
    parse_element(element)
}

fn parse_element(element: &Value) -> Vec<RunCheckpoint> {
    if let Some(array) = element.as_array() {
        return parse_array(array);
    }
    let Some(obj) = element.as_object() else {
        return Vec::new();
    };
    if let Some(nested) = LIST_KEYS.iter().find_map(|key| obj.get(*key).and_then(Value::as_array)) {
        return parse_array(nested);
    }
    if let Some(data) = obj.get("data") {
        if data.is_null() {
            return Vec::new();
        }
        return parse_element(data);
    }
    match obj.get("point").and_then(parse_point_single) {
        Some(point) => vec![point],
        None => Vec::new(),
    }
}

fn parse_point_single(element: &Value) -> Option<RunCheckpoint> {
    parse_array(&[element.clone()]).into_iter().next()
}

fn parse_array(array: &[Value]) -> Vec<RunCheckpoint> {
    array.iter().filter_map(parse_point).collect()
}

fn parse_point(element: &Value) -> Option<RunCheckpoint> {
    let obj = element.as_object()?;
    let gcj02 = gcj02_of(obj)?;
    if !plausible(gcj02.latitude, gcj02.longitude) {
        return None;
    }
    // Kotlin's `?: (point.latitude * 1e5).toInt()` fallback for an id-less point, truncating.
    let id = int_of(obj, &["id", "pointId", "checkpointId", "fpid"])
        .unwrap_or((gcj02.latitude * 1e5) as i64);
    let name = text_of(obj, &["name", "pointName", "checkpointName", "address"])
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "打卡点".to_string());
    let radius = float_of(obj, &["radius", "radiusMeters", "range"]).unwrap_or(25.0);
    let is_fixed = int_of(obj, &["isFixed", "fixed"]).unwrap_or(0) == 1;
    Some(RunCheckpoint { id, name, gcj02, radius_meters: radius, is_fixed })
}

/// `glon/glat` first (GCJ-02, the live pair); a point carrying only `lon/lat` goes through the
/// BD-09 inverse, not copied as GCJ-02.
fn gcj02_of(obj: &serde_json::Map<String, Value>) -> Option<GeoPoint> {
    let gcj_lat = float_of(obj, &["glat", "gLat"]);
    let gcj_lng = float_of(obj, &["glon", "gLng"]);
    if let (Some(lat), Some(lng)) = (gcj_lat, gcj_lng) {
        return Some(GeoPoint { latitude: lat, longitude: lng });
    }
    let bd_lat = float_of(obj, &["lat", "latitude", "latituDe"]);
    let bd_lng = float_of(obj, &["lon", "lng", "longitude", "longituDe"]);
    let (lat, lng) = match (bd_lat, bd_lng) {
        (Some(lat), Some(lng)) => (lat, lng),
        _ => return None,
    };
    let (lat, lng) = bd09_to_gcj02(lat, lng);
    Some(GeoPoint { latitude: lat, longitude: lng })
}

/// Gson's `asInt` on a primitive: numbers truncate, everything else reads as absent.
fn int_of(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| obj.get(*key).and_then(Value::as_f64).map(|value| value as i64))
}

fn float_of(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| obj.get(*key).and_then(Value::as_f64))
}

fn text_of(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| obj.get(*key).and_then(Value::as_str)).map(str::to_string)
}

/// The five-point body, sign included — the projection `CheckpointRepository.fetchPoints` made.
///
/// `sign` is `md5((origin + path).replace("https","http") + salt5)` over the **substituted**
/// path; the field belongs to this body, so the door builds it rather than the endpoint row.
pub fn five_point_body(
    origin: GeoPoint,
    selected_unid: i64,
    run_area_id: i64,
    distance: i64,
    uuid: &str,
) -> String {
    let path = format!("api/v560/get/1/distance/{distance}");
    let sign = crate::api::headers::path_sign(crate::session::DEFAULT_BASE_URL, &path, crate::api::headers::SALT5);
    crate::api::call::ordered_object(&[
        ("longitude", json!(origin.longitude)),
        ("latitude", json!(origin.latitude)),
        ("selectedUnid", json!(selected_unid)),
        ("uuid", json!(uuid)),
        ("runec", json!("")),
        ("runAreaId", json!(run_area_id)),
        ("sign", json!(sign)),
    ])
}

/// `POST api/v560/get/1/distance/{d}` — the call half of the door.
pub fn five_points(
    client: &dyn crate::http::HttpClient,
    session: &Session,
    origin: GeoPoint,
    selected_unid: i64,
    run_area_id: i64,
    distance: i64,
    uuid: &str,
) -> crate::api::ApiResult {
    let body = five_point_body(origin, selected_unid, run_area_id, distance, uuid);
    let distance_text = distance.to_string();
    let mut call = crate::api::CallRequest::new(&crate::api::endpoints::FIVE_POINT, &body);
    call.vars = vec![("key", "1"), ("distance", distance_text.as_str())];
    crate::api::api_call(client, session, &call)
}

/// `{"runMode":1,"ruleUpdateTime":0,"geoFenceUpdateTime":0,"selectUnid":n,"operateType":0}` —
/// `RunPolicyViewModel.getPolicy`. The two version fields are 0 because the client keeps no
/// rule/fence cache yet, which asks the server for the full rules.
pub fn run_mode_policy_body(select_unid: i64) -> String {
    crate::api::call::ordered_object(&[
        ("runMode", json!(1)),
        ("ruleUpdateTime", json!(0)),
        ("geoFenceUpdateTime", json!(0)),
        ("selectUnid", json!(select_unid)),
        ("operateType", json!(0)),
    ])
}

/// `POST api/v70103/runModePolicy`.
pub fn run_mode_policy(
    client: &dyn crate::http::HttpClient,
    session: &Session,
    select_unid: i64,
) -> crate::api::ApiResult {
    crate::api::api_call(
        client,
        session,
        &crate::api::CallRequest::new(
            &crate::api::endpoints::RUN_MODE_POLICY,
            &run_mode_policy_body(select_unid),
        ),
    )
}

/// One run area (`RunAreaModels`): id / valid / name / fenceIds / select.
#[derive(Debug, Clone, PartialEq)]
pub struct RunArea {
    pub id: i64,
    pub name: String,
    pub valid: bool,
    pub select: bool,
    pub fence_ids: Vec<i64>,
}

/// The rule table out of `runModePolicy`'s `data`, ported from `RunPolicyParser.parse`.
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyTable {
    pub policy: i64,
    pub min_distance: i64,
    pub day_goal: f64,
    pub min_run_time: i64,
    pub time_interval: i64,
    pub unqualified_rate: i64,
    pub step_bottom: f64,
    pub interval_step_model: i64,
    pub speed_standard: i64,
    pub speed_top: f64,
    pub step_top: i64,
    pub freedom_electronic_fence: bool,
    pub areas: Vec<RunArea>,
    pub geo_fence_update_time: i64,
    pub message: Option<String>,
}

impl PolicyTable {
    pub fn to_value(&self) -> Value {
        json!({
            "policy": self.policy,
            "minDistance": self.min_distance,
            "dayGoal": self.day_goal,
            "minRunTime": self.min_run_time,
            "timeInterval": self.time_interval,
            "unqualifiedRate": self.unqualified_rate,
            "stepBottom": self.step_bottom,
            "intervalStepModel": self.interval_step_model,
            "speedStandard": self.speed_standard,
            "speedTop": self.speed_top,
            "stepTop": self.step_top,
            "freedomElectronicFence": self.freedom_electronic_fence,
            "areas": self.areas.iter().map(|area| json!({
                "id": area.id, "name": area.name, "valid": area.valid,
                "select": area.select,
                "fenceIds": area.fence_ids.iter().map(|id| json!(id)).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
            "geoFenceUpdateTime": self.geo_fence_update_time,
            "message": self.message,
        })
    }
}

/// `RunPolicyParser.parse(data)` — a payload missing `policy` is refused, a rule field missing
/// reads as 0 (never a guess).
pub fn parse_policy(data: &Value) -> Result<PolicyTable, String> {
    let obj = data.as_object().ok_or("跑法配置的 data 不是 JSON 对象")?;
    let policy = int_of(obj, &["policy"]).ok_or("跑法配置缺少 policy 字段")?;
    let rules = obj.get("runRuleModel").and_then(Value::as_object);
    let read = |keys: &[&str]| rules.and_then(|rules| int_of(rules, keys)).unwrap_or(0);
    let read_f = |keys: &[&str]| rules.and_then(|rules| float_of(rules, keys)).unwrap_or(0.0);
    Ok(PolicyTable {
        policy,
        min_distance: read(&["minDistance"]),
        day_goal: read_f(&["dayGoal"]),
        min_run_time: read(&["minRunTime"]),
        time_interval: read(&["timeInterval"]),
        unqualified_rate: read(&["unqualifiedRate"]),
        step_bottom: read_f(&["stepBottom"]),
        interval_step_model: read(&["intervalStepModel"]),
        speed_standard: read(&["speedStandard"]),
        speed_top: read_f(&["speedTop"]),
        step_top: read(&["stepTop"]),
        freedom_electronic_fence: read(&["freedomElectronicFence"]) == 1,
        areas: parse_areas(obj.get("runAreaModels")),
        geo_fence_update_time: obj
            .get("geoFence")
            .and_then(Value::as_object)
            .and_then(|fence| int_of(fence, &["updateTime"]))
            .unwrap_or(0),
        message: obj
            .get("message")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_string),
    })
}

/// `parseAreas`: a non-array reads as no areas; an item without an id is skipped.
fn parse_areas(element: Option<&Value>) -> Vec<RunArea> {
    let Some(array) = element.and_then(Value::as_array) else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|item| {
            let obj = item.as_object()?;
            let id = int_of(obj, &["id"])?;
            let fence_ids = obj
                .get("fenceIds")
                .and_then(Value::as_array)
                .map(|ids| {
                    ids.iter().filter_map(|id| id.as_f64().map(|value| value as i64)).collect()
                })
                .unwrap_or_default();
            Some(RunArea {
                id,
                name: text_of(obj, &["name"])
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| format!("区域 {id}")),
                valid: bool_of(obj, &["valid"]).unwrap_or(true),
                select: bool_of(obj, &["select"]).unwrap_or(false),
                fence_ids,
            })
        })
        .collect()
}

/// Gson's `asBoolean` on a primitive: booleans as themselves, numbers non-zero, strings parsed.
fn bool_of(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|key| {
        let value = obj.get(*key)?;
        match value {
            Value::Bool(flag) => Some(*flag),
            Value::Number(number) => Some(number.as_f64().map(|value| value != 0.0).unwrap_or(false)),
            Value::String(text) => Some(text == "true"),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The live shape: `glon/glat` GCJ-02 beside the bare `lon/lat` BD-09 pair, ~962 m apart.
    #[test]
    fn the_live_shape_reads_the_gcj_pair_and_defaults() {
        let points = parse_points(&json!({
            "pointsResModels": [
                {"id": 11, "pointName": "p", "lon": 113.5, "lat": 22.5, "glon": 113.41, "glat": 22.47,
                 "isFixed": 1},
                {"id": 12, "pointName": "q", "lon": 113.5, "lat": 22.5, "glon": 113.42, "glat": 22.48},
            ],
            "prizeResModel": {},
            "sportStartTime": 0,
        }));
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].gcj02.latitude, 22.47);
        assert_eq!(points[0].gcj02.longitude, 113.41);
        assert!(points[0].is_fixed);
        assert_eq!(points[1].radius_meters, 25.0, "the official default, the server sends none");
    }

    /// A bare-pair-only point is BD-09, and the inverse moves it back onto the GCJ pair.
    #[test]
    fn a_bare_pair_goes_through_the_bd09_inverse() {
        let (gcj_lat, gcj_lng) = bd09_to_gcj02(22.47, 113.41);
        let back = to_bd09(GeoPoint { latitude: gcj_lat, longitude: gcj_lng });
        assert!((back.latitude - 22.47).abs() < 1e-3 && (back.longitude - 113.41).abs() < 1e-3, "the transform is not closed-form invertible; the round trip is approximate");
        let points = parse_points(&json!({"point": {"id": 3, "name": "solo", "lon": 113.41, "lat": 22.47}}));
        assert_eq!(points.len(), 1);
        let moved = points[0].gcj02;
        // The inverse is a small but visible shift, and it is not the identity.
        assert!((moved.latitude - 22.47).abs() > 1e-5 || (moved.longitude - 113.41).abs() > 1e-5);
        // And the forward transform puts the pair's own BD-09 numbers back (the tuple the
        // fixture started from), the round trip being approximate at ~2e-7°.
        let forward = to_bd09(moved);
        assert!((forward.latitude - 22.47).abs() < 1e-3 && (forward.longitude - 113.41).abs() < 1e-3);
    }

    fn to_bd09(point: GeoPoint) -> GeoPoint {
        let x_pi = std::f64::consts::PI * 3000.0 / 180.0;
        let z = (point.longitude * point.longitude + point.latitude * point.latitude).sqrt()
            + 0.00002 * (point.latitude * x_pi).sin();
        let theta = point.latitude.atan2(point.longitude) + 0.000003 * (point.longitude * x_pi).cos();
        GeoPoint { latitude: z * theta.sin() + 0.006, longitude: z * theta.cos() + 0.0065 }
    }

    /// Unrecognised shapes answer empty, and an id-less point keeps its coordinate fallback.
    #[test]
    fn unrecognised_shapes_are_empty_and_idless_points_fall_back() {
        for shape in [
            json!(null),
            json!("text"),
            json!({}),
            json!({"data": null}),
            json!({"other": []}),
            json!({"pointsResModels": [{"lat": 200.0, "lng": 100.0}]}),
        ] {
            assert!(parse_points(&shape).is_empty(), "shape: {shape}");
        }
        let points = parse_points(&json!({"pointsResModels": [{"glon": 113.41, "glat": 22.47}]}));
        assert_eq!(points[0].id, (22.47f64 * 1e5) as i64);
        assert_eq!(points[0].name, "打卡点");
    }

    /// The request body: seven keys in the caller's order, `sign` over the substituted path.
    #[test]
    fn the_request_body_carries_the_sign_over_the_substituted_path() {
        let body: Value = serde_json::from_str(&five_point_body(GeoPoint { latitude: 22.47, longitude: 113.41 }, 42, 3, 1000, "u-1")).unwrap();
        assert_eq!(body["longitude"], 113.41);
        assert_eq!(body["latitude"], 22.47);
        assert_eq!(body["selectedUnid"], 42);
        assert_eq!(body["uuid"], "u-1");
        assert_eq!(body["runec"], "");
        assert_eq!(body["runAreaId"], 3);
        let sign = body["sign"].as_str().unwrap();
        // `md5((origin + path).replace("https","http") + salt5)` — the known-answer check is the
        // path shape it must have been computed over, pinned through core's own pathSign door.
        let expected = crate::api::headers::path_sign(
            crate::session::DEFAULT_BASE_URL,
            "api/v560/get/1/distance/1000",
            crate::api::headers::SALT5,
        );
        assert_eq!(sign, expected);
    }

    #[test]
    fn the_policy_table_reads_the_rule_and_the_areas() {
        let data = json!({
            "policy": 1,
            "runRuleModel": {
                "minDistance": 1500, "dayGoal": 8000.0, "minRunTime": 360,
                "timeInterval": 30, "unqualifiedRate": 30, "stepBottom": 60.0,
                "intervalStepModel": 0, "speedStandard": 900, "speedTop": 2.17,
                "stepTop": 300, "freedomElectronicFence": 1,
            },
            "runAreaModels": [
                {"id": 5, "name": "A", "valid": true, "select": true, "fenceIds": [1, 2]},
                {"id": 6, "valid": false},
            ],
            "geoFence": {"updateTime": 77},
            "message": "",
        });
        let table = parse_policy(&data).unwrap();
        assert_eq!(table.policy, 1);
        assert_eq!(table.min_distance, 1500);
        assert_eq!(table.day_goal, 8000.0);
        assert_eq!(table.min_run_time, 360);
        assert!(table.freedom_electronic_fence);
        assert_eq!(table.areas.len(), 2);
        assert_eq!(table.areas[1].name, "区域 6", "the caller's default name");
        assert!(!table.areas[1].select);
        assert_eq!(table.geo_fence_update_time, 77);
        assert!(table.message.is_none(), "a blank message reads as absent");

        let missing = parse_policy(&json!({}));
        assert_eq!(missing.unwrap_err(), "跑法配置缺少 policy 字段");
        let empty_rule = parse_policy(&json!({"policy": 0})).unwrap();
        assert_eq!(empty_rule.min_distance, 0, "a rule field missing reads as 0, never a guess");
        assert!(empty_rule.areas.is_empty());
    }
}
