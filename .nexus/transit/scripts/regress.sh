#!/bin/bash
# Does a test that passes on trunk fail with this change, in the situation the card names?
# The situation is situation() in .transit/checks.sh, which runs "$@" under that condition.
# The touched and contract-named tests run on trunk and on the result, then once per variation in variations.sh.
# Exit 0 none, 3 regressed ("REGRESSED <package> <test>"), 1 could not compare.
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
export RSDLC_HOST=1
stack_env
checks="$PWD/.transit/checks.sh"
where="in the card's situation"
if ! { [ -f "$checks" ] && grep -Eq '^situation *\(\)' "$checks"; }; then
  checks="$(mktemp)"; printf 'situation() { "$@"; }\n' > "$checks"; where="in an ordinary checkout"
fi
base="$(git merge-base HEAD "origin/$STACK_TRUNK")" || { echo "regression comparison: no merge base with origin/$STACK_TRUNK"; exit 1; }

named() {
  local c
  for c in $(rs_contracts); do
    grep -oE '[A-Za-z0-9_./-]+\.rs' "$c"
    grep -oE '[A-Za-z0-9_]+::[A-Za-z0-9_]+' "$c" | while read -r t; do stack_proof_file "$t"; echo; done
  done | while read -r p; do [ -f "$p" ] && echo "$p"; done
}
files="$({ stack_changed; named; } | grep -v '^$' | sort -u)"
targets="$(printf '%s\n' "$files" | stack_file_targets)"
if [ -z "$targets" ]; then echo "regression comparison: no test belongs to the changed or claimed files"; exit 0; fi
echo "regression comparison, $where, trunk $(git rev-parse --short "$base") against $(git rev-parse --short HEAD):"
printf '%s\n' "$targets" | sed 's/^/  /'

