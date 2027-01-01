//! The demo as a binary, for `dx`. The Gradle build uses the `cdylib` in `lib.rs` instead.

fn main() {
    #[cfg(target_os = "android")]
    ::main::main();
}
