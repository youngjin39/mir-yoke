#!/bin/bash
# Mir Yoke for one account of a Mac or a Linux system: skills, hooks, a server with read-only tools, and the console `mir`, for Claude Code and Codex.
#
#   bash install.sh                     show the plan, ask, install the release that this file belongs to
#   bash install.sh v1.2.3              the same with another release, newer or older
#   bash install.sh profile <folder>    then: the owner's own global settings, with the options of `mir init account`
#   bash install.sh back                take the installation away
#   bash install.sh --replace           take the place of a Mir Yoke that came in another way; `back` gives that one back
#
# It needs Git and both clients, signed in, and on Linux curl. It needs no Python, no uv and no Rust.
# Without a terminal it shows the plan and ends with a value; the same command with `--agreed <value>` does that plan.
# `--from <folder>` reads the release from a folder in place of GitHub. `--trial` allows a HOME that is not the one of the account.
# On Windows the home is USERPROFILE, whatever HOME says, and `--trial` needs another one than that of the account.
# On Windows start it with the bash of Git for Windows. The one in System32 is WSL, a Linux of its own.
set -euo pipefail

SOURCE=https://github.com/youngjin39/mir-yoke
RELEASE=''                                                              # build-release-archive.sh writes the tag here
say() { printf '%s\n' "$@"; }
die() { printf 'install: %s\n' "$*" >&2; exit 1; }

# JSON for awk, which both systems have: a value of the outer object by its name, the keys if it is an object, the rows if a list.
JSON='
function letter(c) {
  if (c < 128) return sprintf("%c", c)
  if (c < 2048) return sprintf("%c%c", 192 + int(c / 64), 128 + c % 64)
  if (c < 65536) return sprintf("%c%c%c", 224 + int(c / 4096), 128 + int(c / 64) % 64, 128 + c % 64)
  return sprintf("%c%c%c%c", 240 + int(c / 262144), 128 + int(c / 4096) % 64, 128 + int(c / 64) % 64, 128 + c % 64)
}
function hex(s,  i, n) { for (i = 1; i <= 4; i++) n = n * 16 + index("0123456789abcdef", tolower(substr(s, i, 1))) - 1; return n }
function plain(s,  out, at, c) {
  while ((at = index(s, "\\")) > 0) {
    out = out substr(s, 1, at - 1); c = substr(s, at + 1, 1)
    if (c != "u") { out = out (c == "n" ? "\n" : c == "t" ? "\t" : c == "r" ? "\r" : c == "b" ? "\b" : c == "f" ? "\f" : c); s = substr(s, at + 2); continue }
    c = hex(substr(s, at + 2)); s = substr(s, at + 6)
    if (c >= 55296 && c < 56320) { c = 65536 + (c - 55296) * 1024 + hex(substr(s, 3)) - 56320; s = substr(s, 7) }
    out = out letter(c)
  }
  return out s
}
{
  while (match($0, /"([^"\\]|\\.)*"|[][{}:,]|[^][{}:, \t"]+/)) {
    t = substr($0, RSTART, RLENGTH); $0 = substr($0, RSTART + RLENGTH)
    if (t ~ /^[[{]$/) { kind[++depth] = t; name = t == "{" }
    else if (t ~ /^[]}]$/) { depth--; name = 0 }
    else if (t == ",") name = kind[depth] == "{"
    else if (t == ":") name = 0
    else {
      s = t ~ /^"/ ? plain(substr(t, 2, length(t) - 2)) : t == "null" ? "" : t
      if (depth == 1 && name) key = s
      else if (key == want && (depth == 1 || depth == 2 && (name || kind[2] == "["))) print s
    }
  }
}'
field() { [ ! -f "$1" ] || LC_ALL=C awk -v want="$2" "$JSON" "$1" 2>/dev/null || true; }

FROM='' AGREED='' TRIAL='' REPLACE='' WORDS=()
while [ $# -gt 0 ]; do
  case "$1" in
    --from) FROM="${2:?--from needs a folder}"; shift 2 ;;
    --agreed) AGREED="${2:?--agreed needs a value}"; shift 2 ;;
    --trial) TRIAL=1; shift ;;
    --replace) REPLACE=1; shift ;;
    *) WORDS+=("$1"); shift ;;
  esac
done
VERB="${WORDS[0]:-$RELEASE}"
# A shell can name folders of the clients, and these are the ones of the account. A trial takes those of its own home.
[ -z "$TRIAL" ] || unset CLAUDE_CONFIG_DIR CODEX_HOME

case "$(uname -m)" in arm64 | aarch64) TARGET=aarch64 ;; x86_64) TARGET=x86_64 ;; *) die "there are no programs for $(uname -m)" ;; esac
who() { tr '\0' ' ' < "/proc/$1/cmdline"; }                              # the command of a process, or nothing
case "$(uname -s)" in
  Darwin) TARGET="$TARGET-apple-darwin"; digest() { shasum -a 256 "$1" | cut -c1-64; }; mode() { stat -f %Lp "$1"; }
    who() { LC_ALL=C ps -ww -o args= -p "$1"; } ;;
  Linux) TARGET="$TARGET-unknown-linux-gnu"; digest() { sha256sum "$1" | cut -c1-64; }; mode() { stat -c %a "$1"; } ;;
  MINGW* | MSYS*) TARGET=x86_64-pc-windows-msvc; digest() { sha256sum "$1" | cut -c1-64; }; mode() { stat -c %a "$1"; } ;;   # arm64 runs them, too
  *) die "this way is for macOS, Linux and Windows; see docs/operations/new-machine-setup.md" ;;
esac
EXE='' SAME=-xF AGAIN="bash $0" GONE='' STUCK='' ROWS=''
case "$0" in *[!A-Za-z0-9_./-]*) AGAIN="bash '$(printf '%s' "$0" | sed "s/'/'\\\\''/g")'" ;; esac
PLACE="${WSL_DISTRO_NAME:+ in WSL ($WSL_DISTRO_NAME), home ${HOME:-}}"  # for the plan, where a person can mistake one system for another
# A folder as the console names it, also one that is gone.
real() { (cd "$1" 2>/dev/null && pwd -P) || say "$(cd "${1%/*}" && pwd -P)/${1##*/}"; }
recorded() { cat "$POINTER"; }
shell_path() { say "$1"; }                                              # a path of a client, for this shell
if [ "$TARGET" = x86_64-pc-windows-msvc ]; then
  # Every program of Windows takes C:/a. The clients and the console know the home as USERPROFILE; the HOME of Git Bash can be another one.
  export LC_ALL=C.UTF-8 HOME; HOME="$(cygpath -ml "${USERPROFILE:?}")"
  EXE=.exe SAME=-ixF PLACE=" on Windows, home $HOME"
  # The bash on the PATH of Windows is WSL, so a command to type names the one of Git.
  AGAIN="\"$(cygpath -w /)bin\\bash.exe\" \"$(cygpath -w "$0")\""
  real() { cygpath -wl "$1"; }
  recorded() { cygpath -m "$(cat "$POINTER")"; }
  shell_path() { cygpath -m "$1"; }
  find() { /usr/bin/find "$@"; }                                        # Windows has another program of this name
  # The policy for scripts concerns files, not such a command.
  powershell() { powershell.exe -NoProfile -NonInteractive -Command "$1" </dev/null; }
  asked="[Environment]::GetFolderPath('UserProfile') -eq \$env:USERPROFILE.Replace('/', '\\').TrimEnd('\\')" own=0
  powershell "if ($asked) { exit 4 } else { exit 3 }" || own=$?
  case "$own$TRIAL" in
    3) die "USERPROFILE is $HOME, but the home of this account is another one" ;;
    41) die "a trial needs a USERPROFILE of its own; $HOME is the home of this account" ;;
  esac
  # Codex does not read USERPROFILE. It asks Windows, which names the home of the account, so a trial would change the real one.
  [ -z "$TRIAL" ] || { export CODEX_HOME="$HOME/.codex"; mkdir -p "$CODEX_HOME"; }
