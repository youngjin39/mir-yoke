#![cfg(unix)]
use std::{
    path::{Path, PathBuf},
    process::Command,
};

fn check(name: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    // The driver imports the production packages: use the checkout's environment, as CI syncs it.
    let python = std::env::var_os("ROLE_PROJECTION_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("../../.venv/bin/python"));
    let output = Command::new(python)
        .arg(root.join("tests/role_retirement_surface_driver.py"))
        .arg(name)
        // One case asks the former executor, which stands in the archive.
        .env(
            "PYTHONPATH",
            root.join("../../docs/_archive/before-mir-central"),
        )
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{name}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
macro_rules! cases {
    ($($name:ident => $file:literal),* $(,)?) => {$(
        #[test]
        fn $name() { check($file); }
    )*};
}
cases! {
    four_empty_packs => "four-empty-packs",
    zero_role_supplier => "zero-role-supplier",
    commands_retained => "commands-retained",
    provider_local_removed => "provider-local-removed",
    legacy_selection => "legacy-selection",
    local_same_name => "local-same-name",
    dispatch_review_alias => "dispatch-review-alias",
    no_lock_kept => "no-lock-kept",
}
