//! RustMTM's hardware provider for macOS.
//!
//! Answers the requests of `wtm_core::hardware`, one JSON object per line on
//! stdin and stdout, from the System Management Controller. With `--control`,
//! as root, it also sets fans, and gives them back to macOS when their lease
//! runs out, when stdin closes, when it is told to stop, and before sleep.
#![forbid(unsafe_code)]

#[cfg(target_os = "macos")]
mod fans;
#[cfg(target_os = "macos")]
mod provider;

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    return provider::run();
    #[cfg(not(target_os = "macos"))]
    {
        eprintln!("This hardware provider is for macOS");
        std::process::ExitCode::FAILURE
    }
}
