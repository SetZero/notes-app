//! QR codes both ways: drawn for the screen (pairing link, recovery kit)
//! and read from camera frames (join by QR code, scan a recovery kit).
//!
//! Reading runs on the camera's thread; what it finds reaches the window
//! through a channel that a timer on the window's thread empties, so the
//! platform's camera never touches the window.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};

use crate::ui::{AppWindow, Shell};
use crate::{CameraEvent, Frame, ShellExtras};

/// How many modules of white surround the code; scanners need four.
const QUIET: i32 = 4;
/// Frames are read at most this large (the longer side), which keeps the
/// decoder fast on a phone and is plenty for a code that fills a screen.
const DECODE_SIDE: u32 = 800;
/// The preview is shown at most this large.
const PREVIEW_SIDE: u32 = 480;
const POLL: Duration = Duration::from_millis(40);

/// `text` as a QR code: dark on white whatever the theme, as cameras
/// expect, with the quiet zone, `scale` pixels per module.
pub fn qr_luma(text: &str, scale: u32) -> Option<(u32, Vec<u8>)> {
    use qrcodegen::{QrCode, QrCodeEcc};
    let code = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
    let modules = (code.size() + 2 * QUIET) as u32;
    let side = modules * scale;
    let mut luma = vec![255u8; (side * side) as usize];
    for y in 0..side {
        for x in 0..side {
            let dark = code.get_module((x / scale) as i32 - QUIET, (y / scale) as i32 - QUIET);
            if dark {
                luma[(y * side + x) as usize] = 0;
            }
        }
    }
    Some((side, luma))
}

/// A QR code as an image for the window.
pub fn qr_image(text: &str) -> Image {
    match qr_luma(text, 8) {
        Some((side, luma)) => Image::from_rgba8(grey_to_rgba(side, side, &luma)),
        None => Image::default(),
    }
}

fn grey_to_rgba(width: u32, height: u32, luma: &[u8]) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width, height);
    for (pixel, &v) in buffer.make_mut_slice().iter_mut().zip(luma) {
        *pixel = Rgba8Pixel::new(v, v, v, 255);
    }
    buffer
}

/// Every `step`-th pixel in both directions: a frame made smaller.
fn shrink(frame: &Frame, longest: u32) -> (u32, u32, Vec<u8>) {
    let step = frame.width.max(frame.height).div_ceil(longest).max(1);
    let (width, height) = (frame.width / step, frame.height / step);
    let mut out = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        let row = (y * step * frame.width) as usize;
        for x in 0..width {
            out.push(
                frame
                    .luma
                    .get(row + (x * step) as usize)
                    .copied()
                    .unwrap_or(0),
            );
        }
    }
    (width, height, out)
}

/// The text of a QR code in the frame, if there is one.
pub fn decode(frame: &Frame) -> Option<String> {
    if frame.width == 0
        || frame.height == 0
        || frame.luma.len() < (frame.width * frame.height) as usize
    {
        return None;
    }
    let (width, height, luma) = shrink(frame, DECODE_SIDE);
    let mut image =
        rqrr::PreparedImage::prepare_from_greyscale(width as usize, height as usize, |x, y| {
            luma[y * width as usize + x]
        });
    image
        .detect_grids()
        .into_iter()
        .find_map(|grid| grid.decode().ok().map(|(_, text)| text))
}

/// The preview of a frame, turned upright (`rotation` degrees clockwise).
fn preview(frame: &Frame) -> SharedPixelBuffer<Rgba8Pixel> {
    let (width, height, luma) = shrink(frame, PREVIEW_SIDE);
    let quarter_turns = (frame.rotation / 90) % 4;
    let (out_w, out_h) = if quarter_turns % 2 == 1 {
        (height, width)
    } else {
        (width, height)
    };
    let mut rotated = vec![0u8; (out_w * out_h) as usize];
    for y in 0..height {
        for x in 0..width {
            let (nx, ny) = match quarter_turns {
                1 => (height - 1 - y, x),
                2 => (width - 1 - x, height - 1 - y),
                3 => (y, width - 1 - x),
                _ => (x, y),
            };
            rotated[(ny * out_w + nx) as usize] = luma[(y * width + x) as usize];
        }
    }
    grey_to_rgba(out_w, out_h, &rotated)
}

enum Message {
    Preview(SharedPixelBuffer<Rgba8Pixel>),
    Found(String),
    Failed(String),
}

/// What a scan is for: joining by pairing, or a recovery kit.
type Found = Box<dyn Fn(&str, String)>;

/// The scanner on the welcome screen: starts the platform's camera, shows
/// its frames, and hands the first QR code it reads to `found`.
pub struct Scanner {
    ui: slint::Weak<AppWindow>,
    me: Weak<Self>,
    extras: Rc<ShellExtras>,
    receiver: RefCell<Option<Receiver<Message>>>,
    /// Tells the camera thread to stop decoding (the camera may keep sending).
    done: RefCell<Option<Arc<AtomicBool>>>,
    purpose: RefCell<String>,
    timer: Timer,
    found: Found,
    /// False once the camera failed to start: then pasting is the way.
    usable: std::cell::Cell<bool>,
}

