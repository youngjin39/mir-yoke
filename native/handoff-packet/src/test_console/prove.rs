//! Does a check notice the defect? Breaks named files in place, runs the same check again and
//! puts every file back.
use super::{
    Reply, contract, files,
    pending::{self, Change, Content, Place},
    record::{self, Run},
    refusal,
    run::{self, Defect},
};
use crate::{
    adoption_fs::{self, StagedFile},
    digest::sha256,
    executor_process_unix::interruption,
    executor_verifier::{is_secret, secret_patterns},
    plugin_pre_tool_entry::secret,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    thread::sleep,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MOST: usize = 20;

fn content(root: &Path, path: &str) -> Result<Content, &'static str> {
    let Some(bytes) = files::read(root, path)? else {
        return Ok(None);
    };
    let metadata = root.join(path).symlink_metadata();
    let mode = metadata.map_err(|_| "unreadable")?.mode() & 0o7777;
    Ok(Some((bytes, mode)))
}

pub(super) fn git(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> Option<Output> {
    let mut command = Command::new("git");
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        command.env_remove(name);
    }
    // No refresh of the index and no fetch of a missing object.
    command.envs([("GIT_OPTIONAL_LOCKS", "0"), ("GIT_NO_LAZY_FETCH", "1")]);
    command.env("LC_ALL", "C").envs(env.iter().copied());
    let output = command.current_dir(dir).args(args).output().ok()?;
    output.status.success().then_some(output)
}

/// What a checkout of the commit would write.
fn checkout(root: &Path, commit: &str, path: &str) -> Result<Content, &'static str> {
    let entry = git(root, &["ls-tree", "-z", commit, "--", path], &[]).ok_or("unreadable")?;
    let mode = match entry.stdout.get(..6) {
        None => return Ok(None),
        Some(b"100755") => 0o755,
        Some(b"100644" | b"100664") => 0o644,
        Some(_) => return Err("unsafe-path"),
    };
    let object = format!("{commit}:./{path}");
    let bytes = git(root, &["cat-file", "--filters", &object], &[]).ok_or("unreadable")?;
    if bytes.stdout.len() as u64 > files::LIMIT {
        return Err("too-large");
    }
    Ok(Some((bytes.stdout, mode)))
}

fn guard(root: &Path, path: &str, secrets: &[String]) -> Result<(), &'static str> {
    // A link on the way and a missing directory have no entry either.
    if !contract::relative(path) || files::entry(root, path).is_err() {
        return Err("unsafe-path");
    }
    let folded = path.to_ascii_lowercase();
    if pending::protected(path)
        || folded.rsplit('/').next().is_some_and(secret)
        || is_secret(path, secrets).unwrap_or(true)
    {
        return Err("protected-path");
    }
    Ok(())
}

