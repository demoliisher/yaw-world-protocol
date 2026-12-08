//! The school mod: download, parse, and the attributes a signed-in session carries for its campus.
//!
//! A mod is one JSON document per campus, published by `yaw-world-school-modules` over jsDelivr
//! and fetched through [`crate::source::fetch_text`] (the 45 s CDN budget, the CDN `User-Agent`).
//! Parsed, it is the run's whole plan: per-sex policy, the fence, the road features, and the
//! `validTime` window the submission chain judges admission by. The client caches the document
//! text per campus hash and calls the two entries here — **download** when it has no usable copy,
//! **parse** when it does — and then reads the parsed attributes off the answer. No catalog, no
//! second source of truth: the manifest URL and the file URL are computed from the school string
//! by one rule each, and both live in this module.
//!
//! ## Two keys, spelled out once
//!
//! The mod's file name hashes the school string **verbatim** (SHA-256, first seven hex chars, no
//! normalization) — the mods repository's own rule. The client's run-area / road-overlay caches
//! key on the *folded* digest ([`crate::data::school_key::digest_of`]). They are different keys
//! for different stores and must not be confused; the only place the raw hash is computed is
//! [`mod_hash`], and everything else derives from it.
//!
//! ## No state in this module
//!
//! Downloads and parsing are pure functions over their inputs: a caller holds the parsed answer
//! as long as it wants (the Android client keeps it on the session object), and a re-parse costs
//! nothing but the CPU. The one thing that would want a cache — the manifest — is fetched fresh
//! on every download that needs it; jsDelivr serves it from edge caches and the caller is the
//! one that knows when its copy went stale.

use serde::{Deserialize, Serialize};
use std::time::Duration;

use crate::http::HttpClient;
use crate::source::{fetch_text, CDN_USER_AGENT};

/// The mods manifest: `{"<hash7>": ["<ref1>", …]}`, the last ref serving the default version.
pub const MANIFEST_URL: &str =
    "https://cdn.jsdelivr.net/gh/demoliisher/yaw-world-school-modules@main/manifest.json";

/// The mods repository the files live in; a file URL is built from a ref of it.
const MODS_REPO: &str = "https://cdn.jsdelivr.net/gh/demoliisher/yaw-world-school-modules";

/// The hash length the mods repository pins: seven lowercase hex characters.
pub const HASH_CHARS: usize = 7;

/// The mod's file hash: SHA-256 (lowercase hex) of the school string **verbatim** — no
/// normalization — cut to [`HASH_CHARS`]. See the module docs for why this is not
/// [`crate::data::school_key::digest_of`].
pub fn mod_hash(school: &str) -> String {
    crate::crypto::sha256_hex(school.as_bytes()).chars().take(HASH_CHARS).collect()
}

/// One fetched ref step: the manifest lookup and the file download behind one call.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModDownload {
    /// The file hash that was looked up ([`mod_hash`] of the school string).
    pub hash: String,
    /// The ref the file was fetched at: the caller's choice, or the manifest's **last** entry
    /// for the hash when none was given — the newest version, per the manifest's convention.
    pub r#ref: String,
    /// The mod document text, verbatim as the CDN served it (the caller caches this).
    pub text: String,
    /// The parsed attributes — **download reads for you**: the caller that downloads never has
    /// to make a second parse call.
    pub doc: SchoolModDoc,
}

/// Why a download or manifest check produced nothing. Every variant is a sentence a screen can show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum ModError {
    /// The school string was blank: no hash can be computed, no lookup can run.
    NoSchool,
    /// The manifest answered but listed no refs for this school: a configuration gap in the
    /// mods repository, not a network failure.
    NotPublished { hash: String },
    /// The manifest itself failed to arrive or parse.
    Manifest(String),
    /// The file download failed.
    Download(String),
    /// The file arrived but is not a usable mod; the message names the missing section.
    Parse(String),
}

impl std::fmt::Display for ModError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModError::NoSchool => write!(f, "no school name to look up"),
            ModError::NotPublished { hash } => write!(f, "no published mod for {hash}"),
            ModError::Manifest(cause) => write!(f, "mods manifest: {cause}"),
            ModError::Download(cause) => write!(f, "mod download: {cause}"),
            ModError::Parse(cause) => write!(f, "{cause}"),
        }
    }
}

