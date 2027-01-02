# windo-android-view

A windo backend for Android that runs inside an ordinary `View`, as an alternative to
`windo-android` (which needs a `NativeActivity` or `GameActivity`).

The application's `ApplicationHandler` is driven directly by the view's callbacks on Android's UI
thread: there is no second event loop thread, and `EventLoop::run_app` registers the application
and returns. Enable `windo`'s `android-view` feature to use it; see the crate documentation for
usage.

It is built on the `android-view` crate from [rustview](https://github.com/nicoburns/rustview).
[`windo-android-view-demo`](../windo-android-view-demo) is a demo application.

There is no Java code here: applications use rustview's `RustView` class, which this crate
implements. Its Java library is available through JitPack, and must be the same revision as the
`android-view` crate.

## Building the demo

This needs Python 3, an Android SDK with NDK 27.3.13750724, and the `aarch64-linux-android` and
`x86_64-linux-android` Rust targets. From the repository root:

```sh
cd windo-android-view-demo
./gradlew installDebug
```

Gradle builds the Rust library too, with
[rust-android-gradle](https://github.com/mozilla/rust-android-gradle). To build for a single
architecture, add `rust.targets=arm64` or `rust.targets=x86_64` to
`windo-android-view-demo/local.properties`.

Or, from the repository root with a `dx` that supports `android-view`
([dioxus#6295](https://github.com/DioxusLabs/dioxus/pull/6295)), which generates its own Gradle
project:

```sh
dx serve --android -p windo-android-view-demo
```

## Text input

While the application's `ApplicationHandler::text_input()` has a document for the window, the
soft keyboard is shown and the input method reads and edits that document through an
`InputConnection`: composing text, corrections and suggestions, deleting around the caret and
moving it. Changes reported with `Window::text_input_changed()` reach the input method as
`updateSelection` and `restartInput`. For as long as there is a document,
`Window::request_ime_update()` is ignored.

- An input connection is for one document. What still arrives on it after `TextInputUpdate::Reset`
  is dropped, as are batch edits that it had not ended.
- The document is not told of the input method's batch edits (`beginBatchEdit`): each edit has its
  own `begin_batch()` and `end_batch()`. The input method hears of the result after its batch.
- The input method gets no text from a password or PIN field.
- If the document refuses or alters an edit, the input method is restarted.

The soft keyboard is shown when a document gets focus and hidden when none has it any more. In
between it is the application's: `Window::hide_keyboard()` hides it while the document keeps focus
(hardware keys and the input connection keep working) and `Window::show_keyboard()` shows it again,
for example when the user taps the field after dismissing the keyboard with the back button.
`WindowEvent::KeyboardVisibilityChanged` reports when the keyboard appears, goes away or changes
size, with the part of the view that it covers, in physical pixels. Android only reports this for a
window with `android:windowSoftInputMode="adjustResize"`; for the covered part to be reported, not
resized away, the activity also has to call `getWindow().setDecorFitsSystemWindows(false)`, as the
demo's does.

An application without a document gets key events from the soft keyboard as before.

`text-field-demo` is a Parley text field to try this with. It is a separate library for the same
demo application. To build that one, from `windo-android-view-demo`:

```sh
./gradlew installDebug -PtextField
```

## Limitations

- No extracted text (`getExtractedText`), cursor anchor updates (`requestCursorUpdates`),
  `commitCompletion`, `commitCorrection` or `commitContent`.
- Touch input only: no mouse, stylus, or pointer history and event times.
- One window per view; no accessibility or clipboard integration.
