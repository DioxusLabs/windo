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

## Unreleased

### Added

- Add the `text-input-client` crate with the `TextInputClient` trait: a text document that the
  system's text input reads and edits. It doesn't depend on Winit.
- Add the `windo` and `windo-core` crates: extensions to Winit that work with an unmodified
  `winit-core`. `windo::Handler` extends `ApplicationHandler` and is run with `windo::run_app()`
  or wrapped in `windo::App`. The first extension is `windo::text_input`: text input through a
  `TextInputClient` instead of `WindowEvent::Ime` and `Window::request_ime_update()`.
- Add `windo::Window`, which extends `Window` and is created with `windo::create_window()`:
  `send_ime_update()` tells the system what changed in a text input document, and
  `show_keyboard()` and `hide_keyboard()` control the on-screen keyboard while the document
  keeps focus.
- Add `windo::Handler::keyboard_visibility_changed()`, to learn when the on-screen keyboard is
  shown and what part of the window it covers.
- On macOS, add `winit_appkit::EventLoop::run_handler()`, `run_handler_on_demand()` and
  `pump_handler_events()`, which take a `windo::Handler`. While the handler returns a text input
  document for a window, `NSTextInputClient` reads and edits that document directly, and no
  `WindowEvent::Ime` is sent. `windo::run_app()` uses it.
- On Android, add `winit_android_view::EventLoop::run_handler()`, which takes a `windo::Handler`.
  While the handler returns a text input document for the view, the input method reads and edits
  that document through an `InputConnection`, and the soft keyboard is shown. `windo::run_app()`
  uses it.
- On Android, `winit-android-view`'s window implements `windo::Window`: `show_keyboard()` and
  `hide_keyboard()` show and hide the soft keyboard, and `send_ime_update()` tells the input
  method of changes to the document. The keyboard is reported through
  `Handler::keyboard_visibility_changed()` with the part of the view that it covers.

### Fixed

- On X11, fix `Ime::Preedit` not being sent with input methods that update the preedit without starting it first, such as Fcitx5.
