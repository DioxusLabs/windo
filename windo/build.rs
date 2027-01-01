use cfg_aliases::cfg_aliases;

#[allow(
    clippy::disallowed_macros,
    reason = "Only relevant for examples and Windo, our usage of println! is fine here."
)]
fn main() {
    // Dummy invocation to enable change-tracking in build scripts.
    println!("cargo:rerun-if-changed=build.rs");

    // Setup cfg aliases.
    cfg_aliases! {
        // Systems.
        android_platform: { all(target_os = "android", any(feature = "android-native-activity", feature = "android-game-activity")) },
        android_view_platform: { all(target_os = "android", feature = "android-view", not(android_platform)) },
        web_platform: { all(target_family = "wasm", target_os = "unknown") },
        macos_platform: { target_os = "macos" },
        ios_platform: { all(target_vendor = "apple", not(target_os = "macos")) },
        windows_platform: { target_os = "windows" },
        free_unix: { all(unix, not(target_vendor = "apple"), not(target_os = "android"), not(target_os = "emscripten")) },
        redox: { target_os = "redox" },

        // Native displays.
        x11_platform: { all(feature = "x11", free_unix, not(redox)) },
        wayland_platform: { all(feature = "wayland", free_unix, not(redox)) },
        orbital_platform: { redox },
        builtin_platform: { any(android_platform, android_view_platform, web_platform, macos_platform,
            ios_platform, windows_platform, x11_platform, wayland_platform, orbital_platform) },
    }

    // Windo defined cfgs.
    println!("cargo:rustc-check-cfg=cfg(unreleased_changelogs)");
}
