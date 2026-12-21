#!/bin/bash
# mir:derivative-composition=1
# Supplier generation uses the candidate source; adopters retain portability.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
profile="$root/.mir/repo-profile.toml"
# A probe failure is an error, never an identification.
if [[ -f "$profile" ]]; then
    status=0
    python3 - "$profile" <<'PYTHON' || status=$?
import sys
import tomllib
with open(sys.argv[1], "rb") as stream:
    profile = tomllib.load(stream)
sys.exit(0 if profile.get("repo", profile).get("overlay_archetype") == "product_adopter" else 10)
PYTHON
    case "$status" in
        0) exec python3 "$root/scripts/generate_codex_derivatives.py" "$@" ;;
        10) ;;
        *) echo "ERROR: cannot read .mir/repo-profile.toml (python3 with tomllib is required)" >&2; exit 2 ;;
    esac
fi

args=(generate-derivatives --project-root "$root" --composition)
while [[ $# -gt 0 ]]; do
    case "$1" in
        --check) args+=(--check); shift ;;
        --platform|--shell)
            [[ $# -ge 2 ]] || { echo "ERROR: $1 requires a value" >&2; exit 2; }
            args+=("$1" "$2"); shift 2 ;;
        *) echo "ERROR: unsupported generator argument: $1" >&2; exit 2 ;;
    esac
done
case "${CODEX_DERIVATION_PROFILE:-core}" in
    core|full) args+=(--skill-profile "${CODEX_DERIVATION_PROFILE:-core}") ;;
    *) echo "ERROR: CODEX_DERIVATION_PROFILE must be core or full" >&2; exit 2 ;;
esac
if [[ -n "${CODEX_DERIVATION_OUTPUT_ROOT:-}" ]]; then
    output="$CODEX_DERIVATION_OUTPUT_ROOT"
    [[ "$output" = /* ]] || output="$root/$output"
    if [[ -d "$output" ]]; then
        output="$(cd "$output" && pwd -P)"
    fi
    args+=(--output-root "$output")
fi

cd "$root/native/handoff-packet"
exec cargo run --offline --locked --bin mir -- "${args[@]}"
