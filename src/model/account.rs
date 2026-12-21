//! Accounts: registration, credential checks and sign-in sessions.
//!
//! Passwords are hashed with Argon2id on a bounded blocking pool (`PasswordHashRuntime`). A login
//! with an unknown username still verifies one hash (a dummy), so the response time does not tell
//! whether the username exists. Sessions are random opaque tokens; only their SHA-256 is stored.

use std::collections::HashMap;

use aster_forge_auth::PasswordHashRuntime;
use chrono::Duration;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, ExprTrait, QueryFilter, Set,
};

use super::entity::{account, session};
use super::{Clock, ModelError, ModelResult, sha256_hex};

/// How long a sign-in lasts.
pub const SESSION_DAYS: i64 = 14;
/// Minimum password length, in characters.
pub const MIN_PASSWORD_CHARS: usize = 8;
const MAX_PASSWORD_CHARS: usize = 256;

const WRONG_CREDENTIALS: &str = "Wrong username or password.";

/// Password hashing with a bounded worker budget, plus the dummy hash for unknown usernames.
#[derive(Clone, Debug)]
pub struct Passwords {
    runtime: PasswordHashRuntime,
    dummy_hash: String,
}

impl Passwords {
    /// Creates the hasher with `max_concurrency` parallel jobs and computes the dummy hash once.
    ///
    /// # Errors
    ///
    /// Returns [`ModelError::Invalid`] when hashing is unavailable.
    pub async fn new(max_concurrency: usize) -> ModelResult<Self> {
        let runtime = PasswordHashRuntime::new(max_concurrency)
            .map_err(|e| ModelError::Database(format!("password hashing unavailable: {e}")))?;
        let dummy_hash = runtime
            .hash_password(&new_token())
            .await
            .map_err(|e| ModelError::Database(format!("password hashing unavailable: {e}")))?;
        Ok(Self {
            runtime,
            dummy_hash,
        })
    }

    async fn hash(&self, password: &str) -> ModelResult<String> {
        self.runtime
            .hash_password(password)
            .await
            .map_err(|e| ModelError::Database(format!("password hashing failed: {e}")))
    }

    /// Verifies against `stored`, or against the dummy hash when there is no account, so both
    /// paths cost one verification.
    async fn verify(&self, password: &str, stored: Option<&str>) -> bool {
        let hash = stored.unwrap_or(&self.dummy_hash);
        let valid = self
            .runtime
            .verify_password(password, hash)
            .await
            .is_ok_and(|v| v.is_valid);
        valid && stored.is_some()
    }
}

/// A random 256-bit-class token (two UUIDv4 values, 244 random bits), hex encoded.
fn new_token() -> String {
    let mut token = aster_forge_utils::id::new_short_token();
    token.push_str(&aster_forge_utils::id::new_short_token());
    token
}

/// Validates and lowercases a username.
///
/// # Errors
///
/// Returns [`ModelError::Invalid`] with a message for the user.
pub fn normalize_username(raw: &str) -> ModelResult<String> {
    let username = raw.trim().to_lowercase();
    let length = username.chars().count();
    if !(3..=32).contains(&length) {
        return Err(ModelError::invalid(
            "The username must be 3 to 32 characters long.",
        ));
    }
    if !username
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'))
    {
        return Err(ModelError::invalid(
            "The username may contain only letters, digits, `_`, `.` and `-`.",
        ));
    }
    Ok(username)
}

fn normalize_display_name(raw: &str, username: &str) -> ModelResult<String> {
    let name = raw.trim();
    if name.is_empty() {
        return Ok(username.to_owned());
    }
    if name.chars().count() > 64 {
        return Err(ModelError::invalid(
            "The display name is longer than 64 characters.",
        ));
    }
    Ok(name.to_owned())
}

fn check_password(password: &str) -> ModelResult<()> {
    let length = password.chars().count();
    if length < MIN_PASSWORD_CHARS {
        return Err(ModelError::invalid(format!(
            "The password must have at least {MIN_PASSWORD_CHARS} characters."
        )));
    }
    if length > MAX_PASSWORD_CHARS {
        return Err(ModelError::invalid("The password is too long."));
    }
    Ok(())
}

/// Loads an account.
///
/// # Errors
///
/// Returns [`ModelError::NotFound`] for an unknown id.
pub async fn get<C: ConnectionTrait>(db: &C, account_id: i64) -> ModelResult<account::Model> {
    account::Entity::find_by_id(account_id)
        .one(db)
        .await?
        .ok_or(ModelError::NotFound("account"))
}

/// Finds an account by username (case-insensitive).
///
/// # Errors
///
/// Returns a database error.
pub async fn find_by_username<C: ConnectionTrait>(
    db: &C,
    raw_username: &str,
) -> ModelResult<Option<account::Model>> {
    let username = raw_username.trim().to_lowercase();
    Ok(account::Entity::find()
        .filter(account::Column::Username.eq(username))
        .one(db)
        .await?)
}

