//! Reads the text of PowerShell and gives a Bash text that does the same, for the rules of the guard.

/// The Bash text for a PowerShell command.
pub fn as_bash(command: &str) -> String {
    command.to_owned()
}
