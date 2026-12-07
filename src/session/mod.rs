//! The `session/` layer: who is logged in, and how a live run's checkpoints progress.
//!
//! Two things live here, and they share a directory because they share a subject — the state a run
//! carries between two of its own steps:
//!
//! - [`Session`] / [`DeviceProfile`]: the identity the gateway's header block signs with, and the
//!   device block the server binds a token to. Also the *shape* of that document, so a client hands
//!   over values rather than spelling the JSON out again.
//! - [`checkpoints`]: the server's `pointsResModels`, and the answers to "which point is next" and
//!   "did this fix pass one", which the client used to compute in Kotlin (and duplicate by hand into
//!   its persisted state).
//!
//! **What is not here yet: the run's own state machine.** Start → fixes → judgement → finish →
//! upload still lives in the client's `RunSessionController`, because each of those steps is tied to
//! something this crate deliberately does not own: the location subscription, the foreground
//! service, the on-disk session document and the upload queue. The parts that have an answer
//! independent of the platform are already here — the ten-second window (`collect/sampler.rs`), the
//! accept/reject score (`collect/score.rs`), and now the checkpoint progress — and the controller
//! calls them.
//!
//! Field set of [`Session`]: uid, token, unid, account, device plus the two fields the official
//! client needs on top of it:
//!
//! - `sid`: the semester id. `api/v41/running/getPersonalSemesterInfo` and
//!   `api/v70230/runnings/records` are useless without it; `sid: 0` reads as the all-semester
//!   view. It arrives as `semesterInfoModel.sid` of `api/v77/home/page`
//!   (the `HOME_PAGE` row; [`fetch_home_sid`](crate::api::fetch_home_sid) is the call).
//! - `server`: the per-account gateway host when login answers one. `None` means the default
//!   [`DEFAULT_BASE_URL`].
//!
//! The device block is kept with the session because the server binds a token to the identity
//! that asked for it: a changed `deviceName`/`DeviceId` mid-session shows up as
//! `error 10121` (this account is already logged in on another device). The reference values live in `DeviceProfile::reference`.

pub mod checkpoints;
pub mod school;
pub mod submit;

use serde::{Deserialize, Serialize};

/// Gateway the app talks to.
pub const DEFAULT_BASE_URL: &str = "https://run.gxapp.iydsj.com/";

/// The nine device fields the header block sends, in `NativeNetworkCommonHeaders.build()` order.
///
/// `deviceId` is the one field that must not change between calls: the business dex generates
/// it once (`CacheDataUtils.OooO0o0()`) and reuses it, and the server treats a new value as a
/// new device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceProfile {
    pub device_name: String,
    pub os_version: String,
    pub app_version: String,
    pub device_id: String,
    pub cpu_model: String,
    pub logic_pixel: String,
    pub physic_pixel: String,
    pub app_install_time: String,
    pub app_update_time: String,
}

/// The nine fields of [`DeviceProfile`], in the order [`DeviceProfile::from_values`] reads them.
///
/// A caller that has the values but not the struct — Kotlin's `DeviceIdentity` — hands them
/// over positionally, so this list is the *only* place the order
/// lives. Adding a field here makes every existing caller fail the length check in
/// [`DeviceProfile::from_values`] with the count it sent, which is the loud version of a change
/// that used to be a silently defaulted field in a hand-copied mirror.
pub const DEVICE_FIELDS: [&str; 9] = [
    "deviceName",
    "osVersion",
    "appVersion",
    "deviceId",
    "cpuModel",
    "logicPixel",
    "physicPixel",
    "appInstallTime",
    "appUpdateTime",
];

impl DeviceProfile {
    /// The nine values in [`DEVICE_FIELDS`] order.
    pub fn values(&self) -> [&str; 9] {
        [
            &self.device_name,
            &self.os_version,
            &self.app_version,
            &self.device_id,
            &self.cpu_model,
            &self.logic_pixel,
            &self.physic_pixel,
            &self.app_install_time,
            &self.app_update_time,
        ]
    }

