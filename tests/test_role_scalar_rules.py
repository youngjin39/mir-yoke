"""Portable role scalar round trips and publication refusal.

Each value takes another way through the reader. The native reader holds the full grid
in `generate_derivatives_rules.rs`.
"""

import runpy

from support_derivatives import ROOT, mirror, put, role, success
from support_derivatives import rules_project as rules_project

ACCEPTED = {
    "Simple text": "Simple text",
    "alpha\n": "alpha",
    "One\n  two\n\n  three": "One two\nthree",
    "alpha\n  \xa0beta\xa0": "alpha \xa0beta\xa0",
    "alpha #\tcomment": "alpha",
    "alpha # See: docs": "alpha",
    "https://example.test/docs#review": "https://example.test/docs#review",
    # A plain value is a string as soon as the whole folded text is one.
    "1.2.3": "1.2.3",
    "The answer is\n  yes": "The answer is yes",
    "true\n  role": "true role",
    "-reviewer": "-reviewer",
    "?reviewer": "?reviewer",
    ":reviewer": ":reviewer",
    "": "",
    "\n": "",
    "'One\n  two''s'": "One two's",
    "'alpha\n\n  beta'": "alpha\nbeta",
    "'alpha\n'": "alpha ",
    "'alpha\n    deeper\n  end'": "alpha deeper end",
    '"a\\nb\\tc\\"d\\\\e\\/f"': 'a\nb\tc"d\\e/f',
    '"One\\\n  two"': "Onetwo",
    ">\n  One\n  two\n\n  three\n": "One two\nthree\n",
    ">\r\n  alpha\r\n  beta": "alpha beta\n",
    "|\n  caf\u00e9 \U0001f600": "caf\u00e9 \U0001f600\n",
    "|-\n  \n  alpha": "\nalpha",
    "|\n\n": "",
}
REFUSED = {
    "unsupported source character": [
        *(f'"a{character}b"' for character in "\x00\x08\x0b\x1f\x7f\x80\x9f\ufeff\ufffe\uffff"),
        *(f"alpha{character}beta" for character in "\x85\u2028\u2029"),
        "alpha\n  \x1cbeta\x1c",
    ],
    "tab indentation": [
        "\ttext",
        ">\n\ttext",
        "text\n\tcontinued",
        "'a\n \tb'",
    ],
    "next-line value": ["\n  value", "\n# comment\n  beta"],
    "unsupported block indicator": [">+\n  text", "|2\n  text"],
    "comment after block": [">\n  a\n# comment\n  b"],
    "inconsistent block indentation": [">\n   a\n  b"],
    "undetected block indentation": ["|\n   "],
    "leading block indentation": ["|-\n    \n  a"],
    "complex folded scalar": [">\n\n  a", ">-\n  alpha  ", ">\n  alpha\n    deeper\n  end"],
    "unterminated quoted scalar": ['"unfinished'],
    "unknown escape": ['"bad\\q"'],
    "escaped break before empty line": ['"a\\\n   \n  b"'],
    "trailing quoted content": ['"alpha" # comment'],
    "unsupported scalar": ["&anchor text", "!tag text", "*alias", "[text]", "{a: b}"],
    "unsupported plain syntax": ["- item", "? key"],
    "plain tab": ["a\t# comment"],
    "plain colon": ["alpha: beta", "a:", "a\n  b: c"],
    "comment-only scalar": ["# comment"],
    "continuation after comment": ["a # c\n  b"],
    "non-string plain scalar": ["yes", "ON", "False", "null", "~", "-3", "1.2"],
}


def put_scalar(root, name, scalar):
    text = f"---\nname: {name}\ndescription: {scalar}\n---\nBody.\n"
    return put(root, f".claude/agents/{name}.md", text)


def test_description_round_trip(rules_project):
    root, run, _ = rules_project
    names = {scalar: f"role-{index}" for index, scalar in enumerate(ACCEPTED)}
    for scalar, name in names.items():
        put_scalar(root, name, scalar)
    success(run())
    mirrors = {scalar: mirror(root, name) for scalar, name in names.items()}
    assert {scalar: value["description"] for scalar, value in mirrors.items()} == ACCEPTED
    assert {scalar: value["name"] for scalar, value in mirrors.items()} == names


def test_invalid_description_refuses_without_writes(rules_project, capsys):
    root, run, _ = rules_project
    role(root)
    success(run())
    # The generator stops at the first refused role, so its reader takes each value alone.
    frontmatter = runpy.run_path(str(ROOT / "scripts/generate_codex_derivatives.py"))["frontmatter"]
    expected, observed = [], []
    for reason, scalars in REFUSED.items():
        for scalar in scalars:
            path = put_scalar(root, "sample", scalar)
            try:
                code = f"accepted {frontmatter(path)}"
            except SystemExit as refusal:
                code = refusal.code
            observed.append((scalar, code, capsys.readouterr().err))
            message = f"ERROR: {path.as_posix()}: invalid description: {reason}\n"
            expected.append((scalar, 2, message))
    assert observed == expected

    before = {str(p.relative_to(root)): p.read_bytes() for p in root.rglob("*") if p.is_file()}
    result = run()
    assert result.returncode == 2
    assert "sample.md" in result.stderr and "description" in result.stderr
    assert before == {
        str(p.relative_to(root)): p.read_bytes() for p in root.rglob("*") if p.is_file()
    }
