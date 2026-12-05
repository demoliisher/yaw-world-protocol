//! Reverse geocoding: build one request, send it, hand the response to `data::geocode` to read.
//!
//! ## One request per call, on purpose
//!
//! This module sends **exactly one** request. It does not try Amap and then fall back to Nominatim,
//! it does not own a shared deadline, and it does not enforce Nominatim's one-per-second rate limit.
//! All three of those are orchestration, and they stay in the caller (`ReverseGeocoder`):
//!
//! - **The fallback order** is a policy decision the client already had, and keeping it in one place
//!   means a screen can say "Amap answered" or "Nominatim answered" without asking core twice.
//! - **The shared deadline** needs a clock. `withTimeoutOrNull` in the caller already has one, and
//!   splitting a budget across two FFI calls that each see only their own window would silently
//!   double it — a slow Amap plus a slow Nominatim would hold the upload for 8 s, which is exactly
//!   what the 4 s number exists to prevent.
//! - **The rate limit** is process-wide state (when was Nominatim last asked?). An FFI function that
//!   is called once per upload cannot hold it, and putting it in a `static` would make two callers
//!   in one process share a gate they did not agree to.
//!
//! What is left here is the part that has no policy in it: the URL, the parameters, the headers, and
//! the reading of the answer. That is also the part that is easy to get wrong — Amap wants
//! `lng,lat` while the rest of the app is `lat,lng`, and Nominatim refuses anonymous user agents.

use std::time::Duration;

use serde_json::Value;

use crate::data::geocode;
use crate::http::{HttpClient, HttpRequest};
use crate::source::{fetch_text, SourceError, NOMINATIM_USER_AGENT};

/// Amap Web-service reverse geocode. Same fields as the SDK callback the official client uses.
pub const AMAP_REVERSE_URL: &str = "https://restapi.amap.com/v3/geocode/regeo";

/// OpenStreetMap Nominatim `reverse`.
pub const NOMINATIM_REVERSE_URL: &str = "https://nominatim.openstreetmap.org/reverse";

/// Nominatim's politeness interval, exported so the caller's gate and this module's docs agree on
/// the number. Nothing in this module enforces it; see the module docs.
pub const NOMINATIM_MIN_INTERVAL_MILLIS: u64 = 1_000;

/// The `%.6f,%.6f` pair Amap expects: **longitude first**, six decimals.
///
/// The order is the opposite of the app's `(latitude, longitude)` convention everywhere else, which
/// is why it is built in one place with the reason next to it. `Locale.ROOT` in the Kotlin original
/// meant "a dot, never a comma", so this formats with a dot regardless of the process locale.
pub fn amap_location(latitude: f64, longitude: f64) -> String {
    format!("{longitude:.6},{latitude:.6}")
}

/// The Amap request for one coordinate, key and all.
pub fn amap_request(key: &str, latitude: f64, longitude: f64, budget: Duration) -> HttpRequest {
    let url = format!(
        "{AMAP_REVERSE_URL}?key={}&location={}",
        percent_encode(key.trim()),
        percent_encode(&amap_location(latitude, longitude)),
    );
    HttpRequest::get(url)
        .timeout(budget)
        .header("Accept", "application/json")
}

/// The Nominatim request for one coordinate.
///
/// `accept-language=zh-CN` is not decoration: Nominatim answers `display_name` in the local
/// language by default, and the fallback path takes its first segment when no city key is present.
pub fn nominatim_request(latitude: f64, longitude: f64, budget: Duration) -> HttpRequest {
    let url = format!(
        "{NOMINATIM_REVERSE_URL}?format=jsonv2&lat={latitude:.6}&lon={longitude:.6}&accept-language=zh-CN",
    );
    HttpRequest::get(url)
        .timeout(budget)
        .header("Accept", "application/json")
        .header("User-Agent", NOMINATIM_USER_AGENT)
}

