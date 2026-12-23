#!/bin/sh
# Applies the commit hooks to commits that already exist, for people who have not enabled them.
# Usage: scripts/check-commits.sh <revision range>
set -eu

message=$(mktemp)
trap 'rm -f "$message"' EXIT
failed=0
for commit in $(git rev-list --no-merges "$1"); do
    git log -1 --format=%B "$commit" >"$message"
    if ! sh .githooks/commit-msg "$message"; then
        git log -1 --format='  in %h %s' "$commit" >&2
        failed=1
    fi
    if [ "$(git log -1 --format=%ae "$commit")" != rubenb364@gmail.com ]; then
        git log -1 --format='Wrong author <%ae> in %h %s' "$commit" >&2
        failed=1
    fi
done
exit $failed
