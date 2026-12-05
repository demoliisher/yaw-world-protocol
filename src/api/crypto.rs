//! Crypto primitives: AES-128-CBC (libswsport clone), MD5/SHA256, RSA-1024,
//! netseckit envelope encrypt (fully reversed).
//!
//! netseckit encrypt channel 0 produces {d,h,k,p,t}:
//!   key = random 16-char printable ASCII (per call)
//!   plaintext = {"data":b64(body),"keyDataFour":...,"keyDataOne":...,
//!               "keyDataThree":...,"keyDataTwo":...,"platform":2,"timeStamp":N}\n
//!   d = base64(AES-128-CBC(plaintext, key, IV=0))
//!   h = MD5(plaintext) hex
//!   k = base64(RSA-1024-PKCS1v1.5-encrypt(key, RSA_PUBKEY_DER))
//!   p = "101", t = channel
//!
//! The trailing newline is part of the plaintext: the official plaintext is
//! one byte longer than the compact wrapper JSON and its last byte is 0x0a
//! (`.tmp/unidbg-diff/official.json`, case `body-run.json#1`: `jsonLen` 7900,
//! the decrypted text ends `}` then `\n`).

use rand::Rng;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

/// getSecretKey table — compile-time constants from libswsport.so.
pub const SECRET_KEYS: [&str; 9] = [
    "",
    "",
    "SWCampus2019Run_",
    "",
    "",
    "2slhe02lsfiwowlcixisla_sls-_slaor",
    "",
    "",
    "",
];

/// Fixed IV at libswsport .data offset 0xab010 (16 bytes).
pub const AES_IV: [u8; 16] = [
    0x32, 0x30, 0x2f, 0x27, 0x36, 0x31, 0x30, 0x62, 0x5c, 0x73, 0x63, 0x74, 0x5d, 0x5d, 0x74, 0x58,
];

/// RSA-1024 public key for the 'k' envelope field.
/// Modulus b9a6a953... — runtime-assembled key, verified by unidbg urandom
/// hook (3 processes, 4 keys, 6 calls, all modpow hits).
/// .rodata@0x171990 (ccb3a6c5...) is a decoy / poly.a.f verify key — not this.
/// Raw RSA-1024 modulus (b9a6a953...), big-endian 128 bytes.
/// Verified by unidbg urandom hook — 6 calls, all modpow hits.
/// See `.agents/knowledge/native-so-boundaries.md`.
pub const RSA_MODULUS: [u8; 128] = [
    0xb9, 0xa6, 0xa9, 0x53, 0xce, 0xc1, 0x8d, 0x66, 0x4d, 0x51, 0xc6, 0x11, 0xf8, 0x3b, 0x8c, 0x77,
    0x24, 0xd4, 0xc3, 0x57, 0xb1, 0x5b, 0x54, 0x7e, 0xba, 0x98, 0xf7, 0xd6, 0xe6, 0xfd, 0x6d, 0x9c,
    0x8c, 0xb8, 0xb7, 0x2e, 0xf1, 0xbf, 0xc0, 0xc6, 0x30, 0x6e, 0x19, 0x9f, 0xf4, 0xef, 0xb2, 0xdc,
    0x25, 0x25, 0x67, 0x98, 0x38, 0x00, 0xc7, 0x76, 0x2f, 0x2e, 0x17, 0x6d, 0x65, 0x25, 0xa0, 0x6f,
    0xce, 0xf3, 0xed, 0x54, 0x48, 0x62, 0x7c, 0x75, 0xd9, 0xab, 0xcd, 0xb9, 0x7c, 0x8f, 0x61, 0x19,
    0x8b, 0x43, 0xa1, 0xa5, 0x50, 0x98, 0x23, 0x7f, 0x35, 0xfb, 0x36, 0x74, 0xa9, 0xad, 0xf3, 0xd5,
    0xc3, 0xae, 0x1b, 0x65, 0xdd, 0x26, 0x71, 0x3b, 0xa4, 0xee, 0x98, 0xe0, 0x93, 0x42, 0xdf, 0xb9,
    0xa2, 0xa8, 0xc5, 0xd8, 0x9a, 0x37, 0xa3, 0x56, 0x2d, 0x90, 0x0c, 0x86, 0xce, 0x36, 0x89, 0x9f,
];

pub const RSA_PUBKEY_DER: &[u8] = &[
    0x30, 0x9d, 0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05,
    0x00, 0x03, 0x8c, 0x00, 0x30, 0x89, 0x02, 0x81, 0x81, 0x00, 0xb9, 0xa6, 0xa9, 0x53, 0xce, 0xc1,
    0x8d, 0x66, 0x4d, 0x51, 0xc6, 0x11, 0xf8, 0x3b, 0x8c, 0x77, 0x24, 0xd4, 0xc3, 0x57, 0xb1, 0x5b,
    0x54, 0x7e, 0xba, 0x98, 0xf7, 0xd6, 0xe6, 0xfd, 0x6d, 0x9c, 0x8c, 0xb8, 0xb7, 0x2e, 0xf1, 0xbf,
    0xc0, 0xc6, 0x30, 0x6e, 0x19, 0x9f, 0xf4, 0xef, 0xb2, 0xdc, 0x25, 0x25, 0x67, 0x98, 0x38, 0x00,
    0xc7, 0x76, 0x2f, 0x2e, 0x17, 0x6d, 0x65, 0x25, 0xa0, 0x6f, 0xce, 0xf3, 0xed, 0x54, 0x48, 0x62,
    0x7c, 0x75, 0xd9, 0xab, 0xcd, 0xb9, 0x7c, 0x8f, 0x61, 0x19, 0x8b, 0x43, 0xa1, 0xa5, 0x50, 0x98,
    0x23, 0x7f, 0x35, 0xfb, 0x36, 0x74, 0xa9, 0xad, 0xf3, 0xd5, 0xc3, 0xae, 0x1b, 0x65, 0xdd, 0x26,
    0x71, 0x3b, 0xa4, 0xee, 0x98, 0xe0, 0x93, 0x42, 0xdf, 0xb9, 0xa2, 0xa8, 0xc5, 0xd8, 0x9a, 0x37,
    0xa3, 0x56, 0x2d, 0x90, 0x0c, 0x86, 0xce, 0x36, 0x89, 0x9f, 0x02, 0x03, 0x01, 0x00, 0x01,
];

/// MD5 lowercase hex.
pub fn md5_hex(data: &[u8]) -> String {
    hex_encode(&md5::compute(data).0)
}

/// SHA-256 lowercase hex.
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    Digest::update(&mut h, data);
    hex_encode(&h.finalize())
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

