use std::time::{SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use ring::{
    digest, hmac,
    rand::{SecureRandom, SystemRandom},
};

const KEY_DERIVATION_LABEL: &[u8] = b"cortex/rook/csrf-signing/v1";
const TOKEN_DOMAIN: &[u8] = b"cortex/rook/csrf-token/v1";
const TOKEN_VERSION: u8 = 1;
const MAX_AGE_SECS: u64 = 86_400;
const CLOCK_SKEW_SECS: u64 = 60;
const BINDING_LEN: usize = 32;
const NONCE_LEN: usize = 16;
const SIGNATURE_LEN: usize = 32;
const PAYLOAD_LEN: usize = 1 + 1 + 8 + 8 + BINDING_LEN + NONCE_LEN;
const TOKEN_LEN: usize = PAYLOAD_LEN + SIGNATURE_LEN;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CsrfValidation {
    Valid,
    MissingCookie,
    MissingHeader,
    Mismatch,
}

#[derive(Clone)]
pub struct CsrfGuard {
    signing_key: [u8; SIGNATURE_LEN],
    rng: SystemRandom,
}

#[derive(Debug)]
pub struct CsrfError;

impl CsrfGuard {
    pub fn from_persistent_secret(secret: &[u8]) -> Self {
        Self::with_signing_key(derive_csrf_signing_key(secret))
    }

    pub fn with_signing_key(signing_key: [u8; SIGNATURE_LEN]) -> Self {
        Self {
            signing_key,
            rng: SystemRandom::new(),
        }
    }

    pub fn generate_token(&self) -> Result<String, CsrfError> {
        self.generate_token_for(None)
    }

    pub fn generate_token_for(&self, auth_token_cookie: Option<&str>) -> Result<String, CsrfError> {
        let issued_at = unix_time().ok_or(CsrfError)?;
        let expires_at = issued_at.checked_add(MAX_AGE_SECS).ok_or(CsrfError)?;
        let mut payload = [0u8; PAYLOAD_LEN];
        payload[0] = TOKEN_VERSION;
        payload[1] = u8::from(auth_token_cookie.is_some());
        payload[2..10].copy_from_slice(&issued_at.to_be_bytes());
        payload[10..18].copy_from_slice(&expires_at.to_be_bytes());
        if let Some(cookie) = auth_token_cookie {
            payload[18..50].copy_from_slice(&session_binding(cookie));
        }
        self.rng.fill(&mut payload[50..]).map_err(|_| CsrfError)?;

        let signature = self.sign(&payload);
        let mut token = Vec::with_capacity(TOKEN_LEN);
        token.extend_from_slice(&payload);
        token.extend_from_slice(signature.as_ref());
        Ok(URL_SAFE_NO_PAD.encode(token))
    }

    pub fn token_for_session(
        &self,
        incoming_cookie: Option<&str>,
        auth_token_cookie: Option<&str>,
    ) -> Result<String, CsrfError> {
        if let Some(incoming) = incoming_cookie {
            if let Some(now) = unix_time() {
                if self.validate_token_at(incoming, auth_token_cookie, now) == CsrfValidation::Valid
                {
                    return Ok(incoming.to_owned());
                }
            }
        }
        self.generate_token_for(auth_token_cookie)
    }

    pub fn validate_for(
        &self,
        cookie_value: Option<&str>,
        header_value: Option<&str>,
        auth_token_cookie: Option<&str>,
    ) -> CsrfValidation {
        let Some(now) = unix_time() else {
            return CsrfValidation::Mismatch;
        };
        let Some(cookie) = cookie_value else {
            return CsrfValidation::MissingCookie;
        };
        let Some(header) = header_value else {
            return CsrfValidation::MissingHeader;
        };
        if !constant_time_equal(cookie.as_bytes(), header.as_bytes()) {
            return CsrfValidation::Mismatch;
        }
        self.validate_token_at(cookie, auth_token_cookie, now)
    }

    pub fn build_cookie_header(&self, token: &str, secure: bool) -> String {
        let mut cookie = format!("csrf_token={token}; SameSite=Strict; Path=/; Max-Age=86400");
        if secure {
            cookie.push_str("; Secure");
        }
        cookie
    }

    fn validate_token_at(
        &self,
        token_value: &str,
        auth_token_cookie: Option<&str>,
        now: u64,
    ) -> CsrfValidation {
        let Ok(token) = URL_SAFE_NO_PAD.decode(token_value) else {
            return CsrfValidation::Mismatch;
        };
        if token.len() != TOKEN_LEN {
            return CsrfValidation::Mismatch;
        }
        let (payload, signature) = token.split_at(PAYLOAD_LEN);
        if payload[0] != TOKEN_VERSION || self.verify(payload, signature).is_err() {
            return CsrfValidation::Mismatch;
        }

        let has_session = payload[1] == 1;
        if payload[1] > 1 || has_session != auth_token_cookie.is_some() {
            return CsrfValidation::Mismatch;
        }
        let issued_at = u64::from_be_bytes(payload[2..10].try_into().expect("fixed payload"));
        let expires_at = u64::from_be_bytes(payload[10..18].try_into().expect("fixed payload"));
        if issued_at > now.saturating_add(CLOCK_SKEW_SECS)
            || expires_at <= now
            || expires_at < issued_at
            || expires_at - issued_at > MAX_AGE_SECS
        {
            return CsrfValidation::Mismatch;
        }
        if let Some(cookie) = auth_token_cookie {
            if !constant_time_equal(&payload[18..50], &session_binding(cookie)) {
                return CsrfValidation::Mismatch;
            }
        } else if payload[18..50].iter().any(|byte| *byte != 0) {
            return CsrfValidation::Mismatch;
        }
        CsrfValidation::Valid
    }

    fn sign(&self, payload: &[u8]) -> hmac::Tag {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.signing_key);
        let mut message = Vec::with_capacity(TOKEN_DOMAIN.len() + payload.len());
        message.extend_from_slice(TOKEN_DOMAIN);
        message.extend_from_slice(payload);
        hmac::sign(&key, &message)
    }

    fn verify(&self, payload: &[u8], signature: &[u8]) -> Result<(), ring::error::Unspecified> {
        let key = hmac::Key::new(hmac::HMAC_SHA256, &self.signing_key);
        let mut message = Vec::with_capacity(TOKEN_DOMAIN.len() + payload.len());
        message.extend_from_slice(TOKEN_DOMAIN);
        message.extend_from_slice(payload);
        hmac::verify(&key, &message, signature)
    }
}

