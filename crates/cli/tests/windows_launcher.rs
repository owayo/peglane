//! Run a copy of this console executable as the launcher's adjacent CLI.
//! A custom harness lets it receive exactly the production daemon arguments.
#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::{env, fs, process};
    use windows_sys::Win32::System::Console::GetConsoleWindow;

    let exe = env::current_exe()?;
    if exe.ends_with("peglane.exe") {
        assert!(env::args_os().skip(1).eq(["daemon"]));
        assert_eq!(env::current_dir()?, exe.parent().unwrap());
        // SAFETY: GetConsoleWindow takes no arguments and borrows no data.
        assert!(unsafe { GetConsoleWindow() }.is_null());
        process::exit(1234);
    }

    let temp = tempfile::tempdir()?;
    let root = temp.path().join("Peglane test");
    fs::create_dir(&root)?;
    let launcher = root.join("peglane-launcher.exe");
    fs::copy(env!("CARGO_BIN_EXE_peglane-launcher"), &launcher)?;
    fs::copy(exe, root.join("peglane.exe"))?;
    let status = process::Command::new(launcher)
        .current_dir(temp.path())
        .status()?;
    assert_eq!(status.code(), Some(1234));
    Ok(())
}

#[cfg(not(windows))]
fn main() {}
