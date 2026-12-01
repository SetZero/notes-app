use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use notes_syncd::config::{Config, TlsConfig};
use notes_syncd::{admin, api, gc, AppState, BoxError};

/// TLS 1.3 only, with the `ring` crypto provider.
fn tls_config(tls: &TlsConfig) -> Result<rustls::ServerConfig, BoxError> {
    fn open(path: &Path) -> Result<std::io::BufReader<std::fs::File>, BoxError> {
        let file = std::fs::File::open(path)
            .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        Ok(std::io::BufReader::new(file))
    }
    let certs = rustls_pemfile::certs(&mut open(&tls.cert)?).collect::<Result<Vec<_>, _>>()?;
    if certs.is_empty() {
        return Err(format!("no certificate found in {}", tls.cert.display()).into());
    }
    let key = rustls_pemfile::private_key(&mut open(&tls.key)?)?
        .ok_or_else(|| format!("no private key found in {}", tls.key.display()))?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(certs, key)?;
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    Ok(config)
}

const USAGE: &str = "usage: notes-syncd [config.toml]\n       \
    notes-syncd accounts [config.toml]\n       \
    notes-syncd delete-account <account-id> [config.toml]\n\
    The config path can also come from NOTES_SYNCD_CONFIG.";

enum Command {
    Serve,
    Accounts,
    DeleteAccount(String),
}

async fn run() -> Result<(), BoxError> {
    let mut args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let command = match args.first().and_then(|a| a.to_str()) {
        Some("accounts") => {
            args.remove(0);
            Command::Accounts
        }
        Some("delete-account") => {
            args.remove(0);
            if args.is_empty() {
                return Err(USAGE.into());
            }
            let id = args.remove(0).into_string().map_err(|_| USAGE)?;
            Command::DeleteAccount(id)
        }
        Some("-h" | "--help" | "help") => {
            println!("{USAGE}");
            return Ok(());
        }
        _ => Command::Serve,
    };
    let path = args
        .into_iter()
        .next()
        .or_else(|| std::env::var_os("NOTES_SYNCD_CONFIG"))
        .map(PathBuf::from)
        .ok_or(USAGE)?;
    let config = Config::load(&path)?;

    match command {
        Command::Serve => {}
        Command::Accounts => {
            let state = AppState::new(config).await?;
            print!("{}", admin::accounts(&state).await?);
            return Ok(());
        }
        Command::DeleteAccount(id) => {
            let state = AppState::new(config).await?;
            println!("{}", admin::delete_account(&state, &id).await?);
            return Ok(());
        }
    }
    let listen = config.server.listen;
    let tls = config.tls.clone();

    let state = AppState::new(config).await?;
    gc::spawn(state.clone());
    let app = api::router(state).into_make_service_with_connect_info::<SocketAddr>();

    let handle = axum_server::Handle::new();
    let shutdown = handle.clone();
    tokio::spawn(async move {
        // Ctrl-C when run by hand, SIGTERM when stopped by systemd or Kubernetes.
        #[cfg(unix)]
        {
            let mut term =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .expect("cannot install the SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("shutting down");
        shutdown.graceful_shutdown(Some(std::time::Duration::from_secs(10)));
    });

    match tls {
        Some(tls) => {
            let rustls_config =
                axum_server::tls_rustls::RustlsConfig::from_config(Arc::new(tls_config(&tls)?));
            tracing::info!(%listen, "listening with TLS 1.3");
            axum_server::bind_rustls(listen, rustls_config)
                .handle(handle)
                .serve(app)
                .await?;
        }
        None => {
            tracing::warn!(%listen, "listening WITHOUT TLS: only safe on loopback or behind a TLS-terminating proxy");
            axum_server::bind(listen).handle(handle).serve(app).await?;
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt().init();
    if let Err(e) = run().await {
        eprintln!("notes-syncd: {e}");
        std::process::exit(1);
    }
}
