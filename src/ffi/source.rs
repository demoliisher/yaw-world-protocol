//! The source layer (`source/`): third-party HTTP.
//!
//! Unlike the `data` layer, these functions **send a request**. They take the same JSON-in /
//! JSON-out shape and the same `{"error":...}` for a refused input, but a transport failure is a
//! normal answer, not an error object: `{"ok":false,"failure":"..."}`. That split matters to the
//! caller — "the input was wrong" is a bug in the app, "the CDN timed out" is a Tuesday.
//!
//! `sourceGeojson` is the generic case (fetch the URL you hold, get the text); the school mod has
//! its own fetch-with-parse under `session::school_mod_download_json`.
//!
//! Every entry point builds its own `UreqHttpClient`: no global client, no pool shared across
//! calls. `ureq` pools per `Agent` and this crate has no long-lived one, so a call costs a fresh
//! TLS handshake — the same shape the Kotlin layer had (one client per budget), and it keeps this
//! layer free of process-wide state, which is what makes it testable.

use serde_json::json;

use super::{err, millis_or, number_of, parse_str};

/// `NativeCore.sourceAmap`: reverse-geocode through Amap.
pub fn source_amap_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let latitude = match number_of(&request, "lat") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let longitude = match number_of(&request, "lng") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let key = match request["key"].as_str() {
        Some(key) if !key.trim().is_empty() => key,
        _ => return err("missing key"),
    };
    let budget = millis_or(&request, "timeoutMillis", 4_000);
    let client = crate::http::UreqHttpClient::new();
    match crate::source::geocode::amap_reverse(&client, key, latitude, longitude, budget) {
        Ok(city) => json!({ "ok": true, "city": city }).to_string(),
        Err(failure) => json!({ "ok": false, "failure": failure.to_string() }).to_string(),
    }
}

/// `NativeCore.sourceNominatim`: reverse-geocode through Nominatim.
pub fn source_nominatim_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let latitude = match number_of(&request, "lat") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let longitude = match number_of(&request, "lng") {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let budget = millis_or(&request, "timeoutMillis", 4_000);
    let client = crate::http::UreqHttpClient::new();
    match crate::source::geocode::nominatim_reverse(&client, latitude, longitude, budget) {
        Ok(city) => json!({ "ok": true, "city": city }).to_string(),
        Err(failure) => json!({ "ok": false, "failure": failure.to_string() }).to_string(),
    }
}

/// `NativeCore.sourceGeojson`: one document fetched as text, for a caller that holds the URL
/// itself (a debug overlay document) — the school mod has its own
/// [`crate::ffi::school_mod_download_json`] with parsing included.
pub fn source_geojson_json(input: &str) -> String {
    let request = match parse_str(input) {
        Ok(value) => value,
        Err(message) => return err(&message),
    };
    let url = match request["url"].as_str() {
        Some(url) if !url.is_empty() => url,
        _ => return err("missing url"),
    };
    let budget = millis_or(&request, "timeoutMillis", 45_000);
    let client = crate::http::UreqHttpClient::new();
    match crate::source::fetch_text(
        &client,
        &crate::http::HttpRequest::get(url)
            .timeout(budget)
            .header("Accept", "application/geo+json, application/json")
            .header("User-Agent", crate::source::CDN_USER_AGENT),
    ) {
        Ok(text) => json!({ "ok": true, "geojson": text }).to_string(),
        Err(failure) => json!({ "ok": false, "failure": failure.to_string() }).to_string(),
    }
}

