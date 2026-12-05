//! The gateway endpoint table and the encryption policy that goes with it.
//!
//! Every row comes from an annotation in
//! `.scratch/jadx-business/sources/com/zjwh/android_wh_physicalfitness/net/CommonServer.java`.
//! The four policy flags are the `@ApiCrypto` members
//! (`net/ApiCrypto.java`): `encryptBody`, `decryptResponse`, `encryptHeaderSign` (always true in
//! this table), `liteHeaders`. A method without `@ApiCrypto` falls back to the path list in
//! `net/CommonServerManager.java:31-51` ([`NORMAL_URL`]) — see [`is_normal_url`] and the
//! unverified note in [`crate::api::call::prepare`].
//!
//! Paths carry no leading slash because the base URL ends with one. `{name}` placeholders are
//! filled from the call parameters; `query` is appended after the path.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Put,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
        }
    }
}

/// One row of the table. `Copy` so the named constants can be handed out as `&'static Endpoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    /// Table name, also the key the FFI request JSON uses.
    pub name: &'static str,
    pub method: Method,
    /// Path relative to the base URL, `{placeholder}`s allowed.
    pub path: &'static str,
    /// Query string template without the `?`, `{placeholder}`s allowed.
    pub query: Option<&'static str>,
    /// `@ApiCrypto(encryptBody)` / NORMAL_URL fallback.
    pub encrypt_body: bool,
    /// `@ApiCrypto(decryptResponse)` / NORMAL_URL fallback.
    pub decrypt_response: bool,
    /// `@ApiCrypto(liteHeaders)`; true only for `api/v76/datacollection/verify`, which is not
    /// in this table. Carried so the policy is visible where it exists.
    pub lite_headers: bool,
    /// The call carries `Authorization: Basic ...` (the `@Header("Authorization")` overloads).
    pub basic_auth: bool,
}

const fn get(name: &'static str, path: &'static str) -> Endpoint {
    Endpoint {
        name,
        method: Method::Get,
        path,
        query: None,
        encrypt_body: true,
        decrypt_response: true,
        lite_headers: false,
        basic_auth: false,
    }
}

const fn get_query(name: &'static str, path: &'static str, query: &'static str) -> Endpoint {
    Endpoint {
        query: Some(query),
        ..get(name, path)
    }
}

const fn post(name: &'static str, path: &'static str) -> Endpoint {
    Endpoint {
        method: Method::Post,
        ..get(name, path)
    }
}

const fn post_path(name: &'static str, path: &'static str) -> Endpoint {
    // Same as `post`; kept as a separate name for rows whose `path` has placeholders, so a
    // reader can grep for them.
    post(name, path)
}

/// `POST api/v70100/login` — the overload with `@Header("Authorization")`, which the password
/// flow uses.
pub const LOGIN: Endpoint = Endpoint {
    basic_auth: true,
    ..post("login", "api/v70100/login")
};

/// The same path without an `Authorization` header (the other `getLogin` overload,
/// `CommonServer.java:425-427`). Kept separate because the header set, and therefore
/// `headerSign`, differs.
pub const LOGIN_NO_AUTH: Endpoint = post("loginNoAuth", "api/v70100/login");

/// `POST api/config/preLogin` — no `@Body`: the endpoint takes nothing but the header block.
pub const PRE_LOGIN: Endpoint = post("preLogin", "api/config/preLogin");

/// `POST api/v65/security/checkGeeUse` — `{username, uuid, unid:"", type:2}`; `data:false`
/// means a GeeTest slider is required for that uuid.
pub const CHECK_GEE_USE: Endpoint = post("checkGeeUse", "api/v65/security/checkGeeUse");

/// `POST api/v70270/security/geevalidate` — the nine-field GeeTest v4 validation.
pub const GEE_VALIDATE: Endpoint = post("geevalidate", "api/v70270/security/geevalidate");

pub const LOGOUT: Endpoint = post("logout", "api/v6/user/logout");

/// `GET api/v70400/user/info` — the full 57-field profile.
///
/// The path is decided by this row alone: the client names the row (`userInfo`) and no path of
/// its own. `CommonServer.java:659` is the v70400 line; v70390 was the previous generation of
/// the same endpoint and no row carries it.
pub const USER_INFO: Endpoint = get("userInfo", "api/v70400/user/info");

