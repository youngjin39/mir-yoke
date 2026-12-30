#!/bin/sh
# Resolve the account-managed console without using the invoking process's HOME.

refuse() {
    printf '%s\n' 'mir: account console unavailable; sync Mir capabilities for this account' >&2
    exit 127
}

account_home() {
    case $(command -p uname -s) in
        Darwin)
            entry=$(command -p id -P) || return 1
            field=9
            ;;
        Linux)
            uid=$(command -p id -u) || return 1
            entry=$(command -p getent passwd "$uid") || return 1
            field=6
            ;;
        MINGW* | MSYS*)
            # Git Bash. Windows itself names the folder: HOME and USERPROFILE can be another one.
            command -p cygpath -u -F 40
            return
            ;;
        *) return 1 ;;
    esac
    printf '%s\n' "$entry" | command -p cut -s -d : -f "$field"
}

valid_home() (
    LC_ALL=C
    export LC_ALL
    [ "${#1}" -le 2047 ] || return 1
    clean=$(printf '%s' "$1" | command -p tr -d '[:cntrl:]') || return 1
    [ "$clean" = "$1" ]
)

# Git Bash names C:\a as /c/a. Only the full path of a drive counts, as for the console itself.
drive_path() {
    case $1 in [A-Za-z]:\\?*) ;; *) return 1 ;; esac
    case ${1#??}\\ in *[/:*?\"\<\>\|]* | *\\\\* | *\\.\\* | *\\..\\*) return 1 ;; esac
    command -p cygpath -u "$1"
}

real_directory() {
    case $1 in /*) ;; *) return 1 ;; esac
    case $1/ in *//*|*/./*|*/../*) return 1 ;; esac
    remainder=${1#/}
    directory=
    while [ -n "$remainder" ]; do
        directory=$directory/${remainder%%/*}
        [ -d "$directory" ] && [ ! -L "$directory" ] || return 1
        case $remainder in
            */*) remainder=${remainder#*/} ;;
            *) break ;;
        esac
    done
}

resolve_console() {
    capability_home=${MIR_CAPABILITY_HOME-}
    if [ -z "$capability_home" ]; then
        account=$(account_home) || return 1
        case $account in /*) ;; *) return 1 ;; esac
        valid_home "$account" || return 1
        record=$account/.local/state/mir/capability-home
        real_directory "${record%/*}" && [ -f "$record" ] && [ ! -L "$record" ] || return 1
        IFS= read -r capability_home < "$record" || return 1
        # Compare raw bytes because read can discard NUL on some shells.
        printf '%s\n' "$capability_home" | command -p cmp -s "$record" - || return 1
    fi
    valid_home "$capability_home" || return 1
    program=mir
    case $(command -p uname -s) in
        MINGW* | MSYS*)
            capability_home=$(drive_path "$capability_home") || return 1
            program=mir.exe
            ;;
    esac
    case $capability_home in /*) ;; *) return 1 ;; esac
    bin=$capability_home/active/plugins/mir-lifecycle-hooks/bin
    real_directory "$bin" || return 1
    console=$bin/$program
    [ -f "$console" ] && [ -x "$console" ] && [ ! -L "$console" ]
}

resolve_console 2>/dev/null || refuse
exec "$console" "$@"
