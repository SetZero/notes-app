//! Presence: where the account's other devices are editing right now, for
//! a chip in the note list and a caret in the open note.
//!
//! A device says where it is ([`Here`]: a note, a block, a caret offset)
//! with [`Core::presence`], which also returns where the others are
//! ([`Peer`]). The place is sealed with a key derived from the account key
//! and bound to the sending device, so the server only relays it and learns
//! no more than that the device is active. Presence is short-lived: the
//! server forgets one that is not renewed within 15 seconds. Shells call
//! [`Core::presence`] when the caret moves, when told another device moved
//! (the event stream's `presence` event) and every few seconds: the place
//! goes out again only when it changed or [`RENEW_MS`] passed, otherwise
//! the call only asks where the others are. (Sending it on every event
//! would make two devices answer each other's news forever.)

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use serde::{Deserialize, Serialize};

use super::{Core, CoreError, Result};
use crate::crypto;
use crate::hal::Platform;
use crate::ids::uuid_bytes;

/// A place that did not change is sent again after this long, to keep it
/// alive on the server.
pub const RENEW_MS: i64 = 5_000;

/// Where this device is: the open note and, while typing, the block and
/// the caret in it (counted in characters, i.e. Unicode scalar values).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Here {
    pub note_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_id: Option<String>,
    #[serde(default)]
    pub offset: u32,
}

/// Another device of the account and where it is.
#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub device_id: String,
    pub name: String,
    pub note_id: String,
    pub block_id: Option<String>,
    pub offset: u32,
    /// How long ago it said so.
    pub age_ms: u64,
}

#[derive(Serialize)]
struct PresenceOut {
    #[serde(skip_serializing_if = "Option::is_none")]
    nonce: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ciphertext: Option<String>,
}

#[derive(Deserialize)]
struct PresenceIn {
    devices: Vec<SealedPeer>,
}

#[derive(Deserialize)]
struct SealedPeer {
    device_id: String,
    name: String,
    nonce: String,
    ciphertext: String,
    #[serde(default)]
    age_ms: u64,
}

/// What a sealed presence is bound to: its sender, so the server cannot
/// pass one device's place off as another's.
fn presence_aad(device_id: &str) -> Vec<u8> {
    let mut aad = b"notes/v1/presence".to_vec();
    aad.extend_from_slice(device_id.as_bytes());
    aad
}

impl<P: Platform> Core<P> {
    /// Says where this device is (`None`: nowhere, e.g. no note open) and
    /// returns where the account's other devices are. Places that do not
    /// open (another key, tampered with) are left out.
    pub async fn presence(&self, here: Option<&Here>) -> Result<Vec<Peer>> {
        let now = self.platform.now_ms();
        let unchanged = self
            .presence_sent
            .borrow()
            .as_ref()
            .is_some_and(|(sent, at)| sent.as_ref() == here && now.saturating_sub(*at) < RENEW_MS);
        if unchanged {
            let (server_url, token) = self.session_endpoint()?;
            let key = {
                let state = self.state.borrow();
                let session = state
                    .session
                    .as_ref()
                    .ok_or_else(CoreError::not_signed_in)?;
                crypto::presence_key(&session.key)
            };
            let response = self
                .call::<()>(&server_url, "GET", "/v1/presence", Some(&token), None)
                .await?;
            return open_peers(&key, &response.body);
        }
        let (server_url, token, body, key) = {
            let state = self.state.borrow();
            let session = state
                .session
                .as_ref()
                .ok_or_else(CoreError::not_signed_in)?;
            let key = crypto::presence_key(&session.key);
            let body = match here {
                Some(here) => {
                    if uuid_bytes(&here.note_id).is_none()
                        || here
                            .block_id
                            .as_deref()
                            .is_some_and(|b| uuid_bytes(b).is_none())
                    {
                        return Err(CoreError::input("not a note or block id"));
                    }
                    let mut nonce = [0u8; crypto::NONCE_LEN];
                    self.platform
                        .fill_random(&mut nonce)
                        .map_err(|e| CoreError::new("entropy", e.0))?;
                    let plain = serde_json::to_vec(here)
                        .map_err(|e| CoreError::new("protocol", e.to_string()))?;
                    let sealed =
                        crypto::seal(&key, &nonce, &plain, &presence_aad(&session.device_id));
                    PresenceOut {
                        nonce: Some(B64.encode(nonce)),
                        ciphertext: Some(B64.encode(sealed)),
                    }
                }
                None => PresenceOut {
                    nonce: None,
                    ciphertext: None,
                },
            };
            (session.server_url.clone(), session.token.clone(), body, key)
        };
        let response = self
            .call(
                &server_url,
                "POST",
                "/v1/presence",
                Some(&token),
                Some(&body),
            )
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                // Not sent: the next call sends it again.
                self.presence_sent.borrow_mut().take();
                return Err(error);
            }
        };
        *self.presence_sent.borrow_mut() = Some((here.cloned(), now));
        open_peers(&key, &response.body)
    }
}

/// The places in the server's answer that open with this account's key.
fn open_peers(key: &[u8; crypto::KEY_LEN], body: &[u8]) -> Result<Vec<Peer>> {
    let answer: PresenceIn = serde_json::from_slice(body)
        .map_err(|_| CoreError::protocol("unexpected answer from the server"))?;
    Ok(answer
        .devices
        .into_iter()
        .filter_map(|peer| {
            let nonce = B64.decode(&peer.nonce).ok()?;
            let sealed = B64.decode(&peer.ciphertext).ok()?;
            let plain = crypto::open(key, &nonce, &sealed, &presence_aad(&peer.device_id))?;
            let here: Here = serde_json::from_slice(&plain).ok()?;
            uuid_bytes(&here.note_id)?;
            Some(Peer {
                device_id: peer.device_id,
                name: peer.name,
                note_id: here.note_id,
                block_id: here.block_id.filter(|b| uuid_bytes(b).is_some()),
                offset: here.offset,
                age_ms: peer.age_ms,
            })
        })
        .collect())
}
