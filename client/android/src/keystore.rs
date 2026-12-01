//! The SecureStore port on Android: secrets encrypted with an AES key that
//! lives in the Android Keystore and never leaves it.
//!
//! The Keystore cannot hold arbitrary bytes, only keys. So the app keeps one
//! AES-256-GCM key there (created on first use, not exportable, backed by
//! secure hardware where the phone has it) and stores each secret as
//! ciphertext in its private directory. Without that key, which stays on
//! this phone, the files cannot be opened. All of this is Java API, reached
//! through JNI.

use std::path::PathBuf;

use jni::objects::{JByteArray, JObject, JString, JValue};
use jni::sys::jobject;
use jni::{JNIEnv, JavaVM};
use notes_core::hal::HalError;
use slint::android::AndroidApp;

use crate::files::Files;

/// The name of the app's key in the Keystore.
const KEY_ALIAS: &str = "notes-secret-store";
/// KeyProperties.PURPOSE_ENCRYPT | PURPOSE_DECRYPT.
const PURPOSES: i32 = 1 | 2;
/// Cipher.ENCRYPT_MODE and Cipher.DECRYPT_MODE.
const ENCRYPT: i32 = 1;
const DECRYPT: i32 = 2;
const GCM_TAG_BITS: i32 = 128;

pub struct Keystore {
    vm: JavaVM,
    /// Context.getNoBackupFilesDir(): Android never backs this up.
    no_backup_dir: PathBuf,
    /// The encrypted secrets, one file each. A directory of its own, apart
    /// from the FileStore, so that nothing the core lists can see them.
    files: Files,
}

fn hal_error(context: &str, error: impl std::fmt::Display) -> HalError {
    HalError(format!("{context}: {error}"))
}

impl Keystore {
    pub fn new(app: &AndroidApp) -> Result<Self, HalError> {
        // The only unsafe code of the app: the JavaVM pointer Android hands to
        // NativeActivity, valid for as long as the process runs.
        #[allow(unsafe_code)]
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }
            .map_err(|e| hal_error("the Java VM", e))?;
        let activity = app.activity_as_ptr() as jobject;
        let no_backup_dir = {
            let mut env = vm
                .attach_current_thread()
                .map_err(|e| hal_error("attaching to the Java VM", e))?;
            // Likewise valid as long as the activity: NativeActivity's own object.
            #[allow(unsafe_code)]
            let activity = unsafe { JObject::from_raw(activity) };
            let found = (|| -> jni::errors::Result<String> {
                let dir = env
                    .call_method(&activity, "getNoBackupFilesDir", "()Ljava/io/File;", &[])?
                    .l()?;
                let path = env
                    .call_method(&dir, "getAbsolutePath", "()Ljava/lang/String;", &[])?
                    .l()?;
                Ok(env.get_string(&JString::from(path))?.into())
            })();
            if env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            // `activity` only borrows NativeActivity's object: a JObject frees
            // nothing when it goes out of scope.
            PathBuf::from(found.map_err(|e| hal_error("finding the no-backup directory", e))?)
        };
        let files = Files::open(no_backup_dir.join("secrets"))?;
        Ok(Self {
            vm,
            no_backup_dir,
            files,
        })
    }

    /// Where the app's data goes: the encrypted blocks are useless without
    /// the key in this phone's Keystore, which a backup cannot carry along.
    /// A new phone gets the notes by sync instead.
    pub fn no_backup_dir(&self) -> PathBuf {
        self.no_backup_dir.clone()
    }

    /// Runs `work` with a JNI environment for this thread. A Java exception
    /// is cleared and turned into an error, so the next call starts clean.
    fn with_env<T>(
        &self,
        context: &str,
        work: impl FnOnce(&mut JNIEnv) -> jni::errors::Result<T>,
    ) -> Result<T, HalError> {
        let mut env = self
            .vm
            .attach_current_thread()
            .map_err(|e| hal_error("attaching to the Java VM", e))?;
        let result = work(&mut env);
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        result.map_err(|e| hal_error(context, e))
    }

    /// The phone's model, e.g. "Pixel 8", for the device name.
    pub fn device_model(&self) -> Option<String> {
        self.with_env("reading Build.MODEL", |env| {
            let model = env
                .get_static_field("android/os/Build", "MODEL", "Ljava/lang/String;")?
                .l()?;
            let model: String = env.get_string(&JString::from(model))?.into();
            Ok(model)
        })
        .ok()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
    }

    pub fn get(&self, name: &str) -> Result<Option<Vec<u8>>, HalError> {
        let Some(stored) = self.files.read(name)? else {
            return Ok(None);
        };
        // One byte with the length of the IV, the IV, then the ciphertext.
        let (&iv_len, rest) = stored
            .split_first()
            .ok_or_else(|| HalError("a stored secret is empty".into()))?;
        if rest.len() < usize::from(iv_len) {
            return Err(HalError("a stored secret is cut short".into()));
        }
        let (iv, ciphertext) = rest.split_at(usize::from(iv_len));
        self.with_env("decrypting a secret", |env| {
            let key = app_key(env)?;
            let cipher = cipher(env)?;
            let iv = env.byte_array_from_slice(iv)?;
            let spec = env.new_object(
                "javax/crypto/spec/GCMParameterSpec",
                "(I[B)V",
                &[JValue::Int(GCM_TAG_BITS), JValue::Object(&iv)],
            )?;
            env.call_method(
                &cipher,
                "init",
                "(ILjava/security/Key;Ljava/security/spec/AlgorithmParameterSpec;)V",
                &[
                    JValue::Int(DECRYPT),
                    JValue::Object(&key),
                    JValue::Object(&spec),
                ],
            )?;
            let input = env.byte_array_from_slice(ciphertext)?;
            let output = env
                .call_method(&cipher, "doFinal", "([B)[B", &[JValue::Object(&input)])?
                .l()?;
            env.convert_byte_array(JByteArray::from(output))
        })
        .map(Some)
    }

    pub fn put(&self, name: &str, data: &[u8]) -> Result<(), HalError> {
        let (iv, ciphertext) = self.with_env("encrypting a secret", |env| {
            let key = app_key(env)?;
            let cipher = cipher(env)?;
            // The Keystore picks the IV itself (it refuses one from outside).
            env.call_method(
                &cipher,
                "init",
                "(ILjava/security/Key;)V",
                &[JValue::Int(ENCRYPT), JValue::Object(&key)],
            )?;
            let iv = env.call_method(&cipher, "getIV", "()[B", &[])?.l()?;
            let iv = env.convert_byte_array(JByteArray::from(iv))?;
            let input = env.byte_array_from_slice(data)?;
            let output = env
                .call_method(&cipher, "doFinal", "([B)[B", &[JValue::Object(&input)])?
                .l()?;
            Ok((iv, env.convert_byte_array(JByteArray::from(output))?))
        })?;
        let iv_len = u8::try_from(iv.len())
            .map_err(|_| HalError("the Keystore returned an unusual IV".into()))?;
        let mut stored = Vec::with_capacity(1 + iv.len() + ciphertext.len());
        stored.push(iv_len);
        stored.extend_from_slice(&iv);
        stored.extend_from_slice(&ciphertext);
        self.files.write(name, &stored)
    }

    pub fn remove(&self, name: &str) -> Result<(), HalError> {
        self.files.remove(name)
    }
}

