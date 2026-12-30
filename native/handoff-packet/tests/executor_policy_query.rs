//! The policy query: the bytes that the Python command gave, the inputs it refuses, and the
//! account that the program reads.
use handoff_packet::{
    executor_policy::windows_account_home,
    executor_policy_query::{query, refusal},
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[path = "support/account_home.rs"]
mod account_home;
use account_home::AccountHome;

/// How the names of the recorded inputs begin that the program refuses instead of answering as
/// Python did. Every other record must give its recorded bytes.
const REFUSED: [&str; 8] = [
    "test_argparse_declines_preserve_python_bytes",
    "test_double_root_warning_declines",
    // Spaces that Python strips and Rust does not.
    "test_generated_central_categories[route4-",
    // Only a malformed account file is passed over with a warning.
    "test_malformed_and_unusual_config[local-",
    "test_malformed_and_unusual_config[lock-",
    "test_malformed_and_unusual_config[overlay-{\"mode\": []}",
    "test_replay_malformed_json_resolves_to_unrestricted",
    "test_windows_empty_profile_declines_to_python",
];

/// Policy files that the capture named and did not list. Each was valid and had no route for the
/// category that was asked.
const UNLISTED: [&str; 3] = ["env.json", "user-policy.json", "empty-global-policy.json"];

/// Put a record's folders in the place of its tokens; Windows prints its own separators.
fn expand(text: &str, temp: &str, repository: &str) -> String {
    let mut output = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        output.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find([';', '"', '\n']).unwrap_or(rest.len());
        let path = rest[..end]
            .replace("${TMP}", temp)
            .replace("${REPO}", repository);
        output.push_str(&if cfg!(windows) {
            path.replace('/', "\\")
        } else {
            path
        });
        rest = &rest[end..];
    }
    output + rest
}

/// The answer of the program for one account, with no other setting than `environment`.
fn program(
    account: &AccountHome,
    args: &[OsString],
    cwd: &Path,
    environment: &BTreeMap<String, String>,
) -> (String, String, i32) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_executor-query"));
    command
        .arg("--home-root")
        .arg(cwd)
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .envs(environment);
    let output = account.apply(&mut command).output().unwrap();
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
        output.status.code().unwrap(),
    )
}

