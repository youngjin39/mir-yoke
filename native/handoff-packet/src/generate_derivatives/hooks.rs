use super::Profile;
use super::paths::{Failure, Inputs, Tree, failure};
use crate::python_json::{self, Value};
use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::value::RawValue;
use std::path::Path;

const RENDERER: &str = "templates/common-harness/scripts/render-hook-configs.py";
pub(super) const DEFINITION: &str = "config/project-hooks.json";
// These identify the shipped renderers whose behavior is ported below.
// A project can replace the script with arbitrary code; its output is then unknown.
const RENDERER_SHA256: &str = "15542d82746257196148fc5fa1a36af92e5e680443ae084738e91eb71c0a778e";
/// The one before, which a project keeps until it updates its copy: it writes no `commandWindows`.
const EARLIER_RENDERER_SHA256: &str =
    "e5905a0cacf71420cc48741e03c692b3ce163d54560149f0acf9af8536e19905";
/// What stands before and behind the script in a `commandWindows`, the text that Codex on Windows
/// starts as `%COMSPEC% /C "<text>"` in place of `command`.
const WINDOWS_COMMAND: [&str; 2] = [
    concat!(
        r#""%ProgramFiles%\Git\bin\bash.exe" -c "r=$(git rev-parse --show-toplevel); "#,
        "export CLAUDE_PROJECT_DIR=$r; IFS=; set -f; exec bash $r/",
    ),
    "\"",
];
const RUNTIMES: [&str; 2] = ["claude", "codex"];

pub(super) fn registrations(
    inputs: &Inputs<'_>,
    tree: &mut Tree,
    profile: Profile,
    composition: Option<&super::composition::Composition>,
) -> Result<bool, Failure> {
    let renderer = Path::new(RENDERER);
    let definition = Path::new(DEFINITION);
    if !inputs.is_file(renderer)? || !inputs.is_file(definition)? {
        return Ok(false);
    }
    let bytes = inputs.bytes(renderer)?.0;
    let source = std::str::from_utf8(&bytes).unwrap_or_default();
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let normalized = source.replace("\r\n", "\n").replace('\r', "\n");
    let windows = match crate::digest::sha256(normalized.as_bytes()).as_str() {
        RENDERER_SHA256 => true,
        EARLIER_RENDERER_SHA256 => false,
        _ => return Err(failure(3, renderer, "unrecognized project hook renderer")),
    };
    let text = inputs
        .text(definition)?
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let json = python_json::parse(&text).map_err(hook_error)?;
    let version = match json.get("schema_version") {
        Some(Value::Number(number)) if matches!(number.token.as_str(), "1" | "2") => &number.token,
        _ => return Err(hook_error("schema_version must be 1 or 2")),
    };
    let events = json
        .get("events")
        .and_then(Value::as_object)
        // Without an event the project takes every hook from the account plugin.
        .ok_or_else(|| hook_error("events must be an object; an empty one registers no hook"))?;

    for (runtime, target) in RUNTIMES
        .into_iter()
        .zip([".claude/settings.json", ".codex/hooks.json"])
    {
        if composition
            .is_some_and(|c| c.keeps(target) || (c.settings_hooks.is_some() && runtime == "codex"))
        {
            continue;
        }
        let mut rendered = Vec::new();
        for (event, groups) in events.iter() {
            let event = event
                .as_str()
                .filter(|event| !event.is_empty())
                .ok_or_else(|| hook_error("event names must be non-empty strings"))?;
            let groups = groups
                .as_array()
                .filter(|groups| !groups.is_empty())
                .ok_or_else(|| hook_error(format!("event {event} must contain hook groups")))?;
            let groups = groups
                .iter()
                .filter_map(|group| {
                    render_group(group, runtime, event, version, profile, windows).transpose()
                })
                .collect::<Result<Vec<_>, _>>()?;
            if !groups.is_empty() {
                rendered.push((event, groups));
            }
        }
        let description = if runtime == "codex" {
            json.get("codex_notes")
                .filter(|notes| notes.truthy())
                .map(render_notes)
                .transpose()?
        } else {
            None
        };
        let config = Registration {
            description,
            hooks: Events(rendered),
        };
        let mut output = serde_json::to_string_pretty(&config).map_err(hook_error)?;
        output.push('\n');
        tree.text(target, output)?;
    }
    Ok(true)
}

fn hook_error(detail: impl std::fmt::Display) -> Failure {
    failure(
        1,
        Path::new(DEFINITION),
        format!("hook config render failed: {detail}"),
    )
}

