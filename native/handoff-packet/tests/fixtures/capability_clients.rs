//! Stand-in for `claude`, `codex` and `git` in the recorded capability cases, by the name under which it starts. It
//! answers as `runtime.sh` and `git.sh` in `tests/fixtures/capability_port/`, with which the records were made, also
//! where nothing runs a shell script. The state of a client is files below `$MIR_CASE_ROOT/runtime`, so that a case can
//! start from any registration. No model, no network. The integration test compiles it; it is never installed.
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, exit},
    thread::sleep,
    time::Duration,
};

fn main() {
    let name = env::current_exe().unwrap();
    let name = env::args_os().next().map_or(name, PathBuf::from);
    let name = name.file_stem().unwrap().to_str().unwrap().to_owned();
    let words: Vec<String> = env::args().skip(1).collect();
    if name == "git" {
        git(&words);
    }
    if name == "tool" || name == "mir" {
        // The program of a package runs until somebody is done; a start to try it ends at once.
        let until = words.first().filter(|word| *word != "--mir-warmup");
        let runs = || until.is_some_and(|end| !Path::new(end).exists());
        for _ in (0..600).take_while(|_| runs()) {
            sleep(Duration::from_millis(100));
        }
        exit(0);
    }
    if name == "python" {
        if words.first().is_some_and(|word| word == "-I") {
            print!("\0[\"3.14.0\", true]\0");
            exit(0);
        }
        eprintln!("Python started");
        exit(97);
    }
    if let Err(error) = client(name, words) {
        eprintln!("the stand-in failed: {error}");
        exit(1);
    }
}
fn root() -> PathBuf {
    env::var_os("MIR_CASE_ROOT").unwrap().into()
}
fn log(name: &str, words: &[String]) -> io::Result<()> {
    let mut line = format!("{name}\t{}", env::current_dir()?.display());
    for word in words {
        line = line + "\t" + word;
    }
    let mut log = fs::OpenOptions::new();
    let mut log = log
        .append(true)
        .create(true)
        .open(root().join("calls.log"))?;
    log.write_all((line + "\n").as_bytes())
}

/// Logs the call and hands it to the real Git. An address that no local copy stands for is refused here: a case never
/// asks the network.
fn git(words: &[String]) -> ! {
    log("git", words).unwrap();
    let remote = words.first().is_some_and(|word| word == "remote");
    if !remote && words.iter().any(|word| word.contains("https://")) {
        eprintln!("a recorded case asked the network: git {}", words.join(" "));
        exit(97);
    }
    let mut git = Command::new(env::var_os("MIR_CASE_GIT").unwrap());
    git.args(words);
    #[cfg(unix)]
    panic!("{}", std::os::unix::process::CommandExt::exec(&mut git));
    #[cfg(not(unix))]
    exit(git.status().unwrap().code().unwrap());
}

/// Ends the program that started this one.
fn end_caller(how: &str) -> ! {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn kill(process: i32, signal: i32) -> i32;
        }
        let signal = if how == "INT" { 2 } else { 9 };
        // SAFETY: `kill` takes two numbers and touches no memory of this program.
        unsafe { kill(std::os::unix::process::parent_id().cast_signed(), signal) };
        exit(0)
    }
    // Every program of the console gets the Ctrl-C, as from the keyboard. This one goes on.
    #[cfg(windows)]
    {
        type Handler = extern "system" fn(u32) -> i32;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetConsoleCtrlHandler(handler: Option<Handler>, add: i32) -> i32;
            fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
        }
        assert_eq!(how, "INT");
        // SAFETY: both calls take numbers and touch no memory of this program.
        unsafe {
            SetConsoleCtrlHandler(None, 1);
            assert_ne!(GenerateConsoleCtrlEvent(0, 0), 0);
        }
        sleep(Duration::from_millis(300));
        exit(0)
    }
}

struct Client {
    name: String,
    state: PathBuf,
    cache: PathBuf,
    market: Option<String>,
}

/// The whole lines of a file; one that is not there has none.
fn lines(path: &Path) -> io::Result<Vec<String>> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        text => Ok(text?.lines().map(str::to_owned).collect()),
    }
}
fn joined(lines: &[String]) -> String {
    lines.iter().map(|line| line.clone() + "\n").collect()
}
/// The path as a string of JSON and TOML holds it.
fn quoted(path: &str) -> String {
    path.replace('\\', "\\\\").replace('"', "\\\"")
}
/// Copies a tree with the modes of its files.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