else
  : "${HOME:?}"
  eval "ACCOUNT_HOME=~$(id -un)"
  [ -n "$TRIAL" ] || [ "$HOME" -ef "$ACCOUNT_HOME" ] || die "HOME is $HOME, but the home of this account is $ACCOUNT_HOME"
fi

DATA="$HOME/.local/share/mir-yoke"
ROOT="$DATA/account"                                                    # the folder that the installer of the console works for
LINK="$HOME/.local/bin/mir"
POINTER="$HOME/.local/state/mir/capability-home"
EARLIER="$DATA/earlier"                                                 # what stood there before `--replace`, until `back` has given it back
MARK="$DATA/unfinished"                                                 # from the first change to the last one; it names the folder of the packages
CAP="${MIR_CAPABILITY_HOME:-}"                                          # the packages and programs
[ -z "$EXE" ] || [ -z "$CAP" ] || CAP="$(cygpath -m "$CAP")"
if [ -s "$MARK" ]; then
  CAP="${CAP:-$(cat "$MARK")}"
  [ "$CAP" = "$(cat "$MARK")" ] || die "a run that did not come to its end worked in $(cat "$MARK"). Run this again without MIR_CAPABILITY_HOME: that finishes it"
fi
if [ -z "$CAP" ] && [ -d "$ROOT" ] && [ -s "$POINTER" ]; then           # where this installation put them, and no other one
  CAP="$(recorded)"
  field "$CAP/consumers.json" consumers | grep "$SAME" "$(real "$ROOT")" >/dev/null || CAP=''
fi
CAP="${CAP:-$DATA/capabilities}"
CONSOLE="$CAP/active/plugins/mir-lifecycle-hooks/bin/mir$EXE"
CLAUDE_HOME="${CLAUDE_CONFIG_DIR:-$HOME/.claude}" CODEX="${CODEX_HOME:-$HOME/.codex}"
PLUGINS=(mir-core mir-code mir-content mir-lifecycle-hooks mir-mcp)

