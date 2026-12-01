//! Opens a web page in the phone's browser, for the sign-in at the identity
//! provider (Keycloak). The answer comes back to the shell on a loopback
//! address it listens on (RFC 8252), so the app needs no intent filter.

use jni::objects::{JObject, JValue};
use jni::sys::jobject;
use jni::JavaVM;
use slint::android::AndroidApp;

/// Intent.FLAG_ACTIVITY_NEW_TASK: the browser opens as its own task.
const FLAG_ACTIVITY_NEW_TASK: i32 = 0x1000_0000;

pub struct Browser {
    vm: JavaVM,
    /// NativeActivity's own object; valid as long as the activity.
    activity: jobject,
}

impl Browser {
    pub fn new(app: &AndroidApp) -> Result<Self, String> {
        // The JavaVM pointer Android hands to NativeActivity, valid for as
        // long as the process runs.
        #[allow(unsafe_code)]
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }
            .map_err(|e| format!("the Java VM: {e}"))?;
        Ok(Self {
            vm,
            activity: app.activity_as_ptr() as jobject,
        })
    }

    /// Shows `url` in the browser. Only https: the sign-in page is the only
    /// thing opened this way, and nothing else may ride on it.
    pub fn open_url(&self, url: &str) -> Result<(), String> {
        if !url.starts_with("https://") {
            return Err("only https addresses are opened".into());
        }
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|e| format!("attaching to the Java VM: {e}"))?;
        #[allow(unsafe_code)]
        let activity = unsafe { JObject::from_raw(self.activity) };
        let result = (|| -> jni::errors::Result<()> {
            let text = env.new_string(url)?;
            let uri = env
                .call_static_method(
                    "android/net/Uri",
                    "parse",
                    "(Ljava/lang/String;)Landroid/net/Uri;",
                    &[JValue::Object(&text)],
                )?
                .l()?;
            let action = env.new_string("android.intent.action.VIEW")?;
            let intent = env.new_object(
                "android/content/Intent",
                "(Ljava/lang/String;Landroid/net/Uri;)V",
                &[JValue::Object(&action), JValue::Object(&uri)],
            )?;
            env.call_method(
                &intent,
                "addFlags",
                "(I)Landroid/content/Intent;",
                &[JValue::Int(FLAG_ACTIVITY_NEW_TASK)],
            )?;
            env.call_method(
                &activity,
                "startActivity",
                "(Landroid/content/Intent;)V",
                &[JValue::Object(&intent)],
            )?;
            Ok(())
        })();
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        // `activity` only borrows NativeActivity's object: a JObject frees
        // nothing when it goes out of scope.
        result.map_err(|e| format!("no browser could open the page: {e}"))
    }
}

// The activity pointer is only used through JNI, which attaches the calling
// thread first; the object itself lives as long as the activity.
#[allow(unsafe_code)]
unsafe impl Send for Browser {}
#[allow(unsafe_code)]
unsafe impl Sync for Browser {}
