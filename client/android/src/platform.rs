//! The Android HAL adapter: the six ports of the core on a phone.
//!
//! Each function forwards one call to the system or a library; any
//! decision belongs in the core.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use notes_core::hal::{
    Entropy, FileStore, HalError, HttpRequest, HttpResponse, HttpTransport, NetworkMonitor,
    SecureStore, TimeSource,
};

use crate::files::Files;
use crate::keystore::Keystore;

pub struct AndroidPlatform {
    files: Files,
    keystore: Keystore,
    http: reqwest::Client,
    /// reqwest needs tokio. The core's futures run on the UI thread, so each
    /// request runs here, on the runtime's own threads, and the core awaits
    /// its join handle (as on the desktop).
    runtime: tokio::runtime::Runtime,
}

fn hal_error(error: impl std::fmt::Display) -> HalError {
    HalError(error.to_string())
}

/// rustls with ring and Mozilla's root certificates. Certificates are always
/// verified; there is no way to switch that off here.
pub fn tls_config() -> Result<rustls::ClientConfig, HalError> {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(hal_error)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

impl AndroidPlatform {
    /// `data_dir` is the app's private storage; the encrypted blocks go
    /// below it.
    pub fn new(data_dir: PathBuf, keystore: Keystore) -> Result<Self, HalError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("notes-http")
            .enable_all()
            .build()
            .map_err(hal_error)?;
        let http = {
            let _context = runtime.enter();
            reqwest::Client::builder()
                // The HAL contract: verify certificates, never follow
                // redirects, no cookies (the feature is not compiled in).
                .use_preconfigured_tls(tls_config()?)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(15))
                .timeout(Duration::from_secs(120))
                .build()
                .map_err(hal_error)?
        };
        Ok(Self {
            files: Files::open(data_dir.join("store"))?,
            keystore,
            http,
            runtime,
        })
    }
}

impl HttpTransport for AndroidPlatform {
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

impl FileStore for AndroidPlatform {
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

impl SecureStore for AndroidPlatform {
    async fn secret_get(&self, name: &str) -> Result<Option<Vec<u8>>, HalError> {
        self.keystore.get(name)
    }
    async fn secret_put(&self, name: &str, data: &[u8]) -> Result<(), HalError> {
        self.keystore.put(name, data)
    }
    async fn secret_remove(&self, name: &str) -> Result<(), HalError> {
        self.keystore.remove(name)
    }
}

impl TimeSource for AndroidPlatform {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
    }
}

impl NetworkMonitor for AndroidPlatform {
    /// Reporting online lets the core try; a failed request then reads as
    /// "network", as on the desktop.
    fn is_online(&self) -> bool {
        true
    }
}

impl Entropy for AndroidPlatform {
    fn fill_random(&self, buffer: &mut [u8]) -> Result<(), HalError> {
        getrandom::fill(buffer).map_err(hal_error)
    }
}
