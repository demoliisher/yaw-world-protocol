//! Envelope {d,h,k,p,t} construction — matches the official format.
//!
//! The netseckit whitebox encrypt channel produces this envelope.
//! d = AES ciphertext (base64), h = hex hash of plaintext,
//! k = RSA-encrypted AES key material, p = "101", t = channel id.
//! The members are declared in wire order (see [`Envelope`]).

use serde::{Deserialize, Serialize};

pub const CHANNEL_0: &str = "0";
pub const CHANNEL_1: &str = "1";

/// Envelope fields as they appear on the wire.
///
/// Field order is the official one, `d,h,k,p,t`: that is the order of the raw
/// string the library returns, `envelope` in `.tmp/unidbg-diff/official.json`
/// (`{"d":...,"h":...,"k":...,"p":...,"t":...}`). The `envelopeFieldOrder`
/// member of the same capture is not the wire order: it is the key set of a
/// fastjson `JSONObject`, which is a hash map, and it reads `p,d,t,h,k` for any
/// envelope with these five members. `serde` writes fields in declaration order,
/// so the order of these members is the wire order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Envelope {
    pub d: String,
    pub h: String,
    pub k: String,
    pub p: String,
    pub t: String,
}

/// Build an envelope from encrypted body + hash + sealed key.
pub fn build(d_ciphertext_b64: &str, h_hex: &str, k_sealed_b64: &str, channel: &str) -> Envelope {
    Envelope {
        d: d_ciphertext_b64.to_string(),
        h: h_hex.to_string(),
        k: k_sealed_b64.to_string(),
        p: "101".to_string(),
        t: channel.to_string(),
    }
}

/// Serialize envelope to the compact JSON the server expects.
pub fn to_json(env: &Envelope) -> String {
    serde_json::to_string(env).unwrap_or_default()
}

/// Parse a {r,s,v:101} response envelope.
pub fn parse_response(json_str: &str) -> Option<ResponseEnvelope> {
    serde_json::from_str(json_str).ok()
}

#[derive(Debug, Deserialize)]
pub struct ResponseEnvelope {
    pub r: String,
    pub s: String,
    pub v: i32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_json_writes_d_h_k_p_t() {
        let env = build("ZDM=", "00ff", "aw==", "0");
        assert_eq!(
            to_json(&env),
            r#"{"d":"ZDM=","h":"00ff","k":"aw==","p":"101","t":"0"}"#
        );
    }
}
