//! The Slint shell of the notes app: the window (`ui/*.slint`) and the view
//! logic that drives the shared core for it.
//!
//! The same shell runs on the desktop, on Android and on the embedded
//! device. Nothing here names a platform: an app builds its platform (the
//! HAL adapter) and hands it to [`run`]. Layer rules (design/architecture):
//! the shell calls only the core; the core reaches the outside world only
//! through the platform.
#![deny(unsafe_code)]

mod app;
mod art;
mod editor;
mod explain;
mod graph;
mod loopback;
mod model;
mod palette;
mod presence;
mod qr;
mod stream;
mod sync;
mod tasks;
#[cfg(test)]
mod tests;
mod workspace;

#[allow(clippy::all)]
mod ui {
    slint::include_modules!();
}

use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use notes_core::hal::Platform;
use slint::ComponentHandle;

/// What the app that builds the shell knows better than the shell.
pub struct ShellOptions {
    /// Prefilled on the welcome screen.
    pub server_url: String,
    /// Prefilled as the name of this device.
    pub device_name: String,
    /// A monospaced font installed on this system, for code blocks and the
    /// recovery words. (The serif for headings is built in.)
    pub mono_font: String,
    /// The local time zone's offset from UTC in minutes, for the times in
    /// the note list.
    pub utc_offset_minutes: i32,
    /// Opens a page in the system's browser: the identity provider's login
    /// page for a sign-in.
    pub open_url: UrlOpener,
}

/// Opens a page in the system's browser, or says why it could not.
#[cfg(feature = "sse")]
pub use stream::sse;
pub use stream::{event_of, EventStream, ServerEvent, ServerEventSink, SseParser};

pub type UrlOpener = Box<dyn Fn(&str) -> Result<(), String>>;

/// A file the user picked, read into memory.
pub struct PickedFile {
    pub name: String,
    pub data: Vec<u8>,
}

/// Lets the user pick files; resolves to none when they cancel. Runs on the
/// UI thread's executor, so the future must not need another runtime.
pub type FilePicker = Rc<dyn Fn() -> Pin<Box<dyn Future<Output = Vec<PickedFile>>>>>;

/// What a platform can offer beyond the core's ports, each optional; the
/// shell leaves out what is missing.
#[derive(Default)]
pub struct ShellExtras {
    /// Picks files to attach. Without it the attach button is off.
    pub pick_files: Option<FilePicker>,
    /// Saves a copy of an attachment where the user chooses. Without it the
    /// block menu offers no "Save a copy".
    pub save_file: Option<FileSaver>,
    /// The camera, for scanning QR codes (joining, a recovery kit). Without
    /// it the welcome screen offers pasting the link instead.
    pub camera: Option<Box<dyn Camera>>,
    /// The server's event stream: changes and other devices' carets arrive
    /// at once. Without it the shell polls.
    pub events: Option<Box<dyn EventStream>>,
}

/// One picture from the camera: its brightness (luma), one byte per pixel,
/// row after row.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub luma: Vec<u8>,
    /// The same picture in colour, three bytes (red, green, blue) a pixel,
    /// for the preview; empty when the camera gives brightness only.
    pub rgb: Vec<u8>,
    /// How far to turn the picture clockwise (0, 90, 180 or 270 degrees) to
    /// show it upright.
    pub rotation: u32,
    /// Whether to show the picture mirrored, as for a camera facing the
    /// user, so it moves the way they do. Codes are read either way.
    pub mirror: bool,
}

/// What a camera reports.
pub enum CameraEvent {
    Frame(Frame),
    /// The camera stopped and will send nothing more (no permission, taken
    /// by another app, unplugged).
    Failed(String),
}

/// Where a camera sends its frames. Called on a thread of the camera's.
pub type CameraSink = Box<dyn Fn(CameraEvent) + Send + 'static>;

/// The platform's camera. Only runs while the scanner is on screen.
pub trait Camera {
    /// Starts sending frames to `sink` (replacing an earlier sink). `Err`
    /// when it cannot start at all; later failures arrive as
    /// [`CameraEvent::Failed`].
    fn start(&self, sink: CameraSink) -> Result<(), String>;
    /// Stops the camera. Frames that were on their way may still arrive.
    fn stop(&self);
}

/// Asks where to save `name` and writes `data` there. `Ok(false)` when the
/// user cancelled.
pub type FileSaver =
    Rc<dyn Fn(String, Vec<u8>) -> Pin<Box<dyn Future<Output = Result<bool, String>>>>>;

/// Shows the window and runs until it is closed. The core's futures run on
/// Slint's event loop, on this thread.
pub fn run<P: Platform + 'static>(
    platform: P,
    options: ShellOptions,
) -> Result<(), slint::PlatformError> {
    run_with(platform, options, ShellExtras::default())
}

/// [`run`] with what the platform offers beyond the core's ports.
pub fn run_with<P: Platform + 'static>(
    platform: P,
    options: ShellOptions,
    extras: ShellExtras,
) -> Result<(), slint::PlatformError> {
    let window = ui::AppWindow::new()?;

    let art = art::load();
    let theme = window.global::<ui::Theme>();
    theme.set_banner_day(art.banner_day);
    theme.set_banner_night(art.banner_night);
    theme.set_icon(art.icon);
    theme.set_seal(art.seal);
    theme.set_empty_art(art.empty);
    theme.set_mono_font(options.mono_font.into());
    art::icons().install(&window.global::<ui::Icons>());

    let shell = window.global::<ui::Shell>();
    shell.set_default_server(options.server_url.into());
    shell.set_default_device(options.device_name.into());

    let open_url: app::OpenUrl = Rc::from(options.open_url);
    let app = app::App::new(
        &window,
        options.utc_offset_minutes,
        Rc::new(extras),
        Some(open_url),
    );
    app.start(platform);
    window.run()
}

/// Milliseconds since 1970, for "5 min ago".
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}
