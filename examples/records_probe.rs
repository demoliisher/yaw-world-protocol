//! Scratch probe: dump every record row of a semester, then one record detail per row, and
//! print each row's `address` field — the ground truth of what the server stores for official
//! runs. `cargo run --example records_probe -- <session.json> <sid> [limit]`.
//!
//! Never prints the token; the session file stays in .agents/secrets/ (gitignored).

use protocol::api::call::CallRequest;
use protocol::api::endpoints;
use protocol::api::ApiResult;
use protocol::http::UreqHttpClient;
use protocol::session::{DeviceProfile, Session};
use serde_json::{json, Value};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("usage: records_probe <session.json> <sid> [limit]");
    let sid: i64 = args.get(2).map(|s| s.parse().expect("sid is a number")).unwrap_or(0);
    let limit: usize = args.get(3).map(|s| s.parse().expect("limit is a number")).unwrap_or(10);

    let params: Value = serde_json::from_str(
        &std::fs::read_to_string(&path).expect("read params"),
    )
    .expect("params");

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
    let call = |params_json: String| -> ApiResult {
        protocol::api::api_call(&client, &session, &CallRequest::new(&endpoints::RECORDS, &params_json))
    };

    // Page through the semester's rows.
    let mut all: Vec<Value> = Vec::new();
    let mut page = 1;
    loop {
        let answer = call(json!({ "pageNum": page, "pageSize": 20, "sid": sid, "type": 1 }).to_string());
        let text = match answer.data_json {
            Some(t) => t,
            None => break,
        };
        let data: Value = serde_json::from_str(&text).expect("records json");
        if page == 1 {
            println!("(page 1 raw): {}", text.chars().take(400).collect::<String>());
        }
        let rows = data.as_array().cloned()
            .or_else(|| data.get("list").and_then(Value::as_array).cloned())
            .unwrap_or_default();
        let got = rows.len();
        all.extend(rows);
        if got < 20 || all.len() >= 200 {
            break;
        }
        page += 1;
    }

    println!("== semester {sid}: {} rows ==", all.len());
    let mut shown = 0;
    for row in &all {
        if shown >= limit {
            println!("… (remaining rows: rrid/address only shown above)");
            break;
        }
        let rrid = row.get("rrid").and_then(Value::as_i64).unwrap_or(-1);
        let start = row.get("startTime")
            .or_else(|| row.get("start_time"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let complete = row.get("complete").cloned().unwrap_or(Value::Null);
        // The list row usually carries no address; the detail does. Pull one detail per row.
        let detail_params = json!({ "uuid": "", "rrid": rrid, "calculateBadge": false }).to_string();
        let detail = protocol::api::api_call(
            &client,
            &session,
            &CallRequest::new(&endpoints::RECORD_DETAIL, &detail_params),
        );
        let address = detail
            .data_json
            .as_deref()
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
            .and_then(|d| d.get("address").cloned())
            .unwrap_or(Value::Null);
        let address_text = match &address {
            Value::String(s) => format!("\"{s}\""),
            Value::Null => "null".to_string(),
            other => format!("{other}"),
        };
        println!("rrid={rrid} start={start} complete={complete} address={address_text}");
        shown += 1;
    }
    if all.len() > limit {
        // Address census over the rest, without printing every row.
        let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        for row in all.iter().skip(limit) {
            let rrid = row.get("rrid").and_then(Value::as_i64).unwrap_or(-1);
            let detail_params = json!({ "uuid": "", "rrid": rrid, "calculateBadge": false }).to_string();
            let detail = protocol::api::api_call(
                &client,
                &session,
                &CallRequest::new(&endpoints::RECORD_DETAIL, &detail_params),
            );
            let address = detail
                .data_json
                .as_deref()
                .and_then(|t| serde_json::from_str::<Value>(t).ok())
                .and_then(|d| d.get("address").cloned())
                .unwrap_or(Value::Null);
            let key = match address {
                Value::String(s) if s.is_empty() => "(空串)".to_string(),
                Value::String(s) => s,
                Value::Null => "(null)".to_string(),
                other => other.to_string(),
            };
            *counts.entry(key).or_insert(0) += 1;
        }
        println!("== 剩余 {} 条的 address 分布 ==", all.len() - limit);
        for (k, v) in counts {
            println!("{v:3} × {k}");
        }
    }
}
