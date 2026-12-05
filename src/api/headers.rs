//! The 23 common headers, the two MD5 chains over them, and Java's `HashMap` iteration order.
//!
//! `headerSign` is the whitebox envelope of a Gson-serialised
//! `HashMap<String,String>` of the request headers
//! (`net/CommonEncryptionInterceptor.java:437-440`). Gson serialises a `HashMap` in iteration
//! order and does not sort, so the signed plaintext is a function of Java's bucket layout, not
//! of the order the headers were put in. Getting that order wrong changes the bytes the server
//! checks, so [`JavaHashMap`] reproduces the layout instead of approximating it with a sorted
//! map: capacity 16, load factor 0.75, `h ^ (h >>> 16)` spread, and the Java 8 resize split.
//!
//! Every source line referenced here is in `.scratch/jadx-business`:
//!
//! - header block: `hybrid/channel_runtime/net/NativeNetworkCommonHeaders.java:39-128`;
//! - `tokenSign`: `core/o00O00.java:105-119` over `core/o00O00.java:27-52,58-72`;
//! - `pathSign`: `core/Utils.java:259-262`;
//! - `headerSign`: `net/CommonEncryptionInterceptor.java:432-447`.

use crate::session::{DeviceProfile, Session};
use rand::Rng;
use std::collections::HashMap as StdHashMap;

/// `SportJniUtils.getSecretKey(5)` — the salt both MD5 chains append verbatim.
pub const SALT5: &str = crate::api::crypto::SECRET_KEYS[5];

/// Number of headers `NativeNetworkCommonHeaders.build()` produces.
pub const HEADER_COUNT: usize = 23;

/// Header names in the order the official `LinkedHashMap` is built. That order is what goes on
/// the wire; the *signed* order is [`JavaHashMap`]'s, which is different.
pub const HEADER_NAMES: [&str; HEADER_COUNT] = [
    "Accept",
    "Content-Type",
    "appVersion",
    "osType",
    "DeviceId",
    "osVersion",
    "deviceName",
    "IMEI",
    "logicPixel",
    "physicPixel",
    "androidId",
    "blMac",
    "wifiMac",
    "cpuModel",
    "isRoot",
    "appUpdateTime",
    "appInstallTime",
    "nonce",
    "timeStamp",
    "CustomDeviceId",
    "uid",
    "token",
    "tokenSign",
];

/// An ordered header block. Insertion order is preserved because it is the wire order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeaderBlock {
    pairs: Vec<(String, String)>,
}

impl HeaderBlock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, name: &str, value: impl Into<String>) {
        self.pairs.push((name.to_string(), value.into()));
    }

    /// OkHttp `header(name, value)`: replace in place, append when absent.
    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        let value = value.into();
        match self.pairs.iter_mut().find(|(key, _)| key == name) {
            Some(slot) => slot.1 = value,
            None => self.pairs.push((name.to_string(), value)),
        }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    pub fn pairs(&self) -> &[(String, String)] {
        &self.pairs
    }

    pub fn len(&self) -> usize {
        self.pairs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// The plaintext `headerSign` covers: a Gson-serialised `HashMap` of this block, in Java
    /// iteration order. This is byte-for-byte what Java's Gson prints for the same map; the
    /// test module pins the reference fixture.
    pub fn sign_plaintext(&self) -> String {
        let mut map = JavaHashMap::new();
        for (key, value) in &self.pairs {
            map.put(key, value);
        }
        map.to_json()
    }

    /// Iteration order of the equivalent Java `HashMap`, for tests and dumps.
    pub fn sign_order(&self) -> Vec<String> {
        let mut map = JavaHashMap::new();
        for (key, value) in &self.pairs {
            map.put(key, value);
        }
        map.keys().into_iter().map(str::to_string).collect()
    }
}

/// `tokenSign` pre-image: `timeStamp=<ms>&token=<t>&uid=<n>` then the salt, no separator.
///
/// `core/o00O00.OooO0o0` sorts the three keys with `String.CASE_INSENSITIVE_ORDER` (timeStamp,
/// token, uid) and appends the salt to the joined string; `OooO0OO` MD5s the result.
pub fn token_sign_pre_sign(uid: i32, token: &str, time_stamp_ms: u64, salt: &str) -> String {
    format!("timeStamp={time_stamp_ms}&token={token}&uid={uid}{salt}")
}

