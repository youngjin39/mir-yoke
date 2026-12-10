fn main() -> std::process::ExitCode {
    // Warmup answers before admission, without stdin or the worker.
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--mir-warmup")) {
        return std::process::ExitCode::SUCCESS;
    }
    handoff_packet::guard_launcher::run_cli()
}
