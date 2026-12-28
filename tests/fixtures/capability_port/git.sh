#!/bin/sh
# Logs one Git call of a recorded capability case and hands it to the real Git. An address that no
# local copy stands for is refused here: a recording never asks the network.
{ printf 'git\t%s' "$(pwd -P)"; for arg; do printf '\t%s' "$arg"; done; printf '\n'; } \
  >> "$MIR_CASE_ROOT/calls.log"
case "$1:$*" in
  remote:*) ;;
  *https://*) echo "a recorded case asked the network: git $*" >&2; exit 97 ;;
esac
exec "$MIR_CASE_GIT" "$@"
