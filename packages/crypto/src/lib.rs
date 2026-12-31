use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use ring::{
    aead, hmac,
    rand::{SecureRandom, SystemRandom},
    signature::{self, Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use std::ffi::c_char;

fn random(count: u64) -> Option<String> {
    if !(1..=1048576).contains(&count) {
        return None;
    }
    let mut bytes = vec![0; count as usize];
    SystemRandom::new().fill(&mut bytes).ok()?;
    Some(hex::encode(bytes))
}

fn key(hex_key: &str) -> Option<[u8; 32]> {
    let mut bytes = [0; 32];
    hex::decode_to_slice(hex_key, &mut bytes).ok()?;
    Some(bytes)
}

fn aes(k: &str) -> Option<aead::LessSafeKey> {
    Some(aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_256_GCM, &key(k)?).ok()?,
    ))
}

fn seal(k: &str, text: &str, aad: &str) -> Option<String> {
    let mut nonce = [0; 12];
    SystemRandom::new().fill(&mut nonce).ok()?;
    let mut data = text.as_bytes().to_vec();
    aes(k)?
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(aad.as_bytes()),
            &mut data,
        )
        .ok()?;
    Some(hex::encode(nonce) + &hex::encode(data))
}

fn open(k: &str, envelope: &str, aad: &str) -> Option<String> {
    let mut bytes = hex::decode(envelope).ok()?;
    let (nonce, data) = bytes.split_at_mut_checked(12)?;
    let text = aes(k)?
        .open_in_place(
            aead::Nonce::try_assume_unique_for_key(nonce).ok()?,
            aead::Aad::from(aad.as_bytes()),
            data,
        )
        .ok()?;
    Some(format!("+{}", std::str::from_utf8(text).ok()?))
}

fn mac_key(k: &str) -> Option<hmac::Key> {
    Some(hmac::Key::new(hmac::HMAC_SHA256, &key(k)?))
}

fn pair(seed: &str) -> Option<Ed25519KeyPair> {
    Ed25519KeyPair::from_seed_unchecked(&key(seed)?).ok()
}

#[derive(Serialize, Deserialize)]
struct Claims {
    sub: String,
    iss: String,
    aud: String,
    exp: u64,
}

fn issue(k: &str, sub: &str, iss: &str, aud: &str, exp: u64) -> Option<String> {
    if sub.is_empty() || iss.is_empty() || aud.is_empty() {
        return None;
    }
    let claims = Claims {
        sub: sub.into(),
        iss: iss.into(),
        aud: aud.into(),
        exp,
    };
    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(&key(k)?),
    )
    .ok()
}

fn subject(k: &str, token: &str, iss: &str, aud: &str) -> Option<String> {
    if iss.is_empty() || aud.is_empty() {
        return None;
    }
    let mut policy = Validation::new(Algorithm::HS256);
    policy.leeway = 0;
    policy.validate_nbf = true;
    policy.set_issuer(&[iss]);
    policy.set_audience(&[aud]);
    policy.set_required_spec_claims(&["sub", "iss", "aud", "exp"]);
    // jsonwebtoken skips unparseable optional dates. Require an integer if supplied.
    #[derive(Deserialize)]
    struct VerifiedClaims {
        #[serde(flatten)]
        claims: Claims,
        #[serde(default, rename = "nbf")]
        _not_before: u64,
    }
    let claims = decode::<VerifiedClaims>(token, &DecodingKey::from_secret(&key(k)?), &policy)
        .ok()?
        .claims
        .claims;
    if claims.exp <= jsonwebtoken::get_current_timestamp() || claims.sub.is_empty() {
        return None;
    }
    Some(claims.sub)
}

unsafe extern "C" {
    fn axiom_str_len(s: *const c_char) -> u64;
    fn ax_alloc_str_buf(n: usize) -> *mut c_char;
    fn ax_str_made(s: *mut c_char, n: usize) -> *const c_char;
}

// All input pointers borrow Axiom strings for the duration of the call.
// Use runtime lengths so embedded NUL bytes are authenticated too.
unsafe fn input<'a>(s: *const c_char) -> Option<&'a str> {
    unsafe {
        if s.is_null() {
            return None;
        }
        std::str::from_utf8(std::slice::from_raw_parts(
            s.cast(),
            axiom_str_len(s) as usize,
        ))
        .ok()
    }
}

fn output(result: Option<String>) -> *const c_char {
    let Some(s) = result else { return c"".as_ptr() };
    unsafe {
        let buf = ax_alloc_str_buf(s.len());
        if buf.is_null() {
            return c"".as_ptr();
        }
        std::ptr::copy_nonoverlapping(s.as_ptr(), buf.cast(), s.len());
        ax_str_made(buf, s.len())
    }
}

macro_rules! export {
    ($name:ident ($($arg:ident),*) $(, $num:ident)? => $body:expr_2021) => {
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $name($($arg:*const c_char,)* $($num:u64)?) -> *const c_char { unsafe {
            output((|| { $(let $arg=input($arg)?;)* $body })())
        }}
    };
}
#[unsafe(no_mangle)]
extern "C" fn random_hex(count: u64) -> *const c_char {
    output(random(count))
}
export!(aes256gcm_seal(k,text,aad) => seal(k,text,aad));
export!(aes256gcm_open(k,data,aad) => open(k,data,aad));
export!(hmac_sha256(k,msg) => Some(hex::encode(hmac::sign(&mac_key(k)?,msg.as_bytes()))));
export!(ed25519_public(seed) => Some(hex::encode(pair(seed)?.public_key())));
export!(ed25519_sign(seed,msg) => Some(hex::encode(pair(seed)?.sign(msg.as_bytes()))));
export!(jwt_hs256_issue(k,sub,iss,aud), exp => issue(k,sub,iss,aud,exp));
export!(jwt_hs256_subject(k,token,iss,aud) => subject(k,token,iss,aud));

#[unsafe(no_mangle)]
unsafe extern "C" fn hmac_sha256_verify(
    k: *const c_char,
    msg: *const c_char,
    tag: *const c_char,
) -> i32 {
    unsafe {
        (|| {
            hmac::verify(
                &mac_key(input(k)?)?,
                input(msg)?.as_bytes(),
                &hex::decode(input(tag)?).ok()?,
            )
            .ok()
        })()
        .is_some() as i32
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ed25519_verify(
    pk: *const c_char,
    msg: *const c_char,
    sig: *const c_char,
) -> i32 {
    unsafe {
        (|| {
            signature::UnparsedPublicKey::new(&signature::ED25519, key(input(pk)?)?)
                .verify(input(msg)?.as_bytes(), &hex::decode(input(sig)?).ok()?)
                .ok()
        })()
        .is_some() as i32
    }
}

#[cfg(test)]
mod tests;
