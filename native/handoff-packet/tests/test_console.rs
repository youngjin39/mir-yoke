#[cfg(unix)]
#[path = "test_console/prove.rs"]
mod prove;
#[path = "test_console/run.rs"]
mod run;
#[path = "test_console/scenarios.rs"]
mod scenarios;
#[cfg(windows)]
#[path = "test_console/windows.rs"]
mod windows;
