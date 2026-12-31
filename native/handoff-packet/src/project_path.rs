//! The project path by its spelling. Only `canonical` follows a link or folds `..`.
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The file without a line and the folder without a hook, for a Git that this program starts. Git
/// takes `/dev/null` for a file on Windows, too, but what stands below it is on the disk there, in a
/// folder that every account may make.
pub const NOTHING: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// One spelling for `/p`, `/p/`, `/p//`, `//p` and `/p/./`; every program cleans the path where
/// it receives it. A Windows path stays as written.
pub fn clean(project: impl AsRef<Path>) -> PathBuf {
    let project = project.as_ref();
    if cfg!(windows) {
        project.into()
    } else {
        project.components().collect()
    }
}

/// The rest of `path` when it lies below the clean `project`, with any number of slashes between
/// the two. Everything lies below `/`. Windows does not tell large letters from small ones.
pub fn below<'a>(project: &str, path: &'a str) -> Option<&'a str> {
    let project = project.strip_suffix('/').unwrap_or(project);
    let (start, rest) = path.split_at_checked(project.len())?;
    let same = start == project || cfg!(windows) && start.eq_ignore_ascii_case(project);
    (same && rest.starts_with('/')).then(|| rest.trim_start_matches('/'))
}

/// The path without links, short names and other letter cases. On Windows it has no `\\?\` in
/// front, which neither `cmd` nor Git take for a working folder.
pub fn canonical(path: &Path) -> io::Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    let simple = path.to_str().and_then(without_prefix);
    Ok(simple.map_or(path, PathBuf::from))
}

/// `C:\a` of `\\?\C:\a`. A path that is too long for the simple form, or a share, keeps its form,
/// and so does every path of another system.
pub fn without_prefix(path: &str) -> Option<String> {
    let simple = path.strip_prefix(r"\\?\")?;
    (simple.as_bytes().get(1) == Some(&b':') && simple.len() < 248).then(|| simple.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_project_path_has_one_spelling() {
        for (written, one) in [
            ("/p", "/p"),
            ("/p/", "/p"),
            ("/p//", "/p"),
            ("//p", "/p"),
            ("/a//p/./", "/a/p"),
            ("/", "/"),
            ("///", "/"),
            (".", "."),
            ("./", "."),
            ("./p/", "./p"),
            ("/a/../p/", "/a/../p"),
        ] {
            assert_eq!(clean(written).to_str(), Some(one), "{written}");
        }
    }

    #[test]
    fn only_what_stands_below_the_project_loses_its_prefix() {
        for (project, path, rest) in [
            ("/p", "/p/src/a.py", Some("src/a.py")),
            ("/p", "/p//src/a.py", Some("src/a.py")),
            ("/", "/src/a.py", Some("src/a.py")),
            (".", "./src/a.py", Some("src/a.py")),
            ("/p", "/pq/src/a.py", None),
            ("/p", "/q/p/src/a.py", None),
            ("/p", "/p", None),
            ("/p", "src/a.py", None),
        ] {
            assert_eq!(below(project, path), rest, "{project} {path}");
        }
        let other = below("C:/Work/p", "c:/work/P/src/a.py");
        assert_eq!(other, cfg!(windows).then_some("src/a.py"));
    }

    #[test]
    fn a_path_of_windows_loses_only_the_prefix_that_programs_refuse() {
        assert_eq!(without_prefix(r"\\?\C:\a").as_deref(), Some(r"C:\a"));
        assert_eq!(without_prefix(r"\\?\UNC\a\b"), None);
        assert_eq!(without_prefix(r"C:\a"), None);
    }
}
