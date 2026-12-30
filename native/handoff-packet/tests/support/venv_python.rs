//! The interpreter of the environment that `uv sync` makes in this repository.
use std::path::{Path, PathBuf};

pub fn venv_python() -> PathBuf {
    let program = if cfg!(windows) {
        "Scripts/python.exe"
    } else {
        "bin/python"
    };
    let environment = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.venv");
    environment.join(program)
}
