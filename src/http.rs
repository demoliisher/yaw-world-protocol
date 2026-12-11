//! Blocking HTTP for the gateway calls: one request in, one response out.
//!
//! `ureq` on `rustls`, deliberately without `reqwest`/`tokio`. The core is loaded as a cdylib
//! by the Android client and called on a background thread; an async runtime would put a
//! reactor inside a library that has no business owning one.
//!
//! The two call shapes the run domain needs are not the same request:
//!
//! - GET downloads follow up to [`MAX_REDIRECTS`] redirects, because the OBS ticket points at a
//!   redirecting object URL.
//! - PUT does not follow redirects at all. The presigned URL carries its HMAC in the query
//!   string, and a redirected `Location` drops the signature, so a 3xx must come back as a 3xx.
//!   POST also stays put, matching the official client (`HttpClient.Redirect.NEVER`).
//!
//! 4xx/5xx are responses, not errors: the gateway answers refusals as `{status,error,message}`
//! bodies that the caller has to read.

use std::sync::Mutex;
use std::time::Duration;

/// Redirect budget for a following request. `ureq`'s own default is 10.
pub const MAX_REDIRECTS: u32 = 10;

/// Process-wide HTTP proxy for every outgoing request, set once at load time (the Android JNI
/// bridge's `setHttpProxy`). `ureq`'s own env-var detection (`ALL_PROXY`/`HTTP_PROXY`) is dead on
/// Android — app processes inherit no environment from `settings put global http_proxy` — so the
/// host must hand the URL in explicitly. `None` means direct connection.
static PROXY_URL: Mutex<Option<String>> = Mutex::new(None);

/// Set the process-wide proxy. An empty string clears it. Invalid URLs fail fast here.
pub fn set_proxy_url(url: &str) -> Result<(), String> {
    let mut guard = PROXY_URL
        .lock()
        .expect("proxy mutex poisoned");
    if url.is_empty() {
        *guard = None;
        return Ok(());
    }
    ureq::Proxy::new(url).map_err(|error| error.to_string())?;
    *guard = Some(url.to_string());
    Ok(())
}

fn proxy_url() -> Option<String> {
    PROXY_URL
        .lock()
        .expect("proxy mutex poisoned")
        .clone()
}

/// Default per-request timeout. The app sets 10 s connect/read on login and 20 s on the API
/// client; 15 s sits between them and is what every call here uses unless it says otherwise.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
}

impl HttpMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
        }
    }
}

/// One request, fully assembled. Header order is preserved as given, which matters when a dump
/// is compared against the app's.
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: HttpMethod,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub follow_redirects: bool,
}

impl HttpRequest {
    /// GET, following redirects (download semantics).
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            method: HttpMethod::Get,
            url: url.into(),
            headers: Vec::new(),
            body: None,
            timeout: DEFAULT_TIMEOUT,
            follow_redirects: true,
        }
    }

    /// POST, not following redirects.
    pub fn post(url: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            method: HttpMethod::Post,
            url: url.into(),
            headers: Vec::new(),
            body: Some(body),
            timeout: DEFAULT_TIMEOUT,
            follow_redirects: false,
        }
    }

    /// PUT, not following redirects (the presigned-URL rule above).
    pub fn put(url: impl Into<String>, body: Vec<u8>) -> Self {
        Self {
            method: HttpMethod::Put,
            url: url.into(),
            headers: Vec::new(),
            body: Some(body),
            timeout: DEFAULT_TIMEOUT,
            follow_redirects: false,
        }
    }

    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.follow_redirects = follow;
        self
    }
}

/// Status, headers and raw body. The body stays bytes: an OBS PUT answers XML/empty, a gateway
/// answer is UTF-8 JSON, and only the caller knows which one it asked for.
#[derive(Debug, Clone, Default)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    /// The body when it is valid UTF-8. Gateway answers are; a truncated multi-byte sequence
    /// is not, and then the caller sees `None` instead of a silently patched string.
    pub fn text(&self) -> Option<&str> {
        std::str::from_utf8(&self.body).ok()
    }

    /// The body with invalid sequences replaced. Used for logs and for the `raw` field of an
    /// answer that has to be handed back verbatim.
    pub fn text_lossy(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    /// First header with that name, case-insensitive.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Status is 2xx.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

#[derive(Debug)]
pub enum HttpError {
    /// No answer inside the timeout.
    Timeout(String),
    /// TLS handshake or certificate failure.
    Tls(String),
    /// Everything else at the transport layer: DNS, connection reset, malformed response.
    Transport(String),
    /// The response arrived but its body could not be read.
    Body(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Timeout(m) => write!(f, "timeout: {m}"),
            HttpError::Tls(m) => write!(f, "tls: {m}"),
            HttpError::Transport(m) => write!(f, "transport: {m}"),
            HttpError::Body(m) => write!(f, "body: {m}"),
        }
    }
}