/// AES-128-CBC encrypt (libswsport encodeByAES equivalent, zero IV for netseckit).
pub fn aes128_cbc_encrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    use aes::cipher::generic_array::GenericArray;
    use aes::cipher::{BlockEncrypt, KeyInit};
    use aes::Aes128;

    let cipher = Aes128::new(GenericArray::from_slice(key));
    let mut buf = data.to_vec();
    let pad = 16 - (buf.len() % 16);
    buf.extend(std::iter::repeat_n(pad as u8, pad));

    let mut prev = *iv;
    for block in buf.chunks_mut(16) {
        for (b, p) in block.iter_mut().zip(prev.iter()) {
            *b ^= p;
        }
        let mut ga = *GenericArray::from_slice(block);
        cipher.encrypt_block(&mut ga);
        block.copy_from_slice(&ga);
        prev.copy_from_slice(&ga);
    }
    buf
}

/// AES-128-CBC decrypt with PKCS#7 padding.
pub fn aes128_cbc_decrypt(key: &[u8; 16], iv: &[u8; 16], data: &[u8]) -> Option<Vec<u8>> {
    aes_decrypt_blocks(key, AesMode::Cbc, iv, data, true)
}

/// RSA-1024 EME-PKCS1-v1_5 (block type 2) encrypt with the embedded key.
/// Verified by unidbg urandom hook (`.agents/knowledge/native-so-boundaries.md`):
/// block = 00 02 || PS(109 random nonzero) || 00 || session_key(16B)
/// c = pow(block, 65537, N), 128 bytes big-endian.
/// PS comes from /dev/urandom, zeros are re-drawn one byte at a time.
pub fn rsa_encrypt_pubkey(_der_pubkey: &[u8], plaintext: &[u8]) -> Option<Vec<u8>> {
    use rsa::BigUint;
    // Hardcoded modulus b9a6a953... and exponent 65537.
    // Verified by unidbg urandom hook — 6 calls, all modpow hits.
    let n = &BigUint::from_bytes_be(&RSA_MODULUS);
    let e = &BigUint::from(65537u64);
    let key_bytes = n.bits().div_ceil(8);

    // EME-PKCS1-v1_5 block type 2: 00 02 || PS(k-3-D) || 00 || D
    let mut rng = rand::thread_rng();
    let ps_len = key_bytes - 3 - plaintext.len();
    let mut block = Vec::with_capacity(key_bytes);
    block.push(0x00);
    block.push(0x02);
    for _ in 0..ps_len {
        // Random nonzero byte, matching netseckit's re-draw-on-zero loop.
        let b = loop {
            let b = rng.gen_range(0x01u8..=0xff);
            if b != 0 {
                break b;
            }
        };
        block.push(b);
    }
    block.push(0x00);
    block.extend_from_slice(plaintext);

    let m = BigUint::from_bytes_be(&block);
    let c = m.modpow(e, n);
    let raw = c.to_bytes_be();
    let mut out = vec![0u8; key_bytes - raw.len()];
    out.extend_from_slice(&raw);
    Some(out)
}

// ── netseckit envelope encrypt ──────────────────────────────────────────

/// Wrapper JSON that goes inside the AES-CBC encryption.
#[derive(Serialize)]
struct Wrapper {
    data: String,
    #[serde(rename = "keyDataFour")]
    key_data_four: String,
    #[serde(rename = "keyDataOne")]
    key_data_one: String,
    #[serde(rename = "keyDataThree")]
    key_data_three: String,
    #[serde(rename = "keyDataTwo")]
    key_data_two: String,
    platform: i32,
    #[serde(rename = "timeStamp")]
    time_stamp: i64,
}

/// Generate a random 16-character printable ASCII key over the full 0x21..=0x7e range.
/// Official keys contain '"' and '\' freely (verified: 'uPsP$!=E:ti"RO=y' from seed1,
/// '6}mm!$e7xFC|\o^>' from seed9); JSON escapes them inside the wrapper string.
pub fn gen_session_key() -> String {
    let mut rng = rand::thread_rng();
    (0..16)
        .map(|_| rng.gen_range(0x21u8..=0x7e) as char)
        .collect()
}

/// Generate a random hex string of given length (for decoy fields).
fn rand_hex(len: usize) -> String {
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| format!("{:x}", rng.gen_range(0..16)))
        .collect()
}

/// `keyDataFour`: a short printable junk prefix followed by one contiguous run
/// of session-key characters, 8 to 12 characters in total.
///
/// The official library copies a random window out of the buffer that holds the
/// key, so the field opens with whatever junk sits in front of the window
/// (see `.agents/knowledge/native-so-boundaries.md`, "keyDataFour" bullet:
/// "1 to 11 consecutive key characters at a random offset, after 0 to 3 junk
/// characters"). Observed values: key
/// `$yV}qz#s(vZt5+y)` with `keyDataFour` `yV}qz#s(vZt5` (`.tmp/unidbg-diff/
/// official.json`, plain `key[1..13]`); key `-qZ3N*X-:c5*8jM?` with
/// `4337-qZ3N*X-`; key `SbY1$<*jG}1$w=/h` with `bY1$<*jG}`. The slice never
/// carries the whole key, so the key itself still travels in `k`.
///
/// The 8 to 12 total is a hard requirement, not a shape preference. The server
/// derives the response key from these four fields with the routine libnetseckit
/// runs at 0x3b4b8 ([`derive_response_key`]), which returns -2 for any field
/// outside [`RESPONSE_KEY_DATA_LEN`]. A wrapper whose `keyDataFour` is shorter
/// than 8 or longer than 12 characters reaches the server, decrypts, and then
/// gets an empty 200 back, because the response key was never produced.
fn build_key_data_four(session_key: &str) -> String {
    let mut rng = rand::thread_rng();
    let key_len = session_key.len();
    let total_len = rng.gen_range(RESPONSE_KEY_DATA_LEN);
    let junk_len = rng.gen_range(0..=4.min(total_len - 1));
    let slice_len = total_len - junk_len;
    let offset = rng.gen_range(0..=(key_len - slice_len));
    let junk: String = (0..junk_len)
        .map(|_| rng.gen_range(0x21u8..=0x7e) as char)
        .collect();
    format!("{}{}", junk, &session_key[offset..offset + slice_len])
}

