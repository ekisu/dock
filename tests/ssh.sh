#!/usr/bin/env bash
# Integration test: isolated SSH daemon, temporary host/user keys, no cloud access.
set -euo pipefail
python3 -IS "$(dirname "$0")/leases.py"
python3 -IS "$(dirname "$0")/consumers.py"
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
if "$dock" auth --profile </dev/null 2>"$tmp/empty"; then exit 1; fi
grep -q 'dock auth --host NAME' "$tmp/empty"
printf '%s\n' "ssh cloud; touch $tmp/unwanted" missing 'ssh cloud' |
    "$dock" auth --profile 2>"$tmp/prompt" | grep -q 'Authenticated via cloud'
grep -q 'no SSH mapping for missing' "$tmp/prompt"
[[ ! -e $tmp/unwanted ]]
mkdir "$tmp/a b"
printf 'export ACTIVATED=yes HOME="%s"\n' "$tmp" >"$tmp/env"
"$dock" new demo --provider codex --host cloud --cwd "$tmp/a b" --source "$tmp/env"
# Retired registrations must not block SSH workspaces or execute commands.
printf '%s\n' '{"browser":{"url":"unused","cwd":"/tmp","revision":"unused"}}' >"$DOCK_HOME/old.json"
"$dock" ls --json | python3 -c 'import json,sys; [w] = json.load(sys.stdin); assert w["name"] == "demo" and w["connected"]'
if "$dock" exec old -- touch "$tmp/unwanted" 2>"$tmp/retired"; then exit 1; fi
grep -q 'dock rm old' "$tmp/retired"
[[ -f "$DOCK_HOME/old.json" && ! -e "$tmp/unwanted" ]]
"$dock" rm old
[[ ! -e "$DOCK_HOME/old.json" ]]
if "$dock" new demo --host other; then exit 1; fi
arg=$'x\\y\n'\''$(exit 9); echo nope'
[[ $("$dock" exec demo -- printf %s "$arg") == "$arg" ]]
[[ $("$dock" exec demo -- sh -c 'echo "$ACTIVATED:$PWD"') == "yes:$tmp/a b" ]]
[[ $(echo stream | "$dock" exec demo -- cat) == stream ]]
# Push honours ignore rules without dropping uncommitted files. Pull is literal.
mkdir -p "$tmp/source/sub dir"
git init -q "$tmp/source"
printf 'ignored\n' >"$tmp/source/.gitignore"
printf 'local\n' >"$tmp/source/ignored"
printf 'tracked\n' >"$tmp/source/tracked"
git -C "$tmp/source" add tracked
echo 'uncommitted' >>"$tmp/source/tracked"
head -c 262144 /dev/urandom >"$tmp/source/sub dir/bin"
chmod +x "$tmp/source/sub dir/bin"
ln -s "$tmp/user" "$tmp/source/link"
"$dock" push demo "$tmp/source" --to "remote data"
dest="$tmp/a b/remote data"
[[ ! -e "$dest/.git" && ! -e "$dest/ignored" && ! -L "$dest/link" ]]
"$dock" pull demo 'remote data' "$tmp/recovered"
cmp "$tmp/source/sub dir/bin" "$tmp/recovered/sub dir/bin"
cmp "$tmp/source/tracked" "$tmp/recovered/tracked"
[[ -x "$tmp/recovered/sub dir/bin" ]]
"$dock" push demo "$tmp/source/tracked" 'literal $PATH'
"$dock" pull demo 'literal $PATH' "$tmp/single"
cmp "$tmp/source/tracked" "$tmp/single"
ln -s "$tmp/single" "$tmp/symlink"
if "$dock" pull demo 'literal $PATH' "$tmp/symlink"; then exit 1; fi
if "$dock" pull demo 'missing' "$tmp/missing-download"; then exit 1; fi
rc=0
"$dock" exec demo -- sh -c 'echo oops >&2; exit 42' 2>"$tmp/stderr" || rc=$?
[[ $rc == 42 && $(cat "$tmp/stderr") == oops ]]
# Exercise the same delta stream used by implicit worktree runs.
helper="$(dirname "$0")/../src/transfer.py"
mkdir "$tmp/mirror"
sync_files() {
    python3 -IS "$helper" sync "$tmp/source" "$tmp/old" "$tmp/new" |
        python3 -IS "$helper" merge "$tmp/mirror" && mv "$tmp/new" "$tmp/old"
}
sync_files
cmp "$tmp/source/tracked" "$tmp/mirror/tracked"
[[ ! -e $tmp/mirror/ignored && ! -e $tmp/mirror/link ]]
echo remote > "$tmp/mirror/tracked"
rm "$tmp/source/sub dir/bin"
echo new > "$tmp/source/new"
sync_files
[[ ! -e "$tmp/mirror/sub dir/bin" && $(cat "$tmp/mirror/new") == new ]]
[[ $(cat "$tmp/mirror/tracked") == remote ]]
echo conflict > "$tmp/source/tracked"
if sync_files; then exit 1; fi
[[ $(cat "$tmp/mirror/tracked") == remote ]]
# A job must outlive its SSH channel, including failure status and literal args.
[[ $(printf text | "$dock" run -w demo -- cat) == text ]]
job=$("$dock" run -w demo -d -- sh -c 'sleep 1; printf %s "$1"; exit 42' _ "$arg")
"$dock" stop demo
rc=0
out=$("$dock" attach "$job") || rc=$?
[[ "$rc" == 42 && "$out" == "$arg" ]]
[[ $("$dock" status "$job") == 'failed 42' ]]
[[ $("$dock" logs "$job") == "$arg" ]]
"$dock" jobs -w demo | grep -F "$job"
cancel=$("$dock" run -w demo -d -- sleep 60)
"$dock" cancel "$cancel"
rc=0
"$dock" attach "$cancel" || rc=$?
[[ $rc == 130 ]]
rc=0
"$dock" run -w demo --for 1s -- sleep 60 || rc=$?
[[ $rc == 124 ]]
"$dock" stop demo
"$dock" ls --json | grep '"connected":false'
"$dock" exec demo -- true
"$dock" stop demo
"$dock" rm demo
if "$dock" new bad --host cloud --cwd "$tmp/missing"; then exit 1; fi
[[ $("$dock" ls --json) == '[]' ]]
echo 'SSH integration passed'