work="${RSDLC_CACHE:?}/regress-${RSDLC_TARGET_KEY:?}"
clone="$PWD"
export_tree() { # export_tree <rev> <dir>   a plain copy of a tree, with this clone's offline cargo settings, which git does not track
  rm -rf -- "$2"; mkdir -p "$2"
  git -C "$clone" archive "$1" | tar -x -C "$2" || return 1
  local f
  for f in .cargo/config.toml .cargo/config; do
    [ -f "$clone/$f" ] && [ ! -f "$2/$f" ] && { mkdir -p "$2/.cargo"; cp "$clone/$f" "$2/$f"; }
  done
  mkdir -p "$2/target"
}
AGAIN='== again, the failed tests only'
runner='filters="$1"; shift
log="$(mktemp)"
"$@" -- $filters 2>&1 | tee "$log"
failed="$(sed -n "s/^test \(.*\) \.\.\. FAILED$/\1/p" "$log" | sed "s/ - should panic$//")"
rm -f "$log"
[ -z "$failed" ] || { echo "== again, the failed tests only"; "$@" -- --exact $failed 2>&1; }
true'
# run_side <side> <package> <target arguments> <test filters>
run_side() {
  local side="$1" pkg="$2" target="$3" filters="$4" feat manifest dir
  manifest="$(cd "$work/$side" && grep -l "^name *= *\"$pkg\"" Cargo.toml crates/*/Cargo.toml 2>/dev/null | head -n 1)"
  feat="$(cd "$work/$side" && stack_features "$manifest")"
  # --target-dir, not CARGO_TARGET_DIR: tests must not see a variable the situation does not set.
  dir="--target-dir $work/target-$side"
  if [ "$intree" = 1 ]; then
    dir=""; mkdir -p "$work/target-$side"; rm -rf -- "$work/$side/target"; ln -s "$work/target-$side" "$work/$side/target"
  fi
  ( cd "$work/$side" && env -u CARGO_TARGET_DIR bash -c '. "$1"; shift; situation "$@"' _ "$sit" \
      bash -c "$runner" _ "$filters" cargo test $dir -p "$pkg" $feat $target --no-fail-fast 2>&1 </dev/null )
  if [ "$intree" = 1 ]; then rm -f -- "$work/$side/target"; mkdir -p "$work/$side/target"; fi
}
first_run() { awk -v m="$AGAIN" '$0 == m { exit } { print }'; }
second_run() { awk -v m="$AGAIN" 'on { print } $0 == m { on = 1 }'; }
passed() { sed -n 's/^test \(.*\) \.\.\. ok$/\1/p' | sed 's/ - should panic$//' | sort -u; }
failed() { sed -n 's/^test \(.*\) \.\.\. FAILED$/\1/p' | sed 's/ - should panic$//' | sort -u; }

export_tree "$base" "$work/base" && export_tree HEAD "$work/result" || { echo "regression comparison: could not copy the trees"; exit 1; }
regressed=""; compared=0
# compare [<variation>]: trunk, then the result.
compare() {
  local var="${1:-}" under="" pkg target mods filters m before was_ok both after bad again
  [ -z "$var" ] || under=" (under $var)"
  while IFS=$'\t' read -r pkg target; do
    mods="$(printf '%s\n' "$targets" | awk -F'\t' -v p="$pkg" -v t="$target" '$1==p && $2==t {print $3}')"
    filters=""
    printf '%s\n' "$mods" | grep -qx -- - || filters="$(for m in $mods; do printf '%s:: ' "$m"; done)"
    before="$(run_side base "$pkg" "$target" "$filters" | first_run)"
    was_ok="$(printf '%s\n' "$before" | passed)"
    if [ -z "$was_ok" ]; then
      if printf '%s\n' "$before" | grep -q '^test result:'; then echo "  $pkg $target$under: no test passes on trunk here"; continue; fi
      if printf '%s\n' "$before" | grep -q 'no test target named'; then echo "  $pkg $target$under: new with this change"; continue; fi
      printf '%s\n' "$before" | tail -n 15
      if [ -n "$var" ]; then echo "  $pkg $target$under: NOT RUN, it does not run on trunk there"; continue; fi
      echo "regression comparison: $pkg $target did not run on trunk in the card's situation"; exit 1
    fi
    both="$(run_side result "$pkg" "$target" "$filters")"
    after="$(printf '%s\n' "$both" | first_run)"
    if ! printf '%s\n' "$after" | grep -q '^test result:'; then
      printf '%s\n' "$after" | tail -n 15
      regressed="$regressed$pkg (none of $target runs with the change)$under"$'\n'; continue
    fi
    compared=$((compared + $(printf '%s\n' "$was_ok" | grep -c .)))
    bad="$(comm -12 <(printf '%s\n' "$was_ok") <(printf '%s\n' "$after" | failed))"
    echo "  $pkg $target$under: $(printf '%s\n' "$was_ok" | grep -c .) pass on trunk; $(printf '%s' "$bad" | grep -c .) of them fail with the change"
    [ -n "$bad" ] || continue
    again="$(printf '%s\n' "$both" | second_run | failed)"
    bad="$(comm -12 <(printf '%s\n' "$bad") <(printf '%s\n' "$again"))"
    [ -z "$bad" ] || regressed="$regressed$(printf '%s\n' "$bad" | sed "s/.*/$pkg &$under/")"$'\n'
    printf '%s\n' "$after" | grep -m3 -A1 'panicked at'
  done < <(printf '%s\n' "$targets" | cut -f1,2 | sort -u)
}
sit="$checks"; intree=0
compare

if [ -z "$(printf '%s' "$regressed" | grep .)" ] && [ -f "$RS_HERE/variations.sh" ]; then
  # shellcheck source=variations.sh
  . "$RS_HERE/variations.sh"
  sit="$(mktemp)"
  for v in $VARIATIONS; do
    printf '. %q\nsituation() { variation_%s "$@"; }\n' "$RS_HERE/variations.sh" "$v" > "$sit"
    intree=0; case " ${VARIATIONS_IN_TREE_TARGET:-} " in *" $v "*) intree=1 ;; esac
    started=$SECONDS
    echo "variation $v:"
    compare "$v"
    echo "variation $v took $((SECONDS - started)) s"
  done
  rm -f -- "$sit"
fi
rm -rf -- "$work/base" "$work/result"

if [ -n "$(printf '%s' "$regressed" | grep .)" ]; then
  printf '%s' "$regressed" | grep . | sed 's/^/REGRESSED /'
  exit 3
fi
echo "regression comparison: nothing that passes on trunk fails with the change ($compared tests compared)"
exit 0
