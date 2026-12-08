//! The official-protocol layer: the endpoint table from `CommonServer.java`, the request
//! pipeline that turns one row plus a session into a signed, optionally encrypted request,
//! and every byte the official chain puts on the wire or reads back.
//!
//! - [`endpoints`] is data: paths, methods, and the four `@ApiCrypto` policy flags.
//! - [`call`] is the pipeline: 23 common headers, `tokenSign`, `headerSign`, body envelope,
//!   the response branches (`{r,s,v}`, Base64 of JSON, plain JSON), and the login body builders.
//! - [`crypto`] is the envelope cryptography: the netseckit {d,h,k,p,t} seal, the {r,s,v}
//!   response decrypt and the libnetseckit KDF port. The hash/AES/RSA primitives underneath are
//!   the crate-wide base [`crate::crypto`], shared with the data and session layers.
//! - [`envelope`] is the `{d,h,k,p,t}` wire shape.
//! - [`headers`] builds the 23 common headers and the two signatures.
//! - [`obs_read`] reads the OBS track object back (ticket, signed URL, per-column gzip+Base64).
//! - [`report`] assembles the 45-key upload packet with its two signatures.
//!
//! Track generation moved to the yaw-world-running-simulator crate (2026-12-04): this layer
//! assembles and signs whatever samples the caller supplies, it no longer
//! generates any.

pub mod call;
pub mod forms;
pub mod crypto;
pub mod endpoints;
pub mod envelope;
pub mod headers;
pub mod obs_read;
pub mod points;
pub mod report;

pub use call::{
    api_call, api_call_prepared, fetch_home_sid, get_user_info, interpret, list_records, login,
    login_body, login_outcome, ordered_object, prepare, prepare_login, record_detail, ApiResult,
    CallRequest, HomeSidError, LoginOutcome, PreparedCall,
};
pub use endpoints::{by_name, is_normal_url, Endpoint, Method, ALL, NORMAL_URL};
