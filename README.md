# dock

Run commands, detached jobs and file transfers in managed Codex Cloud
workspaces over verified OpenSSH. `dock new NAME` provisions a runtime from
your saved `base` environment; `dock exec`, `dock run` and `dock ssh` connect
directly over the authenticated SSH portal without spending extra model turns.

## Quick start

### Nix (x86_64-linux)

```sh
nix run github:ekisu/dock -- auth
nix run github:ekisu/dock -- skill
```

The flake wraps Dock with a pinned Codex CLI, OpenSSH, Git and Python.
In a Home Manager module with `inputs.dock.url = "github:ekisu/dock";`:

```nix
{
  imports = [ inputs.dock.homeManagerModules.default ];
  programs.dock = {
    enable = true;
    enableOpenCodeSkill = true; # optional
    enableSSHIntegration = true; # optional; see OpenSSH below
  };
}
```

For a system-wide installation, import `inputs.dock.nixosModules.default` and
set `programs.dock.enable = true;`. For other clients, save `dock skill`
([SKILL.md](skills/dock/SKILL.md)) as `dock/SKILL.md` under their skills directory.

GitHub Actions publishes tested Rust builds on `main` to Cachix:

```nix
nix.settings = {
  substituters = [ "https://ekisu-dock.cachix.org" ];
  trusted-public-keys = [ "ekisu-dock.cachix.org-1:ikXY8oq1IT3TrzLJ/+8KEXl2KVtAlfzhAX+GJrHJOXE=" ];
};
```

### From source

