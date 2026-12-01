//! The notes app for Android: builds the Android platform and starts the
//! shared Slint shell on it.
//!
//! Android loads this library through NativeActivity and calls
//! [`android_main`]. Everything else is in the shell and the core.

#![deny(unsafe_code)]

// Compiled everywhere so its test runs on the host; only Android links it in use.
#[cfg(target_os = "android")]
mod browser;
#[cfg(target_os = "android")]
mod camera;
#[allow(dead_code)]
mod cxx_shim;
#[cfg(target_os = "android")]
mod keystore;
#[cfg(target_os = "android")]
mod platform;

/// The FileStore of the desktop adapter: plain files with encoded names in a
/// directory. Nothing in it is specific to the desktop, and sharing the file
/// keeps the two adapters from drifting apart.
#[path = "../../desktop/src/files.rs"]
#[allow(dead_code)]
mod files;

#[cfg(target_os = "android")]
pub use app::android_main;

#[cfg(target_os = "android")]
mod app {
    use notes_shell::ShellOptions;
    use slint::android::AndroidApp;

    use crate::browser::Browser;
    use crate::camera::AndroidCamera;
    use crate::keystore::Keystore;
    use crate::platform::AndroidPlatform;

    const DEFAULT_SERVER: &str = "https://notes.magical.rocks";

    // NativeActivity finds the app by this exported name.
    #[allow(unsafe_code)]
    #[unsafe(no_mangle)]
    pub fn android_main(app: AndroidApp) {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("notes"),
        );
        std::panic::set_hook(Box::new(|info| log::error!("panic: {info}")));

        let keystore = match Keystore::new(&app) {
            Ok(keystore) => keystore,
            Err(error) => {
                log::error!("cannot reach the Android Keystore: {}", error.0);
                return;
            }
        };
        let device_name = keystore.device_model().map_or_else(
            || "Android phone".to_string(),
            |model| format!("{model} (Android)"),
        );
        let platform = match AndroidPlatform::new(keystore.no_backup_dir(), keystore) {
            Ok(platform) => platform,
            Err(error) => {
                log::error!("cannot start: {}", error.0);
                return;
            }
        };

        // For the sign-in at Keycloak, which the shell opens in the browser.
        let browser = match Browser::new(&app) {
            Ok(browser) => browser,
            Err(error) => {
                log::error!("cannot reach the Java VM: {error}");
                return;
            }
        };

        // For scanning QR codes; without it the app offers pasting a link.
        let camera = match AndroidCamera::new(&app) {
            Ok(camera) => Some(Box::new(camera) as Box<dyn notes_shell::Camera>),
            Err(error) => {
                log::warn!("no camera: {error}");
                None
            }
        };

        if let Err(error) = slint::android::init(app) {
            log::error!("Slint could not start on Android: {error}");
            return;
        }
        let options = ShellOptions {
            server_url: DEFAULT_SERVER.into(),
            device_name,
            // A monospaced font every Android has; the serif is built into the shell.
            mono_font: "Droid Sans Mono".into(),
            utc_offset_minutes: chrono::Local::now().offset().local_minus_utc() / 60,
            open_url: Box::new(move |url| browser.open_url(url)),
        };
        let extras = notes_shell::ShellExtras {
            camera,
            events: Some(Box::new(notes_shell::sse::ReqwestEvents::new(
                std::sync::Arc::new(|| {
                    // Like the platform's client, but without an overall
                    // timeout: the event stream stays open. The server sends
                    // a keep-alive every 25 s, so a silent minute means it
                    // is gone.
                    reqwest::Client::builder()
                        .use_preconfigured_tls(crate::platform::tls_config().map_err(|e| e.0)?)
                        .redirect(reqwest::redirect::Policy::none())
                        .connect_timeout(std::time::Duration::from_secs(15))
                        .read_timeout(std::time::Duration::from_secs(60))
                        .build()
                        .map_err(|e| e.to_string())
                }),
            ))),
            ..Default::default()
        };
        if let Err(error) = notes_shell::run_with(platform, options, extras) {
            log::error!("the window could not be shown: {error}");
        }
    }
}