/// Manifest check: the ref list one school's manifest entry carries, document order (oldest
/// first, **newest last**). The client shows this list for ref switching and decides itself
/// whether a download is needed at all.
pub fn manifest_refs(
    client: &dyn HttpClient,
    school: &str,
    budget: Duration,
) -> Result<(String, Vec<String>), ModError> {
    let hash = mod_hash(school);
    if hash.is_empty() {
        // sha256_hex of any byte string is 64 chars, so this branch is unreachable today; it is
        // the loud version of "the hash rule changed" rather than a silent 7-char filename.
        return Err(ModError::NoSchool);
    }
    let manifest = fetch_text(
        client,
        &crate::http::HttpRequest::get(MANIFEST_URL)
            .timeout(budget)
            .header("Accept", "application/json")
            .header("User-Agent", CDN_USER_AGENT),
    )
    .map_err(|error| ModError::Manifest(error.to_string()))?;
    let refs = parse_manifest_refs(&manifest, &hash).map_err(ModError::Manifest)?;
    if refs.is_empty() {
        return Err(ModError::NotPublished { hash });
    }
    Ok((hash, refs))
}

/// Download: the mod file at `at_ref` (the caller's pick, e.g. a switch the runner made), or at the
/// manifest's newest ref when none was given. **Download reads for you** — the answer carries
/// the parsed attributes next to the verbatim text, so a client that downloads never parses
/// again. Whether this runs at all is the client's call: a caller holding a usable cached copy
/// calls [`parse_mod`] on it and never touches the network.
///
/// `budget` applies to **each** GET (manifest + file), not to their sum: a caller watching a
/// wall clock holds the deadline itself, and splitting one budget across two FFI-visible calls
/// would silently halve it.
pub fn download_mod(
    client: &dyn HttpClient,
    school: &str,
    budget: Duration,
    at_ref: Option<&str>,
) -> Result<ModDownload, ModError> {
    let (hash, r#ref) = match at_ref.filter(|r| !r.is_empty()) {
        Some(chosen) => (mod_hash(school), chosen.to_string()),
        None => {
            let (hash, mut refs) = manifest_refs(client, school, budget)?;
            let last = refs.pop().unwrap_or_default();
            (hash, last)
        }
    };
    if hash.is_empty() {
        return Err(ModError::NoSchool);
    }
    let url = format!("{MODS_REPO}@{ref}/collected/{hash}.json");
    let text = fetch_text(
        client,
        &crate::http::HttpRequest::get(&url)
            .timeout(budget)
            .header("Accept", "application/json")
            .header("User-Agent", CDN_USER_AGENT),
    )
    .map_err(|error| ModError::Download(error.to_string()))?;
    let doc = parse_mod(&text).map_err(ModError::Parse)?;
    Ok(ModDownload {
        hash,
        r#ref,
        text,
        doc,
    })
}

/// The ref list one manifest entry carries, in document order (newest last). An absent entry is
/// an empty list — the caller decides what "not published" means for it.
fn parse_manifest_refs(manifest: &str, hash: &str) -> Result<Vec<String>, String> {
    let root: serde_json::Value = serde_json::from_str(manifest).map_err(|e| e.to_string())?;
    let obj = root
        .as_object()
        .ok_or_else(|| "manifest is not a JSON object".to_string())?;
    let empty = Vec::new();
    let refs = obj
        .get(hash)
        .and_then(serde_json::Value::as_array)
        .unwrap_or(&empty);
    Ok(refs
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_string)
        .collect())
}

// ---- the parsed attributes ---------------------------------------------------------------------

/// The per-sex rule values the record page judges a preview against, expanded from the mod's
/// folded `policy` object (the consumer-shaped one object the mods repository publishes —
/// `paceBand` / `cadenceBand` / `distanceBandBySex` / …; the shape and the source-field mapping
/// are pinned by that repository's README).
///
/// Units are the rule's own: `speed_top` / `speed_bottom` are **min/km** floats (`speed_top` the
/// fastest allowed, `paceBand[0]`), `step_top` / `step_bottom` are **steps per minute**
/// (`cadenceBand[1]` / `cadenceBand[0]`). A band the mod does not carry reads `0`, which the
/// callers treat as "no threshold to fail on".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RuleBand {
    /// `paceBand[0]`, min/km: the fastest allowed pace.
    pub speed_top: f64,
    /// `paceBand[1]`, min/km: the slowest pace that still scores.
    pub speed_bottom: f64,
    /// `cadenceBand[1]`, steps per minute: the ceiling.
    pub step_top: i32,
    /// `cadenceBand[0]`, steps per minute: the floor.
    pub step_bottom: f64,
    /// `minRunSeconds`, seconds: the shortest scored run.
    pub min_run_time: i32,
    /// `distanceBandBySex[sex][1]`, metres: the daily scored-run cap.
    pub day_goal: f64,
    /// The scored-run season's first span through its deadline (`semesterWindows[0]`, the
    /// **newest** window — consumers read the head, older entries stay as history). `None` when
    /// the mod carries no semester window yet. The deadline is the semester `endDate`'s calendar
    /// day — the server's 23:59:59 truncation is a storage detail, not part of the value.
    pub valid_date: Option<ValidDateSpan>,
}

