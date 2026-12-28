//! Windows Task Scheduler runs this GUI-subsystem executable at sign-in.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let mut directory = std::env::current_exe()?;
    directory.pop();
    // Keep the task running so IgnoreNew covers the daemon's entire lifetime.
    let status = Command::new(directory.join("peglane.exe"))
        .arg("daemon")
        .current_dir(directory)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    std::process::exit(status.code().unwrap_or(1))
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Peglane logon launcher requires Windows.");
    std::process::exit(1);
}