/// `md5(timeStamp=<ms>&token=<t>&uid=<n><salt5>)`.
pub fn token_sign(uid: i32, token: &str, time_stamp_ms: u64, salt: &str) -> String {
    crate::api::crypto::md5_hex(token_sign_pre_sign(uid, token, time_stamp_ms, salt).as_bytes())
}

/// `md5((origin + "/" + path).replace("https", "http") + salt5)` — `core/Utils.java:259-262`.
///
/// The path is normalised to a leading slash and the origin loses its trailing one, so
/// `origin + path` never doubles the separator.
pub fn path_sign(origin: &str, path: &str, salt: &str) -> String {
    let origin = origin.trim_end_matches('/');
    let path = if path.starts_with('/') {
        path.to_string()
    } else {
        format!("/{path}")
    };
    let base = format!("{origin}{path}").replace("https", "http");
    crate::api::crypto::md5_hex(format!("{base}{salt}").as_bytes())
}

/// The 23 headers, in `NativeNetworkCommonHeaders.build()` order.
///
/// Logged out (`token` empty or `uid < 0`) the official code sends `token: ""`, `uid: "-1"` and
/// an empty `tokenSign`; it does that by skipping the signing branch entirely, which is what the
/// `logged_in` test below pins.
pub fn common_headers(
    session: Option<&Session>,
    device: &DeviceProfile,
    time_stamp_ms: u64,
    nonce: &str,
) -> HeaderBlock {
    let (uid, token) = match session {
        Some(session) => (session.uid, session.token.as_str()),
        None => (-1, ""),
    };
    let token_sign = if token.is_empty() || uid < 0 {
        String::new()
    } else {
        token_sign(uid, token, time_stamp_ms, SALT5)
    };

    let mut headers = HeaderBlock::new();
    headers.push("Accept", "application/json");
    headers.push("Content-Type", "application/json");
    headers.push("appVersion", device.app_version.as_str());
    headers.push("osType", "0");
    headers.push("DeviceId", device.device_id.as_str());
    headers.push("osVersion", device.os_version.as_str());
    headers.push("deviceName", device.device_name.as_str());
    headers.push("IMEI", "");
    headers.push("logicPixel", device.logic_pixel.as_str());
    headers.push("physicPixel", device.physic_pixel.as_str());
    // androidId / blMac / wifiMac are empty in the official block: the app no longer reads
    // them (Android 10+ restrictions) and sends the empty string rather than omitting the key.
    headers.push("androidId", "");
    headers.push("blMac", "");
    headers.push("wifiMac", "");
    headers.push("cpuModel", device.cpu_model.as_str());
    headers.push("isRoot", "0");
    headers.push("appUpdateTime", device.app_update_time.as_str());
    headers.push("appInstallTime", device.app_install_time.as_str());
    headers.push("nonce", nonce);
    headers.push("timeStamp", time_stamp_ms.to_string());
    headers.push("CustomDeviceId", "");
    headers.push("uid", uid.to_string());
    headers.push("token", token);
    headers.push("tokenSign", token_sign);
    headers
}

/// A random UUID in `java.util.UUID.toString()` form, for the `nonce` header.
pub fn nonce_v4() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40; // version 4
    bytes[8] = (bytes[8] & 0x3f) | 0x80; // variant 10
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// `java.lang.String.hashCode()`: `h = 31*h + utf16_code_unit`, wrapping at 32 bits.
pub fn java_string_hash(value: &str) -> i32 {
    let mut hash: i32 = 0;
    for unit in value.encode_utf16() {
        hash = hash.wrapping_mul(31).wrapping_add(unit as i32);
    }
    hash
}

/// `HashMap.hash(key)` on Java 8: `h ^ (h >>> 16)`.
fn spread(hash: i32) -> u32 {
    (hash ^ ((hash as u32 >> 16) as i32)) as u32
}