    /// A device block out of the nine values in [`DEVICE_FIELDS`] order.
    ///
    /// A wrong count is an error rather than a partial profile: a device block with an empty
    /// `deviceId` would send headers the server binds nothing to, and the failure would surface
    /// later as `10121` (already logged in on another device).
    pub fn from_values(values: &[String]) -> Result<Self, SessionError> {
        if values.len() != DEVICE_FIELDS.len() {
            return Err(SessionError::DeviceArity {
                expected: DEVICE_FIELDS.len(),
                actual: values.len(),
            });
        }
        Ok(Self {
            device_name: values[0].clone(),
            os_version: values[1].clone(),
            app_version: values[2].clone(),
            device_id: values[3].clone(),
            cpu_model: values[4].clone(),
            logic_pixel: values[5].clone(),
            physic_pixel: values[6].clone(),
            app_install_time: values[7].clone(),
            app_update_time: values[8].clone(),
        })
    }

    /// The reference device of `DeviceProfile.java:64-73`: `M2012K11AC` on Android 14, app
    /// 7.3.93, installed 30 days ago and updated 3 days ago. `deviceId` is the caller's, because
    /// it has to survive across runs.
    pub fn reference(device_id: &str, now_ms: i64) -> Self {
        const DAY_MS: i64 = 86_400_000;
        Self {
            device_name: "Xiaomi M2012K11AC".to_string(),
            os_version: "14".to_string(),
            app_version: "7.3.93".to_string(),
            device_id: device_id.to_string(),
            cpu_model: "arm64-v8a".to_string(),
            logic_pixel: "393x873".to_string(),
            physic_pixel: "1080x2400".to_string(),
            app_install_time: (now_ms - DAY_MS * 30).to_string(),
            app_update_time: (now_ms - DAY_MS * 3).to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// `uid` of the login answer. The official "not logged in" value is `-1`, which the header
    /// block sends verbatim and which empties `tokenSign`.
    pub uid: i32,
    pub token: String,
    /// School id, the `unid` query parameter of `api/v61101/campus/zonelist`.
    pub unid: i32,
    /// Semester id of the current term; `0` means "all semesters" to the records endpoint.
    ///
    /// The e2e CLI's session params carry no `sid`, so a missing
    /// member reads as `0` rather than making the whole document unreadable.
    #[serde(default)]
    pub sid: i32,
    #[serde(default)]
    pub account: String,
    /// Gateway host override, when login answers one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    pub device: DeviceProfile,
}

impl Session {
    /// A logged-in session out of the fields a caller holds, with the semester id and gateway
    /// override it may not have.
    ///
    /// This is the constructor a client uses: `UserSession` in Kotlin keeps `uid`, `token`, `unid`,
    /// `account` and an optional `server`, and used to spell the document out field by field in
    /// `CoreGateway` — a second copy of this struct's shape, maintained by hand, that would drift
    /// the first time either side gained a field. Here the shape is the struct's own, and the
    /// caller passes values.
    ///
    /// `server` empty means "no override", which is why it is `Option` and not `""`: the field is
    /// skipped when absent, so the document a client with no override writes is the document the
    /// CLI writes.
    pub fn logged_in(
        uid: i32,
        token: &str,
        unid: i32,
        sid: i32,
        account: &str,
        server: Option<&str>,
        device: DeviceProfile,
    ) -> Self {
        Self {
            uid,
            token: token.to_string(),
            unid,
            sid,
            account: account.to_string(),
            server: server
                .map(str::trim)
                .filter(|host| !host.is_empty())
                .map(str::to_string),
            device,
        }
    }

    /// A logged-out session: uid `-1`, empty token, the reference device.
    ///
    /// `NativeNetworkCommonHeaders.build()` branches on exactly this state (`token.length() <= 0
    /// || uid < 0`) and sends `token: ""`, `uid: "-1"`, `tokenSign: ""`.
    pub fn anonymous(device: DeviceProfile) -> Self {
        Self {
            uid: -1,
            token: String::new(),
            unid: 0,
            sid: 0,
            account: String::new(),
            server: None,
            device,
        }
    }

    /// `token` is present and the uid is not the logged-out sentinel.
    pub fn is_logged_in(&self) -> bool {
        !self.token.is_empty() && self.uid >= 0
    }

    /// Gateway base URL with a guaranteed trailing slash.
    pub fn base_url(&self) -> String {
        let raw = self.server.as_deref().unwrap_or(DEFAULT_BASE_URL);
        if raw.ends_with('/') {
            raw.to_string()
        } else {
            format!("{raw}/")
        }
    }

    pub fn to_json(&self) -> Result<String, SessionError> {
        serde_json::to_string(self).map_err(SessionError::Json)
    }

    pub fn from_json(text: &str) -> Result<Self, SessionError> {
        serde_json::from_str(text).map_err(SessionError::Json)
    }

    /// The session a `error == 10000` login answer describes.
    ///
    /// `data_json` is the answer's `data` member. The server has sent the token as `token`,
    /// `accessToken` and `access_token` at different times, and the uid as `uid`, `userId` and
    /// `id`, so each is read through that list of names. `sid` stays 0: the semester id is
    /// not in the login answer, it is `semesterInfoModel.sid` of `api/v77/home/page`.
    pub fn from_login_data(
        data_json: &str,
        account: &str,
        device: DeviceProfile,
    ) -> Result<Self, SessionError> {
        let data: serde_json::Value =
            serde_json::from_str(data_json).map_err(SessionError::Json)?;
        let token = ["token", "accessToken", "access_token"]
            .iter()
            .filter_map(|key| data.get(*key).and_then(serde_json::Value::as_str))
            .find(|text| !text.is_empty())
            .ok_or(SessionError::Missing("token"))?;
        let uid = ["uid", "userId", "id"]
            .iter()
            .filter_map(|key| data.get(*key).and_then(serde_json::Value::as_i64))
            .find(|uid| *uid != 0)
            .ok_or(SessionError::Missing("uid"))?;
        // A missing `unid` is not a failure: 0 reads as "no campus" too.
        let unid = ["unid", "schoolId"]
            .iter()
            .filter_map(|key| data.get(*key).and_then(serde_json::Value::as_i64))
            .find(|unid| *unid != 0)
            .unwrap_or(0);
        Ok(Self {
            uid: uid as i32,
            token: token.to_string(),
            unid: unid as i32,
            sid: 0,
            account: account.to_string(),
            server: None,
            device,
        })
    }
}

#[derive(Debug)]
pub enum SessionError {
    Json(serde_json::Error),
    /// The login answer carried no usable member under the given name (`"token"`, `"uid"`).
    Missing(&'static str),
    /// A device block built from the wrong number of values; see [`DeviceProfile::from_values`].
    DeviceArity { expected: usize, actual: usize },
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Json(error) => write!(f, "session json: {error}"),
            SessionError::Missing(field) => {
                write!(f, "login answer carries no {field}")
            }
            SessionError::DeviceArity { expected, actual } => write!(
                f,
                "device block takes {expected} values ({}), got {actual}",
                DEVICE_FIELDS.join(", ")
            ),
        }
    }
}

impl std::error::Error for SessionError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> DeviceProfile {
        DeviceProfile::reference("0123456789abcdef0123456789abcdef", 1_793_000_000_000)
    }

