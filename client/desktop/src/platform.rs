//! The desktop HAL adapter: the six ports of the core for Windows and Linux.
//!
//! Each function forwards one call to the system or a library; any
//! decision belongs in the core.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use notes_core::hal::{
    Entropy, FileStore, HalError, HttpRequest, HttpResponse, HttpTransport, NetworkMonitor,
    SecureStore, TimeSource,
};

use crate::files::Files;

pub struct DesktopPlatform {
    files: Files,
    /// The entries in the system's secret store are named "<service>/<name>".
    secret_service: String,
    http: reqwest::Client,
    /// reqwest needs tokio. The core's futures run on the UI thread, so each
    /// request runs here, on the runtime's own threads, and the core awaits
    /// its join handle.
    runtime: tokio::runtime::Runtime,
}

fn hal_error(error: impl std::fmt::Display) -> HalError {
    HalError(error.to_string())
}

impl DesktopPlatform {
    /// `data_dir` holds the encrypted blocks; `secret_service` names this
    /// app (and profile) in the system's secret store.
    pub fn new(data_dir: PathBuf, secret_service: String) -> Result<Self, HalError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("notes-http")
            .enable_all()
            .build()
            .map_err(hal_error)?;
        let http = {
            let _context = runtime.enter();
            reqwest::Client::builder()
                // The HAL contract: verify certificates (rustls with the
                // system's roots), never follow redirects, no cookies (the
                // feature is not compiled in).
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(15))
                .timeout(Duration::from_secs(120))
                .build()
                .map_err(hal_error)?
        };
        Ok(Self {
            files: Files::open(data_dir)?,
            secret_service,
            http,
            runtime,
        })
    }

    fn secret(&self, name: &str) -> Result<keyring::Entry, HalError> {
        keyring::Entry::new(&self.secret_service, name).map_err(hal_error)
    }
}

impl HttpTransport for DesktopPlatform {
    async fn send(&self, request: HttpRequest) -> Result<HttpResponse, HalError> {
        let method = reqwest::Method::from_bytes(request.method.as_bytes()).map_err(hal_error)?;
        let mut outgoing = self.http.request(method, &request.url);
        for (name, value) in request.headers {
            outgoing = outgoing.header(name, value);
        }
        if let Some(body) = request.body {
            outgoing = outgoing.body(body);
        }
        let task = self.runtime.spawn(async move {
            let response = outgoing.send().await?;
            let status = response.status().as_u16();
            let headers = response
                .headers()
                .iter()
                .filter_map(|(name, value)| {
                    let value = value.to_str().ok()?;
                    Some((name.as_str().to_ascii_lowercase(), value.to_string()))
                })
                .collect();
            let body = response.bytes().await?.to_vec();
            Ok::<_, reqwest::Error>(HttpResponse {
                status,
                headers,
                body,
            })
        });
        task.await.map_err(hal_error)?.map_err(hal_error)
    }
}

impl FileStore for DesktopPlatform {
    async fn file_read(&self, name: &str) -> Result<Option<Vec<u8>>, HalError> {
        self.files.read(name)
    }
    async fn file_write(&self, name: &str, data: &[u8]) -> Result<(), HalError> {
        self.files.write(name, data)
    }
    async fn file_remove(&self, name: &str) -> Result<(), HalError> {
        self.files.remove(name)
    }
    async fn file_list(&self, prefix: &str) -> Result<Vec<String>, HalError> {
        self.files.list(prefix)
    }
}

impl SecureStore for DesktopPlatform {
    async fn secret_get(&self, name: &str) -> Result<Option<Vec<u8>>, HalError> {
        match self.secret(name)?.get_secret() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(hal_error(error)),
        }
    }
    async fn secret_put(&self, name: &str, data: &[u8]) -> Result<(), HalError> {
        self.secret(name)?.set_secret(data).map_err(hal_error)
    }
    async fn secret_remove(&self, name: &str) -> Result<(), HalError> {
        match self.secret(name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(hal_error(error)),
        }
    }
}

impl TimeSource for DesktopPlatform {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
    }
}

impl NetworkMonitor for DesktopPlatform {
    /// The desktop has no cheap, reliable "offline" signal. Reporting online
    /// lets the core try; a failed request then reads as "network".
    fn is_online(&self) -> bool {
        true
    }
}

impl Entropy for DesktopPlatform {
    fn fill_random(&self, buffer: &mut [u8]) -> Result<(), HalError> {
        getrandom::fill(buffer).map_err(hal_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notes_core::Core;

    /// The adapter against a real server: a new account, a note, a sync,
    /// the note again after reopening, devices, sign-out. Needs a running
    /// notes-syncd, so it only runs when asked for:
    ///
    /// ```sh
    /// NOTES_TEST_SERVER=http://127.0.0.1:8443 NOTES_TEST_INVITE=<code> cargo test -- --ignored
    /// ```
    #[test]
    #[ignore = "needs a running server (NOTES_TEST_SERVER, NOTES_TEST_INVITE)"]
    fn round_trip_with_a_server() {
        let server = std::env::var("NOTES_TEST_SERVER").expect("NOTES_TEST_SERVER");
        let invite = std::env::var("NOTES_TEST_INVITE").expect("NOTES_TEST_INVITE");
        let dir =
            std::env::temp_dir().join(format!("notes-desktop-server-test-{}", std::process::id()));
        let service = format!("notes-app-test-{}", std::process::id());
        // The core's futures are not Send; this thread drives them, while the
        // platform's own runtime does the HTTP.
        let local = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let open = || {
            let platform = DesktopPlatform::new(dir.clone(), service.clone()).unwrap();
            local.block_on(Core::open(platform)).unwrap()
        };

        let core = open();
        let note_id = local.block_on(async {
            assert!(!core.status().signed_in);
            let kit = core
                .create_account(&server, &invite, "Desktop test")
                .await
                .unwrap();
            assert_eq!(kit.phrase.split(' ').count(), 24);
            let note = core.create_note("Tests/Desktop").await.unwrap();
            core.set_title(&note.note_id, "Hello from the desktop")
                .await
                .unwrap();
            let first = note.blocks[0].block_id.clone();
            core.update_block(&first, "todo", "check the adapter", Default::default())
                .await
                .unwrap();
            core.set_tags(&note.note_id, &["desktop".to_string()])
                .await
                .unwrap();
            assert!(core.status().pending > 0);
            let report = core.sync().await.unwrap();
            assert!(report.pushed > 0);
            assert_eq!(core.status().pending, 0);
            note.note_id
        });
        drop(core);

        // Everything is still there after a restart: files and secret store.
        let core = open();
        local.block_on(async {
            assert!(core.status().signed_in);
            let note = core
                .get_note(&note_id)
                .expect("the note survives a restart");
            assert_eq!(note.title, "Hello from the desktop");
            assert_eq!(note.folder, "Tests/Desktop");
            assert_eq!(note.tags, ["desktop"]);
            assert_eq!(note.blocks[0].kind, "todo");
            assert_eq!(core.search("adapter"), std::slice::from_ref(&note_id));
            let devices = core.list_devices().await.unwrap();
            assert_eq!(devices.len(), 1);
            assert!(devices[0].current);
            core.sync().await.unwrap();
            core.sign_out(true).await.unwrap();
            assert!(!core.status().signed_in);
        });
        drop(core);
        let core = open();
        assert!(!core.status().signed_in);
        drop(core);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
