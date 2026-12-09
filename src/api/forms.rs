//! The read-side form tables: the record detail, the history list, and the semester card — the
//! three places the client mapped server documents into display fields by hand.
//!
//! Each table is one function: the server's own documents in, the display-shaped fields out.
//! The client keeps the wording (error sentences stay Kotlin's); these tables carry the facts
//! and the unit normalisation, which is where the drift risk lives:
//!
//! - `recordDetailForm`: the detail read's field map (`RunHistoryMapping.toDetail`), including
//!   the one unit change the live contract established — the detail's `speed` is **minutes per
//!   kilometre** (2026-11-30 实机验收), ×60 into seconds for the pace renderer;
//! - `historyForm`: the list read's field map (`toRecord`) **plus** the credited table over the
//!   same rows, so the page's badges and the mileage footer come from one document (the engine
//!   underneath is `data/credited.rs`, the one the `creditedTable` door already answers with);
//! - `semesterCard`: the semester card's derivations (`ProfileMapping` + `SemesterWindow`), the
//!   context resolution across `home/page` and `v41`, and the record-derived counts — the counts
//!   rule reads the same `validTime` windows the credited engine does, so one mod read feeds both.

use serde_json::{json, Value};

use crate::data::credited;

/// `totalTime` is seconds; values above 100 000 are treated as already being milliseconds.
fn seconds_to_millis(value: i64) -> i64 {
    if value > 100_000 {
        value
    } else {
        value * 1000
    }
}

/// `startTime` is epoch seconds; values above 1e11 are treated as already being millis.
fn epoch_to_millis(value: i64) -> i64 {
    if value > 100_000_000_000 {
        value
    } else {
        value * 1000
    }
}

fn int_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|key| obj.get(*key).and_then(Value::as_f64).map(|value| value as i64))
}

fn float_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| obj.get(*key).and_then(Value::as_f64))
}