impl Client {
    fn installed(&self) -> PathBuf {
        self.state.join("installed")
    }
    fn forget(&self, plugin: &str) -> io::Result<()> {
        let mut rows = lines(&self.installed())?;
        rows.retain(|row| row != plugin);
        let new = self.state.join("new");
        fs::write(&new, joined(&rows))?;
        fs::rename(new, self.installed())
    }
    /// Codex keeps the marketplace and the enabled plugins in its configuration.
    fn persist(&self) -> io::Result<()> {
        if self.name != "codex" {
            return Ok(());
        }
        let mut text = String::new();
        if let Some(market) = &self.market {
            // On Windows the real one writes the form of a resolved path.
            let start = if cfg!(windows) { r"\\?\" } else { "" };
            let market = quoted(&format!("{start}{market}"));
            text = format!(
                "[marketplaces.mir-yoke]\nsource_type = \"local\"\nsource = \"{market}\"\n"
            );
        }
        for plugin in lines(&self.installed())? {
            text += &format!("\n[plugins.\"{plugin}@mir-yoke\"]\nenabled = true\n");
        }
        let home = codex_home();
        fs::create_dir_all(&home)?;
        fs::write(home.join("config.toml"), text)
    }
    /// The last folder of an installed plugin, and its name, which is the version.
    fn held(&self, plugin: &str) -> (String, String) {
        let folder = self.cache.join(plugin);
        let entries = fs::read_dir(&folder).into_iter().flatten().flatten();
        let names = entries
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name());
        let version = names.max().unwrap_or_else(|| "*".into());
        let path = folder.join(&version);
        (
            version.to_str().unwrap().into(),
            quoted(path.to_str().unwrap()),
        )
    }
    fn rows(&self) -> io::Result<String> {
        let mut rows = Vec::new();
        for plugin in lines(&self.installed())? {
            let (version, held) = self.held(&plugin);
            rows.push(if self.name == "claude" {
                format!(
                    "{{\"id\": \"{plugin}@mir-yoke\", \"version\": \"{version}\", \"scope\": \"user\", \
                     \"enabled\": true, \"installPath\": \"{held}\"}}"
                )
            } else {
                format!(
                    "{{\"pluginId\": \"{plugin}@mir-yoke\", \"name\": \"{plugin}\", \
                     \"version\": \"{version}\", \"enabled\": true}}"
                )
            });
        }
        rows.extend(lines(&self.state.join("rows"))?);
        Ok(rows.join(", "))
    }
}
fn codex_home() -> PathBuf {
    env::var_os("CODEX_HOME").unwrap().into()
}
/// Removes a tree; one that is not there is done.
fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// A fault line is `<times>|<program and arguments>|<exit code, signal or HANG>|<stderr>`.
fn faults(call: &str) -> io::Result<()> {
    let path = root().join("faults");
    for fault in lines(&path)? {
        let parts: Vec<_> = fault.splitn(4, '|').collect();
        let [times, want, code, message] = parts[..] else {
            panic!("a fault has four parts: {fault}");
        };
        if want != call {
            continue;
        }
        if times == "once" {
            let mut left = lines(&path)?;
            left.retain(|line| *line != fault);
            fs::write(&path, joined(&left))?;
        }
        match code {
            "INT" | "KILL" => end_caller(code),
            "HANG" => sleep(Duration::from_secs(90)), // The answer comes, but late.
            _ => {
                eprintln!("{message}");
                exit(code.parse().unwrap());
            }
        }
    }
    Ok(())
}

