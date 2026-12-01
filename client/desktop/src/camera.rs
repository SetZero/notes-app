//! The webcam, for scanning QR codes: colour frames from nokhwa (Media
//! Foundation on Windows, Video4Linux on Linux) on a thread of their own.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{
    ApiBackend, CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType,
};
use nokhwa::FormatDecoder;
use notes_shell::{Camera, CameraEvent, CameraSink, Frame};

/// The picture height to aim for: sharp enough for a code across the
/// room, small enough to read many times a second.
const WANTED_HEIGHT: u32 = 720;
/// Fewer frames a second than this make aiming at a code hard.
const MIN_FPS: u32 = 15;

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

/// Of the formats a camera offers, the one closest to 720p with a usable
/// frame rate (else the closest at any rate), the faster one on a tie.
fn best_format(formats: &[CameraFormat], decodable: &[FrameFormat]) -> Option<CameraFormat> {
    formats
        .iter()
        .filter(|f| decodable.contains(&f.format()))
        .min_by_key(|f| {
            (
                f.frame_rate() < MIN_FPS,
                f.resolution().height().abs_diff(WANTED_HEIGHT),
                std::cmp::Reverse(f.frame_rate()),
            )
        })
        .copied()
}

/// Opens the first camera and sends frames until `running` turns false.
fn capture(running: &AtomicBool, sink: &CameraSink) -> Result<(), String> {
    let mut camera = nokhwa::Camera::new(
        CameraIndex::Index(0),
        RequestedFormat::new::<RgbFormat>(RequestedFormatType::AbsoluteHighestFrameRate),
    )
    .map_err(|e| e.to_string())?;
    // nokhwa's own choices pick either tiny pictures or slow ones.
    if let Ok(formats) = camera.compatible_camera_formats() {
        if let Some(format) = best_format(&formats, RgbFormat::FORMATS) {
            let _ = camera.set_camera_requset(RequestedFormat::new::<RgbFormat>(
                RequestedFormatType::Exact(format),
            ));
        }
    }
    camera.open_stream().map_err(|e| e.to_string())?;
    while running.load(Ordering::Relaxed) {
        let buffer = camera.frame().map_err(|e| e.to_string())?;
        let image = buffer
            .decode_image::<RgbFormat>()
            .map_err(|e| e.to_string())?;
        let (width, height) = image.dimensions();
        let rgb = image.into_raw();
        let luma = rgb
            .chunks_exact(3)
            .map(|p| ((77 * p[0] as u32 + 150 * p[1] as u32 + 29 * p[2] as u32) >> 8) as u8)
            .collect();
        sink(CameraEvent::Frame(Frame {
            width,
            height,
            luma,
            rgb,
            rotation: 0,
            // A webcam faces the user.
            mirror: true,
        }));
    }
    let _ = camera.stop_stream();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nokhwa::utils::Resolution;

    #[test]
    fn the_format_is_720p_at_a_usable_rate() {
        let f = |w, h, format, fps| CameraFormat::new(Resolution::new(w, h), format, fps);
        let offered = [
            f(320, 240, FrameFormat::YUYV, 60),
            f(640, 480, FrameFormat::YUYV, 30),
            f(1280, 720, FrameFormat::YUYV, 10),
            f(1280, 720, FrameFormat::MJPEG, 30),
            f(1920, 1080, FrameFormat::MJPEG, 30),
        ];
        let decodable = [FrameFormat::YUYV, FrameFormat::MJPEG];
        assert_eq!(
            best_format(&offered, &decodable),
            Some(f(1280, 720, FrameFormat::MJPEG, 30))
        );
        // Without the fast 720p, the nearest usable one, not the slow one.
        assert_eq!(
            best_format(&offered[..3], &decodable),
            Some(f(640, 480, FrameFormat::YUYV, 30))
        );
        assert_eq!(best_format(&offered, &[FrameFormat::NV12]), None);
    }
}
