//! The isomorphism gate: a produced packet must be shape-identical to a real accepted record.
//!
//! The reference is an official-app upload (2026-10-14, fetched back through the obsTicket + GET
//! read path on 2026-12-09) reduced to what an isomorphism check needs — each envelope column's
//! row key order and JSON value types, values stripped. The reduction lives in
//! `fixtures/obs_row_shapes.json`.
//!
//! Why: the 2026-12-09 regression — the door refactor dropped the stored ten-second columns on
//! the floor, and the packet went out with `step_freq_json: []`, `speed_json: []`, `calorie: 0`
//! and a false `useMobilityTools=1` verdict — passed every unit test, because no test compared a
//! produced packet against a real one. This file is that comparison, as a unit test: the packet
//! of a run that carries ten-second rows must have every column key, row key order and value
//! type equal to the official record's.

use protocol::api::report::{
    savedrun::{parse_lenient, RunContext, StoredRun},
    build_report, ReportInput,
};
use serde_json::Value;
use std::fs;

/// The context of a qualified run: rule band mid-range, weight filled (the profile's job).
fn context() -> Value {
    serde_json::json!({
        "uid": 9, "unauthorized": 0, "address": "", "zoneOffsetSeconds": 28800,
        "selDistance": 1500, "policy": 1, "selMinRunTimeSeconds": 360, "timeInterval": 30,
        "unqualifiedRate": 30, "stepBottom": 60.0, "intervalStepModel": 0,
        "speedStandard": 900, "speedTop": 2.17, "stepTop": 300,
        "teacherName": "T", "weightKg": 67.0, "male": true,
        "uuid": "0b7c1f7e-8a2b-4c1d-9e3f-2a5b6c7d8e9f", "nowMillis": 1_760_000_000_000i64,
    })
}

/// A stored run shaped like the simulator's produce: 5-second fixes over 2 minutes with
/// cumulative steps, and the paired ten-second columns. Distances and cadence sit mid-band so
/// the settlement judges every segment clean.
fn stored_run() -> StoredRun {
    // 24 fixes, 5 s apart; ~12.5 m per 5 s (2.5 m/s ≈ 6.7 min/km, inside the band), 7 steps per 5 s (84 spm… mid-band).
    let mut points = Vec::new();
    let mut steps_rows = Vec::new();
    let mut speeds_rows = Vec::new();
    let start: i64 = 1_760_000_000_000;
    let mut cumulative = 0.0f64;
    for window in 0..12 {
        for half in 0..2 {
            let t = start + (window * 10 + half * 5) as i64 * 1000;
            cumulative += 12.5;
            points.push(serde_json::json!({
                "lat": 22.47 + cumulative * 1e-6, "lng": 113.41, "t": t, "acc": 6.0,
                "alt": 12.5, "lt": 1, "rs": 1, "sat": 12,
            }));
        }
        // A window closes at each even 10 s boundary: 14 steps, 25 m.
        steps_rows.push(serde_json::json!({
            "stepsNum": 14, "beginTime": start + window as i64 * 10_000,
            "endTime": start + (window as i64 + 1) * 10_000, "flag": start, "id": 0, "queueNum": 0,
        }));
        speeds_rows.push(serde_json::json!({
            "distance": 25.0, "beginTime": start + window as i64 * 10_000,
            "endTime": start + (window as i64 + 1) * 10_000, "flag": start, "id": 0, "queueNum": 0,
        }));
    }
    // totalSteps is the sum of the rows when rows exist (the packet layer re-derives it).
    let run = serde_json::json!({
        "startedAtEpochMillis": start, "calibratedStartEpochMillis": start,
        "stoppedAtEpochMillis": start + 120_000,
        "durationMillis": 120_000i64, "distanceMeters": 300, "totalSteps": 168,
        "unid": 42, "runAreaId": -1,
        "points": points,
        "stepsPerTenSec": steps_rows, "speedPerTenSec": speeds_rows,
        "fivePoints": [], "geoFencesJson": "",
        "complete": true, "unCompleteReason": 0,
    });
    serde_json::from_value(run).unwrap()
}

/// The envelope's column plaintexts, decoded back out of the packet answer.
fn decoded_columns(envelope: &str) -> Vec<(String, String)> {
    let map: std::collections::BTreeMap<String, Value> = parse_lenient(envelope)
        .and_then(|value| {
            serde_json::from_value(value).map_err(|cause| cause.to_string())
        })
        .expect("envelope is a JSON object");
    map.iter()
        .map(|(key, value)| {
            let text = value.as_str().unwrap_or_else(|| panic!("column {key} is not a string"));
            (key.clone(), protocol::api::obs_read::decode_column(text).expect("column decodes"))
        })
        .collect()
}

