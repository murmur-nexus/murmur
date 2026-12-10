#!/usr/bin/env bash
# check-beta-built-in.sh: a `mur` has every beta feature built in, and the runtime flag is what
# gates `mur deploy`.
#
# A default build of murmur-cli (every release, `cargo install murmur-cli`, `cargo build`)
# includes every beta feature, so a new user gets `mur deploy` with `mur beta enable mur-deploy`
# alone. This script takes the route that user takes, through the binary only, from an empty
# `HOME` and an empty working directory:
#
#   a. `mur beta list` exits 0, lists mur-new, mur-deploy and mur-topology as `built in`, and
#      prints no "does not include" block.
#   b. `mur deploy run --help` is refused (exit 1) naming `mur beta enable mur-deploy`.
#   c. `mur beta enable mur-deploy` exits 0.
#   d. `mur deploy run --help` exits 0 and shows `--host`, and `mur destroy --help` exits 0.
#
# Run from anywhere:
#   scripts/check-beta-built-in.sh target/release/mur
# Exit codes: 0 every check passed; 1 a check failed, named on stderr with the command's output;
# 2 usage error.
set -euo pipefail

if [ "$#" -ne 1 ]; then
    echo "usage: $0 <path to mur>" >&2
    exit 2
fi
if [ ! -x "$1" ] || [ -d "$1" ]; then
    echo "usage: $0 <path to mur>: $1 is not an executable file" >&2
    exit 2
fi
mur=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")

scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir -p "$scratch/home" "$scratch/work"
# Nothing from this environment may point the binary at another config or store.
for var in $(compgen -e | grep '^MURMUR_' || true); do
    unset "$var"
done
export HOME="$scratch/home"
cd "$scratch/work"

stdout="$scratch/stdout"
stderr="$scratch/stderr"
code=0

# Runs `mur <args>`, keeping its exit code in $code and its output in $stdout / $stderr.
run() {
    code=0
    "$mur" "$@" >"$stdout" 2>"$stderr" || code=$?
}

# Prints the failed check, the command and its output, and exits 1.
fail() {
    local check=$1 command=$2 why=$3
    {
        echo "FAIL: check $check: \`mur $command\` $why"
        echo "--- exit code: $code"
        echo "--- stdout:"
        cat "$stdout"
        echo "--- stderr:"
        cat "$stderr"
    } >&2
    exit 1
}

# a. Every beta feature is built in.
run beta list
[ "$code" -eq 0 ] || fail a "beta list" "exited $code, not 0"
for name in mur-new mur-deploy mur-topology; do
    line=$(grep -E "^[[:space:]]*${name}[[:space:]]" "$stdout" || true)
    [ -n "$line" ] || fail a "beta list" "lists no $name row"
    case "$line" in
    *"built in"*) ;;
    *) fail a "beta list" "does not list $name as built in: $line" ;;
    esac
done
if grep -q "does not include" "$stdout"; then
    fail a "beta list" "says this build does not include a beta feature"
fi
echo "ok: a. mur beta list shows mur-new, mur-deploy and mur-topology built in"

# b. The flag is off in an empty HOME, so the gate refuses deploy and names the enable.
run deploy run --help
[ "$code" -eq 1 ] || fail b "deploy run --help" "exited $code before the flag was set, not 1"
grep -qF "mur beta enable mur-deploy" "$stderr" ||
    fail b "deploy run --help" "was refused without naming \`mur beta enable mur-deploy\`"
echo "ok: b. mur deploy run --help is refused until mur-deploy is enabled"

# c. The user's one step.
run beta enable mur-deploy
[ "$code" -eq 0 ] || fail c "beta enable mur-deploy" "exited $code, not 0"
echo "ok: c. mur beta enable mur-deploy exits 0"

# d. With the flag on, deploy and destroy parse.
run deploy run --help
[ "$code" -eq 0 ] || fail d "deploy run --help" "exited $code after the enable, not 0"
grep -qF -- "--host" "$stdout" || fail d "deploy run --help" "printed no --host option"
run destroy --help
[ "$code" -eq 0 ] || fail d "destroy --help" "exited $code after the enable, not 0"
echo "ok: d. mur deploy run --help and mur destroy --help work after the enable"
