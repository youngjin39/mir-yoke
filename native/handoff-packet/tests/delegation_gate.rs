use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

// This test starts its program by itself.
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../src/executor_hooks_windows.rs"]
mod process_job;

#[path = "support/account_home.rs"]
mod account_home;
use account_home::{AccountHome, STALE_LOCK};
#[cfg(unix)]
#[path = "support/executable.rs"]
mod executable;
#[path = "support/refusal_text.rs"]
mod refusal_text;

struct CaseProcess {
    child: Option<std::process::Child>,
    #[cfg(windows)]
    owned: OwnedCaseProcess,
    #[cfg(windows)]
    job: Option<process_job::ProcessJob>,
}

impl CaseProcess {
    fn spawn(command: &mut Command) -> Self {
        #[cfg(windows)]
        let job = {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x4); // CREATE_SUSPENDED
            process_job::ProcessJob::new().unwrap()
        };
        let child = command.spawn().unwrap();
        let process = Self {
            #[cfg(windows)]
            owned: OwnedCaseProcess::new(&child),
            child: Some(child),
            #[cfg(windows)]
            job: Some(job),
        };
        #[cfg(windows)]
        process
            .job
            .as_ref()
            .unwrap()
            .assign_and_resume(process.child.as_ref().unwrap())
            .unwrap();
        process
    }

    fn output(&mut self) -> std::process::Output {
        self.child.take().unwrap().wait_with_output().unwrap()
    }
}

impl Drop for CaseProcess {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            child.wait().expect("reap owned gate process");
        }
        #[cfg(windows)]
        drop(self.job.take());
    }
}

#[cfg(unix)]
#[test]
fn owned_process_is_reaped_on_drop() {
    let base = std::env::var_os("MIR_NATIVE_TEST_SCRATCH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let root = tempfile::tempdir_in(base).unwrap();
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "exec sleep 30"])
        .current_dir(root.path())
        .env("HOME", root.path())
        .env("USERPROFILE", root.path());
    let process = CaseProcess::spawn(&mut command);
    let pid = process.child.as_ref().unwrap().id() as i32;
    drop(process);
    // SAFETY: pid is this test's own child; WNOHANG cannot block.
    let reaped = unsafe { libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) };
    if reaped == 0 {
        // SAFETY: clean up the deliberately surviving child during RED too.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
            libc::waitpid(pid, std::ptr::null_mut(), 0);
        }
    }
    assert_eq!(reaped, -1, "owned child {pid} survived guard cleanup");
}

fn remaining(path: &Path) {
    eprintln!("[gate-diag] inspect path={path:?}");
    match fs::read_dir(path) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let kind = entry.file_type();
                        eprintln!(
                            "[gate-diag] remaining path={:?} type={kind:?}",
                            entry.path()
                        );
                        if kind.is_ok_and(|kind| kind.is_dir()) {
                            remaining(&entry.path());
                        }
                    }
                    Err(error) => eprintln!("[gate-diag] entry parent={path:?}: {error:?}"),
                }
            }
        }
        Err(error) => eprintln!("[gate-diag] read_dir path={path:?}: {error:?}"),
    }
}

fn close_error_details(
    error: &std::io::Error,
    users: std::io::Result<Vec<usize>>,
    metadata: impl Fn(usize) -> String,
) -> String {
    let mut details = format!("close_error={error:?} directory_users={users:?}");
    if let Ok(users) = users {
        for pid in users {
            details.push_str(&format!(
                "\n[gate-diag] directory_user pid={pid} {}",
                metadata(pid)
            ));
        }
    }
    details
}

#[test]
fn injected_close_error_metadata() {
    let error = std::io::Error::other("injected sharing violation");
    let details = close_error_details(&error, Ok(vec![17, 23]), |pid| {
        if pid == 17 {
            "image=Ok(\"holder.exe\") parent=Ok(7)".into()
        } else {
            "image=Err(access denied) parent=Err(process exited)".into()
        }
    });
    for expected in [
        "injected sharing violation",
        "Ok([17, 23])",
        "pid=17 image=Ok(\"holder.exe\") parent=Ok(7)",
        "pid=23 image=Err(access denied) parent=Err(process exited)",
    ] {
        assert!(details.contains(expected), "{details}");
    }
    let failed = close_error_details(&error, Err(std::io::Error::other("query failed")), |_| {
        panic!("metadata must not run after directory query failure")
    });
    assert!(failed.contains("query failed"), "{failed}");
}
#[cfg(windows)]
fn process_metadata(pid: usize) -> String {
    use std::{
        ffi::c_void,
        os::windows::{
            ffi::OsStringExt,
            io::{FromRawHandle, OwnedHandle},
        },
    };
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(
            handle: *mut c_void,
            flags: u32,
            name: *mut u16,
            size: *mut u32,
        ) -> i32;
    }
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            handle: *mut c_void,
            class: u32,
            info: *mut c_void,
            size: u32,
            returned: *mut u32,
        ) -> i32;
    }
    // SAFETY: read-only limited-query handle, owned once below; no inheritance.
    let handle = unsafe { OpenProcess(0x1000, 0, pid as u32) };
    if handle.is_null() {
        return format!("open_process=Err({:?})", std::io::Error::last_os_error());
    }
    // SAFETY: successful OpenProcess returns an owned, non-null process handle.
    let _owned = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut name = vec![0u16; 32768];
    let mut length = name.len() as u32;
    // SAFETY: live handle and writable buffer with its exact capacity.
    let image =
        if unsafe { QueryFullProcessImageNameW(handle, 0, name.as_mut_ptr(), &mut length) } == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(std::ffi::OsString::from_wide(&name[..length as usize]))
        };
    // Class 0 PROCESS_BASIC_INFORMATION: status, PEB, affinity, priority, PID,
    // parent PID, each in one pointer-aligned slot on supported Windows targets.
    let mut basic = [0usize; 6];
    // SAFETY: live handle, correctly sized/aligned initialized class 0 buffer;
    // the optional return length is null. No pointers escape the call.
    let status = unsafe {
        NtQueryInformationProcess(
            handle,
            0,
            basic.as_mut_ptr().cast(),
            std::mem::size_of_val(&basic) as u32,
            std::ptr::null_mut(),
        )
    };
    let parent = if status < 0 {
        Err(format!("NtQueryInformationProcess status={status:#x}"))
    } else {
        Ok(basic[5])
    };
    format!("image={image:?} parent={parent:?}")
}

