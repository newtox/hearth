use super::{clean_color, clean_name, users::announce};
use crate::{auth::AuthUser, error::{bad, AppError, Result}, models::{Badge, ADMIN_EXPR}, AppState};
use axum::{extract::{Path, State}, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use uuid::Uuid;

pub const ICONS: [&str; 13] = ["crown", "wrench", "shield", "gem", "star", "heart", "bolt", "flame", "leaf", "gamepad", "broadcast", "mic", "calendar"];

/// Fails with `Forbidden` unless the user is an instance admin.
async fn require_admin(st: &AppState, uid: Uuid) -> Result<()> {
    let admin: bool = sqlx::query_scalar(&format!("SELECT {ADMIN_EXPR} FROM users WHERE id = $1")).bind(uid).fetch_one(&st.db).await?;
    if admin { Ok(()) } else { Err(AppError::Forbidden) }
}

/// All badges that can be granted, in their display order.
pub async fn list(State(st): State<AppState>, AuthUser(_): AuthUser) -> Result<Json<Vec<Badge>>> {
    Ok(Json(sqlx::query_as("SELECT id, name, description, icon, color, translations, grants_admin FROM badges ORDER BY position, name").fetch_all(&st.db).await?))
}

const LANGS: [&str; 2] = ["de", "da"];

#[derive(Deserialize, Default, Clone)]
pub struct Text {
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
}

#[derive(Deserialize)]
pub struct BadgeBody {
    name: String,
    #[serde(default)]
    description: String,
    icon: String,
    color: Option<String>,
    #[serde(default)]
    translations: HashMap<String, Text>,
    #[serde(default)]
    grants_admin: bool,
}

struct Clean {
    name: String,
    description: String,
    icon: String,
    color: String,
    translations: Value,
    grants_admin: bool,
}

/// Translates the texts from English with DeepL. `None` without an API key or if it fails.
async fn deepl(texts: &[&str], lang: &str) -> Option<Vec<String>> {
    let key = std::env::var("DEEPL_API_KEY").ok().filter(|k| !k.trim().is_empty())?;
    let host = if key.trim().ends_with(":fx") { "https://api-free.deepl.com" } else { "https://api.deepl.com" };
    let res = reqwest::Client::new()
        .post(format!("{host}/v2/translate"))
        .header("Authorization", format!("DeepL-Auth-Key {}", key.trim()))
        .json(&json!({ "text": texts, "source_lang": "EN", "target_lang": lang.to_uppercase() }))
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .ok()?;
    let body: Value = res.error_for_status().ok()?.json().await.ok()?;
    body["translations"].as_array().map(|list| list.iter().filter_map(|t| t["text"].as_str().map(str::to_string)).collect())
}

/// Whether a DeepL API key is set, so missing badge translations are filled in.
pub fn translation_available() -> bool {
    std::env::var("DEEPL_API_KEY").is_ok_and(|k| !k.trim().is_empty())
}

/// Checks a badge: name, description, a built-in icon or a single emoji, and a color.
/// Missing German and Danish texts are translated with DeepL, if available.
async fn clean(b: BadgeBody) -> Result<Clean> {
    let name = clean_name(&b.name, 32, "Name")?;
    let icon = b.icon.trim().to_string();
    let built_in = icon.strip_prefix("svg:").is_some_and(|name| ICONS.contains(&name));
    if !built_in && (icon.is_empty() || icon.len() > 16 || icon.chars().any(|c| c.is_ascii() || c.is_control())) {
        return bad("Unknown symbol");
    }
    let description = b.description.trim().to_string();
    if description.chars().count() > 120 {
        return bad("Description: at most 120 characters");
    }
    let color = clean_color(&b.color)?.unwrap_or_else(|| "#8b6cff".into());
    let mut out = serde_json::Map::new();
    for lang in LANGS {
        let given = b.translations.get(lang).cloned().unwrap_or_default();
        let mut t_name = given.name.trim().to_string();
        let mut t_desc = given.description.trim().to_string();
        if t_name.is_empty() || (t_desc.is_empty() && !description.is_empty()) {
            if let Some(found) = deepl(&[&name, &description], lang).await {
                if t_name.is_empty() {
                    t_name = found.first().cloned().unwrap_or_default();
                }
                if t_desc.is_empty() && !description.is_empty() {
                    t_desc = found.get(1).cloned().unwrap_or_default();
                }
            }
        }
        if t_name.chars().count() > 32 || t_desc.chars().count() > 120 {
            return bad("Translation too long");
        }
        if !t_name.is_empty() || !t_desc.is_empty() {
            out.insert(lang.into(), json!({ "name": t_name, "description": t_desc }));
        }
    }
    Ok(Clean { name, description, icon, color, translations: Value::Object(out), grants_admin: b.grants_admin })
}

/// Creates a badge. Admins only.
pub async fn create(State(st): State<AppState>, AuthUser(uid): AuthUser, Json(b): Json<BadgeBody>) -> Result<Json<Badge>> {
    require_admin(&st, uid).await?;
    let c = clean(b).await?;
    Ok(Json(
        sqlx::query_as(
            "INSERT INTO badges (id, name, description, icon, color, translations, grants_admin, position) VALUES ($1, $2, $3, $4, $5, $6, $7, (SELECT COALESCE(max(position), 0) + 1 FROM badges)) RETURNING id, name, description, icon, color, translations, grants_admin",
        )
        .bind(Uuid::now_v7())
        .bind(c.name)
        .bind(c.description)
        .bind(c.icon)
        .bind(c.color)
        .bind(c.translations)
        .bind(c.grants_admin)
        .fetch_one(&st.db)
        .await?,
    ))
}

/// Changes a badge and updates the profiles of everyone who has it. Admins only.
pub async fn update(State(st): State<AppState>, AuthUser(uid): AuthUser, Path(bid): Path<Uuid>, Json(b): Json<BadgeBody>) -> Result<Json<Badge>> {
    require_admin(&st, uid).await?;
    let c = clean(b).await?;
    let badge: Badge = sqlx::query_as("UPDATE badges SET name = $2, description = $3, icon = $4, color = $5, translations = $6, grants_admin = $7 WHERE id = $1 RETURNING id, name, description, icon, color, translations, grants_admin")
        .bind(bid)
        .bind(c.name)
        .bind(c.description)
        .bind(c.icon)
        .bind(c.color)
        .bind(c.translations)
        .bind(c.grants_admin)
        .fetch_optional(&st.db)
        .await?
        .ok_or(AppError::NotFound)?;
    let holders: Vec<Uuid> = sqlx::query_scalar("SELECT user_id FROM user_badges WHERE badge_id = $1").bind(bid).fetch_all(&st.db).await?;
    for h in holders {
        let _ = announce(&st, h).await;
    }
    Ok(Json(badge))
}

/// Deletes a badge and takes it away from everyone. Admins only.
pub async fn delete(State(st): State<AppState>, AuthUser(uid): AuthUser, Path(bid): Path<Uuid>) -> Result<Json<Value>> {
    require_admin(&st, uid).await?;
    let holders: Vec<Uuid> = sqlx::query_scalar("SELECT user_id FROM user_badges WHERE badge_id = $1").bind(bid).fetch_all(&st.db).await?;
    sqlx::query("DELETE FROM badges WHERE id = $1").bind(bid).execute(&st.db).await?;
    for h in holders {
        let _ = announce(&st, h).await;
    }
    Ok(Json(json!({})))
}

#[derive(Deserialize, Default)]
pub struct GrantBody {
    since: Option<chrono::NaiveDate>,
}

/// Gives a user a badge. `since` backdates it, e.g. for something earned before Hearth. Admins only.
pub async fn grant(State(st): State<AppState>, AuthUser(uid): AuthUser, Path((target, bid)): Path<(Uuid, Uuid)>, body: Option<Json<GrantBody>>) -> Result<Json<Value>> {
    require_admin(&st, uid).await?;
    let since = body.and_then(|b| b.0.since);
    if let Some(day) = since {
        let today = chrono::Utc::now().date_naive();
        if day > today || day < chrono::NaiveDate::from_ymd_opt(2000, 1, 1).unwrap_or(day) {
            return bad("That date is not possible");
        }
    }
    let at = since.and_then(|d| d.and_hms_opt(12, 0, 0)).map(|d| d.and_utc());
    sqlx::query("INSERT INTO user_badges (user_id, badge_id, granted_at) VALUES ($1, $2, COALESCE($3, now())) ON CONFLICT (user_id, badge_id) DO UPDATE SET granted_at = COALESCE($3, user_badges.granted_at)")
        .bind(target)
        .bind(bid)
        .bind(at)
        .execute(&st.db)
        .await?;
    announce(&st, target).await?;
    Ok(Json(json!({})))
}

/// Takes a badge away from a user. Admins only.
pub async fn revoke(State(st): State<AppState>, AuthUser(uid): AuthUser, Path((target, bid)): Path<(Uuid, Uuid)>) -> Result<Json<Value>> {
    require_admin(&st, uid).await?;
    sqlx::query("DELETE FROM user_badges WHERE user_id = $1 AND badge_id = $2").bind(target).bind(bid).execute(&st.db).await?;
    announce(&st, target).await?;
    Ok(Json(json!({})))
}