/// One Amap reverse-geocode request. Empty string when Amap could not name the place.
///
/// The coordinate gate is applied here as well as in the caller: `lat > 1 && lng > 1` is the dex's
/// own rule, and a request for `(0, 0)` is a request Amap answers with an error.
pub fn amap_reverse(
    client: &dyn HttpClient,
    key: &str,
    latitude: f64,
    longitude: f64,
    budget: Duration,
) -> Result<String, SourceError> {
    if key.trim().is_empty() {
        return Err(SourceError::Transport("no amap key".into()));
    }
    if !geocode::usable_coordinate(latitude, longitude) {
        return Err(SourceError::Transport(
            "coordinate outside the official gate".into(),
        ));
    }
    let text = fetch_text(client, &amap_request(key, latitude, longitude, budget))?;
    Ok(geocode::amap_city(parse_object(&text).as_ref()))
}

/// One Nominatim reverse-geocode request. Empty string when Nominatim could not name the place.
///
/// The caller is responsible for the one-per-second gate; see the module docs.
pub fn nominatim_reverse(
    client: &dyn HttpClient,
    latitude: f64,
    longitude: f64,
    budget: Duration,
) -> Result<String, SourceError> {
    if !geocode::usable_coordinate(latitude, longitude) {
        return Err(SourceError::Transport(
            "coordinate outside the official gate".into(),
        ));
    }
    let text = fetch_text(client, &nominatim_request(latitude, longitude, budget))?;
    Ok(geocode::nominatim_city(parse_object(&text).as_ref()))
}

/// A body that parses into a JSON object, or `None`. `data::geocode` takes `Option<&Value>` and
/// answers `""` for `None`, so a broken body needs no separate error path here.
fn parse_object(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text).ok().filter(Value::is_object)
}

