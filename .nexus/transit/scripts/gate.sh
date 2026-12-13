#!/bin/bash
# gate.sh capsule|host: deterministic checks. Writes .transit/gate.md; exits 0 only when all pass.
cd "$(git rev-parse --show-toplevel)" || exit 2
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
mode="${1:-capsule}"
withcov=0; [ "$mode" = review ] && { mode=capsule; withcov=1; }   # `review`: the capsule gate plus the coverage ratchet
[ "$mode" = host ] && export RSDLC_HOST=1
stack_env
mkdir -p .transit
# Exit 1 when coverage is below the floor.
coverage_check() {
  local pct floor; pct="$(stack_coverage capsule 2>.transit/coverage.err)"; floor="$(cat .transit/coverage-floor 2>/dev/null)"
  [ -n "$pct" ] || { echo "coverage could not be measured here: $(head -n 1 .transit/coverage.err)"; return 0; }   # Verify, on the host, refuses a card whose coverage cannot be measured
  echo "end to end line coverage: $pct% (trunk floor ${floor:-none}%)"
  if [ -n "$floor" ] && awk -v p="$pct" -v f="$floor" 'BEGIN{exit !(p+0.5 < f)}'; then
    echo "BELOW THE FLOOR. Least covered files:"; sed 's/^/  /' .transit/coverage-files.txt
    echo "Write regress proofs (tests/regress_*.rs) that run the real program through the uncovered paths of those files, commit them, and run this again."
    return 1
  fi
  return 0
}
if [ "${2:-}" = coverage ]; then coverage_check; exit $?; fi
{ [ "$RSDLC_COVERAGE" = on ] && ! stack_scoped; } || withcov=0   # coverage needs the whole suite, and the ratchet is opt in
out=.transit/gate.md
: > "$out"
fail=0
busy=0
say() { printf '%s\n' "$*" >> "$out"; }
failed_tests() { # the names of the failing tests in a nextest or `cargo test` log, one per line
  { sed -nE 's/^ *(TRY [0-9]+ )?(FAIL|TIMEOUT|SIGSEGV|SIGABRT|SIGKILL|LEAK-FAIL) \[[^]]*\] +(\([^)]*\) +)?(.+)$/\4/p' "$1"
    grep -qE '(FAIL|TIMEOUT) \[' "$1" || sed -nE 's/^test (.+) \.\.\. FAILED$/\1/p' "$1"
    sed -n '/^failures:$/,/^test result:/ s/^    \([A-Za-z0-9_:]*\)$/\1/p' "$1"; } | sort -u   # `cargo test -q` names them only here
}
step() { # step <name> <command...>  a failure keeps every failing test's name and the last lines of the output
  local name="$1" log names; shift
  log="$(mktemp)"
  if "$@" > "$log" 2>&1; then say "PASS  $name"; else
    say "FAIL  $name"
    names="$(failed_tests "$log")"
    [ -n "$names" ] && { say "      failing tests ($(printf '%s\n' "$names" | wc -l)):"; printf '%s\n' "$names" | sed 's/^/        /' >> "$out"; }
    tail -n 12 "$log" | sed 's/^/      /' >> "$out"; fail=1
  fi
  rm -f "$log"
}

problems="$(stack_orphans; stack_unclassified)"
[ -z "$problems" ] || { say "FAIL  new test files"; printf '%s\n' "$problems" | sed 's/^/      /' >> "$out"; fail=1; }
say "NOTE  tests added: $(rs_new_tests | grep -c .), removed: $(rs_removed_test_count)"
marked="$(rs_conflict_markers)"
[ -z "$marked" ] || { say "FAIL  conflict markers are still in: $marked"; fail=1; }
step "format" stack_fmt
if stack_scoped; then
  step "lint (changed packages)" stack_lint_affected
  step "affected tests (the full suite runs in CI)" stack_test_fast
  stack_affected | sed 's/^/NOTE  affected: /' >> "$out"
else
  step "lint" stack_lint
  step "compile" stack_compile
  step "tests (no host access, no perf)" stack_test_fast
fi

if rows="$(stack_missing_class_rows)"; then
  [ -z "$rows" ] || printf '%s\n' "$rows" | sed 's/^/NOTE  test class rows /' >> "$out"
else
  say "FAIL  test class rows"; printf '%s\n' "$rows" | sed 's/^/      /' >> "$out"; fail=1
fi

if [ "$mode" = host ]; then
  step "isolation proofs (${STACK_NS_PREFIX}*)" stack_test_ns
  plog="$(mktemp)"
  # A card that changes no code cannot change performance, so perf proofs are skipped.
  codechanged="$(git diff --name-only "origin/$STACK_TRUNK" 2>/dev/null | grep -Ev "$STACK_PROTECTED_RE|$STACK_REGISTRY_RE" | head -n 1)"
  perfnew="$(git diff "origin/$STACK_TRUNK" 2>/dev/null | grep -E "^\+.*fn ${STACK_PERF_PREFIX}" | head -n 1)"
  if stack_scoped; then say "SKIP  lasting perf proofs: only this card's own claims are measured (full_suite: ci)"
  elif [ -z "$codechanged" ] && [ -z "$perfnew" ]; then say "SKIP  perf proofs: this card changes no code and adds no perf proof"
  elif stack_test_perf > "$plog" 2>&1; then say "PASS  perf proofs, alone (${STACK_PERF_PREFIX}*)"
  else
    prc=$?
    if [ "$prc" = 75 ]; then say "BUSY  perf proofs: $(grep '^BUSY' "$plog" | head -n 1)"; busy=1
    else say "FAIL  perf proofs, alone (${STACK_PERF_PREFIX}*)"; tail -n 12 "$plog" | sed 's/^/      /' >> "$out"; fail=1; fi
  fi
  rm -f "$plog"
fi

if [ "$withcov" = 1 ]; then
  cov="$(coverage_check)" || { fail=1; say "FAIL  coverage"; printf '%s\n' "$cov" | sed 's/^/      /' >> "$out"; }
  [ "$fail" = 0 ] && say "PASS  coverage: $(printf '%s' "$cov" | head -n 1)"
fi
say ""
if [ "$fail" != 0 ]; then say "GATE FAIL ($mode)"
elif [ "$busy" != 0 ]; then say "GATE BUSY ($mode): everything else passed; rerun when the host is quiet"
else
  say "GATE PASS ($mode)"
  # preset.yaml requires this heading, so test output above is indented to never look like one.
  say ""; say "## Passed"
fi
cat "$out"
[ "$fail" != 0 ] && exit 1
[ "$busy" != 0 ] && exit 75
exit 0