#[cfg(windows)]
fn directory_users(path: &Path, capacity: usize) -> std::io::Result<Vec<usize>> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::{
        Wdk::Storage::FileSystem::{FileProcessIdsUsingFileInformation, NtQueryInformationFile},
        Win32::{Storage::FileSystem::*, System::IO::IO_STATUS_BLOCK},
    };
    let directory = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    // ULONG count followed by pointer-aligned ULONG_PTR process IDs. The
    // diagnostic's own runner PID is expected because of this scoped handle.
    let mut buffer = vec![0usize; capacity];
    let mut iosb = IO_STATUS_BLOCK::default();
    // SAFETY: valid synchronous handle, aligned initialized buffer, exact byte
    // capacity, live IO_STATUS_BLOCK; no pointers escape this call.
    let status = unsafe {
        NtQueryInformationFile(
            directory.as_raw_handle(),
            &mut iosb,
            buffer.as_mut_ptr().cast(),
            std::mem::size_of_val(buffer.as_slice()) as u32,
            FileProcessIdsUsingFileInformation,
        )
    };
    if status < 0 {
        return Err(std::io::Error::other(format!(
            "NtQueryInformationFile status={status:#x}"
        )));
    }
    let count = buffer.first().copied().unwrap_or_default() as u32 as usize;
    if count >= buffer.len() || iosb.Information < (count + 1) * size_of::<usize>() {
        return Err(std::io::Error::other("incomplete directory user list"));
    }
    Ok(buffer[1..count + 1].to_vec())
}

#[cfg(windows)]
struct OwnedCaseProcess {
    pid: u32,
    handle: std::os::windows::io::OwnedHandle,
}

#[cfg(windows)]
impl OwnedCaseProcess {
    fn new(child: &std::process::Child) -> Self {
        use std::os::windows::io::AsHandle;
        Self {
            pid: child.id(),
            // Pin the exact process, even after wait_with_output consumes Child.
            // A directory query or matching image/parent never grants ownership.
            handle: child.as_handle().try_clone_to_owned().unwrap(),
        }
    }

    fn wait_until(&self, deadline: Instant) -> std::io::Result<()> {
        use std::{ffi::c_void, os::windows::io::AsRawHandle};
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        }
        let milliseconds = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min((u32::MAX - 1) as u128) as u32;
        // SAFETY: the retained handle belongs to this exact spawned child and
        // remains live for this finite wait; never reopen a discovered PID.
        match unsafe { WaitForSingleObject(self.handle.as_raw_handle(), milliseconds) } {
            0 => Ok(()),
            258 => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "owned case process pid={} cleanup deadline expired",
                    self.pid
                ),
            )),
            result => Err(std::io::Error::other(format!(
                "owned case process pid={} wait={result:#x}: {:?}",
                self.pid,
                std::io::Error::last_os_error()
            ))),
        }
    }
}

// PC7 observed ~27s spawns (one ~52s); allow one 60s cleanup budget, not a
// timeout per discovered PID. Process creation/output collection is separate.
#[cfg(windows)]
const CLEANUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

#[cfg(windows)]
fn reap_directory_holders(
    path: &Path,
    process: &mut CaseProcess,
    deadline: Instant,
) -> std::io::Result<()> {
    drop(process.job.take());
    process.owned.wait_until(deadline)?;
    loop {
        let holders: Vec<_> = directory_users(path, 1024)?
            .into_iter()
            // The query's own temporary directory handle belongs to the runner.
            .filter(|pid| *pid != std::process::id() as usize)
            .collect();
        let foreign: Vec<_> = holders
            .iter()
            .filter(|pid| **pid != process.owned.pid as usize)
            .map(|pid| format!("pid={pid} {}", process_metadata(*pid)))
            .collect();
        if !foreign.is_empty() {
            return Err(std::io::Error::other(format!(
                "foreign case directory holders root={path:?} owned_pid={}: {}",
                process.owned.pid,
                foreign.join("; ")
            )));
        }
        if holders.is_empty() {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "owned case directory holder pid={} root={path:?} cleanup deadline expired: {}",
                    process.owned.pid,
                    process_metadata(process.owned.pid as usize)
                ),
            ));
        }
        // Only the pinned owned process remains; wait for its directory handle
        // teardown under the same deadline, then query again before real removal.
        std::thread::sleep(remaining.min(std::time::Duration::from_millis(10)));
    }
}

