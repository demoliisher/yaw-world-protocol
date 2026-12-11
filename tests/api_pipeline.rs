//! The request pipeline, end to end through the public API and a scripted transport.
//!
//! Every test here stops at the `HttpClient` seam: the assembled request (header table, envelope,
//! URL) is inspected as `HttpRequest`, and the response half is fed an answer the gateway is
//! known to send. No socket is opened, so the file runs offline.
//!
//! The fixture is the reference device and a logged-in session, the same one
//! `core/src/api/headers.rs` uses.

use protocol::api::{
    self, endpoints, ApiResult, CallRequest, Endpoint, HomeSidError,
};
use protocol::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
use protocol::session::{DeviceProfile, Session};
use serde_json::Value;
use std::cell::RefCell;

const NOW_MS: u64 = 1_793_000_000_000;
const FIXTURE_NONCE: &str = "00000000-0000-4000-8000-000000000000";

fn device() -> DeviceProfile {
    DeviceProfile::reference("0123456789abcdef0123456789abcdef", NOW_MS as i64)
}

fn session() -> Session {
    Session {
        uid: 12345,
        token: "abc123def456".to_string(),
        unid: 9617,
        sid: 9617,
        account: "13800000000".to_string(),
        server: None,
        device: device(),
    }
}

/// Records every request and answers from a script.
struct ScriptedClient {
    answers: RefCell<Vec<Result<HttpResponse, HttpError>>>,
    seen: RefCell<Vec<HttpRequest>>,
}

impl ScriptedClient {
    fn new(answers: Vec<Result<HttpResponse, HttpError>>) -> Self {
        Self {
            answers: RefCell::new(answers),
            seen: RefCell::new(Vec::new()),
        }
    }

    fn json(bodies: Vec<&str>) -> Self {
        Self::new(
            bodies
                .into_iter()
                .map(|body| {
                    Ok(HttpResponse {
                        status: 200,
                        headers: Vec::new(),
                        body: body.as_bytes().to_vec(),
                    })
                })
                .collect(),
        )
    }

    fn request(&self, index: usize) -> HttpRequest {
        self.seen.borrow().get(index).cloned().expect("a request")
    }

    fn count(&self) -> usize {
        self.seen.borrow().len()
    }
}

impl HttpClient for ScriptedClient {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        self.seen.borrow_mut().push(request.clone());
        let mut answers = self.answers.borrow_mut();
        if answers.is_empty() {
            return Err(HttpError::Transport("scripted client has no answer left".to_string()));
        }
        answers.remove(0)
    }
}

fn header_names(request: &HttpRequest) -> Vec<&str> {
    request
        .headers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect()
}

#[test]
fn a_records_call_goes_out_signed_and_encrypted() {
    let client = ScriptedClient::json(vec![
        r#"{"error":10000,"message":"成功","data":[{"rrid":1,"uuid":"u-1","totalDis":6168.0}]}"#,
    ]);
    let result = api::list_records(&client, &session(), 1, 9617, api::call::RECORD_TYPE_ALL);
    assert!(result.ok(), "{result:?}");
    assert_eq!(result.endpoint, "records");
    assert_eq!(result.data().expect("data")[0]["rrid"], Value::from(1));

    let request = client.request(0);
    assert_eq!(request.method.as_str(), "POST");
    assert_eq!(
        request.url,
        "https://run.gxapp.iydsj.com/api/v70230/runnings/records"
    );
    // 23 common headers plus headerSign, nothing else: no Authorization on this row.
    assert_eq!(header_names(&request).len(), 24);
    assert_eq!(header_names(&request)[23], "headerSign");
    assert_eq!(header_names(&request)[0], "Accept");
    // The body is an envelope, not the JSON the caller handed in. The member order belongs to
    // `envelope`, so this reads members rather than bytes.
    let body: Value =
        serde_json::from_slice(request.body.as_ref().expect("a body")).expect("envelope json");
    assert_eq!(body["p"], Value::from("101"));
    assert_eq!(body["t"], Value::from("0"));
    assert!(body.get("pageNum").is_none());
}

#[test]
fn the_login_row_carries_its_body_and_authorization_header() {
    // login answers plain JSON.
    let client = ScriptedClient::new(vec![
        Ok(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: br#"{"error":10000,"message":"\u6210\u529f","data":{"uid":12345,"token":"tok","unid":9617}}"#.to_vec(),
        }),
    ]);
    let session = session();

    let result = api::api_call(
        &client,
        &session,
        &CallRequest::new(
            &endpoints::LOGIN,
            &api::call::login_body(1, &session.device, "uuid-1", None),
        )
        .authorization(&api::call::basic_authorization("13800000000", "secret"))
        .at(FIXTURE_NONCE, NOW_MS),
    );
    assert!(result.ok(), "{result:?}");
    assert_eq!(client.count(), 1);

    let login = client.request(0);
    let names = header_names(&login);
    // Retrofit attaches Authorization before the interceptor runs, so it is the 24th header and
    // headerSign, computed last, is the 25th.
    assert_eq!(names.len(), 25);
    assert_eq!(names[23], "Authorization");
    assert_eq!(names[24], "headerSign");
    assert_eq!(
        login.headers[23].1.as_str(),
        "Basic MTM4MDAwMDAwMDA6c2VjcmV0"
    );
}

