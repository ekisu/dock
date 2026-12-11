# dock

Run commands in a Codex Cloud workspace from your own terminal. Dock uses
the SSH profile created by Codex Desktop. No second agent, model request,
or API key is needed to run a command.

**Scope:** `new` opens a connection to an existing runtime. `stop` closes
Dock's SSH master, which can interrupt attached commands. Neither creates
nor deletes a provider VM. Runtime availability, lifetime and usage limits
are controlled by Codex. `ls` reports local connections, not cloud billing
or runtime status.

## Quick start

On Linux or macOS, install a current stable Rust toolchain and OpenSSH:

```sh
cargo install --path . --locked
```

1. [Enable SSH in the Codex Cloud environment](https://learn.chatgpt.com/docs/environments/cloud-environments).
   Open a chat on a runtime with SSH enabled. In the desktop app choose
   **SSH → Set up SSH**, name the profile `spatula`, then **Create and copy command**.
2. Use the **profile name** from that command, not a key or token.
   The profile must be visible to local OpenSSH on this computer.
3. Connect and run commands:

```sh
dock auth
dock new spatula --provider codex
dock ls
dock exec spatula -- uname -a
dock exec spatula -- sh -c 'pwd && ls -al'
dock ssh spatula
dock stop spatula
```

`dock auth` (or `dock auth codex`) guides setup and checks SSH access.
Enter `spatula` or `ssh spatula` at the prompt. If the profile is missing,
create it in Codex Desktop and retry in the same prompt. For scripts, use
`dock auth codex --host spatula` to check once without prompting for a name.
`new` checks the profile and remote paths before saving. It defaults to the
same SSH profile as the workspace name. To pick a different alias, start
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

Dock stores the SSH alias and optional paths in a private directory under
the user's config directory (`~/.config/dock` on Linux). It delegates identity
and host verification to OpenSSH. It does not store credentials, forward
your agent or sync your local checkout.

- `DOCK_HOME`: absolute private directory (mode 700) for metadata and sockets.
  Use a short path to fit Unix socket limits.
- `DOCK_SSH_CONFIG`: alternate trusted OpenSSH config file (`ssh -F`).
  The alias must resolve through `HostName`, `ProxyCommand` or `ProxyJump`.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo build --locked
tests/ssh.sh
```

The integration test uses a temporary loopback OpenSSH server with disposable
keys and no provider account. It requires Bash, Python 3, `sshd` on `PATH`,
`ssh-keygen` and an account allowed to log in via SSH.
