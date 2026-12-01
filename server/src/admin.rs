//! Commands for the operator, run next to the server on its own data:
//!
//! ```sh
//! notes-syncd accounts [config.toml]
//! notes-syncd delete-account <account-id> [config.toml]
//! ```
//!
//! In the cluster: `kubectl -n notes exec deploy/notes-syncd -- notes-syncd accounts`
//! (the config path comes from NOTES_SYNCD_CONFIG, as for the server).
//!
//! `delete-account` is for an account nobody can delete from a device any
//! more, e.g. after losing every device and the recovery kit: it frees the
//! account's sign-in so the same person can start a new account.

use std::fmt::Write as _;

use crate::{util, AppState, BoxError};

/// Milliseconds since 1970 as "2026-12-01 17:56 UTC".
fn when(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rest = secs.rem_euclid(86_400);
    // Civil date from days since 1970 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60
    )
}

/// The table `notes-syncd accounts` prints.
pub async fn accounts(state: &AppState) -> Result<String, BoxError> {
    let accounts = state.store.list_accounts().await?;
    let mut out = String::new();
    writeln!(
        out,
        "{:<36}  {:<20}  {:>7}  {:>6}  {:<20}  sign-in",
        "account", "created", "devices", "blocks", "last seen"
    )?;
    for account in &accounts {
        let sign_in = match &account.identity {
            Some((provider, subject)) => format!("{provider}: {subject}"),
            None => "invite code".to_string(),
        };
        writeln!(
            out,
            "{:<36}  {:<20}  {:>7}  {:>6}  {:<20}  {sign_in}",
            account.id,
            when(account.created_at),
            account.devices,
            account.blocks,
            account.last_seen_at.map(when).unwrap_or_else(|| "-".into()),
        )?;
    }
    writeln!(out, "{} accounts", accounts.len())?;
    Ok(out)
}

/// Deletes one account with everything in it, as a device of it could.
pub async fn delete_account(state: &AppState, account_id: &str) -> Result<String, BoxError> {
    let account_id = util::canonical_uuid(account_id).ok_or("that is not an account id")?;
    if !state.store.delete_account(&account_id).await? {
        return Err(format!("no account {account_id}").into());
    }
    state.presence.forget_account(&account_id);
    state.blobs.remove_account(&account_id).await?;
    tracing::info!(%account_id, by = "operator", "account deleted");
    Ok(format!(
        "deleted account {account_id} with its notes, attachments, devices and sign-in link"
    ))
}

#[cfg(test)]
mod tests {
    use super::when;

    #[test]
    fn times_are_shown_in_utc() {
        assert_eq!(when(0), "1970-01-01 00:00 UTC");
        assert_eq!(when(1_796_143_000_000), "2026-12-01 16:36 UTC");
        assert_eq!(when(951_782_400_000), "2000-02-29 00:00 UTC");
    }
}
