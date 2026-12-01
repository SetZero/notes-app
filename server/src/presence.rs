//! Who is where, right now: each device's latest presence (which note,
//! which block, where the caret is), sealed by the device with a key the
//! server does not have. Kept in memory for a few seconds and never
//! stored: a restart forgets it, and devices send it again.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A presence not renewed for this long is gone (the device stopped
/// editing, closed the app or lost its connection).
pub const TTL: Duration = Duration::from_secs(15);
/// More than a note id, a block id and an offset need, sealed.
pub const MAX_SEALED_BYTES: usize = 512;
/// AES-GCM nonce.
pub const NONCE_BYTES: usize = 12;

#[derive(Clone)]
struct Entry {
    nonce: String,
    ciphertext: String,
    at: Instant,
}

/// One other device's presence as the server hands it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub device_id: String,
    pub nonce: String,
    pub ciphertext: String,
    pub age_ms: u64,
}

#[derive(Default)]
pub struct PresenceHub {
    /// account → device → its latest presence.
    accounts: Mutex<HashMap<String, HashMap<String, Entry>>>,
}

impl PresenceHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets (`Some`) or clears (`None`) a device's presence. True when the
    /// others should hear of it: a new presence or one that went away.
    pub fn set(&self, account_id: &str, device_id: &str, sealed: Option<(String, String)>) -> bool {
        let mut accounts = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        let devices = accounts.entry(account_id.to_owned()).or_default();
        match sealed {
            Some((nonce, ciphertext)) => {
                // Every presence is sealed with a fresh nonce, so the same
                // place sent twice still looks new: a renewal that changed
                // nothing tells nobody.
                let changed = devices
                    .get(device_id)
                    .is_none_or(|old| old.ciphertext != ciphertext);
                devices.insert(
                    device_id.to_owned(),
                    Entry {
                        nonce,
                        ciphertext,
                        at: Instant::now(),
                    },
                );
                changed
            }
            None => {
                let removed = devices.remove(device_id).is_some();
                if devices.is_empty() {
                    accounts.remove(account_id);
                }
                removed
            }
        }
    }

    /// The live presences of the account's devices other than `device_id`.
    pub fn others(&self, account_id: &str, device_id: &str) -> Vec<Seen> {
        let accounts = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(devices) = accounts.get(account_id) else {
            return Vec::new();
        };
        let mut seen: Vec<Seen> = devices
            .iter()
            .filter(|(id, entry)| id.as_str() != device_id && entry.at.elapsed() < TTL)
            .map(|(id, entry)| Seen {
                device_id: id.clone(),
                nonce: entry.nonce.clone(),
                ciphertext: entry.ciphertext.clone(),
                age_ms: entry.at.elapsed().as_millis() as u64,
            })
            .collect();
        seen.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        seen
    }

    /// Forgets presences that ran out. Called periodically.
    pub fn prune(&self) {
        let mut accounts = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        for devices in accounts.values_mut() {
            devices.retain(|_, entry| entry.at.elapsed() < TTL);
        }
        accounts.retain(|_, devices| !devices.is_empty());
    }

    /// Forgets a whole account (it was deleted).
    pub fn forget_account(&self, account_id: &str) {
        let mut accounts = self.accounts.lock().unwrap_or_else(|e| e.into_inner());
        accounts.remove(account_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sealed(text: &str) -> Option<(String, String)> {
        Some(("nonce".into(), text.into()))
    }

    #[test]
    fn devices_see_each_other_but_not_themselves_nor_other_accounts() {
        let hub = PresenceHub::new();
        assert!(hub.set("a", "phone", sealed("p1")));
        assert!(hub.set("a", "pc", sealed("c1")));
        assert!(hub.set("b", "other", sealed("o1")));
        let seen = hub.others("a", "pc");
        assert_eq!(seen.len(), 1);
        assert_eq!(
            (seen[0].device_id.as_str(), seen[0].ciphertext.as_str()),
            ("phone", "p1")
        );
        // The same sealed presence again changes nothing; a new one does.
        assert!(!hub.set("a", "phone", sealed("p1")));
        assert!(hub.set("a", "phone", sealed("p2")));
        // Gone: once, then there is nothing left to clear.
        assert!(hub.set("a", "phone", None));
        assert!(!hub.set("a", "phone", None));
        assert!(hub.others("a", "pc").is_empty());
        hub.forget_account("b");
        assert!(hub.others("b", "x").is_empty());
    }
}