impl std::error::Error for HttpError {}

/// The seam the API pipeline talks to. Tests substitute a scripted client so no request leaves the
/// process.
pub trait HttpClient {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError>;
}

/// `ureq` + `rustls`. Holds no connection state of its own: `ureq` pools per `Agent`, and one
/// `Agent` is built per request because the timeout and redirect policy are per request.
#[derive(Debug, Clone)]
pub struct UreqHttpClient {
    default_timeout: Duration,
}

impl Default for UreqHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl UreqHttpClient {
    pub fn new() -> Self {
        Self {
            default_timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            default_timeout: timeout,
        }
    }
}

/// Read limit for a response body. ureq's own default is 10 MB; an OBS object or a long record
/// list can pass that, and a truncated body would parse as a protocol error instead of a size one.
const BODY_LIMIT: u64 = 64 * 1024 * 1024;

impl HttpClient for UreqHttpClient {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        let timeout = if request.timeout.is_zero() {
            self.default_timeout
        } else {
            request.timeout
        };
        let agent: ureq::Agent = {
            let mut config = ureq::Agent::config_builder()
                .timeout_global(Some(timeout))
                .max_redirects(if request.follow_redirects {
                    MAX_REDIRECTS
                } else {
                    0
                })
                .http_status_as_error(false);
            if let Some(url) = proxy_url() {
                // Fail fast on a bad URL even though set_proxy_url validated it: the global may
                // have been set by a caller that skipped validation.
                let proxy = ureq::Proxy::new(&url).expect("invalid proxy url");
                config = config.proxy(Some(proxy));
            }
            config.build().into()
        };

        let url = request.url.as_str();
        let result = match request.method {
            HttpMethod::Get => {
                let mut builder = agent.get(url);
                for (name, value) in &request.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                builder.call()
            }
            HttpMethod::Post | HttpMethod::Put => {
                let mut builder = if request.method == HttpMethod::Post {
                    agent.post(url)
                } else {
                    agent.put(url)
                };
                for (name, value) in &request.headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                match &request.body {
                    Some(body) if !body.is_empty() => builder.send(body.as_slice()),
                    _ => builder.send_empty(),
                }
            }
        };
        let mut response = result.map_err(map_error)?;

        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_string(),
                    value.to_str().unwrap_or_default().to_string(),
                )
            })
            .collect();
        let body = response
            .body_mut()
            .with_config()
            .limit(BODY_LIMIT)
            .read_to_vec()
            .map_err(|error| HttpError::Body(error.to_string()))?;
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

fn map_error(error: ureq::Error) -> HttpError {
    let text = error.to_string();
    match &error {
        ureq::Error::Timeout(_) => HttpError::Timeout(text),
        ureq::Error::Io(io) => match io.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                HttpError::Timeout(text)
            }
            _ => HttpError::Transport(text),
        },
        ureq::Error::Tls(_) => HttpError::Tls(text),
        _ => HttpError::Transport(text),
    }
}

/// GET a whole body with the default redirect policy (downloads).
pub fn get_bytes(client: &dyn HttpClient, url: &str) -> Result<HttpResponse, HttpError> {
    client.execute(&HttpRequest::get(url))
}

/// PUT bytes with the presigned-URL policy (no redirects).
pub fn put_bytes(
    client: &dyn HttpClient,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<HttpResponse, HttpError> {
    let mut request = HttpRequest::put(url, body.to_vec());
    request.headers.extend_from_slice(headers);
    client.execute(&request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_setter_validates_and_clears() {
        assert!(set_proxy_url("not a url").is_err());
        assert!(set_proxy_url("http://127.0.0.1:3128").is_ok());
        assert_eq!(proxy_url(), Some("http://127.0.0.1:3128".to_string()));
        assert!(set_proxy_url("").is_ok());
        assert_eq!(proxy_url(), None);
    }

    #[test]
    fn redirect_policy_is_per_verb() {
        // A download follows; a presigned PUT must see the 3xx itself.
        assert!(HttpRequest::get("https://example.test/x").follow_redirects);
        assert!(!HttpRequest::put("https://example.test/x", b"1".to_vec()).follow_redirects);
        assert!(!HttpRequest::post("https://example.test/x", b"1".to_vec()).follow_redirects);
    }

    #[test]
    fn header_lookup_ignores_case() {
        let response = HttpResponse {
            status: 200,
            headers: vec![("Location".to_string(), "https://example.test/y".to_string())],
            body: Vec::new(),
        };
        assert_eq!(response.header("location"), Some("https://example.test/y"));
        assert_eq!(response.header("X-Missing"), None);
    }

    #[test]
    fn text_rejects_invalid_utf8_and_lossy_replaces_it() {
        let response = HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: vec![0x7b, 0xff, 0x7d],
        };
        assert_eq!(response.text(), None);
        assert_eq!(response.text_lossy(), "{\u{fffd}}");
    }
}
