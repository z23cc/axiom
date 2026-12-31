use super::*;
use jsonwebtoken::get_current_timestamp;

const KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

#[test]
fn random_enforces_byte_limits_and_returns_fresh_hex() {
    for count in [0, 1_048_577, u64::MAX] {
        assert_eq!(random(count), None);
    }
    for count in [1, 1_048_576] {
        let bytes = hex::decode(random(count).unwrap()).unwrap();
        assert_eq!(bytes.len(), count as usize);
    }
    assert_ne!(random(32).unwrap(), random(32).unwrap());
}

#[test]
fn keys_require_exactly_32_hex_encoded_bytes() {
    for invalid in [&KEY[..62], &format!("{KEY}00"), &"zz".repeat(32)] {
        assert!(mac_key(invalid).is_none());
        assert!(pair(invalid).is_none());
        assert!(seal(invalid, "text", "").is_none());
    }
}

#[test]
fn aead_preserves_empty_text_unicode_and_embedded_nuls() {
    for text in ["", "a\0雪"] {
        let envelope = seal(KEY, text, "").unwrap();
        assert_eq!(open(KEY, &envelope, "").unwrap(), format!("+{text}"));
    }
}

#[test]
fn aead_rejects_wrong_context_and_modified_envelopes() {
    let envelope = seal(KEY, "message", "context").unwrap();
    assert_eq!(open(KEY, &envelope, "context").as_deref(), Some("+message"));
    assert_eq!(open(KEY, &envelope, "other"), None);
    assert_eq!(open(&"ff".repeat(32), &envelope, "context"), None);
    for malformed in ["zz", "", &envelope[..22], &envelope[..24], &envelope[..54]] {
        assert_eq!(open(KEY, malformed, "context"), None);
    }

    let bytes = hex::decode(envelope).unwrap();
    for index in [0, 12, bytes.len() - 1] {
        let mut changed = bytes.clone();
        changed[index] ^= 1;
        assert_eq!(open(KEY, &hex::encode(changed), "context"), None);
    }
}

#[test]
fn jwt_requires_matching_key_issuer_and_audience() {
    let exp = get_current_timestamp() + 3600;
    let token = issue(KEY, "alice", "issuer", "app", exp).unwrap();
    assert_eq!(
        subject(KEY, &token, "issuer", "app").as_deref(),
        Some("alice")
    );
    assert_eq!(subject(&"ff".repeat(32), &token, "issuer", "app"), None);
    assert_eq!(subject(KEY, &token, "other", "app"), None);
    assert_eq!(subject(KEY, &token, "issuer", "other"), None);
    assert_eq!(subject(KEY, "invalid", "issuer", "app"), None);
    assert_eq!(issue(KEY, "", "issuer", "app", exp), None);
    assert_eq!(issue(KEY, "alice", "", "app", exp), None);
    assert_eq!(issue(KEY, "alice", "issuer", "", exp), None);
}

#[test]
fn jwt_expiration_is_exclusive_without_leeway() {
    let now = get_current_timestamp();
    for exp in [now - 1, now] {
        let token = issue(KEY, "alice", "issuer", "app", exp).unwrap();
        assert_eq!(subject(KEY, &token, "issuer", "app"), None);
    }
}

#[test]
fn jwt_checks_algorithm_subject_and_not_before_on_external_tokens() {
    #[derive(Serialize)]
    struct WithNotBefore {
        #[serde(flatten)]
        claims: Claims,
        nbf: u64,
    }

    let now = get_current_timestamp();
    let sign = |algorithm, sub: &str, nbf: u64| {
        let claims = Claims {
            sub: sub.into(),
            iss: "issuer".into(),
            aud: "app".into(),
            exp: now + 3600,
        };
        encode(
            &Header::new(algorithm),
            &WithNotBefore { claims, nbf },
            &EncodingKey::from_secret(&key(KEY).unwrap()),
        )
        .unwrap()
    };

    let valid = sign(Algorithm::HS256, "alice", now);
    assert_eq!(
        subject(KEY, &valid, "issuer", "app").as_deref(),
        Some("alice")
    );
    for token in [
        sign(Algorithm::HS384, "alice", now),
        sign(Algorithm::HS256, "", now),
        sign(Algorithm::HS256, "alice", now + 600),
    ] {
        assert_eq!(subject(KEY, &token, "issuer", "app"), None);
    }
}
