use cfg_aliases::cfg_aliases;

#[allow(clippy::disallowed_macros, reason = "`cfg_aliases!` prints build script directives")]
fn main() {
    // The same conditions as in the `winit` crate.
    cfg_aliases! {
        free_unix: { all(unix, not(target_vendor = "apple"), not(target_os = "android"), not(target_os = "emscripten")) },
        x11_platform: { all(feature = "x11", free_unix, not(target_os = "redox")) },
        wayland_platform: { all(feature = "wayland", free_unix, not(target_os = "redox")) },
    }
}