/// Display names of the given accounts, for attribution in history and build pages.
///
/// # Errors
///
/// Returns a database error.
pub async fn names<C: ConnectionTrait>(
    db: &C,
    ids: impl IntoIterator<Item = i64>,
) -> ModelResult<HashMap<i64, String>> {
    let mut ids: Vec<i64> = ids.into_iter().collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(account::Entity::find()
        .filter(account::Column::Id.is_in(ids))
        .all(db)
        .await?
        .into_iter()
        .map(|a| (a.id, a.display_name))
        .collect())
}

/// Registers a new account.
///
/// # Errors
///
/// Returns [`ModelError::Invalid`] for bad input or [`ModelError::Conflict`] for a taken username.
pub async fn register(
    db: &sea_orm::DatabaseConnection,
    passwords: &Passwords,
    raw_username: &str,
    raw_display_name: &str,
    password: &str,
    clock: &dyn Clock,
) -> ModelResult<account::Model> {
    let username = normalize_username(raw_username)?;
    let display_name = normalize_display_name(raw_display_name, &username)?;
    check_password(password)?;
    let password_hash = passwords.hash(password).await?;
    aster_forge_db::transaction::with_transaction(db, async |txn| {
        if find_by_username(txn, &username).await?.is_some() {
            return Err(ModelError::Conflict(format!(
                "The username `{username}` is already taken."
            )));
        }
        Ok(account::ActiveModel {
            username: Set(username),
            display_name: Set(display_name),
            password_hash: Set(password_hash),
            created_at: Set(super::now(clock)?),
            ..Default::default()
        }
        .insert(txn)
        .await?)
    })
    .await
}

/// Checks a username and password. The error message never says which of the two was wrong.
///
/// # Errors
///
/// Returns [`ModelError::Invalid`] for wrong credentials.
pub async fn authenticate<C: ConnectionTrait>(
    db: &C,
    passwords: &Passwords,
    raw_username: &str,
    password: &str,
) -> ModelResult<account::Model> {
    let account = find_by_username(db, raw_username).await?;
    let valid = passwords
        .verify(password, account.as_ref().map(|a| a.password_hash.as_str()))
        .await;
    match account {
        Some(account) if valid => Ok(account),
        _ => Err(ModelError::invalid(WRONG_CREDENTIALS)),
    }
}

/// Starts a session and returns the token for the cookie. Only its hash is stored.
///
/// # Errors
///
/// Returns a database error.
pub async fn start_session<C: ConnectionTrait>(
    db: &C,
    account_id: i64,
    clock: &dyn Clock,
) -> ModelResult<String> {
    let token = new_token();
    let now = super::now(clock)?;
    session::ActiveModel {
        account_id: Set(account_id),
        token_hash: Set(sha256_hex(token.as_bytes())),
        created_at: Set(now),
        expires_at: Set(now + Duration::days(SESSION_DAYS)),
        ..Default::default()
    }
    .insert(db)
    .await?;
    Ok(token)
}

/// The account signed in with `token`, if the session exists and has not expired.
///
/// # Errors
///
/// Returns a database error.
pub async fn session_account<C: ConnectionTrait>(
    db: &C,
    token: &str,
    clock: &dyn Clock,
) -> ModelResult<Option<account::Model>> {
    let Some(session) = session::Entity::find()
        .filter(session::Column::TokenHash.eq(sha256_hex(token.as_bytes())))
        .one(db)
        .await?
    else {
        return Ok(None);
    };
    if session.expires_at <= super::now(clock)? {
        return Ok(None);
    }
    Ok(account::Entity::find_by_id(session.account_id)
        .one(db)
        .await?)
}

/// Ends the session of `token`, and drops expired sessions while at it.
///
/// # Errors
///
/// Returns a database error.
pub async fn end_session<C: ConnectionTrait>(
    db: &C,
    token: &str,
    clock: &dyn Clock,
) -> ModelResult<()> {
    let now = super::now(clock)?;
    session::Entity::delete_many()
        .filter(
            session::Column::TokenHash
                .eq(sha256_hex(token.as_bytes()))
                .or(session::Column::ExpiresAt.lte(now)),
        )
        .exec(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames_are_lowercased_and_checked() {
        assert_eq!(normalize_username("  Alice_01 ").unwrap(), "alice_01");
        assert!(normalize_username("ab").is_err());
        assert!(normalize_username("has space").is_err());
        assert!(normalize_username("x".repeat(33).as_str()).is_err());
        assert!(normalize_username("名字abc").is_err());
    }

    #[test]
    fn tokens_are_long_and_distinct() {
        let a = new_token();
        assert_eq!(a.len(), 64);
        assert_ne!(a, new_token());
    }
}
