# Syncing

This file documents the process of syncing this repository with upstream
[winit](https://github.com/rust-windowing/winit).

- `upstream` is winit's `master` with `.github/workflows` and the root
  `README.md` filtered out of its history. Its commit hashes therefore differ
  from winit's.
- `main` is our own commits, rebased on top of `upstream`.

## Syncing `upstream` with winit

The `Sync upstream with winit` workflow does this hourly. To do it by hand:

```sh
$ ./scripts/sync.sh
$ git push -f origin upstream
```

`sync.sh` fetches winit into a remote named `winit` (adding it if needed),
filters it in a temporary git worktree, and points your local `upstream` branch
at the result. Your current checkout isn't touched, but `upstream` must not be
checked out.

Changes to winit's workflows and README are filtered out, so port any that we
want to `main` by hand. To see them:

```sh
$ git log -p winit/master -- .github/workflows README.md
```

## Layout of `main`

`main` is kept in this order, so that our own changes rebase with as few
conflicts as possible:

1. `fork: windo fork start`, an empty commit that `start-rebase.sh`
   uses to find where our commits start, so don't reword, move or drop it.
2. Other setup that doesn't depend on the rename, written against winit's
   names: CI, these scripts, and fixes to upstream code.
3. `fork: add a script for renaming winit to windo`.
4. `fork: rename winit to windo`, the output of `scripts/rename.sh` and nothing
   else.
5. Setup that depends on the rename, like our README.
6. Everything else, written against windo's names.

Commits 1-5 set up the fork, so their subjects start with `fork:`. When
changing something in 2-3, amend or add to those commits rather than adding a
commit after the rename.

## Rebasing `main` onto `upstream`

Start by updating your local `upstream`, either with `./scripts/sync.sh` or from
our own repository:

```sh
$ git fetch -f origin upstream:upstream
```

Then rebase with `start-rebase.sh`. It looks for the empty commit that starts
ours, so it works even if the filtering config changed and `upstream` got new
commit hashes. It also generates `fork: rename winit to windo` again with
`scripts/rename.sh`, instead of picking it, so never resolve conflicts in that
commit. You should still use `git rebase` for subsequent steps like `--continue`
and `--abort`:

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
directories and any mentions of winit in comments, docs and strings. It also
deletes `dpi` and uses the version on crates.io instead, so that windo's `dpi`
types are the same as those of other crates. And it sets windo's own version,
including in examples of depending on windo. `scripts/rename.sh` does all of
this.

To change windo's version, change `version` in `scripts/rename.sh` with a
`fixup!` commit for `fork: add a script for renaming winit to windo`, then
rebase:

```sh
$ ./scripts/start-rebase.sh upstream --autosquash
```

After a rebase, look through the new mentions of winit that it renamed, in case
any of them are about winit itself. Add those to the exceptions in
`scripts/rename.py`, then rebase again:

```sh
$ git diff ORIG_HEAD HEAD -- ':!*.toml' | grep -E '^\+(.*[^[:alnum:]_/])?[Ww]indo([^[:alnum:]_:]|$)'
```

Type names (`WinitView`) and environment variables (`WINIT_X11_SCALE_FACTOR`)
keep upstream's naming. So do links to winit's repository, and the changelog.
