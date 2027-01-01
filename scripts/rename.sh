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
files | CRATES=$crates xargs perl -0777 -pi -e '
    BEGIN {
        $crates = qr/$ENV{CRATES}/;
        $upstream = qr{
            (?:github|raw\.githubusercontent)\.com/rust-windowing/winit\b[^\s)>"]*
            | rust-windowing\.github\.io/winit\b[^\s)>"]*
            | The\ winit\ contributors
        }x;
    }

    # Paths to crates, which are the only thing to rename in code.
    sub code {
        my ($s) = @_;
        $s =~ s/\bwinit(?=::|_(?:$crates)\b)/windo/g;
        return $s;
    }

    sub text {
        my ($s) = @_;
        $s =~ s{($upstream)|rust-windowing/winit\b}{$1 // "DioxusLabs/windo"}ge;
        $s = code($s);
        $s =~ s/\bwinits\b/windo\x27s/g;
        $s =~ s{($upstream)|\b([Ww])init\b}{$1 // "$2indo"}ge;
        return $s;
    }

    # Strings also have names like `WinitView` (Objective-C classes) and `--__winit_safe_area`.
    sub string {
        my $s = text(@_);
        $s =~ s{($upstream)|([Ww])init}{$1 // "$2indo"}ge;
        return $s;
    }

    if ($ARGV =~ /\.rs$/) {
        s{
            (?<comment> //[^\n]* | /\*.*?\*/ )
            | (?<string> \br(?<hashes>\#*)".*?"\g{hashes} | "(?:[^"\\]|\\.)*" )
            | (?<char> \x27(?:[^\x27\\\n]|\\[^\n])\x27 )
            | (?<code> (?:(?!//|/\*|"|\x27|\br\#*").)+ | . )
        }{
            defined $+{comment} ? text($+{comment})
                : defined $+{string} ? string($+{string})
                : defined $+{char} ? $+{char}
                : code($+{code})
        }gsex;
    } elsif ($ARGV eq "CHANGELOG.md") {
        # Only the links to our changelog, not past releases.
        s{^(\[[^\]]+\]: )(.*)$}{$1 . text($2)}gme;
    } else {
        # These point to our own repository.
        s{^(repository = "https://github\.com/)rust-windowing/winit"}{$1DioxusLabs/windo"}gm;
        s{rust-windowing/winit/blob/master/FEATURES\.md}{DioxusLabs/windo/blob/main/FEATURES.md}g;
        $_ = text($_);
    }
'

step Formatting
cargo +nightly fmt --all

git add --update
