#!/usr/bin/env bash
# Runs `check_<name>.sh`, which builds an example and follows its README. CI does this for every
# `check_*.sh`, so a change to an example's README needs one in its check too.
#
# Usage: .github/example-validation/check-example.sh <name> [tokio|compio]
set -euo pipefail

name=$1
runtime=${2:-tokio}
flags=()
# `--no-default-features` matters only to the sqlite example, whose default is tokio.
[[ $runtime == tokio ]] || flags=(--no-default-features --features "$runtime-rt")

tmp=$(mktemp -d)
log=$tmp/server.log
server=
trap '[[ -z $server ]] || kill -KILL "$server" 2>/dev/null; rm -rf "$tmp"' EXIT

fail() {
    echo "FAIL: $*"
    [[ ! -e $log ]] || { echo "--- server log ---"; cat "$log"; }
    exit 1
}
# Names a failed command that `set -e` would leave silently.
trap 'fail "$BASH_COMMAND"' ERR

listening() { (exec 3<>/dev/tcp/127.0.0.1/9527) 2>/dev/null; }

# build <folder in examples/>: builds the example, and goes to its folder.
build() {
    cd "$(dirname "$0")/../../examples/$1"
    cargo build ${flags[@]+"${flags[@]}"}
}

# Starts the example, and returns once it listens.
start() {
    ! listening || fail "port 9527 is in use"
    # `cargo run` replaces itself with the example, so `$!` is the example's process.
    NO_COLOR=1 cargo run -q ${flags[@]+"${flags[@]}"} >"$log" 2>&1 &
    server=$!
    for _ in {1..100}; do
        kill -0 "$server" 2>/dev/null || fail "the server didn't start"
        ! listening || break
        sleep 0.1
    done
    # A `RUST_LOG` of the check's own may hide this line.
    [[ -n ${RUST_LOG-} ]] || logged "worker(s) on $runtime"
}

# Waits until the server has stopped by itself, with success.
stopped() {
    for _ in {1..100}; do
        kill -0 "$server" 2>/dev/null || break
        sleep 0.1
    done
    ! kill -0 "$server" 2>/dev/null || fail "the server still runs after 10s"
    wait "$server" || fail "the server exited with status $?"
    server=
}

# Stops the server gracefully, as Ctrl-C does.
stop() {
    kill -INT "$server"
    stopped
}

# expect <text> <command..>: runs the command, whose output must contain the text. The command's
# exit status doesn't count, since some examples show errors.
expect() {
    local want=$1 got
    shift
    got=$("$@" 2>&1) || true
    [[ $got == *"$want"* ]] || fail "$*"$'\n'"--- wanted ---"$'\n'"$want"$'\n'"--- got ---"$'\n'"$got"
    echo "ok: $*"
}

# Waits until the server's output contains the text.
logged() {
    for _ in {1..50}; do
        ! grep -qF -- "$1" "$log" || { echo "ok: logged: $1"; return; }
        sleep 0.1
    done
    fail "not logged: $1"
}

# shellcheck source=/dev/null
source "$(dirname "$0")/check_$name.sh"
[[ -z $server ]] || stop
echo "PASS: $name on $runtime"
