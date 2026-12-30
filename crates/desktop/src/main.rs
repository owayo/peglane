#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(any(windows, target_os = "macos"))]
rust_i18n::i18n!("locales", fallback = "en");
#[cfg(any(windows, target_os = "macos"))]
mod app;
#[cfg(any(windows, target_os = "macos"))]
mod language;
#[cfg(any(windows, target_os = "macos"))]
mod model;
#[cfg(any(windows, target_os = "macos"))]
mod tray;

#[cfg(any(windows, target_os = "macos"))]
fn main() {
    app::run(std::env::args().any(|flag| flag == "--login" || flag == "--tray"));
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("Peglane Desktop requires Windows or macOS.");
    std::process::exit(1);
}
