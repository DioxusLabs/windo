#!/bin/sh
# Usage: start-rebase.sh <new base> [extra git-rebase(1) arguments ...]
# Equivalent to git rebase --onto <new base> <last old upstream commit>.
set -eu

# Usage: find_commit <subject> [<revision range>]
# Prints the one commit with this subject.
find_commit() {
    commits=$(git log --pretty=%H --grep="^$1$" ${2:+"$2"})
    if [ -z "$commits" ] || [ "$(printf '%s\n' "$commits" | wc -l)" -ne 1 ]; then
        >&2 echo "error: expected exactly one commit named '$1'"
        exit 1
    fi
    printf '%s\n' "$commits"
}

new_base=$1; shift
first_commit=$(find_commit "fork: windo fork start")
old_base=$first_commit~

git rebase --onto "$new_base" "$old_base" "$@"
