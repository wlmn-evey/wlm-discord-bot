use rand::Rng;
use sha2::{Digest, Sha256};

use super::{DonationError, DonationResult, MIN_HASH_SECRET_LEN};

const HMAC_BLOCK_SIZE: usize = 64;

/// RFC 2104 HMAC-SHA256 returning the raw 32-byte authentication tag.
pub fn hmac_sha256_bytes(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; HMAC_BLOCK_SIZE];
    if key.len() > HMAC_BLOCK_SIZE {
        let hashed = Sha256::digest(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; HMAC_BLOCK_SIZE];
    let mut opad = [0x5cu8; HMAC_BLOCK_SIZE];
    for i in 0..HMAC_BLOCK_SIZE {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(message);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    let outer_digest = outer.finalize();

    let mut out = [0u8; 32];
    out.copy_from_slice(&outer_digest);
    out
}

/// Encode bytes as lowercase hexadecimal.
fn to_lower_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decode a 64-character hex string into 32 bytes.
fn decode_hex_32(raw: &str) -> Option<[u8; 32]> {
    if raw.len() != 64 || !raw.is_ascii() {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Constant-time comparison for equal-length byte slices.
pub fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// RFC 2104 HMAC-SHA256 encoded as 64 lowercase hexadecimal characters.
pub fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> String {
    to_lower_hex(&hmac_sha256_bytes(key, message))
}

/// Verify an incoming Givebutter webhook `Signature` header against the exact raw body bytes
/// using constant-time HMAC-SHA256 comparison. Supports raw hex or `sha256=<hex>` prefixes.
pub fn verify_givebutter_signature(raw_body: &[u8], header_value: &str, secret: &str) -> bool {
    let secret_trimmed = secret.trim();
    if secret_trimmed.is_empty() {
        return false;
    }
    let trimmed = header_value.trim();
    let hex_part = trimmed
        .strip_prefix("sha256=")
        .or_else(|| trimmed.strip_prefix("SHA256="))
        .unwrap_or(trimmed)
        .trim();
    let Some(provided) = decode_hex_32(hex_part) else {
        return false;
    };
    let expected = hmac_sha256_bytes(secret_trimmed.as_bytes(), raw_body);
    constant_time_eq_bytes(&provided, &expected)
}

/// Validate and normalize an email address (trimmed, lowercased, <=254 chars, valid local@domain).
pub fn normalize_email(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.len() < 3 || trimmed.len() > 254 {
        return None;
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (local, domain) = trimmed.split_once('@')?;
    if local.is_empty() || local.len() > 64 || domain.is_empty() || domain.contains('@') {
        return None;
    }
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return None;
    }
    if domain.split('.').any(|label| label.is_empty()) {
        return None;
    }
    Some(trimmed)
}

/// Privacy-first display masking: `john.doe@example.com` -> `j***e@e***.com`.
pub fn mask_email(normalized: &str) -> String {
    let Some((local, domain)) = normalized.split_once('@') else {
        return "***".to_string();
    };
    let local_chars: Vec<char> = local.chars().collect();
    let masked_local = match local_chars.len() {
        0 => "*".to_string(),
        1 => "*".to_string(),
        2 => format!("{}***", local_chars[0]),
        n => format!("{}***{}", local_chars[0], local_chars[n - 1]),
    };

    let masked_domain = match domain.rsplit_once('.') {
        Some((host, tld)) => {
            let host_chars: Vec<char> = host.chars().collect();
            let masked_host = if let Some(&first) = host_chars.first() {
                format!("{first}***")
            } else {
                "***".to_string()
            };
            format!("{masked_host}.{tld}")
        }
        None => "***".to_string(),
    };

    format!("{masked_local}@{masked_domain}")
}

fn validate_secret(secret: &str) -> DonationResult<&str> {
    let trimmed = secret.trim();
    if trimmed.len() < MIN_HASH_SECRET_LEN {
        return Err(DonationError::Validation(format!(
            "DONATION_CLAIM_HASH_SECRET must be at least {MIN_HASH_SECRET_LEN} characters."
        )));
    }
    Ok(trimmed)
}

fn scoped_hmac_hex(scope: &str, value: &str, secret: &str) -> DonationResult<String> {
    let key = validate_secret(secret)?;
    let msg = format!("{scope}:{value}");
    Ok(hmac_sha256_hex(key.as_bytes(), msg.as_bytes()))
}

/// Compute the canonical domain-separated HMAC-SHA256 hash of a normalized donor email.
pub fn hash_donor_email(normalized_email: &str, secret: &str) -> DonationResult<String> {
    scoped_hmac_hex("donor-email:v1", normalized_email, secret)
}

/// Compute the domain-separated HMAC-SHA256 hash of a 6-digit claim verification code.
pub fn hash_claim_code(email_hash: &str, code: &str, secret: &str) -> DonationResult<String> {
    scoped_hmac_hex(
        "donation-claim-code:v1",
        &format!("{email_hash}:{code}"),
        secret,
    )
}

/// Compute the domain-separated HMAC-SHA256 hash of a request source identifier (e.g. member ID or IP).
pub fn hash_source_id(source: &str, secret: &str) -> DonationResult<String> {
    let normalized = source.trim().to_ascii_lowercase();
    let val = if normalized.is_empty() {
        "unknown"
    } else {
        normalized.as_str()
    };
    scoped_hmac_hex("donation-claim-source:v1", val, secret)
}

/// Normalize a user-submitted 6-digit verification code (stripping spaces/dashes).
pub fn normalize_verification_code(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if cleaned.len() == 6 && cleaned.bytes().all(|b| b.is_ascii_digit()) {
        Some(cleaned)
    } else {
        None
    }
}

/// Generate a cryptographically random 6-digit numeric verification code (`000000`–`999999`).
pub fn generate_verification_code() -> String {
    let n: u32 = rand::rng().random_range(0..1_000_000);
    format!("{n:06}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc4231_test_vectors() {
        // RFC 4231 Test Case 1
        let key1 = [0x0bu8; 20];
        let data1 = b"Hi There";
        assert_eq!(
            hmac_sha256_hex(&key1, data1),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );

        // RFC 4231 Test Case 2
        assert_eq!(
            hmac_sha256_hex(b"Jefe", b"what do ya want for nothing?"),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );

        // RFC 4231 Test Case 6 (key longer than block size: 131 bytes of 0xaa)
        let key6 = [0xaau8; 131];
        let data6 = b"Test Using Larger Than Block-Size Key - Hash Key First";
        assert_eq!(
            hmac_sha256_hex(&key6, data6),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn givebutter_signature_verification_handles_raw_and_prefixed_hex() {
        let body = br#"{"event":"transaction.succeeded","data":{"id":"tx_123"}}"#;
        let secret = "whsec_super_secret_key_for_givebutter";
        let sig = hmac_sha256_hex(secret.as_bytes(), body);

        assert!(verify_givebutter_signature(body, &sig, secret));
        assert!(verify_givebutter_signature(
            body,
            &format!("sha256={sig}"),
            secret
        ));
        assert!(verify_givebutter_signature(
            body,
            &format!("SHA256={}", sig.to_ascii_uppercase()),
            secret
        ));
        assert!(!verify_givebutter_signature(body, "deadbeef", secret));
        assert!(!verify_givebutter_signature(
            br#"{"event":"tampered"}"#,
            &sig,
            secret
        ));
        assert!(!verify_givebutter_signature(body, &sig, "wrong-secret"));
    }

    #[test]
    fn email_normalization_and_masking_preserve_privacy() {
        let norm = normalize_email("  John.Doe@Example.COM ").unwrap();
        assert_eq!(norm, "john.doe@example.com");
        assert_eq!(mask_email(&norm), "j***e@e***.com");
        assert_eq!(mask_email("ab@wlmn.org"), "a***@w***.org");
        assert_eq!(mask_email("a@wlmn.org"), "*@w***.org");

        assert!(normalize_email("not-an-email").is_none());
        assert!(normalize_email("a@b").is_none());
        assert!(normalize_email("a b@example.com").is_none());
        assert!(normalize_email("@example.com").is_none());
    }

    #[test]
    fn scoped_hashes_require_min_secret_and_are_domain_separated() {
        let short = "too-short";
        assert!(hash_donor_email("alice@example.com", short).is_err());

        let secret = "0123456789abcdef0123456789abcdef";
        let h_email = hash_donor_email("alice@example.com", secret).unwrap();
        let h_source = hash_source_id("alice@example.com", secret).unwrap();
        let h_code = hash_claim_code(&h_email, "123456", secret).unwrap();
        assert_eq!(h_email.len(), 64);
        assert_ne!(h_email, h_source);
        assert_ne!(h_email, h_code);
    }

    #[test]
    fn verification_code_normalizer_accepts_spaced_or_dashed_digits() {
        assert_eq!(
            normalize_verification_code(" 123-456 "),
            Some("123456".to_string())
        );
        assert_eq!(
            normalize_verification_code("000 001"),
            Some("000001".to_string())
        );
        assert!(normalize_verification_code("12345").is_none());
        assert!(normalize_verification_code("12345a").is_none());
        let generated = generate_verification_code();
        assert_eq!(generated.len(), 6);
        assert!(generated.bytes().all(|b| b.is_ascii_digit()));
    }
}
