//! `mir-init guide`: the plan in plain words, what the folder holds and what to do next.
//! The guide names files, keys, events and counts. A value of a project's file may be a secret,
//! so no value is ever printed.
use super::convert::{ADOPTION_SCRIPTS, COPIES, GENERATED, directory, read_file};
use super::renew::solves;
use super::{
    Conversion, DECLARATION, DELIVERY_SETTINGS, GUARD_SCRIPT, InitPlan, KIT, MANIFEST,
    PRE_MERGE_SCRIPT, Refusal, SESSION_START_SCRIPT, STARTER, WRAPPER, guard_copy,
    guard_script_present, names_script,
};
use crate::plugin_declaration::{PLUGIN_JOBS, SIDE_JOBS};
use serde_json::Value;
use std::path::Path;
use toml_edit::Document;

const WIDTH: usize = 100;
const SOURCE: &str = "Documents and recipes named here are in the Mir Yoke repository: https://github.com/youngjin39/mir-yoke";
const UNKNOWN: &str =
    "This guide has no text for this code; docs/operations/mir-init.md explains it.";

/// What each refusal code means and what to do about it.
const REMEDIES: &[(&str, &str)] = &[
    (
        "copy-changed",
        "The project changed these Mir scripts, so apply does not delete them. For each one, either keep your version and leave the job in parentheses to the project with --except <job>, or take the shared version: save what you need of your change, then delete the script and its hook commands in .claude/settings.json, .claude/settings.local.json and .codex/hooks.json.",
    ),
    (
        "registration-unproved",
        "A hook command calls a Mir script in a form that mir-init does not recognise, so it does not edit the file. Remove the hook commands of the jobs in parentheses by hand, or keep a job with --except <job>.",
    ),
    (
        "registration-generated",
        "A generator of the project writes this file, and mir-init never edits generated files. Remove the hook command in the source that the first lines of the file name, run the generator, then plan again.",
    ),
    (
        "registration-unreadable",
        "mir-init cannot read this file safely: it is a link, too large or no valid JSON. Put a regular, valid file in its place.",
    ),
    (
        "duplicate-delivery",
        "On the event in parentheses the project's hook and the account's hook would both run. Remove the project's hook command for that event, or keep the job with --except <job>.",
    ),
    (
        "double-pre-tool-guard",
        "The project registers a guard of its own, .claude/hooks/pre-tool-use.sh, which is not a version that Mir Yoke published, and the shared guard would run beside it. To take the shared guard, delete the script and its hook commands. To keep yours, use --except pre-tool-use; a person should decide that, because the shared guard then does not protect this project.",
    ),
    (
        "guard-event-unserved",
        "The project's guard also runs on PermissionRequest, and the shared guard does not. Remove that hook command by hand, or keep your guard with --except pre-tool-use, which a person should decide.",
    ),
    (
        "reference",
        "A file that stays names something that apply would remove; a comment counts, too. Change the line so that it no longer names it, then plan again: only the first such line of a file is shown.",
    ),
    (
        "declaration-changed",
        "harness/project-hooks.json exists but is no valid declaration. Correct it, or replace it with recipes/project-agent-kit/central/harness/project-hooks.json, which takes every job from the account.",
    ),
    (
        "except-differs",
        "harness/project-hooks.json exists and leaves other jobs to the project than your --except options. Drop the options, or edit the `except` list in that file.",
    ),
    (
        "declaration-jobs",
        "A project with a Kit record is converted with all nine plugin jobs first. Drop --except for them, or name exactly pre-compact, post-compact and compact-resume to keep the compact scripts. Later you can edit the `except` list in harness/project-hooks.json.",
    ),
    (
        "record",
        "The Kit record has a form that mir-init cannot rewrite; the parentheses say what is wrong. Correct it by recipes/project-agent-kit/project-agent-kit.schema.json, or restore an earlier version from Git.",
    ),
    (
        "generated-changed",
        "This hook file is no longer what Mir generated, so apply does not delete it. Move your own Claude Code entries to .claude/settings.local.json, save the other ones, then delete the file.",
    ),
    (
        "renderer-changed",
        "The project changed or removed the program that writes its hook files, so mir-init cannot tell what it writes. Restore the version that Mir Yoke shipped.",
    ),
    (
        "console-unavailable",
        "The new wrapper needs the `mir` console of the account, and this computer has none. Install Mir Yoke for the account first: docs/operations/new-machine-setup.md, \"One command\".",
    ),
    (
        "console-differs",
        "--keep-wrapper does not fit this project. Drop the option.",
    ),
    (
        "linked",
        "The path is a link or the wrong kind of entry, and mir-init follows no link inside a project. Put a regular file or folder in its place.",
    ),
    (
        "too-large",
        "The file is larger than 1 MiB, so mir-init does not read it. Make it smaller or move it away.",
    ),
    (
        "unreadable",
        "The file or folder cannot be read. Check its permissions and that a text file is UTF-8.",
    ),
    (
        "policy-invalid",
        "The project's own values have an error; the parentheses say which. Correct the file: docs/operations/mir-init.md lists the allowed values.",
    ),
    (
        "guard-index-invalid",
        "The file given with --guard-index has a wrong row. Correct the file or drop the option.",
    ),
    (
        "kind-differs",
        "The project recorded another kind than --kind names. Give the recorded kind, or change the record by hand.",
    ),
    (
        "kind-record-unreadable",
        "The record of the project's kind cannot be read. Correct it, or delete it so that apply writes a new one.",
    ),
    (
        "kind-settings-rendered",
        "A program of the project rewrites this file, so a plugin switch in it would be lost. Plan without --kind.",
    ),
    (
        "kind-settings-unreadable",
        "The plugin switches cannot be added, because the file is no valid JSON object or its `enabledPlugins` is wrong. Correct the file.",
    ),
    (
        "kind-settings-invalid",
        "The plugin switches cannot be added, because the file is no valid TOML or its `plugins` is no table. Correct the file.",
    ),
    (
        "kind-settings-generated",
        "A generator of the project owns this file and does not know the plugin switches. Teach it: docs/operations/mir-init.md, \"Repository-owned Codex generators\".",
    ),
];

