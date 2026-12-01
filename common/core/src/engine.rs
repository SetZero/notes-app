//! Account, note model and sync: the part of the app that is the same on
//! every platform.
//!
//! What is kept where:
//! * `SecureStore`: the session (account key, device token, ids).
//! * `FileStore`: one blob per block holding the same encrypted envelope the
//!   server gets, plus a "still has to be uploaded" flag. Note text is never
//!   written to storage in the clear. Attachments are kept the same way: the
//!   encrypted blob as the server has it, plus a marker while it still has to
//!   be uploaded.
//! * memory: the decrypted blocks, while the app runs.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use base64::engine::general_purpose::STANDARD as B64;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
use base64::Engine;
use core::cell::{Cell, RefCell};
use serde::{Deserialize, Serialize};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use zeroize::Zeroize;

use crate::crypto::{self, AccountKey};
use crate::hal::{HalError, HttpRequest, HttpResponse, Platform};
use crate::hlc::{self, Hlc};
use crate::ids::{uuid_bytes, uuid_from_random};
use crate::order;

mod presence;
mod signin;

pub use presence::{Here, Peer};
pub use signin::{Provider, SignInOptions, SignedIn};

/// Longest text of one block. With JSON escaping and the rest of the payload
/// this stays below the server's default limit of 64 KiB of ciphertext.
pub const MAX_BLOCK_TEXT_BYTES: usize = 16 * 1024;
const MAX_ATTRS_BYTES: usize = 2 * 1024;
const PUSH_BATCH_BLOCKS: usize = 100;
const PUSH_BATCH_BYTES: usize = 512 * 1024;
const PULL_LIMIT: usize = 100;
const KINDS: [&str; 10] = [
    "header",
    "paragraph",
    "heading",
    "todo",
    "code",
    "attachment",
    "quote",
    "callout",
    "bullet",
    "numbered",
];
const MAX_TAGS: usize = 20;
const MAX_TAG_CHARS: usize = 40;
const MAX_LINKS: usize = 50;

const SESSION_SECRET: &str = "session";
const META_FILE: &str = "meta";
const BLOCK_PREFIX: &str = "block/";
const BLOB_PREFIX: &str = "blob/";
const UPLOAD_PREFIX: &str = "upload/";

/// Largest attachment. Encrypted it stays below the server's default limit
/// of 25 MiB per blob.
pub const MAX_ATTACHMENT_BYTES: usize = 24 * 1024 * 1024;
const MAX_NAME_CHARS: usize = 255;
const MAX_FOLDER_BYTES: usize = 200;
const FALLBACK_MIME: &str = "application/octet-stream";
/// The attributes of an attachment block that identify its file.
const FILE_ATTRS: [&str; 4] = ["hash", "key", "size", "mime"];

/// `code` is stable and meant for the user interface to switch on; `message`
/// is for logs and as a fallback text.
#[derive(Debug, Clone, Serialize)]
pub struct CoreError {
    pub code: String,
    pub message: String,
    /// Seconds to wait before trying again, if the server said so.
    pub retry_after: Option<u32>,
    /// With `account_exists`: the account this sign-in already owns, so the
    /// app can offer to open it (pairing or recovery) instead of a new one.
    pub account_id: Option<String>,
}

impl CoreError {
    /// For code outside the core that has to make one (adapters, tests).
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retry_after: None,
            account_id: None,
        }
    }
    fn input(message: &str) -> Self {
        Self::new("input", message)
    }
    fn not_signed_in() -> Self {
        Self::new("not_signed_in", "no account on this device")
    }
    fn storage(error: HalError) -> Self {
        Self::new("storage", error.0)
    }
    fn protocol(message: &str) -> Self {
        Self::new("protocol", message)
    }
}

type Result<T> = core::result::Result<T, CoreError>;

#[derive(Serialize)]
pub struct Status {
    pub signed_in: bool,
    pub server_url: String,
    pub account_id: String,
    pub device_id: String,
    pub online: bool,
    /// Blocks changed here that the server does not have yet.
    pub pending: usize,
    pub notes: usize,
}

/// A finished sign-in at one of the server's identity providers. The app
/// shell runs the sign-in (it needs a browser) with a nonce from the server.
#[derive(Clone, Serialize)]
pub struct Login {
    /// The provider's id from the server's `/v1/meta`.
    pub provider: String,
    /// The ID token the provider issued. Single use: the server consumes its nonce.
    pub id_token: String,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct RecoveryKit {
    pub server_url: String,
    pub account_id: String,
    /// The account key as 24 words. Whoever has it can read every note.
    pub phrase: String,
}

/// The first line of a recovery kit's QR code. Not a web address on
/// purpose: a camera app shows it as text instead of opening a browser that
/// would keep the words in its history.
const KIT_QR_HEADER: &str = "NOTES-RECOVERY-KIT/1";

impl RecoveryKit {
    /// What the kit's QR code holds: the header, then server, account ID and
    /// the 24 words, one per line. Every app writes and reads this format.
    pub fn qr_text(&self) -> String {
        format!(
            "{KIT_QR_HEADER}\n{}\n{}\n{}",
            self.server_url, self.account_id, self.phrase
        )
    }

