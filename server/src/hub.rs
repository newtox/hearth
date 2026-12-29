use dashmap::DashMap;
use std::time::Instant;
use serde::Serialize;
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc;
use uuid::Uuid;

type Tx = mpsc::UnboundedSender<String>;

#[derive(Default)]
pub struct Hub {
    conns: DashMap<Uuid, Vec<(u64, Uuid, Tx)>>,
    pub voice: DashMap<Uuid, Uuid>,
    pub voice_tick: DashMap<Uuid, Instant>,
    pub calls: DashMap<Uuid, Uuid>,
    pub streaming: DashMap<Uuid, Instant>,
    pub watching: DashMap<Uuid, Vec<Uuid>>,
    pub status: DashMap<Uuid, String>,
    pub afk: DashMap<Uuid, ()>,
    next: AtomicU64,
}

impl Hub {
    /// Registers a new gateway connection of the user's session.
    /// Returns its ID, the receiver for its events and whether it's the user's first connection.
    pub fn add(&self, user: Uuid, session: Uuid) -> (u64, mpsc::UnboundedReceiver<String>, bool) {
        let (tx, rx) = mpsc::unbounded_channel();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut entry = self.conns.entry(user).or_default();
        let first = entry.is_empty();
        entry.push((id, session, tx));
        (id, rx, first)
    }

    /// Tells the user's connections that their session ended, so the client signs out, and closes them.
    /// `keep` spares one session, e.g. the current one. `only` limits it to one session.
    pub fn end_sessions(&self, user: Uuid, keep: Option<Uuid>, only: Option<Uuid>) {
        let text = json!({ "t": "INVALID_SESSION" }).to_string();
        if let Some(mut entry) = self.conns.get_mut(&user) {
            // Dropping the sender ends the connection once the message is out, even if the client ignores it.
            entry.retain(|(_, session, tx)| {
                let ended = Some(*session) != keep && only.is_none_or(|o| o == *session);
                if ended {
                    let _ = tx.send(text.clone());
                }
                !ended
            });
        }
    }

    /// Removes a gateway connection. Returns whether it was the user's last one, i.e. they went offline.
    pub fn remove(&self, user: Uuid, id: u64) -> bool {
        if let Some(mut entry) = self.conns.get_mut(&user) {
            entry.retain(|c| c.0 != id);
            if !entry.is_empty() {
                return false;
            }
        }
        self.conns.remove_if(&user, |_, v| v.is_empty());
        !self.conns.contains_key(&user)
    }

    pub fn is_online(&self, user: &Uuid) -> bool {
        self.conns.contains_key(user)
    }

    /// The status others see: offline (also when invisible), dnd, idle (also when away from the keyboard) or online.
    pub fn presence(&self, user: &Uuid) -> &'static str {
        if !self.is_online(user) {
            return "offline";
        }
        match self.status.get(user).as_deref().map(String::as_str) {
            Some("invisible") => "offline",
            Some("dnd") => "dnd",
            Some("idle") => "idle",
            _ if self.afk.contains_key(user) => "idle",
            _ => "online",
        }
    }

    /// Whether others see the user as online in any form.
    pub fn visible(&self, user: &Uuid) -> bool {
        self.presence(user) != "offline"
    }

    /// All users with at least one gateway connection, including invisible ones.
    pub fn online_ids(&self) -> Vec<Uuid> {
        self.conns.iter().map(|e| *e.key()).collect()
    }

    /// Sends an event of type `t` with data `d` to every connection of the users.
    pub fn send(&self, users: &[Uuid], t: &str, d: impl Serialize) {
        let text = json!({ "t": t, "d": d }).to_string();
        for u in users {
            if let Some(entry) = self.conns.get(u) {
                for (_, _, tx) in entry.iter() {
                    let _ = tx.send(text.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ended_sessions_get_no_more_events() {
        let hub = Hub::default();
        let (user, kept, ended) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let (_, mut kept_rx, _) = hub.add(user, kept);
        let (id, mut ended_rx, _) = hub.add(user, ended);
        hub.end_sessions(user, Some(kept), None);
        hub.send(&[user], "MESSAGE_CREATE", json!({}));
        assert!(ended_rx.try_recv().unwrap().contains("INVALID_SESSION"));
        assert!(matches!(ended_rx.try_recv(), Err(mpsc::error::TryRecvError::Disconnected)));
        assert!(kept_rx.try_recv().unwrap().contains("MESSAGE_CREATE"));
        assert!(!hub.remove(user, id));
    }
}