#[cfg(windows)]
#[test]
fn windows_cleanup_rejects_foreign_gate() {
    let base = std::env::var_os("MIR_NATIVE_TEST_SCRATCH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let directory = tempfile::tempdir_in(base).unwrap();
    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_delegation-gate"));
        command
            .current_dir(directory.path())
            .env("HOME", directory.path())
            .env_remove("CLAUDE_PROJECT_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    };
    // Both children have the same image and parent. The foreign child is alive
    // with stdin held open, so accepting it would reproduce PC7's false wait.
    let mut foreign = CaseProcess::spawn(&mut command());
    let foreign_pid = foreign.owned.pid;
    let timeout = foreign.owned.wait_until(Instant::now()).unwrap_err();
    assert_eq!(timeout.kind(), std::io::ErrorKind::TimedOut);
    assert!(timeout.to_string().contains(&format!("pid={foreign_pid}")));
    let mut owned = CaseProcess::spawn(command().arg("--mir-warmup"));
    assert!(owned.output().status.success());
    let error = reap_directory_holders(
        directory.path(),
        &mut owned,
        Instant::now() + CLEANUP_TIMEOUT,
    )
    .unwrap_err()
    .to_string();
    for expected in [
        "foreign case directory holders".to_owned(),
        format!("pid={foreign_pid}"),
        format!("image=Ok({:?})", env!("CARGO_BIN_EXE_delegation-gate")),
        format!("parent=Ok({})", std::process::id()),
    ] {
        assert!(error.contains(&expected), "{error}");
    }
    assert!(
        foreign
            .child
            .as_mut()
            .unwrap()
            .try_wait()
            .unwrap()
            .is_none()
    );
    foreign
        .child
        .as_mut()
        .unwrap()
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"tool_name":"Read"}"#)
        .unwrap();
    assert!(foreign.output().status.success());
    reap_directory_holders(
        directory.path(),
        &mut foreign,
        Instant::now() + CLEANUP_TIMEOUT,
    )
    .unwrap();
    drop(owned);
    drop(foreign);
    directory.close().unwrap();
}

#[cfg(windows)]
#[test]
fn windows_directory_users() {
    use std::io::Read;
    if std::env::var("MIR_GATE_HOLDER").as_deref() == Ok("1") {
        std::io::stderr().write_all(b"R").unwrap();
        std::io::stdin().read_to_end(&mut Vec::new()).unwrap();
        return;
    }
    let base = std::env::var_os("MIR_NATIVE_TEST_SCRATCH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let directory = tempfile::tempdir_in(base).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "windows_directory_users", "--nocapture"])
        .current_dir(directory.path())
        .env("HOME", directory.path())
        .env("MIR_GATE_HOLDER", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pid = child.id() as usize;
    let ready = child.stderr.take().unwrap().read_exact(&mut [0u8]);
    let close = fs::remove_dir(directory.path());
    let users = directory_users(directory.path(), 1024);
    let metadata = process_metadata(pid);
    let invalid = process_metadata(0);
    let short = directory_users(directory.path(), 0);
    let missing = directory_users(&directory.path().join("absent"), 1024);
    drop(child.stdin.take());
    let status = child.wait().unwrap();
    drop(child);
    directory.close().unwrap();
    assert!(ready.is_ok() && status.success());
    assert!(
        metadata.contains(&format!("parent=Ok({})", std::process::id())),
        "{metadata}"
    );
    assert!(
        metadata.contains(&format!("image=Ok({:?})", std::env::current_exe().unwrap())),
        "{metadata}"
    );
    assert!(invalid.contains("open_process=Err("), "{invalid}");
    assert_eq!(close.unwrap_err().raw_os_error(), Some(32));
    assert!(
        users.as_ref().is_ok_and(|users| users.contains(&pid)),
        "{users:?}"
    );
    assert!(
        short
            .unwrap_err()
            .to_string()
            .starts_with("NtQueryInformationFile status=")
    );
    assert_eq!(missing.unwrap_err().kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn spawn_boundary_probe() {
    if std::env::var("MIR_GATE_DIAG").as_deref() != Ok("1") {
        return;
    }
    let start = Instant::now();
    for stream in ["stdin", "stdout", "stderr"] {
        eprintln!(
            "[gate-diag] probe=pipe stream={stream} stage=begin elapsed_us={}",
            start.elapsed().as_micros()
        );
        let pipe = std::io::pipe().unwrap();
        eprintln!(
            "[gate-diag] probe=pipe stream={stream} stage=done elapsed_us={}",
            start.elapsed().as_micros()
        );
        drop(pipe);
    }
    let base = std::env::var_os("MIR_NATIVE_TEST_SCRATCH")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let directory = tempfile::tempdir_in(base).unwrap();
    for piped in [false, true] {
        let stdio = || if piped { Stdio::piped() } else { Stdio::null() };
        let mut command = Command::new(env!("CARGO_BIN_EXE_delegation-gate"));
        command
            .arg("--mir-warmup")
            .current_dir(directory.path())
            .env("HOME", directory.path())
            .stdin(stdio())
            .stdout(stdio())
            .stderr(stdio());
        eprintln!(
            "[gate-diag] probe=warmup piped={piped} stage=spawn_call elapsed_us={} command={command:?}",
            start.elapsed().as_micros()
        );
        let child = command.spawn().unwrap();
        eprintln!(
            "[gate-diag] probe=warmup piped={piped} stage=spawn_done elapsed_us={} gate_pid={}",
            start.elapsed().as_micros(),
            child.id()
        );
        assert!(child.wait_with_output().unwrap().status.success());
    }
    directory.close().unwrap();
}

#[test]
fn diagnostic_opt_in() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/delegation-gate.json")).unwrap();
    for enabled in [false, true] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "decision_fixtures", "--nocapture"])
            .env_remove("MIR_GATE_DIAG");
        if enabled {
            command.env("MIR_GATE_DIAG", "1");
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let log = String::from_utf8(output.stderr).unwrap();
        for stage in [
            "spawn_begin",
            "command_ready",
            "spawn_call",
            "spawn_done",
            "stdin_closed",
            "wait_done",
            "close_begin",
            "close_done",
        ] {
            assert_eq!(
                log.matches(&format!("stage={stage} ")).count(),
                if enabled { cases.len() } else { 0 },
                "stage={stage}, enabled={enabled}: {log}"
            );
        }
    }
}

#[test]
fn decision_fixtures() {
    let cases: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/delegation-gate.json")).unwrap();
    assert_eq!(cases.len(), 66);
    let mut replayed: BTreeSet<_> = cases.iter().map(|case| case["name"].as_str()).collect();
    replayed.insert(Some("without_jq")); // The gate no longer starts jq.
    let captured = captured_streams();
    assert_eq!(
        replayed,
        captured.keys().map(|name| Some(&**name)).collect()
    );
    check_decision_fixtures(&cases);
}

/// The exact input and streams of every decision, recorded by `tests/fixtures/g6`.
fn captured_streams() -> serde_json::Map<String, Value> {
    let mut fixture: Value = serde_json::from_str(&refusal_text::current(include_str!(
        "fixtures/g6/delegation.json"
    )))
    .unwrap();
    serde_json::from_value(fixture["cases"].take()).unwrap()
}

#[cfg(unix)]
fn launcher(project: &Path, path: &Path, payload: &[u8]) -> std::process::Output {
    let input = project.join("stdin");
    fs::write(&input, payload).unwrap();
    Command::new("/bin/bash")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../.claude/hooks/sub-agent-policy-gate.sh"
        ))
        .env_clear()
        .env("HOME", project)
        .env("PATH", path)
        .env("CLAUDE_PROJECT_DIR", project)
        .stdin(fs::File::open(input).unwrap())
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn launcher_starts_only_a_regular_executable_gate() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let payload = b" \x00{\"tool_name\":\"Read\"}\r\n\n";
    for kind in [
        "executable",
        "exe",
        "real gate",
        "missing",
        "symlink",
        "nonexecutable",
        "directory",
    ] {
        let temp = tempfile::tempdir().unwrap();
        // Neither jq nor Python nor any other program is on the launcher's path.
        let path = temp.path().join("path");
        fs::create_dir(&path).unwrap();
        let gate = temp.path().join(".mir/bin").join(if kind == "exe" {
            "delegation-gate.exe"
        } else {
            "delegation-gate"
        });
        fs::create_dir_all(gate.parent().unwrap()).unwrap();
        let place = |path: &Path, body: &str, mode: u32| {
            executable::write(path, body).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };
        let echo = "#!/bin/sh\nexec /bin/cat >&2\n";
        match kind {
            "missing" => {}
            "directory" => fs::create_dir(&gate).unwrap(),
            "symlink" => {
                let target = temp.path().join("marker");
                place(&target, echo, 0o755);
                symlink(target, &gate).unwrap();
            }
            "real gate" => {
                let gate_binary = env!("CARGO_BIN_EXE_delegation-gate");
                place(&gate, &format!("#!/bin/sh\nexec '{gate_binary}'\n"), 0o755);
            }
            "nonexecutable" => place(&gate, echo, 0o644),
            _ => place(&gate, echo, 0o755),
        }
        if kind == "real gate" {
            let output = launcher(temp.path(), &path, br#"{"tool_name":"Read"}"#);
            assert_eq!(output.status.code(), Some(0), "{output:?}");
            assert!(output.stdout.is_empty(), "{output:?}");
            assert!(output.stderr.is_empty(), "{output:?}");
            continue;
        }
        let output = launcher(temp.path(), &path, payload);
        assert!(output.stdout.is_empty(), "{kind}: {output:?}");
        if matches!(kind, "executable" | "exe") {
            assert_eq!(output.status.code(), Some(0), "{kind}: {output:?}");
            assert_eq!(output.stderr, payload, "{kind}");
        } else {
            assert_eq!(output.status.code(), Some(2), "{kind}: {output:?}");
            let refusal = String::from_utf8(output.stderr).unwrap();
            assert!(
                refusal.contains("native delegation-gate"),
                "{kind}: {refusal}"
            );
            assert!(refusal.len() < 512, "{kind}: {refusal}");
        }
    }
}

const ADR_85_DENIAL: &str = "[mir BLOCKED] delegation.claude_sub_agent_codex_launch=forbidden: Codex work is never started through a Claude sub-agent (agent codex:codex-rescue, command /codex:rescue). Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...\n";
const MODES: [&str; 7] = [
    "force_codex",
    "force_claude",
    "select",
    "per_project",
    "unrestricted",
    "user_command_priority",
    "obey_user",
];

#[test]
fn adr_85_launcher_denial_without_valid_policy() {
    check_decision_fixtures(&[
        json!({
            "name": "ADR-85 missing policy", "code": 2, "launcher_denial": true,
            "payload": {"tool_name": "Agent", "tool_input": {"subagent_type": "codex:codex-rescue"}}
        }),
        json!({
            "name": "ADR-85 malformed policy", "code": 2, "launcher_denial": true,
            "raw_policy": r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"allowed"}}{"#,
            "warning": "invalid JSON object",
            "payload": {"tool_name": "Agent", "tool_input": {"subagent_type": "codex:codex-rescue"}}
        }),
    ]);
}

