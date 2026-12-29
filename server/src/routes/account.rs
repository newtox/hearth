use crate::{
    auth::{hash_password, hash_token, sign_in, verify_password, AuthSession, AuthUser, Device},
    error::{bad, AppError, Result},
    limit::ClientIp,
    AppState,
};
use axum::{extract::State, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

#[derive(Deserialize)]
pub struct AccountBody {
    password: String,
    username: Option<String>,
    email: Option<String>,
    new_password: Option<String>,
    lang: Option<String>,
}

/// Changes username, email or password, after checking the current password.
/// A new email has to be confirmed again. A new password signs out all other sessions.
pub async fn update(State(st): State<AppState>, auth: AuthSession, Json(b): Json<AccountBody>) -> Result<Json<Value>> {
    let uid = auth.user;
    st.limits.check(format!("account:{uid}"), 10, Duration::from_secs(600))?;
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = $1").bind(uid).fetch_one(&st.db).await?;
    if !verify_password(b.password, hash).await {
        return bad("Wrong password");
    }
    if let Some(name) = &b.username {
        let Some(name) = crate::auth::clean_username(name) else {
            return bad("Username: 2–32 characters, only letters, digits, spaces, dot, dash and underscore");
        };
        let taken: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE lower(username) = lower($1) AND id <> $2)").bind(&name).bind(uid).fetch_one(&st.db).await?;
        if taken {
            return Err(AppError::Conflict("Already taken".into()));
        }
        sqlx::query("UPDATE users SET username = $1 WHERE id = $2").bind(&name).bind(uid).execute(&st.db).await?;
    }
    if let Some(email) = &b.email {
        let email = email.trim().to_lowercase();
        if email.len() > 254 || !email.contains('@') || email.starts_with('@') || email.ends_with('@') {
            return bad("Invalid email address");
        }
        let taken: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE email = $1 AND id <> $2)").bind(&email).bind(uid).fetch_one(&st.db).await?;
        if taken {
            return Err(AppError::Conflict("Already taken".into()));
        }
        let changed: bool = sqlx::query_scalar("SELECT email <> $1 FROM users WHERE id = $2").bind(&email).bind(uid).fetch_one(&st.db).await?;
        if changed {
            sqlx::query("UPDATE users SET email = $1, email_verified = $2 WHERE id = $3").bind(&email).bind(st.mailer.is_none()).bind(uid).execute(&st.db).await?;
            // A reset link mailed to the old address must not work any more.
            sqlx::query("DELETE FROM password_resets WHERE user_id = $1").bind(uid).execute(&st.db).await?;
            send_verification(&st, uid, b.lang.as_deref().unwrap_or("en")).await?;
        }
    }
    if let Some(new) = b.new_password {
        if new.len() < 8 || new.len() > 128 {
            return bad("Password: 8–128 characters");
        }
        let hash = hash_password(new).await?;
        sqlx::query("UPDATE users SET password_hash = $1 WHERE id = $2").bind(hash).bind(uid).execute(&st.db).await?;
        sqlx::query("DELETE FROM password_resets WHERE user_id = $1").bind(uid).execute(&st.db).await?;
        sqlx::query("DELETE FROM sessions WHERE user_id = $1 AND id <> $2").bind(uid).bind(auth.session).execute(&st.db).await?;
        st.hub.end_sessions(uid, Some(auth.session), None);
    }
    super::users::announce(&st, uid).await?;
    Ok(Json(super::users::me_json(&st, uid).await?))
}

/// Which optional features this server has set up: password reset, voice, email verification
/// and badge translation.
pub async fn config(State(st): State<AppState>) -> Json<Value> {
    Json(json!({ "password_reset": st.mailer.is_some(), "voice": st.livekit.is_some(), "email_verification": verification_required(&st), "translate": super::badges::translation_available() }))
}

/// Whether new email addresses have to be confirmed: needs a mail server,
/// and `EMAIL_VERIFICATION` not set to off.
pub fn verification_required(st: &AppState) -> bool {
    st.mailer.is_some() && !matches!(std::env::var("EMAIL_VERIFICATION").unwrap_or_default().to_lowercase().as_str(), "off" | "false" | "0" | "no")
}

/// Fails until the user has confirmed their email address, if that's required.
/// Unconfirmed users can't create or join servers or add friends.
pub async fn require_verified(st: &AppState, uid: Uuid) -> Result<()> {
    if !verification_required(st) {
        return Ok(());
    }
    let verified: bool = sqlx::query_scalar("SELECT email_verified FROM users WHERE id = $1").bind(uid).fetch_one(&st.db).await?;
    if verified {
        Ok(())
    } else {
        Err(AppError::Bad("Please confirm your email address first".into()))
    }
}

