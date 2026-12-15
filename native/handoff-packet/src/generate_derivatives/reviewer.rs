//! Closed reviewer inventory with file ownership, without discovery or pruning.
use super::paths::{Failure, Inputs, Tree, failure};
use std::{collections::BTreeMap, path::Path};

pub(super) struct Reviewer {
    slug: String,
    root: bool,
}
impl Reviewer {
    pub(super) fn read(inputs: &Inputs<'_>, slug: &str, root: bool) -> Result<Self, Failure> {
        let path = Path::new("harness/project-agent-kit.json");
        let invalid = |detail| failure(1, path, detail);
        // The Project Agent Kit schema admits lowercase hyphen-separated words.
        if slug.split('-').any(|part| {
            part.is_empty()
                || !part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        }) {
            return Err(invalid("invalid project slug"));
        }
        #[derive(serde::Deserialize)]
        struct Kit {
            schema_version: u64,
            project_slug: String,
            generation: Generation,
        }
        #[derive(serde::Deserialize)]
        struct Generation {
            canonical: Vec<String>,
            generated: Vec<String>,
        }
        let reviewer = Self {
            slug: slug.into(),
            root,
        };
        let kit: Kit =
            serde_json::from_str(&inputs.text(path)?).map_err(|e| failure(1, path, e))?;
        let pairs = reviewer.pairs();
        if kit.schema_version != 5
            || kit.project_slug != slug
            || kit.generation.canonical != pairs.iter().map(|(s, _)| s.clone()).collect::<Vec<_>>()
            || kit.generation.generated != pairs.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>()
        {
            return Err(invalid(
                "reviewer kit identity or generation inventory mismatch",
            ));
        }
        let profile = Path::new(super::PROFILE);
        // Validate ancestors even when the optional leaf is missing.
        inputs.is_file(profile)?;
        if super::paths::metadata(&inputs.root.join(profile), 1)?.is_some() {
            let value: toml::Value =
                toml::from_str(&inputs.text(profile)?).map_err(|e| failure(1, profile, e))?;
            if value
                .get("repo")
                .and_then(|v| v.get("slug"))
                .and_then(toml::Value::as_str)
                != Some(slug)
            {
                return Err(failure(1, profile, "repository slug mismatch"));
            }
        }
        Ok(reviewer)
    }
    fn pairs(&self) -> Vec<(String, String)> {
        let s = &self.slug;
        let mut pairs = vec![];
        if self.root {
            pairs.push(("CLAUDE.md".into(), "AGENTS.md".into()));
        }
        pairs.push((
            format!(".claude/skills/{s}-code-review/SKILL.md"),
            format!(".agents/skills/{s}-code-review/SKILL.md"),
        ));
        pairs.push((
            format!(".claude/agents/{s}-code-reviewer.md"),
            format!(".codex/agents/{s}-code-reviewer.toml"),
        ));
        pairs
    }
    pub(super) fn render(&self, inputs: &Inputs<'_>) -> Result<Tree, Failure> {
        let mut tree = Tree::default();
        for (source, target) in self.pairs() {
            let raw = inputs.text(Path::new(&source))?;
            let output = if source == "CLAUDE.md" {
                format!("<!-- GENERATED from CLAUDE.md; do not edit. -->\n{raw}")
            } else {
                let agent = source.starts_with(".claude/agents/");
                let name = format!("{}-code-review{}", self.slug, if agent { "er" } else { "" });
                let (fields, body) = parse(&source, &raw, &name, agent)?;
                if agent {
                    let mut text = format!(
                        "# Generated from {source}\n# Source SHA-256: {}\n",
                        crate::digest::sha256(raw.as_bytes())
                    );
                    for (key, value) in [
                        ("name", name.as_str()),
                        ("description", fields["description"].as_str()),
                        ("sandbox_mode", "read-only"),
                        ("developer_instructions", body),
                    ] {
                        text.push_str(&format!(
                            "{key} = {}\n",
                            super::documents::basic_string(value)?
                        ));
                    }
                    text
                } else {
                    format!("{raw}\n<!-- GENERATED from {source}; do not edit. -->\n")
                }
            };
            tree.text(target, output)?;
        }
        Ok(tree)
    }
}
fn parse<'a>(
    source: &str,
    raw: &'a str,
    name: &str,
    agent: bool,
) -> Result<(BTreeMap<String, String>, &'a str), Failure> {
    let invalid = |detail| failure(1, Path::new(source), detail);
    if raw.contains('\r') {
        return Err(invalid("CR byte is invalid"));
    }
    let front = raw
        .strip_prefix("---\n")
        .ok_or_else(|| invalid("missing frontmatter"))?;
    let (header, body) = front
        .split_once("\n---\n")
        .ok_or_else(|| invalid("incomplete frontmatter"))?;
    let mut fields = BTreeMap::new();
    for line in header.lines() {
        let (key, value) = line
            .split_once(':')
            .ok_or_else(|| invalid("malformed field"))?;
        if !matches!(key, "name" | "description")
            && !(agent && matches!(key, "tools" | "disallowedTools" | "model" | "effort"))
        {
            return Err(invalid("unknown field"));
        }
        let value = scalar(value.trim()).ok_or_else(|| invalid("blank or malformed field"))?;
        if fields.insert(key.into(), value).is_some() {
            return Err(invalid("duplicate field"));
        }
    }
    for key in if agent {
        &["name", "description", "tools", "disallowedTools"][..]
    } else {
        &["name", "description"][..]
    } {
        if !fields.contains_key(*key) {
            return Err(invalid("missing field"));
        }
    }
    if fields["name"] != name {
        return Err(invalid("reviewer name mismatch"));
    }
    if agent
        && (fields["tools"] != "Read, Glob, Grep" || fields["disallowedTools"] != "Write, Edit")
    {
        return Err(invalid(
            "reviewer must be read-only: tools and disallowedTools mismatch",
        ));
    }
    let body = body.trim_matches('\n');
    let start = body
        .lines()
        .take_while(|l| l.trim().is_empty())
        .map(|l| l.len() + 1)
        .sum::<usize>()
        .min(body.len());
    let body = &body[start..];
    let end = body
        .lines()
        .rev()
        .take_while(|l| l.trim().is_empty())
        .map(|l| l.len() + 1)
        .sum::<usize>()
        .min(body.len());
    let body = &body[..body.len() - end];
    if body.trim().is_empty() {
        return Err(invalid("empty body"));
    }
    Ok((fields, body))
}
fn scalar(value: &str) -> Option<String> {
    let value = if value.starts_with('"') {
        serde_json::from_str::<String>(value).ok()?
    } else if value.starts_with('\'') {
        let inner = value.strip_prefix('\'')?.strip_suffix('\'')?;
        if inner.replace("''", "").contains('\'') {
            return None;
        }
        inner.replace("''", "'")
    } else {
        if value.contains(['[', ']', '{', '}', '#', ':', '"', '\''])
            || matches!(value, "null" | "~" | "true" | "false")
        {
            return None;
        }
        value.into()
    };
    (!value.trim().is_empty()).then_some(value)
}
