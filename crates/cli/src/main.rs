fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(peglane_cli::run() as u8)
}
