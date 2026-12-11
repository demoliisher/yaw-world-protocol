//! Third-party HTTP: the one remaining source is the generic document fetch — a URL the caller
//! holds, taken as text (the school mod download with its parse lives in `session/school.rs`, on
//! top of this layer's `fetch_text`).
//!
//! **This layer is not the gateway.** Nothing here goes through the 29-row endpoint table, the 23
//! common headers, `tokenSign` / `headerSign`, or the `{d,h,k,p,t}` envelope. Those describe the
//! official protocol, where every request has a path, a method, four `@ApiCrypto` flags and an
//! encrypted body. A third-party read has none of that, so folding it into the row model would mean
//! adding "this row is not really an API" to every field of that model.
//!
//! What it does share is the transport: [`crate::http::HttpClient`]. That is deliberate and is the
//! reason this layer can be tested without a network — a scripted `HttpClient` answers the request
//! and the test asserts the shape, which is cheaper and more precise than standing up a local
//! server and hoping the proxy settings match.
//!
//! ## No clock is read
//!
//! Every caller passes its own budget (the school mod's callers name `timeoutMillis`). Same rule
//! as `data/` and `collect/`: a layer with a platform clock in it cannot be tested.

use crate::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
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

/// The `User-Agent` for the school-mod CDN. The provider asks bots to identify themselves, and an
/// anonymous UA is throttled or refused outright. The string names the project, not an account:
/// no email, no username.
pub const CDN_USER_AGENT: &str =
    "yaw-world-android/0.5 (school-mod; +https://github.com/demoliisher)";

#[cfg(test)]
mod tests {
    use super::{fetch_text, SourceError};
    use crate::http::{HttpClient, HttpError, HttpRequest, HttpResponse};

    /// A client that answers with whatever the test set, and records what it was asked.
    struct ScriptedClient {
        answer: Result<HttpResponse, HttpError>,
    }

    impl HttpClient for ScriptedClient {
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

    fn body(status: u16, text: &str) -> ScriptedClient {
        ScriptedClient {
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
        let client = ScriptedClient {
            answer: Err(HttpError::Tls("certificate expired".into())),
        };
        let error = fetch_text(&client, &HttpRequest::get("https://x.test")).unwrap_err();
        assert!(
            matches!(&error, SourceError::Transport(message) if message.contains("certificate expired")),
            "{error:?}"
        );
    }

}
