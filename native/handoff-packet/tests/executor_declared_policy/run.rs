//! One run of these tables: a home, the words of the command, and what the run left.
use super::executor_home::{Home, PYTHON, answer, delegate};
use handoff_packet::{executor_registry::JobRegistry, user_runtime_install::sha256_bytes};
use serde_json::{Value, json};
use std::{ffi::OsString, fs, path::Path, path::PathBuf};

/// Answers as Codex or as Claude, and writes down what it was asked.
const PROVIDER: &str = r#"import json, os, sys
from pathlib import Path
root = Path(os.environ['EXECUTE_FIXTURE_ROOT'])
def asked(value):
    value['lease'] = (root / 'lease').exists()
    with (root / 'provider').open('a', encoding='utf-8') as stream:
        stream.write(json.dumps(value) + '\n')
def send(value):
    print(json.dumps(value), flush=True)
if '-p' in sys.argv:
    words = dict(zip(sys.argv, sys.argv[1:]))
    asked({'backend': 'claude', 'agent': words.get('--agent'), 'model': words.get('--model'),
           'effort': words.get('--effort')})
    Path('code.txt').write_bytes(b'delegated change\n')
    print('offline dispatch complete')
    sys.exit()
for line in sys.stdin:
    request = json.loads(line)
    method, params = request.get('method'), request.get('params')
    if method == 'initialize':
        send({'id': request['id'], 'result': {'userAgent': 'offline-dispatch/1'}})
    elif method == 'thread/start':
        thread = params
        send({'id': request['id'], 'result': {'thread': {'id': 'fixture-thread'},
                                             'model': 'offline-fixture'}})
    elif method == 'turn/start':
        brief = Path(thread['cwd']) / '.mir-dispatch/brief.md'
        asked({'backend': 'codex', 'model': thread.get('model'),
               'effort': thread['config'].get('model_reasoning_effort'),
               'sandbox': thread.get('sandbox'), 'instructions': thread.get('baseInstructions'),
               'cwd': thread['cwd'], 'text': params['input'][0]['text'],
               'brief': brief.read_text(encoding='utf-8') if brief.exists() else None})
        code = Path(thread['cwd']) / 'code.txt'
        if thread.get('sandbox') != 'read-only' and code.exists():
            code.write_bytes(b'delegated change\n')
        send({'id': request['id'], 'result': {'turn': {'id': 'fixture-turn'}}})
        send({'method': 'turn/completed', 'params': {'threadId': 'fixture-thread',
              'turn': {'id': 'fixture-turn', 'status': 'completed', 'items': [
                  {'id': 'fixture-item', 'type': 'agentMessage', 'text': 'done'}]}}})
"#;
/// The head of the project's own hooks. It must not hold the name of a hook: one is enough to
/// make the project an owner.
pub const HEAD: &str = r#"import json, os
from contextlib import contextmanager
from pathlib import Path
ROOT = Path(__file__).resolve().parents[2]
(ROOT / 'imported').touch()
def record(value):
    with (ROOT / 'events').open('a', encoding='utf-8') as stream:
        stream.write(json.dumps(value) + '\n')
"#;
pub const LOCAL: &str = "tools/mir_executor/local.py";
pub const CONFIG: &str = "config/mir-executor.local.json";
pub const AGENT: &str = ".claude/agents/offline-agent.md";
/// The account file of a run with an agent.
pub const ACCOUNT: &str = r#"{"mode": "select", "routing": {"default": {
    "model": "policy-model", "reasoning_effort": "medium"}}}"#;

pub struct Run {
    pub home: Home,
    /// The home whose program works in this one, when it is another.
    pub owner: Option<PathBuf>,
    pub args: Vec<String>,
    pub env: Vec<(&'static str, OsString)>,
}

/// What a run left.
#[derive(Debug)]
pub struct Left {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    /// What the provider was asked.
    pub asked: Vec<Value>,
    /// What the hooks wrote down.
    pub events: Vec<Value>,
    pub jobs: Vec<Value>,
}

impl Run {
    fn new(home: Home, args: &[&str]) -> Self {
        home.provider(PROVIDER);
        Self {
            home,
            owner: None,
            args: args.iter().map(|word| word.to_string()).collect(),
            env: Vec::new(),
        }
    }

