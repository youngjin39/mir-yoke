//! The project path by its spelling. Nothing here follows a link or folds `..`.
use std::path::{Path, PathBuf};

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
/// the two. Everything lies below `/`.
pub fn below<'a>(project: &str, path: &'a str) -> Option<&'a str> {
    let rest = path.strip_prefix(project.strip_suffix('/').unwrap_or(project))?;
    rest.starts_with('/').then(|| rest.trim_start_matches('/'))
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
    }
}
