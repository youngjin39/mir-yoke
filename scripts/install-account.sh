#!/bin/bash
# Mir Yoke for one account of a Mac or a Linux system: skills, hooks, a server with read-only tools, and the console `mir`, for Claude Code and Codex.
#
#   bash install.sh                     show the plan, ask, install the release that this file belongs to
#   bash install.sh v1.2.3              the same with another release, newer or older
#   bash install.sh profile <folder>    then: the owner's own global settings, with the options of `mir init account`
#   bash install.sh back                take the installation away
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

FROM='' AGREED='' TRIAL='' WORDS=()
while [ $# -gt 0 ]; do
  case "$1" in
    --from) FROM="${2:?--from needs a folder}"; shift 2 ;;
    --agreed) AGREED="${2:?--agreed needs a value}"; shift 2 ;;
    --trial) TRIAL=1; shift ;;
    *) WORDS+=("$1"); shift ;;
  esac
done
VERB="${WORDS[0]:-$RELEASE}"

case "$(uname -m)" in arm64 | aarch64) TARGET=aarch64 ;; x86_64) TARGET=x86_64 ;; *) die "there are no programs for $(uname -m)" ;; esac
who() { tr '\0' ' ' < "/proc/$1/cmdline"; }                              # the command of a process, or nothing
case "$(uname -s)" in
  Darwin) TARGET="$TARGET-apple-darwin"; digest() { shasum -a 256 "$1" | cut -c1-64; }; mode() { stat -f %Lp "$1"; }
    who() { LC_ALL=C ps -ww -o args= -p "$1"; } ;;
  Linux) TARGET="$TARGET-unknown-linux-gnu"; digest() { sha256sum "$1" | cut -c1-64; }; mode() { stat -c %a "$1"; } ;;
  MINGW* | MSYS*) TARGET=x86_64-pc-windows-msvc; digest() { sha256sum "$1" | cut -c1-64; }; mode() { stat -c %a "$1"; } ;;   # arm64 runs them, too
  *) die "this way is for macOS, Linux and Windows; see docs/operations/new-machine-setup.md" ;;
esac
EXE='' SAME=-xF
PLACE="${WSL_DISTRO_NAME:+ in WSL ($WSL_DISTRO_NAME), home ${HOME:-}}"  # for the plan, where a person can mistake one system for another
# A folder as the console names it, also one that is gone.
real() { (cd "$1" 2>/dev/null && pwd -P) || say "$(cd "${1%/*}" && pwd -P)/${1##*/}"; }
recorded() { cat "$POINTER"; }
if [ "$TARGET" = x86_64-pc-windows-msvc ]; then
  # Every program of Windows takes C:/a. The clients and the console know the home as USERPROFILE; the HOME of Git Bash can be another one.
  export LC_ALL=C.UTF-8 HOME; HOME="$(cygpath -ml "${USERPROFILE:?}")"
  EXE=.exe SAME=-ixF PLACE=" on Windows, home $HOME"
  real() { cygpath -wl "$1"; }
  recorded() { cygpath -m "$(cat "$POINTER")"; }
  find() { /usr/bin/find "$@"; }                                        # Windows has another program of this name
  # The policy for scripts concerns files, not such a command.
  powershell() { powershell.exe -NoProfile -NonInteractive -Command "$1" </dev/null; }
  asked="[Environment]::GetFolderPath('UserProfile') -eq \$env:USERPROFILE.Replace('/', '\\').TrimEnd('\\')" own=0
  powershell "if ($asked) { exit 4 } else { exit 3 }" || own=$?
  case "$own$TRIAL" in
    3) die "USERPROFILE is $HOME, but the home of this account is another one" ;;
    41) die "a trial needs a USERPROFILE of its own; $HOME is the home of this account" ;;
  esac
else
  : "${HOME:?}"
  eval "ACCOUNT_HOME=~$(id -un)"
  [ -n "$TRIAL" ] || [ "$HOME" -ef "$ACCOUNT_HOME" ] || die "HOME is $HOME, but the home of this account is $ACCOUNT_HOME"
fi

DATA="$HOME/.local/share/mir-yoke"
ROOT="$DATA/account"                                                    # the folder that the installer of the console works for
LINK="$HOME/.local/bin/mir"
POINTER="$HOME/.local/state/mir/capability-home"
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

listed() {                                                              # <client>: does it hold a plugin of mir-yoke?
  local rows; rows="$("$1" plugin list --json </dev/null)" || die "$1 does not list its plugins; nothing more was changed"
  case "$rows" in *@mir-yoke*) return 0 ;; *) return 1 ;; esac
}

holders() {                                                             # the clients that hold a plugin of mir-yoke or do not say it
  local client rows
  for client in claude codex; do
    rows="$("$client" plugin list --json </dev/null 2>/dev/null)" || rows=@mir-yoke
    case "$rows" in *@mir-yoke*) printf ' %s' "$client" ;; esac
  done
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
  [ ! -s "$POINTER" ] || [ "$(recorded)" = "$CAP" ] || die "this account has an installation in $(cat "$POINTER"); renew it the way it was made"
  local client
  if [ ! -d "$ROOT" ] && [ ! -s "$MARK" ]; then                          # what is there is not from this script
    [ ! -e "$CAP/active.json" ] || die "$CAP was installed in another way; renew it that way"
    for client in claude codex; do
      ! listed "$client" || die "$client has plugins of mir-yoke that came in another way; renew them that way, or take them out there first"
    done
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
  local commit at; commit="$(field "$WORK/plan.json" required_commit)"
  cat > "$WORK/plan.txt" <<PLAN