fn text_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| obj.get(*key).and_then(Value::as_str))
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn bool_field(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<bool> {
    obj.get(keys[0]).and_then(Value::as_bool)
}

// ── recordDetailForm ─────────────────────────────────────────────────────────────────────────

/// `RunHistoryDetailBean` → the detail card's fields.
///
/// Returns `record: null` when the detail carries no start time — the caller renders nothing,
/// the same answer `toDetail`'s `null` was.
pub fn record_detail_form(detail: &Value) -> Value {
    let Some(obj) = detail.as_object() else {
        return json!({ "record": serde_json::Value::Null });
    };
    let start = int_field(obj, &["startTime"]).unwrap_or(0);
    if start <= 0 {
        return json!({ "record": serde_json::Value::Null });
    }
    let valid_dis = int_field(obj, &["validDis"]).unwrap_or(0);
    json!({
        "record": {
            "uuid": text_field(obj, &["uuid"]),
            "rrid": int_field(obj, &["rrid"]).unwrap_or(0),
            "startedAtMillis": epoch_to_millis(start),
            "distanceMeters": int_field(obj, &["totalDis"]).unwrap_or(0),
            "validDistanceMeters": valid_dis,
            "durationSeconds": int_field(obj, &["totalTime"]).unwrap_or(0),
            "calorieKcal": int_field(obj, &["calorie"]).unwrap_or(0),
            "totalSteps": int_field(obj, &["totalSteps"]).unwrap_or(0),
            "avgStepFreq": int_field(obj, &["avgStepFreq"]).unwrap_or(0),
            // The detail's `speed` is minutes per kilometre; ×60 into seconds for the renderer.
            "paceSecondsPerKm": float_field(obj, &["speed"]).unwrap_or(0.0) * 60.0,
            "statusInfo": text_field(obj, &["statusInfo"]),
            "appealStatus": int_field(obj, &["appealStatus"]).unwrap_or(0),
            "canAppeal": int_field(obj, &["canAppeal"]).unwrap_or(0) == 1,
            "cheat": int_field(obj, &["isCheat"]).unwrap_or(0) == 1,
            "totalAscentMeters": int_field(obj, &["totalAscent"]).unwrap_or(0),
            "averagePowerWatts": int_field(obj, &["avgPower"]).unwrap_or(0),
            "complete": bool_field(obj, &["complete"]).unwrap_or(false),
        }
    })
}

// ── historyForm ──────────────────────────────────────────────────────────────────────────────

/// One list row's mapped fields, before the day-cap engine assigns the credited value.
struct HistoryRowFields {
    id: String,
    started_at_millis: i64,
    distance_meters: i64,
    valid_distance_meters: i64,
    duration_millis: i64,
    complete: bool,
    rrid: Option<i64>,
    invalid: bool,
}

/// The server's own review verdict on a list row. `status` is `0` on every normal run and
/// non-zero once a review (the monthly patrol included) withdraws the run; `appealStatus == 4`
/// is 申诉未通过. 2026-12-08 live sample: `status=2, appealStatus=4` on the row the official page
/// badges 无效, alongside `complete=true` — the automatic flag alone does not carry it.
fn official_review_invalid(obj: &serde_json::Map<String, Value>) -> bool {
    int_field(obj, &["status"]).unwrap_or(0) != 0
        || int_field(obj, &["appealStatus"]).unwrap_or(0) == 4
}

fn history_row_fields(bean: &Value, rule: &credited::CreditedRule, zone_offset: i64) -> Option<HistoryRowFields> {
    let obj = bean.as_object()?;
    let start = int_field(obj, &["startTime"]).unwrap_or(0);
    if start <= 0 {
        return None;
    }
    let rrid = int_field(obj, &["rrid"]).unwrap_or(0);
    let uuid = text_field(obj, &["uuid"]);
    let id = uuid.clone().unwrap_or_else(|| format!("remote-{rrid}"));
    let total_dis = int_field(obj, &["totalDis"]).unwrap_or(0);
    // 单条判定里程；字段缺失（或服务端给 0）时退回 totalDis——线上的 validDis 恒有值，
    // 但一条缺字段的记录不该因此被当成「计入 0」。
    let valid_dis = int_field(obj, &["validDis"]).filter(|value| *value > 0).unwrap_or(total_dis);
    let complete = bool_field(obj, &["complete"]).unwrap_or(false);
    let start_millis = epoch_to_millis(start);
    let invalid = credited::invalid_run(complete, rule, start_millis, zone_offset)
        || official_review_invalid(obj);
    let _row = credited::Row {
        id: id.clone(),
        start_millis,
        distance_meters: valid_dis,
        invalid,
    };
    Some(HistoryRowFields {
        id,
        started_at_millis: start_millis,
        distance_meters: total_dis,
        valid_distance_meters: valid_dis,
        duration_millis: seconds_to_millis(int_field(obj, &["totalTime"]).unwrap_or(0)),
        complete,
        rrid: if rrid > 0 { Some(rrid) } else { None },
        invalid,
    })
}

/// The row's document, credited value assigned by [`of_days`].
fn history_row_value(fields: &HistoryRowFields, credited_value: i64) -> Value {
    json!({
        "id": fields.id,
        "startedAtMillis": fields.started_at_millis,
        "distanceMeters": fields.distance_meters,
        "validDistanceMeters": fields.valid_distance_meters,
        "durationMillis": fields.duration_millis,
        "complete": fields.complete,
        "rrid": fields.rrid,
        "credited": credited_value,
        "invalid": fields.invalid,
    })
}

/// The history list's table: the raw `records` bean array in, the display-shaped rows with
/// their credited verdicts out, in the caller's order. The `creditedTotal` is the day-capped
/// sum the footer quotes — the same engine the `creditedTable` door answers with.
///
/// Request: `{"records":[<RunHistoryBean>…],"mod":<school mod 原文>,"sex":<0|1>,
/// "zoneOffsetSeconds":<UTC 偏移秒>}`; a blank or unparsable mod truncates nothing (only
/// `complete` can invalidate), a malformed `timeWindows` span is the door's error.
pub fn history_form(input: &str) -> String {
    let request = match serde_json::from_str::<Value>(input) {
        Ok(value) => value,
        Err(error) => return json!({ "error": format!("invalid input: {error}") }).to_string(),
    };
    let Some(records) = request.get("records").and_then(Value::as_array) else {
        return json!({ "error": "missing records" }).to_string();
    };
    let zone_offset = match request.get("zoneOffsetSeconds").and_then(Value::as_i64) {
        Some(offset) => offset,
        None => return json!({ "error": "missing zoneOffsetSeconds" }).to_string(),
    };
    let mod_text = request.get("mod").and_then(Value::as_str).unwrap_or("");
    let sex = request.get("sex").and_then(Value::as_u64).unwrap_or(1) as usize;
    let rule = match credited::rule_from_mod_text(mod_text, sex) {
        Ok(rule) => rule,
        Err(cause) => return json!({ "error": cause }).to_string(),
    };
    // The credited value rides the day-cap engine (`of_days`), the same arithmetic the
    // `creditedTable` door answers with: a day's valid runs share the budget in start order.
    let parsed: Vec<HistoryRowFields> = records
        .iter()
        .filter_map(|bean| history_row_fields(bean, &rule, zone_offset))
        .collect();
    let day_rows: Vec<credited::Row> = parsed
        .iter()
        .map(|fields| credited::Row {
            id: fields.id.clone(),
            start_millis: fields.started_at_millis,
            distance_meters: fields.valid_distance_meters,
            invalid: fields.invalid,
        })
        .collect();
    let credited = credited::of_days(&day_rows, &rule.bounds, zone_offset);
    // `of_days` answers in day-group order (oldest day first, each day in start order), while
    // `parsed` keeps the server's page order (newest first). Join by id — zipping the two
    // sequences hands every row the value of a different day.
    let mut credited_by_id: std::collections::HashMap<&str, i64> =
        std::collections::HashMap::with_capacity(credited.len());
    for (id, value) in &credited {
        credited_by_id.insert(id, *value);
    }
    let rows: Vec<Value> = parsed
        .iter()
        .map(|fields| {
            let value = credited_by_id.get(fields.id.as_str()).copied().unwrap_or(0);
            history_row_value(fields, value)
        })
        .collect();
    let credited_total: i64 = credited.iter().map(|(_, value)| *value).sum();
    json!({ "rows": rows, "creditedTotal": credited_total }).to_string()
}

// ── semesterCard ─────────────────────────────────────────────────────────────────────────────

/// The semester card's table: the three context reads' data documents in, the card's derivations
/// out. Orchestration (which endpoint answered, what to retry) stays with the caller; the table
/// carries the values and the notes that name what was missing.
///
/// Request:
/// `{"homePageData":<home/page 的 data>|null,"personalData":<v41 的 data>|null,
/// "summaryData":<recordssummary 的 data>|null,"records":[<records 行>…]?,
/// "mod":<school mod 原文>?,"sex":<0|1>,"zoneOffsetSeconds":<UTC 偏移秒>,
/// "nowMillis":<墙钟>}`. The answer:
/// `{"homePage":{"sid","goalKm","sname","hasAnyUsefulField"}|null,"homeNote"?,
/// "personal":{"sid","sname"}|null,"personalNote"?,"summary":{...}|null,"summaryAllZero":bool,
/// "window":{"start","end","fraction"}|null,"counts":{"count","valid"}|null}`.
pub fn semester_card(input: &str) -> String {
    let request = match serde_json::from_str::<Value>(input) {
        Ok(value) => value,
        Err(error) => return json!({ "error": format!("invalid input: {error}") }).to_string(),
    };
    let now_millis = match request.get("nowMillis").and_then(Value::as_i64) {
        Some(now) => now,
        None => return json!({ "error": "missing nowMillis" }).to_string(),
    };

    // The context: `home/page`'s `semesterInfoModel` is authoritative; `v41` only asked when no
    // sid came from it, keeping any goal home/page did send.
    let home_page = request.get("homePageData").filter(|value| !value.is_null());
    let model = home_page
        .and_then(Value::as_object)
        .and_then(|data| data.get("semesterInfoModel"))
        .filter(|model| !model.is_null());
    let home = model.and_then(|model| {
        let obj = model.as_object()?;
        let sid = int_field(obj, &["sid"]).unwrap_or(0);
        let goal_metres = float_field(obj, &["semesterGoal"]).filter(|value| *value > 0.0);
        let sname = text_field(obj, &["sname"]);
        let has_any_useful_field = sid > 0 || goal_metres.is_some() || sname.is_some();
        Some(json!({
            "sid": sid,
            "goalKm": goal_metres.map(|value| value / 1000.0),
            "sname": sname,
            "hasAnyUsefulField": has_any_useful_field,
        }))
    });
    let home_note = match (home_page, model) {
        (None, _) => None,
        (Some(_), None) => Some("homePage 没有返回学期数据".to_string()),
        (Some(_), Some(_)) if !home.as_ref().is_some_and(|home| home["hasAnyUsefulField"] == json!(true)) => {
            Some("homePage 没有学期号（也没有目标或学期名）".to_string())
        }
        (Some(_), Some(_)) if home.as_ref().is_some_and(|home| home["sid"] == json!(0)) => {
            Some("homePage 没有学期号".to_string())
        }
        _ => None,
    };
    let personal = request.get("personalData").filter(|value| !value.is_null()).and_then(Value::as_object).and_then(|obj| {
        let sid = int_field(obj, &["sid"]).filter(|sid| *sid > 0)?;
        Some(json!({"sid": sid, "sname": text_field(obj, &["sname"])}))
    });
    let personal_note = match (request.get("personalData").filter(|value| !value.is_null()), personal.clone()) {
        (None, _) => None,
        (Some(_), None) => Some("semesterInfo 没有给出学期号".to_string()),
        _ => None,
    };

    // The summary: all-zero is "no data for this semester", not a contract failure.
    let summary_data = request.get("summaryData").filter(|value| !value.is_null());
    let summary = summary_data.and_then(Value::as_object);
    let all_zero = summary
        .map(|obj| {
            int_field(obj, &["semesterDis"]).unwrap_or(0) <= 0
                && int_field(obj, &["semesterCount"]).unwrap_or(0) <= 0
                && int_field(obj, &["semesterValidDis"]).unwrap_or(0) <= 0
                && int_field(obj, &["semesterValidCount"]).unwrap_or(0) <= 0
                && text_field(obj, &["sname"]).is_none()
        })
        .unwrap_or(true);
    let counts = record_counts(request.get("records"), &request, now_millis);
    let goal_km = home
        .as_ref()
        .and_then(|home| home.get("goalKm"))
        .filter(|goal| !goal.is_null())
        .and_then(Value::as_f64);
    let summary_table = if summary_data.is_none() {
        None
    } else if all_zero {
        None
    } else {
        let obj = summary.unwrap();
        let valid_dis = int_field(obj, &["semesterValidDis"]).unwrap_or(0);
        let distance_km = valid_dis as f64 / 1000.0;
        let server_count = int_field(obj, &["semesterCount"]).unwrap_or(0);
        let server_valid_count = int_field(obj, &["semesterValidCount"]).unwrap_or(0);
        // 服务器自己的两个计数键恒 0（死字段）：条数从 records 自己数，失败回落到服务端字段。
        let summary_table = json!({
            "distanceKm": distance_km,
            "goalKm": goal_km,
            "progressPercent": goal_km.filter(|goal| *goal > 0.0)
                .map(|goal| ((distance_km / goal) * 100.0) as i64).map(|value| value.clamp(0, 100)),
            "validKm": distance_km,
            "sname": text_field(obj, &["sname"])
                .or_else(|| home.as_ref().and_then(|home| home.get("sname")).and_then(Value::as_str).map(str::to_string)),
            "semesterCount": counts.as_ref().map(|counts| counts.0).filter(|count| *count >= 0)
                .or_else(|| take_if_positive(server_count)),
            "semesterValidCount": counts.as_ref().map(|counts| counts.1).filter(|count| *count >= 0)
                .or_else(|| take_if_positive(server_valid_count)),
        });
        Some(summary_table)
    };

    // The date bar: the mod's `validDate`, strict, start before end, else the card omits it.
    let window = mod_season(&request).and_then(|season| {
        if season.0 >= season.1 {
            return None;
        }
        let day = (now_millis + request.get("zoneOffsetSeconds").and_then(Value::as_i64).unwrap_or(0) * 1000)
            .div_euclid(86_400_000);
        let total = season.1 - season.0;
        let fraction = if total <= 0 {
            1.0
        } else {
            (((day - season.0) as f64) / (total as f64)).clamp(0.0, 1.0)
        };
        Some(json!({"startDay": season.0, "endDay": season.1, "fraction": fraction}))
    });

    json!({
        "homePage": home,
        "homeNote": home_note,
        "personal": personal,
        "personalNote": personal_note,
        "summary": summary_table,
        "summaryAllZero": all_zero,
        "window": window,
        "counts": counts.map(|counts| json!({"count": counts.0, "valid": counts.1})),
    })
    .to_string()
}

fn take_if_positive(value: i64) -> Option<i64> {
    (value > 0).then_some(value)
}

/// The mod's `validDate`, first slot that carries one, strict `YYYY-MM-DD`.
fn mod_season(request: &Value) -> Option<(i64, i64)> {
    let text = request.get("mod").and_then(Value::as_str)?;
    let rule = credited::rule_from_mod_text(text, request.get("sex").and_then(Value::as_u64).unwrap_or(1) as usize).ok()?;
    let season = rule.season?;
    Some((season.start_day, season.end_day))
}

/// 「跑了几次」从 records 自己数：条数即行数，有效次数按历史页同一条无效判定另减——未
/// `complete`、开跑在 mod `validTime` 窗外（`complete` 只审跑本身，窗外开跑服务端收了却不计
/// 里程），或人工复查撤了成绩（`status != 0` / `appealStatus == 4`，2026-12-08 线上：月巡
/// 撤成绩后 complete 仍 true，少扣它两个数就差 1）。`records` 缺省时返回 None，卡片里程照常、
/// 次数回落到服务端字段。
fn record_counts(records: Option<&Value>, request: &Value, _now_millis: i64) -> Option<(i64, i64)> {
    let rows = records?.as_array()?;
    let zone_offset = request.get("zoneOffsetSeconds").and_then(Value::as_i64).unwrap_or(0);
    let rule = credited::rule_from_mod_text(
        request.get("mod").and_then(Value::as_str).unwrap_or(""),
        request.get("sex").and_then(Value::as_u64).unwrap_or(1) as usize,
    )
    .ok()?;
    let mut count = 0i64;
    let mut valid = 0i64;
    for row in rows {
        count += 1;
        let obj = match row.as_object() {
            Some(obj) => obj,
            None => continue,
        };
        let complete = bool_field(obj, &["complete"]).unwrap_or(false);
        let start = int_field(obj, &["startTime"]).unwrap_or(0);
        // window 判定 absent（规则没带 validTime）与「在窗内」都不减；只有明确判 false 才减。
        let outside = if start > 0 {
            credited::covers_start(&rule, epoch_to_millis(start), zone_offset) == Some(false)
        } else {
            false
        };
        if complete && !outside && !official_review_invalid(obj) {
            valid += 1;
        }
    }
    Some((count, valid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_detail_table_normalises_the_units() {
        let detail = json!({
            "uuid": "u-1", "rrid": 7, "startTime": 1_760_000_000,
            "totalDis": 6168, "validDis": 6168, "totalTime": 2609,
            "calorie": 430, "totalSteps": 5087, "avgStepFreq": 117,
            "speed": 8.2, "statusInfo": "达标", "appealStatus": 0, "canAppeal": 0,
            "totalAscent": 35, "avgPower": 210, "complete": true,
        });
        let answer: Value = serde_json::from_str(&record_detail_form(&detail).to_string()).unwrap();
        let record = &answer["record"];
        assert_eq!(record["startedAtMillis"], 1_760_000_000_000i64, "epoch seconds → millis");
        assert_eq!(record["paceSecondsPerKm"], 8.2 * 60.0, "min/km ×60 → s/km（浮点原样带过，渲染层圆整）");
        assert_eq!(record["canAppeal"], false);
        assert_eq!(record["complete"], true);
        assert_eq!(record["cheat"], false, "no isCheat key reads as not flagged");
        // A detail the patrol flagged: isCheat carries the review verdict.
        let flagged: Value =
            serde_json::from_str(&record_detail_form(&json!({"startTime": 1_760_000_000, "isCheat": 1})).to_string()).unwrap();
        assert_eq!(flagged["record"]["cheat"], true);
        // No start time: the caller renders nothing.
        let answer: Value = serde_json::from_str(&record_detail_form(&json!({"rrid": 7})).to_string()).unwrap();
        assert!(answer["record"].is_null());
    }

    #[test]
    fn the_history_table_maps_and_credits_in_one_pass() {
        let request = json!({
            "records": [
                {"uuid": "a", "rrid": 1, "startTime": 1_760_000_000, "totalDis": 6760, "validDis": 6760, "totalTime": 1800, "complete": true},
                {"uuid": "b", "rrid": 2, "startTime": 1_760_086_400, "totalDis": 5100, "validDis": 5100, "totalTime": 900, "complete": true},
                {"uuid": null, "rrid": 3, "startTime": 1_760_100_000, "totalDis": 8720, "validDis": 8720, "totalTime": 900, "complete": false},
                {"rrid": 4},
            ],
            "mod": r#"{"policy":{"distanceBandBySex":[[1000,5000.0],[1500,8000.0]]}}"#,
            "sex": 1, "zoneOffsetSeconds": 28800,
        });
        let answer: Value = serde_json::from_str(&history_form(&request.to_string())).unwrap();
        let rows = answer["rows"].as_array().unwrap();
        // The row without a start time is dropped, the way `toRecord`'s null was.
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["id"], "a");
        assert_eq!(rows[0]["startedAtMillis"], 1_760_000_000_000i64);
        assert_eq!(rows[0]["credited"], 6760);
        assert_eq!(rows[2]["id"], "remote-3", "an id-less row takes the caller's fallback");
        assert_eq!(rows[2]["credited"], 0, "a complete=false record scores nothing");
        assert_eq!(rows[2]["rrid"], 3);
        assert_eq!(answer["creditedTotal"], 11_860i64);
        // A malformed window span is the door's error, the strict reading.
        let bad = json!({
            "records": [], "mod": r#"{"policy":{"timeWindows":[["6am","21:00:00"]]}}"#,
            "sex": 1, "zoneOffsetSeconds": 28800,
        });
        let answer: Value = serde_json::from_str(&history_form(&bad.to_string())).unwrap();
        assert!(answer["error"].as_str().unwrap().contains("timeWindows"));
    }

    #[test]
    fn the_history_table_keeps_each_days_credit_on_its_own_row() {
        // The server answers newest first; the day-cap engine answers oldest day first. Every
        // row must still receive its own value (the 2026-12-08 phone report: the whole table
        // showed the reversed list's numbers).
        let request = json!({
            "records": [
                {"uuid": "newest", "rrid": 1, "startTime": 1_760_086_400, "totalDis": 8305, "validDis": 8305, "totalTime": 3600, "complete": true},
                {"uuid": "late", "rrid": 2, "startTime": 1_760_007_200, "totalDis": 5099, "validDis": 5099, "totalTime": 1800, "complete": true},
                {"uuid": "early", "rrid": 3, "startTime": 1_760_000_000, "totalDis": 6760, "validDis": 6760, "totalTime": 1800, "complete": true},
            ],
            "mod": r#"{"policy":{"distanceBandBySex":[[1500,8000.0],[1500,8000.0]]}}"#,
            "sex": 1, "zoneOffsetSeconds": 28800,
        });
        let answer: Value = serde_json::from_str(&history_form(&request.to_string())).unwrap();
        let rows = answer["rows"].as_array().unwrap();
        assert_eq!(rows[0]["id"], "newest");
        assert_eq!(rows[0]["credited"], 8000, "its own single-day run, capped");
        assert_eq!(rows[1]["id"], "late");
        assert_eq!(rows[1]["credited"], 1240, "the day's remainder after the earlier run");
        assert_eq!(rows[2]["id"], "early");
        assert_eq!(rows[2]["credited"], 6760);
        assert_eq!(answer["creditedTotal"], 16_000i64);
    }

    #[test]
    fn the_official_review_verdict_withdraws_a_complete_run() {
        // 2026-12-08 live: the patrol-flagged run keeps complete=true; the list's status=2 and
        // appealStatus=4 carry the verdict (detail: isCheat=1, 可疑). A complete run with an
        // unsuccessfully appealed review counts the same way.
        let request = json!({
            "records": [
                {"uuid": "flagged", "rrid": 1, "startTime": 1_760_000_000, "totalDis": 7956, "validDis": 7956, "totalTime": 3000, "complete": true, "status": 2, "appealStatus": 4},
                {"uuid": "appeal-only", "rrid": 2, "startTime": 1_760_100_000, "totalDis": 5000, "validDis": 5000, "totalTime": 1800, "complete": true, "status": 0, "appealStatus": 4},
                {"uuid": "normal", "rrid": 3, "startTime": 1_760_200_000, "totalDis": 5000, "validDis": 5000, "totalTime": 1800, "complete": true, "status": 0, "appealStatus": 0},
            ],
            "mod": "", "sex": 1, "zoneOffsetSeconds": 28800,
        });
        let answer: Value = serde_json::from_str(&history_form(&request.to_string())).unwrap();
        let rows = answer["rows"].as_array().unwrap();
        assert_eq!(rows[0]["invalid"], true);
        assert_eq!(rows[0]["credited"], 0, "a withdrawn run spends no day budget");
        assert_eq!(rows[1]["invalid"], true, "appeal rejected withdraws it even with status 0");
        assert_eq!(rows[2]["invalid"], false);
        assert_eq!(rows[2]["credited"], 5000);
        assert_eq!(answer["creditedTotal"], 5000i64);
    }

    #[test]
    fn the_semester_card_resolves_the_context_and_derives_the_counts() {
        let request = json!({
            "homePageData": {"semesterInfoModel": {"sid": 9617, "semesterGoal": 8000.0, "sname": "2026 秋"}},
            "summaryData": {"semesterDis": 60000, "semesterCount": 0, "semesterValidDis": 51000, "semesterValidCount": 0, "sname": ""},
            "records": [
                {"startTime": 1_760_000_000, "complete": true},
                {"startTime": 1_760_090_000, "complete": false},
                {"startTime": 1_760_050_000, "complete": true},
            ],
            "mod": r#"{"policy":{"timeWindows":[["06:00:00","21:00:00"]]}}"#,
            "sex": 1, "zoneOffsetSeconds": 28800,
            "nowMillis": 1_760_000_000_000i64,
        });
        let answer: Value = serde_json::from_str(&semester_card(&request.to_string())).unwrap();
        assert_eq!(answer["homePage"]["sid"], 9617);
        assert_eq!(answer["homePage"]["goalKm"], 8.0);
        assert_eq!(answer["homeNote"], serde_json::Value::Null);
        // 死字段恒 0 → 条数从 records 自己数：3 行，第 2 行 complete=false 不计，第 3 行
        // 开跑在 13:36（窗内）计入，第 1 行 13:06 同样在窗内。
        assert_eq!(answer["summary"]["semesterCount"], 3);
        assert_eq!(answer["summary"]["semesterValidCount"], 2);
        assert_eq!(answer["summary"]["distanceKm"], 51.0);
        assert_eq!(answer["summary"]["progressPercent"], 100, "637 截断后按 Kotlin 的 coerceIn(0,100) 收到 100");
        assert_eq!(answer["summary"]["sname"], "2026 秋");
    }

    #[test]
    fn the_semester_card_falls_back_to_v41_and_omits_the_window_without_a_mod() {
        let request = json!({
            "homePageData": {"semesterInfoModel": {"sid": 0, "sname": ""}},
            "personalData": {"sid": 9617, "sname": "2026 秋"},
            "summaryData": {"semesterValidDis": 51000},
            "nowMillis": 1_760_000_000_000i64,
        });
        let answer: Value = serde_json::from_str(&semester_card(&request.to_string())).unwrap();
        assert_eq!(answer["homeNote"], "homePage 没有学期号（也没有目标或学期名）");
        assert_eq!(answer["personal"]["sid"], 9617);
        assert_eq!(answer["summary"]["goalKm"], serde_json::Value::Null, "v41's goal is deliberately not read");
        assert!(answer["summary"]["semesterCount"].is_null(), "no records → the dead field's 0 also fails the >0 takeIf, null like Kotlin");
        assert!(answer["window"].is_null(), "no mod, no date bar");
    }

    #[test]
    fn the_semester_cards_valid_count_drops_review_withdrawn_runs() {
        // 2026-12-09 报告：账号两条人工复查无效（status=2/appealStatus=4，complete 仍 true），
        // 卡片的跑步次数与有效次数只差 1——旧读法漏扣复查撤成绩的记录，与里程不同步。
        let request = json!({
            "homePageData": {"semesterInfoModel": {"sid": 9617}},
            "summaryData": {"semesterValidDis": 51000, "semesterCount": 0, "semesterValidCount": 0},
            "records": [
                {"startTime": 1_760_000_000, "complete": true, "status": 2, "appealStatus": 4},
                {"startTime": 1_760_100_000, "complete": true, "status": 0, "appealStatus": 4},
                {"startTime": 1_760_200_000, "complete": true, "status": 0, "appealStatus": 0},
                {"startTime": 1_760_300_000, "complete": true, "status": 0, "appealStatus": 0},
            ],
            "mod": "", "sex": 1, "zoneOffsetSeconds": 28800,
            "nowMillis": 1_760_000_000_000i64,
        });
        let answer: Value = serde_json::from_str(&semester_card(&request.to_string())).unwrap();
        assert_eq!(answer["summary"]["semesterCount"], 4);
        assert_eq!(answer["summary"]["semesterValidCount"], 2, "the two review-flagged rows stay in the count but not the valid one");
    }
}
