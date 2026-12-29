use super::{MAX_DECLARATION_BYTES, PLUGIN_JOBS, PluginDeclaration};

#[test]
fn exceptions_win_and_unknown_names_keep_first_occurrence_order() {
    let declaration = PluginDeclaration::parse(
        br#"{"schema_version":4,"delivery":"plugin","jobs":["future-z","post-compact","pre-compact","future-a"],"except":["pre-compact","future-b","future-z"]}"#,
    )
    .unwrap();
    assert_eq!(
        PLUGIN_JOBS.map(|job| declaration.serves(job)).as_slice(),
        &[false, true, false, false, false, false, false, false, false]
    );
    assert!(!declaration.serves("future-a"));
    assert_eq!(declaration.unknown, ["future-z", "future-a", "future-b"]);
}

#[test]
fn rejects_invalid_declaration_bytes() {
    for bytes in [
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["future","future"]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":["future","future"],"except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[],"except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[],"extra":null}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"other","except":[]}"#,
        r#"{"schema_version":4,"delivery":"plugin","jobs":"all"}"#,
        r#"{"schema_version":3,"delivery":"plugin","jobs":"all","except":[]}"#,
        r#"{"schema_version":4,"delivery":"local","jobs":"all","except":[]}"#,
        r#"[4,"plugin","all",[]]"#,
    ] {
        assert!(
            PluginDeclaration::parse(bytes.as_bytes()).is_none(),
            "{bytes}"
        );
    }
}

#[test]
fn accepts_whitespace_through_the_byte_limit() {
    let body = br#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":[]}"#;
    let mut bytes = vec![b' '; MAX_DECLARATION_BYTES];
    bytes[1..=body.len()].copy_from_slice(body);
    let declaration = PluginDeclaration::parse(&bytes).unwrap();
    assert!(PLUGIN_JOBS.iter().all(|job| declaration.serves(job)));
    bytes.push(b' ');
    assert!(PluginDeclaration::parse(&bytes).is_none());
}

#[test]
fn rendered_exceptions_round_trip_and_empty_matches_central() {
    let central =
        include_bytes!("../../../../recipes/project-agent-kit/central/harness/project-hooks.json");
    assert_eq!(super::render_plugin_declaration(&[]), central);
    for mask in 0..(1 << PLUGIN_JOBS.len()) {
        let except: Vec<_> = PLUGIN_JOBS
            .into_iter()
            .rev()
            .enumerate()
            .filter_map(|(index, job)| (mask & (1 << index) != 0).then_some(job))
            .collect();
        let bytes = super::render_plugin_declaration(&except);
        let declaration = PluginDeclaration::parse(&bytes).unwrap();
        assert_eq!(
            PLUGIN_JOBS.map(|job| declaration.serves(job)),
            PLUGIN_JOBS.map(|job| !except.contains(&job)),
        );
    }
}

#[test]
fn all_serves_the_nine_jobs_in_order() {
    let declaration = PluginDeclaration::parse(
        br#"{"schema_version":4,"delivery":"plugin","jobs":"all","except":["stop-audit"]}"#,
    )
    .unwrap();
    let jobs: Vec<_> = declaration
        .jobs
        .iter()
        .map(|entry| (entry.job, entry.served))
        .collect();
    assert_eq!(
        jobs,
        [
            ("pre-compact", true),
            ("post-compact", true),
            ("compact-resume", true),
            ("stop-audit", false),
            ("stop-failure-audit", true),
            ("prompt-submit", true),
            ("session-end", true),
            ("post-edit-check", true),
            ("post-edit-memory-sync", true),
        ]
    );
    assert!(declaration.unknown.is_empty());
}