    /// Reads a scanned kit. `None` for anything that is not one; the words
    /// themselves are checked when the account is opened.
    pub fn from_qr_text(text: &str) -> Option<Self> {
        let mut lines = text.trim().lines().map(str::trim);
        if lines.next()? != KIT_QR_HEADER {
            return None;
        }
        let server_url = lines.next()?.to_string();
        let account_id = lines.next()?.to_string();
        let phrase = lines
            .next()?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if lines.next().is_some()
            || !(server_url.starts_with("https://") || server_url.starts_with("http://"))
            || uuid_bytes(&account_id).is_none()
            || phrase.split(' ').count() != 24
        {
            return None;
        }
        Some(Self {
            server_url,
            account_id,
            phrase,
        })
    }
}

#[derive(Serialize)]
pub struct NoteSummary {
    pub note_id: String,
    pub title: String,
    /// Path of the folder the note is in, parts separated by "/". Empty for
    /// a note outside of all folders.
    pub folder: String,
    pub preview: String,
    pub updated_ms: i64,
    /// Tags without the leading "#", in the order they were given.
    pub tags: Vec<String>,
    pub pinned: bool,
    /// Titles of the notes this one links to with `[[Title]]`, as written.
    pub links: Vec<String>,
    pub todos: usize,
    pub todos_done: usize,
    pub attachments: usize,
}

#[derive(Serialize, Clone)]
pub struct BlockView {
    pub block_id: String,
    pub kind: String,
    pub text: String,
    pub attrs: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub struct NoteView {
    pub note_id: String,
    pub title: String,
    pub folder: String,
    pub updated_ms: i64,
    pub tags: Vec<String>,
    pub pinned: bool,
    pub blocks: Vec<BlockView>,
}

#[derive(Serialize, Default)]
pub struct SyncReport {
    pub pushed: usize,
    pub pulled: usize,
    /// Notes that changed because of what was pulled.
    pub changed_notes: Vec<String>,
    /// Blocks the server refused for good (too large or malformed).
    pub rejected: usize,
    /// The server refused blocks because this device's clock is too far ahead.
    pub clock_skew: bool,
    /// Blocks from the server that failed authentication and were ignored.
    pub undecryptable: usize,
    /// The server no longer had the history this device needed; everything
    /// was fetched again.
    pub full_resync: bool,
}

#[derive(Serialize)]
pub struct EventsRequest {
    pub url: String,
    pub authorization: String,
}

#[derive(Serialize, Deserialize)]
pub struct DeviceInfo {
    pub device_id: String,
    pub name: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub current: bool,
}

/// The decrypted content of a block.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
struct Payload {
    schema: u8,
    kind: String,
    order: String,
    text: String,
    #[serde(default)]
    attrs: BTreeMap<String, String>,
}

/// A block as the server sees it. Same field names as the REST API.
#[derive(Serialize, Deserialize, Clone)]
struct Envelope {
    block_id: String,
    note_id: String,
    version: String,
    deleted: bool,
    nonce: String,
    ciphertext: String,
}

#[derive(Serialize, Deserialize)]
struct StoredBlock {
    envelope: Envelope,
    dirty: bool,
}

struct Block {
    envelope: Envelope,
    dirty: bool,
    /// `None` for a deletion marker.
    payload: Option<Payload>,
}

#[derive(Serialize, Deserialize)]
struct StoredSession {
    server_url: String,
    account_id: String,
    device_id: String,
    token: String,
    account_key: String,
}

impl Drop for StoredSession {
    fn drop(&mut self) {
        self.token.zeroize();
        self.account_key.zeroize();
    }
}

struct Session {
    server_url: String,
    account_id: String,
    device_id: String,
    token: String,
    key: AccountKey,
    device_tag: u32,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Meta {
    cursor: i64,
}

/// The secret of a pairing: 128 random bits. It travels in a QR code from
/// the device that has the account to the one that wants it, never to the
/// server, and is the SPAKE2 password.
const PAIRING_SECRET_LEN: usize = 16;
const PAIRING_NEW_DEVICE: &[u8] = b"notes/pairing/new-device";
const PAIRING_EXISTING_DEVICE: &[u8] = b"notes/pairing/existing-device";

/// A pairing this device started to get into an account.
struct Joining {
    server_url: String,
    pairing_id: String,
    poll_token: String,
    exchange: Spake2<Ed25519Group>,
}

/// A pairing of another device that this device looked up and may approve.
struct Claimed {
    pairing_id: String,
    pake_msg: Vec<u8>,
}

/// What the new device shows: the number to type on the other device.
#[derive(Serialize)]
pub struct PairingTicket {
    pub channel: String,
    pub expires_in: u64,
}

/// What the existing device asks its user about.
#[derive(Serialize)]
pub struct PairingRequest {
    pub device_name: String,
}

/// Hands out bytes drawn from the platform beforehand, so that a failing
/// entropy source is an error and never a predictable key.
struct DrawnBytes {
    bytes: [u8; 64],
    used: usize,
    exhausted: bool,
}

impl rand_core::RngCore for DrawnBytes {
    fn next_u32(&mut self) -> u32 {
        let mut raw = [0u8; 4];
        self.fill_bytes(&mut raw);
        u32::from_le_bytes(raw)
    }
    fn next_u64(&mut self) -> u64 {
        let mut raw = [0u8; 8];
        self.fill_bytes(&mut raw);
        u64::from_le_bytes(raw)
    }
    fn fill_bytes(&mut self, dest: &mut [u8]) {
        let end = self.used + dest.len();
        if end > self.bytes.len() {
            // More than was drawn: the caller checks the flag and gives up.
            self.exhausted = true;
            return;
        }
        dest.copy_from_slice(&self.bytes[self.used..end]);
        self.used = end;
    }
    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> core::result::Result<(), rand_core::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

impl rand_core::CryptoRng for DrawnBytes {}

impl Drop for DrawnBytes {
    fn drop(&mut self) {
        self.bytes.zeroize();
    }
}

struct State {
    session: Option<Session>,
    joining: Option<Joining>,
    claimed: Option<Claimed>,
    blocks: BTreeMap<String, Block>,
    cursor: i64,
    clock: Hlc,
}

pub struct Core<P: Platform> {
    platform: P,
    state: RefCell<State>,
    syncing: Cell<bool>,
    /// A sign-in at an identity provider that is waiting for its answer.
    sign_in: RefCell<Option<signin::PendingSignIn>>,
    /// The place this device last told the server, and when.
    presence_sent: RefCell<Option<(Option<Here>, i64)>>,
}

/// Clears the "sync is running" flag even if the sync future is dropped.
struct SyncGuard<'a>(&'a Cell<bool>);

impl Drop for SyncGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

#[derive(Deserialize)]
struct Problem {
    #[serde(default)]
    code: String,
    #[serde(default)]
    detail: String,
    /// Sent with `account_exists`.
    #[serde(default)]
    account_id: Option<String>,
}

#[derive(Deserialize)]
struct Credentials {
    account_id: String,
    device_id: String,
    token: String,
}

#[derive(Deserialize)]
struct MetaResponse {
    api_versions: Vec<String>,
}

#[derive(Deserialize)]
struct PushResult {
    block_id: String,
    status: String,
    #[serde(default)]
    reason: String,
}

#[derive(Deserialize)]
struct PushResponse {
    results: Vec<PushResult>,
}

#[derive(Deserialize)]
struct PullResponse {
    changes: Vec<Envelope>,
    next_cursor: i64,
    has_more: bool,
}

#[derive(Deserialize)]
struct DevicesResponse {
    devices: Vec<DeviceInfo>,
}

/// Checks the authentication tag and decodes the payload. `Err` means the
/// block is not what one of our devices wrote and must be ignored.
fn decode(key: &AccountKey, envelope: &Envelope) -> core::result::Result<Option<Payload>, ()> {
    let block_id = uuid_bytes(&envelope.block_id).ok_or(())?;
    let note_id = uuid_bytes(&envelope.note_id).ok_or(())?;
    if !hlc::is_version(&envelope.version) {
        return Err(());
    }
    let nonce = B64.decode(&envelope.nonce).map_err(|_| ())?;
    let ciphertext = B64.decode(&envelope.ciphertext).map_err(|_| ())?;
    let aad = crypto::aad(&block_id, &note_id, &envelope.version, envelope.deleted);
    let mut note_key = crypto::note_key(key, &note_id);
    let plaintext = crypto::open(&note_key, &nonce, &ciphertext, &aad);
    note_key.zeroize();
    let plaintext = plaintext.ok_or(())?;
    if envelope.deleted {
        return if plaintext.is_empty() {
            Ok(None)
        } else {
            Err(())
        };
    }
    let payload: Payload = serde_json::from_slice(&plaintext).map_err(|_| ())?;
    Ok(Some(payload))
}

/// The blob an attachment block points to, if the block is well-formed.
fn blob_hash(payload: Option<&Payload>) -> Option<&str> {
    let payload = payload.filter(|p| p.kind == "attachment")?;
    let hash = payload.attrs.get("hash")?;
    let hex = hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    hex.then_some(hash.as_str())
}

fn blob_file(hash: &str) -> String {
    format!("{BLOB_PREFIX}{hash}")
}

fn upload_file(hash: &str) -> String {
    format!("{UPLOAD_PREFIX}{hash}")
}

/// "  Work //Plans/ " becomes "Work/Plans".
fn normalize_folder(folder: &str) -> Result<String> {
    let parts: Vec<&str> = folder
        .split('/')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let folder = parts.join("/");
    if folder.len() > MAX_FOLDER_BYTES || folder.chars().any(char::is_control) {
        return Err(CoreError::input(
            "the folder name is too long or has control characters",
        ));
    }
    Ok(folder)
}

fn folder_of(header: Option<&Block>) -> String {
    header_attr(header, "folder").unwrap_or_default()
}

fn header_attr(header: Option<&Block>, name: &str) -> Option<String> {
    header
        .and_then(|h| h.payload.as_ref())
        .and_then(|p| p.attrs.get(name))
        .cloned()
}

/// Tags are kept in the header as one attribute, one tag per line.
fn tags_of(header: Option<&Block>) -> Vec<String> {
    header_attr(header, "tags")
        .map(|tags| {
            tags.lines()
                .filter(|t| !t.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn pinned_of(header: Option<&Block>) -> bool {
    header_attr(header, "pinned").as_deref() == Some("true")
}

/// Trims each tag, drops a leading "#" and duplicates (ignoring case).
fn normalize_tags(tags: &[String]) -> Result<Vec<String>> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for tag in tags {
        let tag = tag.trim().trim_start_matches('#').trim();
        if tag.is_empty() {
            continue;
        }
        if tag.chars().count() > MAX_TAG_CHARS || tag.chars().any(char::is_control) {
            return Err(CoreError::input(
                "a tag is too long or has control characters",
            ));
        }
        let key = tag.to_lowercase();
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(tag.to_string());
    }
    if out.len() > MAX_TAGS {
        return Err(CoreError::input("too many tags"));
    }
    Ok(out)
}

/// The targets of `[[Title]]` links in a text, trimmed, in order.
fn links_in(text: &str, into: &mut Vec<String>) {
    let mut rest = text;
    while let Some(start) = rest.find("[[") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("]]") else { break };
        let target = after[..end].trim();
        if !target.is_empty()
            && !target.contains('\n')
            && into.len() < MAX_LINKS
            && !into.iter().any(|t| t.eq_ignore_ascii_case(target))
        {
            into.push(target.to_string());
        }
        rest = &after[end + 2..];
    }
}

fn block_file(block_id: &str) -> String {
    format!("{BLOCK_PREFIX}{block_id}")
}

fn stored_bytes(block: &Block) -> Result<Vec<u8>> {
    serde_json::to_vec(&StoredBlock {
        envelope: block.envelope.clone(),
        dirty: block.dirty,
    })
    .map_err(|e| CoreError::new("storage", e.to_string()))
}

fn version_ms(version: &str) -> i64 {
    hlc::parse(version).map_or(0, |v| v.ms)
}

/// `https://…` always; plain `http://` only for this machine, for development.
fn normalize_server_url(url: &str) -> Result<String> {
    let url = url.trim().trim_end_matches('/');
    let local = ["http://localhost", "http://127.0.0.1", "http://[::1]"]
        .iter()
        .any(|prefix| {
            url.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
        });
    let secure = url
        .strip_prefix("https://")
        .is_some_and(|rest| !rest.is_empty());
    if !(secure || local) || url.contains(['?', '#', ' ']) {
        return Err(CoreError::input(
            "the server address must start with https://",
        ));
    }
    Ok(url.to_string())
}

fn check_device_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err(CoreError::input(
            "the device name must have 1 to 64 characters",
        ));
    }
    Ok(name)
}

impl<P: Platform> Core<P> {
    /// Loads the session and all blocks from storage.
    pub async fn open(platform: P) -> Result<Self> {
        let mut state = State {
            session: None,
            joining: None,
            claimed: None,
            blocks: BTreeMap::new(),
            cursor: 0,
            clock: Hlc { ms: 0, counter: 0 },
        };
        if let Some(mut raw) = platform
            .secret_get(SESSION_SECRET)
            .await
            .map_err(CoreError::storage)?
        {
            let stored: core::result::Result<StoredSession, _> = serde_json::from_slice(&raw);
            raw.zeroize();
            // A session that cannot be read is treated as "not signed in".
            state.session = stored.ok().and_then(|s| Self::session_from_stored(&s));
        }
        if let Some(session) = &state.session {
            if let Some(raw) = platform
                .file_read(META_FILE)
                .await
                .map_err(CoreError::storage)?
            {
                state.cursor = serde_json::from_slice::<Meta>(&raw)
                    .map(|m| m.cursor)
                    .unwrap_or(0);
            }
            for name in platform
                .file_list(BLOCK_PREFIX)
                .await
                .map_err(CoreError::storage)?
            {
                let Some(raw) = platform
                    .file_read(&name)
                    .await
                    .map_err(CoreError::storage)?
                else {
                    continue;
                };
                let Ok(stored) = serde_json::from_slice::<StoredBlock>(&raw) else {
                    continue;
                };
                // Storage is not trusted either: a block that fails
                // authentication is left out.
                let Ok(payload) = decode(&session.key, &stored.envelope) else {
                    continue;
                };
                state.clock.observe(&stored.envelope.version);
                state.blocks.insert(
                    stored.envelope.block_id.clone(),
                    Block {
                        envelope: stored.envelope,
                        dirty: stored.dirty,
                        payload,
                    },
                );
            }
        }
        Ok(Self {
            platform,
            state: RefCell::new(state),
            syncing: Cell::new(false),
            sign_in: RefCell::new(None),
            presence_sent: RefCell::new(None),
        })
    }

