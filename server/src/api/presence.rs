//! Presence: where the account's other devices are editing right now.
//!
//! A device sends its own presence, sealed with a key derived from the
//! account key (the server sees only that it is active), and gets back the
//! sealed presences of its other devices with their names. Others hear of
//! a change at once through the event stream (`event: presence`), or by
//! asking again.

use axum::extract::State;
use axum::Json;
use serde::Deserialize;

use super::{decode_field, ApiJson, Device};
use crate::error::ApiError;
use crate::presence::{MAX_SEALED_BYTES, NONCE_BYTES};
use crate::AppState;

#[derive(Deserialize)]
pub struct PresenceIn {
    /// Both, or neither when the device stopped editing.
    nonce: Option<String>,
    ciphertext: Option<String>,
}

/// POST /v1/presence: sets this device's presence, returns the others'.
pub async fn update(
    State(state): State<AppState>,
    Device(ctx): Device,
    ApiJson(body): ApiJson<PresenceIn>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let sealed = match (body.nonce, body.ciphertext) {
        (Some(nonce), Some(ciphertext)) => {
            decode_field("nonce", &nonce, NONCE_BYTES, NONCE_BYTES)?;
            decode_field("ciphertext", &ciphertext, 17, MAX_SEALED_BYTES)?;
            Some((nonce, ciphertext))
        }
        (None, None) => None,
        _ => {
            return Err(ApiError::validation(
                "send both nonce and ciphertext, or neither",
            ))
        }
    };
    if state.presence.set(&ctx.account_id, &ctx.device_id, sealed) {
        state.events.publish_presence(&ctx.account_id);
    }
    others(&state, &ctx.account_id, &ctx.device_id).await
}

/// GET /v1/presence: the other devices' presences.
pub async fn list(
    State(state): State<AppState>,
    Device(ctx): Device,
) -> Result<Json<serde_json::Value>, ApiError> {
    others(&state, &ctx.account_id, &ctx.device_id).await
}

async fn others(
    state: &AppState,
    account_id: &str,
    device_id: &str,
) -> Result<Json<serde_json::Value>, ApiError> {
    let seen = state.presence.others(account_id, device_id);
    // Names come from the device list, which also drops revoked devices.
    let names: std::collections::HashMap<String, String> = if seen.is_empty() {
        Default::default()
    } else {
        state
            .store
            .list_devices(account_id)
            .await?
            .into_iter()
            .map(|d| (d.id, d.name))
            .collect()
    };
    let devices: Vec<_> = seen
        .into_iter()
        .filter_map(|s| {
            let name = names.get(&s.device_id)?;
            Some(serde_json::json!({
                "device_id": s.device_id,
                "name": name,
                "nonce": s.nonce,
                "ciphertext": s.ciphertext,
                "age_ms": s.age_ms,
            }))
        })
        .collect();
    Ok(Json(serde_json::json!({ "devices": devices })))
}
