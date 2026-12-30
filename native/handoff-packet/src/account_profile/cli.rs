//! `mir-init account`: the command line, and the only place that finds the folders of the account.
use super::{Checked, Homes, Plan, Refusal, Request, Restore, State, System, apply, plan, restore};
use crate::mir_front::spoken;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fmt::Write as _,
    io::{self, Write as _},
    path::{Path, PathBuf},
    process::ExitCode,
};

const USAGE: &str = "\
usage: mir-init account plan    <profile> [--host <name>] [--value <name>=<text>]... [--take <id>]... [--json] [--unlisted]
       mir-init account apply   <profile> [the same options] --plan <digest>
       mir-init account restore [<backup>] [--take <id>]... [--apply]

plan writes nothing. apply writes only the plan whose digest it gets, after a backup.
--take replaces a unit that is yours, and removes one that is left.
--unlisted also lists what this computer has and the profile does not name.
restore lists what the last or the named backup would put back; --apply does it.

for a trial, name every folder: --home <folder>, or --claude-home, --codex-home, --mir-home and
--state-home. --home alone puts all four below it.
";
/// Something was refused or kept: the plan did not go through as a whole.
const REFUSED: u8 = 3;
const FAILED: u8 = 1;
const STATE: &str = ".local/state/mir";

#[derive(Default)]
struct Options {
    target: Option<OsString>,
    host: Option<String>,
    values: BTreeMap<String, String>,
    take: BTreeSet<String>,
    json: bool,
    unlisted: bool,
    apply: bool,
    digest: Option<String>,
    folders: BTreeMap<&'static str, PathBuf>,
}

const FOLDERS: [&str; 5] = [
    "--home",
    "--claude-home",
    "--codex-home",
    "--mir-home",
    "--state-home",
];

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Plan,
    Apply,
    Restore,
}

/// Runs `mir-init account <arguments>`.
pub fn run(mut arguments: impl Iterator<Item = OsString>) -> io::Result<ExitCode> {
    let first = arguments.next();
    let command = match first.as_deref().and_then(|name| name.to_str()) {
        Some("--help" | "-h") => {
            io::stdout().write_all(spoken(USAGE).as_bytes())?;
            return Ok(ExitCode::SUCCESS);
        }
        Some("plan") => Command::Plan,
        Some("apply") => Command::Apply,
        Some("restore") => Command::Restore,
        _ => return usage("expected plan, apply or restore"),
    };
    let options = match read(command, arguments) {
        Ok(options) => options,
        Err(reason) => return usage(&reason),
    };
    let homes = match homes(&options.folders) {
        Ok(homes) => homes,
        Err(refusal) => return refused(&refusal, REFUSED),
    };
    let (text, code) = match command {
        Command::Restore => match run_restore(options, homes) {
            Ok(done) => done,
            Err(refusal) => return refused(&refusal, REFUSED),
        },
        Command::Plan | Command::Apply => {
            let digest = options.digest.clone();
            let as_json = options.json;
            let request = Request {
                profile: options.target.unwrap_or_default().into(),
                system: System::current(),
                host: options.host,
                values: options.values,
                take: options.take,
                homes,
                unlisted: options.unlisted,
            };
            let plan = match plan(&request) {
                Ok(plan) => plan,
                Err(refusal) => return refused(&refusal, REFUSED),
            };
            let code = if plan.count(State::Refused) > 0 {
                REFUSED
            } else {
                0
            };
            let Some(digest) = digest else {
                return finish(&show_plan(&plan, as_json), code);
            };
            if digest != plan.digest {
                let changed =
                    "the profile, the options or a file changed since that plan; make a new one";
                return refused(&Refusal::new(changed), REFUSED);
            }
            match apply(&plan) {
                Ok(applied) => (show_applied(&plan, &applied, as_json), code),
                Err(refusal) => return refused(&refusal, FAILED),
            }
        }
    };
    finish(&text, code)
}

fn finish(text: &str, code: u8) -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(text.as_bytes())?;
    stdout.flush()?;
    Ok(ExitCode::from(code))
}

