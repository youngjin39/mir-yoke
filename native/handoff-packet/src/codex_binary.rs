//! Resolve npm command shims without changing explicit CODEX_BIN overrides.
use std::collections::BTreeMap;
use std::ffi::OsString;

/// The path of a program on Windows, as `shutil.which` of Python 3.12 finds it in the folders of
/// `PATH`: a bare name counts only when it already ends with an extension of `PATHEXT`. The folder
/// that the process stands in is no place to look, unless `PATH` itself names it.
pub fn windows_program(
    name: &str,
    path: &str,
    pathext: &str,
    is_file: impl Fn(&str) -> bool,
) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    let extensions = if pathext.is_empty() {
        ".COM;.EXE;.BAT;.CMD;.VBS;.JS;.WS;.MSC"
    } else {
        pathext
    };
    let extensions = extensions.split(';').filter(|ext| !ext.is_empty());
    let extensions: Vec<_> = extensions.map(|ext| ext.trim_end_matches('.')).collect();
    let upper = name.to_uppercase();
    let complete = |ext: &&str| upper.ends_with(&ext.to_uppercase());
    let bare = extensions.iter().any(complete).then_some("");
    path.split(';').find_map(|directory| {
        let whole = directory.is_empty() || directory.ends_with(['\\', '/', ':']);
        let separator = if whole { "" } else { "\\" };
        let mut names = bare.iter().chain(&extensions);
        names.find_map(|extension| {
            let candidate = format!("{directory}{separator}{name}{extension}");
            is_file(&candidate).then_some(candidate)
        })
    })
}
pub fn windows_codex_binary(path: &str, pathext: &str, is_file: impl Fn(&str) -> bool) -> String {
    windows_program("codex", path, pathext, is_file).unwrap_or_else(|| "codex".into())
}

pub fn resolve(environment: &BTreeMap<OsString, OsString>) -> String {
    let value = |name: &str| {
        environment.iter().find_map(|(key, value)| {
            let key = key.to_str()?;
            (key == name || cfg!(windows) && key.eq_ignore_ascii_case(name))
                .then(|| value.to_str())
                .flatten()
        })
    };
    if let Some(binary) = value("CODEX_BIN").filter(|s| !s.is_empty()) {
        return binary.to_owned();
    }
    if cfg!(windows) {
        windows_codex_binary(
            value("PATH").unwrap_or(""),
            value("PATHEXT").unwrap_or(""),
            |candidate| std::path::Path::new(candidate).is_file(),
        )
    } else {
        "codex".into()
    }
}

/// Preserve an explicit executable's operating-system bytes on POSIX.
pub fn resolve_os(environment: &BTreeMap<OsString, OsString>) -> OsString {
    environment
        .iter()
        .find(|(key, value)| {
            !value.is_empty()
                && key.to_str().is_some_and(|key| {
                    key == "CODEX_BIN" || cfg!(windows) && key.eq_ignore_ascii_case("CODEX_BIN")
                })
        })
        .map(|(_, value)| value.clone())
        .unwrap_or_else(|| resolve(environment).into())
}

#[cfg(all(test, unix))]
mod os_tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn explicit_non_utf8_binary_is_not_replaced_by_path_lookup() {
        let binary = OsString::from_vec(b"synthetic-\xff".to_vec());
        let environment = BTreeMap::from([(OsString::from("CODEX_BIN"), binary.clone())]);
        assert_eq!(resolve_os(&environment), binary);
    }
}