/// The subject and text of the confirmation mail in the user's language (de, da or en).
fn verify_mail(lang: &str, name: &str, link: &str) -> (&'static str, String) {
    match lang {
        "de" => (
            "E-Mail-Adresse bestätigen",
            format!("Hallo {name},\n\nbitte bestätige deine E-Mail-Adresse für Hearth über diesen Link. Er gilt 24 Stunden:\n\n{link}\n\nWenn du dich nicht bei Hearth angemeldet hast, kannst du diese Mail ignorieren.\n"),
        ),
        "da" => (
            "Bekræft e-mailadresse",
            format!("Hej {name},\n\nbekræft venligst din e-mailadresse til Hearth via dette link. Det gælder i 24 timer:\n\n{link}\n\nHvis du ikke har oprettet en konto på Hearth, kan du ignorere denne mail.\n"),
        ),
        _ => (
            "Confirm your email address",
            format!("Hi {name},\n\nplease confirm your email address for Hearth with this link. It is valid for 24 hours:\n\n{link}\n\nIf you did not sign up for Hearth, you can ignore this email.\n"),
        ),
    }
}

/// Sends a link to confirm the user's email address, valid for 24 hours.
/// Does nothing without a mail server or if the address is already confirmed.
pub async fn send_verification(st: &AppState, uid: Uuid, lang: &str) -> Result<()> {
    let Some(mailer) = st.mailer.clone() else { return Ok(()) };
    let (email, name, verified): (String, String, bool) = sqlx::query_as("SELECT email, display_name, email_verified FROM users WHERE id = $1").bind(uid).fetch_one(&st.db).await?;
    if verified {
        return Ok(());
    }
    let token = hex::encode(rand::random::<[u8; 32]>());
    sqlx::query("DELETE FROM email_verifications WHERE user_id = $1 OR expires_at < now()").bind(uid).execute(&st.db).await?;
    sqlx::query("INSERT INTO email_verifications (token_hash, user_id, email, expires_at) VALUES ($1, $2, $3, now() + interval '24 hours')")
        .bind(hash_token(&token))
        .bind(uid)
        .bind(&email)
        .execute(&st.db)
        .await?;
    let base = std::env::var("PUBLIC_URL").unwrap_or_default();
    let link = format!("{}/#/verify/{token}", base.trim_end_matches('/'));
    let (subject, body) = verify_mail(lang, &name, &link);
    tokio::spawn(async move {
        mailer.send(&email, subject, body).await;
    });
    Ok(())
}

#[derive(Deserialize)]
pub struct ResendBody {
    lang: Option<String>,
}