fn declaration(jobs: &str, except: &str) -> PluginDeclaration {
    PluginDeclaration::parse(
        format!(r#"{{"schema_version":4,"delivery":"plugin","jobs":{jobs},"except":{except}}}"#)
            .as_bytes(),
    )
    .unwrap()
}

#[test]
fn session_start_side_job_served_under_all() {
    let all = declaration(r#""all""#, "[]");
    assert!(all.serves_session_start());
    assert!(all.serves_pre_tool_use());
    assert!(!all.serves("session-start"));
    let other = declaration(r#""all""#, r#"["pre-tool-use"]"#);
    assert!(other.serves_session_start());
}

#[test]
fn session_start_side_job_served_when_listed() {
    let listed = declaration(r#"["session-start"]"#, "[]");
    assert!(listed.serves_session_start());
    assert!(!listed.serves_pre_tool_use());
    assert_eq!(listed.unknown, ["session-start"]);
}

#[test]
fn session_start_side_job_not_served_when_list_omits_it() {
    for jobs in [r#"["pre-compact"]"#, r#"["pre-tool-use"]"#, "[]"] {
        assert!(!declaration(jobs, "[]").serves_session_start(), "{jobs}");
    }
}

#[test]
fn session_start_side_job_refused_when_excepted() {
    for jobs in [r#""all""#, r#"["session-start"]"#] {
        let excepted = declaration(jobs, r#"["session-start"]"#);
        assert!(!excepted.serves_session_start(), "{jobs}");
        assert_eq!(excepted.unknown, ["session-start"]);
    }
    assert!(declaration(r#""all""#, r#"["session-start"]"#).serves_pre_tool_use());
}

#[test]
fn session_start_side_job_leaves_serialized_form_unchanged() {
    let jobs = |served: [bool; 9]| {
        PLUGIN_JOBS
            .iter()
            .zip(served)
            .map(|(job, served)| format!(r#"{{"job":"{job}","served":{served}}}"#))
            .collect::<Vec<_>>()
            .join(",")
    };
    for (declared, served, unknown) in [
        (declaration(r#""all""#, "[]"), [true; 9], "[]"),
        (
            declaration(r#""all""#, r#"["session-start"]"#),
            [true; 9],
            r#"["session-start"]"#,
        ),
        (
            declaration(r#"["session-start","pre-compact"]"#, "[]"),
            [true, false, false, false, false, false, false, false, false],
            r#"["session-start"]"#,
        ),
    ] {
        assert_eq!(
            serde_json::to_string(&declared).unwrap(),
            format!(r#"{{"jobs":[{}],"unknown":{unknown}}}"#, jobs(served))
        );
    }
}

#[test]
fn pre_merge_gate_side_job_served_under_all() {
    let all = declaration(r#""all""#, "[]");
    assert!(all.serves_pre_merge_gate());
    assert!(!all.serves("pre-merge-gate"));
    for except in [r#"["session-start"]"#, r#"["pre-tool-use"]"#] {
        assert!(
            declaration(r#""all""#, except).serves_pre_merge_gate(),
            "{except}"
        );
    }
    let listed = declaration(r#"["pre-merge-gate"]"#, "[]");
    assert!(listed.serves_pre_merge_gate());
    assert!(!listed.serves_session_start());
    assert!(!listed.serves_pre_tool_use());
    assert_eq!(listed.unknown, ["pre-merge-gate"]);
}

#[test]
fn pre_merge_gate_side_job_not_served_when_list_omits_it() {
    for jobs in [
        r#"["pre-compact"]"#,
        r#"["session-start"]"#,
        r#"["pre-tool-use"]"#,
        "[]",
    ] {
        assert!(!declaration(jobs, "[]").serves_pre_merge_gate(), "{jobs}");
    }
}

#[test]
fn pre_merge_gate_side_job_refused_when_excepted() {
    for jobs in [r#""all""#, r#"["pre-merge-gate"]"#] {
        let excepted = declaration(jobs, r#"["pre-merge-gate"]"#);
        assert!(!excepted.serves_pre_merge_gate(), "{jobs}");
        assert_eq!(excepted.unknown, ["pre-merge-gate"]);
    }
    let all = declaration(r#""all""#, r#"["pre-merge-gate"]"#);
    assert!(all.serves_pre_tool_use());
    assert!(all.serves_session_start());
}

#[test]
fn pre_merge_gate_side_job_leaves_serialized_form_unchanged() {
    let jobs = |served: [bool; 9]| {
        PLUGIN_JOBS
            .iter()
            .zip(served)
            .map(|(job, served)| format!(r#"{{"job":"{job}","served":{served}}}"#))
            .collect::<Vec<_>>()
            .join(",")
    };
    for (declared, served, unknown) in [
        (declaration(r#""all""#, "[]"), [true; 9], "[]"),
        (
            declaration(r#""all""#, r#"["pre-merge-gate"]"#),
            [true; 9],
            r#"["pre-merge-gate"]"#,
        ),
        (
            declaration(r#"["pre-merge-gate","pre-compact"]"#, "[]"),
            [true, false, false, false, false, false, false, false, false],
            r#"["pre-merge-gate"]"#,
        ),
    ] {
        assert_eq!(
            serde_json::to_string(&declared).unwrap(),
            format!(r#"{{"jobs":[{}],"unknown":{unknown}}}"#, jobs(served))
        );
    }
}

#[test]
fn closing_check_is_a_side_job_like_the_others() {
    for (jobs, except, served) in [
        (r#""all""#, "[]", true),
        (r#""all""#, r#"["stop-audit"]"#, true),
        (r#""all""#, r#"["closing-check"]"#, false),
        (r#"["closing-check"]"#, "[]", true),
        (r#"["closing-check"]"#, r#"["closing-check"]"#, false),
        (r#"["stop-audit"]"#, "[]", false),
    ] {
        let declaration = declaration(jobs, except);
        let label = format!("{jobs} {except}");
        assert_eq!(declaration.serves_side("closing-check"), served, "{label}");
        assert!(!declaration.serves("closing-check"), "{label}");
        let named = [jobs, except].iter().any(|text| text.contains("closing"));
        assert_eq!(declaration.unknown.len(), usize::from(named), "{label}");
    }
}

#[test]
fn render_appends_side_exceptions_in_fixed_order() {
    let bytes = super::render_plugin_declaration(&[
        "closing-check",
        "pre-merge-gate",
        "stop-audit",
        "session-start",
        "pre-tool-use",
        "pre-compact",
    ]);
    assert_eq!(
        String::from_utf8(bytes.clone()).unwrap(),
        concat!(
            r#"{"schema_version": 4, "delivery": "plugin", "jobs": "all", "except": ["#,
            r#""pre-compact", "stop-audit", "pre-tool-use", "session-start", "pre-merge-gate", "closing-check"]}"#,
            "\n",
        )
    );
    let declaration = PluginDeclaration::parse(&bytes).unwrap();
    for job in super::SIDE_JOBS {
        assert!(!declaration.serves_side(job), "{job}");
    }
    assert!(!declaration.serves("pre-compact") && !declaration.serves("stop-audit"));
    assert!(declaration.serves("post-compact"));
    for (index, job) in super::SIDE_JOBS.into_iter().enumerate() {
        let declaration =
            PluginDeclaration::parse(&super::render_plugin_declaration(&[job])).unwrap();
        let served = super::SIDE_JOBS.map(|side| declaration.serves_side(side));
        let mut expected = [true; 4];
        expected[index] = false;
        assert_eq!(served, expected, "{job}");
        assert!(PLUGIN_JOBS.iter().all(|plugin| declaration.serves(plugin)));
    }
    // A plugin job is never a side job, even one the declaration serves.
    assert!(declaration.serves("post-compact") && !declaration.serves_side("post-compact"));
}