    fn session_from_stored(stored: &StoredSession) -> Option<Session> {
        let mut raw = B64.decode(&stored.account_key).ok()?;
        let key: Option<[u8; crypto::KEY_LEN]> = raw.as_slice().try_into().ok();
        raw.zeroize();
        uuid_bytes(&stored.account_id)?;
        let device = uuid_bytes(&stored.device_id)?;
        Some(Session {
            server_url: stored.server_url.clone(),
            account_id: stored.account_id.clone(),
            device_id: stored.device_id.clone(),
            token: stored.token.clone(),
            key: AccountKey(key?),
            device_tag: u32::from_be_bytes([device[0], device[1], device[2], device[3]]),
        })
    }

    pub fn platform(&self) -> &P {
        &self.platform
    }

    pub fn status(&self) -> Status {
        let state = self.state.borrow();
        let session = state.session.as_ref();
        let notes: BTreeSet<&str> = state
            .blocks
            .values()
            .filter(|b| b.payload.is_some())
            .map(|b| b.envelope.note_id.as_str())
            .collect();
        Status {
            signed_in: session.is_some(),
            server_url: session.map(|s| s.server_url.clone()).unwrap_or_default(),
            account_id: session.map(|s| s.account_id.clone()).unwrap_or_default(),
            device_id: session.map(|s| s.device_id.clone()).unwrap_or_default(),
            online: self.platform.is_online(),
            pending: state.blocks.values().filter(|b| b.dirty).count(),
            notes: notes.len(),
        }
    }

    // ------------------------------------------------------------ transport

    /// One request. Any answer from the server is `Ok`, whatever its status.
    async fn send(
        &self,
        server_url: &str,
        method: &'static str,
        path: &str,
        token: Option<&str>,
        body: Option<(&'static str, Vec<u8>)>,
    ) -> Result<HttpResponse> {
        if !self.platform.is_online() {
            return Err(CoreError::new("offline", "no network connection"));
        }
        let mut headers = Vec::new();
        headers.push(("accept", "application/json".to_string()));
        if let Some(token) = token {
            headers.push(("authorization", format!("Bearer {token}")));
        }
        let body = body.map(|(content_type, bytes)| {
            headers.push(("content-type", content_type.to_string()));
            bytes
        });
        let request = HttpRequest {
            method,
            url: format!("{server_url}{path}"),
            headers,
            body,
        };
        self.platform
            .send(request)
            .await
            .map_err(|e| CoreError::new("network", e.0))
    }

    /// The error a response with a status outside 2xx stands for.
    fn failure(response: &HttpResponse) -> CoreError {
        let problem: Problem = serde_json::from_slice(&response.body).unwrap_or(Problem {
            code: String::new(),
            detail: String::new(),
            account_id: None,
        });
        let code = if problem.code.is_empty() {
            format!("http_{}", response.status)
        } else {
            problem.code
        };
        CoreError {
            code,
            message: if problem.detail.is_empty() {
                format!("the server answered {}", response.status)
            } else {
                problem.detail
            },
            retry_after: response
                .header("retry-after")
                .and_then(|v| v.trim().parse().ok()),
            // Only a well-formed id: it is shown and sent back to the server.
            account_id: problem.account_id.filter(|id| uuid_bytes(id).is_some()),
        }
    }

    /// A JSON request that must succeed.
    async fn call<B: Serialize>(
        &self,
        server_url: &str,
        method: &'static str,
        path: &str,
        token: Option<&str>,
        body: Option<&B>,
    ) -> Result<HttpResponse> {
        let body = match body {
            Some(body) => Some((
                "application/json",
                serde_json::to_vec(body).map_err(|e| CoreError::new("protocol", e.to_string()))?,
            )),
            None => None,
        };
        let response = self.send(server_url, method, path, token, body).await?;
        if (200..300).contains(&response.status) {
            Ok(response)
        } else {
            Err(Self::failure(&response))
        }
    }

    fn session_endpoint(&self) -> Result<(String, String)> {
        let state = self.state.borrow();
        let session = state
            .session
            .as_ref()
            .ok_or_else(CoreError::not_signed_in)?;
        Ok((session.server_url.clone(), session.token.clone()))
    }

    // -------------------------------------------------------------- account

    async fn check_server(&self, server_url: &str) -> Result<()> {
        let response = self
            .call::<()>(server_url, "GET", "/v1/meta", None, None)
            .await?;
        let meta: MetaResponse = serde_json::from_slice(&response.body)
            .map_err(|_| CoreError::protocol("this is not a notes server"))?;
        if !meta.api_versions.iter().any(|v| v == "v1") {
            return Err(CoreError::new(
                "unsupported_server",
                "the server does not speak API version 1",
            ));
        }
        Ok(())
    }

    async fn start_session(
        &self,
        server_url: String,
        credentials: Credentials,
        key: AccountKey,
    ) -> Result<()> {
        let stored = StoredSession {
            server_url,
            account_id: credentials.account_id,
            device_id: credentials.device_id,
            token: credentials.token,
            account_key: B64.encode(key.0),
        };
        let session = Self::session_from_stored(&stored)
            .ok_or_else(|| CoreError::protocol("unusable ids from the server"))?;
        let mut raw =
            serde_json::to_vec(&stored).map_err(|e| CoreError::new("storage", e.to_string()))?;
        let written = self.platform.secret_put(SESSION_SECRET, &raw).await;
        raw.zeroize();
        written.map_err(CoreError::storage)?;
        // Whatever an earlier account left behind does not belong to this one.
        self.wipe_files().await?;
        let mut state = self.state.borrow_mut();
        state.blocks.clear();
        state.cursor = 0;
        state.session = Some(session);
        Ok(())
    }

    /// Creates a new account with this device as its first device. The
    /// returned recovery kit is the only backup of the account key.
    pub async fn create_account(
        &self,
        server_url: &str,
        invite_code: &str,
        device_name: &str,
    ) -> Result<RecoveryKit> {
        self.enroll(server_url, Some(invite_code), None, device_name)
            .await
    }

    /// Like [`Self::create_account`], for a server that wants a sign-in at
    /// its identity provider instead of an invite code. The account is then
    /// bound to that identity: recovery needs the phrase and a sign-in.
    pub async fn create_account_with_login(
        &self,
        server_url: &str,
        login: &Login,
        device_name: &str,
    ) -> Result<RecoveryKit> {
        self.enroll(server_url, None, Some(login), device_name)
            .await
    }

    async fn enroll(
        &self,
        server_url: &str,
        invite_code: Option<&str>,
        login: Option<&Login>,
        device_name: &str,
    ) -> Result<RecoveryKit> {
        if self.state.borrow().session.is_some() {
            return Err(CoreError::input("this device already has an account"));
        }
        let server_url = normalize_server_url(server_url)?;
        let device_name = check_device_name(device_name)?;
        self.check_server(&server_url).await?;

        let mut raw = [0u8; crypto::KEY_LEN];
        self.platform
            .fill_random(&mut raw)
            .map_err(|e| CoreError::new("entropy", e.0))?;
        let key = AccountKey(raw);
        raw.zeroize();

        #[derive(Serialize)]
        struct Request<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            invite_code: Option<&'a str>,
            #[serde(skip_serializing_if = "Option::is_none")]
            oidc: Option<&'a Login>,
            device_name: &'a str,
            recovery_verifier: String,
        }
        let request = Request {
            invite_code: invite_code.map(str::trim),
            oidc: login,
            device_name,
            recovery_verifier: B64.encode(crypto::recovery_verifier(&key)),
        };
        let response = self
            .call(&server_url, "POST", "/v1/accounts", None, Some(&request))
            .await?;
        let credentials: Credentials = serde_json::from_slice(&response.body)
            .map_err(|_| CoreError::protocol("unexpected answer from the server"))?;
        let kit = RecoveryKit {
            server_url: server_url.clone(),
            account_id: credentials.account_id.clone(),
            phrase: crypto::recovery_phrase(&key),
        };
        self.start_session(server_url, credentials, key).await?;
        Ok(kit)
    }

    /// Adds this device to an existing account with the recovery phrase.
    pub async fn recover(
        &self,
        server_url: &str,
        account_id: &str,
        phrase: &str,
        device_name: &str,
    ) -> Result<()> {
        self.recover_with_login(server_url, account_id, phrase, None, device_name)
            .await
    }

    /// Like [`Self::recover`], with the sign-in an account needs that was
    /// created with one. The phrase is still required: the sign-in proves
    /// who asks, the phrase holds the key.
    pub async fn recover_with_login(
        &self,
        server_url: &str,
        account_id: &str,
        phrase: &str,
        login: Option<&Login>,
        device_name: &str,
    ) -> Result<()> {
        if self.state.borrow().session.is_some() {
            return Err(CoreError::input("this device already has an account"));
        }
        let server_url = normalize_server_url(server_url)?;
        let device_name = check_device_name(device_name)?;
        let account_id = account_id.trim().to_lowercase();
        if uuid_bytes(&account_id).is_none() {
            return Err(CoreError::new(
                "bad_account_id",
                "this is not an account id",
            ));
        }
        let key = crypto::account_key_from_phrase(phrase)
            .ok_or_else(|| CoreError::new("bad_phrase", "the recovery phrase is not valid"))?;
        self.check_server(&server_url).await?;

        #[derive(Serialize)]
        struct Request<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            oidc: Option<&'a Login>,
            device_name: &'a str,
            recovery_verifier: String,
        }
        let request = Request {
            oidc: login,
            device_name,
            recovery_verifier: B64.encode(crypto::recovery_verifier(&key)),
        };
        let path = format!("/v1/accounts/{account_id}/recover");
        let response = self
            .call(&server_url, "POST", &path, None, Some(&request))
            .await?;
        let credentials: Credentials = serde_json::from_slice(&response.body)
            .map_err(|_| CoreError::protocol("unexpected answer from the server"))?;
        self.start_session(server_url, credentials, key).await
    }