    /// One prompt for one change, in the registry.
    pub fn direct() -> Self {
        let args = "execute --change-id fixture --category unit --background --codex-args";
        let mut args: Vec<_> = args.split(' ').collect();
        args.push("exec 'offline fixture'");
        Self::new(Home::new(), &args)
    }

    /// A brief that a provider carries out in a worktree.
    pub fn delegated() -> Self {
        let home = Home::new();
        let args = delegate(&home);
        Self::new(home, &args)
    }

    /// The same for an agent. The account gives a model, and the definition its own.
    pub fn agent() -> Self {
        let mut run = Self::delegated();
        run.without("--model").without("--reasoning-effort");
        run.home.write("offline-policy.json", ACCOUNT);
        run.home.write(
            AGENT,
            "---\nexecution_backend: codex\nmodel: agent-model\neffort: high\n---\n\
             Offline agent instructions.\n",
        );
        run.brief(json!({"target_agent": "offline-agent"}));
        run
    }

    /// Resume a failed job of a brief. `change` gets the row and its saved options.
    pub fn resumed(self, change: impl FnOnce(&mut Value, &mut Value)) -> Self {
        let root = &self.home.root;
        let brief = root.join("brief.json");
        let mut options = json!({"dispatch_brief": brief, "allow_paths": ["code.txt"], "verify_cmds": ["offline"], "expect_changes": true,
            "model": "offline-fixture", "reasoning_effort": "medium", "execution_backend": "codex",
            "artifacts_dir": root.join("artifacts")});
        let mut job = json!({"job_id": "saved", "change_id": "old-dispatch", "category": "unit",
            "repo_root": root, "codex_args": ["offline fixture"], "timeout_seconds": 60,
            "status": "failed", "dispatch_brief_path": brief, "execution_backend": "codex",
            "resolved_model": "offline-fixture", "resolved_reasoning_effort": "medium",
            "started_at": "fixture", "allow_harness_self_modify": false, "resume_count": 0,
            "cancel_requested": false});
        change(&mut job, &mut options);
        let saved = fs::read(root.join(options["dispatch_brief"].as_str().unwrap())).unwrap();
        options["brief_sha256"] = json!(sha256_bytes(&saved));
        if job.get("dispatch_options_json").is_none() {
            job["dispatch_options_json"] = json!(options.to_string());
        }
        let registry = JobRegistry::open(&root.join("tasks").join("jobs.db")).unwrap();
        registry.insert(&job).unwrap();
        Self {
            args: ["resume", "--job-id", "saved"].map(str::to_owned).into(),
            ..self
        }
    }

    pub fn arg(&mut self, words: &[&str]) -> &mut Self {
        self.args.extend(words.iter().map(|word| word.to_string()));
        self
    }

    /// Take an option and its value out of the command.
    pub fn without(&mut self, option: &str) -> &mut Self {
        let at = self.args.iter().position(|word| word == option).unwrap();
        self.args.drain(at..at + 2);
        self
    }

    /// More fields for the brief.
    pub fn brief(&self, fields: Value) {
        let mut brief: Value = serde_json::from_str(&self.home.read("brief.json")).unwrap();
        let fields = fields.as_object().unwrap().clone();
        brief.as_object_mut().unwrap().extend(fields);
        self.home.write("brief.json", &brief.to_string());
    }

    /// More keys for the configuration of the project.
    pub fn configure(&self, keys: Value) {
        configure(&self.home, keys);
    }

    /// The policy that the project declares.
    pub fn declare(&self, policy: Value) {
        declare(&self.home, policy);
    }

    /// The project keeps the file that a packet names, and says where such files lie.
    pub fn packets(&self) {
        self.configure(json!({"development_packet": {"ref_prefixes": ["src/"]}}));
        self.home.write("src/module.rs", "never read\n");
        self.home.git(&["add", "-f", "src/module.rs"]);
        self.home.git(&["commit", "-qm", "module"]);
    }

    /// The project's own hooks.
    pub fn hooks(&self, source: &str) {
        self.home.local(&format!("{HEAD}{source}"));
    }