/// Build the wrapper plaintext, matching the official format.
/// keyDataFour = 0-4 junk chars + a key slice, 8-12 chars in total.
/// keyDataOne/Two/Three = 8-12 hex chars.
/// The trailing `\n` is part of the plaintext (see the module comment).
fn build_wrapper(body_b64: &str, session_key: &str) -> String {
    let mut rng = rand::thread_rng();
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    // keyDataOne/Two/Three: random hex strings, variable length
    // (observed 8-12 chars across official dumps, not fixed).
    let w = Wrapper {
        data: body_b64.to_string(),
        key_data_four: build_key_data_four(session_key),
        key_data_one: rand_hex(rng.gen_range(8..=12)),
        key_data_three: rand_hex(rng.gen_range(8..=12)),
        key_data_two: rand_hex(rng.gen_range(8..=12)),
        platform: 2,
        time_stamp: ts,
    };
    let mut plain = serde_json::to_string(&w).unwrap_or_default();
    plain.push('\n');
    plain
}

/// Encrypt a body string into the {d,h,k,p,t} envelope (netseckit channel 0).
/// This is a clean-room reimplementation — no unidbg needed.
pub fn encrypt_envelope(body: &str, channel: &str) -> crate::api::envelope::Envelope {
    use base64::{engine::general_purpose::STANDARD as B64, Engine};

    // 1. Generate session key — random 16-char printable ASCII.
    //    Verified by NetsecKeyTrace: the AES-128-CBC key IS this string,
    //    the CBC IV is 16 zero bytes. RSA encrypts the key into 'k'.
    let session_key = gen_session_key();
    let mut key_16 = [0u8; 16];
    key_16.copy_from_slice(&session_key.as_bytes()[..16]);
    let iv = [0u8; 16];

    // 2. Build the wrapper plaintext (JSON + trailing newline)
    let body_b64 = B64.encode(body.as_bytes());
    let wrapper_json = build_wrapper(&body_b64, &session_key);

    // 3. h = MD5(plaintext)
    let h = md5_hex(wrapper_json.as_bytes());

    // 4. d = AES-128-CBC(plaintext, key=session_key, IV=zeros) → base64
    let ciphertext = aes128_cbc_encrypt(&key_16, &iv, wrapper_json.as_bytes());
    let d = B64.encode(&ciphertext);

    // 5. k = RSA-1024 encrypt(session_key) → base64
    let k_bytes = rsa_encrypt_pubkey(RSA_PUBKEY_DER, session_key.as_bytes()).unwrap_or_default();
    let k = B64.encode(&k_bytes);

    crate::api::envelope::build(&d, &h, &k, channel)
}

/// Debug: encrypt and return the session key + wrapper for verification.
pub fn encrypt_envelope_debug(
    body: &str,
    channel: &str,
) -> (String, String, crate::api::envelope::Envelope) {
    use base64::{engine::general_purpose::STANDARD as B64, Engine};

    let session_key = gen_session_key();
    let mut key_16 = [0u8; 16];
    key_16.copy_from_slice(&session_key.as_bytes()[..16]);
    let iv = [0u8; 16];
    let body_b64 = B64.encode(body.as_bytes());
    let wrapper_json = build_wrapper(&body_b64, &session_key);
    let h = md5_hex(wrapper_json.as_bytes());
    let ciphertext = aes128_cbc_encrypt(&key_16, &iv, wrapper_json.as_bytes());
    let d = B64.encode(&ciphertext);
    let k_bytes = rsa_encrypt_pubkey(RSA_PUBKEY_DER, session_key.as_bytes()).unwrap_or_default();
    let k = B64.encode(&k_bytes);
    (
        session_key,
        wrapper_json,
        crate::api::envelope::build(&d, &h, &k, channel),
    )
}

// ── {r,s,v} response decrypt ───────────────────────────────────────────
//
// The server answers with {"r":..,"s":..,"v":101}. `s` is base64 of the raw
// output of an RSA-1024 private-key operation, so the client inverts it with
// the public key it already holds (m = s^65537 mod n, RSA_MODULUS above) and
// reads a PKCS#1 v1.5 block out of the 128-byte result. That block carries the
// key material for `r`.
//
// Which padding layout and which key encoding the server uses is still open;
// see `.agents/knowledge/native-so-boundaries.md`. Each axis is a
// knob here and Auto enumerates the candidates, so a confirmed answer only
// means setting a knob, not rewriting this section.

/// PKCS#1 v1.5 block layout expected inside the RSA block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pkcs1Block {
    /// Try type 1, then type 2.
    Auto,
    /// `00 01 FF…FF 00 data` — the signature layout.
    Type1,
    /// `00 02 PS 00 data` — the encryption layout.
    Type2,
}

impl Pkcs1Block {
    pub fn label(self) -> &'static str {
        match self {
            Pkcs1Block::Auto => "auto",
            Pkcs1Block::Type1 => "type1",
            Pkcs1Block::Type2 => "type2",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(Pkcs1Block::Auto),
            "type1" | "1" | "signature" => Some(Pkcs1Block::Type1),
            "type2" | "2" | "encryption" => Some(Pkcs1Block::Type2),
            _ => None,
        }
    }
}

/// How the PKCS#1 payload maps onto 16 AES key bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEncoding {
    /// Every encoding below, in this declaration order.
    Auto,
    /// 32 ASCII hex characters decoding to 16 bytes.
    Hex32,
    /// 16 raw bytes taken verbatim.
    Raw16,
    /// 16 printable ASCII characters, used as their UTF-8 bytes.
    Ascii16,
    /// Base64 text whose decoded value is 16 bytes.
    Base64,
}

impl KeyEncoding {
    pub fn label(self) -> &'static str {
        match self {
            KeyEncoding::Auto => "auto",
            KeyEncoding::Hex32 => "hex32",
            KeyEncoding::Raw16 => "raw16",
            KeyEncoding::Ascii16 => "ascii16",
            KeyEncoding::Base64 => "base64",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Some(KeyEncoding::Auto),
            "hex32" | "hex" => Some(KeyEncoding::Hex32),
            "raw16" | "raw" => Some(KeyEncoding::Raw16),
            "ascii16" | "ascii" | "string" => Some(KeyEncoding::Ascii16),
            "base64" | "b64" => Some(KeyEncoding::Base64),
            _ => None,
        }
    }
}

/// AES construction applied to `r`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AesMode {
    Cbc,
    Ecb,
}

impl AesMode {
    pub fn label(self) -> &'static str {
        match self {
            AesMode::Cbc => "cbc",
            AesMode::Ecb => "ecb",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "cbc" => Some(AesMode::Cbc),
            "ecb" => Some(AesMode::Ecb),
            _ => None,
        }
    }
}

/// Initialisation vector for CBC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IvMode {
    /// 16 zero bytes — the same IV the request envelope uses.
    Zero,
    /// The key repeated as the IV.
    RepeatKey,
    /// The first 16 ciphertext bytes; `r` then starts at byte 16.
    CiphertextHead,
}