    /// The recovery kit again, for a user who wants to write it down later.
    pub fn recovery_kit(&self) -> Result<RecoveryKit> {
        let state = self.state.borrow();
        let session = state
            .session
            .as_ref()
            .ok_or_else(CoreError::not_signed_in)?;
        Ok(RecoveryKit {
            server_url: session.server_url.clone(),
            account_id: session.account_id.clone(),
            phrase: crypto::recovery_phrase(&session.key),
        })
    }

    async fn wipe_files(&self) -> Result<()> {
        for name in self
            .platform
            .file_list("")
            .await
            .map_err(CoreError::storage)?
        {
            self.platform
                .file_remove(&name)
                .await
                .map_err(CoreError::storage)?;
        }
        Ok(())
    }

    /// Removes the account from this device. With `revoke` the server is told
    /// to stop accepting this device's token; if that fails (offline), the
    /// local data is removed anyway.
    pub async fn sign_out(&self, revoke: bool) -> Result<()> {
        if revoke {
            if let Ok((server_url, token)) = self.session_endpoint() {
                let device_id = self
                    .state
                    .borrow()
                    .session
                    .as_ref()
                    .map(|s| s.device_id.clone())
                    .unwrap_or_default();
                let path = format!("/v1/devices/{device_id}");
                let _ = self
                    .call::<()>(&server_url, "DELETE", &path, Some(&token), None)
                    .await;
            }
        }
        self.platform
            .secret_remove(SESSION_SECRET)
            .await
            .map_err(CoreError::storage)?;
        {
            let mut state = self.state.borrow_mut();
            state.session = None;
            state.blocks.clear();
            state.cursor = 0;
        }
        self.wipe_files().await
    }

    /// Deletes the whole account on the server: every note and attachment,
    /// every device (they are signed out at their next sync) and the link to
    /// a sign-in, which can then make a new account. Then removes it from
    /// this device. Cannot be undone; the recovery phrase is useless after.
    pub async fn delete_account(&self) -> Result<()> {
        let (server_url, token) = self.session_endpoint()?;
        let account_id = self
            .state
            .borrow()
            .session
            .as_ref()
            .map(|s| s.account_id.clone())
            .ok_or_else(CoreError::not_signed_in)?;
        let path = format!("/v1/accounts/{account_id}");
        self.call::<()>(&server_url, "DELETE", &path, Some(&token), None)
            .await?;
        // The server no longer knows this device: nothing to revoke.
        self.sign_out(false).await
    }

    /// Where and how to listen for "something changed" notifications. The
    /// stream itself is opened by the platform; a notification only means
    /// "call sync now" and carries no data.
    pub fn events_request(&self) -> Result<EventsRequest> {
        let (server_url, token) = self.session_endpoint()?;
        Ok(EventsRequest {
            url: format!("{server_url}/v1/events"),
            authorization: format!("Bearer {token}"),
        })
    }

    pub async fn list_devices(&self) -> Result<Vec<DeviceInfo>> {
        let (server_url, token) = self.session_endpoint()?;
        let response = self
            .call::<()>(&server_url, "GET", "/v1/devices", Some(&token), None)
            .await?;
        serde_json::from_slice::<DevicesResponse>(&response.body)
            .map(|r| r.devices)
            .map_err(|_| CoreError::protocol("unexpected answer from the server"))
    }

    pub async fn revoke_device(&self, device_id: &str) -> Result<()> {
        if uuid_bytes(device_id).is_none() {
            return Err(CoreError::input("this is not a device id"));
        }
        let (server_url, token) = self.session_endpoint()?;
        let path = format!("/v1/devices/{device_id}");
        self.call::<()>(&server_url, "DELETE", &path, Some(&token), None)
            .await
            .map(|_| ())
    }

    // -------------------------------------------------------------- pairing
    //
    // Adding a device without the recovery phrase. The device that has the
    // account shows a secret as a QR code; the new device reads it, asks the
    // server for a pairing and shows the pairing's number; the user types
    // that number on the first device and confirms. Both run SPAKE2 with the
    // secret as password through the server, which relays two messages and
    // the account key wrapped with the result. The server sees neither the
    // secret nor the key and cannot put itself in the middle without the
    // secret.

    /// A fresh secret for one pairing, for the device that has the account
    /// to show (as part of a link in a QR code).
    pub fn new_pairing_secret(&self) -> Result<String> {
        let mut raw = [0u8; PAIRING_SECRET_LEN];
        self.platform
            .fill_random(&mut raw)
            .map_err(|e| CoreError::new("entropy", e.0))?;
        let secret = B64_URL.encode(raw);
        raw.zeroize();
        Ok(secret)
    }

    /// This device's side of the key exchange and the message for the other side.
    fn start_exchange(
        &self,
        new_device: bool,
        secret: &str,
    ) -> Result<(Spake2<Ed25519Group>, Vec<u8>)> {
        let mut password = B64_URL
            .decode(secret.trim())
            .ok()
            .filter(|raw| raw.len() == PAIRING_SECRET_LEN)
            .ok_or_else(|| CoreError::new("bad_pairing_link", "this is not a pairing link"))?;
        let mut drawn = DrawnBytes {
            bytes: [0u8; 64],
            used: 0,
            exhausted: false,
        };
        self.platform
            .fill_random(&mut drawn.bytes)
            .map_err(|e| CoreError::new("entropy", e.0))?;
        let new = Identity::new(PAIRING_NEW_DEVICE);
        let existing = Identity::new(PAIRING_EXISTING_DEVICE);
        let started = if new_device {
            Spake2::<Ed25519Group>::start_a_with_rng(
                &Password::new(&password),
                &new,
                &existing,
                &mut drawn,
            )
        } else {
            Spake2::<Ed25519Group>::start_b_with_rng(
                &Password::new(&password),
                &new,
                &existing,
                &mut drawn,
            )
        };
        password.zeroize();
        if drawn.exhausted {
            return Err(CoreError::new("entropy", "not enough random bytes"));
        }
        Ok(started)
    }

    /// New device: starts a pairing with the secret from the other device's
    /// QR code. The returned number is typed on the other device; then
    /// [`Self::pairing_poll`] is called every few seconds.
    pub async fn pairing_begin(
        &self,
        server_url: &str,
        secret: &str,
        device_name: &str,
    ) -> Result<PairingTicket> {
        if self.state.borrow().session.is_some() {
            return Err(CoreError::input("this device already has an account"));
        }
        let server_url = normalize_server_url(server_url)?;
        let device_name = check_device_name(device_name)?;
        let (exchange, message) = self.start_exchange(true, secret)?;
        self.check_server(&server_url).await?;

        #[derive(Serialize)]
        struct Request<'a> {
            device_name: &'a str,
            pake_msg: String,
        }
        #[derive(Deserialize)]
        struct Created {
            pairing_id: String,
            channel: String,
            poll_token: String,
            expires_in: u64,
        }
        let request = Request {
            device_name,
            pake_msg: B64.encode(&message),
        };
        let response = self
            .call(&server_url, "POST", "/v1/pairings", None, Some(&request))
            .await?;
        let created: Created = serde_json::from_slice(&response.body)
            .map_err(|_| CoreError::protocol("unexpected answer from the server"))?;
        if uuid_bytes(&created.pairing_id).is_none() {
            return Err(CoreError::protocol("unexpected answer from the server"));
        }
        self.state.borrow_mut().joining = Some(Joining {
            server_url,
            pairing_id: created.pairing_id,
            poll_token: created.poll_token,
            exchange,
        });
        Ok(PairingTicket {
            channel: created.channel,
            expires_in: created.expires_in,
        })
    }

    /// New device: asks whether the other device approved. `true` means this
    /// device now has the account; `false` means "ask again". Any error ends
    /// the pairing.
    pub async fn pairing_poll(&self) -> Result<bool> {
        let (server_url, pairing_id, poll_token) = match &self.state.borrow().joining {
            Some(j) => (
                j.server_url.clone(),
                j.pairing_id.clone(),
                j.poll_token.clone(),
            ),
            None => return Err(CoreError::input("no pairing is running")),
        };
        #[derive(Deserialize)]
        struct Wrapped {
            nonce: String,
            ciphertext: String,
        }
        #[derive(Deserialize)]
        struct Polled {
            state: String,
            #[serde(default)]
            account_id: String,
            #[serde(default)]
            device_id: String,
            #[serde(default)]
            token: String,
            #[serde(default)]
            pake_msg: String,
            wrapped_account_key: Option<Wrapped>,
        }
        #[derive(Deserialize)]
        struct Parcel {
            account_id: String,
            account_key: String,
        }
        let path = format!("/v1/pairings/{pairing_id}");
        let polled = match self
            .call::<()>(&server_url, "GET", &path, Some(&poll_token), None)
            .await
        {
            Ok(response) => serde_json::from_slice::<Polled>(&response.body)
                .map_err(|_| CoreError::protocol("unexpected answer from the server")),
            Err(error) => Err(error),
        };
        let polled = match polled {
            Ok(polled) if polled.state != "approved" => return Ok(false),
            Ok(polled) => polled,
            Err(error) => {
                self.state.borrow_mut().joining = None;
                return Err(error);
            }
        };
        // Approved. The server made this device and handed out its token;
        // whether the account key arrives intact decides if it is kept.
        let Some(joining) = self.state.borrow_mut().joining.take() else {
            return Err(CoreError::input("no pairing is running"));
        };
        let key = (|| {
            let message = B64.decode(&polled.pake_msg).ok()?;
            let wrapped = polled.wrapped_account_key.as_ref()?;
            let nonce = B64.decode(&wrapped.nonce).ok()?;
            let ciphertext = B64.decode(&wrapped.ciphertext).ok()?;
            let mut shared = joining.exchange.finish(&message).ok()?;
            let mut wrap_key = crypto::pairing_key(&shared, &pairing_id);
            shared.zeroize();
            let opened = crypto::open(&wrap_key, &nonce, &ciphertext, pairing_id.as_bytes());
            wrap_key.zeroize();
            let mut plain = opened?;
            let parcel = serde_json::from_slice::<Parcel>(&plain);
            plain.zeroize();
            let mut parcel = parcel.ok()?;
            let raw = B64.decode(&parcel.account_key);
            parcel.account_key.zeroize();
            let mut raw = raw.ok()?;
            let key = <[u8; crypto::KEY_LEN]>::try_from(raw.as_slice())
                .ok()
                .map(AccountKey);
            raw.zeroize();
            // The key must belong to the account the server put this device into.
            key.filter(|_| parcel.account_id == polled.account_id)
        })();
        let Some(key) = key else {
            // Wrong secret or a tampered message: this device must not stay
            // in the account. Best effort; the user sees the device list too.
            let path = format!("/v1/devices/{}", polled.device_id);
            if uuid_bytes(&polled.device_id).is_some() {
                let _ = self
                    .call::<()>(&server_url, "DELETE", &path, Some(&polled.token), None)
                    .await;
            }
            return Err(CoreError::new(
                "pairing_failed",
                "the two devices did not agree on the key",
            ));
        };
        let credentials = Credentials {
            account_id: polled.account_id,
            device_id: polled.device_id,
            token: polled.token,
        };
        self.start_session(server_url, credentials, key).await?;
        Ok(true)
    }

