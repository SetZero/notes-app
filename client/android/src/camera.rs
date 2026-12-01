//! The back camera, for scanning QR codes: the NDK camera (camera2ndk)
//! writing YUV frames into an AImageReader, which the shell gets as
//! brightness (for reading codes) and colour (for the preview). The CAMERA permission is asked for at runtime the
//! first time the scanner opens.
//!
//! Everything here is a thin layer over C APIs, so it is unsafe code in one
//! place; the shell only sees [`notes_shell::Camera`].
#![allow(unsafe_code)]

use std::ffi::{c_int, c_void, CStr};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use jni::objects::{JObject, JValue};
use jni::sys::jobject;
use jni::JavaVM;
use ndk_sys as ndk;
use notes_shell::{Camera, CameraEvent, CameraSink, Frame};
use slint::android::AndroidApp;

// The NDK camera library; ndk-sys declares its functions but links only
// the libraries behind its features.
#[link(name = "camera2ndk")]
extern "C" {}

const PERMISSION: &str = "android.permission.CAMERA";
const WIDTH: i32 = 1280;
const HEIGHT: i32 = 720;

pub struct AndroidCamera {
    vm: JavaVM,
    /// NativeActivity's own object; valid as long as the activity.
    activity: jobject,
    /// The current run; set to false to end it.
    running: Mutex<Option<Arc<AtomicBool>>>,
    session: Arc<Mutex<Option<Session>>>,
}

// The raw activity pointer is only used through JNI, which may be called
// from any attached thread.
unsafe impl Send for AndroidCamera {}
unsafe impl Sync for AndroidCamera {}

impl AndroidCamera {
    pub fn new(app: &AndroidApp) -> Result<Self, String> {
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }
            .map_err(|e| format!("the Java VM: {e}"))?;
        Ok(Self {
            vm,
            activity: app.activity_as_ptr() as jobject,
            running: Mutex::new(None),
            session: Arc::new(Mutex::new(None)),
        })
    }

    /// Whether the app may use the camera; asks once if `ask`.
    fn permission(&self, ask: bool) -> Result<bool, String> {
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|e| format!("attaching to the Java VM: {e}"))?;
        let activity = unsafe { JObject::from_raw(self.activity) };
        let result = (|| -> jni::errors::Result<bool> {
            let name = env.new_string(PERMISSION)?;
            let state = env
                .call_method(
                    &activity,
                    "checkSelfPermission",
                    "(Ljava/lang/String;)I",
                    &[JValue::Object(&name)],
                )?
                .i()?;
            // PackageManager.PERMISSION_GRANTED
            if state == 0 {
                return Ok(true);
            }
            if ask {
                let names = env.new_object_array(1, "java/lang/String", &name)?;
                env.call_method(
                    &activity,
                    "requestPermissions",
                    "([Ljava/lang/String;I)V",
                    &[JValue::Object(&names), JValue::Int(1)],
                )?;
            }
            Ok(false)
        })();
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        // `activity` borrows NativeActivity's object; going out of scope frees nothing.
        result.map_err(|e| format!("asking for the camera: {e}"))
    }
}

