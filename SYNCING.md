# Syncing

This file documents the process of syncing this repository with upstream
[winit](https://github.com/rust-windowing/winit).

- `upstream` is winit's `master` with `.github/workflows` filtered out of its
  history. Its commit hashes therefore differ from winit's.
- `main` is our own commits, rebased on top of `upstream`.

## Syncing `upstream` with winit

The `Sync upstream with winit` workflow does this daily. To do it by hand:

```sh
$ ./scripts/sync.sh
$ git push -f origin upstream
```

`sync.sh` fetches winit into a remote named `winit` (adding it if needed),
filters it in a temporary git worktree, and points your local `upstream` branch
at the result. Your current checkout isn't touched, but `upstream` must not be
checked out.

Changes to winit's workflows are filtered out, so port any that we want to
`main` by hand. To see them:

```sh
$ git log -p winit/master -- .github/workflows
```

## Rebasing `main` onto `upstream`

Start by updating your local `upstream`, either with `./scripts/sync.sh` or from
our own repository:

```sh
$ git fetch -f origin upstream:upstream
```

The filtering process is deterministic, yielding the same commit hashes each
time, so we can rebase normally:

```sh
$ git rebase upstream
```

But if the filtering config changes, the commit hashes on `upstream` will
change. In this case, we need to tell git where the old upstream ends and our
own commits start. `start-rebase.sh` takes care of this, by looking for our
first commit (`ci: add winit's workflows`, so don't reword it). You should
still use `git rebase` for subsequent steps like `--continue` and `--abort`:

```sh
$ ./scripts/start-rebase.sh upstream
$ ./scripts/start-rebase.sh upstream -i     # interactive
$ git rebase --continue             # not ./scripts/start-rebase.sh --continue
$ git rebase --abort                # not ./scripts/start-rebase.sh --abort
```

Or if we aren't ready to rebase onto the tip of `upstream`:

```sh
$ ./scripts/start-rebase.sh upstream~10 -i
```

## Renaming winit to windo

`main` renames winit's crates to `windo` and `windo-*`, along with their
directories and any mentions of winit in comments, docs and strings.
`scripts/rename.sh` does all of this, so never resolve conflicts in the commit
with its output (`Rename winit to windo`). Instead, generate it again while
rebasing. Start an interactive rebase, and replace that commit's `pick` line
with:

```
exec ./scripts/rename.sh && git commit -m "Rename winit to windo"
```

It needs the commit that adds the script to come before it. Changes made by hand
go in other commits, after it.

Then look through the new mentions of winit that it renamed, in case any of them
are about winit itself. Add those to the exceptions in `scripts/rename.py`:

```sh
$ git diff ORIG_HEAD HEAD -- ':!*.toml' | grep -E '^\+(.*[^[:alnum:]_/])?[Ww]indo([^[:alnum:]_:]|$)'
```

Type names (`WinitView`) and environment variables (`WINIT_X11_SCALE_FACTOR`)
keep upstream's naming. So do links to winit's repository, and the changelog.
