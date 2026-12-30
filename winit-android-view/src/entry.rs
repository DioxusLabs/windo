//! The implementation of the Java `RustView` class.

use std::ffi::{CStr, c_char, c_int, c_void};

use android_view::jni::EnvUnowned;
use android_view::jni::errors::{self, ThrowRuntimeExAndDefault};
use android_view::jni::sys::jlong;
use android_view::{Context, RustView, register_view_natives};

use crate::EventLoop;

/// The entry point exported by [`android_view_main!`](crate::android_view_main).
const ENTRY: &CStr = c"winit_android_view_main";
/// The C `main` of an application built as a binary.
const MAIN: &CStr = c"main";

/// `RustView.newViewPeer`: creates the view's event loop and runs the application's `main`.
///
/// The JVM binds this by its symbol name, so applications need no `JNI_OnLoad`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_org_linebender_android_rustview_RustView_newViewPeer<'local>(
    mut env: EnvUnowned<'local>,
    view: RustView<'local>,
    context: Context<'local>,
) -> jlong {
    env.with_env(|env| -> errors::Result<jlong> {
        register_view_natives(env);
        let (entry, main) = (find_symbol(ENTRY), find_symbol(MAIN));
        Ok(EventLoop::with_current(env, &view, &context, || {
            if !entry.is_null() {
                // SAFETY: `android_view_main!` exports this symbol as an `extern "C" fn()`.
                let entry: unsafe extern "C" fn() = unsafe { std::mem::transmute(entry) };
                unsafe { entry() };
            } else if !main.is_null() {
                // SAFETY: `main` has the C `main` signature, and does not need arguments.
                let main: unsafe extern "C" fn(c_int, *const *const c_char) -> c_int =
                    unsafe { std::mem::transmute(main) };
                unsafe { main(0, std::ptr::null()) };
            } else {
                panic!(
                    "RustView found no entry point in the native library: use \
                     `winit_android_view::android_view_main!`, or build the application as a \
                     binary"
                );
            }
        }))
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// Looks up `name` in the library this crate is linked into.
///
/// The entry point is found at run time rather than referenced at link time so that libraries
/// which only create event loops themselves (with [`EventLoop::new`]) do not need one.
fn find_symbol(name: &CStr) -> *mut c_void {
    // SAFETY: `dladdr` and `dlopen` are given valid pointers, and `dlopen` with `RTLD_NOLOAD`
    // only takes a handle to this, already loaded, library.
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        let this = find_symbol as *const c_void;
        if libc::dladdr(this, &mut info) != 0 && !info.dli_fname.is_null() {
            let library = libc::dlopen(info.dli_fname, libc::RTLD_NOW | libc::RTLD_NOLOAD);
            if !library.is_null() {
                let symbol = libc::dlsym(library, name.as_ptr());
                if !symbol.is_null() {
                    return symbol;
                }
            }
        }
        libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr())
    }
}

/// Exports `$main` as the entry point that the Java `RustView` class calls.
///
/// This is needed by applications built as a `cdylib` (with `cargo ndk`, for example).
/// Applications built as a binary (with `dx`, for example) do not need it, because their
/// ordinary `fn main()` is used when there is no exported entry point.
///
/// ```ignore
/// fn main() {
///     let event_loop = winit_android_view::EventLoop::current().unwrap();
///     event_loop.run_app(Box::new(MyApp::default())).unwrap();
/// }
///
/// winit_android_view::android_view_main!(main);
/// ```
#[macro_export]
macro_rules! android_view_main {
    ($main:path) => {
        const _: () = {
            #[unsafe(no_mangle)]
            pub extern "C" fn winit_android_view_main() {
                $main();
            }
        };
    };
}