# How a shell finds `mir`: by a link in a folder of the PATH. On Windows, where a link needs a right of its own, the folder
# of the programs is in the PATH of the account.
LINK_IS='a link to the console'
link() {
  mkdir -p "${LINK%/*}"
  if [ ! -e "$LINK" ] && [ ! -L "$LINK" ] || [ "$(readlink "$LINK")" = "$CONSOLE" ]; then ln -sf "$CONSOLE" "$LINK"
  else say "kept: $LINK is another program; the console is $CONSOLE" || true; fi
}
unlink_it() { [ "$(readlink "$LINK")" != "$CONSOLE" ] || rm "$LINK"; }
found() { case ":$PATH:" in *":${LINK%/*}:"*) ;; *) say "Add ${LINK%/*} to your PATH, so that \`mir\` is found." ;; esac; }
if [ -n "$EXE" ]; then
  LINK="$(cygpath -w "${CONSOLE%/*}")"
  # At the end, so that no command of the person changes. The value keeps its kind and the variables in it. Status 4: nothing was written.
  IFS= read -r -d '' ENTRY <<'POWERSHELL' || true
$ErrorActionPreference = 'Stop'
$folder = $env:MIR_FOLDER
$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey($env:MIR_KEY)
$kind = 'String'
if ($key.GetValueNames() -contains 'Path') { $kind = [string]$key.GetValueKind('Path') }
if ($kind -ne 'String' -and $kind -ne 'ExpandString') { exit 4 }
$held = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
if ($env:MIR_DO -eq 'add') {
  if ($folder -match '[;%]') { exit 4 }
  foreach ($entry in $held.Split(';')) {
    if ([Environment]::ExpandEnvironmentVariables($entry).TrimEnd('\') -eq $folder) { exit 0 }
  }
  $new = $folder
  if ($held) { $new = $held + ';' + $folder }
  # A program gets this value behind the one of the computer, and `cmd` takes no longer line.
  $whole = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' + [Environment]::ExpandEnvironmentVariables($new)
  if ($whole.Length -gt 8191) { exit 4 }
} else {
  $new = @($held.Split(';') | Where-Object { $_ -ne $folder }) -join ';'
  if ($new -eq $held) { exit 0 }
}
if ($new) { $key.SetValue('Path', $new, $kind) } else { $key.DeleteValue('Path') }
# Removes a variable that nobody has, because Windows tells the open programs of it.
if ($env:MIR_KEY -eq 'Environment') { [Environment]::SetEnvironmentVariable('MIR_PATH_CHANGED', $null, 'User') }
POWERSHELL
  entry() {                                                             # <add or remove>; a trial never touches the PATH of the account
    local key=Environment; [ -z "$TRIAL" ] || key='Software\mir-yoke-trial'
    MIR_DO="$1" MIR_KEY="$key" MIR_FOLDER="$LINK" powershell "$ENTRY"
  }
  link() { entry add || say "The PATH of this account was not changed. Add this folder by hand: $LINK" || true; }
  unlink_it() { entry remove || say "Remove this folder from the PATH of this account by hand: $LINK"; }
  found() {                                                             # what is in front of it on the PATH wins
    local folder name IFS=:
    say "Open a new window, so that \`mir\` is found."
    for folder in $PATH; do
      [ ! "$folder" -ef "${CONSOLE%/*}" ] || return 0
      for name in mir.exe mir.cmd mir.bat mir; do
        [ ! -f "$folder/$name" ] || { say "But \`mir\` is another program there: $(cygpath -w "$folder/$name"). The console is $(cygpath -w "$CONSOLE")"; return; }
      done
    done
  }
fi

agree() {                                                               # <value of the plan>; GIVEN says how the yes came
  GIVEN='--agreed with the value of the plan'
  [ "$AGREED" != "$1" ] || return 0
  [ -z "$AGREED" ] || die "this is not the plan that was agreed to; nothing was written"
  if [ -t 0 ]; then
    printf '\nType yes to do this: '; read -r answer
    [ "$answer" = yes ] || { say "Nothing was written."; exit 1; }
    GIVEN='yes, typed at the terminal'
  else
    say "" "Nothing was written. After a yes: the same command with --agreed $1"; exit 3
  fi
}

# One run at a time changes an account. After its yes each one writes a file with its number, and then looks for the others: of two
# that start together at least one stops. The file of a run that was killed names no process any more, so it stops nobody.
WORK='' RUN=''
leave() { local one; for one in "$WORK" "$RUN"; do [ -z "$one" ] || rm -rf "$one" || true; done; }
trap leave EXIT
works() { case "$(who "$1" 2>/dev/null)" in '') kill -0 "$1" 2>/dev/null ;; "$2") ;; *) false ;; esac; }     # <number> <its command>
quiet() {
  local file number
  for file in "$DATA"/.run-*; do
    number="${file##*-}"
    [ -f "$file" ] && [ "$number" != $$ ] || continue
    ! works "$number" "$(sed 1d "$file")" ||
      die "another run of this script works since $(head -n 1 "$file") as process $number. Wait until it ends, then run this again. This run changed nothing"
    [ -z "$RUN" ] || rm -f "$file"
  done
  [ -z "$(find "$CAP/.apply.lock" -maxdepth 0 -mmin -5 2>/dev/null)" ] ||
    die "\`mir capability\` works in $CAP, or was cut off less than five minutes ago. Run this again in five minutes. This run changed nothing"
}
claim() {
  (umask 077; mkdir -p "$DATA"; { date '+%F %T'; who $$ || true; } > "$DATA/.new-$$")
  RUN="$DATA/.run-$$"; mv "$DATA/.new-$$" "$RUN"                          # whole at once, so nobody reads a half
  quiet
}

# A stop by Ctrl-C is taken back by the console. After a kill or a power failure its lock folder stays: then nothing of that attempt
# counts. Nor does anything of a run of this script that began and left no installation behind.
cut_off() { [ -d "$CAP/.apply.lock" ] || [ -d "$CAP/.active.previous" ] || { [ -s "$MARK" ] && [ ! -f "$ROOT/.mir/capability-lock.json" ]; }; }
standing() {
  if cut_off; then say "an installation that was cut off or failed; what is left of it is cleared away first"
  else field "$CAP/active.json" commit; fi
}
others() { field "$CAP/consumers.json" consumers | grep -v "$SAME" "$(real "$ROOT" 2>/dev/null)" || true; }
alone() { [ -z "$(others)" ] || die "other folders are enrolled in $CAP; take them out first:"$'\n'"$(others)"; }
pieces() {
  local one
  for one in "$CAP"/{active,active.json,consumers.json,consumer-bindings.json,.apply.lock,.active.previous} "$ROOT"; do [ ! -e "$one" ] || say "  $one"; done
}
clear_home() {
  local left
  # Windows keeps the file of a running program. So the folder leaves its place whole, or nothing is removed.
  [ -z "$EXE" ] || [ ! -d "$CAP/active" ] || mv "$CAP/active" "$CAP/.active.stale-$$" ||
    die "$CAP/active cannot move, because a program works in it. Close both clients, then run this again"
  rm -rf "$CAP"/active "$CAP"/.active.* "$CAP"/.apply.lock "$CAP"/tmp "$CAP"/{active,consumers,consumer-bindings}.json "$ROOT" || true
  left="$(pieces)"
  [ -z "$left" ] || die "stopped half-way, because this cannot be removed:"$'\n'"$left"$'\n'"Close both clients and what else works there, then run this again"
  for left in "$CAP"/.active.*; do
    [ ! -e "$left" ] || say "A program of it still runs. Close both clients, then delete $left"
  done
  rmdir "$CAP" 2>/dev/null || true
}

clients() {
  local missing='' name
  if [ "$(uname -s) $(command -v git)" = 'Darwin /usr/bin/git' ]; then xcode-select -p >/dev/null 2>&1 || missing='Git (xcode-select --install)'
  else command -v git >/dev/null || missing=Git; fi
  [ -n "$FROM" ] || command -v curl >/dev/null || missing="${missing:+$missing, }curl"
  command -v cmp >/dev/null || missing="${missing:+$missing, }cmp (package diffutils)"
  command -v claude >/dev/null || missing="${missing:+$missing, }Claude Code"
  command -v codex >/dev/null || missing="${missing:+$missing, }Codex"
  [ -z "$missing" ] || die "missing on this computer: $missing"
  # WSL puts the programs of Windows on the PATH, too. Such a client keeps its plugins in the home on Windows.
  [ -z "${WSL_DISTRO_NAME:-}" ] || for name in claude codex; do
    case "$(command -v "$name")" in /mnt/[a-z]/*) die "$name is the one of Windows ($(command -v "$name")); install it in this Linux, too" ;; esac
  done
}

packages() {                                                            # <client>: what it says about its plugins
  local known                                                           # Codex only about this marketplace: else it asks the network first, and can wait for ever
  [ "$1" = codex ] || { "$1" plugin list --json </dev/null; return; }
  known="$(codex plugin marketplace list --json </dev/null)" || return
  case "$known" in *'"mir-yoke"'*) codex plugin list --json --marketplace mir-yoke </dev/null ;; *) printf '%s\n' "$known" ;; esac
}
listed() {                                                              # <client>: does it hold a plugin of mir-yoke?
  local rows; rows="$(packages "$1")" || die "$1 does not list its plugins; nothing more was changed"
  case "$rows" in *@mir-yoke*) return 0 ;; *'['*) return 1 ;; *) die "$1 answers without a list of its plugins; nothing more was changed" ;; esac
}
marketed() {                                                            # <client>: does it know the marketplace?
  local rows; rows="$("$1" plugin marketplace list --json </dev/null)" || die "$1 does not list its marketplaces; nothing more was changed"
  case "$rows" in *'"mir-yoke"'*) return 0 ;; *'['*) return 1 ;; *) die "$1 answers without a list of its marketplaces; nothing more was changed" ;; esac
}

holders() {                                                             # the clients that hold a plugin of mir-yoke or do not say it
  local client rows
  for client in claude codex; do
    rows="$(packages "$client" 2>/dev/null)" || rows=@mir-yoke
    case "$rows" in *@mir-yoke*) printf ' %s' "$client" ;; *'['*) ;; *) printf ' %s' "$client" ;; esac
  done
}

empty() { if [ "$1" = claude ] && way_back; then untouched drop claude; else drop "$1"; fi; }
drop() {                                                                # <client>: takes its packages and the marketplace out
  local name
  for name in "${PLUGINS[@]}"; do
    if [ "$1" = claude ]; then claude plugin uninstall "$name@mir-yoke" --scope user; else codex plugin remove "$name@mir-yoke" --json; fi
  done >/dev/null 2>&1 </dev/null || true
  if [ "$1" = claude ]; then claude plugin marketplace remove mir-yoke --scope user; else codex plugin marketplace remove mir-yoke --json; fi >/dev/null 2>&1 </dev/null || true
}

# An installation that came in another way: from the manager of an earlier version, which has a folder of its own, or from a
# checkout. The clients name its folder. `--replace` puts this release in its place and keeps in $EARLIER what it needs to give
# that one back: `rows`, a line for each marketplace and package; the console that reads them; the pointer and the link.
#
# The order of the steps, so that after a cut between any two of them the next command does the right thing:
#
#   --replace   $EARLIER whole > $MARK > the old packages leave > the new ones come, $ROOT last > $MARK goes
#   `back`      $MARK > the new packages leave > $CAP, $ROOT, link and pointer go > the old ones come, link, pointer > $MARK goes > $EARLIER goes
#   a failure   the second half of `back`, from "the old ones come" on
#
#   $EARLIER  $MARK  $ROOT   what it means                                        `back`                      install, with --replace
#   -         -      -       nothing of this script                               refuses                     a new record
#   yes       -      -       left over; what stood there before is in force       refuses                     a new record; without the word refused
#   yes       yes    -       on the way, in either direction                      gives the old one back      goes on with this record
#   yes       -      yes     installed, with a way back                           gives the old one back      an update; the record stays
#   yes       yes    yes     an update or `back` was cut off                      gives the old one back      goes on; the record stays
#   -         yes    any     an installation without `--replace` was cut off      takes away what is left     goes on
#
# A cut while $EARLIER goes can leave $DATA/.earlier-*, which counts for nothing; the next replacement or `back` sweeps it.
# So a record counts only beside $MARK or $ROOT, and $MARK goes before it. What is asked of a client counts only when it answers.
way_back() { [ -f "$EARLIER/rows" ] && [ -f "$EARLIER/mir$EXE" ] && { [ -d "$ROOT" ] || [ -s "$MARK" ]; }; }
forget() {                                                              # the record leaves its place whole: a half one would name nothing
  rm -rf "$DATA"/.earlier-* 2>/dev/null || true
  [ ! -e "$EARLIER" ] || { mv "$EARLIER" "$DATA/.earlier-$$" && { rm -rf "$DATA/.earlier-$$" 2>/dev/null || true; }; }
}
holds() {                                                               # <folder>: what both clients hold, as `mir capability rows` says it
  local client own
  rm -rf "$1"; mkdir -p "$1"
  for client in claude codex; do
    "$client" plugin marketplace list --json </dev/null > "$1/$client-market.json" || return
    own=()
    [ "$client" = claude ] || ! grep '"mir-yoke"' "$1/$client-market.json" >/dev/null || own=(--marketplace mir-yoke)       # else it asks the network
    "$client" plugin list --json ${own[@]+"${own[@]}"} </dev/null > "$1/$client.json" || return
  done
  "$READER" capability rows "$1"
}
rows() { awk -F '\t' -v kind="$1" -v client="$2" '$1 == kind && (client == "" || $2 == client)' "$EARLIER/${ROWS:-rows}"; }
source_of() { rows market "$1" | cut -f 4; }
kept() { [ "$(rows market "$1" | cut -f 3)" != local ] || [ -f "$(shell_path "$(source_of "$1")")/.claude-plugin/marketplace.json" ]; }     # <client>: can its marketplace come back?

earlier_text() {                                                        # what stands there, for a plan
  local client source home homes='' project
  for client in claude codex; do
    source="$(source_of "$client")"
    [ -n "$source" ] || { say "  $client   nothing"; continue; }
    say "  $client   $(rows package "$client" | awk -F '\t' '{ printf "%s%s %s%s", (NR > 1 ? ", " : ""), $3, $4, ($8 != "-" ? " (only in " $8 ")" : "") ($6 == "off" ? " (switched off)" : "") }')" \
      "           from $source"
    [ "$(rows market "$client" | cut -f 3)" = local ] || continue
    home="$(shell_path "$source")"; home="${home%/*}"
    [ -f "$home/active.json" ] || continue
    case "$homes" in *"|$home|"*) continue ;; esac
    homes="$homes|$home|"
    say "  the folder $home, commit $(field "$home/active.json" commit)"
    field "$home/consumers.json" consumers | while IFS= read -r project; do say "    enrolled there: $project"; done
  done
  [ ! -f "$EARLIER/pointer" ] || say "  $POINTER   names $(cat "$EARLIER/pointer")"
}

# Compares by client, package, scope and project. Another version, and a package that was switched off, is said and is no gap.
# The first file can be empty: then all is missing.
lacking() {                                                             # <rows of before> <rows of now>
  awk -F '\t' '
    { key = $1 FS $2 FS $3 FS ($1 == "market" ? $4 : $5 FS $8) }
    FILENAME == ARGV[1] { now[key] = $4; on[key] = $6; next }
    !(key in now) { print "  " $2 ": " ($1 == "market" ? "the marketplace " $4 : $3 " " $4 ($8 == "-" ? "" : " in " $8)); next }
    $1 == "package" && now[key] != $4 { print "note: " $2 " has " $3 " " now[key] " now, because its folder holds that version; before it was " $4 > "/dev/stderr" }
    $6 == "off" && on[key] != "off" { print "note: " $3 " was switched off in " $2 "; switch it off there again" > "/dev/stderr" }
  ' "$2" "$1"
}
offered() {                                                             # <client> <package>: does its folder still have it?
  local ROWS='' source list
  [ "$(rows market "$1" | cut -f 3)" = local ] && kept "$1" || return 0                                     # else its marketplace is what is missing
  source="$(shell_path "$(source_of "$1")")"
  [ -d "$source/plugins/$2" ] || return 1
  list="$source/.agents/plugins/marketplace.json"
  [ "$1" = codex ] && [ -f "$list" ] || list="$source/.claude-plugin/marketplace.json"
  grep -F "\"$2\"" "$list" >/dev/null
}
wanted() {                                                              # the rows that can come back: the plan named the clients in $GONE, a project is named here
  local row kind client name project
  while IFS= read -r row; do
    IFS=$'\t' read -r kind client name _ _ _ _ project <<< "$row"
    case "$GONE " in *" $client "*) continue ;; esac
    if [ "$kind" = package ] && [ "$project" != - ] && [ ! -d "$(shell_path "$project")" ]; then
      say "note: $name did not come back in $project, because that folder is gone" >&2; continue
    fi
    if [ "$kind" = package ] && ! offered "$client" "$name"; then
      say "note: $name did not come back in $client, because $(source_of "$client") does not have it any more" >&2; continue
    fi
    say "$row"
  done < "$EARLIER/rows"
}

quietly() { "$@" </dev/null >/dev/null 2>&1; }
in_project() { (cd "$1" && shift && claude "$@"); }
give_back() {                                                           # the installation of before; what is missing then is printed, and the status is 1
  local client source name scope on project gap READER="$EARLIER/mir$EXE" ROWS=wanted
  wanted > "$EARLIER/wanted" || { say "  all of it, because $EARLIER cannot be written"; return 1; }
  for client in claude codex; do
    empty "$client" || true
    source="$(source_of "$client")"
    [ -n "$source" ] || continue
    if [ "$client" = claude ]; then quietly claude plugin marketplace add "$source" --scope user; else quietly codex plugin marketplace add "$source" --json; fi || true
    while IFS=$'\t' read -r _ _ name _ scope on _ project; do
      if [ "$client" = codex ]; then quietly codex plugin add "$name@mir-yoke" --json || true
      elif [ "$project" != - ]; then                                     # its row left with the marketplace
        untouched quietly in_project "$(shell_path "$project")" plugin install "$name@mir-yoke" --scope "$scope" || true
      else
        quietly claude plugin install "$name@mir-yoke" --scope user || true
        [ "$on" = on ] || quietly claude plugin disable "$name@mir-yoke" --scope user || true
      fi
    done < <(rows package "$client")
  done
  [ ! -f "$POINTER" ] || [ "$(recorded)" != "$CAP" ] || rm -f "$POINTER"
  [ ! -f "$EARLIER/pointer" ] || { mkdir -p "${POINTER%/*}" && cp -p "$EARLIER/pointer" "$POINTER"; } || true
  holds "$EARLIER/now" > "$EARLIER/now.rows" || { say "  what both clients hold now, because one of them does not list it"; return 1; }
  gap="$(lacking "$EARLIER/wanted" "$EARLIER/now.rows")" || { say "  the comparison with what stood there before failed"; return 1; }
  [ ! -f "$EARLIER/pointer" ] || cmp -s "$EARLIER/pointer" "$POINTER" || gap="$gap${gap:+$'\n'}  $POINTER"
  if [ -L "$EARLIER/link" ]; then
    [ -e "$LINK" ] || [ -L "$LINK" ] || { mkdir -p "${LINK%/*}" && cp -RP "$EARLIER/link" "$LINK"; } || gap="$gap${gap:+$'\n'}  $LINK"
    [ "$(readlink "$LINK")" = "$(readlink "$EARLIER/link")" ] || say "note: $LINK stays as it is; before it led to $(readlink "$EARLIER/link")" >&2
  fi
  gap="$gap$STUCK"
  [ -z "$gap" ] || { say "$gap"; return 1; }
  rm -f "$MARK" || { say "  nothing, but $MARK cannot be removed"; return 1; }
  forget || true
}

# Claude Code keeps the packages of one project in two files of that project. They belong to the person: a command that can change
# them works between a copy and its return, and no older copy is kept. After a cut the copy is used only when nothing but
# entries of mir-yoke changed since; else the file stays as it is, and the copy is named.
project_files() {
  local project
  while IFS= read -r project; do
    [ "$project" != - ] || continue
    project="$(shell_path "$project")"
    [ ! -d "$project" ] || printf '%s\n' "$project/.claude/settings.json" "$project/.claude/settings.local.json"
  done < <(rows package claude | cut -f 8 | sort -u)
}
without_ours() {
  [ -f "$1" ] || { say '{}'; return; }
  tr -d ' \t\r\n,' < "$1" | LC_ALL=C sed -E 's/"[^"]*@mir-yoke":(true|false)//g; s/"enabledPlugins":\{\}//'
}
returned() {                                                            # [<a word, when a run was cut off after the copy>]
  local name file copy kept left=''
  for name in "$EARLIER"/held/*.name; do
    [ -f "$name" ] || continue
    file="$(cat "$name")" copy="${name%.name}"
    [ -d "${file%/*}" ] && ! cmp -s "$copy" "$file" && { [ -f "$copy" ] || [ -f "$file" ]; } || continue
    if [ -n "${1:-}" ] && [ "$(without_ours "$copy")" != "$(without_ours "$file")" ]; then
      [ -f "$copy" ] || continue
      kept="$DATA/backups/settings-of-a-project-$(date -u +%Y%m%dT%H%M%SZ)-${copy##*/}.json"
      (umask 077; mkdir -p "$DATA/backups"; cp "$copy" "$kept") || return
      say "note: $file changed after a run that was cut off, so it stays as it is. As it was before that run: $kept" >&2
    elif [ -f "$copy" ]; then put "$copy" "$file" 2>/dev/null || { left=1; STUCK="$STUCK${STUCK:+$'\n'}  $file, which was $copy"; }
    else rm -f "$file"; fi
  done
  [ -n "$left" ] || rm -rf "$EARLIER/held"
  [ -z "$left" ]
}
untouched() {                                                           # <command> [<word>...]
  local held="$EARLIER/held" file number=0
  STUCK=''
  returned cut || return
  STUCK="  $held.new cannot be written"
  rm -rf "$held.new" && mkdir -p "$held.new" || return
  while IFS= read -r file; do
    number=$((number + 1)); say "$file" > "$held.new/$number.name" || return
    [ ! -f "$file" ] || cp "$file" "$held.new/$number" || { STUCK="  $file cannot be copied"; return 1; }
  done < <(project_files)
  [ ! -e "$held" ] || { STUCK="  $held cannot be removed"; return 1; }   # else the new copy would go into it, and the old one be used
  mv "$held.new" "$held" || return
  STUCK=''
  "$@" || true
  returned
}

