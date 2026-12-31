# Syncing

This file documents the process of syncing this repository with upstream
[winit](https://github.com/rust-windowing/winit).

- `upstream` is winit's `master` with its history filtered according to
  `upstream.paths`: `.github/workflows` is removed, and the `winit*` directories
  are renamed to `windo*`. Its commit hashes therefore differ from winit's.
- `main` is our own commits, rebased on top of `upstream`.

## Syncing `upstream` with winit

The `Sync upstream with winit` workflow does this daily. To do it by hand:

```sh
$ ./sync.sh
$ git push -f origin upstream
```

`sync.sh` fetches winit into a remote named `winit` (adding it if needed),
filters it in a temporary git worktree, and points your local `upstream` branch
at the result. Your current checkout isn't touched, but `upstream` must not be
checked out.

Only paths are renamed, not file contents, so references to a new `winit-*`
directory (in `Cargo.toml`, for example) need updating on `main`.

Changes to winit's workflows are filtered out, so port any that we want to
`main` by hand. To see them:

```sh
$ git log -p winit/master -- .github/workflows
```

## Rebasing `main` onto `upstream`

Start by updating your local `upstream`, either with `./sync.sh` or from our
own repository:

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
$ ./start-rebase.sh upstream
$ ./start-rebase.sh upstream -i     # interactive
$ git rebase --continue             # not ./start-rebase.sh --continue
$ git rebase --abort                # not ./start-rebase.sh --abort
```

Or if we aren't ready to rebase onto the tip of `upstream`:

```sh
$ ./start-rebase.sh upstream~10 -i
```
