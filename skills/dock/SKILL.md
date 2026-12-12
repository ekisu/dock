---
name: dock
description: Run commands, tests, builds or hill climbs remotely in Codex Cloud with Dock, provision a workspace, or transfer files to and from it. Use when the user requests Dock or Codex Cloud execution.
---

Start with `dock ls --json`. Reuse an alias only when it matches the requested target. Check `dock exec NAME -- pwd` and, for a checkout, `dock exec NAME -- git rev-parse HEAD` against the intended path and revision. A saved template is not a running workspace.

If a new workspace is needed:
- `dock environments` lists templates. For first-time setup, `dock auth` can create the private `base` template. Have the user complete any interactive Codex sign-in. Never upload credentials.
- `dock new NAME` provisions an empty directory and consumes a Cloud turn. For a repository use `dock new NAME --from TEMPLATE --cwd /workspace/REPO --revision FULL_SHA` with a commit available upstream. If setup is interrupted, follow the reported `--resume-setup` instructions before starting another turn.
- For local edits, review what will be sent. Prefer `dock push NAME LOCAL REMOTE` for specific files. `dock push NAME .` merges tracked and non-ignored untracked files, or all regular files including hidden ones outside Git. It does not propagate deletions. Use a fresh directory when stale files could change results.

Run `dock exec NAME -- PROGRAM ARG...` with literal arguments. For remote pipes or expansion use `dock exec NAME -- sh -c 'pwd && make test'`. Capture stdout, stderr and exit status; 255 can indicate a tunnel failure. Never rerun locally as a fallback.

Fetch requested artifacts with `dock pull NAME REMOTE LOCAL` into a fresh destination to avoid overwrites. Report the alias, verified directory/revision, status and artifact paths. `dock stop NAME` closes SSH; `dock rm NAME` forgets a disconnected alias. Neither destroys the Cloud runtime.
