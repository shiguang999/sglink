// SPDX-License-Identifier: AGPL-3.0-or-later
//! Account API: register, login, current user and logout, plus the Bearer
//! session check shared by the device endpoints.
//!
//! Passwords are hashed with Argon2id (default parameters from the `argon2`
//! crate) and never stored or returned in clear text. Session tokens are 32
//! random bytes, hex encoded; the database only stores their SHA-256 hash.

use argon2::password_hash::phc::PasswordHash;
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::api;
use crate::db::{CreateUserError, NameConflict, UserRecord};
use crate::state::AppState;
use crate::unix_secs;

/// Session token length in random bytes (64 lower-case hex characters).
const SESSION_TOKEN_BYTES: usize = 32;
/// Minimum password length in bytes.
const MIN_PASSWORD_LEN: usize = 8;
/// Maximum password length in bytes (Argon2 input bound; also keeps requests
/// cheap to hash).
const MAX_PASSWORD_LEN: usize = 128;

/// Build the account routes mounted on the 9585 listener.
pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/register", post(register))
        .route("/api/auth/login", post(login))
        .route("/api/auth/me", get(me))
        .route("/api/auth/logout", post(logout))
}

#[derive(Debug, Deserialize)]
struct RegisterRequest {
    email: String,
    username: String,
    password: String,
}

