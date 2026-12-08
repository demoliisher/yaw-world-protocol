//! Scratch probe: fetch `home/page`, print the sid values it carries — the semester id the
//! records endpoint wants. `cargo run --example sid_probe -- <session.json>`.

use protocol::api::call::CallRequest;
use protocol::api::endpoints;
use protocol::http::UreqHttpClient;
use protocol::session::{DeviceProfile, Session};
use serde_json::{json, Value};

fn main() {
    let path = std::env::args().nth(1).expect("usage: sid_probe <session.json>");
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
    let answer = protocol::api::api_call(
        &client,
        &session,
        &CallRequest::new(&endpoints::HOME_PAGE, "{}"),
    );
    println!("status={} error={} message={}", answer.status, answer.error, answer.message);
    let text = answer.data_json.unwrap_or_default();
    let data: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    // 收集应答里所有 sid 形状的键（homePage / personal / summary 各层都可能有）
    fn walk(v: &Value, path: &str) {
        match v {
            Value::Object(map) => {
                for (k, x) in map {
                    if k == "sid" {
                        println!("{path}.{k} = {x}");
                    } else {
                        walk(x, &format!("{path}.{k}"));
                    }
                }
            }
            Value::Array(items) => {
                for (i, x) in items.iter().enumerate() {
                    walk(x, &format!("{path}[{i}]"));
                }
            }
            _ => {}
        }
    }
    walk(&data, "data");

    // v41 学期列表：找上一学期的 sid。
    let v41 = protocol::api::api_call(
        &client,
        &session,
        &CallRequest::new(&endpoints::PERSONAL_SEMESTER_INFO, "{\"sid\":0}"),
    );
    println!("== v41 personalSemesterInfo: status={} error={} message={}", v41.status, v41.error, v41.message);
    let v41_data: Value = serde_json::from_str(v41.data_json.as_deref().unwrap_or("{}")).unwrap_or(Value::Null);
    println!("(v41 raw first 400): {}", v41_data.to_string().chars().take(400).collect::<String>());
    println!("(raw first 200 chars): {}", &text.chars().take(200).collect::<String>());
}