/// One `validTime` window as the mod carries it: `["06:00:00","21:00:00"]`, a two-element
/// ascending pair of clock strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidTimeSpan {
    pub start: String,
    pub end: String,
}

/// The scored-run season window (`semesterWindows[0]`): same `{"start","end"}` shape as a
/// [`ValidTimeSpan`], but date strings (`"2026-09-15"`) instead of clock times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidDateSpan {
    pub start: String,
    pub end: String,
}

/// `meta.address`: the campus's address **as one string, verbatim from the official client's
/// records page** — the format the server has already accepted for a scored run (usually the
/// prefecture-city name, "中山市"; another campus may show a district or a full path: copy it,
/// level included).
///
/// It rides the mod because a campus run's answer is the campus's own address — more constant
/// than the mod's `policy` or `fence` — so the client reads it instead of reverse-geocoding
/// per run.

/// The parsed mod: the attributes a session reads off its campus.
///
/// Built by [`parse_mod`] from the document text, so a client can re-parse a cached copy at any
/// time and a failed parse names the section that was missing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchoolModDoc {
    /// The mod's `meta.school` — the campus label, and the string the file hash was
    /// computed over.
    pub school: String,
    /// Both sexes' bands, expanded from the mod's folded `policy` object into the mod's own
    /// units, **indexed by the server's `sex` value**: index 0 is sex 0 (female), index 1 is
    /// sex 1 (male) — the same index `distanceBandBySex` uses.
    pub policy: [RuleBand; 2],
    /// The `validTime` spans, verbatim `{"start","end"}` pairs, in document order. The
    /// submission chain resolves them onto a concrete Beijing day (`ValidWindow::of_day`).
    pub valid_time: Vec<ValidTimeSpan>,
    /// Fence points, `[lat, lng]` GCJ-02, in document order.
    pub fence_points: Vec<(f64, f64)>,
    /// The `roads` segment, verbatim — the overlay's FeatureCollection and the sim's plan share
    /// one body, so neither can drift from the other.
    pub roads: serde_json::Value,
    /// `meta.updatedAt` when the mod carries one.
    pub updated_at: Option<String>,
    /// `meta.address` when the mod carries one — the campus's address string, verbatim from the
    /// official records page. Older mods predate the field: it is **omitted from the answer**
    /// (not serialized as `null`), so a Gson caller that reads it as a string cannot trip over a
    /// `JsonNull`. The upload then writes the official empty-geocode failure state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