fn cipher<'local>(env: &mut JNIEnv<'local>) -> jni::errors::Result<JObject<'local>> {
    let transformation = env.new_string("AES/GCM/NoPadding")?;
    env.call_static_method(
        "javax/crypto/Cipher",
        "getInstance",
        "(Ljava/lang/String;)Ljavax/crypto/Cipher;",
        &[JValue::Object(&transformation)],
    )?
    .l()
}

/// The app's AES key from the Keystore, created the first time.
fn app_key<'local>(env: &mut JNIEnv<'local>) -> jni::errors::Result<JObject<'local>> {
    let provider = env.new_string("AndroidKeyStore")?;
    let store = env
        .call_static_method(
            "java/security/KeyStore",
            "getInstance",
            "(Ljava/lang/String;)Ljava/security/KeyStore;",
            &[JValue::Object(&provider)],
        )?
        .l()?;
    env.call_method(
        &store,
        "load",
        "(Ljava/security/KeyStore$LoadStoreParameter;)V",
        &[JValue::Object(&JObject::null())],
    )?;
    let alias = env.new_string(KEY_ALIAS)?;
    let exists = env
        .call_method(
            &store,
            "containsAlias",
            "(Ljava/lang/String;)Z",
            &[JValue::Object(&alias)],
        )?
        .z()?;
    if !exists {
        const BUILDER: &str = "android/security/keystore/KeyGenParameterSpec$Builder";
        const RETURNS_BUILDER: &str = "Landroid/security/keystore/KeyGenParameterSpec$Builder;";
        let builder = env.new_object(
            BUILDER,
            "(Ljava/lang/String;I)V",
            &[JValue::Object(&alias), JValue::Int(PURPOSES)],
        )?;
        let gcm = string_array(env, "GCM")?;
        env.call_method(
            &builder,
            "setBlockModes",
            format!("([Ljava/lang/String;){RETURNS_BUILDER}"),
            &[JValue::Object(&gcm)],
        )?;
        let no_padding = string_array(env, "NoPadding")?;
        env.call_method(
            &builder,
            "setEncryptionPaddings",
            format!("([Ljava/lang/String;){RETURNS_BUILDER}"),
            &[JValue::Object(&no_padding)],
        )?;
        env.call_method(
            &builder,
            "setKeySize",
            format!("(I){RETURNS_BUILDER}"),
            &[JValue::Int(256)],
        )?;
        let spec = env
            .call_method(
                &builder,
                "build",
                "()Landroid/security/keystore/KeyGenParameterSpec;",
                &[],
            )?
            .l()?;
        let algorithm = env.new_string("AES")?;
        let generator = env
            .call_static_method(
                "javax/crypto/KeyGenerator",
                "getInstance",
                "(Ljava/lang/String;Ljava/lang/String;)Ljavax/crypto/KeyGenerator;",
                &[JValue::Object(&algorithm), JValue::Object(&provider)],
            )?
            .l()?;
        env.call_method(
            &generator,
            "init",
            "(Ljava/security/spec/AlgorithmParameterSpec;)V",
            &[JValue::Object(&spec)],
        )?;
        env.call_method(&generator, "generateKey", "()Ljavax/crypto/SecretKey;", &[])?;
    }
    env.call_method(
        &store,
        "getKey",
        "(Ljava/lang/String;[C)Ljava/security/Key;",
        &[JValue::Object(&alias), JValue::Object(&JObject::null())],
    )?
    .l()
}

fn string_array<'local>(
    env: &mut JNIEnv<'local>,
    value: &str,
) -> jni::errors::Result<JObject<'local>> {
    let text = env.new_string(value)?;
    let array = env.new_object_array(1, "java/lang/String", &text)?;
    Ok(JObject::from(array))
}
