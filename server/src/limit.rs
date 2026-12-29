use crate::{error::{AppError, Result}, AppState};
use axum::{extract::{ConnectInfo, FromRequestParts}, http::request::Parts};
use dashmap::DashMap;
use std::{net::SocketAddr, time::{Duration, Instant}};

#[derive(Default)]
pub struct Limiter {
    hits: DashMap<String, (u32, Instant, Duration)>,
}

impl Limiter {
    /// Counts a hit for the key, e.g. `login:<ip>`, and fails with `TooMany` after `max` hits within `window`.
    /// The count starts over once the window has passed.
    pub fn check(&self, key: String, max: u32, window: Duration) -> Result<()> {
        let now = Instant::now();
        let mut entry = self.hits.entry(key).or_insert((0, now, window));
        if now.duration_since(entry.1) > window {
            *entry = (0, now, window);
        }
        entry.0 += 1;
        if entry.0 > max { Err(AppError::TooMany) } else { Ok(()) }
    }

    /// Forgets keys whose window has passed, so the map doesn't grow forever.
    pub fn sweep(&self) {
        let now = Instant::now();
        self.hits.retain(|_, v| now.duration_since(v.1) <= v.2);
    }
}

pub struct ClientIp(pub String);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = AppError;

    /// The client's IP. Behind a trusted proxy it's taken from `X-Forwarded-For`, otherwise from the connection.
    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self> {
        if st.trust_proxy {
            if let Some(ip) = parts.headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next()) {
                return Ok(ClientIp(ip.trim().to_string()));
            }
        }
        let ip = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_default();
        Ok(ClientIp(ip))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_keeps_counts_until_their_window_has_passed() {
        let limits = Limiter::default();
        limits.check("short".into(), 1, Duration::ZERO).unwrap();
        limits.check("long".into(), 1, Duration::from_secs(3600)).unwrap();
        let started = Instant::now().checked_sub(Duration::from_secs(1800)).unwrap();
        limits.hits.get_mut("long").unwrap().1 = started;
        std::thread::sleep(Duration::from_millis(2));
        limits.sweep();
        assert!(!limits.hits.contains_key("short"));
        assert!(limits.check("long".into(), 1, Duration::from_secs(3600)).is_err());
    }
}
