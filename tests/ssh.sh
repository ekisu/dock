#!/usr/bin/env bash
# Integration test: isolated SSH daemon, temporary host/user keys, no cloud access.
set -euo pipefail
python3 -IS "$(dirname "$0")/leases.py"
python3 -IS "$(dirname "$0")/consumers.py"
python3 -IS "$(dirname "$0")/transfer_safety.py"
dock=${1:-target/debug/dock}
tmp=$(mktemp -d)
export DOCK_HOME="$tmp/dock" DOCK_SSH_CONFIG="$tmp/client"
cleanup() {
    for name in demo parallel-a parallel-b; do
        "$dock" stop "$name" 2>/dev/null || :
    done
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
start_sshd() {
    "$(command -v sshd)" -D -e -f "$tmp/server" 2>"$tmp/log" &
    pid=$!
    for _ in {1..100}; do
        [[ -f $tmp/pid ]] && break
        sleep .03
    done
    [[ -f $tmp/pid ]] || { cat "$tmp/log"; exit 1; }
}
stop_sshd() {
    kill "$pid"
    wait "$pid" || :
    rm -f "$tmp/pid"
}
start_sshd
mkdir "$tmp/a b"
printf 'export ACTIVATED=yes HOME="%s"\n' "$tmp" >"$tmp/env"
"$dock" new demo --provider codex --host cloud --cwd "$tmp/a b" --source "$tmp/env"
# Retired registrations must not block SSH workspaces or execute commands.
printf '%s\n' '{"browser":{"url":"unused","cwd":"/tmp","revision":"unused"}}' >"$DOCK_HOME/old.json"
"$dock" ls --json | python3 -c 'import json,sys; [w] = json.load(sys.stdin); assert w["name"] == "demo" and w["connected"] and w["cwd"] == sys.argv[1] and w["source"] == sys.argv[2] and w["environment"] is None and w["revision"] is None' "$tmp/a b" "$tmp/env"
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
"$dock" info demo --json | python3 -c 'import json,os,sys; d=json.load(sys.stdin); assert d["name"] == "demo" and d["connected"] and d["cwd"] == sys.argv[1] and d["source"] == sys.argv[2] and d["environment"] is None and d["revision"] is None and d["remoteCwd"] == os.path.realpath(sys.argv[1]) and d["arch"] and d["cpus"] > 0 and d["memoryBytes"] > 0' "$tmp/a b" "$tmp/env"
"$dock" info demo | grep -q '^cpus: '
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
printf 'linked payload\n' >"$tmp/link-target"
ln -s "$tmp/link-target" "$tmp/source/link"
if "$dock" push demo "$tmp/source" --to "remote data" 2>"$tmp/push-symlink"; then exit 1; fi
grep -q 'symlink' "$tmp/push-symlink"
grep -q 'link' "$tmp/push-symlink"
"$dock" push demo "$tmp/source" --dereference --to "remote data"
dest="$tmp/a b/remote data"
[[ ! -e "$dest/.git" && ! -e "$dest/ignored" ]]
[[ ! -L "$dest/link" && -f "$dest/link" ]]
cmp "$tmp/link-target" "$dest/link"
"$dock" pull demo 'remote data' "$tmp/recovered"
cmp "$tmp/source/sub dir/bin" "$tmp/recovered/sub dir/bin"
cmp "$tmp/source/tracked" "$tmp/recovered/tracked"
cmp "$tmp/link-target" "$tmp/recovered/link"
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
"$dock" status "$job" --json | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["job"] == sys.argv[1] and d["state"] == "failed" and d["exitCode"] == 42' "$job"
"$dock" jobs -w demo --json | python3 -c 'import json,sys; items=json.load(sys.stdin); [i]=[x for x in items if x["job"] == sys.argv[1]]; assert i["workspace"] == "demo" and i["state"] == "failed" and i["exitCode"] == 42' "$job"
json_out=$("$dock" run -w demo -d --json -- sh -c 'printf json-ok')
[[ "$json_out" != *$'\n'* ]]
json_job=$(python3 -c 'import json,sys; d=json.loads(sys.argv[1]); assert d["workspace"] == "demo" and d["job"].startswith("demo:"); print(d["job"])' "$json_out")
[[ $("$dock" attach "$json_job") == 'json-ok' ]]
"$dock" status "$json_job" --json | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["job"] == sys.argv[1] and d["state"] == "completed" and d["exitCode"] == 0' "$json_job"
if "$dock" run -w demo --json -- true; then exit 1; fi
# attach must outlive an outage, resume without repeating output, and keep an
# exit code that SSH also uses for its own failures.
job=$("$dock" run -w demo -d -- sh -c 'echo before; sleep 4; echo after; exit 255')
"$dock" attach "$job" >"$tmp/followed" 2>"$tmp/followed.err" &
attached=$!
for _ in {1..100}; do
    [[ -s $tmp/followed ]] && break
    sleep .05
done
stop_sshd
"$dock" stop demo
sleep 2
start_sshd
rc=0
wait "$attached" || rc=$?
[[ $rc == 255 && $(cat "$tmp/followed") == $'before\nafter' ]] || { cat "$tmp/followed" "$tmp/followed.err"; exit 1; }
grep -q 'connection lost; reconnecting' "$tmp/followed.err"
# Without a first connection there is nothing to resume, so it fails at once.
"$dock" stop demo
stop_sshd
rc=0
SECONDS=0
"$dock" attach "$job" 2>/dev/null || rc=$?
[[ $rc == 255 && $SECONDS -lt 10 ]]
start_sshd
cancel=$("$dock" run -w demo -d -- sleep 60)
"$dock" cancel "$cancel"
rc=0
"$dock" attach "$cancel" || rc=$?
[[ $rc == 130 ]]
"$dock" status "$cancel" --json | python3 -c 'import json,sys; d=json.load(sys.stdin); assert d["job"] == sys.argv[1] and d["state"] == "cancelled" and d["exitCode"] == 130' "$cancel"
rc=0
"$dock" run -w demo --for 1s -- sleep 60 || rc=$?
[[ $rc == 124 ]]
"$dock" stop demo
"$dock" ls --json | grep '"connected":false'
# Concurrent clients on one workspace must share a single explicitly created
# master instead of racing to become the control master.
exec_pids=()
for i in {1..12}; do
    "$dock" exec demo -- sh -c 'printf "%s" "$1"' _ "$i" \
        >"$tmp/exec-$i.out" 2>"$tmp/exec-$i.err" &
    exec_pids+=("$!")
done
for i in {1..12}; do
    wait "${exec_pids[$((i - 1))]}" || { cat "$tmp/exec-$i.err"; exit 1; }
    [[ $(cat "$tmp/exec-$i.out") == "$i" ]]
done
"$dock" stop demo
"$dock" rm demo
if "$dock" new bad --host cloud --cwd "$tmp/missing"; then exit 1; fi
[[ $("$dock" ls --json) == '[]' ]]
# Two different names must provision concurrently: each source gate waits for
# the other's marker with a timeout, which a DOCK_HOME-wide lock prevents.
gate() {
    local self=$1 other=$2
    cat >"$tmp/$self" <<EOF
if [ ! -e "$tmp/$self.ready" ]; then
    : > "$tmp/$self.ready"
    n=0
    while [ ! -e "$tmp/$other.ready" ]; do
        n=\$((n + 1))
        if [ "\$n" -ge 100 ]; then
            echo "timed out waiting for parallel dock new" >&2
            exit 1
        fi
        sleep 0.05
    done
fi
EOF
}
gate gate-a gate-b
gate gate-b gate-a
"$dock" new parallel-a --host cloud --cwd "$tmp/a b" --source "$tmp/gate-a" \
    >"$tmp/new-a.out" 2>"$tmp/new-a.err" &
new_a=$!
"$dock" new parallel-b --host cloud --cwd "$tmp/a b" --source "$tmp/gate-b" \
    >"$tmp/new-b.out" 2>"$tmp/new-b.err" &
new_b=$!
wait "$new_a" || { cat "$tmp/new-a.err"; exit 1; }
wait "$new_b" || { cat "$tmp/new-b.err"; exit 1; }
[[ $("$dock" exec parallel-a -- printf %s a) == a ]]
[[ $("$dock" exec parallel-b -- printf %s b) == b ]]
"$dock" stop parallel-a
"$dock" stop parallel-b
"$dock" rm parallel-a
"$dock" rm parallel-b
[[ $("$dock" ls --json) == '[]' ]]
echo 'SSH integration passed'
