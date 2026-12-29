//! The Android document pickers, through the Java activity
//! (`SurfaceCraftActivity`): Rust asks it to pick or create a document, the
//! activity copies between the `content://` document and a local file, and
//! the answer arrives as a small result file in the app's private folder,
//! which the shell polls once a frame.
//!
//! Local files, because the engine reads and writes paths: an import is
//! copied into `files/imports/`, an export is staged in `files/exports/`
//! and copied out to the document the user chose.

use std::path::{Path, PathBuf};

/// What a picker answer means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerResult {
    /// A document was picked and copied to this local path.
    Picked(PathBuf),
    /// A document was created and the staged file copied into it.
    Saved,
    /// The user backed out.
    Cancelled,
    /// Something failed; the message is for the status line.
    Error(String),
    /// The Back gesture/key, handed to Rust instead of finishing the activity.
    Back,
}

/// The picker bridge: where result files land, and the activity to call.
pub struct Documents {
    files: PathBuf,
    activity: *mut std::ffi::c_void,
}

// The activity pointer is only ever used on the UI thread, through JNI.
#[allow(unsafe_code)]
unsafe impl Send for Documents {}

impl Documents {
    /// `files` is the app's private folder (`internal_data_path`);
    /// `activity` the activity's raw pointer (`activity_as_ptr`).
    #[must_use]
    pub fn new(files: &Path, activity: *mut std::ffi::c_void) -> Self {
        Self { files: files.to_path_buf(), activity }
    }

    /// A staging path for an export or a project save.
    #[must_use]
    pub fn staging_path(&self, name: &str) -> PathBuf {
        let dir = self.files.join("exports");
        let _ = std::fs::create_dir_all(&dir);
        dir.join(name)
    }

    fn result_file(&self) -> PathBuf {
        self.files.join("picker-result.txt")
    }

    /// Asks the activity to open the document picker. The answer comes
    /// through [`Self::take_result`].
    pub fn pick_open(&self) {
        let _ = std::fs::remove_file(self.result_file());
        self.call("pickOpen", &[]);
    }

    /// Asks the activity to create a document named `name` and copy the
    /// staged file at `staging` into it.
    pub fn pick_create(&self, name: &str, staging: &Path) {
        let _ = std::fs::remove_file(self.result_file());
        self.call("pickCreate", &[name, &staging.to_string_lossy()]);
    }

    /// A short vibration (pie open, pick): the touchpad's tactile tick.
    pub fn vibrate(&self, millis: i64) {
        use jni::{JValue, JavaVM, jni_sig, jni_str};
        let activity = self.activity;
        let _ = JavaVM::singleton().and_then(|vm| {
            vm.attach_current_thread(|env| -> jni::errors::Result<()> {
                // SAFETY: the activity pointer winit handed us, used on the UI thread.
                #[allow(unsafe_code)]
                let activity = unsafe { jni::objects::JObject::from_raw(env, activity.cast()) };
                env.call_method(&activity, jni_str!("vibrate"), jni_sig!("(J)V"), &[JValue::Long(millis)])?;
                Ok(())
            })
        });
    }

    /// Sends the app to the background (Back with nothing open).
    pub fn to_background(&self) {
        self.call("toBackground", &[]);
    }

    fn call(&self, method: &str, args: &[&str]) {
        use jni::{JValue, JavaVM, jni_sig, jni_str};
        let activity = self.activity;
        let args: Vec<String> = args.iter().map(|a| (*a).to_string()).collect();
        let result = JavaVM::singleton().and_then(|vm| {
            vm.attach_current_thread(|env| -> jni::errors::Result<()> {
                // SAFETY: the activity pointer winit handed us, used on the UI thread.
                #[allow(unsafe_code)]
                let activity = unsafe { jni::objects::JObject::from_raw(env, activity.cast()) };
                match (method, args.as_slice()) {
                    ("pickOpen", []) => {
                        env.call_method(&activity, jni_str!("pickOpen"), jni_sig!("()V"), &[])?;
                    }
                    ("toBackground", []) => {
                        env.call_method(&activity, jni_str!("toBackground"), jni_sig!("()V"), &[])?;
                    }
                    ("pickCreate", [name, staging]) => {
                        let name = env.new_string(name)?;
                        let staging = env.new_string(staging)?;
                        env.call_method(
                            &activity,
                            jni_str!("pickCreate"),
                            jni_sig!("(Ljava/lang/String;Ljava/lang/String;)V"),
                            &[JValue::Object(&name), JValue::Object(&staging)],
                        )?;
                    }
                    _ => {}
                }
                Ok(())
            })
        });
        if let Err(e) = result {
            log::warn!("documents: {method} failed: {e}");
        }
    }

    /// The picker's answer, once it has landed. Reading consumes it.
    pub fn take_result(&self) -> Option<PickerResult> {
        let text = std::fs::read_to_string(self.result_file()).ok()?;
        let _ = std::fs::remove_file(self.result_file());
        let mut lines = text.lines();
        match lines.next()? {
            "picked" => lines.next().map(|p| PickerResult::Picked(PathBuf::from(p))),
            "saved" => Some(PickerResult::Saved),
            "cancelled" => Some(PickerResult::Cancelled),
            "back" => Some(PickerResult::Back),
            "error" => Some(PickerResult::Error(lines.next().unwrap_or("picker failed").to_string())),
            _ => None,
        }
    }
}
