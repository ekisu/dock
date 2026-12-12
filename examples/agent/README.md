# Provision with devenv (experimental)

`dock new NAME --devenv DIR` creates a fresh scratch directory, uploads only
`devenv.nix` (required), `devenv.yaml` and `devenv.lock` (if present) from DIR
plus Dock's launcher and module, then runs `./dv shell -- true`. Use a trusted,
self-contained configuration: shell hooks run at provisioning, and other local
imports, `.env` files and project sources are not uploaded. Push sources separately
to a subdirectory. Registration waits for activation. No grants are sent by `new`.

## Try OpenCode from the Dock repository root

```sh
dock new lab --devenv examples/agent --machine none
dock exec lab -- ./dv shell -- pwd
dock push lab ./my-project project
job=$(dock run -w lab -d -- ./dv up)
dock lease grant lab openai --for 30m
dock logs "$job"
dock lease renew lab openai --for 30m
dock lease revoke lab openai
dock cancel "$job"

# Independent one-shot OpenCode v2 invocation; no workspace grant needed.
dock run -w lab --with openai --for 5m -- ./dv shell -- dock-opencode "Summarize project/"
```

Keep `devenv up` in the foreground; Dock owns detachment and cancellation.
`./dv` runs the pinned devenv CLI in a Bubblewrap namespace (x86_64 Linux,
user namespaces, `bwrap`, `xz`, `curl`, network and writable `/dev/shm` required).
This provides `/nix` without sudo; it shares the host's home, devices, network
and workspace. It is not a sandbox for untrusted code. Normal `exec` and `run`
still use the host environment unless you invoke `./dv`.

## Personal machine profile, outside the project

Dock selects the project's optional `profiles.remote.module` on every `./dv`
invocation. A project can keep its `devenv.nix` unchanged or add only settings
shared by the team, such as `profiles.remote.module.env.CI = "true";`.

Keep your own tools in `$DOCK_HOME/profiles/default.nix` (normally
`~/.config/dock/profiles/default.nix`). For example:

```nix
{ pkgs, ... }: {
  packages = [ pkgs.ripgrep ];
  dock.opencode = {
    enable = true;
    serve = true;
  };
  dock.autoStart = [ "dock-opencode-server" ];
}
```

```sh
dock new lab --devenv .                         # default.nix if present
dock new alt --devenv . --machine minimal       # profiles/minimal.nix instead
dock new bare --devenv . --machine none         # skip the personal module
dock new manual --devenv . --no-up              # configure, skip autostart
```

Only the selected self-contained Nix file is sent. Dock moves it outside the
remote project into the workspace's private Nix directory, generates a remote
`devenv.local.nix` to compose the modules, and never edits the local checkout
or uploads your local `devenv.local.nix`. This keeps personal choices out of
Git, not hidden from the remote machine or project code. Use leases for secrets.

`dock.autoStart` defaults to `[]`. A nonempty list starts one detached Dock job
running `./dv up` with the named processes after registration and prints its
job ID. Use `dock logs JOB` or `dock cancel JOB`. With the profile above, the
server waits for `dock lease grant lab openai --for 30m`. Changing a local profile
affects future workspaces only. `--machine none` still applies the project's
`remote` profile; `--no-up` suppresses the extra job, not shell hooks.

## Lease consumers

Dock imports its module through the remote `devenv.local.nix`. No import is
needed in your project. The [agent example](devenv.nix) enables OpenCode only
when that module is available, so plain `devenv shell` works locally. To keep
all Dock settings out of Git, use the personal profile above instead.

`dock.opencode.enable` adds `dock-opencode` (job);
`dock.opencode.serve` also adds the workspace server on loopback port 4096.
The server waits for a grant. Its Basic auth user is `opencode`; the generated
password lives in its private `/dev/shm/dock-consumer-*/server-password`
(mode 0600), changes on restart and is not printed in the job log. It uses
a disposable private OpenCode home, so rotation can interrupt work and discard local session state. Keep project
files outside that home. A running Dock job does not prove server readiness.

For other tools, declare a consumer in your personal profile or `devenv.nix`:

```nix
dock.consumers.my-tool = {
  scope = "workspace"; # or "job" for a shell command named my-tool
  provider = "openai";
  importer = "${myAdapter}/bin/import";
  command = [ "${myTool}/bin/my-tool" "serve" ];
};
```

`myAdapter` and `myTool` are packages you supply. An importer receives the
provider's JSON `secret` on stdin and writes the tool's native login under
its private `HOME` in tmpfs. It runs there with output suppressed and a
30-second timeout. After success, the command runs in the project with the
same home and a minimal environment (use absolute package paths). Keep the
command in the foreground. Do not put credentials in Nix values or argv.

Each workspace consumer watches its provider separately. Extending a lease
with unchanged grant JSON keeps the child running. A changed grant replaces
only affected children and homes. Revocation or expiry stops the child and
cleans its home; the watcher waits for another grant. Job consumers require
`DOCK_SECRETS_DIR` and never fall back to workspace credentials. The watcher
checks about every 250 ms. Forced termination can leave copies in tmpfs.
Only OpenAI grants are implemented. Renewal is explicit, not a login refresh.