/// The codes that need another answer in a project with a Kit record.
const KIT_REMEDIES: &[(&str, &str)] = &[(
    "copy-changed",
    "The project changed these Mir files, so apply does not delete or replace them. Save what you need of your change, then delete the file. Two files must not be missing: replace scripts/mir.sh with recipes/project-agent-kit/central/scripts/mir.sh, which works only where the account has the `mir` console, and restore harness/local-hooks.json if it is named here. To keep changed compact scripts, or with --keep-wrapper your own scripts/mir.sh, see \"A Kit project that keeps its compact scripts\" in docs/operations/mir-init.md.",
)];

/// The codes that need another answer once `--renew` took everything that it can take.
const RENEW_REMEDIES: &[(&str, &str)] = &[
    (
        "copy-changed",
        "This path is a link, a folder or a file that cannot be read, or the file harness/local-hooks.json. Look at it and put the right file in its place, or remove it.",
    ),
    (
        "registration-unproved",
        "This hook command does more than call one Mir script, or stands on another event than the job in parentheses. So it is the project's own. Take the Mir script out of it or remove the command, or keep the job with --except <job>.",
    ),
    (
        "reference",
        "A file that stays names something that apply would remove; a comment counts, too. These are all such lines. Change each one so that it no longer names it.",
    ),
];

/// Why a target has no case, and the step that gives it one.
const BLOCKED: &[(&str, &str, &str)] = &[
    (
        "missing",
        "The folder does not exist.",
        "Check the path. For a new project create the folder:\n    mkdir -p <target>",
    ),
    (
        "not-a-directory",
        "The path is a file, not a folder.",
        "Name the folder of the project.",
    ),
    (
        "unreadable",
        "The content of the folder cannot be listed.",
        "Check the permissions of the folder.",
    ),
    (
        "empty-inside-work-tree",
        "The folder is empty and lies inside another Git repository.",
        "Choose a folder outside that repository for a new project, or name the root of that repository to bring it in:\n    git -C <target> rev-parse --show-toplevel",
    ),
    (
        "malformed-marker",
        "A record of Mir Yoke in the folder cannot be read:",
        "Correct that file, or restore an earlier version from Git.",
    ),
];