/// The whole break in memory, and how the answer names it. `field` is the path in question.
fn plan(
    root: &Path,
    defect: &Defect,
    field: &mut Option<String>,
) -> Result<(Vec<Change>, Value), &'static str> {
    // A patch meets private copies only, below a directory where Git stops its search for a
    // repository and without the caller's configuration.
    let bench = tempfile::tempdir().map_err(|_| "record-unavailable")?;
    let bench = fs::canonicalize(&bench).map_err(|_| "record-unavailable")?;
    let tree = bench.join("tree");
    let copy = |path: PathBuf, bytes: &[u8]| {
        let made = path.parent().map_or(Ok(()), fs::create_dir_all);
        made.and_then(|()| fs::write(path, bytes))
            .map_err(|_| "record-unavailable")
    };
    let apply = |option: &str| {
        let env = [
            ("GIT_CEILING_DIRECTORIES", bench.as_path()),
            ("GIT_CONFIG_GLOBAL", Path::new("/dev/null")),
            ("GIT_CONFIG_NOSYSTEM", Path::new("1")),
            ("XDG_CONFIG_HOME", bench.as_path()),
        ];
        git(&tree, &["apply", option, "-z", "../patch"], &env)
    };
    let mut commit = None;
    let (names, shown) = match defect {
        Defect::Revert { revert, base } => {
            let base = base.as_deref().unwrap_or("HEAD");
            let object = format!("{base}^{{commit}}");
            let id = git(root, &["rev-parse", "--verify", "--quiet", &object], &[])
                .filter(|_| !base.starts_with('-'))
                .ok_or("unknown-base")?;
            let id = String::from_utf8_lossy(&id.stdout).trim().to_owned();
            let id = commit.insert(id);
            (revert.clone(), json!({"revert":revert,"base":id}))
        }
        Defect::Patch { patch } => {
            let text = format!("{}\n", patch.strip_suffix('\n').unwrap_or(patch));
            copy(bench.join("patch"), text.as_bytes())?;
            fs::create_dir(&tree).map_err(|_| "record-unavailable")?;
            let rows = apply("--numstat").ok_or("invalid-patch")?.stdout;
            let rows = String::from_utf8(rows).map_err(|_| "unsafe-path")?;
            // Git skips what it does not take for a part of a hunk. Here every line counts.
            let is_edit = |line: &&str| line.starts_with(['+', '-']);
            let mut left = text.lines().filter(is_edit).count();
            let mut names = Vec::new();
            for row in rows.split_terminator('\0') {
                let mut parts = row.splitn(3, '\t');
                let mut edits = || parts.next()?.parse::<usize>().ok();
                let (new, old) = edits().zip(edits()).ok_or("binary-patch")?;
                left = left.checked_sub(new + old + 2).ok_or("invalid-patch")?;
                names.push(parts.next().ok_or("invalid-patch")?.to_owned());
            }
            if left > 0 {
                return Err("invalid-patch");
            }
            (names, json!({"patch":sha256(patch.as_bytes())}))
        }
    };
    if names.len() > MOST {
        return Err("too-many-files");
    }
    let secrets = secret_patterns(root).map_err(|_| "unreadable")?;
    let mut changes = Vec::<Change>::new();
    for path in names {
        *field = Some(path.clone());
        guard(root, &path, &secrets)?;
        if changes.iter().any(|c| c.path.eq_ignore_ascii_case(&path)) {
            return Err("repeated-path");
        }
        let now = content(root, &path)?;
        if let Some((bytes, _)) = now.as_ref().filter(|_| commit.is_none()) {
            copy(tree.join(&path), bytes)?;
        }
        let broken = None;
        changes.push(Change { path, now, broken });
    }
    *field = None;
    if commit.is_none() {
        let applied = apply("-v").ok_or("patch-mismatch")?;
        // Git finds a hunk at another line too. That could be another place in the code.
        if String::from_utf8_lossy(&applied.stderr).contains(" (offset ") {
            return Err("patch-mismatch");
        }
    }
    for change in &mut changes {
        *field = Some(change.path.clone());
        let broken = match &commit {
            Some(commit) => checkout(root, commit, &change.path)?,
            None => content(&tree, &change.path)?,
        };
        // Only bytes are broken: a file that exists keeps its mode.
        let kept = change.now.as_ref().map(|(_, mode)| *mode);
        change.broken = broken.map(|(bytes, mode)| (bytes, kept.unwrap_or(mode)));
        if change.broken == change.now {
            return Err("empty-break");
        }
    }
    if changes.is_empty() {
        return Err("empty-break");
    }
    Ok((changes, shown))
}

/// Fixed for a run, so that a later console finds what a kill left in the project.
fn stage(root: &Path, path: &str, id: &str) -> PathBuf {
    root.join(path).with_file_name(format!(".mir-prove-{id}"))
}

/// One atomic step: a file is the old one or the new one, never a part. Build tools compare
/// times, and Python only whole seconds and the size, so the new time is in a later second.
fn put(root: &Path, path: &str, id: &str, new: &Content) -> io::Result<()> {
    let slot = files::entry(root, path)?;
    let Some((bytes, mode)) = new else {
        slot.unlink(&slot.name, false)?;
        return slot.sync_file()?.sync_all();
    };
    let old = root.join(path).symlink_metadata().map_or(0, |m| m.mtime());
    let later = UNIX_EPOCH + Duration::from_secs(u64::try_from(old + 1).unwrap_or(0));
    let early = later.duration_since(SystemTime::now()).unwrap_or_default();
    // An old time in the future would never pass.
    sleep(early.min(Duration::from_secs(1)));
    let mut stage = StagedFile::create(root, &stage(root, path, id))?;
    stage.file.write_all(bytes)?;
    adoption_fs::set_mode(&stage.file, *mode)?;
    stage.file.set_modified(later.max(SystemTime::now()))?;
    stage.file.sync_all()?;
    let slot = stage.publish(root, &root.join(path))?;
    slot.sync_file()?.sync_all()
}

/// Puts back what still has the broken bytes. Newer bytes of somebody else stay, and the
/// saved ones become a file of the record.
fn restore(dir: &Path, root: &Path, id: &str, changes: &[Change]) -> Vec<Value> {
    let mut done = true;
    let mut rows = Vec::new();
    for (i, Change { path, now, broken }) in changes.iter().enumerate() {
        let holds = |want: &Content| {
            let want = want.as_ref().map(|(bytes, _)| bytes);
            files::read(root, path).is_ok_and(|found| found.as_ref() == want)
        };
        let _ = fs::remove_file(stage(root, path, id));
        let mut saved = None;
        if !holds(now) && holds(broken) {
            // What the file holds then decides, not how the write ended.
            let _ = put(root, path, id, now);
        }
        let state = if holds(now) {
            "restored"
        } else if holds(broken) {
            "not-restored"
        } else {
            saved = now.as_ref().map(|(bytes, _)| {
                let file = dir.join(format!("saved-{i:02}"));
                let _ = pending::keep(&file, bytes);
                done &= fs::read(&file).is_ok_and(|kept| kept == *bytes);
                file.to_string_lossy().into_owned()
            });
            "changed"
        };
        done &= state != "not-restored";
        rows.push(json!({"path":path,"state":state,"saved":saved}));
    }
    if done {
        pending::settle(dir);
    }
    rows
}

