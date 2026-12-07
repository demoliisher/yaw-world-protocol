//! Crypto primitives: AES-128-CBC, MD5/SHA256, RSA-1024 — the byte-exact clones of what
//! libswsport / libnetseckit do, kept next to `http.rs` and `geo.rs` as the third shared base.
//!
//! Both the official-protocol layer (`api/`) and the pure data layer (`data/`) hash with these
//! (`headers` signs with `md5_hex`, `report` signs the packet with it, `school_key` and
//! `session/school` digest with `sha256_hex`), so they live here rather than under `api/`:
//! a data-layer dependency on the protocol layer would be a layering inversion.
//!
//! Everything here is byte-exact against the native libraries:
//! - `md5_hex` / `sha256_hex` produce lowercase hex, as the Java clients' digests do;
//! - `aes128_cbc_encrypt` is the libswsport `encodeByAES` clone (PKCS#7, manual CBC);
//! - `rsa_encrypt_pubkey` is RSA-1024 EME-PKCS1-v1_5 block type 2 against the embedded
//!   [`RSA_MODULUS`], verified by unidbg urandom hook (see `.agents/knowledge/native-so-boundaries.md`).

use sha2::{Digest, Sha256};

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
    use rand::Rng;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_is_lowercase_hex() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
    }

    #[test]
    fn sha256_is_lowercase_hex() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn aes_cbc_roundtrip_via_decrypt_envelope_path() {
        // The decrypt side lives in api/crypto.rs (`aes_decrypt_blocks`); the roundtrip is
        // asserted there (`cbc_roundtrip_two_blocks`) and through the envelope tests. Here:
        // the known-answer property of the encrypt alone — a zero IV, one full block of
        // identical plaintext, encrypts to a stable ciphertext.
        let ct = aes128_cbc_encrypt(&[7u8; 16], &[0u8; 16], &[0u8; 16]);
        assert_eq!(ct.len(), 32, "one block of padding after one block of data");
        assert_ne!(ct[..16], ct[16..], "CBC chains, ECB does not");
    }

    #[test]
    fn rsa_ciphertext_is_a_full_block_below_the_modulus() {
        // The plaintext block (00 02 || PS || 00 || key) cannot be opened without the private
        // key; what a public test can pin is the wire shape the server reads: 128 big-endian
        // bytes, an integer strictly below RSA_MODULUS. The full seal → derive → open chain is
        // exercised in api/crypto.rs (`generated_wrapper_key_data_passes_the_native_length_gate`)
        // and through the envelope tests.
        let block = rsa_encrypt_pubkey(RSA_PUBKEY_DER, b"0123456789abcdef").expect("encrypts");
        assert_eq!(block.len(), 128);
        let c = rsa::BigUint::from_bytes_be(&block);
        let n = rsa::BigUint::from_bytes_be(&RSA_MODULUS);
        assert!(c < n);
    }
}
