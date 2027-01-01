//! The demo as a binary, for `dx`. The Gradle build uses the `cdylib` in `lib.rs` instead.

fn main() {
    // `::main` is the library crate in `lib.rs`, named so that the Gradle build gets a
    // `libmain.so`. It is empty on other targets, where this binary does nothing.
    #[cfg(target_os = "android")]
    ::main::run();
}