Mir Yoke $TAG for the account $(id -un), $TARGET$PLACE
  now        ${now:-not installed}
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
Way back: bash $0 back
PLAN
  cat "$WORK/plan.txt"
  agree "$got"; at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  claim; [ "$(standing)" = "$now" ] || die "another run changed the installation after this plan was shown. This run changed nothing; run it again for a new plan"

  # 3. The installation. The console takes everything back when it fails or is stopped before its last file.
  local backup own work rest told old="$WORK/old" stopped='' over=''
  backup="$DATA/backups/$(date -u +%Y%m%dT%H%M%SZ)"; (umask 077; mkdir -p "$backup")
  for own in "$CLAUDE_HOME/settings.json" "$CODEX/config.toml"; do [ ! -f "$own" ] || cp -p "$own" "$backup/"; done
  [ ! -d "$ROOT/.claude/commands" ] || cp -Rp "$ROOT/.claude/commands" "$backup/"
  trap '' HUP TERM                                                       # a closed window does not cut it off; Ctrl-C takes it back
  say "$CAP" > "$MARK"
  [ -z "$cleared" ] || clear_home
  mkdir -p "$old"; [ ! -d "$ROOT" ] || cp -Rp "$ROOT/." "$old/"
  trap 'stopped=1' INT                                                    # then the folder below goes back, too
  if account_folder "$ROOT" && approval "$ROOT" "$got" "$commit" "$at" && [ -z "$stopped" ]; then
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
    [ ! -d "$ROOT" ] || { rm -f "$MARK"; die "not installed. What stood before is in force, except for what a line above names; then run this again"; }
    rest="$(holders)"; told="Nothing of Mir Yoke is installed now, so its guard does not run"
    [ -z "$rest$(pieces)" ] || told="Mir Yoke is not whole now${rest:+ (plugins of it may still be in:$rest)}, so do not count on its guard" cleared=1
    [ -n "$cleared" ] || { rm -f "$MARK"; die "not installed. $told. Run this again"; }
    die "not installed. $told. Run this again, or clear away what is left: bash $0 back"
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
  say "Your own global settings: bash $0 profile <folder>. A project: mir init guide <folder>"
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

take_away() {
  quiet
  [ -d "$ROOT" ] || [ -s "$MARK" ] || die "no installation of this script in $DATA"
  command -v cmp >/dev/null || die "missing on this computer: cmp (package diffutils); nothing was removed"
  alone
  local name client commit now; now="$(standing)"; commit="$(field "$CAP/active.json" commit)"; commit="${commit:-cut-off}"
  cat <<PLAN
Take Mir Yoke ($commit) away from the account $(id -un):
  the five plugins and their marketplace, from both clients
  the unchanged commands in $CLAUDE_HOME/commands, $LINK and $POINTER
  $CAP and $ROOT
What stays: copies of your settings files and of earlier commands in $DATA/backups, and each project with its files. Its Mir hooks no longer run.
PLAN
  [ ! -f "$HOME/.local/state/mir/account-profile/receipt.json" ] || say "The settings of a profile stay, too. To take them back, do that first: mir init account restore"
  agree "$commit"; claim
  [ "$(standing)" = "$now" ] || die "another run changed the installation after this plan was shown. This run changed nothing; run it again for a new plan"
  for client in claude codex; do
    command -v "$client" >/dev/null || die "$client is missing, so its plugins cannot leave; nothing was removed"
  done
  local gone=()
  for name in "$CLAUDE_HOME"/commands/*.md; do ! ours "${name##*/}" || gone+=("$name"); done
  say "$CAP" > "$MARK"                                                   # so a second run finds the packages, whatever is gone by then
  for client in claude codex; do
    for name in "${PLUGINS[@]}"; do
      if [ "$client" = claude ]; then claude plugin uninstall "$name@mir-yoke" --scope user; else codex plugin remove "$name@mir-yoke" --json; fi
    done >/dev/null 2>&1 </dev/null || true
    if [ "$client" = claude ]; then claude plugin marketplace remove mir-yoke --scope user; else codex plugin marketplace remove mir-yoke --json; fi >/dev/null 2>&1 </dev/null || true
    ! listed "$client" || die "$client still lists a plugin of mir-yoke; remove it there and run this again"
  done
  [ "${#gone[@]}" = 0 ] || rm "${gone[@]}"
  clear_home
  unlink_it
  [ ! -f "$POINTER" ] || [ "$(recorded)" != "$CAP" ] || rm "$POINTER"
  rm "$MARK"
  say "" "Taken away."
}

case "$VERB" in
  v[0-9]*) install_release "$VERB" ;;
  profile) apply_profile "${WORDS[@]:1}" ;;
  back) take_away ;;
  *) sed -n "2,$((11 + ${#EXE} / 4))p" "$0" | cut -c3-; exit 2 ;;
esac