impl IvMode {
    pub fn label(self) -> &'static str {
        match self {
            IvMode::Zero => "zero",
            IvMode::RepeatKey => "key",
            IvMode::CiphertextHead => "head",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "zero" => Some(IvMode::Zero),
            "key" | "repeatkey" => Some(IvMode::RepeatKey),
            "head" | "ciphertexthead" => Some(IvMode::CiphertextHead),
            _ => None,
        }
    }
}

/// Knobs for one decrypt attempt.
#[derive(Debug, Clone, Copy)]
pub struct DecryptConfig {
    pub block: Pkcs1Block,
    pub key_encoding: KeyEncoding,
    pub mode: AesMode,
    pub iv: IvMode,
    /// Strip PKCS#7 padding after the block decrypt.
    pub unpad: bool,
}

impl Default for DecryptConfig {
    /// CBC, IV of 16 zero bytes, PKCS#7 padding: the request envelope's
    /// construction (`aes128_cbc_encrypt`) run backwards. The PKCS#1 layout and
    /// the key encoding stay on Auto until the r-field algorithm is confirmed.
    fn default() -> Self {
        DecryptConfig {
            block: Pkcs1Block::Auto,
            key_encoding: KeyEncoding::Auto,
            mode: AesMode::Cbc,
            iv: IvMode::Zero,
            unpad: true,
        }
    }
}

/// What one decrypt attempt saw. Serialised into the FFI output so a failed run
/// says which stage stopped it.
#[derive(Debug, Clone, Default, Serialize)]
pub struct DecryptTrace {
    /// `version`, `rsa`, `pkcs1`, `key`, `ciphertext`, `aes` or `ok`.
    pub stage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub version: String,
    pub s_bytes: usize,
    pub r_bytes: usize,
    pub block_type: String,
    /// First 12 bytes of the RSA output, hex — the block header as it landed.
    pub block_prefix: String,
    /// PKCS#1 payload bytes, hex.
    pub payload_hex: String,
    pub key_encoding: String,
    pub key_hex: String,
    pub mode: String,
    pub iv: String,
    /// One line per rejected candidate: `encoding/iv: reason`.
    pub attempts: Vec<String>,
}

/// Base64 decode, tolerating a missing pad.
fn b64_decode_lenient(s: &str) -> Option<Vec<u8>> {
    use base64::engine::general_purpose::{STANDARD as B64, STANDARD_NO_PAD as B64NP};
    use base64::Engine;

    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    B64.decode(t).ok().or_else(|| B64NP.decode(t).ok())
}

/// Hex decode, either case, even length only.
fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let t = s.trim();
    if t.is_empty() || !t.len().is_multiple_of(2) || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..t.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&t[i..i + 2], 16).ok())
        .collect()
}

/// `r` as ciphertext bytes: base64 first, hex if that fails.
fn ciphertext_bytes(r: &str) -> Option<Vec<u8>> {
    b64_decode_lenient(r).or_else(|| hex_decode(r))
}

/// The RSA public-key operation on `s`: 128 big-endian bytes of
/// `s^65537 mod RSA_MODULUS`.
pub fn rsa_public_block(s: &str) -> Option<Vec<u8>> {
    use rsa::BigUint;

    let raw = b64_decode_lenient(s)?;
    if raw.is_empty() || raw.len() > 128 {
        return None;
    }
    let c = BigUint::from_bytes_be(&raw);
    let n = BigUint::from_bytes_be(&RSA_MODULUS);
    let e = BigUint::from(65537u64);
    if c >= n {
        return None;
    }
    let m = c.modpow(&e, &n);
    let be = m.to_bytes_be();
    let keep = be.len().min(128);
    let mut block = vec![0u8; 128 - keep];
    block.extend_from_slice(&be[be.len() - keep..]);
    Some(block)
}

/// Bytes between the first 0x00 separator and the end of the block.
fn after_separator(rest: &[u8]) -> Option<Vec<u8>> {
    let i = rest.iter().position(|b| *b == 0x00)?;
    let data = &rest[i + 1..];
    if data.is_empty() {
        None
    } else {
        Some(data.to_vec())
    }
}

/// Payload of a PKCS#1 v1.5 block, plus the layout that matched.
pub fn pkcs1_payload(block: &[u8], kind: Pkcs1Block) -> Option<(Vec<u8>, Pkcs1Block)> {
    fn try_kind(block: &[u8], kind: Pkcs1Block) -> Option<Vec<u8>> {
        if block.len() < 3 || block[0] != 0x00 {
            return None;
        }
        let matches = match kind {
            Pkcs1Block::Type1 => block[1] == 0x01,
            Pkcs1Block::Type2 => block[1] == 0x02,
            Pkcs1Block::Auto => false,
        };
        if !matches {
            return None;
        }
        after_separator(&block[2..])
    }

    match kind {
        Pkcs1Block::Auto => {
            for candidate in [Pkcs1Block::Type1, Pkcs1Block::Type2] {
                if let Some(data) = try_kind(block, candidate) {
                    return Some((data, candidate));
                }
            }
            None
        }
        one => try_kind(block, one).map(|data| (data, one)),
    }
}

