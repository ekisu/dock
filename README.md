# dock

Run commands in a managed Codex Cloud workspace. `dock new NAME` starts
a runtime from the saved `base` environment. `dock exec` and `dock ssh`
connect over the authenticated SSH portal. No browser, Codex Desktop,
manual SSH profile or local execution fallback is needed for this flow.

## Quick start

### Nix (x86_64-linux)

```sh
nix run github:ekisu/dock -- auth
nix run github:ekisu/dock -- skill
```

The flake wraps Dock with a pinned Codex CLI, OpenSSH, Git and Python.
Add `inputs.dock.url = "github:ekisu/dock";` to your flake. In a Home
Manager module with `inputs` in scope:

```nix
{
  imports = [ inputs.dock.homeManagerModules.default ];
  programs.dock = {
    enable = true;
    enableOpenCodeSkill = true; # optional
  };
}
```

For a system-wide installation import `inputs.dock.nixosModules.default`
and set `programs.dock.enable = true;` instead. The skill option is
per-user. For other clients, save `dock skill` as `dock/SKILL.md` under
their skills directory. The embedded text comes from [SKILL.md](skills/dock/SKILL.md).

GitHub Actions builds and tests each PR and push to main. After SSH tests
pass on main, CI publishes the Rust output to the optional public cache.
The wrapper and pinned CLI are assembled locally. To opt in on NixOS:

```nix
nix.settings = {
  substituters = [ "https://ekisu-dock.cachix.org" ];
  trusted-public-keys = [ "ekisu-dock.cachix.org-1:ikXY8oq1IT3TrzLJ/+8KEXl2KVtAlfzhAX+GJrHJOXE=" ];
};
```

### From source