/// A `java.util.HashMap<String,String>` as far as iteration order is concerned.
///
/// Modelled after the OpenJDK 8 implementation the app ships: default capacity 16, load factor
/// 0.75, `tableSizeFor` rounding, resize on `size > threshold`, and the resize split that keeps
/// each old bin's relative order. Buckets are lists of entry indices; iteration walks the
/// buckets in index order and each bucket in insertion order.
///
/// Bin treeification (a bin of 8+ entries at capacity 64+) is not modelled: with 23 header keys
/// the table is capacity 32 and no bin comes close, and a header block that did would need the
/// tree's red-black ordering, which is not knowable without the full `HashMap` implementation.
#[derive(Debug, Clone)]
pub struct JavaHashMap {
    capacity: usize,
    threshold: usize,
    buckets: Vec<Vec<usize>>,
    entries: Vec<(String, String)>,
    index: StdHashMap<String, usize>,
}

impl Default for JavaHashMap {
    fn default() -> Self {
        Self::new()
    }
}

impl JavaHashMap {
    /// `new HashMap<>()`: no table until the first put.
    pub fn new() -> Self {
        Self {
            capacity: 0,
            threshold: 0,
            buckets: Vec::new(),
            entries: Vec::new(),
            index: StdHashMap::new(),
        }
    }

    /// `put(key, value)` with the value replaced when the key is already present.
    pub fn put(&mut self, key: &str, value: &str) {
        if self.capacity == 0 {
            self.resize();
        }
        let bucket = (spread(java_string_hash(key)) as usize) & (self.capacity - 1);
        if let Some(&existing) = self.index.get(key) {
            self.entries[existing].1 = value.to_string();
            return;
        }
        let entry = self.entries.len();
        self.entries.push((key.to_string(), value.to_string()));
        self.buckets[bucket].push(entry);
        self.index.insert(key.to_string(), entry);
        if self.entries.len() > self.threshold {
            self.resize();
        }
    }

    /// `resize()`: double the table, re-bucket in old order. Equivalent to the Java 8 `lo`/`hi`
    /// split for ordering purposes (a bin splits into two that keep their relative order).
    fn resize(&mut self) {
        let new_capacity = if self.capacity == 0 {
            16
        } else {
            self.capacity * 2
        };
        // (int)(newCap * 0.75f): 12 for 16, 24 for 32.
        let new_threshold = (new_capacity as f32 * 0.75) as usize;
        let mut buckets = vec![Vec::new(); new_capacity];
        for bucket in &self.buckets {
            for &entry in bucket {
                let index = (spread(java_string_hash(&self.entries[entry].0)) as usize)
                    & (new_capacity - 1);
                buckets[index].push(entry);
            }
        }
        self.capacity = new_capacity;
        self.threshold = new_threshold;
        self.buckets = buckets;
    }

    /// Bucket capacity the map settles on, for tests that pin the layout.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Iteration order of the keys.
    pub fn keys(&self) -> Vec<&str> {
        self.buckets
            .iter()
            .flatten()
            .map(|&entry| self.entries[entry].0.as_str())
            .collect()
    }

    /// Iteration order as `(key, value)`.
    pub fn iter(&self) -> Vec<(&str, &str)> {
        self.buckets
            .iter()
            .flatten()
            .map(|&entry| {
                let (key, value) = &self.entries[entry];
                (key.as_str(), value.as_str())
            })
            .collect()
    }

    /// `new Gson().toJson(map)` for a string map: compact, iteration order, HTML-safe escaping.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{");
        for (position, (key, value)) in self.iter().into_iter().enumerate() {
            if position > 0 {
                out.push(',');
            }
            out.push('"');
            gson_escape(key, &mut out);
            out.push_str("\":\"");
            gson_escape(value, &mut out);
            out.push('"');
        }
        out.push('}');
        out
    }
}