impl Camera for AndroidCamera {
    fn start(&self, sink: CameraSink) -> Result<(), String> {
        self.stop();
        let running = Arc::new(AtomicBool::new(true));
        *self.running.lock().map_err(|e| e.to_string())? = Some(running.clone());
        // The permission dialog and opening the camera take a while; the
        // window goes on meanwhile.
        let this = CameraRef(self as *const AndroidCamera);
        let session = self.session.clone();
        // Shared by this thread (to report a failure) and the image listener.
        let sink = Arc::new(Mutex::new(sink));
        std::thread::Builder::new()
            .name("notes-camera".into())
            .spawn(move || {
                let camera = this.get();
                let result = (|| -> Result<(), String> {
                    // Waits for the permission as long as the scanner is on
                    // screen: the answer may come from the dialog or, much
                    // later, from the system settings.
                    if !camera.permission(true)? {
                        loop {
                            std::thread::sleep(Duration::from_millis(300));
                            if !running.load(Ordering::Relaxed) {
                                return Ok(());
                            }
                            if camera.permission(false)? {
                                break;
                            }
                        }
                    }
                    let listener = Box::new(Listener {
                        sink: sink.clone(),
                        running: running.clone(),
                        rotation: 0,
                    });
                    let opened = unsafe { Session::open(listener)? };
                    let mut slot = session.lock().map_err(|e| e.to_string())?;
                    if running.load(Ordering::Relaxed) {
                        *slot = Some(opened);
                    }
                    // Stopped while opening: `opened` closes here.
                    Ok(())
                })();
                if let Err(error) = result {
                    if running.load(Ordering::Relaxed) {
                        if let Ok(sink) = sink.lock() {
                            sink(CameraEvent::Failed(error));
                        }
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
        if let Ok(mut session) = self.session.lock() {
            session.take();
        }
    }
}

/// The camera lives as long as the app (it is part of the shell's extras).
struct CameraRef(*const AndroidCamera);
unsafe impl Send for CameraRef {}

impl CameraRef {
    fn get(&self) -> &AndroidCamera {
        unsafe { &*self.0 }
    }
}

/// What the image listener calls: the shell's sink while the run lasts.
struct Listener {
    sink: Arc<Mutex<CameraSink>>,
    running: Arc<AtomicBool>,
    rotation: u32,
}

/// One open camera with its reader and capture session.
struct Session {
    manager: *mut ndk::ACameraManager,
    device: *mut ndk::ACameraDevice,
    reader: *mut ndk::AImageReader,
    container: *mut ndk::ACaptureSessionOutputContainer,
    output: *mut ndk::ACaptureSessionOutput,
    target: *mut ndk::ACameraOutputTarget,
    request: *mut ndk::ACaptureRequest,
    session: *mut ndk::ACameraCaptureSession,
    listener: *mut Listener,
    /// Kept alive while the reader may call it.
    _image_listener: Box<ndk::AImageReader_ImageListener>,
    _device_callbacks: Box<ndk::ACameraDevice_StateCallbacks>,
    _session_callbacks: Box<ndk::ACameraCaptureSession_stateCallbacks>,
}

unsafe impl Send for Session {}

fn check(status: ndk::camera_status_t, what: &str) -> Result<(), String> {
    if status.0 == 0 {
        Ok(())
    } else {
        Err(format!("{what} failed ({})", status.0))
    }
}

fn check_media(status: ndk::media_status_t, what: &str) -> Result<(), String> {
    if status.0 == 0 {
        Ok(())
    } else {
        Err(format!("{what} failed ({})", status.0))
    }
}

unsafe extern "C" fn device_disconnected(_context: *mut c_void, _device: *mut ndk::ACameraDevice) {}
unsafe extern "C" fn device_error(
    _context: *mut c_void,
    _device: *mut ndk::ACameraDevice,
    _error: c_int,
) {
}
unsafe extern "C" fn session_state(
    _context: *mut c_void,
    _session: *mut ndk::ACameraCaptureSession,
) {
}

/// A new frame: the latest image's Y plane, row by row without padding.
unsafe extern "C" fn image_available(context: *mut c_void, reader: *mut ndk::AImageReader) {
    let listener = &*(context as *const Listener);
    let mut image: *mut ndk::AImage = ptr::null_mut();
    if ndk::AImageReader_acquireLatestImage(reader, &mut image).0 != 0 || image.is_null() {
        return;
    }
    if listener.running.load(Ordering::Relaxed) {
        let (mut width, mut height, mut stride, mut length) = (0, 0, 0, 0);
        let mut data: *mut u8 = ptr::null_mut();
        ndk::AImage_getWidth(image, &mut width);
        ndk::AImage_getHeight(image, &mut height);
        ndk::AImage_getPlaneRowStride(image, 0, &mut stride);
        ndk::AImage_getPlaneData(image, 0, &mut data, &mut length);
        if !data.is_null() && width > 0 && height > 0 && stride >= width {
            let plane = std::slice::from_raw_parts(data, length as usize);
            let mut luma = Vec::with_capacity((width * height) as usize);
            for row in 0..height as usize {
                let start = row * stride as usize;
                if let Some(line) = plane.get(start..start + width as usize) {
                    luma.extend_from_slice(line);
                }
            }
            if luma.len() == (width * height) as usize {
                let rgb = colour(image, &luma, width as usize, height as usize);
                if let Ok(sink) = listener.sink.lock() {
                    sink(CameraEvent::Frame(Frame {
                        width: width as u32,
                        height: height as u32,
                        luma,
                        rgb,
                        rotation: listener.rotation,
                        mirror: false,
                    }));
                }
            }
        }
    }
    ndk::AImage_delete(image);
}

/// The colour picture (RGB) of a YUV 4:2:0 image whose brightness is
/// `luma`: the two colour planes at half size, each with its own row and
/// pixel stride. Empty when the planes are not there.
unsafe fn colour(image: *mut ndk::AImage, luma: &[u8], width: usize, height: usize) -> Vec<u8> {
    let plane = |index: c_int| -> Option<(&[u8], usize, usize)> {
        let (mut data, mut length, mut row, mut pixel) = (ptr::null_mut(), 0, 0, 0);
        ndk::AImage_getPlaneData(image, index, &mut data, &mut length);
        ndk::AImage_getPlaneRowStride(image, index, &mut row);
        ndk::AImage_getPlanePixelStride(image, index, &mut pixel);
        if data.is_null() || length <= 0 || row <= 0 || pixel <= 0 {
            return None;
        }
        Some((
            std::slice::from_raw_parts(data, length as usize),
            row as usize,
            pixel as usize,
        ))
    };
    let (Some((u, u_row, u_pixel)), Some((v, v_row, v_pixel))) = (plane(1), plane(2)) else {
        return Vec::new();
    };
    let mut rgb = Vec::with_capacity(width * height * 3);
    for y in 0..height {
        for x in 0..width {
            let at = |plane: &[u8], row: usize, pixel: usize| {
                plane
                    .get((y / 2) * row + (x / 2) * pixel)
                    .map_or(0, |&c| c as i32 - 128)
            };
            let (cb, cr) = (at(u, u_row, u_pixel), at(v, v_row, v_pixel));
            let l = luma[y * width + x] as i32;
            // BT.601, in fixed point (x1024).
            let r = l + ((1436 * cr) >> 10);
            let g = l - ((352 * cb + 731 * cr) >> 10);
            let b = l + ((1815 * cb) >> 10);
            rgb.extend([r, g, b].map(|c| c.clamp(0, 255) as u8));
        }
    }
    rgb
}

impl Session {
    /// Opens the first back camera (or any camera) and starts the preview.
    unsafe fn open(mut listener: Box<Listener>) -> Result<Self, String> {
        let manager = ndk::ACameraManager_create();
        if manager.is_null() {
            return Err("no camera service".into());
        }
        let mut session = Self {
            manager,
            device: ptr::null_mut(),
            reader: ptr::null_mut(),
            container: ptr::null_mut(),
            output: ptr::null_mut(),
            target: ptr::null_mut(),
            request: ptr::null_mut(),
            session: ptr::null_mut(),
            listener: ptr::null_mut(),
            _image_listener: Box::new(ndk::AImageReader_ImageListener {
                context: ptr::null_mut(),
                onImageAvailable: Some(image_available),
            }),
            _device_callbacks: Box::new(ndk::ACameraDevice_StateCallbacks {
                context: ptr::null_mut(),
                onDisconnected: Some(device_disconnected),
                onError: Some(device_error),
            }),
            _session_callbacks: Box::new(ndk::ACameraCaptureSession_stateCallbacks {
                context: ptr::null_mut(),
                onClosed: Some(session_state),
                onReady: Some(session_state),
                onActive: Some(session_state),
            }),
        };

        // The camera: the first one facing back, or else the first one.
        let mut ids: *mut ndk::ACameraIdList = ptr::null_mut();
        check(
            ndk::ACameraManager_getCameraIdList(manager, &mut ids),
            "listing cameras",
        )?;
        let count = (*ids).numCameras.max(0) as usize;
        let list = std::slice::from_raw_parts((*ids).cameraIds, count);
        let mut chosen: Option<(&CStr, u32)> = None;
        for &id in list {
            let mut info: *mut ndk::ACameraMetadata = ptr::null_mut();
            if ndk::ACameraManager_getCameraCharacteristics(manager, id, &mut info).0 != 0 {
                continue;
            }
            let facing = entry_i32(info, ndk::acamera_metadata_tag::ACAMERA_LENS_FACING.0, true);
            let orientation = entry_i32(
                info,
                ndk::acamera_metadata_tag::ACAMERA_SENSOR_ORIENTATION.0,
                false,
            );
            ndk::ACameraMetadata_free(info);
            let back = facing
                == Some(
                    ndk::acamera_metadata_enum_acamera_lens_facing::ACAMERA_LENS_FACING_BACK.0
                        as i32,
                );
            let candidate = (CStr::from_ptr(id), orientation.unwrap_or(0).max(0) as u32);
            if back {
                chosen = Some(candidate);
                break;
            }
            chosen.get_or_insert(candidate);
        }
        let Some((id, orientation)) = chosen else {
            ndk::ACameraManager_deleteCameraIdList(ids);
            return Err("this device has no camera".into());
        };
        let id = id.to_owned();
        ndk::ACameraManager_deleteCameraIdList(ids);
        listener.rotation = orientation;
        session.listener = Box::into_raw(listener);
        session._image_listener.context = session.listener.cast();

        check(
            ndk::ACameraManager_openCamera(
                manager,
                id.as_ptr(),
                &mut *session._device_callbacks,
                &mut session.device,
            ),
            "opening the camera",
        )?;
        check_media(
            ndk::AImageReader_new(
                WIDTH,
                HEIGHT,
                ndk::AIMAGE_FORMATS::AIMAGE_FORMAT_YUV_420_888.0 as i32,
                2,
                &mut session.reader,
            ),
            "making the image reader",
        )?;
        check_media(
            ndk::AImageReader_setImageListener(session.reader, &mut *session._image_listener),
            "listening for images",
        )?;
        let mut window: *mut ndk::ANativeWindow = ptr::null_mut();
        check_media(
            ndk::AImageReader_getWindow(session.reader, &mut window),
            "the reader's window",
        )?;
        check(
            ndk::ACaptureSessionOutputContainer_create(&mut session.container),
            "the output container",
        )?;
        check(
            ndk::ACaptureSessionOutput_create(window.cast(), &mut session.output),
            "the session output",
        )?;
        check(
            ndk::ACaptureSessionOutputContainer_add(session.container, session.output),
            "adding the output",
        )?;
        check(
            ndk::ACameraOutputTarget_create(window.cast(), &mut session.target),
            "the output target",
        )?;
        check(
            ndk::ACameraDevice_createCaptureRequest(
                session.device,
                ndk::ACameraDevice_request_template::TEMPLATE_PREVIEW,
                &mut session.request,
            ),
            "the capture request",
        )?;
        check(
            ndk::ACaptureRequest_addTarget(session.request, session.target),
            "adding the target",
        )?;
        check(
            ndk::ACameraDevice_createCaptureSession(
                session.device,
                session.container,
                &*session._session_callbacks,
                &mut session.session,
            ),
            "the capture session",
        )?;
        let mut requests = [session.request];
        check(
            ndk::ACameraCaptureSession_setRepeatingRequest(
                session.session,
                ptr::null_mut(),
                1,
                requests.as_mut_ptr(),
                ptr::null_mut(),
            ),
            "starting the preview",
        )?;
        Ok(session)
    }
}

/// The first value of an i32 (or, with `byte`, u8) camera property.
unsafe fn entry_i32(info: *const ndk::ACameraMetadata, tag: u32, byte: bool) -> Option<i32> {
    let mut entry: ndk::ACameraMetadata_const_entry = std::mem::zeroed();
    if ndk::ACameraMetadata_getConstEntry(info, tag, &mut entry).0 != 0 || entry.count == 0 {
        return None;
    }
    Some(if byte {
        *entry.data.u8_ as i32
    } else {
        *entry.data.i32_
    })
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            if !self.listener.is_null() {
                (*self.listener).running.store(false, Ordering::Relaxed);
            }
            if !self.session.is_null() {
                ndk::ACameraCaptureSession_close(self.session);
            }
            if !self.device.is_null() {
                ndk::ACameraDevice_close(self.device);
            }
            if !self.request.is_null() {
                ndk::ACaptureRequest_free(self.request);
            }
            if !self.target.is_null() {
                ndk::ACameraOutputTarget_free(self.target);
            }
            if !self.output.is_null() {
                ndk::ACaptureSessionOutput_free(self.output);
            }
            if !self.container.is_null() {
                ndk::ACaptureSessionOutputContainer_free(self.container);
            }
            // Waits for a running listener call; none comes after.
            if !self.reader.is_null() {
                ndk::AImageReader_delete(self.reader);
            }
            if !self.listener.is_null() {
                drop(Box::from_raw(self.listener));
            }
            ndk::ACameraManager_delete(self.manager);
        }
    }
}