const FULL: &str = "First decide how much you want. For a full foundation (a brief, one contract for both clients, memory, a reviewer, checks and a first commit), stop here: open this folder with Claude Code or Codex, and give the agent the text of recipes/project-agent-kit/prompt.txt with the purpose of the project in its first line. The recipe wants an empty folder and starts Git itself, so it comes before everything below. When it is done, run the guide again. For the connection only, go on.";
const FULL_NEW: &str = "First decide how much you want. For a full foundation (a brief, one contract for both clients, memory, a reviewer, checks and a first commit), stop here. The recipe for it starts Git itself, so take a new empty folder without .git, open it with Claude Code or Codex, and give the agent the text of recipes/project-agent-kit/prompt.txt with the purpose of the project in its first line. It comes before apply. When it is done, run the guide on that folder. For the connection only, go on.";
const GIT_NONE: &str = "Make the folder a Git repository, because apply works only at the root of one:\n    git init <target>";
const GIT_INSIDE: &str = "Name the root of the repository instead, because apply works only there. This prints it:\n    git -C <target> rev-parse --show-toplevel\nOnly if this folder is a project of its own, run `git init` in it.";
const SAVE: &str = "Commit your present work first. Git is the way back, and mir-init itself never commits:\n    git -C <target> status --short";
const SOLVE: &str = "Solve each group under \"What stops it\". Then ask again:\n    mir-init guide <target><options>";
const RENEW_SOLVE: &str = "Solve the groups that --renew leaves, the first ones under \"What stops it\". Then ask again:\n    mir-init guide <target><options>";
const RENEW_PLAN: &str = "Read the preview of the renewal. It deletes or replaces the changed Mir files, leaves alone what the project wrote itself, and names every file that it touches:\n    mir-init plan <target> --renew<options>";
const RENEW_APPLY: &str = "When the person who decides about the project agrees, apply exactly that preview. Its line `renew-plan:` holds the value. Before the first change, every file that goes or changes is copied to a folder below .mir/renewed:\n    mir-init apply <target> --renew --renew-plan <sha256><options>";
const BY_HAND: &str = "The other way, without --renew: solve each group by hand, as the text under it says, then run\n    mir-init plan <target><options>\n    mir-init apply <target><options>";
const CARRY: &str = "Give the folder that apply names to an agent. What a changed file did for this project alone goes into harness/project-policy.json, into a hook of the project's own, or nowhere.";
const REVIEW: &str =
    "Read the operations. They are all that apply will do:\n    mir-init plan <target><options>";
const APPLY: &str = "Apply them:\n    mir-init apply <target><options>";
const APPLY_EMPTY: &str = "Connect the folder. This writes harness/project-hooks.json and .gitignore:\n    mir-init apply <target><options>";
const CHECK: &str = "Check the result. The plan must now say `conversion: converted`:\n    mir-init plan <target>\nLook for the line `.mir/` in .gitignore and add it when it is not there, because what lies there belongs to this computer. Then commit the change. Start a new session in each client, where a person has to read and trust the hooks once for this computer.";
const RETIRE: &str = "config/bootstrap-adoption.json belongs to the earlier release, and the account writes no receipt beside it. When the plan says `conversion: converted`, delete the file, commit, and run apply once more:\n    mir-init apply <target>";
const RECONCILE: &str = "Give an agent what apply leaves alone: rules that CLAUDE.md, AGENTS.md and the shared skills repeat, the `decide` lines above, and hooks of your own that repeat a job of the account (`note:` lines of the plan name some). If work lies on several branches or work trees, bring it together first: docs/operations/preservation-first-reconciliation.md.";
const DONE: &str =
    "Nothing. The project takes its jobs from the account, so a later release needs no step here.";
const DECIDE: &str = "When you have time, look at the `decide` lines above.";

/// The notes of the plan that ask for a decision, as the end of a sentence about their path.
const NOTES: &[(&str, &str)] = &[
    (
        "own-session-start",
        "has a hook on SessionStart, and the account runs its own session start, too",
    ),
    (
        "own-pre-merge-gate",
        "has a hook for the merge gate, and the account runs its own, too",
    ),
    (
        "ignore-missing",
        "has no line `.mir/`, so files of a session would show up in Git",
    ),
    (
        "wrapper-line-ends",
        "has a rule that keeps Bash from getting scripts/mir.sh with LF, and with CR LF it does not run",
    ),
];

/// The instruction file of each client, and where else that client looks.
const INSTRUCTIONS: [(&str, &str, &str); 2] = [
    ("CLAUDE.md", ".claude/CLAUDE.md", "Claude Code"),
    ("AGENTS.md", "AGENTS.md", "Codex"),
];