#[test]
fn adr_85_launcher_denial_in_every_mode_with_or_without_escape() {
    for mode in MODES {
        for escape in ["0", "1"] {
            check_decision_fixtures(&[json!({
                "name": format!("ADR-85 absent permission, {mode}, escape={escape}"),
                "mode": mode, "r3": escape, "code": 2, "launcher_denial": true,
                "payload": {"tool_name": "Agent", "tool_input": {"subagent_type": "codex:codex-rescue"}}
            })]);
        }
    }
}

#[test]
fn adr_85_launcher_tool_and_name_variants() {
    for (tool, name) in [
        ("Task", "codex:codex-rescue"),
        ("Agent", "Codex:Codex-Rescue"),
        ("Agent", " codex:codex-rescue "),
        ("Agent", "codex-rescue"),
    ] {
        check_decision_fixtures(&[json!({
            "name": format!("ADR-85 {tool}/{name:?}"), "mode": "select",
            "code": 2, "launcher_denial": true,
            "payload": {"tool_name": tool, "tool_input": {"subagent_type": name}}
        })]);
    }
}

#[test]
fn adr_85_permission_is_exact_and_respects_mode() {
    for value in [json!("Allowed"), json!(" allowed"), json!(true), json!(1)] {
        check_decision_fixtures(&[json!({
            "name": format!("ADR-85 inexact permission {value}"), "code": 2,
            "launcher_denial": true,
            "raw_policy": json!({"delegation": {
                "mode": "select", "claude_sub_agent_codex_launch": value
            }}).to_string(),
            "payload": {"tool_name": "Agent", "tool_input": {"subagent_type": "codex:codex-rescue"}}
        })]);
    }
    for mode in MODES {
        for escape in ["0", "1"] {
            let blocked = mode == "force_codex" && escape == "0";
            check_decision_fixtures(&[json!({
                "name": format!("ADR-85 exact permission, {mode}, escape={escape}"),
                "r3": escape, "code": if blocked { 2 } else { 0 },
                "expected_hint": blocked.then_some("mode=force_codex:"),
                "advisory": mode == "force_codex" && escape == "1",
                "raw_policy": json!({"delegation": {
                    "mode": mode, "claude_sub_agent_codex_launch": "allowed"
                }}).to_string(),
                "payload": {"tool_name": "Agent", "tool_input": {"subagent_type": "codex:codex-rescue"}}
            })]);
        }
    }
}