    pub fn start(&self) -> Left {
        self.start_with(|_| ())
    }

    pub fn start_with(&self, change: impl FnOnce(&mut std::process::Command)) -> Left {
        let home = &self.home;
        let owner = self.owner.as_ref().unwrap_or(&home.root);
        let args: Vec<_> = self.args.iter().map(String::as_str).collect();
        let mut command = home.program_of(owner, &args);
        // The worktree of a run lies in its home, and both providers are one program.
        command
            .env("TMPDIR", &home.root)
            .env("CLAUDE_BIN", &home.launcher);
        if !home.has(LOCAL) {
            // What is declared needs no interpreter.
            command.env("MIR_EXECUTOR_PYTHON", home.root.join("no-python"));
        }
        command.envs(self.env.iter().map(|(name, value)| (name, value)));
        change(&mut command);
        let (stdout, stderr, code) = answer(&command.output().unwrap());
        Left {
            code,
            stdout,
            stderr,
            asked: lines(home, "provider"),
            events: lines(home, "events"),
            jobs: home.jobs(),
        }
    }
}

pub fn configure(home: &Home, keys: Value) {
    let mut config = if home.has(CONFIG) {
        serde_json::from_str(&home.read(CONFIG)).unwrap()
    } else {
        json!({})
    };
    for (key, value) in keys.as_object().unwrap() {
        config[key] = value.clone();
    }
    home.configure(config);
}

pub fn declare(home: &Home, mut policy: Value) {
    policy["version"] = json!(1);
    configure(home, json!({"native_policy": policy}));
}

pub fn lines(home: &Home, name: &str) -> Vec<Value> {
    if !home.has(name) {
        return Vec::new();
    }
    let text = home.read(name);
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

impl Left {
    /// The run ended with this line, asked no provider and stored no job.
    #[track_caller]
    pub fn refused(&self, name: &str, line: &str) {
        let expected = (1, "", &*format!("[mir_executor] {line}\n"));
        assert_eq!(
            (self.code, &*self.stdout, &*self.stderr),
            expected,
            "{name}"
        );
        assert!(
            self.asked.is_empty() && self.jobs.is_empty(),
            "{name}: {self:?}"
        );
    }

    /// The run ended well, with one call of the provider and one finished job.
    #[track_caller]
    pub fn completed(&self, name: &str) -> (&Value, &Value) {
        assert_eq!(self.code, 0, "{name}: {self:?}");
        let ([asked], [job]) = (&self.asked[..], &self.jobs[..]) else {
            panic!("{name}: {self:?}")
        };
        assert_eq!(job["status"], "completed", "{name}: {self:?}");
        (asked, job)
    }
}

/// A brief that every profile of version 1 accepts.
pub fn full_brief(goal: &str) -> Value {
    json!({"version": 1, "task_id": "task", "slice_id": "slice", "target_agent": "offline-agent",
        "user_intent": "Update the owned file.", "expanded_goal": goal,
        "owned_scope": ["code.txt"], "verification_commands": ["offline"],
        "stop_conditions": ["Stop outside scope."],
        "resume_state_ref": "tasks/dispatch/task/slice.json",
        "source_refs": {"task_spec": "tasks/spec.json", "phase": "tasks/phase.json"}})
}

/// A brief that the closed profile accepts. It names its verifier.
pub fn closed_brief(verifier: &str) -> Value {
    let mut brief = full_brief("offline fixture");
    brief["version"] = json!(2);
    brief["verification_ids"] = json!([verifier]);
    brief
        .as_object_mut()
        .unwrap()
        .remove("verification_commands");
    brief
}

/// A development packet for a run of `packets`.
pub const PACKET: &str = r#"{"packet": "mir.development-packet/1", "task": "Bounded update", "kind": "fix", "refs": ["src/module.rs"], "verify": ["offline"]}"#;

/// A path as the program prints it.
pub fn shown(path: &Path) -> String {
    path.to_str().unwrap().to_owned()
}

/// The words of a verifier that always agrees.
pub fn agrees() -> Value {
    json!([&*PYTHON, "-c", "pass"])
}