/// The script that a `commandWindows` of the renderer starts, from the root of the project.
pub(crate) fn windows_script(command: &str) -> Option<&str> {
    command
        .strip_prefix(WINDOWS_COMMAND[0])?
        .strip_suffix(WINDOWS_COMMAND[1])
}

#[derive(Serialize)]
struct Registration<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    hooks: Events<'a>,
}

struct Events<'a>(Vec<(&'a str, Vec<Group<'a>>)>);

impl Serialize for Events<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (event, groups) in &self.0 {
            map.serialize_entry(event, groups)?;
        }
        map.end()
    }
}

#[derive(Serialize)]
struct Group<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    matcher: Option<&'a str>,
    hooks: Vec<Hook<'a>>,
}

#[derive(Serialize)]
struct Hook<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    command: String,
    #[serde(rename = "commandWindows", skip_serializing_if = "Option::is_none")]
    command_windows: Option<String>,
    timeout: Box<RawValue>,
    #[serde(rename = "statusMessage")]
    status: &'a str,
}

fn render_notes(notes: &Value) -> Result<String, Failure> {
    notes
        .as_array()
        .and_then(|notes| notes.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
        .map(|notes| notes.join(" "))
        .ok_or_else(|| hook_error("codex_notes must be an array of strings"))
}

fn render_group<'a>(
    group: &'a Value,
    runtime: &str,
    event: &str,
    version: &str,
    profile: Profile,
    windows: bool,
) -> Result<Option<Group<'a>>, Failure> {
    let runtimes = group
        .get("runtimes")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| hook_error("every hook group must declare runtimes"))?;
    if runtimes
        .iter()
        .any(|item| !item.as_str().is_some_and(|name| RUNTIMES.contains(&name)))
    {
        return Err(hook_error("hook group declares an unsupported runtime"));
    }
    if !runtimes.iter().any(|item| item.as_str() == Some(runtime)) {
        return Ok(None);
    }
    let hooks = group
        .get("hooks")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| hook_error("every hook group must contain hooks"))?;
    let matcher_value = group.get("matcher").filter(|value| !value.is_null());
    let rendered = hooks
        .iter()
        .map(|hook| {
            render_hook(
                hook,
                runtime,
                event,
                version,
                matcher_value,
                profile,
                windows,
            )
        })
        .collect::<Result<_, _>>()?;
    let matcher = matcher_value
        .map(|matcher| {
            matcher
                .as_str()
                .filter(|text| !text.is_empty())
                .ok_or_else(|| hook_error("matcher must be a non-empty string"))
        })
        .transpose()?;
    Ok(Some(Group {
        matcher,
        hooks: rendered,
    }))
}

fn positive_integer(value: &Value) -> Option<&str> {
    match value {
        Value::Number(number)
            if number.is_integer() && !number.token.starts_with('-') && number.token != "0" =>
        {
            Some(&number.token)
        }
        _ => None,
    }
}

fn render_hook<'a>(
    hook: &'a Value,
    runtime: &str,
    event: &str,
    version: &str,
    matcher: Option<&Value>,
    profile: Profile,
    windows: bool,
) -> Result<Hook<'a>, Failure> {
    let shape_error = || hook_error("hook must declare exactly one of script or native");
    let fields = hook.as_object().ok_or_else(shape_error)?;
    let (script, native) = (fields.get("script"), fields.get("native"));
    let allowed = [
        "script",
        "native",
        "timeout",
        "timeout_overrides",
        "statusMessage",
    ];
    if script.is_some() == native.is_some()
        || fields
            .keys()
            .any(|key| !key.as_str().is_some_and(|name| allowed.contains(&name)))
    {
        return Err(shape_error());
    }
    let script = script
        .map(|script| {
            script
                .as_str()
                .filter(|path| {
                    path.starts_with(".claude/hooks/")
                        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
                })
                .ok_or_else(|| hook_error("hook script must be below .claude/hooks/"))
        })
        .transpose()?;
    let mut timeout = fields
        .get("timeout")
        .and_then(positive_integer)
        .ok_or_else(|| hook_error("hook timeout must be a positive integer"))?;
    if let Some(overrides) = fields.get("timeout_overrides") {
        let overrides = overrides
            .as_object()
            .filter(|fields| {
                fields
                    .keys()
                    .all(|key| key.as_str().is_some_and(|name| RUNTIMES.contains(&name)))
            })
            .ok_or_else(|| hook_error("hook timeout_overrides must use supported runtime keys"))?;
        for (name, value) in overrides.iter() {
            let value = positive_integer(value)
                .ok_or_else(|| hook_error("hook timeout override must be a positive integer"))?;
            if name.as_str() == Some(runtime) {
                timeout = value;
            }
        }
    }
    let status = fields
        .get("statusMessage")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| hook_error("hook statusMessage must be non-empty"))?;
    let command = match (script, native) {
        (Some(script), None) if runtime == "claude" => {
            format!("bash \"${{CLAUDE_PROJECT_DIR}}/{script}\"")
        }
        (Some(script), None) => format!(
            "project_root=\"$(git rev-parse --show-toplevel)\" && CLAUDE_PROJECT_DIR=\"$project_root\" bash \"$project_root/{script}\""
        ),
        (None, Some(native)) => native_command(
            runtime,
            native_subcommand(native, event, version, matcher)?,
            profile,
        ),
        _ => return Err(shape_error()),
    };
    let command_windows = script
        .filter(|_| windows && runtime == "codex")
        .map(|script| WINDOWS_COMMAND.join(script));
    let timeout = RawValue::from_string(timeout.into()).map_err(hook_error)?;
    Ok(Hook {
        kind: "command",
        command,
        command_windows,
        timeout,
        status,
    })
}

