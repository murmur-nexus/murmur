#!/bin/bash
# measure-effect.sh <e2e-coverage|e2e-proofs> "<op> <number>". Exit 0 met, 1 missed, 2+ not measurable.
measure="${1:-}"; expected="${2:-}"
ws="${workspace:?run from a stage: workspace is not set}"
op="$(printf '%s' "$expected" | sed -n 's/^[[:space:]]*\(>=\|<=\|>\|<\|=\)[[:space:]]*[0-9.]*[[:space:]]*$/\1/p')"
want="$(printf '%s' "$expected" | sed -n 's/^[[:space:]]*\(>=\|<=\|>\|<\|=\)\{0,1\}[[:space:]]*\([0-9][0-9.]*\)[[:space:]]*$/\2/p')"
[ -n "$want" ] || { echo "n/a"; echo "effect_expected \"$expected\" is not a number with an optional operator (>=, >, <=, <, =)" >&2; exit 2; }
[ -n "$op" ] || op=">="
case "$measure" in
  e2e-coverage)
    obs="$ws/observation.md"
    got="$(sed -n 's/^- end to end line coverage on trunk: \([0-9][0-9.]*\)%.*/\1/p' "$obs" 2>/dev/null | head -n 1)"
    [ -n "$got" ] || { echo "n/a"; echo "the observation holds no end to end coverage figure (coverage parameter off, or the gate did not pass)" >&2; exit 2; } ;;
  e2e-proofs)
    [ -d "$ws/main" ] || { echo "n/a"; echo "no clone of trunk at $ws/main" >&2; exit 2; }
    got="$(cd "$ws/main" && { ls tests/e2e_*.rs crates/*/tests/e2e_*.rs 2>/dev/null | xargs -r grep -h -c '#\[test\]' | paste -sd+ | bc 2>/dev/null; })"
    [ -n "$got" ] || got=0 ;;
  *) echo "n/a"; echo "unknown measure \"$measure\"" >&2; exit 2 ;;
esac
echo "$got"
awk -v g="$got" -v w="$want" -v o="$op" 'BEGIN{ r=(o==">=")?(g+0>=w+0):(o==">")?(g+0>w+0):(o=="<=")?(g+0<=w+0):(o=="<")?(g+0<w+0):(g+0==w+0); exit r?0:1 }'
