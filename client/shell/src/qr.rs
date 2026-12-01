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
/// Frames are read at most this large (the longer side): 720p as it is,
/// which keeps small or distant codes readable and the decoder quick.
const DECODE_SIDE: u32 = 1280;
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

/// A picture of `channels` bytes a pixel made at most `longest` pixels on
/// its longer side, each pixel the average of the block it stands for (a
/// sharper and calmer picture than taking every n-th pixel).
fn shrink(
    data: &[u8],
    width: u32,
    height: u32,
    channels: usize,
    longest: u32,
) -> (u32, u32, Vec<u8>) {
    let step = width.max(height).div_ceil(longest).max(1);
    if step == 1 {
        return (width, height, data.to_vec());
    }
    let (out_w, out_h) = (width / step, height / step);
    let (w, step) = (width as usize, step as usize);
    let mut out = Vec::with_capacity(out_w as usize * out_h as usize * channels);
    let mut sums = vec![0u32; channels];
    for oy in 0..out_h as usize {
        for ox in 0..out_w as usize {
            sums.fill(0);
            for y in oy * step..(oy + 1) * step {
                let row = (y * w + ox * step) * channels;
                for (i, &v) in data[row..row + step * channels].iter().enumerate() {
                    sums[i % channels] += v as u32;
                }
            }
            let n = (step * step) as u32;
            out.extend(sums.iter().map(|&sum| (sum / n) as u8));
        }
    }
    (out_w, out_h, out)
}

/// The first QR code rqrr finds in a greyscale picture.
fn read_code(width: u32, height: u32, luma: impl Fn(usize, usize) -> u8) -> Option<String> {
    let mut image =
        rqrr::PreparedImage::prepare_from_greyscale(width as usize, height as usize, luma);
    image
        .detect_grids()
        .into_iter()
        .find_map(|grid| grid.decode().ok().map(|(_, text)| text))
}

/// The text of a QR code in the frame, if there is one.
pub fn decode(frame: &Frame) -> Option<String> {
    if frame.width == 0
        || frame.height == 0
        || frame.luma.len() < (frame.width * frame.height) as usize
    {
        return None;
    }
    let (width, height, luma) = shrink(&frame.luma, frame.width, frame.height, 1, DECODE_SIDE);
    let w = width as usize;
    // Some webcams send the picture mirrored, and a mirrored code does not
    // read: then the picture is read flipped back.
    read_code(width, height, |x, y| luma[y * w + x])
        .or_else(|| read_code(width, height, |x, y| luma[y * w + (w - 1 - x)]))
}

/// The preview of a frame in colour when the camera gives it, mirrored if
/// asked, then turned upright (`rotation` degrees clockwise).
fn preview(frame: &Frame) -> SharedPixelBuffer<Rgba8Pixel> {
    let colour = frame.rgb.len() >= (frame.width * frame.height * 3) as usize;
    let (width, height, pixels) = if colour {
        shrink(&frame.rgb, frame.width, frame.height, 3, PREVIEW_SIDE)
    } else {
        shrink(&frame.luma, frame.width, frame.height, 1, PREVIEW_SIDE)
    };
    let channels = if colour { 3 } else { 1 };
    let quarter_turns = (frame.rotation / 90) % 4;
    let (out_w, out_h) = if quarter_turns % 2 == 1 {
        (height, width)
    } else {
        (width, height)
    };
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(out_w, out_h);
    let out = buffer.make_mut_slice();
    for y in 0..height {
        for x in 0..width {
            let i = (y * width + x) as usize * channels;
            let pixel = if colour {
                Rgba8Pixel::new(pixels[i], pixels[i + 1], pixels[i + 2], 255)
            } else {
                Rgba8Pixel::new(pixels[i], pixels[i], pixels[i], 255)
            };
            let x = if frame.mirror { width - 1 - x } else { x };
            let (nx, ny) = match quarter_turns {
                1 => (height - 1 - y, x),
                2 => (width - 1 - x, height - 1 - y),
                3 => (y, width - 1 - x),
                _ => (x, y),
            };
            out[(ny * out_w + nx) as usize] = pixel;
        }
    }
    buffer
}

enum Message {
    Preview(SharedPixelBuffer<Rgba8Pixel>),
    Found(String),
    Failed(String),
}

/// What a scan is for: joining by pairing, or a recovery kit. Says whether
/// the code was the right one; if not, the scanner goes on looking.
type Found = Box<dyn Fn(&str, String) -> bool>;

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
        found: impl Fn(&str, String) -> bool + 'static,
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
                    if (self.found)(&purpose, text) {
                        self.stop();
                        return;
                    }
                    // A code, but not the right kind: the camera stays on
                    // for the right one, and the problem shows meanwhile.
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
    // The last code read: one held in front of the camera is reported once.
    let last = std::sync::Mutex::new(None::<String>);
    Box::new(move |event| {
        if done.load(Ordering::Relaxed) {
            return;
        }
        match event {
            CameraEvent::Frame(frame) => {
                let _ = sender.send(Message::Preview(preview(&frame)));
                if let Some(text) = decode(&frame) {
                    let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
                    if last.as_deref() != Some(text.as_str()) {
                        *last = Some(text.clone());
                        let _ = sender.send(Message::Found(text));
                    }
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
        rgb: Vec::new(),
        rotation,
        mirror: false,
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
            rgb: Vec::new(),
            rotation: 0,
            mirror: false,
        };
        assert_eq!(decode(&blank), None);
        assert_eq!(
            decode(&Frame {
                width: 10,
                height: 10,
                luma: vec![],
                rgb: Vec::new(),
                rotation: 0,
                mirror: false,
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
            rgb: Vec::new(),
            rotation: 90,
            mirror: false,
        };
        let turned = preview(&frame);
        assert_eq!((turned.width(), turned.height()), (2, 4));
        // The first row of a frame turned clockwise is its first column, bottom up.
        let first_row: Vec<u8> = turned.as_slice()[..2].iter().map(|p| p.r).collect();
        assert_eq!(first_row, [4, 0]);
    }

    #[test]
    fn previews_are_in_colour_and_mirrored_when_asked() {
        // Two pixels: red, then blue.
        let frame = Frame {
            width: 2,
            height: 1,
            luma: vec![76, 29],
            rgb: vec![255, 0, 0, 0, 0, 255],
            rotation: 0,
            mirror: true,
        };
        let shown = preview(&frame);
        let pixels: Vec<(u8, u8, u8)> = shown.as_slice().iter().map(|p| (p.r, p.g, p.b)).collect();
        assert_eq!(pixels, [(0, 0, 255), (255, 0, 0)]);
    }

    #[test]
    fn mirrored_codes_are_read_too() {
        let link = "https://notes.example.org/app/#join=abc_DEF-123";
        let mut frame = frame_with(link, 1280, 720, 0);
        for row in frame.luma.chunks_exact_mut(1280) {
            row.reverse();
        }
        assert_eq!(decode(&frame).as_deref(), Some(link));
    }

    #[test]
    fn shrinking_averages_blocks() {
        // A 4x2 RGB picture made 2x1: each pixel the mean of a 2x2 block.
        let data = [
            0, 0, 0, 100, 100, 100, 10, 20, 30, 10, 20, 30, //
            100, 100, 100, 0, 0, 0, 10, 20, 30, 10, 20, 30,
        ];
        assert_eq!(
            shrink(&data, 4, 2, 3, 2),
            (2, 1, vec![50, 50, 50, 10, 20, 30])
        );
    }
}
