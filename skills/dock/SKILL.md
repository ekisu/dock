---
name: dock
description: Use Dock for temporary workspace leases, detached jobs, command offload, builds, tests and hill climbs in Codex Cloud, workspace provisioning and file transfers.
---

Start with `dock ls --json`; each entry includes local metadata `cwd`, `source`, `environment` and `revision` (`null` when not applicable). Reuse an alias only when it matches the requested target. Check `dock exec NAME -- pwd` and, for a checkout, `dock exec NAME -- git rev-parse HEAD` against the intended path and revision. A saved template is not a running workspace. Use `dock info NAME --json` to compare remote `remoteCwd`, `arch`, `cpus` and `memoryBytes` in one SSH session; do not extrapolate parallelism, threads, `GOMAXPROCS` or concurrent I/O behavior from the Dock VM to the Mac.

## Temporary authorization

Use only on a trusted portal VM when the user requests delegation. Check `dock credentials` first. For a single consumer use `dock run -w NAME --with openai --for 15m -- COMMAND`; the command must understand `$DOCK_SECRETS_DIR/openai`. For a persistent consumer use `dock lease grant NAME openai --for 1h`, inspect with `dock lease ls NAME --json`, and renew or revoke with `dock lease renew NAME openai --for 1h` or `dock lease revoke NAME openai`. Workspace leases are shared by the remote Unix user. Consumers must handle expiry and remove their copies. Never display secret contents or upload login files. Use plain `dock run` for ordinary work.

## Running commands

Use `-w NAME` for an existing workspace without syncing. For the current Git worktree, omit `-w NAME` after reviewing tracked and nonignored untracked files for secrets. This provisions a scratch workspace on first use (one Cloud turn) and incrementally syncs local changes, including deletions. Resolve conflicts before retrying.

For autonomous work, add `-d` before `--` and retain the job ID; `-d --json` prints one JSON line `{"job":"NAME:ID","workspace":"NAME"}`. `--for 2h` limits process runtime, not token validity. Check `dock status JOB` (or `--json` for `job`, `state`, `exitCode`) and `dock logs JOB` or follow with `dock attach JOB`, which reconnects by itself when SSH drops, resumes the output and returns the job's exit code. If it gives up, attach to the same job again; never start a second copy. A job ID confirms startup, not successful inference. `dock jobs -w NAME --json` lists structured jobs (`job`, `workspace`, `state`, `exitCode`). Use `dock cancel JOB` to cancel.

## Manual workspaces and commands

If a new workspace is needed:
- For tools that several workspaces share, keep `devenv.nix` and `devenv.lock` in one folder, which can be outside the project. Run `dock template build DIR` once (minutes, one Cloud turn), then `dock new NAME --devenv DIR` for each workspace: it finds the template by content hash and starts ready. If it reports no template, the files changed; build again instead of paying the installation per workspace. Run tools with `dock exec NAME -- ./dv shell -- COMMAND`. List Docker images in `dock.images`. `dock template ls` shows contents; `dock template rm NAME` deletes one.
- `dock environments` lists templates. For first-time setup, `dock auth` can create the private `base` template. Have the user complete any interactive Codex sign-in.
- `dock new NAME` provisions an empty directory and consumes a Cloud turn. For a repository use `dock new NAME --from TEMPLATE --cwd /workspace/REPO --revision FULL_SHA` with a commit available upstream. If setup is interrupted, follow the reported `--resume-setup` instructions before starting another turn.
- For local edits, review what will be sent. Prefer `dock push NAME LOCAL REMOTE` for specific files. `dock push NAME .` merges tracked and non-ignored untracked files, or all regular files including hidden ones outside Git. It does not propagate deletions and fails on selected symlinks by default; pass `--dereference` to upload their targets. Transfers verify file contents with SHA-256 digests. Use a fresh directory when stale files could change results.

Run `dock exec NAME -- PROGRAM ARG...` with literal arguments. For remote pipes or expansion use `dock exec NAME -- sh -c 'pwd && make test'`. Capture stdout, stderr and exit status; 255 can indicate a tunnel failure. Never rerun locally as a fallback.

Fetch requested artifacts with `dock pull NAME REMOTE LOCAL` into a fresh destination to avoid overwrites. Report the alias, verified directory/revision, status and artifact paths. Reuse workspaces across rounds with `dock stop NAME` instead of `dock rm NAME` when continuing there makes sense. `dock stop NAME` closes SSH; `dock rm NAME` forgets a disconnected alias locally. Neither destroys the Cloud runtime.
