#!/bin/sh
# Stand-in for `claude` and `codex` in the recorded capability cases. Its state is files below
# $MIR_CASE_ROOT/runtime, so that a case can start from any registration. No model, no network.
set -eu
name=${0##*/}
state="$MIR_CASE_ROOT/runtime/$name"
mkdir -p "$state"
# The console asks Codex for its own marketplace only: without the name Codex loads its whole remote
# catalogue. The records hold the older question, which the Python program still asks.
case "$name $*" in
  "codex plugin list --json --marketplace mir-yoke") set -- plugin list --json ;;
  "codex plugin list --json") [ -z "${MIR_CASE_OWN_LIST-}" ] || exit 2 ;;
esac
touch "$state/installed"
{ printf '%s\t%s' "$name" "$(pwd -P)"; for arg; do printf '\t%s' "$arg"; done; printf '\n'; } \
  >> "$MIR_CASE_ROOT/calls.log"

# A fault line is `<times>|<program and arguments>|<exit code, signal or HANG>|<stderr>`.
if [ -f "$MIR_CASE_ROOT/faults" ]; then
  while IFS='|' read -r times want code message; do
    [ "$want" = "$name $*" ] || continue
    if [ "$times" = once ]; then
      grep -vxF "$times|$want|$code|$message" "$MIR_CASE_ROOT/faults" > "$MIR_CASE_ROOT/faults.new" || :
      mv "$MIR_CASE_ROOT/faults.new" "$MIR_CASE_ROOT/faults"
    fi
    case "$code" in
      INT | KILL) kill -"$code" "$PPID"; exit 0 ;;
      HANG) sleep 90 ;; # The answer comes, but late.
      *) printf '%s\n' "$message" >&2; exit "$code" ;;
    esac
  done < "$MIR_CASE_ROOT/faults"
fi

market=
[ ! -f "$state/marketplace" ] || market=$(cat "$state/marketplace")
if [ "$name" = claude ]; then cache="$HOME/.claude/plugins/cache/mir-yoke"
else cache="$CODEX_HOME/plugins/cache/mir-yoke"; fi
version() { sed -n 's/^ *"version": "\([^"]*\)".*/\1/p' "$1/.$name-plugin/plugin.json"; }
forget() { grep -vxF "$1" "$state/installed" > "$state/new" || :; mv "$state/new" "$state/installed"; }
persist() { # Codex keeps the marketplace and the enabled plugins in its configuration.
  [ "$name" = codex ] || return 0
  mkdir -p "$CODEX_HOME"
  {
    [ -z "$market" ] || printf '[marketplaces.mir-yoke]\nsource_type = "local"\nsource = "%s"\n' "$market"
    while read -r plugin; do printf '\n[plugins."%s@mir-yoke"]\nenabled = true\n' "$plugin"; done \
      < "$state/installed"
  } > "$CODEX_HOME/config.toml"
}
rows() {
  comma=
  while read -r plugin; do
    for held in "$cache/$plugin"/*/; do held=${held%/}; done
    if [ "$name" = claude ]; then
      printf '%s{"id": "%s@mir-yoke", "version": "%s", "scope": "user", "enabled": true, "installPath": "%s"}' \
        "$comma" "$plugin" "${held##*/}" "$held"
    else
      printf '%s{"pluginId": "%s@mir-yoke", "name": "%s", "version": "%s", "enabled": true}' \
        "$comma" "$plugin" "$plugin" "${held##*/}"
    fi
    comma=', '
  done < "$state/installed"
  [ ! -f "$state/rows" ] || while read -r row; do printf '%s%s' "$comma" "$row"; comma=', '; done < "$state/rows"
}

plugin=${3%@mir-yoke}
case "$1 $2${3:+ $3}" in
  "plugin marketplace add") market=$4; printf '%s\n' "$market" > "$state/marketplace"; persist ;;
  "plugin marketplace remove")
    market=; rm -f "$state/marketplace"; : > "$state/installed"; rm -rf "$cache"; persist ;;
  "plugin marketplace list")
    if [ -z "$market" ]; then row=
    elif [ "$name" = claude ]; then
      row="{\"name\": \"mir-yoke\", \"source\": \"directory\", \"path\": \"$market\", \"installLocation\": \"$market\"}"
    else
      row="{\"name\": \"mir-yoke\", \"root\": \"$market\", \"marketplaceSource\": {\"sourceType\": \"local\", \"source\": \"$market\"}}"
    fi
    if [ "$name" = claude ]; then printf '[%s]\n' "$row"; else printf '{"marketplaces": [%s]}\n' "$row"; fi ;;
  "plugin list "*)
    if [ "$name" = claude ]; then printf '[%s]\n' "$(rows)"; else printf '{"installed": [%s]}\n' "$(rows)"; fi ;;
  "plugin install "* | "plugin add "*)
    forget "$plugin"; rm -rf "${cache:?}/$plugin"; mkdir -p "$cache/$plugin"
    cp -R "$market/plugins/$plugin" "$cache/$plugin/$(version "$market/plugins/$plugin")"
    printf '%s\n' "$plugin" >> "$state/installed"
    sort -o "$state/installed" "$state/installed"
    chmod 600 "$state/installed"; persist ;; # The sort of macOS makes a new file with this mode, that of GNU does not.
  "plugin uninstall "* | "plugin remove "*) forget "$plugin"; rm -rf "${cache:?}/$plugin"; persist ;;
  "plugin update "*)
    for held in "$cache/$plugin"/*/; do held=${held%/}; done
    printf '{"id": "%s@mir-yoke", "version": "%s", "scope": "project", "enabled": true, "projectPath": "%s", "installPath": "%s"}\n' \
      "$plugin" "${held##*/}" "$(pwd -P)" "$held" > "$state/rows" ;;
  *) echo "unexpected command: $name $*" >&2; exit 2 ;;
esac
