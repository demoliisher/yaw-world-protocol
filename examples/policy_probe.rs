//! Scratch probe: call the live `runModePolicy` endpoint with an extracted session and print
//! the raw answer, so a server-side change and a client bug can be told apart. Not part of the
//! test surface; run with `cargo run --example policy_probe -- <path-to-session.json>`.
//!
//! The session JSON needs `uid`, `token`, `unid` and `device_id`; the remaining device-profile
//! fields ride as stable placeholders (the server binds the token to the device id, not to the
//! whole profile).

use protocol::api::points::{self, run_mode_policy};
use protocol::http::UreqHttpClient;
use protocol::session::{DeviceProfile, Session};
use serde_json::{json, Value};

fn main() {
    let path = std::env::args().nth(1).expect("usage: policy_probe <session.json>");
    let params: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).expect("read params")).expect("params");

    let device = DeviceProfile::from_values(&[
        "M2012K11AC".to_string(),
        "11".to_string(),
        "7.3.92".to_string(),
        params["device_id"].as_str().unwrap_or("").to_string(),
        "K6851".to_string(),
        "1080".to_string(),
        "2400".to_string(),
        "2026-09-01 08:00:00".to_string(),
        "2026-09-01 08:00:00".to_string(),
    ])
    .expect("device profile");
    let session = Session::from_json(
        &json!({
            "uid": params["uid"].as_i64().unwrap_or(-1) as i32,
            "token": params["token"].as_str().unwrap_or(""),
            "unid": params["unid"].as_i64().unwrap_or(0) as i32,
            "device": device,
        })
        .to_string(),
    )
    .expect("session");

    let client = UreqHttpClient::new();
    let answer = run_mode_policy(&client, &session, params["unid"].as_i64().unwrap_or(0));

    println!("== runModePolicy ==");
    println!("status={} error={} message={}", answer.status, answer.error, answer.message);
    println!("dataJson={:?}", answer.data_json);

    if answer.error != "10000" {
        println!("(non-success error code; stopping)");
        return;
    }
    let data: Value = serde_json::from_str(answer.data_json.as_deref().unwrap_or("{}")).expect("data json");
    match points::parse_policy(&data) {
        Ok(table) => println!(
            "== parsed: policy={} minDistance={} dayGoal={} minRunTime={} timeInterval={} areas={} ==",
            table.policy,
            table.min_distance,
            table.day_goal,
            table.min_run_time,
            table.time_interval,
            table.areas.len(),
        ),
        Err(error) => println!("== parse_policy failed: {error} =="),
    }
}
