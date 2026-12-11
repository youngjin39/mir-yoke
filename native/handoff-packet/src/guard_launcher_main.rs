fn main() -> std::process::ExitCode {
    // Warmup answers before admission, without stdin or the worker.
    if std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsString::from("--mir-warmup")])
    {
        return std::process::ExitCode::SUCCESS;
    }
    if handoff_packet::guard_record_writer::requested(std::env::args_os()) {
        return handoff_packet::guard_record_writer::run();
    }
    #[cfg(unix)]
    if handoff_packet::guard_reprobe::requested(std::env::args_os()) {
        return handoff_packet::guard_reprobe::run();
    }
    handoff_packet::guard_launcher::run_cli()
}
