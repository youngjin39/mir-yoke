#![forbid(unsafe_code)]
#[path = "support/venv_python.rs"]
mod venv_python;
use handoff_packet::mir_cli::bootstrap::{
    CommandOutput, CommandRequest, Host, compile_adopter_agent_catalog, ensure_authored_files,
    reset_provider_contract_state, validate_surfaces_for_profile,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};
#[path = "../src/digest.rs"]
mod digest;

type Snapshot = Vec<(String, Vec<u8>, u32)>;

const ROUTES: [&str; 2] = ["native", "python"];
// Actions only select a scenario; every observation is declared by the case file.
const RESET_ACTIONS: [&str; 20] = [
    "explicit-empty",
    "missing-array",
    "null-array",
    "invalid-path",
    "nonempty-no-orchestrator",
    "missing-md",
    "missing-toml",
    "source-alias",
    "no-source",
    "blocked-retry",
    "blocked-selected-retry",
    "nonempty-custom",
    "duplicate",
    "malformed-array",
    "null-inventory",
    "null-catalog",
    "null-agent-inventory",
    "shared-source",
    "historic-minimal",
    "mixed-format",
];
const ADMISSION_ACTIONS: [&str; 3] = ["combined-errors", "unused-null", "compiler-alias"];
// Two selected roles, `main` and a second one, whose sources are or are not one file.
const TWO_ROLE_ACTIONS: [&str; 8] = [
    "two-roles-distinct",
    "two-roles-own-mirror-link",
    "two-roles-hard-link-md",
    "two-roles-hard-link-toml",
    "two-roles-hard-link-md-missing-toml",
    "two-roles-symlink-md",
    "two-roles-case-variant",
    "two-roles-case-apart",
];
// `main` and the roles a case lists, some of whose files are hard links to others.
const LAYOUT_ACTION: &str = "role-layout";
const OPERATIONS: [&str; 3] = ["compile", "reset", "authored"];
/// Compile, reset and authored write different files when they succeed.
fn per_operation(action: &str) -> bool {
    action == "compiler-alias" || action == LAYOUT_ACTION || TWO_ROLE_ACTIONS.contains(&action)
}
/// The Markdown source and TOML mirror of each role.
fn role_files<'a>(roles: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    roles
        .into_iter()
        .flat_map(|role| {
            [
                format!(".claude/agents/{role}.md"),
                format!(".codex/agents/{role}.toml"),
            ]
        })
        .collect()
}

fn put(root: &Path, name: &str, body: &[u8]) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

struct Local;
impl Host for Local {
    fn env(&mut self, _: &str) -> Option<String> {
        None
    }
    fn resolve(
        &mut self,
        path: &Path,
    ) -> Result<std::path::PathBuf, handoff_packet::mir_cli::bootstrap::Error> {
        Ok(path.to_owned())
    }
    fn expanduser(
        &mut self,
        path: &Path,
    ) -> Result<std::path::PathBuf, handoff_packet::mir_cli::bootstrap::Error> {
        Ok(path.to_owned())
    }
    fn is_dir(&mut self, path: &Path) -> bool {
        path.is_dir()
    }
    fn writable(&mut self, _: &Path) -> bool {
        true
    }
    fn device(&mut self, _: &Path) -> Result<u64, handoff_packet::mir_cli::bootstrap::Error> {
        Ok(0)
    }
    // Authored bootstrap reads the base commit; the test project is no Git repository.
    fn run(
        &mut self,
        request: &CommandRequest,
    ) -> Result<CommandOutput, handoff_packet::mir_cli::bootstrap::Error> {
        if request.argv != ["git", "rev-parse", "HEAD"] {
            return Err(handoff_packet::mir_cli::bootstrap::Error::new(
                "AssertionError",
                "unexpected",
            ));
        }
        Ok(CommandOutput {
            returncode: 128,
            stdout: vec![],
            stderr: b"fatal: not a git repository\n".to_vec(),
        })
    }
}
fn snapshot(root: &Path) -> Vec<(String, Vec<u8>, u32)> {
    fn mode(path: &Path) -> u32 {
        let permissions = fs::metadata(path).unwrap().permissions();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            permissions.mode()
        }
        #[cfg(not(unix))]
        {
            u32::from(permissions.readonly())
        }
    }
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>, u32)>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                out.push((named(root, &path), vec![], mode(&path)));
                walk(root, &path, out);
            } else {
                out.push((
                    named(root, &path),
                    rooted(root, fs::read(&path).unwrap()),
                    mode(&path),
                ));
            }
        }
    }
    let mut out = vec![];
    walk(root, root, &mut out);
    out.sort();
    out
}
/// The case files name each file of a project with `/`; only this listing has the names of Windows.
fn named(root: &Path, path: &Path) -> String {
    slashes(path.strip_prefix(root).unwrap())
}
fn slashes(path: &Path) -> String {
    let path = path.to_str().unwrap();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    }
}
/// The folder of one project. A person gives it without the long prefix of `canonicalize`.
fn project(temp: &tempfile::TempDir) -> PathBuf {
    let path = temp.path().canonicalize().unwrap();
    let path = path.to_str().unwrap();
    path.strip_prefix(r"\\?\").unwrap_or(path).into()
}
/// A UTF-8 file that names its own project reads `<root>` there, as diagnostics do. Both routes write
/// a path with `/`: another form stays and is a mismatch.
fn rooted(root: &Path, bytes: Vec<u8>) -> Vec<u8> {
    match String::from_utf8(bytes) {
        Ok(text) => text.replace(&slashes(root), "<root>").into_bytes(),
        Err(error) => error.into_bytes(),
    }
}
/// Each created or changed path maps to the SHA-256 of its bytes; a removed path maps to null.
fn changes(before: &Snapshot, after: &Snapshot) -> Value {
    let index = |snapshot: &Snapshot| -> BTreeMap<String, (Vec<u8>, u32)> {
        snapshot
            .iter()
            .map(|(path, bytes, mode)| (path.clone(), (bytes.clone(), *mode)))
            .collect()
    };
    let (old, new) = (index(before), index(after));
    let mut out = serde_json::Map::new();
    for (path, entry) in &new {
        if old.get(path) != Some(entry) {
            out.insert(path.clone(), json!(digest::sha256(&entry.0)));
        }
    }
    for path in old.keys().filter(|path| !new.contains_key(*path)) {
        out.insert(path.clone(), Value::Null);
    }
    Value::Object(out)
}

fn load_case(name: &str) -> Value {
    let file = format!("{name}.json");
    let bytes = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/role-bootstrap")
            .join(&file),
    )
    .unwrap();
    // serde_json keeps the last copy of a repeated key, so a case file may name each key once.
    if let Err(error) = serde_json::from_slice::<UniqueKeys>(&bytes) {
        panic!("{file}: {error}");
    }
    let case = serde_json::from_slice(&bytes).unwrap();
    validate_case(&file, &case);
    case
}

