//! Per-account notifications: new changes (the latest cursor) and changed
//! presence (a counter). Only the latest value of each matters, so watch
//! channels are enough: slow subscribers skip intermediate values.

use std::collections::HashMap;
use std::sync::Mutex;
use tokio::sync::watch;

use crate::error::ApiError;

const MAX_SUBSCRIBERS_PER_ACCOUNT: usize = 16;

struct Channels {
    changes: watch::Sender<i64>,
    presence: watch::Sender<u64>,
}

/// What one event stream listens to.
pub struct Subscription {
    pub changes: watch::Receiver<i64>,
    pub presence: watch::Receiver<u64>,
}

#[derive(Default)]
pub struct EventHub {
    accounts: Mutex<HashMap<String, Channels>>,
}

impl EventHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscribe(&self, account_id: &str) -> Result<Subscription, ApiError> {
        let mut accounts = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        let channels = accounts
            .entry(account_id.to_owned())
            .or_insert_with(|| Channels {
                changes: watch::channel(0).0,
                presence: watch::channel(0).0,
            });
        if channels.changes.receiver_count() >= MAX_SUBSCRIBERS_PER_ACCOUNT {
            return Err(ApiError::rate_limited(30));
        }
        Ok(Subscription {
            changes: channels.changes.subscribe(),
            presence: channels.presence.subscribe(),
        })
    }

    pub fn publish(&self, account_id: &str, cursor: i64) {
        let accounts = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(channels) = accounts.get(account_id) {
            channels.changes.send_if_modified(|current| {
                if cursor > *current {
                    *current = cursor;
                    true
                } else {
                    false
                }
            });
        }
    }

    /// Tells the account's streams that a device's presence changed.
    pub fn publish_presence(&self, account_id: &str) {
        let accounts = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(channels) = accounts.get(account_id) {
            channels.presence.send_modify(|n| *n = n.wrapping_add(1));
        }
    }

    /// Drops channels nobody listens to. Called periodically.
    pub fn prune(&self) {
        let mut accounts = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        accounts.retain(|_, channels| channels.changes.receiver_count() > 0);
    }
}