/// Counts in words and the keys that fix a value; `None` for a document that is not valid.
type Facts = Option<(String, Vec<&'static str>)>;
type Read = fn(&[u8]) -> Facts;
type Wanted = fn(&str) -> bool;
/// A word (`keep`, `goes` or `decide`) and what it is about.
type Lines = Vec<(&'static str, String)>;
/// Paths with the details of their refusals.
type Paths = Vec<(String, Vec<String>)>;
/// Each settings document with the reader that turns its bytes into counts and fixed keys.
const DOCUMENTS: [(&str, Read); 5] = [
    (DELIVERY_SETTINGS[0], settings),
    (DELIVERY_SETTINGS[2], settings),
    (DELIVERY_SETTINGS[1], settings),
    (".codex/config.toml", config),
    (".mcp.json", servers),
];
/// Folder, depth, the files counted there and their name in the guide.
const FOLDERS: [(&str, usize, Wanted, &str); 5] = [
    (".claude/skills", 1, |name| name == "SKILL.md", "skills"),
    (".agents/skills", 1, |name| name == "SKILL.md", "skills"),
    (".claude/agents", 2, is_definition, "agents"),
    (".claude/commands", 2, is_definition, "commands"),
    (".githooks", 0, |_| true, "Git hooks"),
];
const MEMORY: &str = ".mir/memory.db";

/// The remedy that the guide prints for a refusal code; an unknown one leads to the document.
pub fn refusal_remedy(code: &str) -> &'static str {
    lookup(REMEDIES, code).unwrap_or(UNKNOWN)
}

/// The meaning that the guide prints for the reason of a blocked target.
pub fn blocked_meaning(reason: &str) -> &'static str {
    BLOCKED
        .iter()
        .find(|row| row.0 == reason)
        .map_or(UNKNOWN, |row| row.1)
}

fn lookup(table: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|row| row.0 == key).map(|row| row.1)
}

impl InitPlan {
    /// The guide for this plan of `target`, made with the exceptions `except`. `renewed` is the
    /// same plan with a renewal, for a target that something stops.
    pub fn render_guide(
        &self,
        target: &Path,
        except: &[&str],
        renewed: Option<&InitPlan>,
    ) -> String {
        // A renewal that solves nothing is no proposal.
        let renewed = renewed.and_then(InitPlan::conversion).filter(|renewed| {
            let mut refusals = self.conversion.iter().flat_map(|c| &c.refusals);
            refusals.any(|refusal| solves(renewed, refusal))
        });
        let options: String = except
            .iter()
            .map(|job| format!(" --except {job}"))
            .collect();
        let quoted = shell_word(target);
        let mut page = Page {
            text: String::new(),
            target: quoted.as_deref().unwrap_or("<target>").to_owned(),
            options,
        };
        page.put("", &self.headline());
        page.put("", self.git_sentence());

        let here = self.here(target, except);
        page.heading("What is here");
        if here.is_empty() {
            page.put(
                "  ",
                if self.is_blocked() {
                    "Not examined, because the folder has no case yet."
                } else {
                    "Nothing besides Git."
                },
            );
        } else {
            page.put("  ", "keep = the project's own. goes = a Mir copy that apply removes or replaces. decide = look at it yourself.");
            for (word, text) in &here {
                page.put(&format!("  {word:<8}"), &printable(text));
            }
        }

        page.heading("What stops it");
        self.stops(&mut page, renewed);

        page.heading("Next");
        let undecided = here.iter().any(|(word, _)| *word == "decide");
        for (index, step) in self.steps(except, undecided, renewed).iter().enumerate() {
            page.put(&format!("  {}. ", index + 1), step);
        }
        page.text.push('\n');
        if quoted.is_none() {
            page.put("", "The name of this folder has characters that cannot be shown safely. Write it yourself in place of <target>.");
        }
        page.text.push_str(SOURCE);
        page.text.push('\n');
        page.text
    }

    fn headline(&self) -> String {
        let markers: Vec<_> = self.channels.iter().map(|channel| channel.marker).collect();
        let mut text = match self.case {
            "empty" => "Case 1 of 3, `empty`: a new project.".to_owned(),
            "existing" => {
                "Case 2 of 3, `existing`: a project with content and no record of Mir Yoke.".into()
            }
            "adopted" => format!(
                "Case 3 of 3, `adopted`: a project that already met Mir Yoke. Its record: {}.",
                markers.join(", ")
            ),
            _ => return "No case yet, `blocked`: the folder is none of the three cases.".into(),
        };
        if self.state() == "converted" {
            text.push_str(" It is connected to the account.");
        }
        text
    }