/// Reads a JSON document only to refuse an object that repeats a key, at any depth.
struct UniqueKeys;
impl<'de> serde::Deserialize<'de> for UniqueKeys {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueKeys)
    }
}
impl<'de> serde::de::Visitor<'de> for UniqueKeys {
    type Value = UniqueKeys;
    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a JSON value")
    }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<Self, E> {
        Ok(self)
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut items: A) -> Result<Self, A::Error> {
        while items.next_element::<UniqueKeys>()?.is_some() {}
        Ok(self)
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut entries: A) -> Result<Self, A::Error> {
        let mut keys = std::collections::BTreeSet::new();
        while let Some(key) = entries.next_key::<String>()? {
            if keys.contains(&key) {
                return Err(serde::de::Error::custom(format!("duplicate key `{key}`")));
            }
            entries.next_value::<UniqueKeys>()?;
            keys.insert(key);
        }
        Ok(self)
    }
}

/// A case must declare every field its action reads and nothing the runner would ignore.
fn validate_case(file: &str, case: &Value) {
    let Some(fields) = case.as_object() else {
        panic!("{file}: a case must be a JSON object");
    };
    let Some(action) = fields.get("action").and_then(Value::as_str) else {
        panic!("{file}: missing required field `action`");
    };
    let mut required = vec![
        "action",
        "routes",
        "expected_visible_result",
        "expected_durable_bytes",
    ];
    let mut optional = vec![];
    if action == "surface" {
        let inputs: Vec<&str> = ["pack", "missing", "unreadable", "aliases"]
            .into_iter()
            .filter(|field| fields.contains_key(*field))
            .collect();
        assert_eq!(
            inputs.len(),
            1,
            "{file}: a surface case declares exactly one of `pack`, `missing`, `unreadable` or `aliases`"
        );
        required.push(inputs[0]);
        if inputs[0] == "pack" {
            required.extend(["requires_roles", "invalid"]);
            optional.push("expected_prefix");
        }
    } else if action == "compiler-alias" {
        required.push("aliases");
        optional.extend(["extra_packs", "extra_pack_agents"]);
    } else if action == "two-roles-case-variant" {
        // Only a case-sensitive volume keeps `Main.md` apart from `main.md`.
        required.push("expected_case_sensitive_result");
    } else if action == "two-roles-case-apart" {
        // There `Main.md` and `Main.toml` are written as files of their own and publish.
        required.extend([
            "expected_case_sensitive_result",
            "expected_case_sensitive_durable_bytes",
        ]);
    } else if TWO_ROLE_ACTIONS.contains(&action) {
        required.push("expected_surface_result");
    } else if action == LAYOUT_ACTION {
        required.extend(["roles", "hard_links", "expected_surface_result"]);
    } else if ADMISSION_ACTIONS.contains(&action) {
        required.push("expected_error");
    } else if action == "authored-refusal" || RESET_ACTIONS.contains(&action) {
        required.push("expected_success");
        if action != "missing-array" {
            required.push("selected_agents");
        }
        if action.starts_with("blocked-") {
            required.push("expected_blocked_result");
        }
        if action == "historic-minimal" || action == "mixed-format" {
            required.push("expected_surface_result");
        }
    } else {
        panic!("{file}: unknown action `{action}`");
    }
    for field in &required {
        assert!(
            fields.contains_key(*field),
            "{file}: missing required field `{field}`"
        );
    }
    for field in fields.keys() {
        assert!(
            required.contains(&field.as_str()) || optional.contains(&field.as_str()),
            "{file}: field `{field}` is not part of action `{action}`"
        );
    }
    let Some(routes) = fields["routes"].as_array().filter(|r| !r.is_empty()) else {
        panic!("{file}: `routes` must be a non-empty array");
    };
    for (index, route) in routes.iter().enumerate() {
        assert!(
            route.as_str().is_some_and(|route| ROUTES.contains(&route)),
            "{file}: unknown route {route} in `routes`"
        );
        assert!(
            !routes[..index].contains(route),
            "{file}: duplicate route {route} in `routes`"
        );
    }
    let list = |value: &Value| {
        value
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string))
    };
    if let Some(packs) = fields.get("extra_packs") {
        assert!(list(packs), "{file}: `extra_packs` must list pack names");
    }
    if let Some(agents) = fields.get("extra_pack_agents") {
        assert!(
            list(agents) && fields.contains_key("extra_packs"),
            "{file}: `extra_pack_agents` must list the agents of the packs in `extra_packs`"
        );
    }
    // The surface setup reads only these forms; any other would pass unread.
    if let Some(prefix) = fields.get("expected_prefix") {
        assert!(
            list(prefix),
            "{file}: `expected_prefix` must list the first surface errors"
        );
    }
    if let Some(missing) = fields.get("missing") {
        assert!(
            missing
                .as_str()
                .is_some_and(|kind| ["md", "toml"].contains(&kind)),
            "{file}: `missing` must be `md` or `toml`, the role file the case leaves out"
        );
    }
    if let Some(unreadable) = fields.get("unreadable") {
        assert!(
            unreadable.as_bool() == Some(true),
            "{file}: `unreadable` must be true"
        );
    }
    let visible = &fields["expected_visible_result"];
    if action == "surface" {
        assert!(
            list(visible),
            "{file}: `expected_visible_result` must list the exact surface errors"
        );
    } else {
        assert!(
            visible.is_string(),
            "{file}: `expected_visible_result` must be `success` or the exact error"
        );
    }
    if let Some(errors) = fields.get("expected_surface_result") {
        assert!(
            list(errors),
            "{file}: `expected_surface_result` must list the exact surface errors"
        );
    }
    if let Some(error) = fields.get("expected_blocked_result") {
        assert!(
            error.is_string(),
            "{file}: `expected_blocked_result` must be the exact error"
        );
    }
    if let Some(result) = fields.get("expected_case_sensitive_result") {
        assert!(
            result.is_string(),
            "{file}: `expected_case_sensitive_result` must be `success` or the exact error"
        );
    }
    if let Some(roles) = fields.get("roles") {
        // Lowercase names, so no two roles can fold into one file name.
        let names: Vec<&str> = roles
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        assert!(
            !names.is_empty()
                && names.len() == roles.as_array().map_or(0, Vec::len)
                && names.iter().enumerate().all(|(index, role)| {
                    *role != "main"
                        && !role.is_empty()
                        && role.bytes().all(|b| b.is_ascii_lowercase())
                        && !names[..index].contains(role)
                }),
            "{file}: `roles` must list the distinct lowercase roles selected after `main`"
        );
        let files = role_files(std::iter::once("main").chain(names));
        let named = |path: &str| files.iter().any(|file| file == path);
        assert!(
            fields["hard_links"].as_object().is_some_and(|links| {
                !links.is_empty()
                    && links.iter().all(|(link, target)| {
                        named(link)
                            && !link.contains("/main.")
                            && target.as_str().is_some_and(|target| {
                                named(target) && target != link && !links.contains_key(target)
                            })
                    })
            }),
            "{file}: `hard_links` must map files of the listed roles (not `main`) to other role files that are no links"
        );
    }
    let paths = |value: &Value| {
        value
            .as_object()
            .is_some_and(|paths| paths.values().all(|v| v.is_string() || v.is_null()))
    };
    let durable = &fields["expected_durable_bytes"];
    let per_operation_paths = |value: &Value| {
        value.as_object().is_some_and(|operations| {
            operations.len() == OPERATIONS.len()
                && OPERATIONS
                    .iter()
                    .all(|operation| operations.get(*operation).is_some_and(paths))
        })
    };
    if let Some(bytes) = fields.get("expected_case_sensitive_durable_bytes") {
        assert!(
            per_operation_paths(bytes),
            "{file}: `expected_case_sensitive_durable_bytes` must map compile, reset and authored to their changed paths"
        );
    }
    if per_operation(action) {
        assert!(
            per_operation_paths(durable),
            "{file}: `expected_durable_bytes` must map compile, reset and authored to their changed paths"
        );
    } else {
        assert!(
            paths(durable),
            "{file}: `expected_durable_bytes` must map each changed path to its SHA-256 or null"
        );
    }
    if let Some(success) = fields.get("expected_success") {
        assert_eq!(
            success.as_bool(),
            Some(*visible == "success"),
            "{file}: `expected_success` disagrees with `expected_visible_result`"
        );
    }
    if let Some(error) = fields.get("expected_error") {
        assert!(
            error
                .as_str()
                .is_some_and(|error| *visible == format!("ValueError: {error}")),
            "{file}: `expected_error` disagrees with `expected_visible_result`"
        );
    }
}
fn routes(case: &Value) -> Vec<String> {
    case["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|route| route.as_str().unwrap().to_owned())
        .collect()
}

/// Collects every mismatch of one case, then compares the routes step by step.
struct Report {
    file: String,
    failures: Vec<String>,
    runs: Vec<(String, String, Value, Snapshot)>,
}
impl Report {
    fn new(name: &str) -> Self {
        Self {
            file: format!("{name}.json"),
            failures: vec![],
            runs: vec![],
        }
    }
    /// Diagnostics may name the project; its temporary root reads as `<root>`.
    fn observe(
        &mut self,
        step: &str,
        route: &str,
        declared: (&Value, &Value),
        root: &Path,
        before: &Snapshot,
        result: Value,
    ) {
        let name = slashes(root);
        let text = |value: &Value| json!(value.as_str().unwrap().replace(&name, "<root>"));
        let result = match &result {
            Value::Array(items) => Value::Array(items.iter().map(text).collect()),
            value => text(value),
        };
        let after = snapshot(root);
        let changed = changes(before, &after);
        for (kind, declared, observed) in [
            ("visible result", declared.0, &result),
            ("durable bytes", declared.1, &changed),
        ] {
            if declared != observed {
                self.failures.push(format!(
                    "{step} on {route}: {kind}\n  declared {declared}\n  observed {observed}"
                ));
            }
        }
        self.runs.push((step.into(), route.into(), result, after));
    }
    fn finish(self) {
        let Self {
            file,
            mut failures,
            runs,
        } = self;
        // Where both routes run a step, the diagnostic and the whole project must match.
        for (index, (step, route, result, after)) in runs.iter().enumerate() {
            for (other_step, other_route, other_result, other_after) in &runs[index + 1..] {
                if other_step == step && (other_result != result || other_after != after) {
                    failures.push(format!(
                        "{step}: {route} and {other_route} differ\n  {route} {result}\n  {other_route} {other_result}\n  files {}",
                        changes(after, other_after)
                    ));
                }
            }
        }
        assert!(failures.is_empty(), "{file}:\n{}", failures.join("\n"));
    }
}

fn python(root: &Path, code: &str) -> Value {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = std::process::Command::new(venv_python::venv_python())
        .env("PYTHONPATH", repo.join("src"))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg(format!(
            "import json, sys\nfrom pathlib import Path\nfrom mir.cli import bootstrap\nroot = Path(sys.argv[1])\n{code}"
        ))
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    serde_json::from_str(stdout.lines().last().unwrap_or_default()).unwrap()
}
/// The visible result of one operation: `success` or `<error class>: <message>`.
fn run(root: &Path, route: &str, operation: &str) -> Value {
    if route == "native" {
        let result = match operation {
            "compile" => compile_adopter_agent_catalog(root, "code_app").map(|_| ()),
            "reset" => reset_provider_contract_state(
                root,
                "sample",
                "code_app",
                "Sample product",
                &mut Local,
            ),
            _ => ensure_authored_files(
                root,
                "sample",
                "code_app",
                "Sample product",
                &["Rust".into()],
                None,
                None,
                true,
                &mut Local,
            ),
        };
        return match result {
            Ok(()) => json!("success"),
            Err(error) => json!(format!("{}: {error}", error.class)),
        };
    }
    let call = match operation {
        "compile" => "_compile_adopter_agent_catalog(root, 'code_app')",
        "reset" => "_reset_provider_contract_state(root, 'sample', 'code_app', 'Sample product')",
        _ => {
            "_ensure_authored_files(root, 'sample', 'code_app', 'Sample product', ['Rust'], None, None, replace_provider_profile=True)"
        }
    };
    python(
        root,
        &[
            // The same base-commit observation as the native host; no other command runs.
            "import subprocess\nfrom unittest.mock import patch\n",
            "def git(argv, **kwargs):\n    if argv != ['git', 'rev-parse', 'HEAD']:\n        raise AssertionError('unexpected')\n",
            "    return subprocess.CompletedProcess(argv, 128, '', 'fatal: not a git repository\\n')\n",
            "try:\n    with patch.object(bootstrap.subprocess, 'run', git):\n        bootstrap.",
            call,
            "\nexcept Exception as exc:\n    print(json.dumps(type(exc).__name__ + ': ' + str(exc)))",
            "\nelse:\n    print(json.dumps('success'))",
        ]
        .concat(),
    )
}

fn surface_errors(root: &Path, route: &str) -> Value {
    if route == "native" {
        json!(
            validate_surfaces_for_profile(root, "alias", &mut Local)
                .unwrap()
                .0
        )
    } else {
        python(
            root,
            "from unittest.mock import patch\nwith patch('shutil.which', return_value=None):\n    print(json.dumps(bootstrap._validate_surfaces(root, 'alias')[0]))",
        )
    }
}

fn check_surface(case: &Value, root: &Path, route: &str, report: &mut Report) {
    let missing = case["missing"].as_str();
    let pack = if missing.is_some() {
        json!({"agents":[".claude/agents/main-orchestrator.md"]})
    } else {
        case["pack"].clone()
    };
    put(
        root,
        "config/capability-sources.json",
        &serde_json::to_vec(&json!({
            "profiles":{"aliases":{"alias":"selected"},"packs":{
                "selected":pack,"unselected":{"agents":null}
            }}
        }))
        .unwrap(),
    );
    if case["unreadable"] == true {
        put(root, "config/capability-sources.json", b"{");
    }
    if let Some(missing) = missing {
        for name in [
            ".claude/agents/main-orchestrator.md",
            ".codex/agents/main-orchestrator.toml",
        ] {
            if !name.ends_with(missing) {
                put(root, name, b"selected role");
            }
        }
        put(
            root,
            "config/repo-agent-management.json",
            b"authored catalog",
        );
    }
    let before = snapshot(root);
    let errors = surface_errors(root, route);
    let text = |error: &Value, part: &str| error.as_str().unwrap().contains(part);
    let listed = errors.as_array().unwrap();
    // The historic list pack keeps the error order of the earlier readers.
    if let Some(expected) = case["expected_prefix"].as_array() {
        assert_eq!(
            &listed[..expected.len().min(listed.len())],
            expected.as_slice()
        );
    }
    if case.get("pack").is_some() {
        assert_eq!(
            listed
                .iter()
                .any(|e| text(e, "registry is empty") && text(e, "sub-agent")),
            case["requires_roles"].as_bool().unwrap()
        );
        assert_eq!(
            listed
                .iter()
                .any(|e| text(e, "invalid selected agent surfaces")),
            case["invalid"].as_bool().unwrap(),
            "{errors:?}"
        );
    }
    report.observe(
        "surface",
        route,
        (
            &case["expected_visible_result"],
            &case["expected_durable_bytes"],
        ),
        root,
        &before,
        errors,
    );
}

fn check_case(name: &str) {
    let case = load_case(name);
    let action = case["action"].as_str().unwrap();
    let declared = (
        &case["expected_visible_result"],
        &case["expected_durable_bytes"],
    );
    // A blocked attempt and a surface preflight never write.
    let unchanged = json!({});
    let mut report = Report::new(name);
    {
        for route in routes(&case) {
            let route = route.as_str();
            let temp = tempfile::tempdir().unwrap();
            let root = &project(&temp);
            if action == "surface" {
                check_surface(&case, root, route, &mut report);
                continue;
            }
            let original = serde_json::to_vec(&json!({
                "catalog":{"agents":{"main":{"role":"control_plane","source_path":".claude/agents/main.md"}},"skills":{}},
                "templates":{"code_app":{}}})).unwrap();
            put(root, "config/repo-agent-management.json", &original);
            put(root, "config/adopter-payload.json", serde_json::to_string(&json!({
                "files":[{"path":"config/repo-agent-management.json","sha256":digest::sha256(&original)}]
            })).unwrap().as_bytes());
            let mut pack = json!({"plugins":[]});
            if let Some(paths) = case.get("selected_agents") {
                pack["agents"] = paths.clone();
            }
            let mut catalog: Value = serde_json::from_slice(&original).unwrap();
            if action == "nonempty-no-orchestrator" {
                catalog["catalog"]["agents"]["main"]["role"] = json!("review");
            }
            if action == "source-alias" {
                catalog["catalog"]["agents"]["main"]["source_path"] =
                    json!(".claude/agents/other.md");
            }
            if action == "historic-minimal" || action == "mixed-format" || action == "no-source" {
                catalog["catalog"]["agents"]["main"]
                    .as_object_mut()
                    .unwrap()
                    .remove("source_path");
            }
            if action == "authored-refusal" {
                catalog["catalog"]["agents"] = json!({});
            }
            if action == "null-catalog" {
                catalog = Value::Null;
            }
            if action == "null-inventory" {
                catalog["catalog"] = Value::Null;
            }
            if action == "shared-source" {
                catalog["catalog"]["agents"]["other"] =
                    json!({"source_path":".claude/agents/main.md"});
            }
            let original = serde_json::to_vec(&catalog).unwrap();
            put(root, "config/repo-agent-management.json", &original);
            put(root, "config/adopter-payload.json", serde_json::to_string(&json!({
                "files":[{"path":"config/repo-agent-management.json","sha256":digest::sha256(&original)}]
            })).unwrap().as_bytes());
            put(
                root,
                "config/capability-sources.json",
                serde_json::to_string(&json!({
                    "source":{"url":"https://example.invalid/provider","ref":"v1"},
                    "plugins":{}, "profiles":{"packs":{"code_app":pack}}
                }))
                .unwrap()
                .as_bytes(),
            );
            if action == "null-agent-inventory" {
                let path = root.join("config/capability-sources.json");
                let mut caps: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
                caps["agents"] = Value::Null;
                fs::write(path, serde_json::to_vec(&caps).unwrap()).unwrap();
            }
            if action != "missing-md" {
                put(
                    root,
                    ".claude/agents/main.md",
                    b"# Local role
",
                );
            }
            if action != "missing-toml" {
                put(
                    root,
                    ".codex/agents/main.toml",
                    b"name = 'main'
",
                );
            }
            put(root, "CLAUDE.md", b"provider contract");
            let mut payload: Value = serde_json::from_slice(
                &fs::read(root.join("config/adopter-payload.json")).unwrap(),
            )
            .unwrap();
            payload["files"]
                .as_array_mut()
                .unwrap()
                .push(json!({"path":"CLAUDE.md","sha256":digest::sha256(b"provider contract")}));
            put(
                root,
                "config/adopter-payload.json",
                serde_json::to_vec(&payload).unwrap().as_slice(),
            );
            if action == "blocked-retry" || action == "blocked-selected-retry" {
                let caps_path = root.join("config/capability-sources.json");
                let valid = fs::read(&caps_path).unwrap();
                let mut invalid: Value = serde_json::from_slice(&valid).unwrap();
                invalid["profiles"]["packs"]["code_app"]["agents"] =
                    json!([".claude/agents/main.md"]);
                fs::write(&caps_path, serde_json::to_vec(&invalid).unwrap()).unwrap();
                let mirror = root.join(".codex/agents/main.toml");
                fs::remove_file(&mirror).unwrap();
                let before = snapshot(root);
                let result = run(root, route, "reset");
                report.observe(
                    "blocked reset",
                    route,
                    (&case["expected_blocked_result"], &unchanged),
                    root,
                    &before,
                    result,
                );
                fs::write(mirror, b"name = 'main'\n").unwrap();
                fs::write(caps_path, valid).unwrap();
            }
            if action == "historic-minimal" {
                fs::remove_file(root.join(".claude/agents/main.md")).unwrap();
                fs::remove_file(root.join(".codex/agents/main.toml")).unwrap();
            }
            if action == "historic-minimal" || action == "mixed-format" {
                let caps_path = root.join("config/capability-sources.json");
                let mut caps: Value =
                    serde_json::from_slice(&fs::read(&caps_path).unwrap()).unwrap();
                caps["profiles"]["aliases"] = json!({"alias":"code_app"});
                fs::write(caps_path, serde_json::to_vec(&caps).unwrap()).unwrap();
                let before = snapshot(root);
                let errors = surface_errors(root, route);
                report.observe(
                    "alias surface",
                    route,
                    (&case["expected_surface_result"], &unchanged),
                    root,
                    &before,
                    errors,
                );
            }
            let before = snapshot(root);
            if action == "authored-refusal" {
                let result = run(root, route, "authored");
                report.observe("authored", route, declared, root, &before, result);
                continue;
            }
            let result = run(root, route, "reset");
            report.observe("reset", route, declared, root, &before, result);
            if *declared.0 != "success" {
                // A refused reset is followed by the authored path: same refusal, same files.
                let result = run(root, route, "authored");
                report.observe("authored", route, declared, root, &before, result);
            }
        }
    }
    report.finish();
}

/// Writes the project; returns whether this volume folds `Main.md` into `main.md`.
fn admission_root(case: &Value, root: &Path) -> bool {
    let mut agents =
        json!({"main":{"role":"control_plane","source_path":".claude/agents/main.md"}});
    let mut plugins = json!({});
    let mut selected_plugins = json!([]);
    let mut profiles =
        json!({"packs":{"code_app":{"agents":[".claude/agents/main.md"],"plugins":[]}}});
    let action = case["action"].as_str().unwrap();
    // The second role is `other`, or `Main`, which differs from `main` by case only.
    let second = if action == "two-roles-case-variant" || action == "two-roles-case-apart" {
        "Main"
    } else {
        "other"
    };
    match action {
        "combined-errors" => {
            agents["main"]["source_path"] = json!(".claude/agents/other.md");
            plugins = json!({"tools":{"skills":["missing"]}});
            selected_plugins = json!(["tools"]);
        }
        "unused-null" => agents["bad"] = Value::Null,
        _ if TWO_ROLE_ACTIONS.contains(&action) => {
            let source = format!(".claude/agents/{second}.md");
            agents[second] = json!({"role":"review","source_path":source});
            profiles["packs"]["code_app"]["agents"] = json!([".claude/agents/main.md", source]);
        }
        LAYOUT_ACTION => {
            let mut selected = vec![json!(".claude/agents/main.md")];
            for role in case["roles"].as_array().unwrap() {
                let role = role.as_str().unwrap();
                let source = format!(".claude/agents/{role}.md");
                agents[role] = json!({"role":"review","source_path":source});
                selected.push(json!(source));
            }
            profiles["packs"]["code_app"]["agents"] = Value::Array(selected);
        }
        _ => profiles["aliases"] = case["aliases"].clone(),
    }
    profiles["packs"]["code_app"]["plugins"] = selected_plugins;
    // Further packs, so an alias can name a pack that exists; their own agents tell them apart.
    for name in case["extra_packs"].as_array().into_iter().flatten() {
        let mut pack = profiles["packs"]["code_app"].clone();
        if let Some(agents) = case.get("extra_pack_agents") {
            pack["agents"] = agents.clone();
        }
        profiles["packs"][name.as_str().unwrap()] = pack;
    }
    let catalog = serde_json::to_vec(&json!({
        "catalog":{"agents":agents,"skills":{}},"templates":{"code_app":{}}
    }))
    .unwrap();
    put(root, "config/repo-agent-management.json", &catalog);
    put(root, "CLAUDE.md", b"provider contract");
    put(
        root,
        "config/adopter-payload.json",
        &serde_json::to_vec(&json!({
            "files":[
                {"path":"config/repo-agent-management.json","sha256":digest::sha256(&catalog)},
                {"path":"CLAUDE.md","sha256":digest::sha256(b"provider contract")}
            ]
        }))
        .unwrap(),
    );
    put(
        root,
        "config/capability-sources.json",
        &serde_json::to_vec(&json!({
            "source":{"url":"https://example.invalid/provider","ref":"v1"},
            "plugins":plugins,
            "profiles":profiles
        }))
        .unwrap(),
    );
    put(root, ".claude/agents/main.md", b"# Local role\n");
    put(root, ".codex/agents/main.toml", b"name = 'main'\n");
    // Detected in this root before any `Main` file exists.
    let folds = root.join(".claude/agents/Main.md").exists();
    let (md, toml) = (".claude/agents/other.md", ".codex/agents/other.toml");
    let link =
        |target: &str, name: &str| fs::hard_link(root.join(target), root.join(name)).unwrap();
    match action {
        "two-roles-distinct" => {
            put(root, md, b"# Review role\n");
            put(root, toml, b"name = 'other'\n");
        }
        "two-roles-hard-link-md" => {
            link(".claude/agents/main.md", md);
            put(root, toml, b"name = 'other'\n");
        }
        "two-roles-hard-link-toml" => {
            put(root, md, b"# Review role\n");
            link(".codex/agents/main.toml", toml);
        }
        // A collision, then a missing file: the missing file is reported, as before.
        "two-roles-hard-link-md-missing-toml" => link(".claude/agents/main.md", md),
        // One role whose own Markdown source and TOML mirror are one file, as before.
        "two-roles-own-mirror-link" => {
            put(root, md, b"# Review role\n");
            link(md, toml);
        }
        "two-roles-symlink-md" => {
            #[cfg(unix)]
            std::os::unix::fs::symlink("main.md", root.join(md)).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_file("main.md", root.join(md)).unwrap();
            put(root, toml, b"name = 'other'\n");
        }
        // Where the volume keeps them apart, `Main.md` and `Main.toml` are files of their own.
        "two-roles-case-apart" if !folds => {
            put(root, ".claude/agents/Main.md", b"# Main review role\n");
            put(root, ".codex/agents/Main.toml", b"name = 'Main'\n");
        }
        LAYOUT_ACTION => {
            let links = case["hard_links"].as_object().unwrap();
            let roles = case["roles"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r.as_str().unwrap());
            // Every other file has content of its own.
            for name in role_files(roles) {
                if !links.contains_key(&name) {
                    put(root, &name, format!("# {name}\n").as_bytes());
                }
            }
            for (name, target) in links {
                link(target.as_str().unwrap(), name);
            }
        }
        // The case variant writes no second file: only a volume that folds case finds `Main.md`.
        _ => {}
    }
    folds
}

// Compile, reset and authored each start from the same project on every declared route.
fn check_admission_case(name: &str) {
    let case = load_case(name);
    let declared = (
        &case["expected_visible_result"],
        &case["expected_durable_bytes"],
    );
    let mut report = Report::new(name);
    if case["action"] == "surface" {
        for route in routes(&case) {
            let temp = tempfile::tempdir().unwrap();
            let root = &project(&temp);
            put(
                root,
                "config/capability-sources.json",
                &serde_json::to_vec(&json!({
                    "profiles":{"aliases":case["aliases"],"packs":{"alias":{"agents":[]}}}
                }))
                .unwrap(),
            );
            let before = snapshot(root);
            let errors = surface_errors(root, &route);
            report.observe("surface", &route, declared, root, &before, errors);
        }
        report.finish();
        return;
    }
    let action = case["action"].as_str().unwrap();
    for operation in OPERATIONS {
        let declared = if per_operation(action) {
            (declared.0, &declared.1[operation])
        } else {
            declared
        };
        for route in routes(&case) {
            let temp = tempfile::tempdir().unwrap();
            let root = &project(&temp);
            let folds = admission_root(&case, root);
            let mut declared = declared;
            if action == "two-roles-case-variant" || action == "two-roles-case-apart" {
                eprintln!("{name}: {operation} on {route}: volume folds case: {folds}");
                if !folds {
                    declared.0 = &case["expected_case_sensitive_result"];
                    if let Some(bytes) = case.get("expected_case_sensitive_durable_bytes") {
                        declared.1 = &bytes[operation];
                    }
                }
            }
            let before = snapshot(root);
            let result = run(root, &route, operation);
            report.observe(operation, &route, declared, root, &before, result);
        }
    }
    // The selected sources are also read by the surface preflight, which never writes.
    if let Some(errors) = case.get("expected_surface_result") {
        for route in routes(&case) {
            let temp = tempfile::tempdir().unwrap();
            let root = &project(&temp);
            admission_root(&case, root);
            let caps_path = root.join("config/capability-sources.json");
            let mut caps: Value = serde_json::from_slice(&fs::read(&caps_path).unwrap()).unwrap();
            caps["profiles"]["aliases"] = json!({"alias":"code_app"});
            fs::write(caps_path, serde_json::to_vec(&caps).unwrap()).unwrap();
            let before = snapshot(root);
            let result = surface_errors(root, &route);
            report.observe(
                "surface",
                &route,
                (errors, &json!({})),
                root,
                &before,
                result,
            );
        }
    }
    report.finish();
}

macro_rules! cases {
    ($($runner:ident { $($name:ident => $file:literal),* $(,)? })*) => {
        $($(
            #[test]
            fn $name() { $runner($file); }
        )*)*
        const CASE_FILES: &[&str] = &[$($($file,)*)*];
    };
}
cases! {
    check_case {
        explicit_empty => "explicit-empty",
        missing_array => "missing-array",
        null_array => "null-array",
        invalid_path => "invalid-path",
        nonempty_no_orchestrator => "nonempty-no-orchestrator",
        missing_md => "missing-md",
        missing_toml => "missing-toml",
        source_alias => "source-alias",
        no_source => "no-source",
        blocked_retry => "blocked-retry",
        blocked_selected_retry => "blocked-selected-retry",
        nonempty_custom => "nonempty-custom",
        duplicate => "duplicate",
        malformed_array => "malformed-array",
        null_inventory => "null-inventory",
        null_catalog => "null-catalog",
        null_agent_inventory => "null-agent-inventory",
        shared_source => "shared-source",
        historic_minimal => "historic-minimal",
        mixed_format => "mixed-format",
        surface_list => "surface-list",
        surface_missing => "surface-missing",
        surface_empty => "surface-empty",
        surface_null => "surface-null",
        surface_malformed => "surface-malformed",
        surface_selected => "surface-selected",
        surface_missing_md => "surface-missing-md",
        surface_missing_toml => "surface-missing-toml",
        surface_unreadable => "surface-unreadable",
        surface_order => "surface-order",
        authored_refusal => "authored-refusal",
    }
    check_admission_case {
        admission_combined_errors => "combined-errors",
        admission_unused_null => "unused-null",
        admission_alias_null => "alias-null",
        admission_alias_array => "alias-array",
        admission_alias_string => "alias-string",
        admission_alias_value_null => "alias-value-null",
        admission_compiler_alias_value_null => "compiler-alias-value-null",
        admission_compiler_alias_value_number => "compiler-alias-value-number",
        admission_compiler_alias_value_list => "compiler-alias-value-list",
        admission_compiler_alias_value_object => "compiler-alias-value-object",
        admission_compiler_alias_value_bool_true => "compiler-alias-value-bool-true",
        admission_compiler_alias_value_bool_false => "compiler-alias-value-bool-false",
        admission_compiler_alias_value_float => "compiler-alias-value-float",
        admission_compiler_alias_value_unknown => "compiler-alias-value-unknown",
        admission_compiler_alias_value_redirect => "compiler-alias-value-redirect",
        admission_compiler_alias_container_null => "compiler-alias-container-null",
        admission_compiler_alias_container_array => "compiler-alias-container-array",
        admission_compiler_alias_container_string => "compiler-alias-container-string",
        admission_compiler_alias_container_number => "compiler-alias-container-number",
        admission_compiler_alias_container_bool => "compiler-alias-container-bool",
        admission_two_roles_distinct => "two-roles-distinct",
        admission_two_roles_own_mirror_link => "two-roles-own-mirror-link",
        admission_two_roles_hard_link_md => "two-roles-hard-link-md",
        admission_two_roles_hard_link_toml => "two-roles-hard-link-toml",
        admission_two_roles_symlink_md => "two-roles-symlink-md",
        admission_two_roles_case_variant => "two-roles-case-variant",
        admission_two_roles_case_apart => "two-roles-case-apart",
        admission_two_roles_hard_link_md_missing_toml => "two-roles-hard-link-md-missing-toml",
        admission_three_roles_second_third_one_md => "three-roles-second-third-one-md",
        admission_cross_kind_md_is_main_toml => "cross-kind-md-is-main-toml",
        admission_cross_kind_toml_is_main_md => "cross-kind-toml-is-main-md",
        admission_own_mirror_shared_by_third => "own-mirror-shared-by-third",
    }
}

// A case file that no test names would declare observations nobody checks.
#[test]
fn every_case_file_has_one_test() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/role-bootstrap");
    let mut files: Vec<String> = fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    files.sort();
    let mut named: Vec<String> = CASE_FILES
        .iter()
        .map(|name| format!("{name}.json"))
        .collect();
    named.sort();
    assert_eq!(files, named);
}
