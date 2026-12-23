//! Shared argparse option-name resolution for the public supply families.
pub(super) fn resolve<'a>(token: &str, names: &'a [&str]) -> Result<Option<&'a str>, String> {
    let name = token.split_once('=').map_or(token, |(name, _)| name);
    let name = if name == "-h" { "--help" } else { name };
    if let Some(exact) = names.iter().find(|n| **n == name) {
        return Ok(Some(exact));
    }
    let matches: Vec<_> = names
        .iter()
        .copied()
        .filter(|n| name.starts_with("--") && n.starts_with(name))
        .collect();
    match matches.as_slice() {
        [] => Ok(None),
        [name] => Ok(Some(name)),
        _ => Err(format!(
            "ambiguous option: {token} could match {}",
            matches.join(", ")
        )),
    }
}
/// The commands of a parent as its usage, its errors and its help name them.
pub(crate) fn names(commands: &[(&str, &str)], separator: &str) -> String {
    let names: Vec<_> = commands.iter().map(|command| command.0).collect();
    names.join(separator)
}
/// The help of a parent below its usage: every command with its line.
pub(crate) fn parent_help(commands: &[(&str, &str)]) -> String {
    let mut text = format!("\npositional arguments:\n  {{{}}}\n", names(commands, ","));
    for (name, help) in commands {
        let help = help.replace('\n', "\n                        ");
        text += &format!("    {name:20}{help}\n");
    }
    text + "\noptions:\n  -h, --help            show this help message and exit\n"
}