impl Scanner {
    pub fn new(
        ui: slint::Weak<AppWindow>,
        extras: Rc<ShellExtras>,
        found: impl Fn(&str, String) + 'static,
    ) -> Rc<Self> {
        let scanner = Rc::new_cyclic(|me| Self {
            ui,
            me: me.clone(),
            extras,
            receiver: RefCell::new(None),
            done: RefCell::new(None),
            purpose: RefCell::new(String::new()),
            timer: Timer::default(),
            found: Box::new(found),
            usable: std::cell::Cell::new(true),
        });
        scanner.show(false, "");
        scanner
    }

    pub fn has_camera(&self) -> bool {
        self.extras.camera.is_some() && self.usable.get()
    }

    /// Starts reading QR codes for `purpose` ("join" or "kit").
    pub fn start(&self, purpose: &str) {
        self.stop();
        let Some(camera) = self.extras.camera.as_ref() else {
            self.show(false, "This device has no camera the app can use.");
            return;
        };
        let (sender, receiver) = channel();
        let done = Arc::new(AtomicBool::new(false));
        *self.purpose.borrow_mut() = purpose.to_string();
        *self.receiver.borrow_mut() = Some(receiver);
        *self.done.borrow_mut() = Some(done.clone());
        if let Err(error) = camera.start(sink(sender, done)) {
            self.stop();
            self.usable.set(false);
            self.show(false, &format!("The camera could not start ({error})."));
            return;
        }
        self.show(true, "");
        let me = self.me.clone();
        self.timer.start(TimerMode::Repeated, POLL, move || {
            if let Some(me) = me.upgrade() {
                me.poll();
            }
        });
    }

    /// Stops the camera (leaving the scanner, a code found).
    pub fn stop(&self) {
        self.timer.stop();
        if let Some(done) = self.done.borrow_mut().take() {
            done.store(true, Ordering::Relaxed);
            if let Some(camera) = self.extras.camera.as_ref() {
                camera.stop();
            }
        }
        self.receiver.borrow_mut().take();
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_scanning(false);
            shell.set_scanner_preview(Image::default());
        }
    }

    fn poll(&self) {
        let messages: Vec<Message> = match self.receiver.borrow().as_ref() {
            Some(receiver) => receiver.try_iter().collect(),
            None => return,
        };
        for message in messages {
            match message {
                Message::Preview(buffer) => {
                    if let Some(ui) = self.ui.upgrade() {
                        ui.global::<Shell>()
                            .set_scanner_preview(Image::from_rgba8(buffer));
                    }
                }
                Message::Found(text) => {
                    let purpose = self.purpose.borrow().clone();
                    self.stop();
                    (self.found)(&purpose, text);
                    return;
                }
                Message::Failed(error) => {
                    self.stop();
                    self.show(false, &format!("The camera stopped ({error})."));
                    return;
                }
            }
        }
    }

    fn show(&self, scanning: bool, problem: &str) {
        if let Some(ui) = self.ui.upgrade() {
            let shell = ui.global::<Shell>();
            shell.set_scanning(scanning);
            shell.set_scanner_problem(problem.into());
            shell.set_has_camera(self.has_camera());
        }
    }
}

/// What the platform's camera calls with each frame, on its own thread.
fn sink(sender: Sender<Message>, done: Arc<AtomicBool>) -> crate::CameraSink {
    Box::new(move |event| {
        if done.load(Ordering::Relaxed) {
            return;
        }
        match event {
            CameraEvent::Frame(frame) => {
                if let Some(text) = decode(&frame) {
                    done.store(true, Ordering::Relaxed);
                    let _ = sender.send(Message::Found(text));
                } else {
                    let _ = sender.send(Message::Preview(preview(&frame)));
                }
            }
            CameraEvent::Failed(error) => {
                done.store(true, Ordering::Relaxed);
                let _ = sender.send(Message::Failed(error));
            }
        }
    })
}

/// A camera picture of a code, for tests: the code somewhere in a grey frame.
#[cfg(test)]
pub fn frame_with(text: &str, width: u32, height: u32, rotation: u32) -> Frame {
    let (side, code) = qr_luma(text, 6).unwrap();
    let mut luma = vec![128u8; (width * height) as usize];
    let (left, top) = ((width - side) / 3, (height - side) / 2);
    for y in 0..side {
        for x in 0..side {
            luma[((top + y) * width + left + x) as usize] = code[(y * side + x) as usize];
        }
    }
    Frame {
        width,
        height,
        luma,
        rotation,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_read_back() {
        let link = "https://notes.example.org/app/#join=abc_DEF-123";
        assert_eq!(
            decode(&frame_with(link, 1280, 720, 90)).as_deref(),
            Some(link)
        );
        let blank = Frame {
            width: 640,
            height: 480,
            luma: vec![200; 640 * 480],
            rotation: 0,
        };
        assert_eq!(decode(&blank), None);
        assert_eq!(
            decode(&Frame {
                width: 10,
                height: 10,
                luma: vec![],
                rotation: 0
            }),
            None
        );
    }

    #[test]
    fn previews_are_turned_upright() {
        let frame = Frame {
            width: 4,
            height: 2,
            luma: vec![0, 1, 2, 3, 4, 5, 6, 7],
            rotation: 90,
        };
        let turned = preview(&frame);
        assert_eq!((turned.width(), turned.height()), (2, 4));
        // The first row of a frame turned clockwise is its first column, bottom up.
        let first_row: Vec<u8> = turned.as_slice()[..2].iter().map(|p| p.r).collect();
        assert_eq!(first_row, [4, 0]);
    }
}