/// One row's shape: key order and the JSON type of each value, values ignored.
fn shape(row: &Value) -> Vec<(String, String)> {
    let obj = row.as_object().expect("row is an object");
    obj.iter()
        .map(|(key, value)| {
            let kind = if value.is_boolean() { "boolean" }
                else if value.is_number() { "number" }
                else if value.is_string() { "string" }
                else if value.is_null() { "null" }
                else { "object" };
            (key.clone(), kind.to_string())
        })
        .collect()
}

#[test]
fn a_produced_packet_is_isomorphic_to_the_official_record() {
    let reference: Value = serde_json::from_str(
        &fs::read_to_string("fixtures/obs_row_shapes.json").expect("shape fixture"),
    )
    .unwrap();
    // A column the official record never carried reads back null in the fixture: skip it.
    let columns: std::collections::BTreeMap<String, Vec<(String, String)>> = reference["columns"]
        .as_object().unwrap()
        .iter().filter_map(|(k, v)| {
            let rows = v.as_array()?;
            Some((k.clone(), rows.iter().map(|pair| (
                pair[0].as_str().unwrap().to_string(), pair[1].as_str().unwrap().to_string(),
            )).collect()))
        }).collect();
    let object_keys: Vec<String> = reference["object_keys"].as_array().unwrap()
        .iter().map(|k| k.as_str().unwrap().to_string()).collect();

    let run = stored_run();
    let ctx: RunContext = serde_json::from_value(context()).unwrap();
    let (report_input, _) = protocol::api::report::savedrun::saved_run_input(&run, &ctx).unwrap();
    let input: ReportInput = serde_json::from_value(report_input).expect("input parses");
    let report = build_report(&input, "0", "salt5");

    // Every column the official object carried must be in the produced envelope too (the produced
    // one may add `laps_json`: a short run still gets the closing lap row — that column's own
    // semantics, pinned in `laps.rs`).
    let decoded = decoded_columns(&report.envelope_json);
    let produced_keys: Vec<String> = decoded.iter().map(|(k, _)| k.clone()).collect();
    for official_key in &object_keys {
        assert!(
            produced_keys.contains(official_key),
            "envelope is missing the official column {official_key}"
        );
    }

    // Every column with rows must match the official row shape key-for-key, type-for-type.
    for (column, text) in &decoded {
        let expected = match columns.get(column) {
            Some(shape) => shape,
            None => continue, // uid/uuid/rrid/runFaceCheck are scalars
        };
        // A row-array column decodes to an array; `fixed_point_json` decodes to its container
        // object and `run_data` to the LocJsonEntity wrapper ({allLocJson, useZip}) — unwrap
        // those to the rows they carry, then shape-check as usual.
        let value: Value = serde_json::from_str(text.trim())
            .unwrap_or_else(|cause| panic!("column {column} is not JSON: {cause}"));
        let value = match (column.as_str(), value) {
            (_, rows @ Value::Array(_)) => rows,
            ("run_data", object) => serde_json::from_str::<Value>(
                object.get("allLocJson").and_then(Value::as_str)
                    .unwrap_or_else(|| panic!("run_data carries no allLocJson rows")),
            ).expect("allLocJson is the rows array as a JSON string"),
            ("fixed_point_json", object @ Value::Object(_)) => object,
            (name, other) => panic!("column {name} is neither a row array nor a container: {other:?}"),
        };
        let rows: Vec<Value> = match value {
            Value::Array(rows) => rows,
            object @ Value::Object(_) => vec![object],
            other => panic!("column {column} is neither a row array nor a container: {other:?}"),
        };
        assert!(!rows.is_empty(), "column {column} went out empty — the ten-second rows were dropped");
        let produced = shape(&rows[0]);
        // The reference is one official version; keys the produced packet adds on top (e.g.
        // `freedomShowFence` in the fixed-point container, post-dating the 2026-10 sample) are a
        // version skew, not a shape break — the direction that killed the 12-09 upload was a
        // *missing* column, so the gate is: every official key present, in the official relative
        // order, with the official type.
        let mut cursor = 0usize;
        for (key, kind) in expected {
            let position = produced[cursor..].iter().position(|(k, _)| k == key)
                .unwrap_or_else(|| panic!("column {column}: produced row is missing the official key {key}"));
            assert_eq!(
                &produced[cursor + position].1, kind,
                "column {column}: key {key} has a different JSON type"
            );
            cursor += position + 1;
        }
    }

    // The verdict fields the broken upload had wrong: energy is computed and the run is not
    // flagged as tool-assisted.
    assert!(report.calorie > 0, "a 300 m run must sign a non-zero calorie");
    assert_eq!(report.use_mobility_tools, 0, "a clean mid-band run is not flagged");
    assert_eq!(report.avg_step_freq, 84, "168 steps over 120 s");
}