    fn git_sentence(&self) -> &'static str {
        match self.git {
            "root" => "Git: the folder is the root of a repository.",
            "inside" => "Git: the folder lies inside a repository and is not its root.",
            _ => "Git: the folder is in no repository.",
        }
    }

    fn state(&self) -> &'static str {
        self.conversion
            .as_ref()
            .map_or("blocked", |conversion| conversion.state)
    }

    fn has_channel(&self, marker: &str) -> bool {
        self.channels.iter().any(|channel| channel.marker == marker)
    }

    fn operation(&self, path: &str) -> Option<&'static str> {
        self.conversion
            .iter()
            .flat_map(|conversion| &conversion.operations)
            .find(|operation| operation.path == path)
            .map(|operation| operation.op)
    }

    fn refused(&self, path: &str) -> bool {
        self.conversion
            .iter()
            .flat_map(|conversion| &conversion.refusals)
            .any(|refusal| refusal.path.as_deref() == Some(path))
    }

    /// Whether the declaration, or without one the command line, leaves `job` to the project.
    fn leaves(&self, job: &str, except: &[&str]) -> bool {
        self.declared
            .as_ref()
            .map_or(except.contains(&job), |declaration| {
                !declaration.serves(job) && !declaration.serves_side(job)
            })
    }

    /// A refused Kit plan lists no operation; these files go once nothing stops it.
    fn goes_later(&self, path: &str, except: &[&str]) -> bool {
        self.state() == "refused"
            && !self.refused(path)
            && if self.has_channel(KIT) {
                [DECLARATION, WRAPPER].contains(&path)
                    || (COPIES.contains(&path) || GENERATED.contains(&path))
                        && !self.leaves(PLUGIN_JOBS[0], except)
            } else {
                ADOPTION_SCRIPTS.contains(&path)
            }
    }

    fn here(&self, target: &Path, except: &[&str]) -> Lines {
        let mut lines = Vec::new();
        if self.is_blocked() || self.case == "empty" {
            return lines;
        }
        let present = INSTRUCTIONS.map(|(name, other, _)| {
            [name, other].iter().any(|path| {
                target
                    .join(path)
                    .metadata()
                    .is_ok_and(|entry| entry.is_file())
            })
        });
        for (index, (name, other, client)) in INSTRUCTIONS.into_iter().enumerate() {
            add_plain(&mut lines, target, name);
            if other != name {
                add_plain(&mut lines, target, other);
            }
            if !present[index] && present[1 - index] {
                let text = format!("{name} is missing, so {client} finds no instructions here");
                lines.push(("decide", text));
            }
        }
        if present == [false, false] {
            let text = "CLAUDE.md and AGENTS.md are missing, so no client finds instructions here";
            lines.push(("decide", text.to_owned()));
        }
        add_plain(&mut lines, target, STARTER);
        for (path, read) in DOCUMENTS {
            self.add_document(&mut lines, target, path, read, except);
        }
        for (path, depth, wanted, noun) in FOLDERS {
            let mut count = Count::default();
            match count.walk(target, Path::new(path), depth, wanted) {
                Ok(false) => {}
                Ok(true) => {
                    let links = match count.links {
                        0 => String::new(),
                        links => format!(", and links that were not followed: {links}"),
                    };
                    lines.push(("keep", format!("{path} ({noun}: {}{links})", count.found)));
                }
                Err(refusal) => add_unread(&mut lines, path, refusal),
            }
        }
        if target.join(MEMORY).symlink_metadata().is_ok() {
            let text = format!("{MEMORY} (the project's memory; not opened)");
            lines.push(("keep", text));
        }
        self.add_mir_files(&mut lines, target, except);
        lines.extend(self.attention.iter().map(|attention| {
            let (path, event) = (attention.path, attention.event);
            let text = format!("{path} has a hook on {event} that the account runs, too");
            ("decide", text)
        }));
        let notes = self.conversion.iter().flat_map(|c| &c.notes);
        lines.extend(notes.filter_map(|note| {
            let text = lookup(NOTES, note.kind)?;
            Some(("decide", format!("{} {text}", note.path.as_deref()?)))
        }));
        // The decisions stand last, next to what stops the plan.
        lines.sort_by_key(|(word, _)| ["keep", "goes", "decide"].iter().position(|w| w == word));
        lines
    }

    fn add_document(
        &self,
        lines: &mut Lines,
        target: &Path,
        path: &'static str,
        read: Read,
        except: &[&str],
    ) {
        let bytes = match read_file(target, Path::new(path)) {
            Ok(None) => return,
            Ok(Some(bytes)) => bytes,
            Err(refusal) => return add_unread(lines, path, refusal),
        };
        let Some((summary, fixed)) = read(&bytes) else {
            let text = format!("{path} is not valid, so its content was not counted");
            return lines.push(("decide", text));
        };
        let (word, more) = match self.operation(path) {
            Some("delete") => ("goes", ""),
            Some(_) => (
                "keep",
                "; apply takes out only the hooks that the account runs",
            ),
            None if self.goes_later(path, except) && !summary.is_empty() => {
                ("goes", ", once nothing stops apply")
            }
            None if self.refused(path) => ("decide", "; see \"What stops it\""),
            None => ("keep", ""),
        };
        let summary = match summary.as_str() {
            "" => String::new(),
            summary => format!(" ({summary})"),
        };
        lines.push((word, format!("{path}{summary}{more}")));
        for key in fixed {
            let text = format!(
                "`{key}` in {path} fixes this value for the project; without it the shared settings count"
            );
            lines.push(("decide", text));
        }
    }

    fn add_mir_files(&self, lines: &mut Lines, target: &Path, except: &[&str]) {
        for copy in &self.managed {
            let path = copy.path;
            let hook = path.starts_with(".claude/hooks/") || path == COPIES[0];
            let (word, text) = match (self.operation(path), copy.state) {
                (Some("write"), _) => ("goes", "apply replaces it"),
                (Some(_), _) => ("goes", "an unchanged Mir copy"),
                (None, "central" | "declared") => ("keep", "the declaration of this project"),
                (None, "source") => ("keep", "a source of Mir Yoke itself"),
                (None, "changed") if self.refused(path) || path == DECLARATION => (
                    "decide",
                    "a Mir file that the project changed; see \"What stops it\"",
                ),
                (None, state)
                    if self.goes_later(path, except) && (state == "shipped" || path == WRAPPER) =>
                {
                    (
                        "goes",
                        "a Mir copy; apply removes or replaces it once nothing stops it",
                    )
                }
                (None, "changed") if hook => (
                    "decide",
                    "a Mir file that the project changed; apply leaves it, so delete it when nothing calls it",
                ),
                _ => ("keep", "came from Mir Yoke and is now the project's own"),
            };
            lines.push((word, format!("{path} ({text})")));
        }
        // What the inventory of copies does not list: the guard, its helpers and the merge gate.
        let guards = guard_copy::paths()
            .into_iter()
            .filter(|path| self.managed.iter().all(|copy| copy.path != *path))
            .filter(|path| self.operation(path) == Some("delete"));
        lines.extend(guards.map(|path| ("goes", format!("{path} (an unchanged Mir copy)"))));
        let listed = self.managed.iter().any(|copy| copy.path == GUARD_SCRIPT);
        if !listed && self.operation(GUARD_SCRIPT).is_none() && guard_script_present(target) {
            let (word, text) = if self.leaves("pre-tool-use", except) {
                ("keep", "the project's own guard")
            } else {
                ("decide", "a guard of the project beside the shared one")
            };
            lines.push((word, format!("{GUARD_SCRIPT} ({text})")));
        }
        let kept: Vec<_> = PLUGIN_JOBS
            .into_iter()
            .chain(SIDE_JOBS)
            .filter(|job| self.leaves(job, except))
            .collect();
        if !kept.is_empty() {
            let text = format!("these jobs stay with the project: {}", kept.join(", "));
            lines.push(("keep", text));
        }
    }

    fn stops(&self, page: &mut Page, renewed: Option<&Conversion>) {
        if let Some(reason) = self.reason {
            let marker = self.channels.first().map_or("", |channel| channel.marker);
            let meaning = blocked_meaning(reason);
            return page.put("  ", format!("{reason}: {meaning} {marker}").trim_end());
        }
        let kit = self.has_channel(KIT);
        let refusals = self.conversion.iter().flat_map(|c| &c.refusals);
        let groups = match renewed {
            None => groups(refusals),
            Some(renewed) => groups(refusals.filter(|refusal| solves(renewed, refusal))),
        };
        if self.git != "root" {
            page.put(
                "  ",
                "Git: apply works only at the root of a repository, and this folder is not one.",
            );
        } else if groups.is_empty() {
            page.put("  ", "Nothing.");
        }
        if let Some(renewed) = renewed {
            if !renewed.refusals.is_empty() {
                page.put("  ", "--renew leaves these to you:");
                for (code, paths) in &self::groups(&renewed.refusals) {
                    let remedy = lookup(RENEW_REMEDIES, code);
                    page.group(code, paths, remedy.unwrap_or_else(|| refusal_remedy(code)));
                }
            }
            page.put(
                "  ",
                "--renew solves these; the text under each one is the way by hand:",
            );
        }
        for (code, paths) in &groups {
            let remedy = kit.then(|| lookup(KIT_REMEDIES, code)).flatten();
            page.group(code, paths, remedy.unwrap_or_else(|| refusal_remedy(code)));
        }
        if !groups.is_empty() && !kit {
            page.put("  ", "One cause can show up in several groups. Give the same --except options to guide, plan and apply; where harness/project-hooks.json is a valid declaration, edit its `except` list instead.");
        }
    }

    fn steps(
        &self,
        except: &[&str],
        undecided: bool,
        renewed: Option<&Conversion>,
    ) -> Vec<&'static str> {
        if let Some(reason) = self.reason {
            let step = BLOCKED.iter().find(|row| row.0 == reason);
            return vec![
                step.map_or(UNKNOWN, |row| row.2),
                "Then ask again:\n    mir-init guide <target><options>",
            ];
        }
        let state = self.state();
        let retire = self.has_channel(MANIFEST) && !self.leaves("pre-tool-use", except);
        if state == "converted" {
            let mut steps = vec![if retire { RETIRE } else { DONE }];
            steps.extend(undecided.then_some(DECIDE));
            return steps;
        }
        let mut steps = Vec::new();
        let empty = self.case == "empty";
        let full = if self.git == "root" { FULL_NEW } else { FULL };
        steps.extend(empty.then_some(full));
        match self.git {
            "root" => {}
            "inside" => steps.push(GIT_INSIDE),
            _ => steps.push(GIT_NONE),
        }
        if empty {
            steps.extend([APPLY_EMPTY, CHECK]);
            return steps;
        }
        steps.push(SAVE);
        if let Some(renewed) = renewed {
            steps.extend((!renewed.refusals.is_empty()).then_some(RENEW_SOLVE));
            steps.extend([RENEW_PLAN, RENEW_APPLY, CARRY, BY_HAND, CHECK]);
        } else {
            steps.extend((state == "refused").then_some(SOLVE));
            steps.extend([REVIEW, APPLY, CHECK]);
        }
        steps.extend(retire.then_some(RETIRE));
        steps.push(RECONCILE);
        steps
    }
}