#[test]
fn a_get_row_carries_no_body_and_never_follows_a_redirect() {
    let client = ScriptedClient::json(vec![
        r#"{"error":10000,"message":"成功","data":{"uid":12345}}"#,
    ]);
    let result = api::get_user_info(&client, &session());
    assert!(result.ok());
    let request = client.request(0);
    assert_eq!(request.method.as_str(), "GET");
    assert!(request.body.is_none());
    assert!(!request.follow_redirects);
    assert_eq!(
        request.url,
        "https://run.gxapp.iydsj.com/api/v70400/user/info"
    );
}

#[test]
fn an_exempt_url_goes_out_in_the_clear() {
    // No row of the table is exempt, so the exemption is exercised with a local row on the
    // telemetry path the official list names.
    static VERIFY: Endpoint = Endpoint {
        name: "verify",
        method: endpoints::Method::Post,
        path: "api/v76/datacollection/verify",
        query: None,
        encrypt_body: true,
        decrypt_response: true,
        lite_headers: true,
        basic_auth: false,
    };
    let body = r#"{"event":"start"}"#;
    let prepared = api::prepare(
        &session(),
        &CallRequest::new(&VERIFY, body).at(FIXTURE_NONCE, NOW_MS),
    )
    .expect("prepares");
    assert!(!prepared.encrypted);
    assert_eq!(prepared.wire_body.as_deref(), Some(body));
    assert_eq!(
        String::from_utf8(prepared.request.body.clone().expect("a body")).expect("utf-8"),
        body
    );
    // The header envelope is still there: headerSign is not part of the exemption.
    assert!(prepared.headers.contains("headerSign"));
}

#[test]
fn an_envelope_that_does_not_open_is_reported_rather_than_guessed() {
    let client = ScriptedClient::new(vec![Ok(HttpResponse {
        status: 200,
        headers: Vec::new(),
        body: br#"{"r":"AAAA","s":"AAAA","v":101}"#.to_vec(),
    })]);
    let result = api::list_records(&client, &session(), 1, 9617, api::call::RECORD_TYPE_ALL);
    assert!(!result.ok());
    assert_eq!(result.status, 200);
    assert_eq!(result.raw, r#"{"r":"AAAA","s":"AAAA","v":101}"#);
    assert!(result.decrypted.is_none());
    assert!(result.message.contains("did not open"));
}

#[test]
fn a_transport_failure_is_a_zero_status_result() {
    let client = ScriptedClient::new(vec![Err(HttpError::Timeout("15s".to_string()))]);
    let result = api::list_records(&client, &session(), 1, 9617, api::call::RECORD_TYPE_ALL);
    assert!(!result.ok());
    assert_eq!(result.status, 0);
    assert_eq!(result.message, "timeout: 15s");
}

#[test]
fn the_home_page_sid_travels_through_the_pipeline() {
    let client = ScriptedClient::json(vec![
        r#"{"error":10000,"message":"成功","data":{"semesterInfoModel":{"sid":9617,"semesterGoal":100000.0}}}"#,
    ]);
    assert_eq!(api::fetch_home_sid(&client, &session()), Ok(9617));
    let request = client.request(0);
    // The body must be an explicit `{}` and it is encrypted like every other row.
    let body: Value =
        serde_json::from_slice(request.body.as_ref().expect("a body")).expect("envelope json");
    assert_eq!(body["p"], Value::from("101"));

    let missing = ScriptedClient::json(vec![r#"{"error":10000,"message":"成功","data":{}}"#]);
    match api::fetch_home_sid(&missing, &session()) {
        Err(HomeSidError::Missing(result)) => assert_eq!(result.status, 200),
        other => panic!("expected Missing, got {other:?}"),
    }
}

#[test]
fn the_ffi_shaped_result_carries_the_same_verdict() {
    let client = ScriptedClient::json(vec![
        r#"{"error":10121,"message":"此账号已在其他设备登录"}"#,
    ]);
    let result: ApiResult = api::list_records(&client, &session(), 1, 9617, 1);
    let wire: Value = serde_json::from_str(&result.to_json()).expect("json");
    assert_eq!(wire["ok"], Value::from(false));
    assert_eq!(wire["error"], Value::from("10121"));
    assert_eq!(wire["status"], Value::from(200));
    assert_eq!(wire["endpoint"], Value::from("records"));
    assert_eq!(wire["dataJson"], Value::Null);
}