fn native_subcommand(
    native: &Value,
    event: &str,
    version: &str,
    matcher: Option<&Value>,
) -> Result<&'static str, Failure> {
    let error = || hook_error("native hook must declare the exact project-hooks event argv in v2");
    let expected = match event {
        "PreCompact" => "pre-compact",
        "PostCompact" => "post-compact",
        "SessionStart" if matcher.and_then(Value::as_str) == Some("^compact$") => "compact-resume",
        "SessionEnd" => "session-end",
        _ => return Err(error()),
    };
    let args = native.get("args").and_then(Value::as_array);
    if version != "2"
        || !native.as_object().is_some_and(|object| object.len() == 2)
        || native.get("executable").and_then(Value::as_str) != Some(".mir/bin/project-hooks")
        || !matches!(args.map(Vec::as_slice), Some([arg]) if arg.as_str() == Some(expected))
    {
        return Err(error());
    }
    Ok(expected)
}

fn native_command(runtime: &str, subcommand: &str, profile: Profile) -> String {
    let suffix = match profile {
        Profile::Posix => "",
        Profile::WindowsGitBash => ".exe",
        Profile::WindowsPowerShell => return powershell_command(runtime, subcommand),
        Profile::WindowsCmd => return cmd_command(runtime, subcommand),
    };
    let root = if runtime == "claude" {
        r#"project_root="${CLAUDE_PROJECT_DIR:-}"; "#
    } else {
        r#"project_root="$(git rev-parse --show-toplevel 2>/dev/null)" || project_root=""; "#
    };
    let unavailable = r#"printf '%s\n' 'project-hooks: native unavailable' >&2; exit 0"#;
    format!(
        concat!(
            "{}",
            r#"if [ -z "$project_root" ] || [ "${{MIR_NATIVE_HOOKS:-1}}" = 0 ]; then {}; fi; "#,
            r#"native="$project_root/.mir/bin/project-hooks{}"; "#,
            r#"if [ -f "$native" ] && [ -x "$native" ] && [ ! -L "$native" ] && "#,
            r#"[ ! -L "$project_root/.mir" ] && [ ! -L "$project_root/.mir/bin" ] && "#,
            r#""$native" --mir-warmup </dev/null >/dev/null 2>&1; then "#,
            r#"CLAUDE_PROJECT_DIR="$project_root" "$native" {}; result=$?; "#,
            r#"case "$result" in 64|126|127) {};; *) exit "$result";; esac; else {}; fi"#,
        ),
        root, unavailable, suffix, subcommand, unavailable, unavailable
    )
}

fn powershell_command(runtime: &str, subcommand: &str) -> String {
    let unavailable =
        "[Console]::Error.WriteLine('mir-project-hooks: native hook unavailable'); exit 0";
    let root = if runtime == "claude" {
        "$mirRoot=$env:CLAUDE_PROJECT_DIR; ".into()
    } else {
        format!(
            "$mirRoot=git rev-parse --show-toplevel 2>$null; if ($LASTEXITCODE -ne 0) {{ {unavailable} }}; "
        )
    };
    format!(
        concat!(
            "if ($env:MIR_NATIVE_HOOKS -eq '0') {{ exit 0 }}; ",
            "try {{ {root}if ([string]::IsNullOrWhiteSpace($mirRoot)) {{ {unavailable} }}; ",
            "$mirDir=Join-Path $mirRoot '.mir'; ",
            "$mirBinDir=Join-Path $mirDir 'bin'; ",
            "$mirBinary=Join-Path $mirBinDir 'project-hooks.exe'; ",
            "foreach ($mirPath in @($mirDir,$mirBinDir,$mirBinary)) {{ ",
            "$mirItem=Get-Item -LiteralPath $mirPath -Force -ErrorAction Stop; ",
            "if (($mirItem.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) ",
            "{{ {unavailable} }} ",
            "}}; ",
            "if (!(Test-Path -LiteralPath $mirDir -PathType Container) -or ",
            "!(Test-Path -LiteralPath $mirBinDir -PathType Container) -or ",
            "!(Test-Path -LiteralPath $mirBinary -PathType Leaf)) ",
            "{{ {unavailable} }}; ",
            "$env:CLAUDE_PROJECT_DIR=$mirRoot; ",
            "$null | & $mirBinary --mir-warmup >$null 2>&1; ",
            "if ($LASTEXITCODE -ne 0) {{ {unavailable} }}; ",
            "& $mirBinary {subcommand}; $mirStatus=$LASTEXITCODE; ",
            "if ($mirStatus -in @(64,126,127)) {{ {unavailable} }}; ",
            "exit $mirStatus ",
            "}} catch {{ {unavailable} }}",
        ),
        root = root,
        unavailable = unavailable,
        subcommand = subcommand,
    )
}