record() {                                                              # <folder that gets the record of what stands there>
  local client source home EARLIER="$1"
  mkdir -p "$EARLIER"; cp "$READER" "$EARLIER/mir$EXE"
  holds "$EARLIER/now" > "$EARLIER/rows" || die "a client does not say what it holds; nothing was changed"
  rm -rf "$EARLIER/now"
  for client in claude codex; do
    source="$(source_of "$client")"
    [ -n "$source" ] || { [ -z "$(rows package "$client")" ] || die "$client has packages of mir-yoke without their marketplace, so they could not come back; take them out there first"; continue; }
    kept "$client" || die "$client has mir-yoke from $source, and that folder is gone, so it could not come back; take it out there first"
    home="$(shell_path "$source")"; home="${home%/*}"
    [ ! -d "$home/.apply.lock" ] || die "$home/.apply.lock: a run of the earlier version works there or was cut off. End that first"
  done
  [ ! -f "$POINTER" ] || cp -p "$POINTER" "$EARLIER/pointer"
  if [ -L "$LINK" ] && [ "$(readlink "$LINK")" != "$CONSOLE" ]; then     # the console of the earlier one
    while IFS= read -r source; do
      case "$(readlink "$LINK")" in "${source%/*}"/*) cp -RP "$LINK" "$EARLIER/link" ;; esac
    done < <(rows market '' | cut -f 4 | sort -u)
  fi
}

take_out() {                                                            # the installation of before leaves both clients; its folder stays
  local client
  for client in claude codex; do empty "$client" || { say "install: a file of a project cannot be kept as it is:$STUCK" >&2; return 1; }; done
  client="$(holders)"
  [ -z "$client" ] || { say "install: plugins of mir-yoke are still in:$client. Close both clients, then run this again" >&2; return 1; }
  rm -f "$POINTER" || return
  [ ! -L "$EARLIER/link" ] || rm -f "$LINK"
}

fetch() {                                                               # <file of the release> <where to>
  if [ -n "$FROM" ]; then cp "$FROM/$1" "$2"
  else curl -q --fail --silent --show-error --location --proto '=https' --proto-redir '=https' -o "$2" "$SOURCE/releases/download/$TAG/$1"; fi ||
    die "no $1 in the release $TAG; nothing was written"
}

# The installer of the console keeps its lock and its approvals in a project. This folder is one that holds nothing else.
account_folder() {                                                      # <folder>; called in a condition, so each step returns its failure
  local text
  mkdir -p "$1"/{config,tasks,scripts,.ai-harness,.codex,.claude/agents} || return
  for text in CLAUDE.md AGENTS.md .codex/config.toml; do : > "$1/$text" || return; done
  for text in config/project-hooks.json .claude/settings.json .codex/hooks.json; do say '{}' > "$1/$text" || return; done
  say '#!/bin/sh' > "$1/scripts/generate_codex_derivatives.sh" || return
  cp "$TREE/config/capability-sources.json" "$1/config/" || return
  say "{\"active_package_digest_acknowledgements\": {\"mir-lifecycle-hooks\": \"$HOOKS\", \"mir-mcp\": \"$SERVER\"}}" \
    > "$1/config/capability-acknowledgements.local.json"
}

# The yes to the plan is the approval of the two packages that run code. This record says what was approved, when and how;
# beside it lies the text of that plan. The console reads the digests in the file of acknowledgements, not here.
approval() {                                                            # <folder> <value of the plan> <commit> <time of the yes>
  cp "$WORK/plan.txt" "$1/config/capability-approval.plan.txt" || return
  cat > "$1/config/capability-approval.local.json" <<RECORD
{
  "schema_version": 1,
  "approval": "The yes to the plan of install.sh approved the two packages that run code, with exactly these bytes.",
  "packages": {"mir-lifecycle-hooks": "$HOOKS", "mir-mcp": "$SERVER"},
  "release": "$TAG",
  "commit": "$3",
  "plan": "$2",
  "plan_text_sha256": "$(digest "$WORK/plan.txt")",
  "given": "$GIVEN",
  "at": "$4"
}
RECORD
}

# 0 the same, 1 not. A comparison that fails is neither of them, so it ends the run.
same() {                                                                # <file> <file>
  local code=0; cmp -s "$1" "$2" || code=$?
  [ "$code" -le 1 ] || die "$1 cannot be compared with $2"
  return "$code"
}

ours() {                                                                # <command>: does the account have it as a release brought it?
  local one
  [ -f "$CLAUDE_HOME/commands/$1" ] || return 1
  for one in "$ROOT/.claude/commands/$1" "$DATA"/backups/*/commands/"$1"; do
    [ ! -f "$one" ] || ! same "$CLAUDE_HOME/commands/$1" "$one" || return 0
  done
  return 1
}