/// Why a document is not a usable mod: the missing section's own name.
pub fn parse_mod(text: &str) -> Result<SchoolModDoc, String> {
    let root: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("mod is not valid JSON: {e}"))?;
    let obj = root.as_object().ok_or("mod is not a JSON object")?;

    let school = obj
        .get("meta")
        .and_then(|meta| meta.get("school"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if school.is_empty() {
        return Err("mod is missing meta.school".to_string());
    }

    let policy = obj
        .get("policy")
        .and_then(serde_json::Value::as_object)
        .ok_or("mod is missing policy")?;
    let parsed = [rule_band(policy, 0)?, rule_band(policy, 1)?];
    let valid_time: Vec<ValidTimeSpan> = policy
        .get("timeWindows")
        .and_then(serde_json::Value::as_array)
        .map(|spans| {
            spans
                .iter()
                .enumerate()
                .map(|(index, span)| {
                    let pair = span.as_array().filter(|a| a.len() == 2).ok_or_else(|| {
                        format!("timeWindows[{index}] is not [\"HH:mm:ss\", \"HH:mm:ss\"]")
                    })?;
                    let start = pair[0].as_str().ok_or_else(|| {
                        format!("timeWindows[{index}].start is not a clock string")
                    })?;
                    let end = pair[1].as_str().ok_or_else(|| {
                        format!("timeWindows[{index}].end is not a clock string")
                    })?;
                    Ok::<_, String>(ValidTimeSpan { start: start.to_string(), end: end.to_string() })
                })
                .collect::<Result<_, _>>()
        })
        .transpose()?
        .unwrap_or_default();

    let fence = obj
        .get("fence")
        .and_then(serde_json::Value::as_object)
        .ok_or("mod is missing fence")?;
    let points = fence
        .get("points")
        .and_then(serde_json::Value::as_array)
        .ok_or("fence is missing points")?;
    let mut fence_points = Vec::with_capacity(points.len());
    for point in points {
        let pair = point.as_array().filter(|a| a.len() >= 2).ok_or("fence vertex is not a coordinate pair")?;
        let lat = pair[0].as_f64().ok_or("fence vertex is not a number")?;
        let lng = pair[1].as_f64().ok_or("fence vertex is not a number")?;
        fence_points.push((lat, lng));
    }
    if fence_points.len() < 3 {
        return Err("fence has fewer than 3 vertices".to_string());
    }

    let roads = obj
        .get("roads")
        .filter(|r| r.is_object())
        .ok_or("mod is missing roads")?
        .clone();

    let updated_at = obj
        .get("meta")
        .and_then(|m| m.get("updatedAt"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);

    let address = obj
        .get("meta")
        .and_then(|m| m.get("address"))
        .map(|value| {
            value.as_str().map(str::to_string).ok_or_else(|| {
                "meta.address: not a string — the contract is one verbatim string".to_string()
            })
        })
        .transpose()?;

    Ok(SchoolModDoc {
        school: school.to_string(),
        policy: [parsed[0].clone(), parsed[1].clone()],
        valid_time,
        fence_points,
        roads,
        updated_at,
        address,
    })
}

/// One sex's band out of the folded policy object. The campus-level bands read once; only the
/// distance band indexes by sex. A band that is not a two-element pair is refused — the mods
/// repository's validator pins the shape, so a stray value is a broken mod, not a lenient read.
fn rule_band(policy: &serde_json::Map<String, serde_json::Value>, sex: usize) -> Result<RuleBand, String> {
    let band = |key: &str| -> Result<(f64, f64), String> {
        let pair = policy
            .get(key)
            .and_then(serde_json::Value::as_array)
            .filter(|a| a.len() == 2)
            .ok_or_else(|| format!("policy is missing {key} (a two-element band)"))?;
        let low = pair[0].as_f64().ok_or_else(|| format!("{key}[0] is not a number"))?;
        let high = pair[1].as_f64().ok_or_else(|| format!("{key}[1] is not a number"))?;
        Ok((low, high))
    };
    let pace = band("paceBand")?;
    let cadence = band("cadenceBand")?;
    let distances = policy
        .get("distanceBandBySex")
        .and_then(serde_json::Value::as_array)
        .filter(|a| a.len() == 2)
        .ok_or("policy is missing distanceBandBySex (two per-sex bands)")?;
    let slot = distances
        .get(sex)
        .and_then(serde_json::Value::as_array)
        .filter(|a| a.len() == 2)
        .ok_or_else(|| format!("distanceBandBySex[{sex}] is not a two-element band"))?;
    if slot[0].as_f64().is_none() {
        return Err("distanceBandBySex[sex][0] is not a number".to_string());
    }
    let day_goal = slot[1].as_f64().ok_or_else(|| "distanceBandBySex[sex][1] is not a number")?;
    let min_run_time = policy
        .get("minRunSeconds")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0) as i32;
    let season = policy.get("semesterWindows").and_then(serde_json::Value::as_array).and_then(|windows| {
        // Newest first: the consumer reads the head span. A window that is not a pair of date
        // strings is refused — the validator pins the shape.
        windows.first().and_then(|span| span.as_array()).filter(|a| a.len() == 2).map(|pair| {
            let start = pair[0].as_str().ok_or_else(|| "semesterWindows[0][0] is not a date string")?;
            let end = pair[1].as_str().ok_or_else(|| "semesterWindows[0][1] is not a date string")?;
            Ok::<_, String>(ValidDateSpan { start: start.to_string(), end: end.to_string() })
        })
    }).transpose()?;
    Ok(RuleBand {
        speed_top: pace.0,
        speed_bottom: pace.1,
        step_top: cadence.1 as i32,
        step_bottom: cadence.0,
        min_run_time,
        day_goal,
        valid_date: season,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
    use std::cell::RefCell;

    /// A client answering a scripted list of bodies in order, recording the URLs it saw.
    struct MockClient {
        answers: Vec<Result<(u16, String), String>>,
        seen: RefCell<Vec<String>>,
    }

    impl HttpClient for MockClient {
        fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
            self.seen.borrow_mut().push(request.url.clone());
            let Some(answer) = self.answers.get(self.seen.borrow().len() - 1) else {
                return Err(HttpError::Transport("no scripted answer".into()));
            };
            match answer {
                Ok((status, body)) => Ok(HttpResponse {
                    status: *status,
                    headers: Vec::new(),
                    body: body.as_bytes().to_vec(),
                }),
                Err(message) => Err(HttpError::Transport(message.clone())),
            }
        }
    }

    fn mod_text() -> String {
        serde_json::json!({
            "meta": {"school": "Test University Main Campus", "updatedAt": "2026-12-04"},
            "policy": {
                "paceBand": [2.17, 10.0],
                "cadenceBand": [60, 300],
                "distanceBandBySex": [[1000, 5000.0], [1500, 8000.0]],
                "minRunSeconds": 360,
                "timeWindows": [["06:00:00", "21:00:00"]],
                "semesterWindows": [["2026-09-15", "2026-12-27"]]
            },
            "fence": {"points": [[22.4, 113.4], [22.5, 113.4], [22.5, 113.5]]},
            "roads": {"type": "FeatureCollection", "features": []}
        })
        .to_string()
    }

    #[test]
    fn the_mod_hash_is_the_raw_spelling_not_the_fold() {
        // The mods repository pins the file name over the verbatim string; the folded digest of
        // the same name is a different key and must never leak into a file URL.
        let raw = super::mod_hash("Demo University Main Campus");
        let folded = crate::data::school_key::digest_of("Demo University Main Campus");
        assert_ne!(raw, folded.chars().take(HASH_CHARS).collect::<String>());
        assert_eq!(raw.len(), HASH_CHARS);
        assert!(raw.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        // SHA-256 of the raw bytes, cut to seven: pinned against an independent computation.
        assert_eq!(super::mod_hash("x"), "2d71164");
    }

    #[test]
    fn a_manifest_check_returns_the_whole_ref_list_oldest_first() {
        let hash = mod_hash("Test University Main Campus");
        let manifest = serde_json::json!({ hash.clone(): ["7340b10", "olderref"] }).to_string();
        let client = MockClient {
            answers: vec![Ok((200, manifest))],
            seen: RefCell::new(Vec::new()),
        };
        let (got, refs) = manifest_refs(&client, "Test University Main Campus", Duration::from_secs(45)).expect("refs");
        assert_eq!(got, hash);
        assert_eq!(refs, vec!["7340b10".to_string(), "olderref".to_string()]);
        assert!(client.seen.borrow()[0].ends_with("manifest.json"));
    }

    #[test]
    fn a_download_walks_manifest_then_file_and_reads_for_you() {
        let hash = mod_hash("Test University Main Campus");
        let manifest = serde_json::json!({ hash.clone(): ["7340b10", "olderref"] }).to_string();
        let client = MockClient {
            answers: vec![Ok((200, manifest)), Ok((200, mod_text()))],
            seen: RefCell::new(Vec::new()),
        };
        let fetch = download_mod(&client, "Test University Main Campus", Duration::from_secs(45), None).expect("fetch");
        assert_eq!(fetch.r#ref, "olderref", "the last ref is the newest version");
        assert!(fetch.text.contains("\"Test University Main Campus\""));
        // Download reads for you: the parsed attributes ride the answer.
        assert_eq!(fetch.doc.school, "Test University Main Campus");
        assert_eq!(fetch.doc.policy[1].speed_top, 2.17);
        let seen = client.seen.borrow().clone();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].ends_with("manifest.json"));
        assert!(seen[1].contains("@olderref/collected/"), "the file URL carries the ref");
    }

    #[test]
    fn a_download_at_a_chosen_ref_skips_the_manifest() {
        let client = MockClient {
            answers: vec![Ok((200, mod_text()))],
            seen: RefCell::new(Vec::new()),
        };
        let fetch =
            download_mod(&client, "Test University Main Campus", Duration::from_secs(45), Some("7340b10"))
                .expect("fetch");
        assert_eq!(fetch.r#ref, "7340b10");
        // Ref switching: only the file was fetched, the manifest was never consulted.
        assert_eq!(client.seen.borrow().len(), 1);
        assert!(client.seen.borrow()[0].contains("@7340b10/collected/"));
    }

    #[test]
    fn meta_address_rides_the_doc_when_the_mod_carries_it() {
        let text = serde_json::json!({
            "meta": {"school": "Test University Main Campus",
                     "address": "中山市"},
            "policy": {
                "paceBand": [2.17, 10.0], "cadenceBand": [60, 300],
                "distanceBandBySex": [[1000, 5000.0], [1500, 8000.0]]
            },
            "fence": {"points": [[22.4, 113.4], [22.5, 113.4], [22.5, 113.5]]},
            "roads": {"type": "FeatureCollection", "features": []}
        })
        .to_string();
        let address = parse_mod(&text).expect("parse").address.expect("address");
        // Verbatim from the official records page — the server's own accepted spelling.
        assert_eq!(address, "中山市");
    }

    #[test]
    fn a_structured_address_is_a_named_error() {
        // The three-segment shape was the old contract; an author pasting it gets an error that
        // names the field and the expected shape, not a silent misread.
        let text = serde_json::json!({
            "meta": {"school": "Test University Main Campus",
                     "address": {"province": "广东省", "city": "中山市", "district": ""}},
            "policy": {
                "paceBand": [2.17, 10.0], "cadenceBand": [60, 300],
                "distanceBandBySex": [[1000, 5000.0], [1500, 8000.0]]
            },
            "fence": {"points": [[22.4, 113.4], [22.5, 113.4], [22.5, 113.5]]},
            "roads": {"type": "FeatureCollection", "features": []}
        })
        .to_string();
        let error = parse_mod(&text).expect_err("the structured shape is refused");
        assert!(error.contains("meta.address"), "{error}");
    }

    #[test]
    fn a_mod_without_meta_address_answers_none() {
        // The old mods predate the field; the upload writes the official empty-geocode state.
        let doc = parse_mod(&mod_text()).expect("parse");
        assert_eq!(doc.address, None);
        // And the answer omits the key entirely, not `"address": null` — a Gson caller reading
        // the doc as an object would otherwise throw on the JsonNull (seen on device 2026-12).
        let json = serde_json::to_string(&doc).unwrap();
        assert!(!json.contains("address"), "{json}");
    }

    #[test]
    fn a_broken_meta_address_names_the_field() {
        let mut root: serde_json::Value = serde_json::from_str(&mod_text()).unwrap();
        root["meta"]["address"] = serde_json::json!({"province": 3});
        let error = parse_mod(&root.to_string()).unwrap_err();
        assert!(error.contains("meta.address"), "{error}");
    }

    #[test]
    fn a_school_without_an_entry_is_not_published_not_broken() {
        let manifest = serde_json::json!({"other": ["ref"]}).to_string();
        let client = MockClient {
            answers: vec![Ok((200, manifest))],
            seen: RefCell::new(Vec::new()),
        };
        let error = manifest_refs(&client, "an unpublished school", Duration::from_secs(45)).unwrap_err();
        assert!(matches!(error, ModError::NotPublished { .. }));
    }

    #[test]
    fn a_manifest_failure_is_its_own_case() {
        let client = MockClient {
            answers: vec![Err("connection reset".to_string())],
            seen: RefCell::new(Vec::new()),
        };
        assert!(matches!(
            manifest_refs(&client, "whatever", Duration::from_secs(45)),
            Err(ModError::Manifest(_))
        ));
        // A non-2xx manifest is the same case: a 404 body is not a manifest.
        let client = MockClient {
            answers: vec![Ok((404, "gone".to_string()))],
            seen: RefCell::new(Vec::new()),
        };
        assert!(matches!(
            manifest_refs(&client, "whatever", Duration::from_secs(45)),
            Err(ModError::Manifest(_))
        ));
    }

    #[test]
    fn a_download_of_an_unparsable_file_is_a_parse_error_not_a_download_error() {
        let hash = mod_hash("Test University Main Campus");
        let manifest = serde_json::json!({ hash.clone(): ["ref"] }).to_string();
        let client = MockClient {
            answers: vec![Ok((200, manifest)), Ok((200, "{\"school\":\"\"}".to_string()))],
            seen: RefCell::new(Vec::new()),
        };
        let error =
            download_mod(&client, "Test University Main Campus", Duration::from_secs(45), None).unwrap_err();
        assert!(matches!(error, ModError::Parse(cause) if cause.contains("school")));
    }

    #[test]
    fn a_parse_reads_both_genders_the_window_and_the_fence() {
        let doc = parse_mod(&mod_text()).expect("parses");
        assert_eq!(doc.school, "Test University Main Campus");
        // Campus-level bands expand to both sexes alike.
        assert_eq!(doc.policy[1].speed_top, 2.17);
        assert_eq!(doc.policy[1].step_top, 300);
        assert_eq!(doc.policy[1].min_run_time, 360);
        // The distance band indexes by sex.
        assert_eq!(doc.policy[1].day_goal, 8000.0);
        assert_eq!(doc.policy[0].day_goal, 5000.0);
        assert_eq!(doc.policy[0].speed_top, 2.17);
        // The semester window rides the head of `semesterWindows` to both sexes alike.
        assert_eq!(
            doc.policy[1].valid_date,
            Some(ValidDateSpan { start: "2026-09-15".into(), end: "2026-12-27".into() })
        );
        assert_eq!(
            doc.policy[0].valid_date,
            Some(ValidDateSpan { start: "2026-09-15".into(), end: "2026-12-27".into() })
        );
        assert_eq!(doc.valid_time.len(), 1);
        assert_eq!(doc.valid_time[0].start, "06:00:00");
        assert_eq!(doc.valid_time[0].end, "21:00:00");
        assert_eq!(doc.fence_points.len(), 3);
        assert_eq!(doc.fence_points[0], (22.4, 113.4));
        assert_eq!(doc.updated_at.as_deref(), Some("2026-12-04"));
        // The roads segment rides verbatim.
        assert_eq!(doc.roads["type"], "FeatureCollection");
    }

    #[test]
    fn a_missing_section_names_itself() {
        for (text, section) in [
            (r#"{"meta":{}}"#, "meta.school"),
            (r#"{"meta":{"school":"x"}}"#, "policy"),
            (r#"{"meta":{"school":"x"},"policy":[]}"#, "missing policy"),
            (r#"{"meta":{"school":"x"},"policy":{}}"#, "paceBand"),
            (r#"{"meta":{"school":"x"},"policy":{"paceBand":[2.17,10.0]}}"#, "cadenceBand"),
            (
                r#"{"meta":{"school":"x"},"policy":{"paceBand":[2.17,10.0],"cadenceBand":[60,300],"distanceBandBySex":[[1000,5000.0]]}}"#,
                "two per-sex bands",
            ),
            (
                r#"{"meta":{"school":"x"},"policy":{"paceBand":[2.17,10.0],"cadenceBand":[60,300],"distanceBandBySex":[[1000,5000.0],[1500,8000.0]]}}"#,
                "fence",
            ),
            (
                r#"{"meta":{"school":"x"},"policy":{"paceBand":[2.17,10.0],"cadenceBand":[60,300],"distanceBandBySex":[[1000,5000.0],[1500,8000.0]]},"fence":{"points":[[1,1],[2,2]]}}"#,
                "3 vertices",
            ),
            (
                r#"{"meta":{"school":"x"},"policy":{"paceBand":[2.17,10.0],"cadenceBand":[60,300],"distanceBandBySex":[[1000,5000.0],[1500,8000.0]]},"fence":{"points":[[1,1],[2,2],[3,3]]}}"#,
                "roads",
            ),
            (r#"{"meta":{"school":""}}"#, "meta.school"),
            ("not json", "not valid JSON"),
        ] {
            let error = parse_mod(text).unwrap_err();
            assert!(error.contains(section), "{section}: {error}");
        }
    }

    #[test]
    fn rules_without_windows_or_a_season_parse_to_empty_and_none() {
        let mut root: serde_json::Value = serde_json::from_str(&mod_text()).unwrap();
        root["policy"].as_object_mut().unwrap().remove("timeWindows");
        root["policy"].as_object_mut().unwrap().remove("semesterWindows");
        let doc = parse_mod(&root.to_string()).expect("parses");
        assert!(doc.valid_time.is_empty(), "no window is a fact, not an error");
        assert_eq!(doc.policy[1].valid_date, None);
    }
}
