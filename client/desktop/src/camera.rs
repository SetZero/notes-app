//! The webcam, for scanning QR codes: frames from nokhwa (Media Foundation
//! on Windows, Video4Linux on Linux) on a thread of their own, handed to
//! the shell as brightness only.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use nokhwa::pixel_format::LumaFormat;
use nokhwa::utils::{ApiBackend, CameraIndex, RequestedFormat, RequestedFormatType};
use notes_shell::{Camera, CameraEvent, CameraSink, Frame};

pub struct Webcam {
    /// The run that is going on; set to false to end it.
    running: Mutex<Option<Arc<AtomicBool>>>,
}

impl Webcam {
    /// `None` when the system has no camera at all: then the app offers
    /// pasting a link instead of scanning.
    pub fn find() -> Option<Self> {
        let cameras = nokhwa::query(ApiBackend::Auto).ok()?;
        if cameras.is_empty() {
            return None;
        }
        Some(Self {
            running: Mutex::new(None),
        })
    }
}

impl Camera for Webcam {
    fn start(&self, sink: CameraSink) -> Result<(), String> {
        self.stop();
        let running = Arc::new(AtomicBool::new(true));
        *self.running.lock().map_err(|e| e.to_string())? = Some(running.clone());
        std::thread::Builder::new()
            .name("notes-camera".into())
            .spawn(move || {
                if let Err(error) = capture(&running, &sink) {
                    if running.load(Ordering::Relaxed) {
                        sink(CameraEvent::Failed(error));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn stop(&self) {
        if let Ok(mut running) = self.running.lock() {
            if let Some(running) = running.take() {
                running.store(false, Ordering::Relaxed);
            }
        }
    }
}

/// Opens the first camera and sends frames until `running` turns false.
fn capture(running: &AtomicBool, sink: &CameraSink) -> Result<(), String> {
    let format = RequestedFormat::new::<LumaFormat>(RequestedFormatType::AbsoluteHighestFrameRate);
    let mut camera =
        nokhwa::Camera::new(CameraIndex::Index(0), format).map_err(|e| e.to_string())?;
    camera.open_stream().map_err(|e| e.to_string())?;
    while running.load(Ordering::Relaxed) {
        let buffer = camera.frame().map_err(|e| e.to_string())?;
        let image = buffer
            .decode_image::<LumaFormat>()
            .map_err(|e| e.to_string())?;
        let (width, height) = image.dimensions();
        sink(CameraEvent::Frame(Frame {
            width,
            height,
            luma: image.into_raw(),
            rotation: 0,
        }));
    }
    let _ = camera.stop_stream();
    Ok(())
}
