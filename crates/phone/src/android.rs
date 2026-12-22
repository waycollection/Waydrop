//! What Waydrop asks Android for, and what Android gives it.

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use std::{
    fs::File,
    os::fd::FromRawFd,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};
use waydrop_service::Source;
use waykit_android::{
    AndroidApp, java,
    jni::{
        JNIEnv,
        objects::{JClass, JIntArray, JObject, JObjectArray, JString, JValue},
        sys::jboolean,
    },
};

pub enum Given {
    /// Picked here, or shared from another app.
    Files { files: Vec<Source>, shared: bool },
    Text(String),
    CouldNot(String),
}

type Line = (UnboundedSender<Given>, Mutex<Option<UnboundedReceiver<Given>>>);
/// Android can give something before there's a window.
static GIVEN: LazyLock<Line> = LazyLock::new(|| {
    let (gives, given) = unbounded();
    (gives, Mutex::new(Some(given)))
});

/// Everything Android gives, from the start. There's one of it.
pub fn given() -> Option<UnboundedReceiver<Given>> {
    GIVEN.1.lock().unwrap().take()
}

fn give(given: Given) {
    GIVEN.0.unbounded_send(given).ok();
}

#[unsafe(no_mangle)]
extern "system" fn Java_io_github_waycollection_waydrop_Main_files(mut env: JNIEnv, _: JClass, names: JObjectArray, fds: JIntArray, shared: jboolean) {
    let count = env.get_array_length(&fds).unwrap_or(0);
    let mut numbers = vec![0; count as usize];
    if env.get_int_array_region(&fds, 0, &mut numbers).is_err() {
        return;
    }
    let mut files = Vec::new();
    for (at, fd) in numbers.into_iter().enumerate() {
        // SAFETY: Java opened it, let go of it, and gives it to nobody else.
        let file = unsafe { File::from_raw_fd(fd) };
        let name = env.with_local_frame(4, |env| -> waykit_android::jni::errors::Result<String> {
            let name = JString::from(env.get_object_array_element(&names, at as i32)?);
            Ok(env.get_string(&name)?.into())
        });
        files.push(Source { name: name.unwrap_or_else(|_| "file".into()), file });
    }
    give(Given::Files { files, shared: shared != 0 });
}

#[unsafe(no_mangle)]
extern "system" fn Java_io_github_waycollection_waydrop_Main_sharedText(mut env: JNIEnv, _: JClass, text: JString) {
    if let Ok(text) = env.get_string(&text) {
        give(Given::Text(text.into()));
    }
}

#[unsafe(no_mangle)]
extern "system" fn Java_io_github_waycollection_waydrop_Main_couldNot(mut env: JNIEnv, _: JClass, what: JString) {
    if let Ok(what) = env.get_string(&what) {
        give(Given::CouldNot(what.into()));
    }
}

/// The phone, for this app.
#[derive(Clone)]
pub struct Phone(pub AndroidApp);

impl Phone {
    fn tell(&self, name: &str) {
        java::call(&self.0, name, |env, activity| env.call_method(activity, name, "()V", &[]).map(drop));
    }

    fn ask(&self, name: &str) -> Option<String> {
        java::call(&self.0, name, |env, activity| {
            let text = JString::from(env.call_method(activity, name, "()Ljava/lang/String;", &[])?.l()?);
            Ok(env.get_string(&text)?.into())
        })
    }

    pub fn pick_photos(&self) {
        self.tell("pickPhotos");
    }

    pub fn pick_files(&self) {
        self.tell("pickFiles");
    }

    pub fn name(&self) -> String {
        self.ask("deviceName").unwrap_or_else(|| "Phone".into())
    }

    pub fn downloads(&self) -> PathBuf {
        self.ask("downloads").unwrap_or_else(|| "/storage/emulated/0/Download".into()).into()
    }

    pub fn arrived(&self, files: &[PathBuf]) {
        java::call(&self.0, "arrived", |env, activity| {
            let paths = env.new_object_array(files.len() as i32, "java/lang/String", JObject::null())?;
            for (at, file) in files.iter().enumerate() {
                let path = env.new_string(file.to_string_lossy())?;
                env.set_object_array_element(&paths, at as i32, &path)?;
                env.delete_local_ref(path)?;
            }
            env.call_method(activity, "arrived", "([Ljava/lang/String;)V", &[JValue::Object(&paths)]).map(drop)
        });
    }

    pub fn view(&self, file: &Path) {
        java::call(&self.0, "view", |env, activity| {
            let path = env.new_string(file.to_string_lossy())?;
            env.call_method(activity, "view", "(Ljava/lang/String;)V", &[JValue::Object(&path)]).map(drop)
        });
    }
}
