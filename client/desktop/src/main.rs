//! The notes app for Windows and Linux: builds the desktop platform and
//! starts the shared Slint shell on it.
//!
//! Environment (all optional):
//! * `NOTES_SERVER`: the server prefilled on the welcome screen.
//! * `NOTES_PROFILE`: a separate account and data directory, e.g. to run
//!   two copies side by side for trying out pairing.

// No console window behind the app in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]
// The MSVC linker reports that it wrote an import library, because a
// dependency exports symbols from the executable. Nothing to act on.
#![allow(linker_messages)]

mod camera;
mod files;
mod platform;

use std::process::ExitCode;

use std::rc::Rc;

use notes_shell::{FilePicker, FileSaver, PickedFile, ShellExtras, ShellOptions};
use platform::DesktopPlatform;

const DEFAULT_SERVER: &str = "https://notes.magical.rocks";
const APP_NAME: &str = "notes-app";

fn main() -> ExitCode {
    let profile = std::env::var("NOTES_PROFILE")
        .ok()
        .map(|p| p.trim().to_string())
        .filter(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        });

    let Some(dirs) = directories::ProjectDirs::from("", "", APP_NAME) else {
        eprintln!("notes: this system has no home directory to keep the notes in");
        return ExitCode::FAILURE;
    };
    let mut data_dir = dirs.data_dir().join("store");
    let mut secret_service = APP_NAME.to_string();
    if let Some(profile) = &profile {
        data_dir = dirs.data_dir().join(format!("store-{profile}"));
        secret_service = format!("{APP_NAME}-{profile}");
    }

    let platform = match DesktopPlatform::new(data_dir, secret_service) {
        Ok(platform) => platform,
        Err(error) => {
            eprintln!("notes: cannot start: {}", error.0);
            return ExitCode::FAILURE;
        }
    };

    let options = ShellOptions {
        server_url: std::env::var("NOTES_SERVER").unwrap_or_else(|_| DEFAULT_SERVER.into()),
        device_name: device_name(),
        mono_font: if cfg!(windows) {
            "Consolas"
        } else {
            "DejaVu Sans Mono"
        }
        .into(),
        utc_offset_minutes: chrono::Local::now().offset().local_minus_utc() / 60,
        open_url: Box::new(|url| webbrowser::open(url).map_err(|e| e.to_string())),
    };

    let extras = ShellExtras {
        pick_files: Some(file_picker()),
        save_file: Some(file_saver()),
        camera: camera::Webcam::find()
            .map(|webcam| Box::new(webcam) as Box<dyn notes_shell::Camera>),
        events: Some(Box::new(notes_shell::sse::ReqwestEvents::new(
            std::sync::Arc::new(|| {
                // Like the platform's client, but without an overall
                // timeout: the event stream stays open. The server sends a
                // keep-alive every 25 s, so a silent minute means it is gone.
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .connect_timeout(std::time::Duration::from_secs(15))
                    .read_timeout(std::time::Duration::from_secs(60))
                    .build()
                    .map_err(|e| e.to_string())
            }),
        ))),
    };

    match notes_shell::run_with(platform, options, extras) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("notes: the window could not be shown: {error}");
            ExitCode::FAILURE
        }
    }
}

/// A first guess for the device name, e.g. "Desktop on WORKSTATION".
fn device_name() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty());
    let system = if cfg!(windows) { "Windows" } else { "Linux" };
    match host {
        Some(host) => format!("{host} ({system})"),
        None => format!("{system} desktop"),
    }
}

/// The system's file dialog. Its future runs on the window's event loop;
/// rfd shows the dialog on a thread of its own.
fn file_picker() -> FilePicker {
    Rc::new(|| {
        Box::pin(async {
            let Some(handles) = rfd::AsyncFileDialog::new()
                .set_title("Attach files")
                .pick_files()
                .await
            else {
                return Vec::new();
            };
            let mut files = Vec::new();
            for handle in handles {
                files.push(PickedFile {
                    name: handle.file_name(),
                    data: handle.read().await,
                });
            }
            files
        })
    })
}

/// The system's save dialog, for a copy of an attachment.
fn file_saver() -> FileSaver {
    Rc::new(|name, data| {
        Box::pin(async move {
            let Some(handle) = rfd::AsyncFileDialog::new()
                .set_title("Save a copy")
                .set_file_name(&name)
                .save_file()
                .await
            else {
                return Ok(false);
            };
            handle.write(&data).await.map_err(|e| e.to_string())?;
            Ok(true)
        })
    })
}