    /// Gives up a pairing that was started or looked up on this device.
    pub fn pairing_cancel(&self) {
        let mut state = self.state.borrow_mut();
        state.joining = None;
        state.claimed = None;
    }

    /// Existing device: looks up the pairing whose number the new device
    /// shows. The user confirms the returned device name before
    /// [`Self::pairing_approve`].
    pub async fn pairing_claim(&self, channel: &str) -> Result<PairingRequest> {
        let (server_url, token) = self.session_endpoint()?;
        let channel: String = channel
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect();
        if channel.len() != 6 || !channel.bytes().all(|b| b.is_ascii_digit()) {
            return Err(CoreError::new(
                "bad_pairing_code",
                "the code has six digits",
            ));
        }
        #[derive(Serialize)]
        struct Request<'a> {
            channel: &'a str,
        }
        #[derive(Deserialize)]
        struct Found {
            pairing_id: String,
            device_name: String,
            pake_msg: String,
        }
        let response = self
            .call(
                &server_url,
                "POST",
                "/v1/pairings/claim",
                Some(&token),
                Some(&Request { channel: &channel }),
            )
            .await?;
        let found: Found = serde_json::from_slice(&response.body)
            .map_err(|_| CoreError::protocol("unexpected answer from the server"))?;
        let pake_msg = B64
            .decode(&found.pake_msg)
            .ok()
            .filter(|_| uuid_bytes(&found.pairing_id).is_some())
            .ok_or_else(|| CoreError::protocol("unexpected answer from the server"))?;
        self.state.borrow_mut().claimed = Some(Claimed {
            pairing_id: found.pairing_id,
            pake_msg,
        });
        Ok(PairingRequest {
            device_name: found.device_name,
        })
    }

    /// Existing device: sends the account key, wrapped for the device that
    /// read `secret` from this device's screen. A device that started the
    /// pairing without the secret gets something it cannot open.
    pub async fn pairing_approve(&self, secret: &str) -> Result<()> {
        let (server_url, token) = self.session_endpoint()?;
        let Some(claimed) = self.state.borrow_mut().claimed.take() else {
            return Err(CoreError::input("no pairing was looked up"));
        };
        let (exchange, message) = self.start_exchange(false, secret)?;
        let mut shared = exchange.finish(&claimed.pake_msg).map_err(|_| {
            CoreError::new("pairing_failed", "the other device sent an invalid message")
        })?;
        let mut wrap_key = crypto::pairing_key(&shared, &claimed.pairing_id);
        shared.zeroize();
        let mut nonce = [0u8; crypto::NONCE_LEN];
        self.platform
            .fill_random(&mut nonce)
            .map_err(|e| CoreError::new("entropy", e.0))?;

        #[derive(Serialize)]
        struct Parcel<'a> {
            account_id: &'a str,
            account_key: String,
        }
        let mut plain = {
            let state = self.state.borrow();
            let session = state
                .session
                .as_ref()
                .ok_or_else(CoreError::not_signed_in)?;
            let mut parcel = Parcel {
                account_id: &session.account_id,
                account_key: B64.encode(session.key.0),
            };
            let plain =
                serde_json::to_vec(&parcel).map_err(|e| CoreError::new("protocol", e.to_string()));
            parcel.account_key.zeroize();
            plain?
        };
        let ciphertext = crypto::seal(&wrap_key, &nonce, &plain, claimed.pairing_id.as_bytes());
        plain.zeroize();
        wrap_key.zeroize();