/// One group for each code, one line for each path, both in the plan's order.
fn groups<'a>(refusals: impl IntoIterator<Item = &'a Refusal>) -> Vec<(&'a str, Paths)> {
    let mut groups: Vec<(&str, Paths)> = Vec::new();
    for refusal in refusals {
        let path = refusal.path.as_deref().unwrap_or(match refusal.code {
            "record" => KIT,
            "declaration-changed" => DECLARATION,
            _ => "an option of the command",
        });
        let index = groups.iter().position(|group| group.0 == refusal.code);
        let index = index.unwrap_or_else(|| {
            groups.push((refusal.code, Vec::new()));
            groups.len() - 1
        });
        let paths = &mut groups[index].1;
        let at = paths.iter().position(|(known, _)| known == path);
        let at = at.unwrap_or_else(|| {
            paths.push((path.to_owned(), Vec::new()));
            paths.len() - 1
        });
        paths[at].1.extend(refusal.detail.iter().map(|detail| {
            if refusal.code == "reference" {
                format!("line {detail}")
            } else {
                detail.clone()
            }
        }));
    }
    groups
}

/// The text under construction; `<target>` and `<options>` in a block become the caller's.
struct Page {
    text: String,
    target: String,
    options: String,
}

impl Page {
    fn heading(&mut self, title: &str) {
        self.text.push('\n');
        self.text.push_str(title);
        self.text.push('\n');
    }

