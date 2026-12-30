//! The fake tool of the tests on Windows. It does there what the shell script of `run.rs` does on
//! the other systems: it notes its arguments, prints what the case wants, and ends as asked.
use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    process::{Command, exit},
    thread::sleep,
    time::Duration,
};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args == ["beat"] {
        loop {
            let mut beat = OpenOptions::new().create(true).append(true).open("../beat").unwrap();
            beat.write_all(b"x\n").unwrap();
            sleep(Duration::from_millis(20));
        }
    }
    let args: String = args.iter().map(|arg| format!("{arg}\n")).collect();
    fs::write("../ran", args).unwrap();
    std::io::stdout().write_all(&fs::read("../out").unwrap()).unwrap();
    std::io::stderr().write_all(&fs::read("../err").unwrap()).unwrap();
    let end = fs::read_to_string("../end").unwrap();
    match end.as_str() {
        "/usr/bin/env" => env::vars().for_each(|(name, value)| println!("{name}={value}")),
        "/bin/sleep 0.3" => sleep(Duration::from_millis(300)),
        // A child that holds both pipes and never ends.
        "stubborn" => {
            let mut child = Command::new(env::current_exe().unwrap()).arg("beat").spawn().unwrap();
            child.wait().unwrap();
        }
        // Takes the place of the first file of the record.
        end if end.starts_with("/bin/chmod 500 ") => {
            let runs = env::temp_dir().join("mir-test-runs/demo");
            for run in runs.read_dir().unwrap() {
                fs::create_dir(run.unwrap().path().join("stdout.log")).unwrap();
            }
        }
        end => exit(end.strip_prefix("exit ").unwrap().parse().unwrap()),
    }
}