fn usage(reason: &str) -> io::Result<ExitCode> {
    let (name, usage) = (spoken("mir-init:"), spoken(USAGE));
    write!(io::stderr(), "{name} account: {reason}\n{usage}")?;
    Ok(ExitCode::from(2))
}

fn refused(refusal: &Refusal, code: u8) -> io::Result<ExitCode> {
    writeln!(io::stderr(), "{} account: {refusal}", spoken("mir-init:"))?;
    Ok(ExitCode::from(code))
}

/// A reason names an option and never repeats the text of a `--value`.
fn read(
    command: Command,
    mut arguments: impl Iterator<Item = OsString>,
) -> Result<Options, String> {
    let mut options = Options::default();
    while let Some(argument) = arguments.next() {
        let is_option = argument.as_encoded_bytes().starts_with(b"-");
        if !is_option {
            if options.target.replace(argument).is_some() {
                return Err("more than one profile or backup".to_owned());
            }
            continue;
        }
        let name = argument
            .to_str()
            .ok_or("an option that is no Unicode text")?;
        if let Some(folder) = FOLDERS.into_iter().find(|folder| *folder == name) {
            let value = arguments.next().filter(|value| !value.is_empty());
            let value = value.ok_or_else(|| format!("{folder} needs a folder"))?;
            if options.folders.insert(folder, value.into()).is_some() {
                return Err(format!("{folder} is repeated"));
            }
            continue;
        }
        let mut text = || {
            (arguments.next())
                .and_then(|value| value.into_string().ok())
                .ok_or_else(|| format!("{name} needs a value"))
        };
        let restoring = command == Command::Restore;
        match name {
            "--json" if !restoring && !options.json => options.json = true,
            "--unlisted" if command == Command::Plan && !options.unlisted => {
                options.unlisted = true
            }
            "--apply" if restoring && !options.apply => options.apply = true,
            "--take" => {
                options.take.insert(text()?);
            }
            "--host" if !restoring && options.host.is_none() => options.host = Some(text()?),
            "--plan" if command == Command::Apply && options.digest.is_none() => {
                options.digest = Some(text()?);
            }
            "--value" if !restoring => {
                let pair = text()?;
                let (key, value) = pair
                    .split_once('=')
                    .filter(|(key, _)| super::render::is_name(key))
                    .ok_or("--value needs <name>=<text>, with a name of a-z, 0-9 and _")?;
                if options
                    .values
                    .insert(key.to_owned(), value.to_owned())
                    .is_some()
                {
                    return Err(format!("--value {key} is repeated"));
                }
            }
            _ => return Err(format!("{} is not expected here", name.escape_debug())),
        }
    }
    if command != Command::Restore && options.target.is_none() {
        return Err("the profile folder is missing".to_owned());
    }
    if command == Command::Apply && options.digest.is_none() {
        return Err(
            spoken("--plan <digest> is missing; `mir-init account plan` prints it").into_owned(),
        );
    }
    Ok(options)
}

/// The home of the invoking account. It never comes from HOME: agent sessions run with another one.
#[cfg(unix)]
pub(crate) fn account_home() -> Option<PathBuf> {
    crate::account_home::get()
}

#[cfg(windows)]
pub(crate) fn account_home() -> Option<PathBuf> {
    let profile = env::var("USERPROFILE").ok()?;
    let environment = [("USERPROFILE".to_owned(), profile)].into();
    crate::executor_policy::windows_account_home(&environment).ok()
}

fn homes(folders: &BTreeMap<&'static str, PathBuf>) -> Checked<Homes> {
    let given = |name: &str| folders.get(name).cloned();
    let home = given("--home")
        .or_else(account_home)
        .ok_or_else(|| Refusal::new("the home folder of this account cannot be found"))?;
    if folders.is_empty() {
        let named = |variable: &str, folder: &str| match env::var_os(variable) {
            Some(value) if !value.is_empty() => PathBuf::from(value),
            _ => home.join(folder),
        };
        return Ok(Homes {
            claude: named("CLAUDE_CONFIG_DIR", ".claude"),
            codex: named("CODEX_HOME", ".codex"),
            mir: home.join(".mir"),
            state: home.join(STATE),
            home,
        });
    }
    // A trial must not reach a folder of the account because one option was forgotten.
    let below = |name: &str, folder: &str| {
        given(name)
            .or_else(|| given("--home").map(|home| home.join(folder)))
            .ok_or_else(|| Refusal::new(format!("{name} is missing; name every folder or --home")))
    };
    Ok(Homes {
        claude: below("--claude-home", ".claude")?,
        codex: below("--codex-home", ".codex")?,
        mir: below("--mir-home", ".mir")?,
        state: below("--state-home", STATE)?,
        home,
    })
}

