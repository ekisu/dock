#!/usr/bin/env bash
# Integration test: isolated SSH daemon, temporary host/user keys, no cloud access.
set -euo pipefail
dock=${1:-target/debug/dock}
tmp=$(mktemp -d)
export DOCK_HOME="$tmp/dock" DOCK_SSH_CONFIG="$tmp/client"
cleanup() {
    "$dock" stop demo 2>/dev/null || :
    if [[ -n ${pid:-} ]]; then kill "$pid" 2>/dev/null || :; fi
    rm -rf "$tmp"
}
trap cleanup EXIT
port=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
for key in host user; do
    ssh-keygen -q -t ed25519 -N '' -f "$tmp/$key"
done
cat >"$tmp/server" <<CFG
Port $port
ListenAddress 127.0.0.1
HostKey $tmp/host
PidFile $tmp/pid
AuthorizedKeysFile $tmp/user.pub
StrictModes no
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
DisableForwarding yes
AllowUsers $(id -un)
CFG
echo "[127.0.0.1]:$port $(cat "$tmp/host.pub")" >"$tmp/known"
cat >"$DOCK_SSH_CONFIG" <<CFG
Host cloud
    HostName 127.0.0.1
    Port $port
    IdentityFile $tmp/user
    IdentitiesOnly yes
    BatchMode yes
    UserKnownHostsFile $tmp/known
    StrictHostKeyChecking yes
CFG
"$(command -v sshd)" -D -e -f "$tmp/server" 2>"$tmp/log" &
pid=$!
for _ in {1..100}; do
    [[ -f $tmp/pid ]] && break
    sleep .03
done
[[ -f $tmp/pid ]] || { cat "$tmp/log"; exit 1; }
"$dock" auth codex --host cloud || { cat "$tmp/log"; exit 1; }
if "$dock" auth </dev/null 2>"$tmp/empty"; then exit 1; fi
grep -q 'dock auth --host NAME' "$tmp/empty"
printf '%s\n' "ssh cloud; touch $tmp/unwanted" missing 'ssh cloud' |
    "$dock" auth 2>"$tmp/prompt" | grep -q 'Authenticated via cloud'
grep -q 'no SSH mapping for missing' "$tmp/prompt"
[[ ! -e $tmp/unwanted ]]
mkdir "$tmp/a b"
echo 'export ACTIVATED=yes' >"$tmp/env"
"$dock" new demo --provider codex --host cloud --cwd "$tmp/a b" --source "$tmp/env"
"$dock" ls --json | grep '"connected":true'
if "$dock" new demo --host other; then exit 1; fi
arg=$'x\\y\n'\''$(exit 9); echo nope'
[[ $("$dock" exec demo -- printf %s "$arg") == "$arg" ]]
[[ $("$dock" exec demo -- sh -c 'echo "$ACTIVATED:$PWD"') == "yes:$tmp/a b" ]]
[[ $(echo stream | "$dock" exec demo -- cat) == stream ]]
rc=0
"$dock" exec demo -- sh -c 'echo oops >&2; exit 42' 2>"$tmp/stderr" || rc=$?
[[ $rc == 42 && $(cat "$tmp/stderr") == oops ]]
"$dock" stop demo
"$dock" ls --json | grep '"connected":false'
"$dock" exec demo -- true
"$dock" stop demo
"$dock" rm demo
if "$dock" new bad --host cloud --cwd "$tmp/missing"; then exit 1; fi
[[ $("$dock" ls --json) == '[]' ]]
echo 'SSH integration passed'