async fn register(State(state): State<AppState>, body: Bytes) -> Response {
    let request: RegisterRequest = match api::parse_json_body(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let email = match validate_email(&request.email) {
        Ok(email) => email,
        Err(message) => return api::bad_request("invalid_email", message),
    };
    let username = match validate_username(&request.username) {
        Ok(username) => username,
        Err(message) => return api::bad_request("invalid_username", message),
    };
    if let Err(message) = validate_password(&request.password) {
        return api::bad_request("invalid_password", message);
    }

    let now = unix_secs();
    // Fail fast before paying for Argon2 when the names are already taken.
    match state.store.user_conflict(&email, &username) {
        Ok(Some(NameConflict::Email)) => return email_taken(),
        Ok(Some(NameConflict::Username)) => return username_taken(),
        Ok(None) => {}
        Err(error) => {
            eprintln!("[sglink-server] register: user lookup failed: {error}");
            return api::internal_error();
        }
    }
    let password_hash = match hash_password(&request.password) {
        Ok(hash) => hash,
        Err(error) => {
            eprintln!("[sglink-server] register: password hashing failed: {error}");
            return api::internal_error();
        }
    };
    let user = match state
        .store
        .create_user(&email, &username, &password_hash, now)
    {
        Ok(user) => user,
        Err(CreateUserError::EmailTaken) => return email_taken(),
        Err(CreateUserError::UsernameTaken) => return username_taken(),
        Err(CreateUserError::Store(error)) => {
            eprintln!("[sglink-server] register: insert failed: {error}");
            return api::internal_error();
        }
    };

    match issue_session(&state, &user) {
        Ok(session) => api::created_json(session_json(&user, session)),
        Err(response) => response,
    }
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    #[serde(default)]
    email_or_username: Option<String>,
    #[serde(default)]
    identifier: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    username: Option<String>,
    password: String,
}

impl LoginRequest {
    fn identifier(&self) -> Option<&str> {
        [
            self.email_or_username.as_deref(),
            self.identifier.as_deref(),
            self.email.as_deref(),
            self.username.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|value| !value.is_empty())
    }
}

async fn login(State(state): State<AppState>, body: Bytes) -> Response {
    let request: LoginRequest = match api::parse_json_body(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let Some(identifier) = request.identifier() else {
        return api::bad_request("invalid_request", "field `email_or_username` is required");
    };
    if request.password.is_empty() {
        return api::bad_request("invalid_request", "field `password` is required");
    }

    let found = match state.store.find_login_user(identifier) {
        Ok(found) => found,
        Err(error) => {
            eprintln!("[sglink-server] login: user lookup failed: {error}");
            return api::internal_error();
        }
    };
    let Some(login_user) = found else {
        return invalid_credentials();
    };
    if !verify_password(&request.password, &login_user.password_hash) {
        return invalid_credentials();
    }
    match issue_session(&state, &login_user.user) {
        Ok(session) => api::ok_json(session_json(&login_user.user, session)),
        Err(response) => response,
    }
}

async fn me(State(state): State<AppState>, headers: HeaderMap) -> Response {
    match require_user(&state, &headers) {
        Ok(user) => api::ok_json(json!({"ok": true, "user": user})),
        Err(response) => response,
    }
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(response) = require_user(&state, &headers) {
        return response;
    }
    let Some(token) = api::bearer_token(&headers) else {
        return api::unauthorized("missing Authorization: Bearer <token>");
    };
    match state.store.delete_session(&hash_token(token)) {
        Ok(_) => api::ok_json(json!({"ok": true})),
        Err(error) => {
            eprintln!("[sglink-server] logout: delete failed: {error}");
            api::internal_error()
        }
    }
}

/// Resolve `Authorization: Bearer <token>` to the current user, or return the
/// `401` response to send back. Shared by the device routes.
pub(crate) fn require_user(state: &AppState, headers: &HeaderMap) -> Result<UserRecord, Response> {
    let Some(token) = api::bearer_token(headers) else {
        return Err(api::unauthorized(
            "missing or malformed Authorization header; expected `Bearer <token>`",
        ));
    };
    match state.store.session_user(&hash_token(token), unix_secs()) {
        Ok(Some(user)) => Ok(user),
        Ok(None) => Err(api::unauthorized(
            "session token is invalid, expired, or was logged out",
        )),
        Err(error) => {
            eprintln!("[sglink-server] session lookup failed: {error}");
            Err(api::internal_error())
        }
    }
}

struct SessionToken {
    token: String,
    expires_at: u64,
    expires_in_secs: u64,
}

fn issue_session(state: &AppState, user: &UserRecord) -> Result<SessionToken, Response> {
    // Start the TTL *after* the (deliberately slow) password hash/verify so a
    // freshly issued session always gets its full lifetime.
    let now = unix_secs();
    let ttl = state.session_ttl.as_secs().max(1);
    let token = api::random_hex(SESSION_TOKEN_BYTES);
    let expires_at = now.saturating_add(ttl);
    if let Err(error) = state
        .store
        .create_session(&hash_token(&token), user.id, now, expires_at)
    {
        eprintln!("[sglink-server] failed to create session: {error}");
        return Err(api::internal_error());
    }
    Ok(SessionToken {
        token,
        expires_at,
        expires_in_secs: ttl,
    })
}

fn session_json(user: &UserRecord, session: SessionToken) -> Value {
    json!({
        "ok": true,
        "token": session.token,
        "token_type": "Bearer",
        "expires_in_secs": session.expires_in_secs,
        "expires_at": session.expires_at,
        "user": user,
    })
}

fn email_taken() -> Response {
    api::error_response(
        axum::http::StatusCode::CONFLICT,
        "email_taken",
        "an account with this email already exists",
    )
}

fn username_taken() -> Response {
    api::error_response(
        axum::http::StatusCode::CONFLICT,
        "username_taken",
        "an account with this username already exists",
    )
}

fn invalid_credentials() -> Response {
    api::error_response(
        axum::http::StatusCode::UNAUTHORIZED,
        "invalid_credentials",
        "email/username or password is incorrect",
    )
}

/// `Argon2id` PHC string (random salt generated by the crate).
fn hash_password(password: &str) -> Result<String, argon2::password_hash::Error> {
    let hash = Argon2::default().hash_password(password.as_bytes())?;
    Ok(hash.to_string())
}

fn verify_password(password: &str, stored_hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored_hash) else {
        // A corrupt stored hash is treated as "no match", never as a panic.
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Lower-case hex SHA-256 of a bearer token; only this digest is persisted.
fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(digest.len() * 2);
    for byte in digest {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

/// Basic email validation: a single `@`, dot-separated domain, ASCII local
/// part characters, at most 254 bytes. Returns the trimmed lower-case form.
fn validate_email(raw: &str) -> Result<String, &'static str> {
    let email = raw.trim().to_ascii_lowercase();
    if email.is_empty() {
        return Err("email must not be empty");
    }
    if email.len() > 254 {
        return Err("email must be at most 254 bytes");
    }
    if email
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err("email must not contain whitespace or control characters");
    }
    let Some((local, domain)) = email.split_once('@') else {
        return Err("email must contain `@`");
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return Err("email must be of the form local@domain");
    }
    if local.len() > 64 || domain.len() > 253 {
        return Err("email local part must be at most 64 bytes and domain at most 253");
    }
    if !domain
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '.'))
    {
        return Err("email domain may only contain ASCII letters, digits, `-` and `.`");
    }
    if !domain.contains('.')
        || domain.split('.').any(|label| {
            label.is_empty()
                || !label
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || character == '-')
                || label.starts_with('-')
                || label.ends_with('-')
        })
    {
        return Err("email domain is malformed");
    }
    if !local.chars().all(|character| {
        character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '+' | '-')
    }) {
        return Err(
            "email local part may only contain ASCII letters, digits, `.`, `_`, `+` or `-`",
        );
    }
    Ok(email)
}

