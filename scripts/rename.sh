#!/bin/sh
# Usage: rename.sh
# Renames winit to windo: crates and their directories, comments, docs and strings. Stages the
# result. Running it again on renamed code changes nothing.
#
# Type names and `WINIT_*` environment variables keep winit's naming. So do links to winit's
# repository, and the files listed in `files` below.
set -eu

cd -- "$(git rev-parse --show-toplevel)"

if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
    >&2 echo 'error: commit or stash your changes first'
    exit 1
fi

step() {
    >&2 printf '* %s\n' "$*"
}

files() {
    # `:(exclude)README.md` only matches the one at the root, the others are symlinks to it.
    git grep -lIi winit -- . \
        ':(exclude)*/changelog/*' \
        ':(exclude)HALL_OF_CHAMPIONS.md' \
        ':(exclude)README.md' \
        ':(exclude)SYNCING.md' \
        ':(exclude)scripts' \
        ':(exclude).github/workflows/sync-upstream.yml' |
        while read -r file; do
            [ -L "$file" ] || printf '%s\n' "$file"
        done
}

step Moving directories
# One file at a time, since the new directory may already exist.
git ls-files 'winit/*' 'winit-*/*' | while read -r old; do
    new=windo${old#winit}
    mkdir -p "$(dirname "$new")"
    git mv "$old" "$new"
done
for dir in winit winit-*; do
    [ ! -d "$dir" ] || find "$dir" -type d -empty -delete
done
if [ "$(readlink examples)" = winit/examples ]; then
    ln -sfn windo/examples examples
fi

step Renaming in files
crates=$(git ls-files 'windo-*/Cargo.toml' | sed 's|^windo-||; s|/.*||' | paste -sd '|' -)
files | CRATES=$crates xargs perl -0777 -pi scripts/rename.pl

step Formatting
cargo +nightly fmt --all

git add --update