pub const HOME_PAGE_BASE_USER_INFO: Endpoint = get_query(
    "homePageBaseUserInfo",
    "api/v76/user/homePageBaseUserInfo",
    "uid={uid}",
);

/// `POST api/v77/home/page` — body must be `{}`. Carries `semesterInfoModel.sid` and the
/// semester goal, which no other endpoint gives correctly (`.agents/knowledge/api-endpoint-contracts.md` §12).
pub const HOME_PAGE: Endpoint = post("homePage", "api/v77/home/page");

pub const DATA_INDEX: Endpoint = get("dataIndex", "api/v70100/run/data/index");

/// `GET api/v69/student/get/class` — the class a student is bound to (`TeaClassResModel`),
/// read by the teacher-binding screen. No `@ApiCrypto`, and the path is not on `NORMAL_URL`,
/// so the default envelope policy applies.
pub const STUDENT_CLASS: Endpoint = get("studentClass", "api/v69/student/get/class");

/// `POST api/v43/student/cancel/class` — unbind. The method has no `@Body`: only the header
/// block goes out, which is why the caller passes no params.
pub const CANCEL_STUDENT_CLASS: Endpoint =
    post("cancelStudentClass", "api/v43/student/cancel/class");

/// `POST api/v67/student/choose/class` — bind the class chosen on the teacher screen.
pub const CHOOSE_STUDENT_CLASS: Endpoint =
    post("chooseStudentClass", "api/v67/student/choose/class");

pub const HOME_PAGE_HEAD: Endpoint =
    get_query("homePageHead", "api/v70/user/homePageHead", "uid={uid}");

/// `POST api/v55/runnings/recordssummary/semester` — one semester's mileage / count.
pub const SEMESTER_SUMMARY: Endpoint = post(
    "semesterSummary",
    "api/v55/runnings/recordssummary/semester",
);

/// `POST api/v41/running/getPersonalSemesterInfo` — semester list; `semesterGoal` is 0 on the
/// live account, so only the list is useful.
pub const PERSONAL_SEMESTER_INFO: Endpoint = post(
    "personalSemesterInfo",
    "api/v41/running/getPersonalSemesterInfo",
);

/// `POST api/v70230/runnings/records` — `{pageNum,pageSize,sid,type}`, `pageSize` is 20.
pub const RECORDS: Endpoint = post("records", "api/v70230/runnings/records");

/// `POST api/v70320/runnings/get_one_record` — `{uuid,rrid,calculateBadge}`.
pub const RECORD_DETAIL: Endpoint = post("recordDetail", "api/v70320/runnings/get_one_record");

/// `POST api/v70260/runnings/get_one_record` — the previous generation of [`RECORD_DETAIL`].
/// Same policy flags; only the version segment differs, so it is a row of its own rather than
/// a path parameter.
pub const RECORD_DETAIL_LEGACY: Endpoint =
    post("recordDetailLegacy", "api/v70260/runnings/get_one_record");

pub const OBS_TICKET: Endpoint = post("obsTicket", "api/obs/temporary/url");

/// `GET api/v3/getserver/gmttime` — the server clock, read before an upload.
pub const GMT_TIME: Endpoint = get("gmttime", "api/v3/getserver/gmttime");

pub const SAVE_RECORD: Endpoint = post("saveRecord", "api/v70260/runnings/save/record");

/// `POST api/runnings/upload/originalSign` — `{uuid, originalSign}`, the retry after a
/// `save/record` that answers exactly `验证签名失败` (signature verification failed).
pub const ORIGINAL_SIGN: Endpoint = post("originalSign", "api/runnings/upload/originalSign");

/// `POST api/v560/get/{key}/distance/{distance}` — five checkpoint points for a run distance.
/// `{distance}` must come from `runModePolicy.runRuleModel.minDistance`.
pub const FIVE_POINT: Endpoint = post_path("fivePoint", "api/v560/get/{key}/distance/{distance}");

/// `POST api/v560/get/destinationRun/points` — destination-run points. Not live: eight path
/// variants answered 404 while real routes answered 401 (`.agents/knowledge/client-architecture.md` §0 #4).
pub const DESTINATION_RUN_POINTS: Endpoint =
    post("destinationRunPoints", "api/v560/get/destinationRun/points");

/// `POST api/v1/getGeoFenceForRun` — the polygons.
pub const GEOFENCE: Endpoint = post("geofence", "api/v1/getGeoFenceForRun");