/// AES key candidates for one PKCS#1 payload, deduplicated, in probe order.
pub fn key_candidates(payload: &[u8], enc: KeyEncoding) -> Vec<(Vec<u8>, &'static str)> {
    let mut out: Vec<(Vec<u8>, &'static str)> = Vec::new();
    let ascii = std::str::from_utf8(payload).ok();

    fn consider(
        bytes: Option<Vec<u8>>,
        label: &'static str,
        out: &mut Vec<(Vec<u8>, &'static str)>,
    ) {
        if let Some(b) = bytes {
            if b.len() == 16 && !out.iter().any(|(seen, _)| *seen == b) {
                out.push((b, label));
            }
        }
    }

    let hex32 = || ascii.filter(|t| t.len() == 32).and_then(hex_decode);
    let raw16 = || (payload.len() == 16).then(|| payload.to_vec());
    let ascii16 = || {
        ascii
            .filter(|t| t.len() == 16 && t.bytes().all(|b| (0x20..0x7f).contains(&b)))
            .map(|t| t.as_bytes().to_vec())
    };
    let base64 = || ascii.and_then(b64_decode_lenient).filter(|b| b.len() == 16);

    match enc {
        KeyEncoding::Hex32 => consider(hex32(), "hex32", &mut out),
        KeyEncoding::Raw16 => consider(raw16(), "raw16", &mut out),
        KeyEncoding::Ascii16 => consider(ascii16(), "ascii16", &mut out),
        KeyEncoding::Base64 => consider(base64(), "base64", &mut out),
        KeyEncoding::Auto => {
            consider(hex32(), "hex32", &mut out);
            consider(raw16(), "raw16", &mut out);
            consider(ascii16(), "ascii16", &mut out);
            consider(base64(), "base64", &mut out);
        }
    }
    out
}

/// Strip PKCS#7 padding; None when the last block does not carry a valid pad.
fn pkcs7_unpad(mut buf: Vec<u8>) -> Option<Vec<u8>> {
    let pad = *buf.last()? as usize;
    if pad == 0 || pad > 16 || pad > buf.len() {
        return None;
    }
    if buf[buf.len() - pad..].iter().any(|b| *b as usize != pad) {
        return None;
    }
    buf.truncate(buf.len() - pad);
    Some(buf)
}

/// AES decrypt `data` with a 16-byte key. CBC chains on the previous ciphertext
/// block; ECB does not. `unpad` strips PKCS#7 when set.
pub fn aes_decrypt_blocks(
    key: &[u8],
    mode: AesMode,
    iv: &[u8; 16],
    data: &[u8],
    unpad: bool,
) -> Option<Vec<u8>> {
    use aes::cipher::generic_array::GenericArray;
    use aes::cipher::{BlockDecrypt, KeyInit};
    use aes::Aes128;

    if key.len() != 16 || data.is_empty() || !data.len().is_multiple_of(16) {
        return None;
    }
    let cipher = Aes128::new(GenericArray::from_slice(key));
    let mut out = Vec::with_capacity(data.len());
    let mut prev = *iv;
    for chunk in data.chunks(16) {
        let mut ga = *GenericArray::from_slice(chunk);
        cipher.decrypt_block(&mut ga);
        let mut plain = [0u8; 16];
        for i in 0..16 {
            let feed = match mode {
                AesMode::Cbc => prev[i],
                AesMode::Ecb => 0,
            };
            plain[i] = ga[i] ^ feed;
        }
        out.extend_from_slice(&plain);
        prev.copy_from_slice(chunk);
    }
    if unpad {
        pkcs7_unpad(out)
    } else {
        Some(out)
    }
}

/// Text test for a candidate plaintext: at least 95 per cent printable ASCII.
/// The response body is base64 JSON, so anything else is the wrong key.
fn looks_like_text(buf: &[u8]) -> bool {
    if buf.is_empty() {
        return false;
    }
    let printable = buf
        .iter()
        .filter(|b| (0x20u8..0x7f).contains(*b) || **b == b'\n' || **b == b'\r' || **b == b'\t')
        .count();
    printable * 100 >= buf.len() * 95
}

/// IV and ciphertext body for one `IvMode`.
fn effective_iv<'a>(mode: IvMode, key: &[u8], ct: &'a [u8]) -> Option<([u8; 16], &'a [u8])> {
    match mode {
        IvMode::Zero => Some(([0u8; 16], ct)),
        IvMode::RepeatKey => {
            let mut iv = [0u8; 16];
            iv.copy_from_slice(&key[..16]);
            Some((iv, ct))
        }
        IvMode::CiphertextHead if ct.len() > 16 => {
            let mut iv = [0u8; 16];
            iv.copy_from_slice(&ct[..16]);
            Some((iv, &ct[16..]))
        }
        IvMode::CiphertextHead => None,
    }
}

/// Decrypt `r` with the key recovered from `s`, returning the plaintext and the
/// full trace. `v` is the envelope protocol version; only 101 is known.
pub fn decrypt_envelope_traced(
    r: &str,
    s: &str,
    v: &str,
    cfg: &DecryptConfig,
) -> (Option<String>, DecryptTrace) {
    let mut trace = DecryptTrace {
        version: v.to_string(),
        mode: cfg.mode.label().to_string(),
        iv: cfg.iv.label().to_string(),
        ..Default::default()
    };

    // 1. Protocol version.
    if !v.is_empty() && v != "101" {
        trace.stage = "version".to_string();
        trace.error = Some(format!("unknown envelope version {}", v));
        return (None, trace);
    }

    // 2. RSA public-key operation on s.
    trace.s_bytes = b64_decode_lenient(s).map(|b| b.len()).unwrap_or(0);
    let block = match rsa_public_block(s) {
        Some(b) => b,
        None => {
            trace.stage = "rsa".to_string();
            trace.error = Some(format!(
                "s is not a base64 RSA-1024 block ({} bytes decoded)",
                trace.s_bytes
            ));
            return (None, trace);
        }
    };
    trace.block_prefix = hex_encode(&block[..12.min(block.len())]);

    // 3. PKCS#1 v1.5 block.
    let (payload, kind) = match pkcs1_payload(&block, cfg.block) {
        Some(hit) => hit,
        None => {
            trace.stage = "pkcs1".to_string();
            trace.error = Some(format!(
                "no {} block in RSA output {}",
                cfg.block.label(),
                trace.block_prefix
            ));
            return (None, trace);
        }
    };
    trace.block_type = kind.label().to_string();
    trace.payload_hex = hex_encode(&payload);

    // 4. Key candidates from the payload.
    let keys = key_candidates(&payload, cfg.key_encoding);
    if keys.is_empty() {
        trace.stage = "key".to_string();
        trace.error = Some(format!(
            "{} payload of {} bytes yields no 16-byte key",
            cfg.key_encoding.label(),
            payload.len()
        ));
        return (None, trace);
    }
    trace.key_encoding = keys[0].1.to_string();
    trace.key_hex = hex_encode(&keys[0].0);

    // 5. Ciphertext.
    let ciphertext = match ciphertext_bytes(r) {
        Some(c) => c,
        None => {
            trace.stage = "ciphertext".to_string();
            trace.error = Some("r is neither base64 nor hex".to_string());
            return (None, trace);
        }
    };
    trace.r_bytes = ciphertext.len();
    if ciphertext.len() % 16 != 0 {
        trace.stage = "ciphertext".to_string();
        trace.error = Some(format!(
            "r is {} bytes, not a whole number of AES blocks",
            ciphertext.len()
        ));
        return (None, trace);
    }

    // 6. Try each key.
    for (key, encoding) in &keys {
        let (iv, ct) = match effective_iv(cfg.iv, key, &ciphertext) {
            Some(pair) => pair,
            None => {
                trace.attempts.push(format!(
                    "{}/iv={}: ciphertext too short for a head IV",
                    encoding,
                    cfg.iv.label()
                ));
                continue;
            }
        };
        let plain = match aes_decrypt_blocks(key, cfg.mode, &iv, ct, cfg.unpad) {
            Some(p) => p,
            None => {
                trace.attempts.push(format!(
                    "{}/iv={}: block decrypt or padding failed",
                    encoding,
                    cfg.iv.label()
                ));
                continue;
            }
        };
        if !looks_like_text(&plain) {
            trace.attempts.push(format!(
                "{}/iv={}: plaintext is binary",
                encoding,
                cfg.iv.label()
            ));
            continue;
        }
        let text = match String::from_utf8(plain) {
            Ok(t) => t,
            Err(_) => {
                trace.attempts.push(format!(
                    "{}/iv={}: plaintext is not utf-8",
                    encoding,
                    cfg.iv.label()
                ));
                continue;
            }
        };
        trace.stage = "ok".to_string();
        trace.key_encoding = encoding.to_string();
        trace.key_hex = hex_encode(key);
        return (Some(text), trace);
    }

    trace.stage = "aes".to_string();
    trace.error = Some(format!(
        "no key candidate opened r under {}/iv={}",
        cfg.mode.label(),
        cfg.iv.label()
    ));
    (None, trace)
}

/// Decrypt a {r,s,v} response envelope. `Some` only when a candidate key
/// produced textual plaintext.
pub fn decrypt_envelope(r: &str, s: &str, v: &str) -> Option<String> {
    decrypt_envelope_traced(r, s, v, &DecryptConfig::default()).0
}

/// Decrypt `r` with a key obtained out of band: AES-128-CBC, all-zero IV, PKCS#7.
///
/// The response key is not carried by the envelope. libnetseckit derives it from the
/// four keyData strings of the request wrapper (routine at 0x3b4b8 of
/// libnetseckit-4.2.4.so), which the server recomputes from the same wrapper, so the
/// caller supplies the result of that derivation; [`derive_response_key`] is the port of
/// that routine. Verified once against a live dump (2026-11-18): key
/// e4c8f88ae6e8cda6cae8f5fe7a793a41 opens `r` to `{"data":"<base64 body>","timeStamp":...}`.
///
/// Returns None when the key does not open `r`; the plaintext check is that the
/// result is UTF-8 and starts with `{`, so a wrong key fails instead of returning noise.
pub fn decrypt_response_with_key(r: &str, key_hex: &str) -> Option<String> {
    let key = hex_decode(key_hex)?;
    if key.len() != 16 {
        return None;
    }
    let ciphertext = ciphertext_bytes(r)?;
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return None;
    }
    let plain = aes_decrypt_blocks(&key, AesMode::Cbc, &[0u8; 16], &ciphertext, true)?;
    let text = String::from_utf8(plain).ok()?;
    // The AES layer carries {"data":"<base64 body>","timeStamp":N}; the channel
    // returns the decoded body, which is what callers parse for "error"/"data".
    let wrapper: serde_json::Value = serde_json::from_str(&text).ok()?;
    let body_b64 = wrapper.get("data")?.as_str()?;
    let body = String::from_utf8(b64_decode_lenient(body_b64)?).ok()?;
    if !body.trim_start().starts_with('{') {
        return None;
    }
    Some(body)
}