#[test]
fn adr_85_permission_comes_from_the_account_file() {
    let allow = json!({"delegation": {
        "mode": "select", "claude_sub_agent_codex_launch": "allowed"
    }});
    let select = json!({"delegation": {"mode": "select"}});
    let payload =
        json!({"tool_name": "Agent", "tool_input": {"subagent_type": "codex:codex-rescue"}});
    check_decision_fixtures(&[
        json!({
            "name": "ADR-85 named file allows in the account file's place", "mode": "select",
            "overlay": allow, "payload": payload, "code": 0
        }),
        json!({
            "name": "ADR-85 lock-shaped permission in the account file",
            "raw_policy": json!({"policy": allow}).to_string(), "payload": payload,
            "code": 2, "launcher_denial": true
        }),
        json!({
            "name": "ADR-85 account permission with no named file",
            "raw_policy": allow.to_string(), "payload": payload, "code": 0
        }),
        json!({
            "name": "ADR-85 local file cannot allow",
            "raw_local_policy": allow.to_string(), "payload": payload,
            "code": 2, "launcher_denial": true
        }),
        json!({
            "name": "ADR-85 overlay permission wins over local policy",
            "local_mode": "force_codex", "overlay": allow, "payload": payload, "code": 0
        }),
        json!({
            "name": "ADR-85 overlay shadows account permission",
            "raw_policy": allow.to_string(), "overlay": {"mode": "select"},
            "payload": payload, "code": 2, "launcher_denial": true
        }),
        json!({
            "name": "ADR-85 malformed overlay shadows account permission",
            "raw_policy": allow.to_string(), "raw_overlay": "{", "payload": payload,
            "code": 2, "launcher_denial": true, "warning": "invalid JSON object"
        }),
        json!({
            "name": "ADR-85 overlay needs no other file", "overlay": allow,
            "payload": payload, "code": 0
        }),
        json!({
            "name": "ADR-85 permission needs one document, allowed last",
            "raw_policy": format!("{select}{allow}"), "payload": payload,
            "code": 2, "launcher_denial": true, "warning": "invalid JSON object"
        }),
        json!({
            "name": "ADR-85 permission needs one document, allowed first",
            "raw_policy": format!("{allow}{select}"), "payload": payload,
            "code": 2, "launcher_denial": true, "warning": "invalid JSON object"
        }),
    ]);
}

#[test]
fn adr_85_other_agent_and_tool_behavior() {
    for mode in MODES {
        for escape in ["0", "1"] {
            let blocked = mode == "force_codex" && escape == "0";
            check_decision_fixtures(&[json!({
                "name": format!("ADR-85 other agent, {mode}, escape={escape}"),
                "mode": mode, "r3": escape, "code": if blocked { 2 } else { 0 },
                "expected_hint": blocked.then_some("mode=force_codex:"),
                "advisory": mode == "force_codex" && escape == "1",
                "payload": {"tool_name": "Agent", "tool_input": {"subagent_type": "reviewer"}}
            })]);
        }
    }
    check_decision_fixtures(&[json!({
        "name": "ADR-85 other tool", "mode": "force_codex", "code": 0,
        "payload": {"tool_name": "Read", "tool_input": {"subagent_type": "codex:codex-rescue"}}
    })]);
}