/// `GET api/v61101/campus/zonelist?unid=` — campus identities, no polygons.
pub const ZONELIST: Endpoint = get_query("zonelist", "api/v61101/campus/zonelist", "unid={unid}");

/// `POST api/v70103/runModePolicy` — random / sequential / fixed-destination and `minDistance`.
pub const RUN_MODE_POLICY: Endpoint = post("runModePolicy", "api/v70103/runModePolicy");

pub const OBS_ERROR: Endpoint = post("obsError", "api/v1/obs/error");

/// Every row, in `CommonServer.java` order where one exists.
pub const ALL: &[&Endpoint] = &[
    &LOGIN,
    &LOGIN_NO_AUTH,
    &PRE_LOGIN,
    &CHECK_GEE_USE,
    &GEE_VALIDATE,
    &LOGOUT,
    &USER_INFO,
    &HOME_PAGE_BASE_USER_INFO,
    &HOME_PAGE,
    &DATA_INDEX,
    &STUDENT_CLASS,
    &CANCEL_STUDENT_CLASS,
    &CHOOSE_STUDENT_CLASS,
    &HOME_PAGE_HEAD,
    &SEMESTER_SUMMARY,
    &PERSONAL_SEMESTER_INFO,
    &RECORDS,
    &RECORD_DETAIL,
    &RECORD_DETAIL_LEGACY,
    &OBS_TICKET,
    &GMT_TIME,
    &SAVE_RECORD,
    &ORIGINAL_SIGN,
    &FIVE_POINT,
    &DESTINATION_RUN_POINTS,
    &GEOFENCE,
    &ZONELIST,
    &RUN_MODE_POLICY,
    &OBS_ERROR,
];

/// Look up a row by [`Endpoint::name`].
pub fn by_name(name: &str) -> Option<&'static Endpoint> {
    ALL.iter().copied().find(|endpoint| endpoint.name == name)
}

/// `net/CommonServerManager.java:31-51`, verbatim.
///
/// A request whose URL contains one of these strings is sent in the clear (both directions).
/// Most entries are telemetry or third-party hosts; `https://aip.baidubce.com/...` is a full URL,
/// which is why the match is `contains` and not a path prefix test.
pub const NORMAL_URL: [&str; 19] = [
    "api/v76/datacollection/verify",
    "api/v70260/datacollection/ad/pv",
    "api/v76/startup/pv",
    "api/v76/datacollection/err_log",
    "api/v76/datacollection/share",
    "api/v76/datacollection/pv",
    "https://aip.baidubce.com/oauth/2.0/token",
    "https://aip.baidubce.com/rest/2.0/face/v3/detect",
    "api/v620/datacollection/geetest/deviceVerify",
    "api/yqb/v650/encryptData",
    "api/baodai/v650/encryptData",
    "policyBase/baseAPI/sportResource",
    "policyBase/baseAPI/sportMyPagePolicy",
    "ec-scene/api/getPidAndTid",
    "api/lujijin/v61200/encryptData",
    "api/bingbird/v1/unionlogin",
    "api/v70100/run/facecheck/save",
    "api/v70240/run/pv",
    "api/v70380/run/alipay/auth",
];