/// Sends the confirmation mail again, at most three times an hour.
pub async fn resend(State(st): State<AppState>, AuthUser(uid): AuthUser, Json(b): Json<ResendBody>) -> Result<Json<Value>> {
    if st.mailer.is_none() {
        return Err(AppError::Unavailable("Password reset by email is not set up on this server".into()));
    }
    st.limits.check(format!("verify:{uid}"), 3, Duration::from_secs(3600))?;
    send_verification(&st, uid, b.lang.as_deref().unwrap_or("en")).await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub struct VerifyBody {
    token: String,
}

/// Confirms the email address with the link's token. Only works if the address hasn't changed since.
pub async fn verify(State(st): State<AppState>, ClientIp(ip): ClientIp, Json(b): Json<VerifyBody>) -> Result<Json<Value>> {
    st.limits.check(format!("verifylink:{ip}"), 20, Duration::from_secs(3600))?;
    let row: Option<(Uuid, String)> = sqlx::query_as("DELETE FROM email_verifications WHERE token_hash = $1 AND expires_at > now() RETURNING user_id, email")
        .bind(hash_token(b.token.trim()))
        .fetch_optional(&st.db)
        .await?;
    let Some((uid, email)) = row else { return bad("This link is invalid or has expired") };
    let done = sqlx::query("UPDATE users SET email_verified = true WHERE id = $1 AND email = $2").bind(uid).bind(&email).execute(&st.db).await?;
    if done.rows_affected() == 0 {
        return bad("This link is invalid or has expired");
    }
    super::users::announce(&st, uid).await?;
    Ok(Json(json!({})))
}

/// Creates a password reset link valid for 24 hours, for the `reset-link` command.
/// `None` if there's no such user.
pub async fn reset_link(db: &sqlx::PgPool, login: &str) -> Result<Option<String>> {
    let login = login.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let uid: Option<Uuid> = sqlx::query_scalar("SELECT id FROM users WHERE lower(username) = $1 OR email = $1").bind(&login).fetch_optional(db).await?;
    let Some(uid) = uid else { return Ok(None) };
    let token = hex::encode(rand::random::<[u8; 32]>());
    sqlx::query("DELETE FROM password_resets WHERE user_id = $1 OR expires_at < now()").bind(uid).execute(db).await?;
    sqlx::query("INSERT INTO password_resets (token_hash, user_id, expires_at) VALUES ($1, $2, now() + interval '24 hours')").bind(hash_token(&token)).bind(uid).execute(db).await?;
    let base = std::env::var("PUBLIC_URL").unwrap_or_default();
    Ok(Some(format!("{}/#/reset/{token}", base.trim_end_matches('/'))))
}

#[derive(Deserialize)]
pub struct ForgotBody {
    login: String,
    lang: Option<String>,
}

/// The subject and text of the password reset mail in the user's language (de, da or en).
fn reset_mail(lang: &str, name: &str, link: &str) -> (&'static str, String) {
    match lang {
        "de" => (
            "Passwort zurücksetzen",
            format!("Hallo {name},\n\nüber diesen Link setzt du ein neues Passwort. Er gilt eine Stunde lang:\n\n{link}\n\nWenn du das nicht angefordert hast, kannst du diese Mail ignorieren. Dein Passwort bleibt dann unverändert.\n"),
        ),
        "da" => (
            "Nulstil adgangskode",
            format!("Hej {name},\n\nvia dette link vælger du en ny adgangskode. Det gælder i en time:\n\n{link}\n\nHvis du ikke har bedt om det, kan du ignorere denne mail. Din adgangskode forbliver uændret.\n"),
        ),
        _ => (
            "Reset your password",
            format!("Hi {name},\n\nuse this link to choose a new password. It is valid for one hour:\n\n{link}\n\nIf you did not ask for this, you can ignore this email and your password stays the same.\n"),
        ),
    }
}

/// Mails a password reset link valid for an hour. Answers the same whether the user exists or not,
/// so it can't be used to find accounts.
pub async fn forgot(State(st): State<AppState>, ClientIp(ip): ClientIp, Json(b): Json<ForgotBody>) -> Result<Json<Value>> {
    let Some(mailer) = st.mailer.clone() else {
        return Err(AppError::Unavailable("Password reset by email is not set up on this server".into()));
    };
    st.limits.check(format!("forgot:{ip}"), 5, Duration::from_secs(3600))?;
    let login = b.login.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let user: Option<(Uuid, String, String)> = sqlx::query_as("SELECT id, email, display_name FROM users WHERE lower(username) = $1 OR email = $1").bind(&login).fetch_optional(&st.db).await?;
    if let Some((uid, email, name)) = user {
        let token = hex::encode(rand::random::<[u8; 32]>());
        sqlx::query("DELETE FROM password_resets WHERE user_id = $1 OR expires_at < now()").bind(uid).execute(&st.db).await?;
        sqlx::query("INSERT INTO password_resets (token_hash, user_id, expires_at) VALUES ($1, $2, now() + interval '1 hour')")
            .bind(hash_token(&token))
            .bind(uid)
            .execute(&st.db)
            .await?;
        let base = std::env::var("PUBLIC_URL").unwrap_or_default();
        let link = format!("{}/#/reset/{token}", base.trim_end_matches('/'));
        let (subject, body) = reset_mail(b.lang.as_deref().unwrap_or("en"), &name, &link);
        tokio::spawn(async move {
            mailer.send(&email, subject, body).await;
        });
    }
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
pub struct ResetBody {
    token: String,
    password: String,
}

/// Sets a new password with a reset token, signs out all sessions and signs in here.
pub async fn reset(State(st): State<AppState>, device: Device, Json(b): Json<ResetBody>) -> Result<Json<Value>> {
    let ip = device.ip.clone();
    st.limits.check(format!("reset:{ip}"), 10, Duration::from_secs(3600))?;
    if b.password.len() < 8 || b.password.len() > 128 {
        return bad("Password: 8–128 characters");
    }
    let uid: Option<Uuid> = sqlx::query_scalar("DELETE FROM password_resets WHERE token_hash = $1 AND expires_at > now() RETURNING user_id")
        .bind(hash_token(b.token.trim()))
        .fetch_optional(&st.db)
        .await?;
    let Some(uid) = uid else { return bad("This link is invalid or has expired") };
    let hash = hash_password(b.password).await?;
    sqlx::query("UPDATE users SET password_hash = $1 WHERE id = $2").bind(hash).bind(uid).execute(&st.db).await?;
    sqlx::query("DELETE FROM sessions WHERE user_id = $1").bind(uid).execute(&st.db).await?;
    st.hub.end_sessions(uid, None, None);
    sign_in(&st, uid, &device).await
}