fn check_decision_fixtures(cases: &[Value]) {
    let streams = captured_streams();
    for case in cases {
        let captured = case["name"].as_str().and_then(|name| streams.get(name));
        let base = std::env::var_os("MIR_NATIVE_TEST_SCRATCH")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let directory = tempfile::Builder::new()
            .prefix("delegation-gate-")
            .tempdir_in(base)
            .unwrap();
        let root = directory.path();
        let diagnostic_root = root.to_owned();
        let start = Instant::now();
        let diag = |stage: &str, detail: &str| {
            if std::env::var("MIR_GATE_DIAG").as_deref() == Ok("1") {
                eprintln!(
                    "[gate-diag] case={} stage={stage} unix_ms={:?} elapsed_us={} root={diagnostic_root:?} runner_pid={} cwd={:?} {detail}",
                    case["name"],
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis()),
                    start.elapsed().as_micros(),
                    std::process::id(),
                    std::env::current_dir()
                );
            }
        };
        fs::create_dir_all(root.join("config")).unwrap();
        // Neither file of the older contract decides anything any more.
        fs::write(root.join("config/model-routing.lock.json"), STALE_LOCK).unwrap();
        let account = AccountHome::new();
        let mode = &case["mode"];
        if let Some(raw) = case["raw_policy"].as_str() {
            account.set(Some(raw));
        } else if !mode.is_null() && case["no_policy"] != true && case["broken_policy"] != true {
            let data = if case["source"] == "flat" {
                json!({"mode":mode})
            } else {
                json!({"delegation":{"mode":mode}})
            };
            account.set(Some(&data.to_string()));
        }
        if case["directory_policy"] == true {
            account.set(None);
            fs::create_dir(account.file()).unwrap();
        }
        if let Some(local) = case.get("local_mode") {
            fs::write(
                root.join("config/sub-agent-policy.json"),
                json!({"mode":local}).to_string(),
            )
            .unwrap();
        }
        if let Some(raw) = case["raw_local_policy"].as_str() {
            fs::write(root.join("config/sub-agent-policy.json"), raw).unwrap();
        }
        let overlay = root.join("overlay.json");
        if let Some(data) = case.get("overlay") {
            fs::write(&overlay, data.to_string()).unwrap();
        }
        if let Some(raw) = case["raw_overlay"].as_str() {
            fs::write(&overlay, raw).unwrap();
        }
        diag("spawn_begin", "grandchildren=none_by_source_audit");
        let mut command = Command::new(env!("CARGO_BIN_EXE_delegation-gate"));
        command
            .current_dir(root)
            .env("HOME", root)
            .env_remove("CLAUDE_PROJECT_DIR")
            .env("MIR_SUB_AGENT_POLICY", &overlay)
            .env("MIR_R3_FALLBACK", case["r3"].as_str().unwrap_or("0"))
            .env(
                "MIR_CODEX_MAIN",
                if case["main"] == true { "1" } else { "0" },
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        account.apply(&mut command);
        diag(
            "command_ready",
            &format!(
                "program={:?} argv={:?} child_cwd={:?}",
                command.get_program(),
                command.get_args().collect::<Vec<_>>(),
                command.get_current_dir()
            ),
        );
        diag("spawn_call", "stdio=piped,piped,piped");
        let mut process = CaseProcess::spawn(&mut command);
        let child = process.child.as_mut().unwrap();
        let gate_pid = child.id();
        diag("spawn_done", &format!("gate_pid={gate_pid}"));
        let input = captured
            .and_then(|record| record["stdin"].as_str())
            .or(case["raw"].as_str())
            .map(str::to_owned)
            .unwrap_or_else(|| case["payload"].to_string());
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        diag("stdin_closed", &format!("gate_pid={gate_pid}"));
        let output = process.output();
        diag(
            "wait_done",
            &format!("gate_pid={gate_pid} status={:?}", output.status),
        );
        assert_eq!(
            output.status.code(),
            Some(case["code"].as_i64().unwrap() as i32),
            "{}: {:?}",
            case["name"],
            output
        );
        let mut error = String::from_utf8(output.stderr).unwrap();
        // The file in the account file's place, and the line for it when it is invalid.
        let file = if overlay.is_file() {
            overlay.clone()
        } else {
            account.file()
        };
        if let Some(record) = captured {
            let named = file.to_str().unwrap();
            let quoted = json!(named).to_string();
            let expected = &record["expected"];
            let stream = |name: &str, file: &str| {
                let text = expected[name].as_str().unwrap();
                text.replace("${POLICY_FILE}", file)
            };
            assert_eq!(expected["exit"], case["code"], "{}", case["name"]);
            assert_eq!(error, stream("stderr", named), "{}", case["name"]);
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                stream("stdout", quoted.trim_matches('"')),
                "{}",
                case["name"]
            );
        }
        let warning = case["warning"]
            .as_str()
            .map(|reason| format!("{} (delegation): {reason}", file.display()));
        match warning {
            Some(warning) if case["code"] == 0 => {
                assert_eq!(
                    output.stdout.iter().filter(|&&byte| byte == b'\n').count(),
                    1
                );
                let line: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(line, json!({"continue": true, "systemMessage": warning}));
            }
            Some(warning) => {
                assert!(output.stdout.is_empty());
                let rest = error.strip_prefix(&format!("{warning}\n"));
                error = rest.unwrap_or_else(|| panic!("{error}")).to_owned();
            }
            None => assert!(output.stdout.is_empty(), "{}", case["name"]),
        }
        if let Some(hint) = case["expected_hint"]
            .as_str()
            .filter(|hint| !refusal_text::left(hint))
        {
            assert!(error.contains(hint), "{error}");
        }
        if error.starts_with("[mir BLOCKED] sub-agent-policy mode=force_codex:") {
            assert!(
                error.contains("codex-companion.mjs task --background"),
                "{error}"
            );
            assert!(
                !error.contains("codex-rescue") && !error.contains("/codex:rescue"),
                "{error}"
            );
            let change = format!(
                " The mode is set in {} (delegation.mode); change it there.\n",
                file.display()
            );
            assert!(error.ends_with(&change), "{error}");
            assert!(
                !error.contains("model-routing.lock.json") && !error.contains("redeploy"),
                "{error}"
            );
        }
        if case["launcher_denial"] == true {
            assert_eq!(error, ADR_85_DENIAL, "{}", case["name"]);
        } else if case["advisory"] == true {
            assert_eq!(
                error,
                "[mir ADVISORY] force_codex Agent/Task escape via MIR_R3_FALLBACK=1\n"
            );
        } else if case["code"] == 0 {
            assert!(error.is_empty(), "{error}");
        } else if case["malformed"] == true {
            assert!(error.contains("Malformed PreToolUse payload"), "{error}");
        } else {
            assert!(error.starts_with("[mir BLOCKED]"), "{error}");
        }
        #[cfg(windows)]
        reap_directory_holders(root, &mut process, Instant::now() + CLEANUP_TIMEOUT).unwrap();
        drop(process);
        // The owned process and its Windows job are closed before cleanup.
        // Preserve the exact OS error and remaining entries; do not retry away
        // a sharing violation or attribute it to an unobserved external holder.
        let path = root.to_owned();
        diag(
            "close_begin",
            &format!("gate_pid={gate_pid} operation=TempDir.close/remove_dir_all"),
        );
        directory.close().unwrap_or_else(|error| {
            diag(
                "close_error",
                &format!("gate_pid={gate_pid} error={error:?} ({error})"),
            );
            #[cfg(windows)]
            eprintln!("[gate-diag] directory_users root={path:?} runner_pid={} gate_pid={gate_pid} details={}", std::process::id(), close_error_details(&error, directory_users(&path, 1024), process_metadata));
            remaining(&path);
            panic!(
                "cleanup case={} root={} runner_pid={} gate_pid={} cwd={:?}: {error:?} ({error})",
                case["name"],
                path.display(),
                std::process::id(),
                gate_pid,
                std::env::current_dir()
            );
        });
        diag("close_done", &format!("gate_pid={gate_pid}"));
    }
}

