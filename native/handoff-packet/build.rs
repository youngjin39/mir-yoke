//! Embeds every `config/repo-kinds/<id>.json`, so a new kind file needs no Rust edit.
//! Content is not checked here: an invalid kind file fails the `repo_kind` tests.
use std::{env, fs, path::PathBuf};

fn main() -> std::io::Result<()> {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let dir = manifest.join("../../config/repo-kinds");
    println!("cargo:rerun-if-changed=build.rs");
    // A directory path makes Cargo rerun this script when any file in it is added,
    // removed or changed.
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
            && let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
        {
            files.push((stem.to_owned(), path.display().to_string()));
        }
    }
    files.sort();
    let rows: String = files
        .iter()
        .map(|(stem, path)| format!("    ({stem:?}, include_bytes!({path:?})),\n"))
        .collect();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default()).join("repo_kinds.rs");
    fs::write(
        out,
        format!("const FILES: &[(&str, &[u8])] = &[\n{rows}];\n"),
    )
}