    fn group(&mut self, code: &str, paths: &Paths, remedy: &str) {
        self.put("  ", &format!("{code}:"));
        for (path, details) in paths {
            let details = match details.as_slice() {
                [] => String::new(),
                details => format!(" ({})", details.join(", ")),
            };
            self.put("    - ", &printable(&format!("{path}{details}")));
        }
        self.put("    ", remedy);
    }

    /// Prose is wrapped below `first`; a line that starts with four spaces is a command and
    /// stays whole. A name from the project goes through `printable` first.
    fn put(&mut self, first: &str, text: &str) {
        let rest = " ".repeat(first.len());
        let mut lead = first;
        for line in text.lines() {
            if let Some(command) = line.strip_prefix("    ") {
                // The options first: they are known names, a path can hold anything.
                let command = crate::mir_front::spoken(command)
                    .replace("<options>", &self.options)
                    .replace("<target>", &self.target);
                self.text.push_str(&format!("{rest}    {command}\n"));
                continue;
            }
            let mut column = 0;
            for word in line.split(' ') {
                let width = word.chars().count();
                if column > 0 && column + 1 + width > WIDTH {
                    self.text.push('\n');
                    column = 0;
                }
                if column == 0 {
                    self.text.push_str(lead);
                    column = lead.len();
                    lead = &rest;
                } else {
                    self.text.push(' ');
                    column += 1;
                }
                self.text.push_str(word);
                column += width;
            }
            self.text.push('\n');
        }
    }
}

/// The text with every control character escaped, so a name from the project cannot steer a
/// terminal or start a line that looks like a command of the guide.
fn printable(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// The path as one word of a POSIX shell, or `None` when it cannot be printed as it is.
fn shell_word(path: &Path) -> Option<String> {
    let text = path
        .to_str()
        .filter(|text| !text.contains(char::is_control))?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c);
    Some(if !text.is_empty() && text.chars().all(plain) {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    })
}