#[test]
fn every_recorded_answer_is_given_or_refused() {
    let record: Value = serde_json::from_str(include_str!("fixtures/g6/policy-cli.json")).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    // The record names the repository files that it was captured with.
    let repository = scratch.path().join("repository");
    for (name, text) in record["provenance"]["repository_files"]
        .as_object()
        .unwrap()
    {
        let file = repository.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text.as_str().unwrap()).unwrap();
    }
    let (mut read, mut unlisted, mut refused, mut unknown) = (0, 0, 0, 0);
    let mut wrong = Vec::new();
    for (name, records) in record["cases"].as_object().unwrap() {
        let name = name.split_once("::").unwrap().1;
        for (index, case) in records.as_array().unwrap().iter().enumerate() {
            read += 1;
            let temp = scratch.path().join(format!("case-{read}"));
            let expand = |text: &Value| {
                expand(
                    text.as_str().unwrap(),
                    temp.to_str().unwrap(),
                    repository.to_str().unwrap(),
                )
            };
            for (file, text) in case["files"].as_object().unwrap() {
                let file = temp.join(file);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(file, expand(text)).unwrap();
            }
            let environment: BTreeMap<_, _> = case["environment"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, value)| (key.clone(), expand(value)))
                .collect();
            let mut args = vec![OsString::from("policy-resolve")];
            args.extend(
                case["argv"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|arg| expand(arg).into()),
            );
            let cwd = PathBuf::from(expand(&case["cwd"]));
            let named = environment.get("MIR_SUB_AGENT_POLICY").map(PathBuf::from);
            if let Some(named) = &named
                && named
                    .file_name()
                    .is_some_and(|name| UNLISTED.iter().any(|file| name == *file))
            {
                fs::write(named, r#"{"delegation":{"mode":"select"}}"#).unwrap();
                unlisted += 1;
            }
            // The recorded Python found its account folder in one of three ways.
            let account = if case.get("reasoning").is_some() {
                if cfg!(unix) {
                    continue; // USERPROFILE is the account of Windows only.
                }
                windows_account_home(&environment).ok()
            } else if environment.contains_key("MIR_SUB_AGENT_POLICY") {
                Some(cwd.join("account-home"))
            } else {
                Some(cwd.join("no-account"))
            };
            let actual = if named.is_some_and(|file| file == Path::new("empty.json")) {
                // A relative name counts from the working folder, which only a process has.
                program(&AccountHome::new(), &args, &cwd, &environment)
            } else {
                account.map_or_else(refusal, |account| {
                    query(&args, &cwd, &account, &environment).unwrap()
                })
            };
            let expected = if REFUSED.iter().any(|start| name.starts_with(start)) {
                refused += 1;
                refusal()
            } else {
                (
                    expand(&case["expected"]["stdout"]),
                    expand(&case["expected"]["stderr"]),
                    case["expected"]["exit"].as_i64().unwrap() as i32,
                )
            };
            // Python gave the default route for a name that no route has; it is an error now.
            if let Some((name, known)) = actual
                .1
                .strip_prefix("[mir policy] unknown category: ")
                .and_then(|line| line.trim_end().split_once("; known: "))
                && args.iter().any(|arg| arg == name)
                && known.split(", ").all(|known| known != name)
                && (actual.0.as_str(), actual.2, expected.2) == ("", 2, 0)
            {
                unknown += 1;
                continue;
            }
            // `~` is the folder of the account on Windows, whatever HOME says.
            if cfg!(windows) && name == "test_overlay_path_and_account_home[tilde]" {
                assert!(actual.1.contains("account-home\\empty.json;"), "{actual:?}");
                continue;
            }
            if actual != expected {
                wrong.push(format!("{name}#{index}: {actual:?} is not {expected:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    let counted = if cfg!(windows) { 54 } else { 53 };
    assert_eq!((read, unlisted, refused, unknown), (438, 13, counted, 36));
    let text = "[mir policy] unsupported native policy input or environment; no routing result\n";
    assert_eq!(refusal(), (String::new(), text.into(), 2));
}

#[test]
fn the_program_reads_the_account_and_refuses_other_streams() {
    let account = AccountHome::new();
    account.set(Some(r#"{"routing":{"default":{"model":"account-model"}}}"#));
    // The session's HOME holds another file, which must not be read.
    let session = tempfile::tempdir().unwrap();
    let other = session.path().join(".mir").join("model-routing");
    fs::create_dir_all(&other).unwrap();
    fs::write(
        other.join("sub-agent-policy.json"),
        r#"{"routing":{"default":{"model":"session-model"}}}"#,
    )
    .unwrap();
    let args = ["policy-resolve", "--category", "unit"].map(OsString::from);
    let mut environment =
        BTreeMap::from([("HOME".into(), session.path().to_str().unwrap().to_owned())]);
    let mut ask = |encoding: &str| {
        environment.insert("PYTHONIOENCODING".into(), encoding.into());
        program(&account, &args, session.path(), &environment)
    };
    let answer = (
        "{\"model\": \"account-model\", \"reasoning_effort\": null}\n".to_owned(),
        String::new(),
        0,
    );
    assert_eq!(ask(""), answer);
    assert_eq!(ask("UTF-8:strict"), answer);
    for encoding in ["cp1252", "ascii"] {
        assert_eq!(ask(encoding), refusal(), "{encoding}");
    }
}

#[test]
fn query_bytes_precedence_nulls_and_safe_refusal() {
    let root = std::env::var_os("MIR_NATIVE_TEST_SCRATCH")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("policy-query-{}", std::process::id()));
    fs::create_dir_all(root.join("config")).unwrap();
    let overlay = root.join("overlay.json");
    fs::write(&overlay, "{}").unwrap();
    let environment = BTreeMap::from([(
        "MIR_SUB_AGENT_POLICY".into(),
        overlay.to_str().unwrap().into(),
    )]);
    let invoke = |args: &[&str]| {
        query(
            &args.iter().map(OsString::from).collect::<Vec<_>>(),
            &root,
            &root,
            &environment,
        )
    };
    assert_eq!(
        invoke(&["policy-resolve", "--category", "unit"]),
        Some((
            "{\"model\": null, \"reasoning_effort\": null}\n".into(),
            String::new(),
            0
        ))
    );
    fs::write(root.join("config/model-routing.lock.json"),
              r#"{"policy":{"routing":{"by_category":{"unit":{"prefer":[{}, {"model":" m ","reasoning_effort":" high "}]}}}}}"#).unwrap();
    let text = ["policy-resolve", "--category=unit", "--format=text"];
    // A valid file in the account file's place shadows the lock, even where it sets no route.
    let unset = ("model=\nreasoning_effort=\n".into(), String::new(), 0);
    assert_eq!(invoke(&text), Some(unset));
    // An invalid one is named, and the copy in the lock counts.
    fs::write(&overlay, "malformed overlay").unwrap();
    let line = format!(
        "[mir policy] {} (routing): first non-space byte must be '{{'\n",
        overlay.display()
    );
    assert_eq!(
        invoke(&text),
        Some(("model=m\nreasoning_effort=high\n".into(), line, 0))
    );
    fs::write(root.join("config/model-routing.lock.json"), "{").unwrap();
    assert_eq!(
        invoke(&["policy-resolve", "--category", "unit"]),
        Some(handoff_packet::executor_policy_query::refusal())
    );
    for args in [
        vec!["policy-resolve"],
        vec!["policy-resolve", "--category", "unit", "--format", "yaml"],
        vec!["policy-resolve", "--category", "unit", "--category", "edge"],
    ] {
        assert_eq!(
            invoke(&args),
            Some(handoff_packet::executor_policy_query::refusal())
        );
    }
    fs::remove_file(root.join("config").join("model-routing.lock.json")).unwrap();
    let account = root.join("account");
    let rendered = account.join(".mir").join("model-routing");
    fs::create_dir_all(&rendered).unwrap();
    fs::write(
        rendered.join("sub-agent-policy.json"),
        r#"{"routing":{"default":{"model":"account-model"}}}"#,
    )
    .unwrap();
    let args = ["policy-resolve", "--category", "unit", "--format", "text"].map(OsString::from);
    assert_eq!(
        query(&args, &root, &account, &BTreeMap::new()),
        Some((
            "model=account-model\nreasoning_effort=\n".into(),
            String::new(),
            0
        ))
    );
    let missing = root.join("absent.json");
    let env = BTreeMap::from([(
        "MIR_SUB_AGENT_POLICY".into(),
        missing.to_str().unwrap().into(),
    )]);
    assert_eq!(
        query(&args, &root, &account, &env),
        Some((
            "model=account-model\nreasoning_effort=\n".into(),
            format!(
                "[mir policy] MIR_SUB_AGENT_POLICY names a missing file: {}; falling back to the rendered policy\n",
                missing.display()
            ),
            0
        ))
    );
    fs::remove_dir_all(root).unwrap();
}

/// Without a file of the account, the lock of this repository routes each of its categories.
#[test]
fn this_repository_routes_from_its_own_lock() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let account = root.join("account");
    fs::create_dir_all(root.join("config")).unwrap();
    fs::create_dir(&account).unwrap();
    let lock = include_str!("../../../config/model-routing.lock.json");
    let own = include_str!("../../../config/sub-agent-policy.json");
    fs::write(root.join("config/model-routing.lock.json"), lock).unwrap();
    fs::write(root.join("config/sub-agent-policy.json"), own).unwrap();
    // The mode never comes from the file of a repository.
    let own: Value = serde_json::from_str(own).unwrap();
    assert!(own.get("mode").is_none());
    let lock: Value = serde_json::from_str(lock).unwrap();
    let routes = lock["policy"]["routing"]["by_category"]
        .as_object()
        .unwrap();
    assert!(!routes.is_empty());
    for (category, route) in routes {
        let args = ["policy-resolve", "--category", category, "--format", "text"];
        let text = format!(
            "model={}\nreasoning_effort={}\n",
            route["model"].as_str().unwrap(),
            route["reasoning_effort"].as_str().unwrap()
        );
        assert_eq!(
            query(&args.map(OsString::from), &root, &account, &BTreeMap::new()),
            Some((text, String::new(), 0)),
            "{category}"
        );
    }
}

/// The same bytes stand in Mir Harness, whose `mir` runs them too.
#[test]
fn own_routes_then_the_account_file_then_the_copy_in_the_lock() {
    let file: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/policy_resolve_order.json"
    ))
    .unwrap();
    for case in file["cases"].as_array().unwrap() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir(root.join("config")).unwrap();
        fs::create_dir_all(root.join(".mir/model-routing")).unwrap();
        for (key, path) in [
            ("account", ".mir/model-routing/sub-agent-policy.json"),
            ("lock", "config/model-routing.lock.json"),
        ] {
            let value = case.get(key).unwrap_or(&file[key]);
            if !value.is_null() {
                let text = value.as_str().map_or(value.to_string(), str::to_owned);
                fs::write(root.join(path), text).unwrap();
            }
        }
        let category = case["category"].as_str().unwrap();
        let args = ["policy-resolve", "--category", category, "--format", "text"];
        let (stdout, stderr, code) =
            query(&args.map(OsString::from), &root, &root, &BTreeMap::new()).unwrap();
        if case["refused"] == true {
            assert_eq!((code, stdout.as_str()), (2, ""), "{case}");
            assert!(
                stderr.contains("the lock holds no copy"),
                "{case}: {stderr}"
            );
            continue;
        }
        if let Some(line) = case["error"].as_str() {
            assert_eq!(
                (code, stdout.as_str(), stderr.as_str()),
                (2, "", line),
                "{case}"
            );
            continue;
        }
        let [model, effort] = [0, 1].map(|i| case["answer"][i].as_str().unwrap());
        let text = format!("model={model}\nreasoning_effort={effort}\n");
        assert_eq!((code, stdout), (0, text), "{case}: {stderr}");
        assert_eq!(!stderr.is_empty(), case["warns"] == true, "{case}");
    }
}
