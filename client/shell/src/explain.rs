//! Sentences for the user from the core's error codes.

use notes_core::CoreError;

fn too_many(error: &CoreError) -> String {
    match error.retry_after {
        Some(seconds) => format!("Too many attempts. Try again in {seconds} seconds."),
        None => "Too many attempts. Try again in a minute.".into(),
    }
}

/// Signing in, creating an account, joining by pairing.
pub fn welcome(error: &CoreError) -> String {
    match error.code.as_str() {
        "invalid_invite" => "This invite code is not valid.".into(),
        "sign_in_failed" => "The sign-in did not work. Start it again.".into(),
        "sign_in_cancelled" => "The sign-in was cancelled.".into(),
        "account_exists" => "This sign-in already has an account. Open it with your recovery kit, or add this device from one that has your notes.".into(),
        "bad_phrase" => "The recovery phrase is not valid. Check for a mistyped or missing word; it has 24.".into(),
        "bad_account_id" => "That does not look like an account ID. It has the form xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx.".into(),
        "bad_pairing_link" => "This link is not complete. Copy the link on your other device again.".into(),
        "pairing_expired" => "That took too long. Start again: the link is good for five minutes.".into(),
        "pairing_failed" => "The two devices did not agree. Open a fresh link on your other device and try again.".into(),
        "unauthorized" => "The server no longer accepts this. Start again with a fresh link from your other device.".into(),
        "forbidden" | "not_found" => "The server did not accept this. Check the account ID and the recovery phrase. If a sign-in is involved, sign in again: it can be used once and for a few minutes only.".into(),
        "rate_limited" => too_many(error),
        "offline" | "network" => "The server cannot be reached. Check the address and your connection.".into(),
        "unsupported_server" | "protocol" => "This does not look like a notes server, or it speaks another version.".into(),
        "input" => capitalize(&error.message),
        "storage" => "This device refused to store the account. Is the system's secret store (credential manager, keyring) available?".into(),
        code => format!("That did not work ({code})."),
    }
}

/// Devices, the recovery kit and other workspace actions.
pub fn workspace(error: &CoreError) -> String {
    match error.code.as_str() {
        "rate_limited" => too_many(error),
        "offline" | "network" => "The server cannot be reached right now.".into(),
        "unauthorized" => "This device was removed from the account.".into(),
        "not_found" => "That does not exist any more.".into(),
        code => format!("That did not work ({code})."),
    }
}

/// Adding a device from this one.
pub fn pairing(error: &CoreError) -> String {
    match error.code.as_str() {
        "bad_pairing_code" => "The code has six digits.".into(),
        "not_found" => {
            "No device shows this code right now. Check the six digits on the new device.".into()
        }
        "pairing_state_conflict" => {
            "This code was already used. Scan the QR code again on the new device to get a new one."
                .into()
        }
        "pairing_expired" => "That took too long. Scan the QR code again on the new device.".into(),
        "pairing_failed" => {
            "The new device sent something invalid. Scan the QR code again on the new device."
                .into()
        }
        _ => workspace(error),
    }
}

/// Deleting the account. Whatever went wrong, nothing was deleted.
pub fn delete_account(error: &CoreError) -> String {
    match error.code.as_str() {
        "not_found" | "http_404" | "http_405" => {
            "This server cannot delete accounts yet. Nothing was deleted.".into()
        }
        "unauthorized" | "forbidden" => {
            "The server did not accept this device for that. Nothing was deleted.".into()
        }
        "offline" | "network" => {
            "The server cannot be reached right now. Nothing was deleted.".into()
        }
        code => format!("The account could not be deleted ({code}). Nothing was deleted."),
    }
}

/// Saving a change to a note.
pub fn editor(error: &CoreError) -> String {
    match error.code.as_str() {
        "too_long" => "This block is too long to save. Split it into several blocks.".into(),
        "not_found" => "This part of the note was deleted on another device.".into(),
        "storage" => "The change could not be saved on this computer. Is the disk full?".into(),
        "input" => capitalize(&error.message),
        code => format!("The change could not be saved ({code})."),
    }
}

/// The core's messages start in lower case; a sentence on screen does not.
fn capitalize(message: &str) -> String {
    let mut chars = message.chars();
    match chars.next() {
        Some(first) => {
            let mut sentence: String = first.to_uppercase().chain(chars).collect();
            if !sentence.ends_with('.') {
                sentence.push('.');
            }
            sentence
        }
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(code: &str, message: &str, retry_after: Option<u32>) -> CoreError {
        CoreError {
            retry_after,
            ..CoreError::new(code, message)
        }
    }

    #[test]
    fn input_errors_become_sentences() {
        assert_eq!(
            welcome(&error(
                "input",
                "the server address must start with https://",
                None
            )),
            "The server address must start with https://."
        );
    }

    #[test]
    fn unknown_codes_are_named() {
        assert_eq!(
            editor(&error("weird", "", None)),
            "The change could not be saved (weird)."
        );
        assert_eq!(
            workspace(&error("rate_limited", "", Some(7))),
            "Too many attempts. Try again in 7 seconds."
        );
    }
}