/// Repairs what a killed `prove` of this checkout left. It needs no temporary folder.
pub(super) fn recover() -> Option<Value> {
    let root = std::env::current_dir().ok()?;
    let durable = Place::all(&root);
    let contract = super::project().ok().and_then(|project| project.contract);
    let runs = contract.and_then(|c| record::directory(&c.project, false).ok());
    let older = runs.clone().map(Place::older);
    let pending = || {
        let places = durable.iter().chain(&older);
        let mut found: Vec<_> = places.flat_map(|place| place.records(&root)).collect();
        // The newest break of a file goes first.
        found.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        found
    };
    if pending().is_empty() {
        return None;
    }
    // A `prove` that lives holds the lock and looks after its own files.
    let _alone = record::lock(&root, true).ok()?;
    let mut repaired = Vec::new();
    for (id, dir, changes) in pending() {
        let files = restore(&dir, &root, &id, &changes);
        if let Some(runs) = &runs {
            // The killed run had no time for its logs.
            let _ = fs::remove_dir(runs.join(&id));
        }
        repaired.push(json!({"run":id,"files":files}));
    }
    durable.iter().for_each(Place::tidy);
    (!repaired.is_empty()).then(|| json!(repaired))
}

fn damage(root: &Path, id: &str, changes: &[Change]) -> Result<(), &'static str> {
    for change in changes {
        if interruption() != 0 {
            return Err("cancelled");
        }
        if content(root, &change.path).as_ref() != Ok(&change.now) {
            return Err("changed-meanwhile");
        }
        put(root, &change.path, id, &change.broken).map_err(|_| "break-failed")?;
    }
    Ok(())
}

pub(super) fn prove(input: &[u8]) -> Result<Reply, &'static str> {
    let request = run::parse(input, "prove").ok_or("invalid-request")?;
    let defect = request.defect.as_ref().ok_or("invalid-request")?;
    if request.ids.len() != 1 {
        return Err("one-check-per-run");
    }
    let project = super::project()?;
    let root = &project.root;
    let start = run::admit(&request, &project)?;
    let _alone = record::lock(root, true)?;
    let mut field = None;
    let (changes, shown) = match plan(root, defect, &mut field) {
        Ok(plan) => plan,
        Err(reason) => {
            let (code, mut reply) = refusal("prove", reason, vec![]);
            reply["field"] = json!(field);
            return Ok((code, reply));
        }
    };
    let place = Place::choose(root, &changes)?;
    let record = Run::create(&request.project)?;
    let id = &record.id;
    let mut seen = start(&record).inspect_err(|_| record.discard())?;
    let first = json!({"status":seen.status,"counts":seen.result["counts"]});
    let (mut status, mut broken, mut files) = ("already-red", None, Vec::new());
    if seen.status == "passed" {
        let saved = place.store(id, root, &changes).map_err(|_| {
            record.discard();
            "record-unavailable"
        })?;
        let second = damage(root, id, &changes).and_then(|()| start(&record));
        files = restore(&saved.dir, root, id, &changes);
        let has = |state: &str| files.iter().any(|file| file["state"] == state);
        broken = Some(second.as_ref().map_or_else(|reason| *reason, |s| s.status));
        status = match &second {
            _ if has("not-restored") => "not-restored",
            _ if has("changed") => "changed-meanwhile",
            Ok(s) if s.status == "passed" => "not-caught",
            Ok(s) if s.tested && matches!(s.status, "failed" | "exit-hides-failure") => "caught",
            _ => "not-a-test-failure",
        };
        // Without a second run the answer shows what the first one gave.
        seen = second.unwrap_or(seen);
    }
    let mut result = seen.result;
    if result["observed"] == "exit-code"
        && let Some(gaps) = result["gaps"].as_array_mut()
    {
        gaps.push(json!("exit-code-only"));
    }
    result["kind"] = json!("proof");
    result["status"] = json!(status);
    result["first"] = first;
    result["broken"] = json!(broken);
    result["break"] = shown;
    result["files"] = json!(files);
    Ok(record.finish(&seen.ended, status, result))
}
