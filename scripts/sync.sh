#!/bin/sh
# Usage: sync.sh
# Points the local `upstream` branch at winit's latest `master`, minus the paths we filter out.
set -eu

cd -- "$(git rev-parse --show-toplevel)"
root=$(pwd)
worktree=$root/_filtered
export PATH="$root/_cache:$PATH"

step() {
    >&2 printf '* %s\n' "$*"
}

cleanup() {
    git worktree remove --force "$worktree" 2> /dev/null || true
    git branch -qD _filtered 2> /dev/null || true
}

# Filtering truncated history would change every commit hash.
if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
    >&2 echo 'error: this is a shallow clone, run `git fetch --unshallow` first'
    exit 1
fi

step Downloading git-filter-repo if needed
if ! git filter-repo --version > /dev/null 2>&1; then
    mkdir -p _cache
    curl -fsSL -o _cache/git-filter-repo https://raw.githubusercontent.com/newren/git-filter-repo/v2.38.0/git-filter-repo
    chmod +x _cache/git-filter-repo
    git filter-repo --version > /dev/null
fi

step Adding winit remote if needed
if ! git remote get-url winit > /dev/null 2>&1; then
    git remote add --no-tags -t master winit https://github.com/rust-windowing/winit
fi

step Fetching winit
git fetch --no-tags winit +refs/heads/master:refs/remotes/winit/master

step Filtering winit
# git filter-repo rewrites a branch in place and then runs `git reset --hard`, so give it a
# temporary branch and worktree. `--refs` stops it from touching any other refs in this repository.
cleanup
trap cleanup EXIT
git worktree add --quiet --no-track -b _filtered "$worktree" refs/remotes/winit/master
# Winit's workflows are filtered out so that they can't run here, and because GITHUB_TOKEN isn't
# allowed to push changes to them. The root README is filtered out because we have our own.
(cd "$worktree" && git filter-repo --force --refs refs/heads/_filtered \
    --invert-paths --path .github/workflows --path README.md)

step Updating upstream branch
git branch --no-track -f upstream _filtered
