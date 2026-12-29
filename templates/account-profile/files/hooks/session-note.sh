#!/bin/sh
# Says at the start of a session how much has changed in the work tree.
changed=$(git status --porcelain 2>/dev/null | wc -l) || exit 0
printf 'Changed files in this work tree: %s\n' "$((changed))"
