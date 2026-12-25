//! Classifier table of the merge gate (rows c01 to c26) plus the cases the table leaves open.
//! Since the gate reads a command as Bash does, c08, c09, c20 and c25 are hits.
#![forbid(unsafe_code)]

#[path = "../src/pre_merge_classify.rs"]
mod pre_merge_classify;

use pre_merge_classify::pr_merge_hit;

fn hit(command: &str) {
    assert_eq!(
        pr_merge_hit(command),
        Ok(true),
        "expected a hit: {command:?}"
    );
}

fn miss(command: &str) {
    assert_eq!(
        pr_merge_hit(command),
        Ok(false),
        "expected a miss: {command:?}"
    );
}

fn err(command: &str) {
    assert_eq!(pr_merge_hit(command), Err(()), "expected Err: {command:?}");
}

#[test]
fn bare_and_separator_hits() {
    hit("gh pr merge 12"); // c01
    hit("cd repo && gh pr merge --squash"); // c02
    hit("echo x; gh pr merge"); // c03
    hit("(gh pr merge)");
    hit("x|gh pr merge&");
}

#[test]
fn argument_triples() {
    hit("echo gh pr merge"); // c04
    miss("gh pr create --title \"merge\""); // c06
    hit("bash -c \"gh pr merge\""); // c09
}

#[test]
fn the_text_in_an_option() {
    hit("flock x -c \"gh pr merge 1\"");
    hit("script -qec 'gh pr merge 1' /dev/null");
    miss("flock x grep -c 'gh pr merge' f");
    miss("script -q /dev/null grep -c 'gh pr merge' f");
}

#[test]
fn quoting() {
    miss("echo \"gh pr merge\""); // c05
    hit("gh pr 'merge'"); // c07
    hit("g'h' \"p\"r m\\erge");
    hit("gh pr \"m\\erge\"");
    miss("gh '' pr merge");
}

#[test]
fn heredocs() {
    miss("cat <<EOF\ngh pr merge\nEOF\n"); // c10
    miss("cat <<-'EOF'\n\tgh pr merge\n\tEOF\n"); // c11
    hit("cat <<EOF\ngh pr merge\n"); // c12
    hit("cat <<EOF\nbody\nEOF\ngh pr merge"); // c13
    hit("cat <<EOF && gh pr merge\nbody\nEOF\n");
    miss("cat <<\"EOF\"\ngh pr merge\n\t\tEOF");
    miss("cat << EOF <<-X\ngh pr merge\nEOF\ngh pr merge\nX\n");
    hit("cat <<<EOF\ngh pr merge\nEOF\n");
    hit("cat <<EOF-x\ngh pr merge\nEOF\n");
    hit("cat <<EOF\ngh pr merge\n  EOF\n");
    hit("cat <<EOF\n\u{e9}\nEOF\necho \u{e9}; gh pr merge");
}

#[test]
fn comments() {
    miss("ls # gh pr merge"); // c14
    miss("ls;# gh pr merge"); // c15
    hit("echo a#b gh pr merge"); // c16
    hit("echo \"#\" gh pr merge"); // c17
    hit("echo \\# gh pr merge"); // c18
    miss("# gh pr merge");
    miss("ls >#x gh pr merge");
    hit("ls # it's\ngh pr merge");
}

#[test]
fn angle_brackets() {
    miss("gh pr<merge"); // c19
    hit("gh pr >out merge"); // c20
    hit("gh pr merge>out");
    hit("gh pr merge<in");
}

#[test]
fn exactness() {
    miss("gh ; pr merge"); // c21
    miss("gh pr mergex"); // c22
    miss("xgh pr merge"); // c22
    hit("/usr/bin/gh pr merge"); // c08
    hit("gh  pr\tmerge"); // c23
    hit("gh\npr merge");
    hit("gh pr merge\r\n"); // CR is whitespace (CRLF command text)
    hit("gh\r\npr\rmerge");
    miss(""); // c26
    miss("   "); // c26
}

// The shell reader (`shell_read`, with its own table) looks first. The words of the second look
// count anywhere, but it does not read every quote, and then the reader decides alone.
#[test]
fn the_shell_reader_and_the_word_look_complete_each_other() {
    hit("echo \"$(gh pr merge 42)\"");
    hit("echo `gh pr merge 42`");
    hit("gh pr \\\nmerge 42");
    hit("gh pr -R o/r merge 42");
    hit("gh pr merge \\"); // c25: Bash drops the backslash
    hit("bash 2>x -c 'gh pr merge 42'");
    hit("printf '%s' $'don\\'t';gh pr merge 42");
    miss("printf '%s' $'don\\'t'");
    miss("git commit -m \"$(echo \"it's\")\"");
    miss("git commit -m \"$(cat <<'EOF'\ndon't `gh pr merge 42`\nEOF\n)\"");
}

#[test]
fn lexical_errors() {
    err("echo \"unterminated gh pr merge"); // c24
    err("gh pr merge 'x");
    err("gh pr merge \"x\\");
}