pub fn derive_csrf_signing_key(secret: &[u8]) -> [u8; SIGNATURE_LEN] {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    let derived = hmac::sign(&key, KEY_DERIVATION_LABEL);
    let mut signing_key = [0u8; SIGNATURE_LEN];
    signing_key.copy_from_slice(derived.as_ref());
    signing_key
}

fn unix_time() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left_byte, right_byte) in left.iter().zip(right) {
        difference |= left_byte ^ right_byte;
    }
    difference == 0
}

fn session_binding(auth_token_cookie: &str) -> [u8; BINDING_LEN] {
    let digest = digest::digest(&digest::SHA256, auth_token_cookie.as_bytes());
    let mut binding = [0u8; BINDING_LEN];
    binding.copy_from_slice(digest.as_ref());
    binding
}

#[cfg(test)]
mod tests {
    use super::{derive_csrf_signing_key, CsrfGuard, CsrfValidation};

    #[test]
    fn tokens_are_compatible_with_the_existing_axum_guard() {
        let secret = b"synthetic persistent CSRF secret for compatibility";
        let key = derive_csrf_signing_key(secret);
        assert_eq!(key, transport_axum::derive_csrf_signing_key(secret));

        let laravel_guard = CsrfGuard::with_signing_key(key);
        let axum_guard = transport_axum::middleware::csrf_guard::CsrfGuard::with_signing_key(key);
        let auth_cookie = "synthetic-session-cookie";

        let axum_token = axum_guard
            .generate_token_for(Some(auth_cookie))
            .expect("existing guard issues a token");
        assert_eq!(
            laravel_guard.validate_for(Some(&axum_token), Some(&axum_token), Some(auth_cookie)),
            CsrfValidation::Valid
        );

        let laravel_token = laravel_guard
            .generate_token_for(Some(auth_cookie))
            .expect("Laravel guard issues a token");
        assert_eq!(
            axum_guard.validate_for(
                Some(&laravel_token),
                Some(&laravel_token),
                Some(auth_cookie)
            ),
            transport_axum::middleware::csrf_guard::CsrfValidation::Valid
        );
        assert_eq!(
            laravel_guard.build_cookie_header(&laravel_token, true),
            axum_guard
                .build_cookie_header(&laravel_token, true)
                .to_str()
                .expect("existing guard cookie header")
        );
    }
}
