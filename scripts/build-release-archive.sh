#!/bin/bash
# Makes the files that scripts/install-account.sh downloads: one archive for each target, install.sh, and SHA256SUMS over them.
#
#   scripts/build-release-archive.sh <commit> <native files> <out> [target...]
#
# <commit>        the commit of the version tag. Its lock pins the programs.
# <native files>  a folder with the published files of the native prerelease, <program>-<target>
# [target...]     without one: each target whose console the lock pins to the prerelease of its own source commit
# An archive holds VERSION, source.git (that one commit) and the programs of its target, each one equal to its pin.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
[ $# -ge 3 ] || { sed -n '2,9p' "scripts/${0##*/}" | cut -c3-; exit 2; }
commit="$(git rev-parse --verify "$1^{commit}")"; files="$(cd "$2" && pwd)"; mkdir -p "$3"; out="$(cd "$3" && pwd)"; shift 3
root="$(git rev-parse --show-toplevel)"                                    # Git for Windows takes C:/a here, and no /c/a
pick() { jq -r "$@" | tr -d '\r'; }                                         # the jq of Windows writes CR LF
digest() { if command -v shasum >/dev/null; then shasum -a 256 "$@"; else sha256sum "$@"; fi; }
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
git show "$commit:.mir/capability-lock.json" > "$work/lock.json"
[ $# -gt 0 ] || set -- $(pick '"/native-\(.source.commit[:12])/" as $native | .native_artifacts.mir.targets | to_entries[]
  | select(.value.url | contains($native)) | .key' "$work/lock.json")
[ $# -gt 0 ] || { echo "the lock of $commit pins no console to the prerelease of its source commit" >&2; exit 1; }
for target in "$@"; do
  case "$target" in *-windows-*) exe=.exe ;; *) exe='' ;; esac
  release="$work/release"; rm -rf "$release"; mkdir -p "$release/native"
  git show "$commit:VERSION" > "$release/VERSION"
  git init -q --bare "$release/source.git"
  git -C "$release/source.git" fetch -q --no-tags --depth=1 "file:///${root#/}" "$commit:refs/heads/main"
  git -C "$release/source.git" symbolic-ref HEAD refs/heads/main
  rm -rf "$release/source.git/hooks" "$release/source.git/FETCH_HEAD"        # it names a path of this computer
  pick --arg t "$target" '.native_artifacts[].targets[$t] | select(.) | "\(.sha256) \(.url)"' "$work/lock.json" > "$work/pins"
  while read -r pin url; do
    name="${url##*/}"; tag="${url%/*}"; tag="${tag##*/}"; mkdir -p "$release/native/$tag"
    cp "$files/$name" "$release/native/$tag/$name"; chmod 755 "$release/native/$tag/$name"      # a download has no such mode
    [ "$(digest "$release/native/$tag/$name" | cut -c1-64)" = "$pin" ] || { echo "$name is not the pinned file" >&2; exit 1; }
  done < "$work/pins"
  # The programs of a release come from one prerelease, and the console is one of them.
  [ "$(find "$release/native" -name "mir-$target$exe" | wc -l)" -eq 1 ] && [ "$(find "$release/native" -mindepth 1 -maxdepth 1 | wc -l)" -eq 1 ] ||
    { echo "the lock of $commit does not pin one whole release for $target" >&2; exit 1; }
  # Without what a Mac adds: a file `._<name>` beside each one, which breaks source.git elsewhere, and attributes that other systems name.
  COPYFILE_DISABLE=1 tar --no-xattrs -czf "$out/mir-yoke-$target.tar.gz" -C "$work" release
done
git show "$commit:scripts/install-account.sh" | sed "s/^RELEASE=''/RELEASE='v$(git show "$commit:VERSION")'/" > "$out/install.sh"
(cd "$out" && digest install.sh mir-yoke-*.tar.gz > SHA256SUMS)
cat "$out/SHA256SUMS"
