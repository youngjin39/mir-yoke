//! A Git folder in which nothing happens by itself.
use std::{fs::File, io::Write, path::Path};

/// After a commit or a fetch Git tidies up in the background, and a test that compares or copies
/// the files of the Git folder sees its lock come and go. The settings lie in the folder, so they
/// hold for each Git that works there, that of the tested program too.
pub fn quiet(git_folder: &Path) {
    let config = File::options().append(true).open(git_folder.join("config"));
    let settings = b"[maintenance]\n\tauto = false\n[gc]\n\tauto = 0\n";
    config.unwrap().write_all(settings).unwrap();
}