// ------------------------------------------------------ response key derivation

/// Lengths libnetseckit accepts for a keyData string, from the four guards at
/// 0x3b574..0x3b658 (each one compares `len - 8` against 4 unsigned).
pub const RESPONSE_KEY_DATA_LEN: std::ops::RangeInclusive<usize> = 8..=12;

/// The 32-bit fold at 0x3b794..0x3b7a8 and its three twins at 0x3ba48, 0x3bd24,
/// 0x3bfd0: `h = (h << 8 | byte) ^ (h >> 24)` over every byte of the string.
///
/// Eight identical bytes fold to zero: the shift-and-xor cycle is four bytes
/// long, so `"aaaaaaaa"` and friends give 0x00000000.
fn fold_key_data(s: &str) -> u32 {
    let mut h: u32 = 0;
    for &b in s.as_bytes() {
        h = (h << 8 | b as u32) ^ (h >> 24);
    }
    h
}

/// `rol8(t) ^ ror8(t) ^ t`, the word mix both halves of the stage at 0x3c26c
/// apply (instructions 0x3c278..0x3c2c0 for the first, 0x3c2ac..0x3c2c4 for the
/// second).
fn rotate_xor_mix(t: u32) -> u32 {
    t.rotate_left(8) ^ t.rotate_right(8) ^ t
}

/// First mix stage, 0x3c258..0x3c2d0. Two rounds over the four words; the second
/// round mixes `w1 ^ w3` of the already mixed pair, which is the same as
/// `k1 ^ k3` of the inputs because both carry the same mask.
fn mix_stage_one(k: [u32; 4]) -> [u32; 4] {
    let m = rotate_xor_mix(k[2] ^ k[0]);
    let w1 = m ^ k[1];
    let w3 = m ^ k[3];
    let m2 = rotate_xor_mix(w1 ^ w3);
    [k[0] ^ m2, w1, k[2] ^ m2, w3]
}

/// Second mix stage, 0x3c394..0x3c400. Boolean network over the four words, no
/// rotations: the `mvn` pairs at 0x3c3b0 and 0x3c3e0 are what turn a one-bit
/// input difference into whole-byte differences.
fn mix_stage_two(k: [u32; 4]) -> [u32; 4] {
    let t = !(k[2] | k[3]) ^ k[1];
    let w0 = (t & k[2]) ^ k[0];
    let w2 = k[2] ^ k[3] ^ t ^ w0;
    let w3 = w0;
    let t2 = !(w2 | w3) ^ t;
    let w1 = (t2 & w2) ^ k[3];
    [w1, t2, w2, w3]
}

/// The AES-128 key libnetseckit derives for a `{"r":..,"s":..,"v":101}` response.
///
/// Port of routine 0x3b4b8 in libnetseckit-4.2.4.so, the one the response
/// worker calls at 0xe4770 with the four keyData strings of the request wrapper
/// and feeds into the zero-IV CBC decrypt at 0xf6084. The routine folds the four
/// strings into 32-bit words, runs two mixing stages over the words and copies
/// the result out little endian; there is no lookup table anywhere in it.
///
/// Strings outside [`RESPONSE_KEY_DATA_LEN`] return a zero key: the native
/// routine returns -2 at 0x3b584 and leaves the caller's buffer untouched, so a
/// zero key fails the same way when there is no key at all.
pub fn derive_response_key(one: &str, two: &str, three: &str, four: &str) -> [u8; 16] {
    if [one, two, three, four]
        .iter()
        .any(|s| !RESPONSE_KEY_DATA_LEN.contains(&s.len()))
    {
        return [0u8; 16];
    }
    let words = mix_stage_two(mix_stage_one([
        fold_key_data(one),
        fold_key_data(two),
        fold_key_data(three),
        fold_key_data(four),
    ]));
    let mut key = [0u8; 16];
    for (chunk, word) in key.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
    key
}