// Captured from the standalone binary at 813d653c, with each document moved from the lock to the
// account file: `{ACCOUNT}` stands for its path. The refusal names only the direct start of
// Codex: the command of that day has left. The plugin integration tests read the same JSON
// table so both entrypoints use this frozen oracle.
const SHARED_VECTORS: &str = r###"
{
  "stderr": [
    "[mir BLOCKED] delegation.claude_sub_agent_codex_launch=forbidden: Codex work is never started through a Claude sub-agent (agent codex:codex-rescue, command /codex:rescue). Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...\n",
    "[mir BLOCKED] sub-agent-policy mode=force_codex: A Claude sub-agent is not a delegation backend. Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ... (with policy --model/--effort) for in-repo code/TDD/review writes. Raw codex exec is banned by ADR-69. Only the user can allow a Claude sub-agent for a session. The mode is set in {ACCOUNT} (delegation.mode); change it there.\n",
    "[mir ADVISORY] force_codex Agent/Task escape via MIR_R3_FALLBACK=1\n",
    "",
    "[PreToolUse BLOCK] Malformed PreToolUse payload for filter: .tool_name\n",
    "{ACCOUNT} (delegation): invalid JSON object\n[mir BLOCKED] delegation.claude_sub_agent_codex_launch=forbidden: Codex work is never started through a Claude sub-agent (agent codex:codex-rescue, command /codex:rescue). Start Codex directly from the shell tool: node <Claude home>/plugins/cache/openai-codex/codex/<version>/scripts/codex-companion.mjs task --background ...\n"
  ],
  "cases": [
    ["force_codex/missing/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\"}}", false, 2, 0],
    ["force_codex/malformed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", false, 2, 5],
    ["force_codex/inexact/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", false, 2, 0],
    ["force_codex/forbidden/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", false, 2, 0],
    ["force_codex/allowed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", false, 2, 1],
    ["force_codex/missing/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\"}}", true, 2, 0],
    ["force_codex/malformed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", true, 2, 5],
    ["force_codex/inexact/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", true, 2, 0],
    ["force_codex/forbidden/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["force_codex/allowed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", true, 0, 2],
    ["force_claude/missing/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_claude\"}}", false, 2, 0],
    ["force_claude/malformed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_claude\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", false, 2, 5],
    ["force_claude/inexact/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_claude\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", false, 2, 0],
    ["force_claude/forbidden/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_claude\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", false, 2, 0],
    ["force_claude/allowed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_claude\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", false, 0, 3],
    ["force_claude/missing/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_claude\"}}", true, 2, 0],
    ["force_claude/malformed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_claude\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", true, 2, 5],
    ["force_claude/inexact/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_claude\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", true, 2, 0],
    ["force_claude/forbidden/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_claude\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["force_claude/allowed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_claude\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", true, 0, 3],
    ["select/missing/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\"}}", false, 2, 0],
    ["select/malformed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", false, 2, 5],
    ["select/inexact/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", false, 2, 0],
    ["select/forbidden/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", false, 2, 0],
    ["select/allowed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", false, 0, 3],
    ["select/missing/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\"}}", true, 2, 0],
    ["select/malformed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", true, 2, 5],
    ["select/inexact/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", true, 2, 0],
    ["select/forbidden/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["select/allowed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", true, 0, 3],
    ["per_project/missing/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"per_project\"}}", false, 2, 0],
    ["per_project/malformed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"per_project\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", false, 2, 5],
    ["per_project/inexact/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"per_project\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", false, 2, 0],
    ["per_project/forbidden/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"per_project\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", false, 2, 0],
    ["per_project/allowed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"per_project\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", false, 0, 3],
    ["per_project/missing/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"per_project\"}}", true, 2, 0],
    ["per_project/malformed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"per_project\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", true, 2, 5],
    ["per_project/inexact/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"per_project\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", true, 2, 0],
    ["per_project/forbidden/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"per_project\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["per_project/allowed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"per_project\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", true, 0, 3],
    ["unrestricted/missing/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"unrestricted\"}}", false, 2, 0],
    ["unrestricted/malformed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"unrestricted\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", false, 2, 5],
    ["unrestricted/inexact/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"unrestricted\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", false, 2, 0],
    ["unrestricted/forbidden/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"unrestricted\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", false, 2, 0],
    ["unrestricted/allowed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"unrestricted\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", false, 0, 3],
    ["unrestricted/missing/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"unrestricted\"}}", true, 2, 0],
    ["unrestricted/malformed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"unrestricted\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", true, 2, 5],
    ["unrestricted/inexact/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"unrestricted\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", true, 2, 0],
    ["unrestricted/forbidden/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"unrestricted\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["unrestricted/allowed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"unrestricted\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", true, 0, 3],
    ["user_command_priority/missing/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"user_command_priority\"}}", false, 2, 0],
    ["user_command_priority/malformed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"user_command_priority\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", false, 2, 5],
    ["user_command_priority/inexact/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"user_command_priority\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", false, 2, 0],
    ["user_command_priority/forbidden/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"user_command_priority\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", false, 2, 0],
    ["user_command_priority/allowed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"user_command_priority\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", false, 0, 3],
    ["user_command_priority/missing/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"user_command_priority\"}}", true, 2, 0],
    ["user_command_priority/malformed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"user_command_priority\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", true, 2, 5],
    ["user_command_priority/inexact/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"user_command_priority\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", true, 2, 0],
    ["user_command_priority/forbidden/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"user_command_priority\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["user_command_priority/allowed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"user_command_priority\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", true, 0, 3],
    ["obey_user/missing/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"obey_user\"}}", false, 2, 0],
    ["obey_user/malformed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"obey_user\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", false, 2, 5],
    ["obey_user/inexact/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"obey_user\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", false, 2, 0],
    ["obey_user/forbidden/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"obey_user\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", false, 2, 0],
    ["obey_user/allowed/escape=0", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"obey_user\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", false, 0, 3],
    ["obey_user/missing/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"obey_user\"}}", true, 2, 0],
    ["obey_user/malformed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"obey_user\",\"claude_sub_agent_codex_launch\":\"allowed\"}}{", true, 2, 5],
    ["obey_user/inexact/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"obey_user\",\"claude_sub_agent_codex_launch\":\"Allowed\"}}", true, 2, 0],
    ["obey_user/forbidden/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"obey_user\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["obey_user/allowed/escape=1", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"obey_user\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", true, 0, 3],
    ["Task/'codex:codex-rescue'", "{\"tool_name\":\"Task\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["Agent/'Codex:Codex-Rescue'", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"Codex:Codex-Rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["Task/'  sample:codex-rescue\\t '", "{\"tool_name\":\"Task\",\"tool_input\":{\"subagent_type\":\"  sample:codex-rescue\\t \"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["Agent/'codex-rescue'", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex-rescue\"}}", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", true, 2, 0],
    ["absent account file", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"codex:codex-rescue\"}}", null, true, 2, 0],
    ["malformed event", "{", "{\"delegation\":{\"mode\":\"select\",\"claude_sub_agent_codex_launch\":\"allowed\"}}", false, 2, 4],
    ["ordinary agent uses the account mode without launcher permission", "{\"tool_name\":\"Agent\",\"tool_input\":{\"subagent_type\":\"reviewer\"}}", "{\"delegation\":{\"mode\":\"select\"}}", false, 0, 3],
    ["ordinary agent respects force_codex", "{\"tool_name\":\"Task\",\"tool_input\":{\"subagent_type\":\"reviewer\"}}", "{\"delegation\":{\"mode\":\"force_codex\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", false, 2, 1],
    ["unrelated tool", "{\"tool_name\":\"Read\",\"tool_input\":{\"subagent_type\":\"codex-rescue\"}}", "{\"delegation\":{\"mode\":\"force_codex\",\"claude_sub_agent_codex_launch\":\"forbidden\"}}", false, 0, 3]
  ]
}
"###;

#[test]
fn shared_vectors_match_the_standalone_binary() {
    let vectors: Value = serde_json::from_str(SHARED_VECTORS).unwrap();
    for case in vectors["cases"].as_array().unwrap() {
        let (name, payload, policy, escape, code, stderr): (
            String,
            String,
            Option<String>,
            bool,
            i32,
            usize,
        ) = serde_json::from_value(case.clone()).unwrap();
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        fs::create_dir(&config).unwrap();
        fs::write(config.join("model-routing.lock.json"), STALE_LOCK).unwrap();
        let account = AccountHome::new();
        account.set(policy.as_deref());
        let mut command = Command::new(env!("CARGO_BIN_EXE_delegation-gate"));
        command
            .current_dir(root.path())
            .env("HOME", root.path())
            .env_remove("CLAUDE_PROJECT_DIR")
            .env_remove("MIR_SUB_AGENT_POLICY")
            .env_remove("MIR_R3_FALLBACK")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if escape {
            command.env("MIR_R3_FALLBACK", "1");
        }
        account.apply(&mut command);
        let mut process = CaseProcess::spawn(&mut command);
        process
            .child
            .as_mut()
            .unwrap()
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
        let output = process.output();
        assert_eq!(output.status.code(), Some(code), "{name}: {output:?}");
        assert!(output.stdout.is_empty(), "{name}: {output:?}");
        let expected = vectors["stderr"][stderr].as_str().unwrap();
        let expected = expected.replace("{ACCOUNT}", account.file().to_str().unwrap());
        assert_eq!(output.stderr, expected.as_bytes(), "{name}");
        #[cfg(windows)]
        reap_directory_holders(root.path(), &mut process, Instant::now() + CLEANUP_TIMEOUT)
            .unwrap();
        drop(process);
        root.close().unwrap();
    }
}

#[test]
fn standalone_delegation_preserves_captured_stream_vector() {
    // Captured from the standalone binary before the plugin stream repair.
    let root = tempfile::tempdir().unwrap();
    let account = AccountHome::new();
    account.set(Some(
        r#"{"delegation":{"mode":"select","claude_sub_agent_codex_launch":"forbidden"}}"#,
    ));
    let input = root.path().join("stdin");
    fs::write(
        &input,
        br#"{"tool_name":"Agent","tool_input":{"subagent_type":"codex:codex-rescue"}}{"tool_name":""}"#,
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_delegation-gate"));
    command
        .current_dir(root.path())
        .env_clear()
        .env("HOME", root.path())
        .stdin(fs::File::open(input).unwrap());
    let output = account.apply(&mut command).output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
}