/// `java.net.URLEncoder.encode(s, "UTF-8")` for the characters these URLs contain: unreserved
/// characters pass through, a space becomes `+`, everything else is percent-encoded uppercase.
///
/// Written out rather than pulled from a crate because the one thing that matters is that it match
/// what the Kotlin client sent — Amap keys are hex, but a key with a `+` or `/` in it must not
/// silently become a different key.
pub(crate) fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        amap_location, amap_request, amap_reverse, nominatim_request, nominatim_reverse,
        percent_encode, AMAP_REVERSE_URL, NOMINATIM_REVERSE_URL,
    };
    use crate::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
    use crate::source::SourceError;
    use std::time::Duration;

    /// Answers by URL prefix, and records every request it saw.
    struct MockClient {
        answers: Vec<(String, HttpResponse)>,
        seen: std::cell::RefCell<Vec<HttpRequest>>,
    }

    impl MockClient {
        fn new(answers: Vec<(&str, u16, &str)>) -> Self {
            Self {
                answers: answers
                    .into_iter()
                    .map(|(prefix, status, body)| {
                        (
                            prefix.to_owned(),
                            HttpResponse {
                                status,
                                headers: Vec::new(),
                                body: body.as_bytes().to_vec(),
                            },
                        )
                    })
                    .collect(),
                seen: std::cell::RefCell::new(Vec::new()),
            }
        }

        fn requests(&self) -> Vec<HttpRequest> {
            self.seen.borrow().clone()
        }
    }

    impl HttpClient for MockClient {
        fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
            self.seen.borrow_mut().push(request.clone());
            for (prefix, response) in &self.answers {
                if request.url.starts_with(prefix) {
                    return Ok(response.clone());
                }
            }
            Err(HttpError::Transport("no mock answer".into()))
        }
    }

    const AMAP_OK: &str = r#"{"status":"1","regeocode":{"addressComponent":{"province":"广东省","city":"中山市","district":"五桂山街道"}}}"#;
    const NOMINATIM_OK: &str = r#"{"address":{"city":"中山市"}}"#;
    const BUDGET: Duration = Duration::from_secs(4);

    #[test]
    fn amap_puts_longitude_before_latitude_with_six_decimals() {
        // The one place this crate writes a coordinate in Amap's order. Everywhere else is
        // `(latitude, longitude)`; a swap here asks Amap about a point in the ocean.
        assert_eq!(amap_location(22.479294, 113.416801), "113.416801,22.479294");
        assert_eq!(amap_location(22.5, 113.5), "113.500000,22.500000");
        // Negative coordinates keep the sign and the dot, never a comma.
        assert_eq!(amap_location(-1.5, -2.25), "-2.250000,-1.500000");
    }

    #[test]
    fn amap_answers_with_the_city_segment() {
        let client = MockClient::new(vec![(AMAP_REVERSE_URL, 200, AMAP_OK)]);
        let city = amap_reverse(&client, "deadbeef", 22.479294, 113.416801, BUDGET).unwrap();
        assert_eq!(city, "中山市");
        // Exactly one request: this function does not fall back to anything.
        assert_eq!(client.requests().len(), 1);
    }

    #[test]
    fn a_refusing_amap_is_an_empty_string_and_a_transport_failure_is_an_error() {
        // A 200 with `status:0` is Amap's own refusal: `amap_city` answers `""`, not an error.
        let client = MockClient::new(vec![(
            AMAP_REVERSE_URL,
            200,
            r#"{"status":"0","info":"INVALID_USER_KEY"}"#,
        )]);
        let city = amap_reverse(&client, "bad-key", 22.479294, 113.416801, BUDGET).unwrap();
        assert_eq!(city, "");

        // A transport failure is an error, so the caller can tell "refused" from "never arrived".
        let client = MockClient::new(vec![(AMAP_REVERSE_URL, 500, "")]);
        assert!(matches!(
            amap_reverse(&client, "k", 22.479294, 113.416801, BUDGET),
            Err(SourceError::Status(500))
        ));
    }

    #[test]
    fn an_empty_amap_key_sends_nothing() {
        // The caller is expected to skip Amap entirely when unconfigured; this guard is the second
        // line of defence, so a blank key can never become a request that is certain to fail.
        let client = MockClient::new(vec![(AMAP_REVERSE_URL, 200, AMAP_OK)]);
        assert!(amap_reverse(&client, "  ", 22.479294, 113.416801, BUDGET).is_err());
        assert!(client.requests().is_empty());
    }

    #[test]
    fn nominatim_answers_with_the_city_segment() {
        let client = MockClient::new(vec![(NOMINATIM_REVERSE_URL, 200, NOMINATIM_OK)]);
        let city = nominatim_reverse(&client, 22.479294, 113.416801, BUDGET).unwrap();
        assert_eq!(city, "中山市");
        assert_eq!(client.requests().len(), 1);
    }

    #[test]
    fn a_coordinate_outside_the_official_gate_never_leaves_the_process() {
        // `lat > 1 && lng > 1` is the dex's own gate; (0, 0) is the classic "no fix yet" value.
        let client = MockClient::new(vec![
            (AMAP_REVERSE_URL, 200, AMAP_OK),
            (NOMINATIM_REVERSE_URL, 200, NOMINATIM_OK),
        ]);
        for (lat, lng) in [(0.0, 0.0), (1.0, 1.0), (f64::NAN, 113.0), (22.0, f64::NAN)] {
            assert!(
                amap_reverse(&client, "k", lat, lng, BUDGET).is_err(),
                "({lat}, {lng})"
            );
            assert!(
                nominatim_reverse(&client, lat, lng, BUDGET).is_err(),
                "({lat}, {lng})"
            );
        }
        assert!(client.requests().is_empty(), "nothing was sent");
    }

    #[test]
    fn the_requests_carry_what_the_providers_require() {
        let amap = amap_request("k", 22.0, 113.0, BUDGET);
        assert_eq!(amap.timeout, BUDGET);
        assert!(
            amap.url.contains("location=113.000000%2C22.000000"),
            "{}",
            amap.url
        );

        let nominatim = nominatim_request(22.0, 113.0, BUDGET);
        assert_eq!(nominatim.timeout, BUDGET);
        // Nominatim's terms: an identifiable UA, or the request is refused.
        assert!(nominatim
            .headers
            .iter()
            .any(|(name, value)| name == "User-Agent" && value.contains("yaw-world-android")));
        assert!(nominatim.url.contains("format=jsonv2"));
        assert!(nominatim.url.contains("accept-language=zh-CN"));
    }

    #[test]
    fn percent_encoding_matches_java_url_encoder() {
        // Hex keys pass through; a space is `+`; a `+` or `/` in a key must be escaped, or the key
        // silently becomes a different one.
        assert_eq!(percent_encode("abc123"), "abc123");
        assert_eq!(percent_encode("a b"), "a+b");
        assert_eq!(percent_encode("a+b/c="), "a%2Bb%2Fc%3D");
        assert_eq!(percent_encode("é"), "%C3%A9");
    }
}