/// An instruction file: present or not, never read. A client follows a link, so a link counts.
fn add_plain(lines: &mut Lines, target: &Path, name: &str) {
    let path = target.join(name);
    if path.metadata().is_ok_and(|entry| entry.is_file()) {
        let link = path
            .symlink_metadata()
            .is_ok_and(|entry| entry.is_symlink());
        let note = if link { " (a link)" } else { "" };
        lines.push(("keep", format!("{name}{note}")));
    }
}

/// A path that the planner's reader refuses, once, with the reason in words.
fn add_unread(lines: &mut Lines, path: &str, refusal: Refusal) {
    let name = refusal.path.as_deref().unwrap_or(path);
    let reason = match refusal.code {
        "linked" => "is a link or the wrong kind of entry",
        "too-large" => "is larger than 1 MiB",
        _ => "cannot be read",
    };
    let line = (
        "decide",
        format!("{name} {reason}, so it was not looked at"),
    );
    if !lines.contains(&line) {
        lines.push(line);
    }
}

fn is_definition(name: &str) -> bool {
    name.ends_with(".md") && name != "README.md"
}

#[derive(Default)]
struct Count {
    found: usize,
    links: usize,
}

impl Count {
    /// Counts the wanted files below `folder`; `false` when the folder does not exist.
    fn walk(
        &mut self,
        root: &Path,
        folder: &Path,
        depth: usize,
        wanted: Wanted,
    ) -> Result<bool, Refusal> {
        let Some(entries) = directory(root, folder)? else {
            return Ok(false);
        };
        for path in entries {
            let Ok(entry) = root.join(&path).symlink_metadata() else {
                continue;
            };
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if entry.is_symlink() {
                self.links += 1;
            } else if entry.is_dir() && depth > 0 {
                self.walk(root, &path, depth - 1, wanted)?;
            } else if entry.is_file() && wanted(&name) {
                self.found += 1;
            }
        }
        Ok(true)
    }
}

/// The hook commands by event, the permission rules and the fixed model of a settings document.
fn settings(bytes: &[u8]) -> Facts {
    let root: Value = serde_json::from_slice(bytes).ok()?;
    let root = root.as_object()?;
    let mut parts = Vec::new();
    if let Some(hooks) = root.get("hooks") {
        for (event, groups) in hooks.as_object()? {
            let event = super::renew::event(event);
            let actions = groups
                .as_array()?
                .iter()
                .filter_map(|group| group.get("hooks").and_then(Value::as_array))
                .flatten();
            let (mir, own): (Vec<_>, Vec<_>) = actions.partition(|action| {
                (action.get("command").and_then(Value::as_str)).is_some_and(names_mir_script)
            });
            parts.push(match (own.len(), mir.len()) {
                (own, 0) => format!("{event} {own} own"),
                (0, mir) => format!("{event} {mir} Mir"),
                (own, mir) => format!("{event} {own} own + {mir} Mir"),
            });
        }
    }
    let mut summary = Vec::new();
    if !parts.is_empty() {
        summary.push(format!("hook commands: {}", parts.join(", ")));
    }
    let rules: Vec<_> = ["allow", "ask", "deny"]
        .into_iter()
        .filter_map(|list| {
            let rules = root.get("permissions")?.get(list)?.as_array()?;
            Some(format!("{} {list}", rules.len()))
        })
        .collect();
    if !rules.is_empty() {
        summary.push(format!("permission rules: {}", rules.join(", ")));
    }
    let fixed = root.contains_key("model").then_some("model");
    Some((summary.join("; "), fixed.into_iter().collect()))
}

fn names_mir_script(command: &str) -> bool {
    ADOPTION_SCRIPTS
        .into_iter()
        .chain(guard_copy::paths())
        .chain([PRE_MERGE_SCRIPT, SESSION_START_SCRIPT])
        .any(|script| names_script(command, script))
}

fn config(bytes: &[u8]) -> Facts {
    let document = std::str::from_utf8(bytes).ok()?.parse::<Document>().ok()?;
    let fixed = ["model", "model_reasoning_effort"]
        .into_iter()
        .filter(|key| document.contains_key(key))
        .collect();
    Some((String::new(), fixed))
}

fn servers(bytes: &[u8]) -> Facts {
    let root: Value = serde_json::from_slice(bytes).ok()?;
    let count = match root.as_object()?.get("mcpServers") {
        None => 0,
        Some(servers) => servers.as_object()?.len(),
    };
    Some((format!("MCP servers: {count}"), Vec::new()))
}
