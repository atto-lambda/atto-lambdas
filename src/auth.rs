//! Authenticated machine-to-machine transport (Wave 1, item 4).
//!
//! Every envelope frame is HMAC-SHA256-signed with a shared secret
//! before it crosses the wire. The receiver verifies the signature
//! **before** admission, so a forged frame never reaches the
//! admission contract and the trusted `Current` view's `authorized`
//! flag is backed by cryptography rather than configuration.
//!
//! The signature is appended as a 32-byte trailer after the frame;
//! [`verify_frame`] splits it off and checks it in constant time.
//! A missing or wrong signature fails closed.

use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Signature length in bytes (SHA-256 output).
pub const SIGNATURE_LEN: usize = 32;

/// Sign a frame with the shared secret.
#[must_use]
pub fn sign(secret: &[u8], frame: &[u8]) -> [u8; SIGNATURE_LEN] {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts any key length");
    mac.update(frame);
    let out = mac.finalize().into_bytes();
    let mut sig = [0u8; SIGNATURE_LEN];
    sig.copy_from_slice(&out);
    sig
}

/// Append a signature trailer to a frame.
#[must_use]
pub fn sign_frame(secret: &[u8], frame: &[u8]) -> Vec<u8> {
    let mut out = frame.to_vec();
    out.extend_from_slice(&sign(secret, frame));
    out
}

/// Verify a signed frame. Returns the unsigned frame on success.
///
/// # Errors
/// Returns an error string when the trailer is missing or the
/// signature does not match.
pub fn verify_frame<'a>(secret: &[u8], signed: &'a [u8]) -> Result<&'a [u8], String> {
    let (frame, sig) = signed
        .split_at_checked(
            signed
                .len()
                .checked_sub(SIGNATURE_LEN)
                .ok_or("frame too short")?,
        )
        .ok_or("frame too short")?;
    let expected = sign(secret, frame);
    if !constant_time_eq(&expected, sig) {
        return Err("signature mismatch".into());
    }
    Ok(frame)
}

/// Constant-time byte comparison (length-independent in the sense
/// that both inputs are always [`SIGNATURE_LEN`] bytes here).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_hmac_sha256_vector() {
        // RFC 4231 test case 1.
        let sig = sign(
            b"\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b\x0b",
            b"Hi There",
        );
        let expected: [u8; 32] = [
            0xb0, 0x34, 0x4c, 0x61, 0xd8, 0xdb, 0x38, 0x53, 0x5c, 0xa8, 0xaf, 0xce, 0xaf, 0x0b,
            0xf1, 0x2b, 0x88, 0x1d, 0xc2, 0x00, 0xc9, 0x83, 0x3d, 0xa7, 0x26, 0xe9, 0x37, 0x6c,
            0x2e, 0x32, 0xcf, 0xf7,
        ];
        assert_eq!(sig, expected);
    }

    #[test]
    fn sign_and_verify_round_trip_and_tamper_fails() {
        let signed = sign_frame(b"secret", b"ATTO-frame");
        assert_eq!(verify_frame(b"secret", &signed).unwrap(), b"ATTO-frame");
        let mut tampered = signed.clone();
        tampered[0] ^= 1;
        assert!(verify_frame(b"secret", &tampered).is_err());
        assert!(verify_frame(b"wrong", &signed).is_err());
        assert!(verify_frame(b"secret", b"short").is_err());
    }
}