fn client(name: String, mut words: Vec<String>) -> io::Result<()> {
    let state = root().join("runtime").join(&name);
    fs::create_dir_all(&state)?;
    // The console asks Codex for its own marketplace only: without the name Codex loads its whole remote catalogue. The
    // records hold the older question, which the Python program still asks.
    let own = words.join(" ") == "plugin list --json --marketplace mir-yoke";
    if name == "codex" && own {
        words.truncate(3);
    } else if name == "codex" && words.join(" ") == "plugin list --json" {
        if env::var("MIR_CASE_OWN_LIST").is_ok_and(|only| !only.is_empty()) {
            exit(2);
        }
    }
    let installed = state.join("installed");
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&installed)?;
    log(&name, &words)?;
    faults(&format!("{name} {}", words.join(" ")))?;

    let config = if name == "claude" {
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        PathBuf::from(env::var_os(home).unwrap()).join(".claude")
    } else {
        codex_home()
    };
    let mut client = Client {
        market: lines(&state.join("marketplace"))?.into_iter().next(),
        cache: ["plugins", "cache", "mir-yoke"].iter().fold(config, |path, part| path.join(part)),
        name,
        state,
    };
    let claude = client.name == "claude";
    let words: Vec<_> = words.iter().map(String::as_str).collect();
    let plugin = |word: &str| word.strip_suffix("@mir-yoke").unwrap_or(word).to_owned();
    match words[..] {
        ["plugin", "marketplace", "add", market, ..] => {
            client.market = Some(market.into());
            fs::write(client.state.join("marketplace"), format!("{market}\n"))?;
            client.persist()?;
        }
        ["plugin", "marketplace", "remove", ..] => {
            client.market = None;
            let _ = fs::remove_file(client.state.join("marketplace"));
            fs::write(&installed, "")?;
            remove(&client.cache)?;
            client.persist()?;
        }
        ["plugin", "marketplace", "list", ..] => {
            let market = client.market.as_deref().map(quoted);
            let row = market.map_or(String::new(), |market| {
                if claude {
                    format!(
                        "{{\"name\": \"mir-yoke\", \"source\": \"directory\", \"path\": \"{market}\", \
                         \"installLocation\": \"{market}\"}}"
                    )
                } else {
                    format!(
                        "{{\"name\": \"mir-yoke\", \"root\": \"{market}\", \"marketplaceSource\": \
                         {{\"sourceType\": \"local\", \"source\": \"{market}\"}}}}"
                    )
                }
            });
            if claude {
                println!("[{row}]");
            } else {
                println!("{{\"marketplaces\": [{row}]}}");
            }
        }
        ["plugin", "list", _, ..] if claude => println!("[{}]", client.rows()?),
        ["plugin", "list", _, ..] => println!("{{\"installed\": [{}]}}", client.rows()?),
        ["plugin", "install" | "add", name, ..] => {
            let plugin = plugin(name);
            client.forget(&plugin)?;
            let cache = client.cache.join(&plugin);
            remove(&cache)?;
            fs::create_dir_all(&cache)?;
            let source = client.market.clone().unwrap_or_default();
            let source = Path::new(&source).join("plugins").join(&plugin);
            let manifest = source.join(format!(".{}-plugin/plugin.json", client.name));
            let version = fs::read_to_string(manifest)?;
            let version = version.lines().find_map(|line| {
                let value = line.trim_start().strip_prefix("\"version\": \"")?;
                value.split_once('"').map(|value| value.0.to_owned())
            });
            copy(&source, &cache.join(version.unwrap()))?;
            let mut rows = lines(&installed)?;
            rows.push(plugin);
            rows.sort();
            fs::write(&installed, joined(&rows))?;
            // The records have the mode of the sort of macOS, which makes a new file.
            #[cfg(unix)]
            fs::set_permissions(
                &installed,
                std::os::unix::fs::PermissionsExt::from_mode(0o600),
            )?;
            client.persist()?;
        }
        ["plugin", "uninstall" | "remove", name, ..] => {
            let plugin = plugin(name);
            client.forget(&plugin)?;
            remove(&client.cache.join(&plugin))?;
            client.persist()?;
        }
        ["plugin", "update", name, ..] => {
            let plugin = plugin(name);
            let (version, held) = client.held(&plugin);
            let project = quoted(env::current_dir()?.to_str().unwrap());
            let row = format!(
                "{{\"id\": \"{plugin}@mir-yoke\", \"version\": \"{version}\", \"scope\": \"project\", \
                 \"enabled\": true, \"projectPath\": \"{project}\", \"installPath\": \"{held}\"}}\n"
            );
            fs::write(client.state.join("rows"), row)?;
        }
        _ => {
            eprintln!("unexpected command: {} {}", client.name, words.join(" "));
            exit(2);
        }
    }
    Ok(())
}