        #[derive(Serialize)]
        struct Wrapped {
            nonce: String,
            ciphertext: String,
        }
        #[derive(Serialize)]
        struct Request {
            pake_msg: String,
            wrapped_account_key: Wrapped,
        }
        let request = Request {
            pake_msg: B64.encode(&message),
            wrapped_account_key: Wrapped {
                nonce: B64.encode(nonce),
                ciphertext: B64.encode(&ciphertext),
            },
        };
        let path = format!("/v1/pairings/{}/approve", claimed.pairing_id);
        self.call(&server_url, "POST", &path, Some(&token), Some(&request))
            .await
            .map(|_| ())
    }

    // ---------------------------------------------------------------- notes

    fn random_uuid(&self) -> Result<String> {
        let mut raw = [0u8; 16];
        self.platform
            .fill_random(&mut raw)
            .map_err(|e| CoreError::new("entropy", e.0))?;
        Ok(uuid_from_random(raw))
    }

    /// Encrypts a new version of a block, keeps it in memory and returns
    /// what has to be written to storage.
    fn stage(
        &self,
        block_id: &str,
        note_id: &str,
        payload: Option<Payload>,
    ) -> Result<(String, Vec<u8>)> {
        let block_bytes = uuid_bytes(block_id).ok_or_else(|| CoreError::input("not a block id"))?;
        let note_bytes = uuid_bytes(note_id).ok_or_else(|| CoreError::input("not a note id"))?;
        let mut nonce = [0u8; crypto::NONCE_LEN];
        self.platform
            .fill_random(&mut nonce)
            .map_err(|e| CoreError::new("entropy", e.0))?;
        let now = self.platform.now_ms();

        let mut state = self.state.borrow_mut();
        let state = &mut *state;
        let session = state
            .session
            .as_ref()
            .ok_or_else(CoreError::not_signed_in)?;
        let version = state.clock.next(now, session.device_tag);
        let plaintext = match &payload {
            Some(payload) => {
                serde_json::to_vec(payload).map_err(|e| CoreError::new("storage", e.to_string()))?
            }
            None => Vec::new(),
        };
        let aad = crypto::aad(&block_bytes, &note_bytes, &version, payload.is_none());
        let mut note_key = crypto::note_key(&session.key, &note_bytes);
        let ciphertext = crypto::seal(&note_key, &nonce, &plaintext, &aad);
        note_key.zeroize();
        let block = Block {
            envelope: Envelope {
                block_id: block_id.to_string(),
                note_id: note_id.to_string(),
                version,
                deleted: payload.is_none(),
                nonce: B64.encode(nonce),
                ciphertext: B64.encode(ciphertext),
            },
            dirty: true,
            payload,
        };
        let bytes = stored_bytes(&block)?;
        state.blocks.insert(block_id.to_string(), block);
        Ok((block_file(block_id), bytes))
    }

    async fn write_block(
        &self,
        block_id: &str,
        note_id: &str,
        payload: Option<Payload>,
    ) -> Result<()> {
        let (name, bytes) = self.stage(block_id, note_id, payload)?;
        self.platform
            .file_write(&name, &bytes)
            .await
            .map_err(CoreError::storage)
    }

    fn check_content(kind: &str, text: &str, attrs: &BTreeMap<String, String>) -> Result<()> {
        if !KINDS.contains(&kind) {
            return Err(CoreError::input("unknown kind of block"));
        }
        if text.len() > MAX_BLOCK_TEXT_BYTES {
            return Err(CoreError::new(
                "too_long",
                "this block is too long; split it into several",
            ));
        }
        if attrs.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>() > MAX_ATTRS_BYTES {
            return Err(CoreError::input("too many attributes"));
        }
        Ok(())
    }

    /// The live blocks of a note: its header (the newest, if two devices
    /// created one each) and the content in display order.
    fn note_blocks<'a>(state: &'a State, note_id: &str) -> (Option<&'a Block>, Vec<&'a Block>) {
        let mut header: Option<&Block> = None;
        let mut content = Vec::new();
        for block in state
            .blocks
            .values()
            .filter(|b| b.envelope.note_id == note_id)
        {
            let Some(payload) = &block.payload else {
                continue;
            };
            if payload.kind == "header" {
                if header.is_none_or(|h| h.envelope.version < block.envelope.version) {
                    header = Some(block);
                }
            } else {
                content.push(block);
            }
        }
        content.sort_by(|a, b| {
            let (pa, pb) = (a.payload.as_ref(), b.payload.as_ref());
            (pa.map(|p| p.order.as_str()), &a.envelope.block_id)
                .cmp(&(pb.map(|p| p.order.as_str()), &b.envelope.block_id))
        });
        (header, content)
    }

    fn view(block: &Block) -> Option<BlockView> {
        let payload = block.payload.as_ref()?;
        Some(BlockView {
            block_id: block.envelope.block_id.clone(),
            kind: payload.kind.clone(),
            text: payload.text.clone(),
            attrs: payload.attrs.clone(),
        })
    }

    /// All notes, most recently changed first.
    pub fn list_notes(&self) -> Vec<NoteSummary> {
        let state = self.state.borrow();
        let mut updated: BTreeMap<&str, i64> = BTreeMap::new();
        let mut live: BTreeSet<&str> = BTreeSet::new();
        for block in state.blocks.values() {
            let note_id = block.envelope.note_id.as_str();
            let ms = version_ms(&block.envelope.version);
            let entry = updated.entry(note_id).or_insert(0);
            *entry = (*entry).max(ms);
            if block.payload.is_some() {
                live.insert(note_id);
            }
        }
        let mut notes: Vec<NoteSummary> = live
            .into_iter()
            .map(|note_id| {
                let (header, content) = Self::note_blocks(&state, note_id);
                let title = header
                    .and_then(|h| h.payload.as_ref())
                    .map(|p| p.text.clone())
                    .unwrap_or_default();
                let preview = content
                    .iter()
                    .filter_map(|b| b.payload.as_ref())
                    .map(|p| p.text.trim())
                    .find(|text| !text.is_empty())
                    .map(|text| text.chars().take(140).collect())
                    .unwrap_or_default();
                let (mut links, mut todos, mut todos_done, mut attachments) = (Vec::new(), 0, 0, 0);
                for payload in content.iter().filter_map(|b| b.payload.as_ref()) {
                    match payload.kind.as_str() {
                        "attachment" => attachments += 1,
                        "todo" => {
                            todos += 1;
                            if payload.attrs.get("done").map(String::as_str) == Some("true") {
                                todos_done += 1;
                            }
                        }
                        _ => {}
                    }
                    if payload.kind != "attachment" && payload.kind != "code" {
                        links_in(&payload.text, &mut links);
                    }
                }
                NoteSummary {
                    note_id: note_id.to_string(),
                    title,
                    folder: folder_of(header),
                    preview,
                    updated_ms: updated.get(note_id).copied().unwrap_or(0),
                    tags: tags_of(header),
                    pinned: pinned_of(header),
                    links,
                    todos,
                    todos_done,
                    attachments,
                }
            })
            .collect();
        notes.sort_by(|a, b| {
            b.updated_ms
                .cmp(&a.updated_ms)
                .then_with(|| a.note_id.cmp(&b.note_id))
        });
        notes
    }

    pub fn get_note(&self, note_id: &str) -> Option<NoteView> {
        let state = self.state.borrow();
        let (header, content) = Self::note_blocks(&state, note_id);
        if header.is_none() && content.is_empty() {
            return None;
        }
        let updated_ms = state
            .blocks
            .values()
            .filter(|b| b.envelope.note_id == note_id)
            .map(|b| version_ms(&b.envelope.version))
            .max()
            .unwrap_or(0);
        Some(NoteView {
            note_id: note_id.to_string(),
            title: header
                .and_then(|h| h.payload.as_ref())
                .map(|p| p.text.clone())
                .unwrap_or_default(),
            folder: folder_of(header),
            updated_ms,
            tags: tags_of(header),
            pinned: pinned_of(header),
            blocks: content.into_iter().filter_map(Self::view).collect(),
        })
    }

    /// Notes whose title or text contains `query` (ignoring case), most
    /// recently changed first. Attachment names count, their files do not.
    pub fn search(&self, query: &str) -> Vec<String> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return self.list_notes().into_iter().map(|n| n.note_id).collect();
        }
        let matching: BTreeSet<String> = {
            let state = self.state.borrow();
            state
                .blocks
                .values()
                .filter(|b| {
                    b.payload
                        .as_ref()
                        .is_some_and(|p| p.text.to_lowercase().contains(&query))
                })
                .map(|b| b.envelope.note_id.clone())
                .collect()
        };
        self.list_notes()
            .into_iter()
            .map(|n| n.note_id)
            .filter(|id| matching.contains(id))
            .collect()
    }

    /// Replaces the tags of a note. A leading "#" is dropped.
    pub async fn set_tags(&self, note_id: &str, tags: &[String]) -> Result<()> {
        let tags = normalize_tags(tags)?;
        self.edit_header(note_id, |payload| {
            if tags.is_empty() {
                payload.attrs.remove("tags");
            } else {
                payload.attrs.insert("tags".to_string(), tags.join("\n"));
            }
        })
        .await
    }

    /// Pins a note to the top of the lists, or unpins it.
    pub async fn set_pinned(&self, note_id: &str, pinned: bool) -> Result<()> {
        self.edit_header(note_id, |payload| {
            if pinned {
                payload
                    .attrs
                    .insert("pinned".to_string(), "true".to_string());
            } else {
                payload.attrs.remove("pinned");
            }
        })
        .await
    }

    /// A new note with an empty title and one empty paragraph, in `folder`
    /// ("" for none).
    pub async fn create_note(&self, folder: &str) -> Result<NoteView> {
        let folder = normalize_folder(folder)?;
        let note_id = self.random_uuid()?;
        let mut attrs = BTreeMap::new();
        if !folder.is_empty() {
            attrs.insert("folder".to_string(), folder);
        }
        let header = Payload {
            schema: 1,
            kind: "header".into(),
            order: String::new(),
            text: String::new(),
            attrs,
        };
        self.write_block(&self.random_uuid()?, &note_id, Some(header))
            .await?;
        let first = Payload {
            schema: 1,
            kind: "paragraph".into(),
            order: order::between("", None),
            text: String::new(),
            attrs: BTreeMap::new(),
        };
        self.write_block(&self.random_uuid()?, &note_id, Some(first))
            .await?;
        self.get_note(&note_id)
            .ok_or_else(|| CoreError::new("storage", "the new note is missing"))
    }

    pub async fn set_title(&self, note_id: &str, title: &str) -> Result<()> {
        Self::check_content("header", title, &BTreeMap::new())?;
        self.edit_header(note_id, |payload| payload.text = title.to_string())
            .await
    }

    /// Moves a note into a folder, given as a path like "Work/Plans". An
    /// empty path takes it out of all folders. Folders exist as long as a
    /// note is in them.
    pub async fn set_folder(&self, note_id: &str, folder: &str) -> Result<()> {
        let folder = normalize_folder(folder)?;
        self.edit_header(note_id, |payload| {
            if folder.is_empty() {
                payload.attrs.remove("folder");
            } else {
                payload.attrs.insert("folder".to_string(), folder);
            }
        })
        .await
    }

    /// Changes the header block of a note, creating it if another device
    /// deleted it meanwhile. Nothing is written if nothing changed.
    async fn edit_header(&self, note_id: &str, change: impl FnOnce(&mut Payload)) -> Result<()> {
        let existing = {
            let state = self.state.borrow();
            let (header, content) = Self::note_blocks(&state, note_id);
            if header.is_none() && content.is_empty() {
                return Err(CoreError::new(
                    "not_found",
                    "this note does not exist any more",
                ));
            }
            header.map(|h| (h.envelope.block_id.clone(), h.payload.clone()))
        };
        let (block_id, before, is_new) = match existing {
            Some((block_id, Some(payload))) => (block_id, payload, false),
            _ => (
                self.random_uuid()?,
                Payload {
                    schema: 1,
                    kind: "header".into(),
                    order: String::new(),
                    text: String::new(),
                    attrs: BTreeMap::new(),
                },
                true,
            ),
        };
        let mut payload = before.clone();
        change(&mut payload);
        if payload == before && !is_new {
            return Ok(());
        }
        self.write_block(&block_id, note_id, Some(payload)).await
    }

    /// Adds a block after `after`, or at the top of the note without it.
    pub async fn insert_block(
        &self,
        note_id: &str,
        after: Option<&str>,
        kind: &str,
        text: &str,
    ) -> Result<BlockView> {
        if kind == "header" {
            return Err(CoreError::input("a note has one header"));
        }
        if kind == "attachment" {
            return Err(CoreError::input("attachments are added with their file"));
        }
        self.insert(note_id, after, kind, text, BTreeMap::new())
            .await
    }

    async fn insert(
        &self,
        note_id: &str,
        after: Option<&str>,
        kind: &str,
        text: &str,
        attrs: BTreeMap<String, String>,
    ) -> Result<BlockView> {
        Self::check_content(kind, text, &attrs)?;
        let position = {
            let state = self.state.borrow();
            let (header, content) = Self::note_blocks(&state, note_id);
            if header.is_none() && content.is_empty() {
                return Err(CoreError::new(
                    "not_found",
                    "this note does not exist any more",
                ));
            }
            let orders: Vec<&str> = content
                .iter()
                .filter_map(|b| b.payload.as_ref())
                .map(|p| p.order.as_str())
                .collect();
            let index = match after {
                Some(after) => content
                    .iter()
                    .position(|b| b.envelope.block_id == after)
                    .map(|i| i + 1),
                None => Some(0),
            };
            // The block to insert after is gone (deleted on another device):
            // append instead of failing.
            let index = index.unwrap_or(orders.len());
            let low = if index == 0 { "" } else { orders[index - 1] };
            order::between(low, orders.get(index).copied())
        };
        let block_id = self.random_uuid()?;
        let payload = Payload {
            schema: 1,
            kind: kind.to_string(),
            order: position,
            text: text.to_string(),
            attrs,
        };
        self.write_block(&block_id, note_id, Some(payload.clone()))
            .await?;
        Ok(BlockView {
            block_id,
            kind: payload.kind,
            text: payload.text,
            attrs: payload.attrs,
        })
    }

    /// Changes kind, text and attributes of a block. Nothing is written if
    /// nothing changed.
    pub async fn update_block(
        &self,
        block_id: &str,
        kind: &str,
        text: &str,
        attrs: BTreeMap<String, String>,
    ) -> Result<()> {
        Self::check_content(kind, text, &attrs)?;
        let (note_id, mut payload) = {
            let state = self.state.borrow();
            let block = state.blocks.get(block_id);
            match block.and_then(|b| b.payload.clone().map(|p| (b.envelope.note_id.clone(), p))) {
                Some(found) => found,
                None => {
                    return Err(CoreError::new(
                        "not_found",
                        "this block does not exist any more",
                    ))
                }
            }
        };
        if (payload.kind == "header") != (kind == "header") {
            return Err(CoreError::input("a header stays a header"));
        }
        // An attachment keeps its file. Its name (the text) and how it is
        // shown (width, alignment, caption) can change.
        if payload.kind == "attachment" || kind == "attachment" {
            let file =
                |attrs: &BTreeMap<String, String>| FILE_ATTRS.map(|name| attrs.get(name).cloned());
            if payload.kind != kind || file(&payload.attrs) != file(&attrs) {
                return Err(CoreError::input("an attachment stays an attachment"));
            }
        }
        if payload.kind == kind && payload.text == text && payload.attrs == attrs {
            return Ok(());
        }
        payload.kind = kind.to_string();
        payload.text = text.to_string();
        payload.attrs = attrs;
        self.write_block(block_id, &note_id, Some(payload)).await
    }

    /// Moves a block within its note: behind the block `after`, or to the
    /// top without it.
    pub async fn move_block(&self, block_id: &str, after: Option<&str>) -> Result<()> {
        let (note_id, mut payload) = {
            let state = self.state.borrow();
            let Some(block) = state.blocks.get(block_id) else {
                return Err(CoreError::new(
                    "not_found",
                    "this block does not exist any more",
                ));
            };
            let Some(payload) = block.payload.clone().filter(|p| p.kind != "header") else {
                return Err(CoreError::new(
                    "not_found",
                    "this block does not exist any more",
                ));
            };
            let note_id = block.envelope.note_id.clone();
            let (_, content) = Self::note_blocks(&state, &note_id);
            // The neighbours at the new place, not counting the block itself.
            let others: Vec<&Block> = content
                .into_iter()
                .filter(|b| b.envelope.block_id != block_id)
                .collect();
            let index = match after {
                Some(after) if after == block_id => return Ok(()),
                Some(after) => others
                    .iter()
                    .position(|b| b.envelope.block_id == after)
                    .map_or(others.len(), |i| i + 1),
                None => 0,
            };
            let order_at = |i: usize| {
                others
                    .get(i)
                    .and_then(|b| b.payload.as_ref())
                    .map(|p| p.order.as_str())
            };
            let low = if index == 0 {
                ""
            } else {
                order_at(index - 1).unwrap_or("")
            };
            let order = order::between(low, order_at(index));
            (note_id, Payload { order, ..payload })
        };
        payload.schema = 1;
        self.write_block(block_id, &note_id, Some(payload)).await
    }

    pub async fn delete_block(&self, block_id: &str) -> Result<()> {
        let (note_id, hash) = {
            let state = self.state.borrow();
            match state.blocks.get(block_id) {
                Some(block) if block.payload.is_some() => (
                    block.envelope.note_id.clone(),
                    blob_hash(block.payload.as_ref()).map(str::to_string),
                ),
                _ => return Ok(()),
            }
        };
        self.write_block(block_id, &note_id, None).await?;
        self.forget_blobs(hash).await
    }

    pub async fn delete_note(&self, note_id: &str) -> Result<()> {
        let blocks: Vec<(String, Option<String>)> = {
            let state = self.state.borrow();
            state
                .blocks
                .values()
                .filter(|b| b.envelope.note_id == note_id && b.payload.is_some())
                .map(|b| {
                    (
                        b.envelope.block_id.clone(),
                        blob_hash(b.payload.as_ref()).map(str::to_string),
                    )
                })
                .collect()
        };
        for (block_id, hash) in blocks {
            self.write_block(&block_id, note_id, None).await?;
            self.forget_blobs(hash).await?;
        }
        Ok(())
    }

    // ---------------------------------------------------------- attachments

    /// Removes the local copies of blobs whose attachment block is gone.
    async fn forget_blobs(&self, hashes: impl IntoIterator<Item = String>) -> Result<()> {
        for hash in hashes {
            self.platform
                .file_remove(&upload_file(&hash))
                .await
                .map_err(CoreError::storage)?;
            self.platform
                .file_remove(&blob_file(&hash))
                .await
                .map_err(CoreError::storage)?;
        }
        Ok(())
    }

    /// Adds a file to a note, after the block `after` or at the top without
    /// it. The file is encrypted here with a key of its own; the next sync
    /// uploads it. `mime` decides how the app shows it (image, audio, video
    /// or a plain download).
    pub async fn add_attachment(
        &self,
        note_id: &str,
        after: Option<&str>,
        name: &str,
        mime: &str,
        data: &[u8],
    ) -> Result<BlockView> {
        if data.len() > MAX_ATTACHMENT_BYTES {
            return Err(CoreError::new(
                "too_large",
                "this file is too large to attach",
            ));
        }
        let name: String = name
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_NAME_CHARS)
            .collect();
        let mime = mime.trim().to_ascii_lowercase();
        let plain_mime = mime.len() <= 100
            && mime.split('/').count() == 2
            && mime
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"/.+-_".contains(&b));
        let mime = if plain_mime {
            mime
        } else {
            FALLBACK_MIME.to_string()
        };

        let mut key = [0u8; crypto::KEY_LEN];
        let mut prefix = [0u8; crypto::BLOB_PREFIX_LEN];
        self.platform
            .fill_random(&mut key)
            .map_err(|e| CoreError::new("entropy", e.0))?;
        self.platform
            .fill_random(&mut prefix)
            .map_err(|e| CoreError::new("entropy", e.0))?;
        let blob = crypto::seal_blob(&key, &prefix, data);
        let hash = crypto::sha256_hex(&blob);
        let mut attrs = BTreeMap::new();
        attrs.insert("hash".to_string(), hash.clone());
        attrs.insert("key".to_string(), B64.encode(key));
        attrs.insert("size".to_string(), data.len().to_string());
        attrs.insert("mime".to_string(), mime);
        key.zeroize();

        // The blob first: a block must never point to a file that is nowhere.
        self.platform
            .file_write(&blob_file(&hash), &blob)
            .await
            .map_err(CoreError::storage)?;
        self.platform
            .file_write(&upload_file(&hash), &[])
            .await
            .map_err(CoreError::storage)?;
        match self
            .insert(note_id, after, "attachment", &name, attrs)
            .await
        {
            Ok(block) => Ok(block),
            Err(error) => {
                self.forget_blobs([hash]).await?;
                Err(error)
            }
        }
    }

    /// The decrypted file of an attachment block. Fetched from the server the
    /// first time and kept (encrypted) on this device afterwards.
    pub async fn attachment(&self, block_id: &str) -> Result<Vec<u8>> {
        let (hash, mut key) = {
            let state = self.state.borrow();
            let payload = state.blocks.get(block_id).and_then(|b| b.payload.as_ref());
            let hash = blob_hash(payload)
                .ok_or_else(|| CoreError::new("not_found", "this is not an attachment"))?;
            let raw = payload
                .and_then(|p| p.attrs.get("key"))
                .and_then(|k| B64.decode(k).ok());
            let key: [u8; crypto::KEY_LEN] = raw
                .and_then(|k| k.as_slice().try_into().ok())
                .ok_or_else(|| CoreError::new("corrupt", "the attachment has no usable key"))?;
            (hash.to_string(), key)
        };
        let stored = self
            .platform
            .file_read(&blob_file(&hash))
            .await
            .map_err(CoreError::storage)?;
        let blob = match stored {
            Some(blob) => blob,
            None => {
                let (server_url, token) = self.session_endpoint()?;
                let path = format!("/v1/blobs/{hash}");
                let response = self
                    .send(&server_url, "GET", &path, Some(&token), None)
                    .await?;
                if response.status == 404 {
                    return Err(CoreError::new(
                        "not_uploaded",
                        "the device that added this file has not uploaded it yet",
                    ));
                }
                if response.status != 200 {
                    return Err(Self::failure(&response));
                }
                // The server is not trusted: only the bytes the block names.
                if crypto::sha256_hex(&response.body) != hash {
                    return Err(CoreError::new(
                        "corrupt",
                        "the server sent a different file",
                    ));
                }
                self.platform
                    .file_write(&blob_file(&hash), &response.body)
                    .await
                    .map_err(CoreError::storage)?;
                response.body
            }
        };
        let plain = crypto::open_blob(&key, &blob);
        key.zeroize();
        match plain {
            Some(plain) => Ok(plain),
            None => {
                // A damaged local copy; the next attempt fetches it again.
                self.platform
                    .file_remove(&blob_file(&hash))
                    .await
                    .map_err(CoreError::storage)?;
                Err(CoreError::new(
                    "corrupt",
                    "the attachment failed its integrity check",
                ))
            }
        }
    }

    /// Uploads attachments added on this device. Runs before blocks are
    /// pushed, so other devices never see a block whose file is missing.
    async fn upload_blobs(
        &self,
        server_url: &str,
        token: &str,
        report: &mut SyncReport,
    ) -> Result<()> {
        for marker in self
            .platform
            .file_list(UPLOAD_PREFIX)
            .await
            .map_err(CoreError::storage)?
        {
            let Some(hash) = marker.strip_prefix(UPLOAD_PREFIX) else {
                continue;
            };
            let path = format!("/v1/blobs/{hash}");
            let exists = self
                .send(server_url, "HEAD", &path, Some(token), None)
                .await?;
            let done = match exists.status {
                200 => true,
                404 => match self
                    .platform
                    .file_read(&blob_file(hash))
                    .await
                    .map_err(CoreError::storage)?
                {
                    // Deleted again before it was ever uploaded.
                    None => true,
                    Some(blob) => {
                        let body = Some(("application/octet-stream", blob));
                        let response = self
                            .send(server_url, "PUT", &path, Some(token), body)
                            .await?;
                        match response.status {
                            200 | 201 => true,
                            // Too large for this server or the account's
                            // space is used up: trying again will not help.
                            413 => {
                                report.rejected += 1;
                                true
                            }
                            _ => return Err(Self::failure(&response)),
                        }
                    }
                },
                _ => return Err(Self::failure(&exists)),
            };
            if done {
                self.platform
                    .file_remove(&marker)
                    .await
                    .map_err(CoreError::storage)?;
            }
        }
        Ok(())
    }

    // ----------------------------------------------------------------- sync

    async fn save_meta(&self) -> Result<()> {
        let meta = Meta {
            cursor: self.state.borrow().cursor,
        };
        let bytes =
            serde_json::to_vec(&meta).map_err(|e| CoreError::new("storage", e.to_string()))?;
        self.platform
            .file_write(META_FILE, &bytes)
            .await
            .map_err(CoreError::storage)
    }

    /// Uploads local changes, then downloads what other devices changed.
    /// Safe to call at any time; a second call while one runs returns `busy`.
    pub async fn sync(&self) -> Result<SyncReport> {
        if self.syncing.replace(true) {
            return Err(CoreError::new("busy", "a sync is already running"));
        }
        let _guard = SyncGuard(&self.syncing);
        let (server_url, token) = self.session_endpoint()?;
        let mut report = SyncReport::default();
        self.upload_blobs(&server_url, &token, &mut report).await?;
        self.push(&server_url, &token, &mut report).await?;
        self.pull(&server_url, &token, &mut report).await?;
        Ok(report)
    }

    async fn push(&self, server_url: &str, token: &str, report: &mut SyncReport) -> Result<()> {
        #[derive(Serialize)]
        struct Request<'a> {
            changes: &'a [Envelope],
        }
        // Every version is offered once per sync, so a block the server keeps
        // refusing cannot make this loop run forever.
        let mut offered: BTreeSet<(String, String)> = BTreeSet::new();
        loop {
            let batch: Vec<Envelope> = {
                let state = self.state.borrow();
                let mut bytes = 0;
                state
                    .blocks
                    .values()
                    .filter(|b| {
                        b.dirty
                            && !offered.contains(&(
                                b.envelope.block_id.clone(),
                                b.envelope.version.clone(),
                            ))
                    })
                    .take(PUSH_BATCH_BLOCKS)
                    .take_while(|b| {
                        bytes += b.envelope.ciphertext.len() + 256;
                        bytes <= PUSH_BATCH_BYTES || bytes == b.envelope.ciphertext.len() + 256
                    })
                    .map(|b| b.envelope.clone())
                    .collect()
            };
            if batch.is_empty() {
                return Ok(());
            }
            for envelope in &batch {
                offered.insert((envelope.block_id.clone(), envelope.version.clone()));
            }
            let response = self
                .call(
                    server_url,
                    "POST",
                    "/v1/changes",
                    Some(token),
                    Some(&Request { changes: &batch }),
                )
                .await?;
            let answer: PushResponse = serde_json::from_slice(&response.body)
                .map_err(|_| CoreError::protocol("unexpected answer to a push"))?;

            let mut writes = Vec::new();
            {
                let mut state = self.state.borrow_mut();
                for (sent, result) in batch.iter().zip(&answer.results) {
                    if result.block_id != sent.block_id {
                        return Err(CoreError::protocol("push results do not match the request"));
                    }
                    let settled = match result.status.as_str() {
                        // "stale": the server already has something newer,
                        // which the pull below brings in.
                        "accepted" | "duplicate" | "stale" => true,
                        "rejected" if result.reason == "clock_skew" => {
                            report.clock_skew = true;
                            false
                        }
                        "rejected" => {
                            report.rejected += 1;
                            true
                        }
                        _ => false,
                    };
                    if !settled {
                        continue;
                    }
                    if result.status == "accepted" {
                        report.pushed += 1;
                    }
                    // Only if the block was not edited again in the meantime.
                    if let Some(block) = state.blocks.get_mut(&sent.block_id) {
                        if block.dirty && block.envelope.version == sent.version {
                            block.dirty = false;
                            writes.push((block_file(&sent.block_id), stored_bytes(block)?));
                        }
                    }
                }
            }
            for (name, bytes) in writes {
                self.platform
                    .file_write(&name, &bytes)
                    .await
                    .map_err(CoreError::storage)?;
            }
        }
    }

    async fn pull(&self, server_url: &str, token: &str, report: &mut SyncReport) -> Result<()> {
        // During a full resync: every block the server still has.
        let mut seen: Option<BTreeSet<String>> = None;
        let mut changed: BTreeSet<String> = BTreeSet::new();
        loop {
            let cursor = self.state.borrow().cursor;
            let path = format!("/v1/changes?since={cursor}&limit={PULL_LIMIT}");
            let response = match self
                .call::<()>(server_url, "GET", &path, Some(token), None)
                .await
            {
                Ok(response) => response,
                Err(error) if error.code == "cursor_expired" && seen.is_none() => {
                    // This device was away for so long that the server has
                    // dropped deletion markers it would have needed.
                    report.full_resync = true;
                    seen = Some(BTreeSet::new());
                    self.state.borrow_mut().cursor = 0;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let page: PullResponse = serde_json::from_slice(&response.body)
                .map_err(|_| CoreError::protocol("unexpected answer to a pull"))?;
            if page.next_cursor < cursor || (page.has_more && page.next_cursor == cursor) {
                return Err(CoreError::protocol("the server's cursor does not advance"));
            }

            let mut writes = Vec::new();
            let mut dropped_blobs = Vec::new();
            {
                let mut state = self.state.borrow_mut();
                let state = &mut *state;
                let Some(session) = state.session.as_ref() else {
                    return Err(CoreError::not_signed_in());
                };
                for envelope in page.changes {
                    if let Some(seen) = seen.as_mut() {
                        seen.insert(envelope.block_id.clone());
                    }
                    let Ok(payload) = decode(&session.key, &envelope) else {
                        report.undecryptable += 1;
                        continue;
                    };
                    // Only authenticated versions move the clock.
                    state.clock.observe(&envelope.version);
                    let newer = match state.blocks.get_mut(&envelope.block_id) {
                        None => true,
                        Some(local) if local.envelope.version < envelope.version => true,
                        Some(local) => {
                            if local.envelope.version == envelope.version && local.dirty {
                                local.dirty = false;
                                writes.push((block_file(&envelope.block_id), stored_bytes(local)?));
                            }
                            false
                        }
                    };
                    if newer {
                        let block = Block {
                            envelope,
                            dirty: false,
                            payload,
                        };
                        writes.push((block_file(&block.envelope.block_id), stored_bytes(&block)?));
                        changed.insert(block.envelope.note_id.clone());
                        report.pulled += 1;
                        let new_hash = blob_hash(block.payload.as_ref()).map(str::to_string);
                        if let Some(old) =
                            state.blocks.insert(block.envelope.block_id.clone(), block)
                        {
                            if let Some(old_hash) = blob_hash(old.payload.as_ref()) {
                                if new_hash.as_deref() != Some(old_hash) {
                                    dropped_blobs.push(old_hash.to_string());
                                }
                            }
                        }
                    }
                }
                state.cursor = page.next_cursor;
            }
            for (name, bytes) in writes {
                self.platform
                    .file_write(&name, &bytes)
                    .await
                    .map_err(CoreError::storage)?;
            }
            self.forget_blobs(dropped_blobs).await?;
            self.save_meta().await?;
            if !page.has_more {
                break;
            }
        }

        if let Some(seen) = seen {
            // Whatever the server no longer has was deleted while this
            // device was away. Local changes not yet uploaded are kept.
            let gone: Vec<(String, String)> = {
                let state = self.state.borrow();
                state
                    .blocks
                    .values()
                    .filter(|b| !b.dirty && !seen.contains(&b.envelope.block_id))
                    .map(|b| (b.envelope.block_id.clone(), b.envelope.note_id.clone()))
                    .collect()
            };
            for (block_id, note_id) in gone {
                let removed = self.state.borrow_mut().blocks.remove(&block_id);
                let hash = removed
                    .as_ref()
                    .and_then(|b| blob_hash(b.payload.as_ref()))
                    .map(str::to_string);
                self.platform
                    .file_remove(&block_file(&block_id))
                    .await
                    .map_err(CoreError::storage)?;
                self.forget_blobs(hash).await?;
                changed.insert(note_id);
            }
        }
        report.changed_notes = changed.into_iter().collect();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_found_in_order_without_duplicates() {
        let mut links = Vec::new();
        links_in(
            "See [[Ryokan shortlist]] and [[ Budget ]], again [[ryokan SHORTLIST]].",
            &mut links,
        );
        links_in("[[]] and [[unclosed", &mut links);
        assert_eq!(links, ["Ryokan shortlist", "Budget"]);
    }

    #[test]
    fn a_recovery_kit_round_trips_through_its_qr_text() {
        let kit = RecoveryKit {
            server_url: "https://notes.example.com".into(),
            account_id: "0a8b1a33-9f12-4f3c-a0a8-f5973475201c".into(),
            phrase: ["abandon"; 23].join(" ") + " art",
        };
        let text = kit.qr_text();
        assert!(text.starts_with("NOTES-RECOVERY-KIT/1\nhttps://notes.example.com\n"));
        assert_eq!(RecoveryKit::from_qr_text(&text), Some(kit.clone()));
        // Scanners may add a trailing newline or CRs.
        assert_eq!(
            RecoveryKit::from_qr_text(&format!("{}\r\n", text.replace('\n', "\r\n"))),
            Some(kit.clone())
        );
        // Anything else is not a kit.
        assert_eq!(
            RecoveryKit::from_qr_text("https://notes.example.com/app/#join=x"),
            None
        );
        assert_eq!(RecoveryKit::from_qr_text(&text.replace("art", "")), None);
        assert_eq!(
            RecoveryKit::from_qr_text(&text.replace("0a8b1a33", "zzzz")),
            None
        );
        assert_eq!(RecoveryKit::from_qr_text(&format!("{text}\nmore")), None);
    }

    #[test]
    fn tags_are_trimmed_and_deduplicated() {
        let given: Vec<String> = ["#travel", " Travel ", "", "idea", "#"]
            .map(String::from)
            .to_vec();
        assert_eq!(normalize_tags(&given).unwrap(), ["travel", "idea"]);
        let control = ["bad\ttag".to_string()];
        assert!(normalize_tags(&control).is_err());
        let many: Vec<String> = (0..=MAX_TAGS).map(|i| format!("t{i}")).collect();
        assert!(normalize_tags(&many).is_err());
    }
}
