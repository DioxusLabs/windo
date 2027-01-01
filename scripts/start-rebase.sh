#!/bin/sh
# Usage: start-rebase.sh <new base> [extra git-rebase(1) arguments ...]
# Equivalent to git rebase -i --onto <new base> <last old upstream commit>, except that instead of
# picking the `fork: rename winit to windo` commit, it generates that commit again with rename.sh.
# Without -i, the todo list isn't opened in your editor.
set -eu

rename_subject='fork: rename winit to windo'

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

# Run by git as the sequence editor, see below.
if [ -n "${START_REBASE_EDITOR+x}" ]; then
    todo=$1
    sed "s/^pick $RENAME_COMMIT[0-9a-f]* .*/exec .\/scripts\/rename.sh \&\& git commit -m '$rename_subject'/" \
        "$todo" > "$todo.new"
    mv "$todo.new" "$todo"
    if [ -z "$START_REBASE_EDITOR" ]; then
        exit
    fi
    # Git runs editors with the shell in the same way.
    exec sh -c "$START_REBASE_EDITOR \"\$@\"" "$START_REBASE_EDITOR" "$todo"
fi

new_base=$1; shift
first_commit=$(find_commit "fork: windo fork start")
old_base=$first_commit~
rename_commit=$(find_commit "$rename_subject" "$old_base..")

editor=
for arg; do
    case $arg in
    -i | --interactive) editor=$(git var GIT_SEQUENCE_EDITOR) ;;
    esac
done

START_REBASE_EDITOR=$editor \
    RENAME_COMMIT=$(printf '%s' "$rename_commit" | cut -c1-7) \
    GIT_SEQUENCE_EDITOR="'$(cd -- "$(dirname -- "$0")" && pwd)/$(basename -- "$0")'" \
    git rebase -i --onto "$new_base" "$old_base" "$@"
