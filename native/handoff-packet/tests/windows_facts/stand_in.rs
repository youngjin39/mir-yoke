//! What `windows_facts.rs` starts: a program that waits, one that tells its words, and one that gets a Ctrl-C.
use std::{
    env, fs,
    io::Read,
    os::windows::process::CommandExt,
    path::Path,
    process::{Command, exit},
    sync::atomic::{AtomicU32, Ordering},
    thread::sleep,
    time::Duration,
};

type Handler = extern "system" fn(u32) -> i32;
#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(handler: Option<Handler>, add: i32) -> i32;
    fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
}
const NEW_CONSOLE: u32 = 0x10;
const ENDED_BY_CTRL_C: i32 = 0xC000_013A_u32 as i32;

static SEEN: AtomicU32 = AtomicU32::new(0);
extern "system" fn count(_event: u32) -> i32 {
    SEEN.fetch_add(1, Ordering::SeqCst);
    1
}
/// Waits up to five seconds.
fn until(done: impl Fn() -> bool) -> bool {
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
            let output = own()
                .arg("sends")
                .args(&words[1..])
                .creation_flags(NEW_CONSOLE)
                .output();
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
