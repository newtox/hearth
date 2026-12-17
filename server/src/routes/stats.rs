use super::related_users;
use crate::{auth::AuthUser, error::Result, models::Badge, AppState};
use axum::{extract::State, Json};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashSet, time::{Duration, Instant}};
use uuid::Uuid;

const TIER_COLORS: [&str; 10] = ["#9aa3ad", "#a3d977", "#3fca7a", "#2fd0c0", "#3fc3f5", "#4a7df8", "#a57bf7", "#f04fd0", "#f0485f", "#f0a530"];
const HOURS: [i64; 10] = [1, 5, 20, 75, 150, 300, 500, 1000, 2000, 5000];
const YEARS: [i64; 10] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
const TRACKS: [(u128, &str, &str, &str, [i64; 10]); 3] = [
    (1, "stream", "Stream time", "svg:broadcast", HOURS),
    (2, "voice", "Voice time", "svg:mic", HOURS),
    (3, "age", "Account age", "svg:calendar", YEARS),
];

/// The whole seconds since the tick, and moves the tick forward by them, so the rest carries over.
fn lap(tick: &mut Instant) -> i64 {
    let secs = tick.elapsed().as_secs();
    *tick += Duration::from_secs(secs);
    secs as i64
}

const DAILY_CAP: i64 = 16 * 3600;

/// Adds the user's stream and voice time since the last flush to their stats.
/// Streaming only counts while someone watches, voice only with company and when not away.
/// Each counts at most 16 hours a day.
pub async fn flush(st: &AppState, uid: Uuid) {
    let watched = st.hub.watching.iter().any(|e| e.value().contains(&uid));
    let stream = st.hub.streaming.get_mut(&uid).map(|mut t| lap(&mut t)).filter(|_| watched).unwrap_or(0);
    let room = st.hub.voice.get(&uid).map(|c| *c);
    let company = room.is_some_and(|r| st.hub.voice.iter().filter(|e| *e.value() == r).count() >= 2);
    let voice = st.hub.voice_tick.get_mut(&uid).map(|mut t| lap(&mut t)).filter(|_| company && !st.hub.afk.contains_key(&uid)).unwrap_or(0);
    if stream + voice == 0 {
        return;
    }
    let today: Option<(i64, i64)> = sqlx::query_as("SELECT stream_seconds, voice_seconds FROM user_stat_days WHERE user_id = $1 AND day = CURRENT_DATE")
        .bind(uid)
        .fetch_optional(&st.db)
        .await
        .ok()
        .flatten();
    let (s0, v0) = today.unwrap_or((0, 0));
    let stream = stream.min((DAILY_CAP - s0).max(0));
    let voice = voice.min((DAILY_CAP - v0).max(0));
    if stream + voice == 0 {
        return;
    }
    let _ = sqlx::query(
        "INSERT INTO user_stat_days (user_id, day, stream_seconds, voice_seconds) VALUES ($1, CURRENT_DATE, $2, $3) \
         ON CONFLICT (user_id, day) DO UPDATE SET stream_seconds = user_stat_days.stream_seconds + EXCLUDED.stream_seconds, voice_seconds = user_stat_days.voice_seconds + EXCLUDED.voice_seconds",
    )
    .bind(uid)
    .bind(stream)
    .bind(voice)
    .execute(&st.db)
    .await;
    let _ = sqlx::query(
        "INSERT INTO user_stats (user_id, stream_seconds, voice_seconds) VALUES ($1, $2, $3) \
         ON CONFLICT (user_id) DO UPDATE SET stream_seconds = user_stats.stream_seconds + EXCLUDED.stream_seconds, voice_seconds = user_stats.voice_seconds + EXCLUDED.voice_seconds",
    )
    .bind(uid)
    .bind(stream)
    .bind(voice)
    .execute(&st.db)
    .await;
}

/// Flushes the stats of everyone in voice. Runs every minute.
pub async fn flush_all(st: &AppState) {
    let users: HashSet<Uuid> = st.hub.voice_tick.iter().map(|e| *e.key()).collect();
    for u in users {
        flush(st, u).await;
    }
}

/// The automatic badges for stream time, voice time and account age, by the tier reached,
/// and the progress on all three tracks for the badge sheet.
pub async fn tracked(st: &AppState, uid: Uuid) -> Result<(Vec<Badge>, Value)> {
    let (created, stream, voice): (chrono::DateTime<chrono::Utc>, i64, i64) = sqlx::query_as(
        "SELECT u.created_at, COALESCE(s.stream_seconds, 0), COALESCE(s.voice_seconds, 0) \
         FROM users u LEFT JOIN user_stats s ON s.user_id = u.id WHERE u.id = $1",
    )
    .bind(uid)
    .fetch_one(&st.db)
    .await?;
    let values = [stream / 3600, voice / 3600, (chrono::Utc::now() - created).num_days() / 365];
    let mut badges = Vec::new();
    let mut tracks = Vec::new();
    for (i, (slot, track, label, icon, steps)) in TRACKS.iter().enumerate() {
        let tier = steps.iter().rposition(|s| values[i] >= *s);
        tracks.push(json!({ "track": track, "icon": icon, "value": values[i], "tier": tier, "steps": steps }));
        let Some(tier) = tier else { continue };
        badges.push(Badge {
            id: Uuid::from_u128(0x7000 + slot * 16 + tier as u128),
            name: format!("{label}: level {}", tier + 1),
            description: String::new(),
            icon: icon.to_string(),
            color: TIER_COLORS[tier].to_string(),
            translations: None,
            track: Some(track.to_string()),
            tier: Some(tier as i32),
            hours: Some(values[i]),
            granted_at: None,
            grants_admin: false,
        });
    }
    Ok((badges, json!({ "colors": TIER_COLORS, "tracks": tracks })))
}

/// Sends the user's presence and whether they're streaming to everyone who sees them.
pub async fn broadcast(st: &AppState, uid: Uuid) {
    if let Ok(users) = related_users(st, uid).await {
        let shown = st.hub.visible(&uid);
        st.hub.send(
            &users,
            "PRESENCE_UPDATE",
            json!({ "user_id": uid, "online": shown, "presence": st.hub.presence(&uid), "streaming": shown && st.hub.streaming.contains_key(&uid) }),
        );
    }
}

#[derive(Deserialize)]
pub struct StreamBody {
    on: bool,
}

/// Marks the user as streaming or not. Streaming needs being in voice.
/// Starting a stream tells the room who can watch.
pub async fn set_streaming(State(st): State<AppState>, AuthUser(uid): AuthUser, Json(b): Json<StreamBody>) -> Result<Json<Value>> {
    flush(&st, uid).await;
    let changed = if b.on && st.hub.voice.contains_key(&uid) {
        st.hub.streaming.insert(uid, Instant::now()).is_none()
    } else {
        super::voice::stop_stream(&st, uid).await;
        st.hub.streaming.remove(&uid).is_some()
    };
    if changed {
        broadcast(&st, uid).await;
        if b.on {
            if let Some(room) = st.hub.voice.get(&uid).map(|c| *c) {
                super::voice::announce_watchers(&st, room).await;
            }
        }
    }
    Ok(Json(json!({})))
}
