#!/usr/bin/env bash
#
# Run the workspace test suite.
#
# Why this exists rather than a bare `cargo test --workspace`:
#
#   * `beta-all` turns on every beta feature. `murmur-cli`'s default already includes it, so a bare
#     build has them too; naming it keeps `topology_cmd`, `deploy_cmd` and the `mur new <task>`
#     tests in the run, as in CI's `suite` job, should the default change. Only a
#     `--no-default-features` build compiles them out.
#
#   * `race-windows` turns on the named race windows (crates/capsule-runtime/src/race.rs) that the
#     tests which force a timing hold open. Without it those tests compile out and a fix for a race
#     would go unproven. It is a test-only feature; a release build refuses to compile it.
#
# The runtime refuses to launch a subprocess-capable capsule without a delegated cgroup v2 scope
# (fail-closed; see crates/capsule-runtime/src/cgroup.rs). Each test binary asks systemd for its
# own transient scope the first time it needs a cgroup base, so the tests that need one run under
# a plain `cargo test` regardless of which cgroup the invoking shell sits in.
#
# On a host with no systemd user session the cgroup-dependent tests fail with E-RUN-012; see
# docs/content/reference/resource-limits-manual-verification.md.
#
# The full output is also written to target/test-logs/test-<timestamp>.log, because a full run
# overflows the terminal's scrollback. The log path and the names of any failed tests are printed
# at the end.
#
# Usage:  scripts/test.sh [extra cargo args...]
#         scripts/test.sh -p capsule-runtime          # narrow to one crate
set -uo pipefail

FEATURES="beta-all,race-windows"
cd "$(dirname "$0")/.."

LOG_DIR="target/test-logs"
mkdir -p "$LOG_DIR"
LOG="$PWD/$LOG_DIR/test-$(date +%Y%m%d-%H%M%S).log"

# Raise the soft open-file limit to the hard limit, as nextest does: below 65536, `mur doctor`
# counts W-RUN-016 and every doctor test expecting no warning fails.
ulimit -S -n "$(ulimit -H -n)" 2>/dev/null || true

cargo test --workspace --no-fail-fast --features "$FEATURES" "$@" 2>&1 | tee "$LOG"
status=${PIPESTATUS[0]}

echo
if [ "$status" -ne 0 ]; then
    # Each failed test's captured output: its `---- <name> stdout ----` block, up to the
    # `failures:` list that follows it, capped per test so one noisy test cannot flood the summary.
    echo "Errors:"
    awk -v max=40 '
        /^---- .* ----$/ { inblock = 1; n = 0; print; next }
        inblock && /^failures:$/ { inblock = 0; print ""; next }
        inblock {
            n++
            if (n <= max) print "  " $0
            else if (n == max + 1) print "  ... (truncated, see the log)"
            next
        }
        /^error(\[[A-Z0-9]+\])?: / { print }
    ' "$LOG"
    echo "Failed tests:"
    grep -E '^test .* \.\.\. FAILED$' "$LOG" | sed -E 's/^test (.*) \.\.\. FAILED$/  \1/' || true
    echo "Failed targets:"
    grep -E '^ +`.*`$' "$LOG" || true
    echo
fi
echo "Full log: $LOG"
echo "  search: grep -nE 'panicked|^---- |FAILED' $LOG"
exit "$status"