/// True when the full request URL matches a [`NORMAL_URL`] entry (`String.contains`, the way
/// `OooO00o.OooO0O0` tests it).
///
/// Unverified: the decompiled `OooO00o.OooO0O0` sets its result flag to false after the scan
/// loop, so the shipped bytecode may in fact never exempt anything and always encrypt. The
/// exemption is implemented as documented here because that is the intent the flags encode; a
/// live capture of `api/v76/datacollection/verify` would settle it.
pub fn is_normal_url(url: &str) -> bool {
    NORMAL_URL.iter().any(|normal| url.contains(normal))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins the table so a path edit cannot slip in unnoticed. A row changes only with a
    /// matching change here and a source line in `CommonServer.java`.
    #[test]
    fn endpoint_table_snapshot() {
        let rows: Vec<String> = ALL
            .iter()
            .map(|endpoint| {
                format!(
                    "{} {} {}{}",
                    endpoint.name,
                    endpoint.method.as_str(),
                    endpoint.path,
                    endpoint
                        .query
                        .map(|query| format!("?{query}"))
                        .unwrap_or_default()
                )
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                "login POST api/v70100/login",
                "loginNoAuth POST api/v70100/login",
                "preLogin POST api/config/preLogin",
                "checkGeeUse POST api/v65/security/checkGeeUse",
                "geevalidate POST api/v70270/security/geevalidate",
                "logout POST api/v6/user/logout",
                "userInfo GET api/v70400/user/info",
                "homePageBaseUserInfo GET api/v76/user/homePageBaseUserInfo?uid={uid}",
                "homePage POST api/v77/home/page",
                "dataIndex GET api/v70100/run/data/index",
                "studentClass GET api/v69/student/get/class",
                "cancelStudentClass POST api/v43/student/cancel/class",
                "chooseStudentClass POST api/v67/student/choose/class",
                "homePageHead GET api/v70/user/homePageHead?uid={uid}",
                "semesterSummary POST api/v55/runnings/recordssummary/semester",
                "personalSemesterInfo POST api/v41/running/getPersonalSemesterInfo",
                "records POST api/v70230/runnings/records",
                "recordDetail POST api/v70320/runnings/get_one_record",
                "recordDetailLegacy POST api/v70260/runnings/get_one_record",
                "obsTicket POST api/obs/temporary/url",
                "gmttime GET api/v3/getserver/gmttime",
                "saveRecord POST api/v70260/runnings/save/record",
                "originalSign POST api/runnings/upload/originalSign",
                "fivePoint POST api/v560/get/{key}/distance/{distance}",
                "destinationRunPoints POST api/v560/get/destinationRun/points",
                "geofence POST api/v1/getGeoFenceForRun",
                "zonelist GET api/v61101/campus/zonelist?unid={unid}",
                "runModePolicy POST api/v70103/runModePolicy",
                "obsError POST api/v1/obs/error",
            ]
        );
    }

    #[test]
    fn every_row_is_encrypted_by_default() {
        for endpoint in ALL {
            assert!(endpoint.encrypt_body, "{} encryptBody", endpoint.name);
            assert!(
                endpoint.decrypt_response,
                "{} decryptResponse",
                endpoint.name
            );
            assert!(!endpoint.lite_headers, "{} liteHeaders", endpoint.name);
        }
    }

    #[test]
    fn only_the_login_overloads_are_marked_for_authorization() {
        let with_auth: Vec<&str> = ALL
            .iter()
            .filter(|endpoint| endpoint.basic_auth)
            .map(|endpoint| endpoint.name)
            .collect();
        assert_eq!(with_auth, vec!["login"]);
        assert_eq!(LOGIN.path, LOGIN_NO_AUTH.path);
    }

    #[test]
    fn lookup_by_name_round_trips() {
        for endpoint in ALL {
            let found = by_name(endpoint.name).expect("row is in ALL");
            assert_eq!(found.path, endpoint.path);
        }
        assert!(by_name("nope").is_none());
    }

    #[test]
    fn names_are_unique() {
        let mut names: Vec<&str> = ALL.iter().map(|endpoint| endpoint.name).collect();
        names.sort_unstable();
        let count = names.len();
        names.dedup();
        assert_eq!(names.len(), count);
    }

    #[test]
    fn normal_url_list_is_the_official_nineteen() {
        assert_eq!(NORMAL_URL.len(), 19);
        assert_eq!(NORMAL_URL[0], "api/v76/datacollection/verify");
        assert_eq!(NORMAL_URL[6], "https://aip.baidubce.com/oauth/2.0/token");
    }

    #[test]
    fn normal_url_matches_by_substring_on_the_full_url() {
        assert!(is_normal_url(
            "https://run.gxapp.iydsj.com/api/v76/startup/pv"
        ));
        assert!(is_normal_url(
            "https://run.gxapp.iydsj.com/policyBase/baseAPI/sportResource"
        ));
        assert!(is_normal_url("https://aip.baidubce.com/oauth/2.0/token"));
        assert!(!is_normal_url(
            "https://run.gxapp.iydsj.com/api/v70230/runnings/records"
        ));
        assert!(!is_normal_url(
            "https://run.gxapp.iydsj.com/api/v70100/login"
        ));
    }

    #[test]
    fn no_row_of_the_table_is_exempt() {
        // If this ever fails, the row's encryption policy changed under the pipeline.
        for endpoint in ALL {
            let url = format!("https://run.gxapp.iydsj.com/{}", endpoint.path);
            assert!(!is_normal_url(&url), "{} became NORMAL_URL", endpoint.name);
        }
    }
}
