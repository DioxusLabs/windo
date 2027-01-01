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

## Limitations

- Text input is limited to showing and hiding the soft keyboard, and key events.
- Touch input only: no mouse, stylus, or pointer history and event times.
- One window per view; no accessibility or clipboard integration.