/// Username validation: 3–32 characters, ASCII letters/digits plus `.`, `_`,
/// `-`; trimmed. Stored as typed, compared case-insensitively.
fn validate_username(raw: &str) -> Result<String, &'static str> {
    let username = raw.trim();
    let length = username.chars().count();
    if !(3..=32).contains(&length) {
        return Err("username must be 3 to 32 characters long");
    }
    if !username
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | '-'))
    {
        return Err("username may only contain ASCII letters, digits, `.`, `_` or `-`");
    }
    Ok(username.to_string())
}

/// Password validation: 8–128 bytes, no other composition rules.
fn validate_password(password: &str) -> Result<(), &'static str> {
    if password.len() < MIN_PASSWORD_LEN {
        return Err("password must be at least 8 bytes long");
    }
    if password.len() > MAX_PASSWORD_LEN {
        return Err("password must be at most 128 bytes long");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2_round_trip_and_wrong_password() {
        let hash = hash_password("correct horse battery").expect("hash password");
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password("correct horse battery", &hash));
        assert!(!verify_password("wrong password", &hash));
        assert!(!verify_password(
            "correct horse battery",
            "not-a-phc-string"
        ));
        // Random salts: the same password hashes differently every time.
        let second = hash_password("correct horse battery").expect("hash password");
        assert_ne!(hash, second);
    }

    #[test]
    fn input_validation_accepts_and_rejects_expected_shapes() {
        assert_eq!(
            validate_email("  Alice@Example.COM ").unwrap(),
            "alice@example.com"
        );
        assert!(validate_email("alice@example.com").is_ok());
        for bad in [
            "",
            "alice",
            "alice@",
            "@example.com",
            "a@b@c.com",
            "alice@example",
            "alice@exa mple.com",
            "alice@-example.com",
            "alice@example-.com",
            "alice@example..com",
        ] {
            assert!(
                validate_email(bad).is_err(),
                "email {bad:?} should be invalid"
            );
        }
        assert!(validate_username("alice").is_ok());
        assert!(validate_username("a.b_c-1").is_ok());
        assert!(validate_username("  alice  ").unwrap() == "alice");
        assert!(validate_username("ab").is_err());
        assert!(validate_username("alice@example").is_err());
        assert!(validate_username("alice smith").is_err());
        assert!(validate_password("12345678").is_ok());
        assert!(validate_password("1234567").is_err());
        assert!(validate_password(&"x".repeat(129)).is_err());
    }

    #[test]
    fn session_tokens_are_hex_and_hashed() {
        let token = api::random_hex(SESSION_TOKEN_BYTES);
        assert_eq!(token.len(), 64);
        assert!(token.chars().all(|character| character.is_ascii_hexdigit()));
        let digest = hash_token(&token);
        assert_eq!(digest.len(), 64);
        assert_ne!(digest, token);
        assert_eq!(digest, hash_token(&token));
        assert_ne!(digest, hash_token("another-token"));
    }
}