Install a recent Rust toolchain, OpenSSH and Codex CLI (tested with
`@openai/codex@0.177.3`). Linux builds also need `pkg-config`, OpenSSL
development files and a C/C++ build toolchain. Use the lockfile: the
[native Cloud client](https://github.com/openai/codex/tree/rust-v0.177.3/codex-rs/cloud-client)
and login libraries are pinned to the CLI release and may change.

```sh
cargo install --path . --locked
dock auth
dock new sandbox
dock exec sandbox -- pwd
```

`dock auth` checks the CLI and OpenSSH, starts `codex login` if needed
in an interactive terminal, and verifies access to the Cloud catalog.
Use the default Codex ChatGPT login store and the same `CODEX_HOME` for
Dock and the CLI. The initial ChatGPT sign-in may require a browser.
Dock looks for `dock/bin/codex` under the user's local data directory,
then `codex` on PATH. If needed, pass `--codex /absolute/path/to/codex`
to both `auth` and `new`.

If missing, `dock auth` creates and publishes a private Cloud template
named `base` with SSH, no repositories, and restricted network access
for package managers. It does not start a chat. It checks existing
templates without changing them. If the name is taken by an incompatible
template or publication is incomplete, resolve it in Codex Cloud and
run `dock auth` again. The configuration API is internal, and account
policies may restrict template creation or SSH.

### Use a fresh directory without a Git checkout

```sh
dock environments
dock push sandbox .
dock exec sandbox -- python3 main.py
dock pull sandbox results ./results
dock stop sandbox
```

By default Dock uses `--from base --empty`. The saved environment named
`base` needs SSH enabled and no repositories attached. If automatic setup
is unavailable and your account allows manual creation,
open a Cloud chat with no repository selected, enable SSH in its Cloud
panel, click **Apply to this chat**, then **Save for future chats** as
`base`. Check `dock environments` before starting a runtime. The built-in
default Cloud environment is distinct from this saved configuration.

Dock creates a private directory under `/workspace` with no Git dependency.
`dock new trial --from spatula --empty` also works with a repository-backed
template. That creates an empty directory but still inherits the template's
repositories, variables and credentials elsewhere on the machine.

Pass `--setup-file ./setup.sh` (alias `--setup`) to `new` to run
a trusted local script via `sh -se` in the remote directory before
registration. Setup is synchronous. A failure aborts registration but
does not undo script effects or destroy the Cloud runtime.

Transfers require Python 3.9+ on both ends. They stream over the same
verified SSH connection as `exec` and work with profile workspaces too.
No `rsync`, commit or push to a Git remote is needed.

- `dock push NAME LOCAL [REMOTE]` also accepts `--to REMOTE`. The default
  destination is the local basename. `dock push NAME .` merges the current
  directory into the remote working directory. For a directory in a Git worktree,
  send tracked and non-ignored untracked files using their current contents.
  Outside a worktree, send all regular files, including hidden files.
- `dock pull NAME REMOTE LOCAL` downloads the requested file or directory
  including ignored results. Relative remote paths start in the registered
  directory. Local paths are relative to the calling process.
- A destination is the exact file path or the directory to merge into.
  Same-named files are replaced individually. Unrelated files are kept.
  Symlinks, special files and `.git` entries in directory trees are skipped.
  A failed copy can leave files that finished transferring.

### Start a new runtime from a saved environment (experimental)

From a local checkout with an up-to-date `origin/main`:

```sh
dock new trial --from spatula --cwd /workspace/spatula \
  --revision "$(git rev-parse origin/main)"
dock exec trial -- pwd
dock exec trial -- git rev-parse HEAD
dock stop trial
```

`trial` is a local alias. `spatula` must match exactly one runnable saved
Cloud environment with SSH enabled and the repository configured. The
current probe targets Linux guests with GNU coreutils. Dock resolves the
name through the account's saved environment catalog, then calls
`codex exec --cloud --env` once with a fixed read-only setup request.
This consumes one Codex turn and is subject to Cloud approval policies.
The native client uses the existing sign-in in memory; Dock does not
export credentials to a subprocess or store them in workspace metadata.

Dock reads the runtime ID from the thread and validates the exact command,
exit status, ownership, permissions and public key from structured terminal
records. Model replies are ignored. SSH verifies the key, checkout root
and Git revision before registration. Subsequent commands go through the
tunnel without a model turn.

Setup prints a thread UUID. If interrupted, repeat the original command
with `--resume-setup <uuid>` to read the specified thread instead of
starting a second runtime. This does not submit a new prompt. Check the
thread before retrying a failed creation. No automatic web fallback occurs.
For the previous browser-based setup explicitly pass `--web-setup` with
`--from`; it needs the paired extension described below.

`stop` closes Dock's SSH master and may interrupt attached commands.
`rm` forgets the local registration. Neither deletes chats or shuts down
VMs. Codex manages runtime lifetime and usage limits. `ls` reports local
connections, not cloud billing or runtime status.

### Direct Codex portal (experimental)

This is the fast path. It uses OpenSSH over the Codex CLI's internal
[`tcp-tunnel`](https://github.com/openai/codex/blob/rust-v0.177.3/codex-rs/tcp-tunnel/README.md)
command (tested with `@openai/codex@0.177.3`). The CLI handles ChatGPT
authentication. No Desktop app, browser automation or SSH profile is
involved in command execution. The internal CLI interface may change.

1. Run `codex login status` and, if needed, `codex login` with ChatGPT.
2. In Codex Cloud, select a running environment with the SSH portal on
   port 22. From **Environment status** take the runtime ID verbatim
   (`ccarenv_…`, case sensitive, never decode it). This is not the chat ID.
3. In the trusted cloud terminal, check `id -un` and inspect
   `ls -ld /run /run/codex-ssh /run/codex-ssh/host_key.pub`. Verify that
   the directories and regular file are root-owned, not symlinks and
   not writable by group or others. Use the first two fields of
   `cat /run/codex-ssh/host_key.pub` as `HOST_KEY` (public key only).
4. Register from a local copy with an up-to-date `origin/main`:

```sh
dock new spatula --portal "$RUNTIME_ID" --user "$REMOTE_USER" \
  --host-key "$HOST_KEY" --cwd /workspace/spatula \
  --revision "$(git rev-parse origin/main)"
dock exec spatula -- pwd
dock exec spatula -- git rev-parse HEAD
dock stop spatula
```

Use `--codex /absolute/path/to/codex` if needed. Dock stores the public
pin and runtime metadata locally. It ignores SSH profiles, verifies the
server key on connection and checks the Git root and HEAD before every
command. This allows uncommitted edits. A mismatch or unavailable tunnel
fails without retrying via the browser or running the command locally.
`exec` forwards stdin, stdout, stderr and status. `ssh` opens a shell.
The connection stays available for 10 idle minutes. If the runtime is
replaced or HEAD changes, `stop`, `rm` and register with verified new values.

### Codex Web (experimental, no Codex Desktop or SSH)

Pair the browse CLI with its [extension](https://chromewebstore.google.com/detail/mfnicocicmmlkpjnaffgihfjhdgjkdjg)
in a Chrome profile signed in to ChatGPT. Pick an idle Codex Cloud chat with
the **Desktop** panel enabled. Use the URL of that chat and the full Git
commit you expect in the cloud checkout, not an unpublished local commit.

```sh
# From a local copy of the repository with an up-to-date origin/main:
dock new spatula --browser "$CODEX_CHAT_URL" \
  --cwd /workspace/spatula --revision "$(git rev-parse origin/main)"
dock exec spatula -- pwd
dock exec spatula -- git rev-parse HEAD
```

The registration probe and each command open a temporary browser tab,
take control of the cloud desktop, use its visible terminal, then return
control and close the tab. Keep the desktop idle during this operation.
The browser handles login. Dock saves the chat URL, checkout path and Git
revision locally; it does not read cookies or copy credentials.

This is UI automation, not a Cloud API. It targets English controls,
`https://chatgpt.com/local/<uuid>?hostId=local` chats and the default
Linux desktop layout with Python 3. A one-shot terminal helper verifies
the checkout root and HEAD before running the literal argument vector.
Dock reads a checksummed hex transcript from the video frame, separating
stdout, stderr and status. Commands and results are visible in the remote
terminal. Do not pass secrets. No stdin, interactive shell or activation
script in this mode. Limit: 20 seconds of command runtime, 1,000 bytes
of request data and 1,500 bytes of combined output.

If the desktop is unavailable Dock fails without running the command
locally. A lost response or an exceeded output limit can occur **after**
remote execution. Check the workspace before repeating a write. If the
checkout advances, remove the registration and register its new revision.

### OpenSSH profile (Codex Desktop)

1. [Enable SSH in the Codex Cloud environment](https://learn.chatgpt.com/docs/environments/cloud-environments).
   Open a chat on a runtime with SSH enabled. In the desktop app choose
   **SSH → Set up SSH**, name the profile `spatula`, then **Create and copy command**.
2. Use the **profile name** from that command, not a key or token.
   The profile must be visible to local OpenSSH on this computer.
3. Connect and run commands:

```sh
dock auth --profile
dock new spatula --host spatula
dock ls
dock exec spatula -- uname -a
dock exec spatula -- sh -c 'pwd && ls -al'
dock ssh spatula
dock stop spatula
```

`dock auth --profile` guides setup and checks SSH access.
Enter `spatula` or `ssh spatula` at the prompt. If the profile is missing,
create it in Codex Desktop and retry in the same prompt. For scripts, use
`dock auth codex --host spatula` to check once without prompting for a name.
`new` checks the profile and remote paths before saving. Use `--host` to select
profile mode. To pick a different alias, start
in a specific directory or activate an existing remote development shell:

```sh
dock new dev --host spatula --cwd /workspace/spatula \
  --source /workspace/spatula-env/activate
dock exec dev -- check-fast
dock ls --json
dock stop dev
dock rm dev
```

`--source` runs a trusted file on the remote host before changing directory.
Use absolute paths. `exec` forwards stdin, stdout, stderr and the exit status
(OpenSSH uses 255 for transport errors). Arguments are literal; use `sh -c`
explicitly for pipelines or expansion. The remote login shell must understand
POSIX quoting. `ssh` requests an interactive terminal.

Connections are reused for up to 10 idle minutes. After `stop`, `exec` or
`ssh` reconnects if the profile is still valid. If your runtime changes,
refresh the profile in Codex Desktop. `rm` forgets a disconnected workspace
without touching remote files or your SSH configuration.

## Configuration

Dock stores workspace metadata in a private directory under
the user's config directory (`~/.config/dock` on Linux). It delegates identity
and host verification to OpenSSH. It does not store credentials, forward
your agent or sync your local checkout.

- `DOCK_HOME`: absolute private directory (mode 700) for metadata and sockets.
  Use a short path to fit Unix socket limits.
- `DOCK_SSH_CONFIG`: profile mode only; alternate trusted OpenSSH config file (`ssh -F`).
  The alias must resolve through `HostName`, `ProxyCommand` or `ProxyJump`.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --locked
tests/ssh.sh
```

The integration test uses a temporary loopback OpenSSH server with disposable
keys and no provider account. It requires Bash, Python 3, `sshd` on `PATH`,
`ssh-keygen` and an account allowed to log in via SSH.

For a live check, set `DOCK_LIVE_WORKSPACE`, `DOCK_LIVE_CWD` and
`DOCK_LIVE_REVISION` to a registered browser workspace, its expected
checkout path and full Git SHA. Run `tests/web-live.sh` with the path
to the Dock binary. This briefly takes control of the cloud desktop twice.