#[cfg(test)]
mod decrypt_tests {
    use super::*;

    fn block_of(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut block = vec![0u8; 128];
        block[0] = 0x00;
        block[1] = kind;
        let ps_end = 128 - payload.len() - 1;
        for b in block[2..ps_end].iter_mut() {
            *b = if kind == 0x01 { 0xff } else { 0x5a };
        }
        block[ps_end] = 0x00;
        block[ps_end + 1..].copy_from_slice(payload);
        block
    }

    #[test]
    fn hex_and_base64_decode() {
        assert_eq!(hex_decode("00FF10"), Some(vec![0x00, 0xff, 0x10]));
        assert_eq!(hex_decode("abc"), None);
        assert_eq!(b64_decode_lenient("dGVzdA=="), Some(b"test".to_vec()));
        assert_eq!(b64_decode_lenient("dGVzdA"), Some(b"test".to_vec()));
        assert_eq!(b64_decode_lenient(""), None);
    }

    #[test]
    fn pkcs1_type1_payload() {
        let payload = b"00112233445566778899aabbccddeeff";
        let block = block_of(0x01, payload);
        let (data, kind) = pkcs1_payload(&block, Pkcs1Block::Auto).expect("type1 payload");
        assert_eq!(kind, Pkcs1Block::Type1);
        assert_eq!(data, payload.to_vec());
    }

    #[test]
    fn pkcs1_type2_payload() {
        let payload = b"secret-key-bytes";
        let block = block_of(0x02, payload);
        let (data, kind) = pkcs1_payload(&block, Pkcs1Block::Auto).expect("type2 payload");
        assert_eq!(kind, Pkcs1Block::Type2);
        assert_eq!(data, payload.to_vec());
        assert_eq!(pkcs1_payload(&block, Pkcs1Block::Type1), None);
    }

    #[test]
    fn key_candidates_from_hex32_payload() {
        let keys = key_candidates(b"00112233445566778899aabbccddeeff", KeyEncoding::Auto);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].1, "hex32");
        assert_eq!(hex_encode(&keys[0].0), "00112233445566778899aabbccddeeff");
    }

    #[test]
    fn key_candidates_from_raw_and_ascii_payload() {
        let raw = [
            0xde, 0xad, 0xbe, 0xef, 0x00, 0x01, 0x02, 0x03, 4, 5, 6, 7, 8, 9, 10, 11,
        ];
        let keys = key_candidates(&raw, KeyEncoding::Raw16);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].0, raw.to_vec());

        let keys = key_candidates(b"0123456789abcdef", KeyEncoding::Ascii16);
        assert_eq!(keys[0].1, "ascii16");
        assert_eq!(keys[0].0, b"0123456789abcdef".to_vec());

        assert!(key_candidates(b"short", KeyEncoding::Auto).is_empty());
    }

    #[test]
    fn cbc_roundtrip_two_blocks() {
        let key = [7u8; 16];
        let iv = [0u8; 16];
        let plain = b"{\"code\":200,\"data\":\"campus\"}";
        let ct = aes128_cbc_encrypt(&key, &iv, plain);
        assert_eq!(ct.len(), 32);
        assert_eq!(
            aes_decrypt_blocks(&key, AesMode::Cbc, &iv, &ct, true).unwrap(),
            plain.to_vec()
        );
    }

    #[test]
    fn ecb_and_cbc_agree_on_the_first_block() {
        let key = [3u8; 16];
        let iv = [0u8; 16];
        let plain = b"0123456789abcdef";
        let ct = aes128_cbc_encrypt(&key, &iv, plain);
        assert_eq!(
            aes_decrypt_blocks(&key, AesMode::Ecb, &iv, &ct[..16], false).unwrap(),
            plain.to_vec()
        );
    }

    #[test]
    fn padding_rejection() {
        let key = [9u8; 16];
        let iv = [0u8; 16];
        let ct = aes128_cbc_encrypt(&key, &iv, b"short");
        assert!(aes_decrypt_blocks(&[8u8; 16], AesMode::Cbc, &iv, &ct, true).is_none());
        assert!(aes_decrypt_blocks(&key, AesMode::Cbc, &iv, &ct[..15], true).is_none());
        // A ciphertext shorter than one AES block is refused before the cipher runs.
        assert!(aes_decrypt_blocks(&key, AesMode::Cbc, &iv, &[0u8; 15], true).is_none());
    }

    #[test]
    fn rsa_public_block_is_128_bytes() {
        let block = rsa_public_block("dGVzdA==").expect("2^65537 mod n");
        assert_eq!(block.len(), 128);
        assert!(rsa_public_block("").is_none());
        assert!(rsa_public_block("!!not base64!!").is_none());
    }

    #[test]
    fn garbage_envelope_stops_at_pkcs1() {
        let (plain, trace) =
            decrypt_envelope_traced("test", "test", "101", &DecryptConfig::default());
        assert!(plain.is_none());
        assert_eq!(trace.stage, "pkcs1");
        assert!(trace.error.is_some());
        assert_eq!(trace.version, "101");
        assert_eq!(trace.r_bytes, 0);
    }

    #[test]
    fn unknown_version_is_refused() {
        let (plain, trace) =
            decrypt_envelope_traced("test", "test", "99", &DecryptConfig::default());
        assert!(plain.is_none());
        assert_eq!(trace.stage, "version");
    }

    #[test]
    fn explicit_key_decrypts_a_response_wrapper() {
        use base64::{engine::general_purpose::STANDARD as B64, Engine};
        let key = [0x11u8; 16];
        let body = b"{\"error\":10000,\"data\":{\"policy\":1}}";
        let wrapper = format!(
            "{{\"data\":\"{}\",\"timeStamp\":1794968344195}}",
            B64.encode(body)
        );
        let key_hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
        let r = B64.encode(aes128_cbc_encrypt(&key, &[0u8; 16], wrapper.as_bytes()));
        assert_eq!(
            decrypt_response_with_key(&r, &key_hex).unwrap(),
            String::from_utf8_lossy(body)
        );
        assert!(decrypt_response_with_key(&r, &"22".repeat(16)).is_none());
        assert!(decrypt_response_with_key(&r, "not-hex").is_none());
    }
}

#[cfg(test)]
mod response_key_tests {
    use super::*;

