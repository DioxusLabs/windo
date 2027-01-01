use android_activity::AndroidApp;
use jni::errors::Result as JniResult;
use jni::sys::jobject;
use jni::{JavaVM, bind_java_type};
use tracing::warn;
use windo_core::window::Theme;

bind_java_type! {
    Configuration => "android.content.res.Configuration",
    fields {
        ui_mode: i32,
    }
}

bind_java_type! {
    Resources => "android.content.res.Resources",
    type_map {
        Configuration => "android.content.res.Configuration",
    },
    methods {
        fn get_configuration() -> Configuration,
    }
}

bind_java_type! {
    Activity => "android.app.Activity",
    type_map {
        Resources => "android.content.res.Resources",
    },
    methods {
        fn get_resources() -> Resources,
    }
}

// Constants from `android.content.res.Configuration`.
const UI_MODE_NIGHT_MASK: i32 = 0x30;
const UI_MODE_NIGHT_NO: i32 = 0x10;
const UI_MODE_NIGHT_YES: i32 = 0x20;

/// Queries the activity directly, because `AndroidApp::config()` can be out of date after a
/// configuration change with `android-activity` 0.6.1.
fn query_ui_mode(app: &AndroidApp) -> JniResult<i32> {
    let activity_ptr: jobject = app.activity_as_ptr().cast();

    // SAFETY: `AndroidApp` provides a valid `JavaVM` pointer.
    let jvm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) };
    jvm.attach_current_thread(|env| {
        // SAFETY: The pointer is a global reference that stays valid until the `AndroidApp` is
        // dropped, which outlives `activity` because it is borrowed for this whole function.
        let activity = unsafe { env.as_cast_raw::<Activity>(&activity_ptr)? };
        activity.get_resources(env)?.get_configuration(env)?.ui_mode(env)
    })
}

pub(crate) fn query_theme(app: &AndroidApp) -> Option<Theme> {
    let ui_mode = query_ui_mode(app)
        .inspect_err(|err| warn!("Failed to query the Android theme via JNI: {err:?}"))
        .ok()?;
    match ui_mode & UI_MODE_NIGHT_MASK {
        UI_MODE_NIGHT_NO => Some(Theme::Light),
        UI_MODE_NIGHT_YES => Some(Theme::Dark),
        _ => None,
    }
}
