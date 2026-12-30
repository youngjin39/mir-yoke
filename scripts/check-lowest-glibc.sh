#!/bin/bash
# bash scripts/check-lowest-glibc.sh <limit> <number> <program>...
# Ends with 0 when there are <number> Linux programs, each names the glibc that it needs, and none needs more than <limit>.
# A measurement that measures nothing is a failure: no program, one too few, or one without a version.
set -euo pipefail
die() { printf 'check-lowest-glibc: %s\n' "$*" >&2; exit 1; }
[ $# -ge 2 ] || die "a limit, a number and the programs are needed"
limit="$1" number="$2"; shift 2
[ $# = "$number" ] || die "$# programs, not $number"
for program in "$@"; do
  [ -f "$program" ] || die "there is no $program"
  symbols="$(objdump -T "$program")" || die "objdump does not read $program"
  needed="$(printf '%s\n' "$symbols" | sed -n 's/.*GLIBC_\([0-9][0-9.]*\).*/\1/p' | sort -V | tail -1)"
  [ -n "$needed" ] || die "$program names no glibc"
  printf '%s %s\n' "$needed" "${program##*/}"
  [ "$(printf '%s\n' "$needed" "$limit" | sort -V | tail -1)" = "$limit" ] || die "$program needs glibc $needed, more than $limit"
done
