# winit-android-view

A winit backend for Android that runs inside an ordinary `View`, as an alternative to
`winit-android` (which needs a `NativeActivity` or `GameActivity`).

The application's `ApplicationHandler` is driven directly by the view's callbacks on Android's UI
thread: there is no second event loop thread, and `EventLoop::run_app` registers the application
and returns. See the crate documentation for usage.

- `src`: the Rust crate. It is built on the `android-view` crate from
  [rustview](https://github.com/nicoburns/rustview).
- `java`: an Android library with one class, `dev.dioxus.windo.WinitView`, a `RustView` whose
  native peer is this crate. It depends on rustview's Java library through JitPack.
- `demo`: a demo application.

## Building the demo

With an Android SDK and NDK, `cargo-ndk` and the Rust target for your device installed, from the
repository root:

```sh
cargo ndk -t x86_64 -o winit-android-view/demo/java/src/main/jniLibs build -p winit-android-view-demo
./gradlew :winit-android-view-demo:installDebug
```

## Text input

`EventLoop::run_handler` (and `windo::run_app`) take a `windo::Handler`. While its `text_input()`
returns a document for the window, the soft keyboard is shown and the input method reads and
edits that document through an `InputConnection`: composing text, corrections and suggestions,
deleting around the caret and moving it. The window that `windo::create_window` returns is a
`windo::Window`: changes the application reports with its `send_ime_update()` reach the input
method as `updateSelection` and `restartInput`. For as long as there is a document,
`Window::request_ime_update()` is ignored.

The soft keyboard is shown when the document appears and hidden when it goes. In between it is
the application's: the window's `hide_keyboard()` hides it while the document keeps focus
(hardware keys and the input connection keep working) and `show_keyboard()` shows it again, for
example when the user taps the field after dismissing the keyboard with the back button. The
backend does not show it again by itself. `Handler::keyboard_visibility_changed()` reports when the keyboard
appears, goes away or changes size, with the part of the view that it covers, in physical
pixels. Android only reports this for a window with `android:windowSoftInputMode="adjustResize"`;
for the covered part to be reported, not resized away, the activity also has to call
`getWindow().setDecorFitsSystemWindows(false)`, as the demo's does.

An `ApplicationHandler` passed to `run_app`, or a `Handler` without a document, gets key events
from the soft keyboard as before.

`text-field-demo` is a Parley text field to try this with. It is a separate library for the same
demo application:

```sh
(cd winit-android-view/text-field-demo && cargo ndk -t x86_64 -o ../demo/java/src/main/jniLibs build --release)
./gradlew :winit-android-view-demo:installDebug
```

## Limitations

- No extracted text (`getExtractedText`), cursor anchor updates (`requestCursorUpdates`),
  `commitCompletion`, `commitCorrection` or `commitContent`.
- Touch input only: no mouse, stylus, or pointer history and event times.
- One window per view; no accessibility or clipboard integration.