/// `Gson`'s string escaping (`JsonWriter.string`). Beyond JSON's minimum it escapes the HTML
/// characters `< > & = '`, which reaches real header values: a Base64 token's `=` padding comes
/// out as `\u003d`, and a plain `serde_json` serialisation would not match.
pub fn gson_escape(value: &str, out: &mut String) {
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{000c}' => out.push_str("\\f"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '=' => out.push_str("\\u003d"),
            '\'' => out.push_str("\\u0027"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            other if (other as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", other as u32));
            }
            other => out.push(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reference fixture: reference device, a fixed nonce, uid 12345 and a short token. The
    /// expected values in this module were captured against Gson 2.11.0 (the version
    /// `converter-gson:2.12.0` pulls), whose `HashMap` iteration order they pin.
    fn fixture_session() -> Session {
        Session {
            uid: 12345,
            token: "abc123def456".to_string(),
            unid: 9617,
            sid: 9617,
            account: "13800000000".to_string(),
            server: None,
            device: DeviceProfile::reference("0123456789abcdef0123456789abcdef", 1_793_000_000_000),
        }
    }

    const FIXTURE_NONCE: &str = "00000000-0000-4000-8000-000000000000";
    const FIXTURE_TIME_STAMP: u64 = 1_793_000_000_000;

    #[test]
    fn token_sign_matches_java() {
        // TOKEN_SIGN 31a0b027411fc98ce6bc52316c5b4456
        assert_eq!(
            token_sign_pre_sign(12345, "abc123def456", FIXTURE_TIME_STAMP, SALT5),
            "timeStamp=1793000000000&token=abc123def456&uid=123452slhe02lsfiwowlcixisla_sls-_slaor"
        );
        assert_eq!(
            token_sign(12345, "abc123def456", FIXTURE_TIME_STAMP, SALT5),
            "31a0b027411fc98ce6bc52316c5b4456"
        );
    }

    #[test]
    fn token_sign_key_order_is_case_insensitive_alphabetical() {
        // "timeStamp" < "token" < "uid" under String.CASE_INSENSITIVE_ORDER. A uid of 0 must
        // still render as a number, not disappear from the pre-image.
        let pre = token_sign_pre_sign(0, "t", 1, "s");
        assert_eq!(pre, "timeStamp=1&token=t&uid=0s");
    }

    #[test]
    fn path_sign_matches_java() {
        // PATH_SIGN 7d85e343c25f86411f082361e6e65830
        assert_eq!(
            path_sign(
                "https://run.gxapp.iydsj.com",
                "api/v70230/runnings/records",
                SALT5
            ),
            "7d85e343c25f86411f082361e6e65830"
        );
        // Same path with a leading slash and an origin with a trailing one: the normalisation
        // must not change the digest.
        assert_eq!(
            path_sign(
                "https://run.gxapp.iydsj.com/",
                "/api/v70230/runnings/records",
                SALT5
            ),
            "7d85e343c25f86411f082361e6e65830"
        );
    }

    /// The pre-computed `sign` values of `.agents/knowledge/run-session-contract.md` §3.3, used verbatim by the five-point body.
    /// `app/.../CheckpointRepository.kt` asks core for exactly this string.
    #[test]
    fn path_sign_matches_the_run_chain_vectors() {
        for (path, expected) in [
            (
                "/api/v560/get/1/distance/2000",
                "45732c140c185c94e096316a297a6065",
            ),
            (
                "/api/v560/get/destinationRun/points",
                "959eb81bf04b7cf124f1a7c58ff5e7c0",
            ),
            (
                "api/v560/get/1/distance/1500",
                "aaea477fee58402c79f9f4d1bbcff3c5",
            ),
        ] {
            assert_eq!(
                path_sign("https://run.gxapp.iydsj.com", path, SALT5),
                expected,
                "{path}"
            );
        }
    }

    #[test]
    fn path_sign_replaces_https_with_http() {
        // Utils.OooO0Oo does String.replace("https","http") on origin+path before hashing.
        assert_eq!(
            path_sign("https://run.gxapp.iydsj.com", "/x", "s"),
            crate::api::crypto::md5_hex(b"http://run.gxapp.iydsj.com/xs")
        );
    }

    #[test]
    fn common_headers_are_the_official_23_in_wire_order() {
        let headers = common_headers(
            Some(&fixture_session()),
            &DeviceProfile::reference(
                "0123456789abcdef0123456789abcdef",
                FIXTURE_TIME_STAMP as i64,
            ),
            FIXTURE_TIME_STAMP,
            FIXTURE_NONCE,
        );
        let names: Vec<&str> = headers.pairs().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(names, HEADER_NAMES.to_vec());
        assert_eq!(headers.len(), HEADER_COUNT);
        assert_eq!(headers.get("appVersion"), Some("7.3.93"));
        assert_eq!(headers.get("isRoot"), Some("0"));
        assert_eq!(headers.get("IMEI"), Some(""));
        assert_eq!(
            headers.get("tokenSign"),
            Some("31a0b027411fc98ce6bc52316c5b4456")
        );
        assert_eq!(headers.get("uid"), Some("12345"));
    }

    #[test]
    fn logged_out_session_sends_empty_token_sign() {
        let device = DeviceProfile::reference("d", FIXTURE_TIME_STAMP as i64);
        let anonymous = Session::anonymous(device.clone());
        let headers = common_headers(Some(&anonymous), &device, FIXTURE_TIME_STAMP, FIXTURE_NONCE);
        assert_eq!(headers.get("uid"), Some("-1"));
        assert_eq!(headers.get("token"), Some(""));
        assert_eq!(headers.get("tokenSign"), Some(""));
        // No session at all is the same branch.
        let none = common_headers(None, &device, FIXTURE_TIME_STAMP, FIXTURE_NONCE);
        assert_eq!(none.get("tokenSign"), Some(""));
        assert_eq!(none.pairs(), headers.pairs());
    }

    #[test]
    fn uid_zero_with_a_token_is_signed() {
        // uid 0 is a legal uid; only uid < 0 is the logged-out sentinel.
        let mut session = fixture_session();
        session.uid = 0;
        let headers = common_headers(
            Some(&session),
            &session.device,
            FIXTURE_TIME_STAMP,
            FIXTURE_NONCE,
        );
        assert_eq!(headers.get("uid"), Some("0"));
        assert_eq!(
            headers.get("tokenSign"),
            Some(token_sign(0, "abc123def456", FIXTURE_TIME_STAMP, SALT5).as_str())
        );
    }

    #[test]
    fn sign_plaintext_is_gson_bytes_in_hash_map_order() {
        let headers = common_headers(
            Some(&fixture_session()),
            &DeviceProfile::reference(
                "0123456789abcdef0123456789abcdef",
                FIXTURE_TIME_STAMP as i64,
            ),
            FIXTURE_TIME_STAMP,
            FIXTURE_NONCE,
        );
        assert_eq!(
            headers
                .sign_order()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec![
                "physicPixel",
                "appVersion",
                "Accept",
                "isRoot",
                "DeviceId",
                "appInstallTime",
                "cpuModel",
                "IMEI",
                "CustomDeviceId",
                "deviceName",
                "appUpdateTime",
                "nonce",
                "token",
                "timeStamp",
                "uid",
                "blMac",
                "osVersion",
                "osType",
                "tokenSign",
                "wifiMac",
                "androidId",
                "Content-Type",
                "logicPixel",
            ]
        );
        assert_eq!(
            headers.sign_plaintext(),
            concat!(
                r#"{"physicPixel":"1080x2400","appVersion":"7.3.93","Accept":"application/json","#,
                r#""isRoot":"0","DeviceId":"0123456789abcdef0123456789abcdef","#,
                r#""appInstallTime":"1790408000000","cpuModel":"arm64-v8a","IMEI":"","#,
                r#""CustomDeviceId":"","deviceName":"Xiaomi M2012K11AC","#,
                r#""appUpdateTime":"1792740800000","nonce":"00000000-0000-4000-8000-000000000000","#,
                r#""token":"abc123def456","timeStamp":"1793000000000","uid":"12345","blMac":"","#,
                r#""osVersion":"14","osType":"0","tokenSign":"31a0b027411fc98ce6bc52316c5b4456","#,
                r#""wifiMac":"","androidId":"","Content-Type":"application/json","#,
                r#""logicPixel":"393x873"}"#
            )
        );
    }

    #[test]
    fn authorization_is_signed_where_java_puts_it() {
        // Retrofit attaches the header before the interceptor runs, so it is part of the sign
        // map; its pinned position is after timeStamp, before uid.
        let mut headers = common_headers(
            Some(&fixture_session()),
            &DeviceProfile::reference(
                "0123456789abcdef0123456789abcdef",
                FIXTURE_TIME_STAMP as i64,
            ),
            FIXTURE_TIME_STAMP,
            FIXTURE_NONCE,
        );
        headers.set("Authorization", "Basic MTM4MDAwMDAwMDA6c2VjcmV0");
        assert_eq!(
            headers.sign_plaintext(),
            concat!(
                r#"{"physicPixel":"1080x2400","appVersion":"7.3.93","Accept":"application/json","#,
                r#""isRoot":"0","DeviceId":"0123456789abcdef0123456789abcdef","#,
                r#""appInstallTime":"1790408000000","cpuModel":"arm64-v8a","IMEI":"","#,
                r#""CustomDeviceId":"","deviceName":"Xiaomi M2012K11AC","#,
                r#""appUpdateTime":"1792740800000","nonce":"00000000-0000-4000-8000-000000000000","#,
                r#""token":"abc123def456","timeStamp":"1793000000000","#,
                r#""Authorization":"Basic MTM4MDAwMDAwMDA6c2VjcmV0","uid":"12345","blMac":"","#,
                r#""osVersion":"14","osType":"0","tokenSign":"31a0b027411fc98ce6bc52316c5b4456","#,
                r#""wifiMac":"","androidId":"","Content-Type":"application/json","#,
                r#""logicPixel":"393x873"}"#
            )
        );
    }

    #[test]
    fn java_string_hash_matches_known_values() {
        assert_eq!(java_string_hash(""), 0);
        assert_eq!(java_string_hash("a"), 97);
        // Java: "Accept".hashCode() 1955373352, "uid" 115792 (pinned from jshell).
        assert_eq!(java_string_hash("Accept"), 1_955_373_352);
        assert_eq!(java_string_hash("uid"), 115_792);
    }

    #[test]
    fn twenty_three_headers_land_in_a_capacity_32_table() {
        let mut map = JavaHashMap::new();
        for name in HEADER_NAMES {
            map.put(name, "x");
        }
        // 13th insert crosses the 12 threshold, so the table doubles once and stops at 32/24.
        assert_eq!(map.capacity(), 32);
        assert_eq!(map.keys().len(), 23);
    }

    #[test]
    fn put_replaces_in_place_without_moving_the_key() {
        let mut map = JavaHashMap::new();
        map.put("uid", "1");
        map.put("token", "t");
        // `keys()` borrows the map, so the order is copied out before the second put.
        let before: Vec<String> = map.keys().into_iter().map(str::to_string).collect();
        map.put("uid", "2");
        let after: Vec<String> = map.keys().into_iter().map(str::to_string).collect();
        assert_eq!(after, before);
        assert_eq!(map.iter().first().map(|(_, v)| *v), Some("2"));
    }

    #[test]
    fn gson_escaping_covers_html_and_quotes() {
        let mut out = String::new();
        gson_escape("a\"b\\c<d>e&f=g'h", &mut out);
        assert_eq!(out, "a\\\"b\\\\c\\u003cd\\u003ee\\u0026f\\u003dg\\u0027h");
        let mut control = String::new();
        gson_escape("\u{0001}\u{2028}", &mut control);
        assert_eq!(control, "\\u0001\\u2028");
    }

    #[test]
    fn gson_escaping_reaches_a_base64_token_padding() {
        // A Base64 token ending in '=' turns into \u003d inside the signed JSON.
        let mut headers = HeaderBlock::new();
        headers.push("token", "YWJj==");
        assert_eq!(headers.sign_plaintext(), r#"{"token":"YWJj\u003d\u003d"}"#);
    }

    #[test]
    fn nonce_is_a_v4_uuid() {
        let nonce = nonce_v4();
        assert_eq!(nonce.len(), 36);
        let parts: Vec<&str> = nonce.split('-').collect();
        assert_eq!(
            parts.iter().map(|p| p.len()).collect::<Vec<_>>(),
            vec![8, 4, 4, 4, 12]
        );
        assert!(parts[2].starts_with('4'));
        assert!(matches!(parts[3].as_bytes()[0], b'8' | b'9' | b'a' | b'b'));
        assert_ne!(nonce, nonce_v4());
    }

    #[test]
    fn set_replaces_and_push_appends() {
        let mut headers = HeaderBlock::new();
        headers.push("a", "1");
        headers.push("a", "2");
        assert_eq!(headers.len(), 2);
        headers.set("a", "3");
        assert_eq!(headers.len(), 2);
        assert_eq!(headers.get("a"), Some("3"));
        headers.set("b", "4");
        assert_eq!(headers.len(), 3);
        assert_eq!(headers.get("b"), Some("4"));
    }
}