fn cmd_command(runtime: &str, subcommand: &str) -> String {
    let unavailable = "(echo mir-project-hooks: native hook unavailable 1>&2 & exit /b 0)";
    let root = if runtime == "claude" {
        r#"set "_mir_root=%CLAUDE_PROJECT_DIR%""#
    } else {
        concat!(
            r#"set "_mir_root=" & for /f "delims=" %R in "#,
            "('git rev-parse --show-toplevel 2^>nul') do ",
            r#"set "_mir_root=%R""#,
        )
    };
    format!(
        concat!(
            r#"cmd /d /v:off /s /c "{root} & cmd /d /v:on /s /c ""#,
            r#"if "!MIR_NATIVE_HOOKS!"=="0" exit /b 0 & "#,
            "if not defined _mir_root {unavailable} & ",
            r#"set "_mir_binary=!_mir_root!\.mir\bin\project-hooks.exe" & "#,
            r#"for %A in ("!_mir_root!\.mir" "!_mir_root!\.mir\bin" "!_mir_binary!") do ("#,
            r#"set "_mir_attr=%~aA" & "#,
            "if not defined _mir_attr {unavailable} & ",
            r#"if not "!_mir_attr:l=!"=="!_mir_attr!" {unavailable}"#,
            ") & ",
            r#"for %A in ("!_mir_binary!") do ("#,
            r#"set "_mir_attr=%~aA" & "#,
            r#"if "!_mir_attr:~0,1!"=="d" {unavailable}"#,
            ") & ",
            r#"if not exist "!_mir_root!\.mir\bin\." {unavailable} & "#,
            r#"set "CLAUDE_PROJECT_DIR=!_mir_root!" & "#,
            r#""!_mir_binary!" --mir-warmup <nul >nul 2>&1 & "#,
            r#"set "_mir_status=!errorlevel!" & "#,
            r#"if not "!_mir_status!"=="0" {unavailable} & "#,
            r#""!_mir_binary!" {subcommand} & "#,
            r#"set "_mir_status=!errorlevel!" & "#,
            r#"if "!_mir_status!"=="64" {unavailable} & "#,
            r#"if "!_mir_status!"=="126" {unavailable} & "#,
            r#"if "!_mir_status!"=="127" {unavailable} & "#,
            r#"exit /b !_mir_status!"""#,
        ),
        root = root,
        unavailable = unavailable,
        subcommand = subcommand,
    )
}

// Accept only the closed registration shape emitted by this renderer. Values
// may differ after definition edits; unknown fields remain independent inputs.
pub(super) fn generated_preimage(text: &str) -> bool {
    use serde::Deserialize;
    use std::collections::BTreeMap;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Settings {
        hooks: BTreeMap<String, Vec<PreimageGroup>>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct PreimageGroup {
        #[serde(default)]
        matcher: Option<String>,
        hooks: Vec<PreimageHook>,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct PreimageHook {
        #[serde(rename = "type")]
        kind: String,
        command: String,
        timeout: u64,
        #[serde(rename = "statusMessage")]
        status: String,
    }
    serde_json::from_str::<Settings>(text).is_ok_and(|settings| {
        settings.hooks.iter().all(|(event, groups)| {
            !event.is_empty()
                && !groups.is_empty()
                && groups.iter().all(|group| {
                    let _ = &group.matcher;
                    !group.hooks.is_empty()
                        && group.hooks.iter().all(|hook| {
                            let _ = (&hook.command, &hook.status);
                            hook.kind == "command" && hook.timeout > 0
                        })
                })
        })
    })
}
