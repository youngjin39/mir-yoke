//! What `windows_facts.rs` starts: a program that waits, one that tells its words, and one that gets a Ctrl-C.
use std::{
    env, fs,
    io::Read,
    os::windows::{io::AsRawHandle, process::CommandExt},
    path::Path,
    process::{Command, exit},
    sync::atomic::{AtomicU32, Ordering},
    thread::sleep,
    time::{Duration, UNIX_EPOCH},
};

type Handler = extern "system" fn(u32) -> i32;
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(handler: Option<Handler>, add: i32) -> i32;
    fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
    fn WriteConsoleInputW(
        input: *mut core::ffi::c_void,
        key: *const Key,
        n: u32,
        wrote: *mut u32,
    ) -> i32;
}
/// An INPUT_RECORD with a key.
#[repr(C)]
struct Key {
    kind: u32,
    down: i32,
    repeat: u16,
    code: u16,
    scan: u16,
    letter: u16,
    state: u32,
}
const NEW_CONSOLE: u32 = 0x10;
const ENDED_BY_CTRL_C: i32 = 0xC000_013A_u32 as i32;

static SEEN: AtomicU32 = AtomicU32::new(0);
extern "system" fn count(_event: u32) -> i32 {
    SEEN.fetch_add(1, Ordering::SeqCst);
    1
}
/// Waits up to five seconds.
fn until(mut done: impl FnMut() -> bool) -> bool {
    (0..100).any(|_| done() || (sleep(Duration::from_millis(50)), false).1)
}

fn main() {
    let words: Vec<String> = env::args().skip(1).collect();
    let own = || Command::new(env::current_exe().unwrap());
    match words.first().map(String::as_str) {
        // Runs until the one who started it closes the input.
        Some("waits") => {
            println!("up");
            let _ = std::io::stdin().read_to_end(&mut Vec::new());
        }
        // A console of its own, so that the Ctrl-C reaches nobody else.
        Some("console") => {
            let output = own().args(&words[1..]).creation_flags(NEW_CONSOLE).output();
            print!("{}", String::from_utf8_lossy(&output.unwrap().stdout));
        }
        Some("sends") => unsafe {
            let up = Path::new(&words[2]);
            SetConsoleCtrlHandler(None, i32::from(words[1] == "ignored"));
            let mut child = own().args(["gets", &words[1], &words[2]]).spawn().unwrap();
            SetConsoleCtrlHandler(Some(count), 1);
            let is_up = until(|| up.exists());
            sleep(Duration::from_millis(300));
            let sent = GenerateConsoleCtrlEvent(0, 0);
            let mut code = None;
            for _ in 0..200 {
                code = child.try_wait().unwrap();
                if code.is_some() {
                    break;
                }
                sleep(Duration::from_millis(50));
            }
            let _ = child.kill();
            let code = code.map(|code| format!("{:#x}", code.code().unwrap()));
            let seen = SEEN.load(Ordering::SeqCst);
            println!("up {is_up}, sent {sent}, ended with {code:?}; its caller saw {seen}");
        },
        // Starts a program at this console as a person does, and strikes Ctrl-C when each of two files is there.
        Some("strikes") => unsafe {
            let console = |name| {
                fs::File::options()
                    .read(true)
                    .write(true)
                    .open(name)
                    .unwrap()
            };
            SetConsoleCtrlHandler(None, 0);
            let mut child = Command::new(&words[4])
                .args(&words[5..])
                .stdin(console("CONIN$"))
                .stdout(console("CONOUT$"))
                .stderr(console("CONOUT$"))
                .spawn()
                .unwrap();
            SetConsoleCtrlHandler(Some(count), 1);
            for file in &words[2..4] {
                let mut ended = || child.try_wait().unwrap().is_some();
                (0..6).any(|_| until(|| Path::new(file).exists() || ended()));
                let is_there = Path::new(file).exists();
                sleep(Duration::from_millis(300));
                if file == &words[2] && words[1] != "signal" {
                    let now = UNIX_EPOCH.elapsed().unwrap().as_millis();
                    fs::write(format!("{file}.new"), format!("{now}\n")).unwrap();
                    fs::rename(format!("{file}.new"), format!("{file}.sent")).unwrap();
                }
                let sent = match words[1].as_str() {
                    "event" => GenerateConsoleCtrlEvent(0, 0),
                    "key" => {
                        let (input, mut wrote) = (console("CONIN$"), 0);
                        let (kind, code, letter) = (1, 0x43, 3);
                        let key = [1, 0].map(|down| Key {
                            kind,
                            down,
                            repeat: 1,
                            code,
                            scan: 0x2e,
                            letter,
                            state: 8,
                        });
                        WriteConsoleInputW(
                            input.as_raw_handle().cast(),
                            key.as_ptr(),
                            2,
                            &mut wrote,
                        )
                    }
                    _ => 0,
                };
                print!("up {is_there}, sent {sent}; ");
            }
            let ended = (0..6).any(|_| until(|| child.try_wait().unwrap().is_some()));
            let _ = child.kill();
            let code = child.wait().unwrap().code().unwrap();
            println!(
                "ended {ended} with {code:#x}, its caller saw {}",
                SEEN.load(Ordering::SeqCst)
            );
        },
        // Holds the Ctrl-C and works for two seconds more, as the console does.
        Some("installs") => unsafe {
            SetConsoleCtrlHandler(Some(count), 1);
            fs::write(&words[1], "up").unwrap();
            let sent = format!("{}.sent", words[1]);
            (0..6).any(|_| until(|| Path::new(&sent).exists()));
            sleep(Duration::from_secs(if words[2] == "endless" {
                20
            } else {
                2
            }));
            println!("it saw the Ctrl-C: {} times", SEEN.load(Ordering::SeqCst));
            println!("the work is done");
            exit(7);
        },
        Some("gets") => unsafe {
            let holds = words[1] != "plain";
            if holds {
                SetConsoleCtrlHandler(Some(count), 1);
            }
            // As a Git that the console has started.
            let child = (words[1] == "with-child")
                .then(|| own().args(["gets", "plain", "-"]).spawn().unwrap());
            if words[2] != "-" {
                fs::write(&words[2], "up").unwrap();
            }
            let seen = until(|| SEEN.load(Ordering::SeqCst) > 0);
            if !holds {
                exit(9);
            }
            println!("it saw the Ctrl-C: {seen}");
            if let Some(mut child) = child {
                println!("its child: {:#x}", child.wait().unwrap().code().unwrap());
            }
            sleep(Duration::from_millis(500));
            println!("the work is done");
            SetConsoleCtrlHandler(Some(count), 0);
            if words[1] == "sends-again" {
                GenerateConsoleCtrlEvent(0, 0);
                sleep(Duration::from_secs(3));
                exit(8);
            }
            exit(if seen { ENDED_BY_CTRL_C } else { 0 });
        },
        _ => {
            for word in &words {
                println!("{word:?}");
            }
        }
    }
}
