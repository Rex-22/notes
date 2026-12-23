#!/bin/sh
# Prints the section of the changelog about a version. Fails if there is none, or if the version
# does not match Cargo.toml.
# Usage: scripts/release-notes.sh <version>
set -eu

if ! grep -qxF "version = \"$1\"" Cargo.toml; then
    echo "Cargo.toml does not have version $1" >&2
    exit 1
fi
notes=$(awk -v heading="## [$1]" '
    index($0, "## [") == 1 || /^\[[^]]*\]: / { found = index($0, heading) == 1; next }
    found
' CHANGELOG.md | sed '/./,$!d')
if [ -z "$notes" ]; then
    echo "CHANGELOG.md has nothing about version $1" >&2
    exit 1
fi
printf '%s\n' "$notes"