    #[test]
    fn reference_device_matches_the_runner_profile() {
        let d = DeviceProfile::reference("abc", 1_790_000_000_000);
        assert_eq!(d.device_name, "Xiaomi M2012K11AC");
        assert_eq!(d.os_version, "14");
        assert_eq!(d.app_version, "7.3.93");
        assert_eq!(d.cpu_model, "arm64-v8a");
        assert_eq!(d.logic_pixel, "393x873");
        assert_eq!(d.physic_pixel, "1080x2400");
        assert_eq!(d.device_id, "abc");
        // 30 days and 3 days before the supplied clock.
        assert_eq!(
            d.app_install_time,
            (1_790_000_000_000i64 - 86_400_000 * 30).to_string()
        );
        assert_eq!(
            d.app_update_time,
            (1_790_000_000_000i64 - 86_400_000 * 3).to_string()
        );
    }

    #[test]
    fn anonymous_session_is_the_logged_out_state() {
        let session = Session::anonymous(device());
        assert_eq!(session.uid, -1);
        assert!(session.token.is_empty());
        assert!(!session.is_logged_in());
    }

    #[test]
    fn a_device_block_round_trips_through_its_value_list() {
        let original = DeviceProfile::reference("0123456789abcdef", 1_793_000_000_000);
        let values: Vec<String> = original.values().iter().map(|v| v.to_string()).collect();
        assert_eq!(values.len(), DEVICE_FIELDS.len());
        assert_eq!(DeviceProfile::from_values(&values).expect("nine values"), original);
    }

    #[test]
    fn a_device_block_of_the_wrong_size_is_an_error_naming_the_fields() {
        // Eight values: the caller's field list has drifted from `DEVICE_FIELDS`.
        let short: Vec<String> = vec!["a".to_string(); 8];
        let error = DeviceProfile::from_values(&short).unwrap_err();
        assert!(matches!(
            error,
            SessionError::DeviceArity {
                expected: 9,
                actual: 8
            }
        ));
        // The message lists the names, so a caller that dropped one can see which.
        let text = error.to_string();
        assert!(text.contains("deviceName"));
        assert!(text.contains("appUpdateTime"));
    }

