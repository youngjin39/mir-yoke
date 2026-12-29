# Main-runtime parity

1. Check both CLIs under item 21.
    - CLAUDE.md and AGENTS.md carry the same rules: one is generated from the other, or CLAUDE.md only imports AGENTS.md. Check nested instruction files and their references to design records, too.
    - Both register equivalent hook events and commands; list runtime-only events (Claude StopFailure, Codex-only events) as documented exemptions.
    - SessionStart delivers the same cursor, intent and native-memory index in both; compare observed content, not just configured paths.
    - The same skills and workflows load in both, and MCP bindings match.
    - Codex hook trust is current; untrusted or modified hooks block Codex-side enforcement. Refresh it through a documented trust command when the control plane provides one; otherwise record the gap without creating a new gate.
    - Prefer a synthetic payload or fresh session observation for these probes (item 19). Static docs are not proof; report unavailable runtime evidence as blocked or an evidenced exemption.