Requires a recent Rust toolchain, OpenSSH, and Codex CLI (tested with
`@openai/codex@0.177.3`). On Linux you also need `pkg-config`, OpenSSL
development headers and a C/C++ toolchain. Always use `--locked`: the pinned
[native Cloud client](https://github.com/openai/codex/tree/rust-v0.177.3/codex-rs/cloud-client)
and login libraries track the CLI release.

```sh
cargo install --path . --locked
dock auth
dock new sandbox
dock exec sandbox -- pwd
```

`dock auth` checks the CLI and OpenSSH, runs `codex login` if needed, verifies
Cloud catalog access, and creates or validates a private, repository-free
`base` template with SSH enabled. Use the same `CODEX_HOME` for Dock and the
CLI. Dock looks for `dock/bin/codex` under the user's local data directory,
then `codex` on `PATH`; pass `--codex /absolute/path/to/codex` to override.

If automatic template creation fails due to account policies or a name
conflict, check `dock environments`, create a private repository-free template
named `base` with SSH enabled in Codex Cloud, and re-run `dock auth`.

## Run in a worktree

```sh
dock run -- cargo test
job=$(dock run -d --for 30m -- cargo test)
dock jobs
dock status "$job"
dock logs "$job"
dock attach "$job"
dock cancel "$job"
```

Inside a Git checkout, `dock run` maps the canonical root to a stable `wt-…`
workspace, provisions it on first use (one Cloud turn), and incrementally
syncs tracked and non-ignored untracked regular files (including deletions,
excluding `.git` and symlinks). Conflicting edits on both sides stop sync
without overwriting remote changes; use `--no-sync` and `dock pull` to inspect
and reconcile.

Use `dock run -w NAME -- COMMAND` to target an existing workspace without
provisioning or syncing (including outside Git). `dock exec NAME -- COMMAND`
is the raw SSH path with literal arguments (use `sh -c` for pipelines or
expansion).

- `-d` / `--detach`: prints `NAME:ID` once started. Detached jobs have no stdin.
- `-d --json`: prints one compact JSON line `{"job":"NAME:ID","workspace":"NAME"}`
  once started instead of `NAME:ID`. `--json` requires `-d`/`--detach`.
- `--for 30s|15m|2h`: limits runtime (exit code `124`; cancellation is `130`).
- `dock attach JOB` follows a job to the end and returns its exit code. If SSH
  drops, it reconnects for up to 5 minutes per outage and resumes at the first
  byte not yet received. The job itself is never restarted.
- Status and logs live under `~/.local/share/dock/jobs` on the VM.
- Jobs and automatic sync require Python 3.9+ on Linux.

## Workspaces and file transfers

```sh
dock environments
dock new sandbox
dock push sandbox .
dock exec sandbox -- python3 main.py
dock pull sandbox results ./results
dock ls
dock stop sandbox
dock rm sandbox
```

`dock new NAME` defaults to `--from base --empty`, creating a private directory
under `/workspace`. Pass `--setup-file ./setup.sh` (alias `--setup`) to run a
local script via `sh -se` remotely before registration.

- `dock push NAME LOCAL [REMOTE]` (or `--to REMOTE`): uploads a file or merges
  a directory. Inside a Git worktree, sends tracked and non-ignored untracked
  files; outside Git, sends all regular files. Does not delete extra remote files.
- `dock pull NAME REMOTE LOCAL`: downloads a file or directory, including
  ignored outputs. Relative remote paths resolve from the workspace directory.
- `dock push` fails on selected symlinks by default with an error naming
  them. Pass `--dereference` to follow symlinks and upload their target files
  or directories instead. `.git` and ignored paths stay excluded; special
  files are skipped by default and rejected under `--dereference`.
- `dock pull` and automatic sync skip symlinks and special files. File
  contents are verified end-to-end with SHA-256 digests; sync also rejects
  conflicting remote edits and propagates deletions only when the remote copy
  is unchanged.
- Transfers require Python 3.9+ on both ends.

`stop` closes the multiplexed SSH connection (10-minute idle timeout) without
cancelling detached jobs or destroying the Cloud runtime. `rm` forgets a
disconnected alias locally.

## JSON output

Commands with `--json` print one compact JSON value on stdout; errors remain on
stderr with a non-zero exit code.

- `dock ls --json`: array of registered workspaces with `name`, `provider`,
  `host`, `connected` and `transport`, plus local metadata `cwd`, `source`,
  `environment` and `revision` (always present, `null` when not applicable).
  It reads only local registry files and SSH control sockets, without opening
  extra SSH sessions.
- `dock info NAME [--json]`: combines local metadata with remote facts
  gathered in a single SSH session. JSON adds `remoteCwd` (`pwd -P`), `arch`
  (`uname -m`), `cpus` (available CPUs) and `memoryBytes` (the smaller of
  `/proc/meminfo` `MemTotal` and any finite cgroup v2/v1 memory limit) to the
  `ls --json` fields. Without `--json`, the same facts print as readable
  `key: value` lines. If the remote command fails, `dock info` exits non-zero
  and prints no JSON.
- `dock run -d --json`: prints `{"job":"NAME:ID","workspace":"NAME"}` after
  the detached job starts. It is rejected without `-d`/`--detach`.
- `dock status JOB --json`: prints
  `{"job":"NAME:ID","state":"failed","exitCode":42}`. The state mirrors the
  text status (`running`, `unknown`, `completed`, `failed`, `cancelled`,
  `timed-out`); `running` and `unknown` use `"exitCode":null`.
- `dock jobs [-w NAME] --json`: prints an array of objects with `job`,
  `workspace`, `state` and `exitCode`, resolving the current Git worktree
  when `-w` is omitted. The default tabular output is unchanged.

### Repository templates (experimental)

To start from a saved environment backed by a repository instead of `--empty`:

```sh
dock new trial --from my-env --cwd /workspace/my-repo \
  --revision "$(git rev-parse origin/main)"
```

`dock exec` verifies the checkout root and pinned commit before every command
(uncommitted edits are allowed). If setup is interrupted, re-run with the
printed `--resume-setup <uuid>` instead of starting another VM.

## Provision with devenv (experimental)

```sh
dock new lab --devenv .
dock exec lab -- ./dv shell -- pwd
```

Uploads only `devenv.nix`, optional `devenv.yaml`/`devenv.lock`, your personal
profile (`~/.config/dock/profiles/default.nix`, or `--machine NAME` /
`--machine none`), and Dock's helpers. Push project sources separately. Pass
`--no-up` to skip `dock.autoStart`. See the
[devenv guide](examples/agent/README.md) for setup, OpenCode and custom
credential consumers.

### Templates

Installing from scratch takes minutes per workspace. Publish the result once
and later workspaces start with it:

```sh
dock template build .      # publishes FOLDER-HASH and prints its name
dock new lab --devenv .    # same files, same hash: starts from the template
dock template ls           # names and contents
dock template rm FOLDER-HASH
```

The hash covers the devenv files, your personal profile and Dock's bootstrap,
not the folder's path, so DIR can live outside any project. A change to any of
them gives a new hash; `dock new` then says that no template matches and
installs from scratch. `devenv.lock` is required. List Docker images to
include in `dock.images`:

```nix
{ pkgs, lib, options, ... }: {
  config = {
    packages = [ pkgs.go ];
  } // lib.optionalAttrs (options ? dock) {
    dock.images = [ "postgres:18" ];
  };
}
```

A build uses one Cloud turn and a preparation VM, and publishes a snapshot of
its disk as a private environment. Workspaces created from it work in
`/workspace/dock-template`. This relies on the undocumented API that the
ChatGPT desktop app uses, which can change without notice.

## OpenSSH and remote editors

Include `~/.ssh/dock.conf` at the **top** of `~/.ssh/config`, before any
`Host` or `Match` blocks. Home Manager's `enableSSHIntegration` generates it
automatically; otherwise run:

```sh
dock ssh --config > ~/.ssh/dock.conf
```

Registered portal workspaces are then reachable as `<name>.dock` with pinned
host keys (default user `agent`, or `user@sandbox.dock`):

```sh
ssh sandbox.dock
ssh -N -L 127.0.0.1:8080:127.0.0.1:3000 sandbox.dock
```

## Temporary secrets

`dock credentials` prints the usable lifetime remaining on your local Codex
ChatGPT access token (after a 5-minute reserve) without printing the token or
refreshing the login. Only grant leases to trusted portal VMs and code; all
processes running as the remote Unix user can read the files.

```sh
dock lease grant sandbox openai --for 1h
dock lease ls sandbox --json
dock lease renew sandbox openai --for 30m
dock lease revoke sandbox openai

# Single-command job lease (sets DOCK_SECRETS_DIR)
dock run -w sandbox --with openai --for 5m -- ./my-consumer
```

Workspace leases live at `/dev/shm/dock-<uid>/workspace/<provider>` and are
cleaned up on expiry or revocation; job leases live in a private directory
referenced by `DOCK_SECRETS_DIR` and end when the command exits. Both expose
`metadata.json` (`version`, `provider`, `scope`, `expiresAt` in UTC seconds)
and `secret` (provider JSON; for `openai`: `access`, `account`, `expires`, no
refresh token). Directories are mode `0700` and files are mode `0600`.

## Existing SSH hosts and manual portals

- **Existing OpenSSH host:** `dock new NAME --host ALIAS` registers an alias
  from your OpenSSH config (optional `--cwd /abs/path` and `--source /abs/file`).
  Set `DOCK_SSH_CONFIG` to use an alternate config file. Leases and `*.dock`
  require a verified portal workspace.
- **Existing Codex portal runtime:** pass `--portal RUNTIME_ID --user USER
  --host-key "ssh-ed25519 ..." --cwd /abs/path --revision FULL_SHA` to
  `dock new` (experimental; relies on `codex tcp-tunnel`).

## Configuration

Workspace metadata lives in `~/.config/dock` (no credentials stored; SSH agent
forwarding disabled):

- `DOCK_HOME`: absolute private directory (mode `0700`) for metadata and
  sockets. Keep the path short for Unix socket limits.
- `DOCK_SSH_CONFIG`: alternate OpenSSH config file (`ssh -F`) for `--host`
  workspaces.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --locked
tests/ssh.sh
```

`tests/ssh.sh` runs against a temporary loopback `sshd` with disposable keys
and no cloud account. Requires Bash, Python 3, `sshd` and `ssh-keygen`.