fn counts(plan: &Plan) -> Vec<(&'static str, usize)> {
    State::ALL
        .into_iter()
        .map(|state| (state.name(), plan.count(state)))
        .collect()
}

fn facts(plan: &Plan) -> [(&'static str, String); 6] {
    let request = plan.request();
    let homes = &request.homes;
    let folder = |path: &Path| path.display().to_string();
    let host = request.host.clone().unwrap_or_else(|| "none".to_owned());
    [
        ("system", request.system.name().to_owned()),
        ("host", host),
        ("claude", folder(&homes.claude)),
        ("codex", folder(&homes.codex)),
        ("mir", folder(&homes.mir)),
        ("state", folder(&homes.state)),
    ]
}

fn pairs(pairs: &[(String, String)], names: (&str, &str)) -> Value {
    pairs
        .iter()
        .map(|(first, second)| json!({names.0: first, names.1: second}))
        .collect()
}

fn as_json(plan: &Plan) -> Value {
    let units: Vec<_> = (plan.units.iter())
        .map(|unit| {
            json!({
                "id": unit.id,
                "state": unit.state.name(),
                "to": unit.to.name(),
                "path": unit.path,
                "detail": unit.detail,
                "write": unit.write,
            })
        })
        .collect();
    let named = |pairs: Vec<(&str, Value)>| -> Value {
        Value::Object(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    };
    let mut report = json!({
        "schema": "mir.account-profile-plan@1",
        "facts": named(facts(plan).into_iter().map(|(name, text)| (name, text.into())).collect()),
        "units": units,
        "counts": named(counts(plan).into_iter().map(|(name, count)| (name, count.into())).collect()),
        "manual": pairs(&plan.manual, ("id", "text")),
        "not_carried": pairs(&plan.not_carried, ("what", "reason")),
        "notes": plan.notes,
        "plan": plan.digest,
    });
    if let Some(unlisted) = &plan.unlisted {
        let things = unlisted.iter();
        report["unlisted"] = things
            .map(|thing| json!({"id": thing.id, "state": "unlisted", "detail": thing.detail}))
            .collect();
    }
    report
}

fn show_plan(plan: &Plan, json: bool) -> String {
    if json {
        return format!("{}\n", as_json(plan));
    }
    let mut lines: Vec<String> = (facts(plan).into_iter())
        .map(|(name, text)| format!("{name}: {text}"))
        .collect();
    lines.extend(plan.notes.iter().map(|note| format!("note: {note}")));
    lines.push(String::new());
    for unit in &plan.units {
        let detail = match (&unit.detail, unit.state) {
            (Some(detail), _) => format!("  ({detail})"),
            (None, State::Yours) => "  (stays as it is)".to_owned(),
            (None, State::Left) => "  (stays; --take removes it)".to_owned(),
            _ => String::new(),
        };
        let place = format!("{}/{}", unit.to.name(), unit.path);
        lines.push(format!(
            "{:<8} {}  {place}{detail}",
            unit.state.name(),
            unit.id
        ));
    }
    let count: Vec<_> = (counts(plan).into_iter())
        .map(|(name, count)| format!("{count} {name}"))
        .collect();
    lines.extend([String::new(), count.join(", ")]);
    if let Some(unlisted) = &plan.unlisted {
        lines.push(String::new());
        lines.extend(unlisted.iter().map(|thing| {
            let detail = thing.detail.as_ref();
            let detail = detail.map_or_else(String::new, |detail| format!("  ({detail})"));
            format!("unlisted {}{detail}", thing.id)
        }));
        lines.push(format!("{} unlisted", unlisted.len()));
    }
    lines.extend(show_steps(plan));
    if !plan.not_carried.is_empty() {
        lines.extend([String::new(), "not carried:".to_owned()]);
        let left_out = plan.not_carried.iter();
        lines.extend(left_out.map(|(what, reason)| format!("- {what}: {reason}")));
    }
    lines.push(String::new());
    let writes = plan.units.iter().filter(|unit| unit.write).count();
    lines.push(match writes {
        0 => "nothing to write".to_owned(),
        _ => format!("to write: {writes}; `apply` with the same options takes this digest"),
    });
    lines.push(format!("plan: {}", plan.digest));
    lines.join("\n") + "\n"
}

fn show_steps(plan: &Plan) -> Vec<String> {
    if plan.manual.is_empty() {
        return Vec::new();
    }
    let mut lines = vec![String::new(), "by hand:".to_owned()];
    let steps = plan.manual.iter().enumerate();
    lines.extend(steps.map(|(index, (id, text))| format!("{}. {id}: {text}", index + 1)));
    lines
}

fn show_applied(plan: &Plan, applied: &super::Applied, json: bool) -> String {
    let written: Vec<_> = plan.units.iter().filter(|unit| unit.write).collect();
    if json {
        let ids = |left: bool| -> Vec<_> {
            let units = written.iter();
            units
                .filter(|unit| (unit.state == State::Left) == left)
                .map(|unit| &unit.id)
                .collect()
        };
        let done = json!({
            "schema": "mir.account-profile-apply@1",
            "written": ids(false),
            "removed": ids(true),
            "files": applied.files,
            "backup": applied.backup,
            "refused": plan.count(State::Refused),
        });
        return format!("{done}\n");
    }
    let Some(backup) = &applied.backup else {
        return "nothing to write\n".to_owned();
    };
    let mut lines: Vec<_> = (written.iter())
        .map(|unit| match unit.state {
            State::Left => format!("removed: {}", unit.id),
            _ => format!("written: {}", unit.id),
        })
        .collect();
    lines.push(format!("files: {}", applied.files));
    let refused = (plan.units.iter()).filter(|unit| unit.state == State::Refused);
    lines.extend(refused.map(|unit| format!("refused: {}", unit.id)));
    lines.push(format!("backup: {backup}"));
    lines.push(format!(
        "{} {backup}",
        spoken("way back: mir-init account restore")
    ));
    lines.extend(show_steps(plan));
    lines.join("\n") + "\n"
}

fn run_restore(options: Options, homes: Homes) -> Checked<(String, u8)> {
    let backup = match options.target {
        None => None,
        Some(name) => Some(
            name.into_string()
                .map_err(|_| Refusal::new("the name of the backup is no Unicode text"))?,
        ),
    };
    let restored = restore(&Restore {
        homes,
        backup,
        take: options.take,
        apply: options.apply,
    })?;
    let mut text = format!("backup: {}\n", restored.backup);
    for (id, action, path) in &restored.files {
        let _ = writeln!(text, "{action:<13} {id}  {path}");
    }
    if restored.kept > 0 {
        text.push_str("a file that was changed since stays; --take <id> puts it back, too\n");
    }
    match &restored.saved {
        Some(saved) => {
            let _ = writeln!(
                text,
                "restored; the replaced files are in the backup {saved}"
            );
        }
        None if options.apply => text.push_str("nothing to restore\n"),
        None => text.push_str("nothing was written; add --apply to do it\n"),
    }
    let code = if options.apply && restored.kept > 0 {
        REFUSED
    } else {
        0
    };
    Ok((text, code))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checked here and not by a run of the program: a broken guard must not reach a real folder.
    #[test]
    fn a_trial_names_every_folder_or_the_home() {
        for name in &FOLDERS[1..] {
            let refusal = homes(&[(*name, PathBuf::from("/trial"))].into()).unwrap_err();
            assert!(refusal.to_string().contains("is missing"), "{name}");
        }
        let all = FOLDERS[1..].iter().map(|name| (*name, "/trial".into()));
        assert!(homes(&all.collect()).is_ok());
        let below = homes(&[("--home", PathBuf::from("/trial"))].into()).unwrap();
        for home in [&below.claude, &below.codex, &below.mir, &below.state] {
            assert!(home.starts_with("/trial"), "{}", home.display());
        }
    }
}
