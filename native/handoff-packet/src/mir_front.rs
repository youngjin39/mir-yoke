//! Root classification before subcommand dispatch.
use std::{borrow::Cow, ffi::OsString, sync::OnceLock};

pub const SUBCOMMANDS: [&str; 19] = [
    "bootstrap",
    "bootstrap-adoption",
    "capability",
    "check",
    "context",
    "executor",
    "init",
    "loop",
    "memory",
    "migrate",
    "ontology",
    "policy",
    "problem",
    "project-hooks",
    "relations",
    "run-python",
    "runtime-manifest",
    "settings",
    "test",
];
/// What each of them is for, in the same order.
const PURPOSES: [&str; 19] = [
    "set up Mir in a new project",
    "check a project that already has content, and write its receipt",
    "the account installation of Mir: state, check, update",
    "check the documents and decision records of the project",
    "find documents and facts of the project; renew the search index",
    "run and follow a separate Codex job (only the mir of the plugin)",
    "connect a project: say its case, show the plan, apply it",
    "read or mark the next step of the plan",
    "store, find, change and end single facts of the project",
    "bring the memory database to the current schema",
    "check and read the map of terms; ask the Memory Keeper",
    "the model and effort of a task category",
    "report a Mir part that failed or misled you",
    "install or check the hook programs of a project",
    "read the declared relations of a requirement, module or file",
    "start Python in the environment of a project",
    "write or verify the manifest of a runtime",
    "the settings that hold here, each with its source",
    "list, run and prove the checks that the project declares",
];

static AS_INIT: OnceLock<()> = OnceLock::new();

/// From now on this process is `mir init` and not the program `mir-init`.
pub fn speak_as_init() {
    let _ = AS_INIT.set(());
}

/// A text of `mir-init` with the name under which it was started, so that a printed command runs.
/// It gets fixed texts only: a path can hold the same words.
pub fn spoken(text: &str) -> Cow<'_, str> {
    if AS_INIT.get().is_none() {
        return text.into();
    }
    text.replace("mir-init ", "mir init ")
        .replace("mir-init:", "mir init:")
        .into()
}

/// Return root-owned output, or defer a known command without executing it.
pub fn root(argv: &[OsString]) -> Option<(i32, Vec<u8>, Vec<u8>)> {
    if argv.is_empty() || matches!(argv[0].to_str(), Some("-h" | "--help" | "help")) {
        let mut help =
            "usage: mir <subcommand> [args]\n       mir <subcommand> --help\n\nsubcommands:\n"
                .to_owned();
        for (name, purpose) in SUBCOMMANDS.iter().zip(PURPOSES) {
            help += &format!("  {name:20}{purpose}\n");
        }
        return Some((
            if argv.is_empty() { 2 } else { 0 },
            help.into_bytes(),
            vec![],
        ));
    }
    let command = &argv[0];
    if command.to_str().is_some_and(|s| SUBCOMMANDS.contains(&s)) {
        return None;
    }
    let message = format!(
        "unknown subcommand: {}\n",
        crate::executor_text::repr_points(&crate::executor_text::os_points(command))
    );
    Some((2, vec![], message.into_bytes()))
}
