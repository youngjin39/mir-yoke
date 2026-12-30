//! Which Mir functions a tool call uses, as the fixed words that the hook log may hold.
#![forbid(unsafe_code)]
use handoff_packet::{
    hook_shell::Reading, mir_front::SUBCOMMANDS, plugin_pre_tool_entry::stream_extract,
    shell_read::starts,
};
use serde_json::Value;

const MAX_USES: usize = 8;
const MAX_NAME: usize = 80;
/// The names that a client gives the server of the plugin `mir-mcp`: Claude, Codex, and a client
/// that keeps the name of the server.
const MCP_SERVERS: [&str; 3] = [
    "mcp__plugin_mir-mcp_mir-mcp__",
    "mcp__mir_mcp__",
    "mcp__mir-mcp__",
];

/// A name without free text: lower-case letters, digits, `:` and `-`, and what `more` adds.
fn is_name(name: &str, more: &str) -> bool {
    let known = |c: char| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, ':' | '-') || more.contains(c)
    };
    (1..=MAX_NAME).contains(&name.len()) && name.chars().all(known)
}

fn is_mir_skill(name: &str) -> bool {
    let own = |(plugin, skill): (&str, &str)| plugin.starts_with("mir-") && !skill.is_empty();
    is_name(name, "") && name.split_once(':').is_some_and(own)
}

/// The subcommands that a shell command runs, each once and in the order of the shell. A name in a
/// quote is no use.
fn console(command: &str) -> Vec<String> {
    let mut used = Vec::new();
    // Most commands do not name the program, and are not read a second time.
    if !command.contains("mir") {
        return used;
    }
    // It only counts, so a text that was not read to its end loses a name and no more.
    let _ = starts(command, (), |start, ()| {
        let known = start.args.first().filter(|_| start.name == "mir");
        if let Some(name) = known.filter(|name| SUBCOMMANDS.contains(&name.as_str())) {
            let entry = format!("mir:{name}");
            if !used.contains(&entry) {
                used.push(entry);
            }
        }
        used.len() == MAX_USES
    });
    used
}

pub fn of_call(tool: &str, documents: &[Value]) -> Vec<String> {
    let input = |key| stream_extract(documents, true, &[key]);
    let reading = Reading::here();
    if reading.text(tool, "").is_some() {
        let command = input("command").and_then(|command| reading.text(tool, &command));
        return command.map_or_else(Vec::new, |command| console(&command.bash));
    }
    if tool == "Skill" {
        let skill = input("skill").filter(|name| is_mir_skill(name));
        return skill
            .map(|name| format!("skill:{name}"))
            .into_iter()
            .collect();
    }
    let of_mir = MCP_SERVERS
        .iter()
        .find_map(|server| tool.strip_prefix(server));
    let of_mir = of_mir.filter(|name| is_name(name, "_"));
    of_mir
        .map(|name| format!("mcp:{name}"))
        .into_iter()
        .collect()
}
