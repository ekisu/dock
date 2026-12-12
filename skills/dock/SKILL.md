---
name: dock
description: Use Dock for temporary workspace leases, detached jobs, command offload, builds, tests and hill climbs in Codex Cloud, workspace provisioning and file transfers.
---

Start with `dock ls --json`. Reuse an alias only when it matches the requested target. Check `dock exec NAME -- pwd` and, for a checkout, `dock exec NAME -- git rev-parse HEAD` against the intended path and revision. A saved template is not a running workspace.

## Temporary authorization

Use only on a trusted portal VM when the user requests delegation. Check `dock credentials` first. For a single consumer use `dock run -w NAME --with openai --for 15m -- COMMAND`; the command must understand `$DOCK_SECRETS_DIR/openai`. For a persistent consumer use `dock lease grant NAME openai --for 1h`, inspect with `dock lease ls NAME --json`, and renew or revoke with `dock lease renew NAME openai --for 1h` or `dock lease revoke NAME openai`. Workspace leases are shared by the remote Unix user. Consumers must handle expiry and remove their copies. Never display secret contents or upload login files. Use plain `dock run` for ordinary work.

## Running commands

Use `-w NAME` for an existing workspace without syncing. For the current Git worktree, omit `-w NAME` after reviewing tracked and nonignored untracked files for secrets. This provisions a scratch workspace on first use (one Cloud turn) and incrementally syncs local changes, including deletions. Resolve conflicts before retrying.

For autonomous work, add `-d` before `--` and retain the job ID. `--for 2h` limits process runtime, not token validity. Check `dock status JOB` and `dock logs JOB` or follow with `dock attach JOB`; a job ID confirms startup, not successful inference. Use `dock cancel JOB` to cancel.

## Manual workspaces and commands

If a new workspace is needed:
- `dock environments` lists templates. For first-time setup, `dock auth` can create the private `base` template. Have the user complete any interactive Codex sign-in.
- `dock new NAME` provisions an empty directory and consumes a Cloud turn. For a repository use `dock new NAME --from TEMPLATE --cwd /workspace/REPO --revision FULL_SHA` with a commit available upstream. If setup is interrupted, follow the reported `--resume-setup` instructions before starting another turn.
- For local edits, review what will be sent. Prefer `dock push NAME LOCAL REMOTE` for specific files. `dock push NAME .` merges tracked and non-ignored untracked files, or all regular files including hidden ones outside Git. It does not propagate deletions. Use a fresh directory when stale files could change results.

Run `dock exec NAME -- PROGRAM ARG...` with literal arguments. For remote pipes or expansion use `dock exec NAME -- sh -c 'pwd && make test'`. Capture stdout, stderr and exit status; 255 can indicate a tunnel failure. Never rerun locally as a fallback.

Fetch requested artifacts with `dock pull NAME REMOTE LOCAL` into a fresh destination to avoid overwrites. Report the alias, verified directory/revision, status and artifact paths. `dock stop NAME` closes SSH; `dock rm NAME` forgets a disconnected alias. Neither destroys the Cloud runtime.