    /// Lengths outside 8..=12 are refused by the native routine (return -2 at
    /// 0x3b584, out buffer untouched) and give a zero key here.
    #[test]
    fn derive_response_key_refuses_lengths_outside_the_native_range() {
        assert_eq!(
            derive_response_key("abcdefg", "12345678", "12345678", "12345678"),
            [0u8; 16]
        );
        assert_eq!(
            derive_response_key("1234567890123", "12345678", "12345678", "12345678"),
            [0u8; 16]
        );
        assert_ne!(
            derive_response_key("abcdefgh", "12345678", "12345678", "12345678"),
            [0u8; 16]
        );
    }

    /// The four-byte fold cycle: eight identical bytes accumulate to zero.
    #[test]
    fn fold_key_data_zeroes_out_eight_identical_bytes() {
        assert_eq!(fold_key_data("aaaaaaaa"), 0);
        assert_eq!(fold_key_data("aaaaaaaab"), 0x00000062);
        assert_eq!(fold_key_data("ABCDEFGH"), 0x0404040c);
    }
}

#[cfg(test)]
mod wrapper_tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD as B64, Engine};

    fn session_key_16(key: &str) -> [u8; 16] {
        let mut out = [0u8; 16];
        out.copy_from_slice(key.as_bytes());
        out
    }

    /// The official plaintext is the wrapper JSON plus one 0x0a; both `h` and `d`
    /// cover that byte (`.tmp/unidbg-diff/official.json`, `jsonLen` 7900 with
    /// `trailing` "\n").
    #[test]
    fn wrapper_plaintext_ends_with_a_newline() {
        let key = gen_session_key();
        let plain = build_wrapper("Ym9keQ==", &key);
        assert_eq!(plain.matches('\n').count(), 1, "{plain:?}");
        assert!(plain.ends_with("}\n"), "{plain:?}");
        let fields: serde_json::Value = serde_json::from_str(&plain).expect("wrapper parses");
        assert_eq!(fields["data"], "Ym9keQ==");
        assert_eq!(fields["platform"], 2);
    }

    /// `h` hashes the plaintext including the newline; hashing the JSON alone
    /// would give a different digest.
    #[test]
    fn h_and_d_cover_the_newline() {
        let key = gen_session_key();
        let key_16 = session_key_16(&key);
        let plain = build_wrapper("Ym9keQ==", &key);
        let ct = aes128_cbc_encrypt(&key_16, &[0u8; 16], plain.as_bytes());

        assert_eq!(
            aes128_cbc_decrypt(&key_16, &[0u8; 16], &ct).unwrap(),
            plain.as_bytes().to_vec()
        );
        assert_eq!(ct.len(), (plain.len() / 16 + 1) * 16);
        assert_ne!(
            md5_hex(plain.as_bytes()),
            md5_hex(plain.trim_end_matches('\n').as_bytes())
        );
    }

    /// keyDataFour is a junk prefix plus one contiguous slice of the session key,
    /// never the whole key. Official capture: key `$yV}qz#s(vZt5+y)`, field
    /// `yV}qz#s(vZt5` (one junk char, then `key[1..13]`).
    #[test]
    fn key_data_four_is_a_junk_prefix_plus_a_key_slice() {
        for _ in 0..200 {
            let key = gen_session_key();
            let field = build_key_data_four(&key);
            let (junk, slice) = split_key_data_four(&field, &key)
                .unwrap_or_else(|| panic!("{field:?} is not junk + a key slice of {key:?}"));
            assert!(junk.len() <= 4, "junk {:?}", junk);
            assert!(!slice.is_empty(), "slice {:?}", slice);
            assert!(slice.len() < key.len());
            assert!(junk.chars().all(|c| ('!'..='~').contains(&c)));
        }
    }

    /// Every keyData field of a generated wrapper is inside the window the native
    /// response-key routine accepts, `keyDataFour` included: the four fields of a
    /// real wrapper derive a key instead of the routine's -2 / zero-key answer.
    #[test]
    fn generated_wrapper_key_data_passes_the_native_length_gate() {
        for _ in 0..200 {
            let key = gen_session_key();
            let wrapper = build_wrapper("Ym9keQ==", &key);
            let fields: serde_json::Value = serde_json::from_str(&wrapper).expect("wrapper parses");
            let field = |name: &str| fields[name].as_str().expect("string field").to_string();
            let four = field("keyDataFour");
            assert!(
                RESPONSE_KEY_DATA_LEN.contains(&four.len()),
                "keyDataFour {four:?} is {} chars, outside {:?}",
                four.len(),
                RESPONSE_KEY_DATA_LEN
            );
            assert_ne!(
                derive_response_key(
                    &field("keyDataOne"),
                    &field("keyDataTwo"),
                    &field("keyDataThree"),
                    &four,
                ),
                [0u8; 16],
                "the native routine would reject {wrapper:?}"
            );
        }
    }

    /// The splitter the shape test uses: drop 0-4 leading junk chars, then the
    /// remainder has to be one run of key characters.
    fn split_key_data_four<'a>(field: &'a str, key: &'a str) -> Option<(&'a str, &'a str)> {
        (0..=4.min(field.len())).find_map(|junk_len| {
            let (junk, slice) = field.split_at(junk_len);
            key.contains(slice).then_some((junk, slice))
        })
    }

    /// The envelope the JNI/C ABI call returns is in the official field order,
    /// `d,h,k,p,t` (`.tmp/unidbg-diff/official.json`, the raw string the library
    /// returned).
    #[test]
    fn envelope_json_is_d_h_k_p_t() {
        let env = encrypt_envelope("{}", "0");
        let json = crate::api::envelope::to_json(&env);
        assert!(json.starts_with(r#"{"d":""#), "{json}");
        let t = json.find(r#","t":"0""#).expect("t member");
        let h = json.find(r#","h":""#).expect("h member");
        let k = json.find(r#","k":""#).expect("k member");
        let p = json.find(r#","p":"101""#).expect("p member");
        assert!(h < k && k < p && p < t, "{json}");
    }

    /// The debug entry point must describe the bytes the plain entry point seals:
    /// same plaintext, same hash, same ciphertext.
    #[test]
    fn debug_envelope_matches_its_wrapper() {
        let (key, wrapper, env) = encrypt_envelope_debug("{\"a\":1}", "0");
        let key_16 = session_key_16(&key);
        let ct = B64.decode(&env.d).expect("d is base64");
        assert_eq!(
            aes128_cbc_decrypt(&key_16, &[0u8; 16], &ct).unwrap(),
            wrapper.as_bytes().to_vec()
        );
        assert_eq!(env.h, md5_hex(wrapper.as_bytes()));
        assert!(wrapper.ends_with("}\n"), "{wrapper:?}");
    }
}
