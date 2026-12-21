#!/bin/bash
# trunk-tests.sh <clone> <log>   Compiles the tests of the trunk checked out in <clone> as the stages compile them: offline,
# from the vendored dependencies. Exit 0 compiled; 1 not, with the reason on stdout and cargo's whole output in <log>.
here="$(cd "$(dirname "$0")" && pwd)"
cd "${1:?}" || exit 1
# shellcheck source=lib.sh
. "$here/lib.sh"
export RSDLC_HOST=1
stack_env
[ -f Cargo.lock ] || { echo "it holds no Cargo.lock: commit it"; exit 1; }
# Not the project's vendor folder: cargo vendor removes the versions this Cargo.lock does not name, and the capsules of the
# running cards compile from that folder.
RSDLC_VENDOR_DIR="$RSDLC_CACHE/vendor-preflight"
rs_vendor_prepare || exit 1
export CARGO_NET_OFFLINE=true
stack_compile > "${2:?}" && exit 0
why="$(stack_compile_why "$2")"
echo "${why:-cargo gave no error line}"
exit 1