# Whole or not at all: a full disk leaves what was there. A link stays, and the file that it leads to is replaced.
put() {                                                                 # <file of the release> <file or link of the person, or nothing yet>
  local to="$2" next new
  while [ -L "$to" ]; do
    next="$(readlink "$to")" || return
    case "$next" in /*) to="$next" ;; *) to="${to%/*}/$next" ;; esac
  done
  new="$(mktemp "${to%/*}/.mir-yoke.XXXXXX")" || return                  # a new name, so no file of a person has it
  cp "$1" "$new" && if [ -e "$to" ]; then chmod "$(mode "$to")" "$new"; else chmod =rw "$new"; fi && mv -f "$new" "$to" || { rm -f "$new"; return 1; }
}

# The console writes the lock last, and before it everything goes back. So these two files tell whether it finished. After a
# Ctrl-C its status does not: Git Bash waits for the console, but then it can report 130 for one that finished.
finished() {                                                            # <commit> <copy of the account folder of before>
  local lock=.mir/capability-lock.json code=1
  [ "$(field "$CAP/active.json" commit)" = "$1" ] && [ -f "$ROOT/$lock" ] || return 1
  [ ! -f "$2/$lock" ] || { code=0; cmp -s "$ROOT/$lock" "$2/$lock" || code=$?; }
  [ "$code" -le 1 ] || { WORK=''; die "nobody can say whether the installation finished: $ROOT/$lock cannot be compared. What stood in $ROOT before is in $2 ; run this again"; }
  [ "$code" = 1 ]
}

install_release() {
  TAG="$1"; clients; quiet
  local client there='' again='' own='Let MIR_CAPABILITY_HOME name another folder' READER
  [ -z "${MIR_CAPABILITY_HOME:-}" ] || own='Take MIR_CAPABILITY_HOME out of your environment, or let it name another folder'
  if way_back && [ -s "$MARK" ] && [ ! -f "$ROOT/.mir/capability-lock.json" ]; then again=1            # a replacement that was cut off
  elif [ -s "$POINTER" ] && [ "$(recorded)" != "$CAP" ]; then there="this account has an installation in $(cat "$POINTER")"; fi
  if [ ! -d "$ROOT" ] && [ ! -s "$MARK" ]; then                          # what is there is not from this script
    [ ! -e "$CAP/active.json" ] || there="$CAP was installed in another way"
    for client in claude codex; do
      [ -n "$there" ] || ! listed "$client" || there="$client has plugins of mir-yoke that came in another way"
    done
    [ -z "$there" ] || [ -n "$REPLACE" ] || die "$there. Renew it the way it came. Or let this release take its place, with a way back: the same command with --replace shows the plan for that"
    [ -z "$there" ] || [ ! -e "$CAP/active.json" ] || die "$there, and this release needs a folder of its own beside it. $own, then run this again"
  else
    [ -z "$there" ] || die "$there; renew it the way it was made"
  fi
  WORK="$(mktemp -d "${TMPDIR:-/tmp}/mir-yoke.XXXXXX")"; WORK="$(real "$WORK")"
  [ -z "$EXE" ] || WORK="$(cygpath -m "$WORK")"
  local seen="$CAP" now cleared=''; now="$(standing)"
  if cut_off; then alone; seen="$WORK/none" cleared=1; fi

  # 1. The release: one archive, and the file of the same release that names its digest.
  local archive="mir-yoke-$TARGET.tar.gz" named got program native
  fetch SHA256SUMS "$WORK/SHA256SUMS"; fetch "$archive" "$WORK/$archive"
  named="$(awk -v name="$archive" '$2 == name || $2 == "*" name { print $1 }' "$WORK/SHA256SUMS")"; got="$(digest "$WORK/$archive")"
  [ "$got" = "$named" ] || die "$archive is damaged or not of this release (SHA-256 $got, named ${named:-nowhere}); nothing was written"
  tar -xzf - -C "$WORK" < "$WORK/$archive"                               # a `C:` in the name of an archive is a computer for tar
  [ "$(cat "$WORK/release/VERSION")" = "${TAG#v}" ] || die "the archive holds release $(cat "$WORK/release/VERSION"), not $TAG; nothing was written"
  native="$(ls "$WORK/release/native")"; program="$WORK/release/native/$native/mir-$TARGET$EXE"
  "$program" --help >/dev/null || die "the programs of $TAG do not start on this system; nothing was written"
  if [ -n "$EXE" ]; then                                                 # mir-mcp lies in another package
    LINK_IS="at the end of the PATH of this account. These commands are found then: $(cd "$WORK/release/native/$native" && ls | sed "s/-$TARGET.*//" | grep -vx mir-mcp | tr '\n' ' ')"
  fi
  TREE="$WORK/tree"; git -c core.autocrlf=false -c core.longpaths=true clone -q "$WORK/release/source.git" "$TREE"
  # The console asks the published addresses. This record says where their files lie, so that it reads no network.
  # It takes the record only when nobody else may write it, which the umask of Ubuntu allows a group.
  (umask 077; say "{\"schema_version\": 1, \"copies\": {\"$SOURCE.git\": \"$WORK/release/source.git\", \"$SOURCE/releases/download/\": \"$WORK/release/native/\"}}" > "$WORK/record.json")
  export MIR_LOCAL_SOURCE="$WORK/record.json"

  # 2. The plan, made by the console for a folder that goes away again.
  HOOKS="$("$program" capability digest "$TREE/plugins/mir-lifecycle-hooks")"; SERVER="$("$program" capability digest "$TREE/plugins/mir-mcp")"
  account_folder "$WORK/account"
  "$program" capability update --mcp --project-root "$WORK/account" --capability-home "$seen" --json > "$WORK/plan.json" || die "no plan; nothing was written"
  if [ "$(field "$WORK/plan.json" ready_to_apply)" != true ]; then
    say "The console would refuse this:" "$(field "$WORK/plan.json" refusal)$(field "$WORK/plan.json" reason)"
    field "$WORK/plan.json" collisions | sed 's/^/  a skill of the same name: /'
    die "nothing was written"
  fi
  local commit at replaced='' stands=''; commit="$(field "$WORK/plan.json" required_commit)"
  READER="$program"
  [ -z "$there" ] || record "$WORK/earlier"
  [ -z "$again" ] || cp -Rp "$EARLIER" "$WORK/earlier"
  if [ -n "$there$again" ]; then
    stands='a Mir Yoke that came in another way; see below'
    [ -z "$again" ] || stands='a replacement that was cut off; what it takes the place of is below'
    replaced="
This takes the place of what stands there now:
$(EARLIER="$WORK/earlier" earlier_text)
  Its packages and its marketplace leave both clients. Its folder stays, and nothing in it is changed; nor is a project.
  A project goes on with what it has of its own: \`mir init guide <folder>\` says what it needs to follow this release.
  If a step fails or is stopped, that installation comes back. After this its own command refuses, until \`back\` was run.
  Close both clients first. A session of Codex that stays open can refuse every tool call afterwards, and a new one does so
  until you have approved the new hooks in it.
"
  elif way_back; then
    replaced="
\`back\` gives back what stood there before this script:
$(earlier_text)
"
  elif [ -e "$EARLIER" ] && { [ -d "$ROOT" ] || [ -s "$MARK" ]; }; then
    replaced="
What stood there before this script cannot come back, because $EARLIER is not whole.
"
  fi
  cat > "$WORK/plan.txt" <<PLAN
Mir Yoke $TAG for the account $(id -un), $TARGET$PLACE
  now        ${stands:-${now:-not installed}}
  then       $commit
  archive    SHA-256 $got, as the release names it

Both clients get, for every project of this account:
  mir-core, mir-code, mir-content   skills
  mir-lifecycle-hooks               programs that run at the start and the end of a session, with a prompt and before a tool
                                    $HOOKS
  mir-mcp                           a local server with five read-only tools
                                    $SERVER
  Your yes to this plan approves these two packages, which run code, with exactly these bytes.
  The approval is recorded in $ROOT/config/capability-approval.local.json

Written:
  $DATA   packages, programs, the memory of this installer
  $CLAUDE_HOME, $CODEX   by \`claude plugin\` and \`codex plugin\`; and five commands in $CLAUDE_HOME/commands
  $LINK   $LINK_IS
  $POINTER   where the console is
Your instructions, permissions, MCP servers and projects stay. Copies of both settings files come first.
${replaced}Way back: $AGAIN back${EXE:+   (in PowerShell with & in front of it)}
PLAN
  cat "$WORK/plan.txt"
  agree "$got"; at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  claim; [ "$(standing)" = "$now" ] || die "another run changed the installation after this plan was shown. This run changed nothing; run it again for a new plan"
  if [ -n "$there" ]; then
    holds "$WORK/now" > "$WORK/now.rows" && cmp -s "$WORK/now.rows" "$WORK/earlier/rows" || die "the clients hold something else than this plan says. This run changed nothing; run it again for a new plan"
    forget || die "$EARLIER cannot move. Close both clients, then run this again. This run changed nothing"
    mkdir -p "$WORK/earlier/commands"
    for own in "$CLAUDE_HOME"/commands/*.md; do [ ! -f "$own" ] || cp "$own" "$WORK/earlier/commands/"; done
    rm -rf "$DATA/.earlier"; cp -Rp "$WORK/earlier" "$DATA/.earlier"; mv "$DATA/.earlier" "$EARLIER"       # whole at once
  elif [ ! -d "$ROOT" ] && [ ! -s "$MARK" ]; then forget || die "$EARLIER cannot move. Close both clients, then run this again. This run changed nothing"; fi

  # 3. The installation. The console takes everything back when it fails or is stopped before its last file.
  local backup own work rest told old="$WORK/old" stopped='' over='' begun=''
  backup="$DATA/backups/$(date -u +%Y%m%dT%H%M%SZ)"; (umask 077; mkdir -p "$backup")
  for own in "$CLAUDE_HOME/settings.json" "$CODEX/config.toml"; do [ ! -f "$own" ] || cp -p "$own" "$backup/"; done
  [ ! -d "$ROOT/.claude/commands" ] || cp -Rp "$ROOT/.claude/commands" "$backup/"
  trap '' HUP TERM                                                       # a closed window does not cut it off; Ctrl-C takes it back
  [ ! -s "$MARK" ] || begun=1
  say "$CAP" > "$MARK"
  [ -z "$cleared" ] || clear_home
  mkdir -p "$old"; [ ! -d "$ROOT" ] || cp -Rp "$ROOT/." "$old/"
  trap 'stopped=1' INT                                                    # then the folder below goes back, too
  if { [ -z "$there$again" ] || take_out; } && [ -z "$stopped" ] && account_folder "$ROOT" && approval "$ROOT" "$got" "$commit" "$at" && [ -z "$stopped" ]; then
    if "$program" capability update --mcp --apply --project-root "$ROOT" --capability-home "$CAP" --json > "$WORK/done.json"; then over=1
    else
      trap '' INT                                                         # stopped after its last file: there is nothing to take back
      ! finished "$commit" "$old" || { over=1; say "install: the console had written its last file, so nothing is taken back" >&2 || true; }
    fi
  fi
  if [ -z "$over" ]; then
    trap '' INT; work="$WORK" WORK=''                                     # a second Ctrl-C does not cut the way back off,
    rm -rf "$ROOT" && { [ ! -f "$old/.mir/capability-lock.json" ] || mv "$old" "$ROOT"; } ||   # and the only copy stays until it is back
      die "not installed, and $ROOT could not be put back. What stood there before is in $old ; put that folder in its place, then run this again"
    WORK="$work"
    [ ! -d "$ROOT" ] || [ -z "$begun" ] || die "not installed. An update or \`back\` was cut off before this run, so the clients may not hold all of it. Run this again, or: $AGAIN back"
    [ ! -d "$ROOT" ] || { rm -f "$MARK"; die "not installed. What stood before is in force, except for what a line above names; then run this again"; }
    if way_back; then
      [ -z "$(pieces)" ] || (clear_home) || true
      unlink_it; (commands_going; commands_go) || true                   # of an update that was cut off before this run
      rest="$(give_back)" || die "not installed, and of the installation of before this is missing:"$'\n'"$rest"$'\n'"To give it back: $AGAIN back"
      die "not installed. The installation that stood there before \`--replace\` is in force again. To try this release again: the same command with --replace"
    fi
    rest="$(holders)"; told="Nothing of Mir Yoke is installed now, so its guard does not run"
    [ -z "$rest$(pieces)" ] || told="Mir Yoke is not whole now${rest:+ (plugins of it may still be in:$rest)}, so do not count on its guard" cleared=1
    [ -n "$cleared" ] || { rm -f "$MARK"; die "not installed. $told. Run this again"; }
    die "not installed. $told. Run this again, or clear away what is left: $AGAIN back"
  fi
  trap '' INT; rm -f "$MARK" || true                                     # from here nothing goes back; the rest takes a moment
  trap 'leave; say "install: Mir Yoke $TAG is in force in both clients, but its five commands or $LINK are not complete. Run this again: that finishes it" >&2 || true' EXIT
  mkdir -p "$CLAUDE_HOME/commands"
  for own in "$ROOT"/.claude/commands/*.md; do
    named="$CLAUDE_HOME/commands/${own##*/}"
    if [ -L "$named" ] && [ ! -f "$named" ]; then say "kept: $named is a link that leads to no file" || true          # the window can be closed
    elif [ ! -e "$named" ] || ours "${own##*/}"; then put "$own" "$named"
    else say "kept: $named is not from Mir Yoke" || true; fi
  done
  link
  trap - EXIT; leave                                                     # Ctrl-C stays off: what is done is no failure
  say "" "Installed: Mir Yoke $TAG. Now open a new session in each client, look at the hooks that it shows, and trust them there."
  found
  say "Your own global settings: $AGAIN profile <folder>. A project: mir init guide <folder>"
}

apply_profile() {
  [ -x "$CONSOLE" ] || die "install a release first"
  [ $# -gt 0 ] || die "name the profile folder"
  local plan code=0; [ -z "$TRIAL" ] || set -- "$@" --home "$HOME"
  plan="$("$CONSOLE" init account plan "$@")" || code=$?
  say "$plan"; [ "$code" = 0 ] || [ "$code" = 3 ] || exit "$code"
  plan="$(say "$plan" | sed -n 's/^plan: //p')"; agree "$plan"
  "$CONSOLE" init account apply "$@" --plan "$plan"
}

GOING=()                                                                # the commands that the account still has as a release brought them
commands_going() { local name; for name in "$CLAUDE_HOME"/commands/*.md; do ! ours "${name##*/}" || GOING+=("$name"); done; }
commands_go() {                                                         # one that stood there before `--replace` comes back as it was
  local name was
  for name in ${GOING[@]+"${GOING[@]}"}; do
    was="$EARLIER/commands/${name##*/}"
    if [ -f "$was" ] && way_back; then put "$was" "$name"; else rm "$name"; fi
  done
}

take_away() {
  quiet
  [ -d "$ROOT" ] || [ -s "$MARK" ] || die "no installation of this script in $DATA"
  command -v cmp >/dev/null || die "missing on this computer: cmp (package diffutils); nothing was removed"
  alone
  local client commit now; now="$(standing)"; commit="$(field "$CAP/active.json" commit)"; commit="${commit:-cut-off}"
  cat <<PLAN
Take Mir Yoke ($commit) away from the account $(id -un):
  the five plugins and their marketplace, from both clients
  the unchanged commands in $CLAUDE_HOME/commands, $LINK and $POINTER
  $CAP and $ROOT
What stays: copies of your settings files and of earlier commands in $DATA/backups, and each project with its files. Its Mir hooks no longer run.
PLAN
  local returns=''
  if way_back; then
    for client in claude codex; do
      if [ -z "$(source_of "$client")" ]; then continue; elif kept "$client"; then returns=1; else GONE="$GONE $client"; fi
    done
    [ -n "$GONE" ] || returns=1
    if [ -n "$returns" ]; then say "What comes back in its place:"; else say "What stood there before cannot come back, because its folder is gone:"; fi
    earlier_text
    [ -z "$returns" ] || for client in $GONE; do say "  But nothing comes back in $client, because its folder is gone."; done
  elif [ -e "$EARLIER" ]; then say "What stood there before cannot come back, because $EARLIER is not whole."; fi
  [ ! -f "$HOME/.local/state/mir/account-profile/receipt.json" ] || say "The settings of a profile stay, too. To take them back, do that first: mir init account restore"
  agree "$commit"; claim
  [ "$(standing)" = "$now" ] || die "another run changed the installation after this plan was shown. This run changed nothing; run it again for a new plan"
  for client in claude codex; do
    command -v "$client" >/dev/null || die "$client is missing, so its plugins cannot leave; nothing was removed"
  done
  commands_going                                                         # a comparison that fails ends the run here, before the first change
  say "$CAP" > "$MARK"                                                   # so a second run finds the packages, whatever is gone by then
  for client in claude codex; do
    empty "$client" || die "a file of a project cannot be kept as it is:$STUCK"$'\n'"Run this again"
    ! listed "$client" || die "$client still lists a plugin of mir-yoke; remove it there and run this again"
    ! marketed "$client" || die "$client still has the marketplace mir-yoke; remove it there and run this again"
  done
  commands_go
  clear_home
  unlink_it
  [ ! -f "$POINTER" ] || [ "$(recorded)" != "$CAP" ] || rm "$POINTER"
  if [ -n "$returns" ]; then
    now="$(give_back)" || die "taken away, but of the installation of before this is missing:"$'\n'"$now"$'\n'"Run this again: that tries it again"
    say "" "Taken away. What stood there before is in force again. Open a new session in each client."; return
  fi
  rm -f "$MARK"; forget || true
  say "" "Taken away."
}

case "$VERB" in
  v[0-9]*) install_release "$VERB" ;;
  profile) apply_profile "${WORDS[@]:1}" ;;
  back) take_away ;;
  *) sed -n "2,$((12 + ${#EXE} / 4))p" "$0" | cut -c3-; exit 2 ;;
esac
