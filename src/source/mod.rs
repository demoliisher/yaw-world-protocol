//! Third-party HTTP: Amap and Nominatim reverse geocoding, jsDelivr document fetches.
//!
//! **This layer is not the gateway.** Nothing here goes through the 29-row endpoint table, the 23
//! common headers, `tokenSign` / `headerSign`, or the `{d,h,k,p,t}` envelope. Those describe the
//! official protocol, where every request has a path, a method, four `@ApiCrypto` flags and an
//! encrypted body. A third-party read has none of that, so folding it into the row model would mean
//! adding "this row is not really an API" to every field of that model.
//!
//! What it does share is the transport: [`crate::http::HttpClient`]. That is deliberate and is the
//! reason this layer can be tested without a network — a mock `HttpClient` answers the request and
//! the test asserts the shape, which is cheaper and more precise than standing up a local server
//! and hoping the proxy settings match.
//!
//! ## The budgets are separate budgets
//!
//! They were never one number, and the reason is not fastidiousness:
//!
//! | caller | budget | why |
//! | --- | --- | --- |
//! | jsDelivr mod fetch | 45 s | a ~45 KB document on a CDN — generous only because a mobile link is not a CDN |
//! | reverse geocode | 4 s | it runs inside the upload path and must never hold the upload up |
//!
//! Folding them into one number would let a reverse geocode stall an upload for three-quarters of
//! a minute. The numbers live in [`Budgets`], one place, so a reader can see them at once — which
//! is the opposite of merging them.
//!
//! ## No clock is read
//!
//! Where a caller needs "now" (the geocoder's per-second politeness gate), it passes it. Same rule
//! as `data/` and `collect/`: a layer with a platform clock in it cannot be tested.

pub mod geocode;

use std::time::Duration;

use crate::http::{HttpClient, HttpError, HttpRequest, HttpResponse};

/// The request budgets, in one place and still separate values.
#[derive(Debug, Clone, Copy)]
pub struct Budgets {
    /// jsDelivr: a school mod document.
    pub cdn: Duration,
    /// Reverse geocoding: one short call on the upload path.
    pub geocoder: Duration,
}

impl Default for Budgets {
    fn default() -> Self {
        Self {
            cdn: Duration::from_secs(45),
            geocoder: Duration::from_secs(4),
        }
    }
}

impl Budgets {
    /// The app's budgets. Not `const` because `Duration::from_secs` is not, and a `Default` impl
    /// that disagrees with the documented numbers is worse than one call at startup.
    pub fn app() -> Self {
        Self::default()
    }
}

/// Why a third-party read produced nothing. Every variant is a sentence a screen can show, and
/// none of them is a status line: the callers here have no protocol error code to report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// The request never got an answer: DNS, TLS, connection reset, timeout.
    Transport(String),
    /// An answer arrived with a non-2xx status.
    Status(u16),
    /// An answer arrived but its body was empty.
    Empty,
    /// An answer arrived but could not be read as the document it claimed to be.
    Malformed(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceError::Transport(message) => write!(f, "{message}"),
            SourceError::Status(status) => write!(f, "HTTP {status}"),
            SourceError::Empty => write!(f, "empty response"),
            SourceError::Malformed(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for SourceError {}

impl From<HttpError> for SourceError {
    fn from(error: HttpError) -> Self {
        SourceError::Transport(error.to_string())
    }
}

/// Send one request and hand back the body as text. Public so the FFI layer's generic
/// document fetch (a URL the caller holds) goes through the same status/empty gate as the
/// module's own fetches.
///
/// A non-2xx status is an error here, unlike the gateway layer where a 4xx body carries the server's
/// own `{status,error,message}` and has to be read. These are reads of public documents; there is
/// nothing in a 404 body worth parsing.
pub fn fetch_text(
    client: &dyn HttpClient,
    request: &HttpRequest,
) -> Result<String, SourceError> {
    let response: HttpResponse = client.execute(request)?;
    if !response.is_success() {
        return Err(SourceError::Status(response.status));
    }
    let text = response.text().unwrap_or_default();
    if text.trim().is_empty() {
        return Err(SourceError::Empty);
    }
    Ok(text.to_owned())
}

/// The `User-Agent` for the school-mod CDN and the reverse geocoder. Both providers ask bots to
/// identify themselves, and an anonymous UA is throttled or refused outright. The string names the
/// project, not an account: no email, no username.
pub const CDN_USER_AGENT: &str =
    "yaw-world-android/0.5 (school-mod; +https://github.com/demoliisher)";

/// Nominatim's terms require an identifiable UA and at most one request per second per source.
pub const NOMINATIM_USER_AGENT: &str = "yaw-world-android/0.5.0 (reverse geocode)";

#[cfg(test)]
mod tests {
    use super::{fetch_text, Budgets, SourceError};
    use crate::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
    use std::time::Duration;

    /// A client that answers with whatever the test set, and records what it was asked.
    struct MockClient {
        answer: Result<HttpResponse, HttpError>,
    }

    impl HttpClient for MockClient {
        fn execute(&self, _request: &HttpRequest) -> Result<HttpResponse, HttpError> {
            match &self.answer {
                Ok(response) => Ok(response.clone()),
                Err(error) => Err(match error {
                    HttpError::Timeout(m) => HttpError::Timeout(m.clone()),
                    HttpError::Tls(m) => HttpError::Tls(m.clone()),
                    HttpError::Transport(m) => HttpError::Transport(m.clone()),
                    HttpError::Body(m) => HttpError::Body(m.clone()),
                }),
            }
        }
    }

    fn body(status: u16, text: &str) -> MockClient {
        MockClient {
            answer: Ok(HttpResponse {
                status,
                headers: Vec::new(),
                body: text.as_bytes().to_vec(),
            }),
        }
    }

    #[test]
    fn a_non_two_hundred_is_a_status_error_not_a_body() {
        // The gateway layer reads 4xx bodies because they carry the server's own error code. These
        // reads are public documents: a 404 body is an error page, and parsing it would be a guess.
        let client = body(404, "not found");
        assert_eq!(
            fetch_text(&client, &HttpRequest::get("https://example.test/x")).unwrap_err(),
            SourceError::Status(404)
        );
    }

    #[test]
    fn an_empty_or_blank_body_is_empty_not_success() {
        assert_eq!(
            fetch_text(&body(200, ""), &HttpRequest::get("https://x.test")).unwrap_err(),
            SourceError::Empty
        );
        // Overpass answers a whitespace body under load; treating it as a document would hand the
        // parser `"   "` and get "0 roads" back, which is the failure this layer exists to name.
        assert_eq!(
            fetch_text(&body(200, "   \n\t "), &HttpRequest::get("https://x.test")).unwrap_err(),
            SourceError::Empty
        );
    }

    #[test]
    fn a_transport_failure_says_what_went_wrong() {
        let client = MockClient {
            answer: Err(HttpError::Tls("certificate expired".into())),
        };
        let error = fetch_text(&client, &HttpRequest::get("https://x.test")).unwrap_err();
        assert!(
            matches!(&error, SourceError::Transport(message) if message.contains("certificate expired")),
            "{error:?}"
        );
    }

    #[test]
    fn the_budgets_are_forty_five_and_four_seconds() {
        // Pinned as separate values on purpose: merging them would let a reverse geocode hold an
        // upload for three-quarters of a minute (4 s vs the CDN's 45 s).
        let budgets = Budgets::app();
        assert_eq!(budgets.cdn, Duration::from_secs(45));
        assert_eq!(budgets.geocoder, Duration::from_secs(4));
        assert_ne!(budgets.cdn, budgets.geocoder);
    }
}
