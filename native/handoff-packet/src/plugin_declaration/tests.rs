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