    #[test]
    fn logged_in_builds_the_document_a_client_holds() {
        let session = Session::logged_in(
            12345,
            "t0ken",
            9617,
            0,
            "13800000000",
            None,
            device(),
        );
        assert_eq!(session.uid, 12345);
        assert!(session.is_logged_in());
        // No override means no `server` key at all, exactly like the CLI's own session file.
        assert!(!session.to_json().expect("json").contains("server"));
        assert_eq!(session.base_url(), DEFAULT_BASE_URL);

        // A blank override is the same as none; a real one is kept and given its trailing slash.
        let blank = Session::logged_in(1, "t", 0, 0, "a", Some("   "), device());
        assert_eq!(blank.server, None);
        let custom = Session::logged_in(1, "t", 0, 0, "a", Some("https://run.example.test"), device());
        assert_eq!(custom.base_url(), "https://run.example.test/");
    }

    #[test]
    fn a_logged_out_client_session_is_the_anonymous_one() {
        // `CoreGateway` built this by hand before: uid -1, no token, the real device block.
        let anonymous = Session::logged_in(-1, "", 0, 0, "", None, device());
        assert_eq!(anonymous, Session::anonymous(device()));
    }

    #[test]
    fn base_url_always_ends_in_a_slash() {
        let mut session = Session::anonymous(device());
        assert_eq!(session.base_url(), DEFAULT_BASE_URL);
        session.server = Some("https://run.example.test".to_string());
        assert_eq!(session.base_url(), "https://run.example.test/");
    }

    #[test]
    fn an_e2e_cli_session_without_sid_reads_as_all_semesters() {
        // The CLI's own session file has uid / token / unid / account / device and no sid.
        let text = concat!(
            r#"{"uid":14689001,"token":"t0ken","unid":18402,"account":"13900000000","#,
            r#""device":{"deviceName":"Xiaomi M2012K11AC","osVersion":"14","#,
            r#""appVersion":"7.3.93","deviceId":"5f7061ef","cpuModel":"arm64-v8a","#,
            r#""logicPixel":"393x873","physicPixel":"1080x2400","#,
            r#""appInstallTime":"1792737588888","appUpdateTime":"1795070388888"}}"#
        );
        let session = Session::from_json(text).expect("parses without sid");
        assert_eq!(session.sid, 0);
        assert_eq!(session.uid, 14689001);
        assert_eq!(session.device.physic_pixel, "1080x2400");
    }

    #[test]
    fn missing_device_is_an_error_not_a_default() {
        // A session with no device block would send empty headers; refuse it instead.
        let text = r#"{"uid":1,"token":"t","unid":0,"sid":0}"#;
        assert!(matches!(
            Session::from_json(text),
            Err(SessionError::Json(_))
        ));
    }

    #[test]
    fn login_data_is_read_with_the_runners_fallbacks() {
        let data = r#"{"token":"6a1c","uid":14689001,"unid":18402}"#;
        let session = Session::from_login_data(data, "13900000000", device()).expect("parses");
        assert_eq!(session.uid, 14689001);
        assert_eq!(session.token, "6a1c");
        assert_eq!(session.unid, 18402);
        assert_eq!(session.account, "13900000000");
        assert_eq!(session.sid, 0);

        // The camelCase and snake_case spellings the server has used.
        let alt = r#"{"accessToken":"t","userId":7}"#;
        let session = Session::from_login_data(alt, "a", device()).expect("parses");
        assert_eq!((session.uid, session.token.as_str()), (7, "t"));
        let snake = r#"{"access_token":"t","id":8,"schoolId":9}"#;
        let session = Session::from_login_data(snake, "a", device()).expect("parses");
        assert_eq!((session.uid, session.unid), (8, 9));
    }

    #[test]
    fn login_data_without_a_token_or_uid_is_an_error() {
        assert!(matches!(
            Session::from_login_data(r#"{"uid":1}"#, "a", device()),
            Err(SessionError::Missing("token"))
        ));
        assert!(matches!(
            Session::from_login_data(r#"{"token":"t","uid":0}"#, "a", device()),
            Err(SessionError::Missing("uid"))
        ));
        // An unid is optional: 0 means "no campus" on the CLI side too.
        let no_unid = Session::from_login_data(r#"{"token":"t","uid":3}"#, "a", device());
        assert_eq!(no_unid.expect("parses").unid, 0);
    }
}
