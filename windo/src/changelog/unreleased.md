The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/).

The sections should follow the order `Added`, `Changed`, `Deprecated`,
`Removed`, and `Fixed`.

Platform specific changed should be added to the end of the section and grouped
by platform name. Common API additions should have `, implemented` at the end
for platforms where the API was initially implemented. See the following example
on how to add them:

```md
### Added

- Add `Window::turbo()`, implemented on X11, Wayland, and Web.
- On X11, add `Window::some_rare_api`.
- On X11, add `Window::even_more_rare_api`.
- On Wayland, add `Window::common_api`.
- On Windows, add `Window::some_rare_api`.
```

When the change requires non-trivial amount of work for users to comply
with it, the migration guide should be added below the entry, like:

```md
- Deprecate `Window` creation outside of `EventLoop::run`

  This was done to simply migration in the future. Consider the
  following code:

  // Code snippet.

  To migrate it we should do X, Y, and then Z, for example:

  // Code snippet.

```

The migration guide could reference other migration examples in the current
changelog entry.

### Changed

- Bump MSRV from `1.86` to `1.88`.
- On iOS, bump the minimum supported version to iOS 15 (and tvOS 15), and the minimum SDK to 26.
- On iOS 15, non-modal dialogs no longer dim and block their parent.

### Fixed

- On macOS, fix `ActiveEventLoop::start_drag` starting a drag that never runs, after which the next call panicked.
- On Wayland, fix minimum and maximum size hints being off by the client-side decoration borders, and being lost when toggling `Window::set_resizable`.
- On Wayland, fix sizes with resize increments not being the minimum surface size plus whole increments, including when an interactive resize ends, and a panic on a zero increment.
- On Wayland, fix tokens from `Window::request_activation_token` not raising the window they are passed to, because they carried no input serial.
- On Windows, fix the event loop's hidden window being destroyed by a `WM_CLOSE` from another program, after which `EventLoopProxy::wake_up` did nothing and calling `Window` methods such as `set_maximized` from another thread panicked.
- On X11, avoid panicking when querying the position or size of a destroyed window.
- On Windows, fix a panic when a dead key's `WM_DEADCHAR` arrives after its key press was already dispatched.
- On Web, fix chorded mouse button presses and releases reporting the wrong `ElementState`.

## Unreleased

### Added

- Add `EventTime` and `WindowEvent::event_time()`, implemented on Android, iOS, macOS, Wayland,
  Web, Windows, and X11.
- Add `HistoricalMoveEvent`, reported in `WindowEvent::PointerMoved::history`.
- Add `SafeAreaRegions`, which selects the obstructions included in `Window::safe_area`.
- Add `WindowEvent::SafeAreaChanged`, implemented on Android and iOS.
- On Android, implement `Window::safe_area`.
- On Android, add the `android-view` feature, which runs the application inside an ordinary `View`
  with the new `windo-android-view` backend. It can't be combined with `android-native-activity` or
  `android-game-activity`.
- On Android, implement `Window::theme`, `ActiveEventLoop::system_theme`, and
  `WindowEvent::ThemeChanged`.
- On Android, implement `Window::set_theme` and `WindowAttributes::with_theme`.
- On iOS, add support for the on-screen keyboard in `Window::safe_area`, through
  `SafeAreaRegions::KEYBOARD`.
- Add the `text-input-client` crate with the `TextInputClient` trait: a text document that the
  system's text input reads and edits. It doesn't depend on Windo.
- Add `ApplicationHandler::text_input()`, which lends the system the focused text document as a
  `TextInputClient` to read and edit, instead of using `WindowEvent::Ime` and
  `Window::request_ime_update()`. See the `text_input` module. On macOS, `NSTextInputClient` works
  on the document directly, and the user's key bindings apply to it.
- Add `Window::text_input_changed()`, to tell the system what changed in a text input document or
  that another document has focus, and `Window::show_keyboard()` and `Window::hide_keyboard()`, to
  control the on-screen keyboard while the document keeps focus.
- Add `WindowEvent::KeyboardVisibilityChanged`, to learn when the on-screen keyboard is shown and
  what part of the window it covers. Only the `android-view` backend sends it so far.
- On Android with the `android-view` feature, the input method reads and edits the document of
  `ApplicationHandler::text_input()` through an `InputConnection`.

### Changed

- On Android, `windo-android` is only built with the `android-native-activity` or
  `android-game-activity` feature. Enabling the corresponding feature of `android-activity` directly
  is no longer enough.
- Add an `event_time: Option<EventTime>` field to the `WindowEvent` variants `KeyboardInput`,
  `PointerMoved`, `PointerEntered`, `PointerLeft`, `MouseWheel`, `PointerButton`, `HoldGesture`,
  `PinchGesture`, `PanGesture`, `DoubleTapGesture`, `RotationGesture` and `TouchpadPressure`. It
  holds the time at which the input occurred. The time has no fixed origin, so it can only be
  compared with other event times from the same event loop.
  To get the time of any event without matching on it, use `WindowEvent::event_time()`.
- Add a `history: Vec<HistoricalMoveEvent>` field to `WindowEvent::PointerMoved`. It holds the
  intermediate samples that the platform coalesced into the event, ordered from oldest to newest.
  It doesn't include the event's own sample. It is filled on Android, iOS and Web, and is empty on
  other platforms.
- `Window::safe_area` now takes a `SafeAreaRegions` argument. Pass `SafeAreaRegions::SYSTEM` to keep
  the previous behavior.
- On Web, coalesced pointer samples from `getCoalescedEvents()` are now reported in
  `WindowEvent::PointerMoved::history`, instead of as separate `WindowEvent::PointerMoved` events.

### Fixed

- On iOS, support UIKit's scene-based life cycle, which applications built with the iOS 27 SDK
  must adopt to launch. It's used when the application's `Info.plist` declares a
  `UIApplicationSceneManifest`, see the `winit-uikit` documentation. `can_create_surfaces` is then
  called once the first window scene has connected, and `destroy_surfaces` once the last one has
  disconnected.
- On X11, fix `Ime::Preedit` not being sent with input methods that update the preedit without
  starting it first, such as Fcitx5.
