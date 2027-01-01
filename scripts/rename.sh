#!/bin/sh
# Usage: rename.sh
# Renames winit to windo: crates and their directories, comments, docs and strings. Also deletes
# dpi, in favour of the version on crates.io, and sets windo's version, including in examples of
# depending on it. Stages the result. Running it again on renamed code changes nothing.
#
# Type names and `WINIT_*` environment variables keep winit's naming. So do links to winit's
# repository, and the files listed in `files` below.
set -eu

# Windo's version, instead of winit's. See SYNCING.md for how to change it.
version=0.1.0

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

step Using dpi from crates.io
# So that windo's dpi types are the same as those of other crates.
if [ -d dpi ]; then
    git rm -rq dpi
fi
perl -pi -e '
    s/^(members = \[.*)"dpi", */$1/;
    s/, *path = "dpi"// if /^dpi = \{/;
' Cargo.toml
if grep -q '"dpi"' Cargo.toml; then
    >&2 echo 'error: dpi is in Cargo.toml in a way that rename.sh does not expect'
    exit 1
fi

step Setting the version to "$version"
# The version of the workspace, and the exact versions that the crates require of each other.
perl -pi -e '
    $package = /^\[workspace\.package\]$/ if /^\[/;
    s/^version = "[^"]*"$/version = "'"$version"'"/ if $package;
    s/^(win(?:it|do)(?:-\w+)? = \{ version = )"=[^"]*"/$1"='"$version"'"/;
' Cargo.toml
if grep -E '^version = |^win(it|do)(-[a-z0-9]+)? = \{ version = ' Cargo.toml |
    grep -qvF -e "\"$version\"" -e "\"=$version\""; then
    >&2 echo 'error: the versions in Cargo.toml are in a form that rename.sh does not expect'
    exit 1
fi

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
files | xargs python3 scripts/rename.py "$crates"

step Setting the version in examples of depending on windo
# The pattern allows for a doc comment wrapping after `version =`.
git grep -lE 'windo = \{ version =' -- '*.rs' '*.md' | while read -r file; do
    VERSION=$version perl -0pi -e \
        's#windo = \{ version =(\s*(?://[!/]\s*)?)"[^"]*"#windo = { version =$1"$ENV{VERSION}"#g' \
        "$file"
done

step Formatting
cargo +nightly fmt --all

git add --update
