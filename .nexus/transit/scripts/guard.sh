#!/bin/bash
# Guard: the hashed files are unchanged and no passing test now fails (else exit 99, back to Build).
# Then builds the only things Verify gets: trunk and result sources without git, their programs and the contract.
cd "${workspace:?}" || exit 1
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
export RSDLC_HOST=1
stack_env
rs_regress_own
P="$(rs_project)"; D="$(rs_data)"
mkdir -p "$D/evidence/$number" .transit
fail() { rs_note "Guard refused: $(printf '%s' "$*" | tr '\n' ' ' | cut -c1-900)"; printf 'Guard refused: %s\n' "$*" >&2; exit 99; }
broke() { rs_note "Guard could not finish: $(printf '%s' "$*" | tr '\n' ' ' | cut -c1-900)"; printf 'Guard could not finish: %s\n' "$*" >&2; exit 1; }

reviewed="$(git rev-parse HEAD)"   # before any rebase: the commit Review read and a person ran at Host
rs_fetch_trunk 2>.transit/fetch.err || broke "cannot fetch $STACK_TRUNK: $(rs_why .transit/fetch.err)"
if [ -n "$(git rev-list HEAD..origin/$STACK_TRUNK 2>/dev/null | head -n 1)" ]; then
  if ! rs_rebase; then
    # A text conflict goes back to Build with the markers in the files.
    conflicted="$(rs_rebase_keep_markers)" || broke "the branch does not rebase onto $STACK_TRUNK and Build cannot resolve it: $conflicted. Re-plan it on the new trunk: nexus transit restart $number Plan"
    rs_changelog_keep
    fail "merge conflict with $STACK_TRUNK, which moved under this card, in: $conflicted. The branch is now on the new $STACK_TRUNK with the conflict markers committed. Edit those files so both changes are kept, remove every marker, run the gate and commit."
  fi
fi
[ -z "$(git status --porcelain)" ] || fail "uncommitted files in the clone: the change is not what was reviewed. Commit or remove them."
marked="$(rs_conflict_markers)"
[ -z "$marked" ] || fail "conflict markers are still in: $marked"

seal="$(rs_verify_seal "$D/seals/$card_id.manifest")" || fail "$seal"
held="$(rs_committed_contracts)"
[ -z "$held" ] || fail "a contract is in a commit and would reach the remote: $(tr '\n' ';' <<< "$held") Take it out of the commit that added it (git reset --soft to the commit before, then commit the rest again)."

regress="$(bash "$RS_HERE/regress.sh")"; rrc=$?
printf '%s\n' "$regress"
case "$rrc" in
  0) ;;
  3) fail "tests that pass on $STACK_TRUNK fail with this change: $(printf '%s' "$regress" | grep '^REGRESSED' | sed 's/^REGRESSED //' | head -n 12 | tr '\n' ';') Make them behave as on $STACK_TRUNK. If the card names a situation, it is the function situation() in .transit/checks.sh; a name after 'under' is the function variation_<name> in .transit/variations.sh." ;;
  *) broke "the regression comparison could not run: $(printf '%s' "$regress" | tail -n 1)" ;;
esac

: "${RSDLC_VERIFY_DIR:?board.conf sets no RSDLC_VERIFY_DIR}"
bundle="$RSDLC_VERIFY_DIR/bundles/$card_id"
case "$bundle" in /tmp/*|/private/tmp/*) broke "the verify folder $bundle is under /tmp, which a capsule cannot be granted" ;; esac
rm -rf -- "$bundle"
mkdir -p "$bundle/criteria" "$RSDLC_VERIFY_DIR/work" || broke "cannot create $bundle"
base="$(git merge-base HEAD "origin/$STACK_TRUNK")" || broke "no merge base with origin/$STACK_TRUNK"
clone="$PWD"
export_tree() { # export_tree <rev> <dir>
  mkdir -p "$2" && git -C "$clone" archive "$1" | tar -x -C "$2" || return 1
  local f
  for f in .cargo/config.toml .cargo/config; do
    [ -f "$clone/$f" ] && [ ! -f "$2/$f" ] && { mkdir -p "$2/.cargo"; cp "$clone/$f" "$2/$f"; }
  done
  return 0
}
export_tree "$base" "$bundle/main" && export_tree HEAD "$bundle/result" || broke "could not copy the source trees"
work="$(rs_regress_dir)" || broke "the regression comparison has no folder"
for side in main result; do
  mkdir -p "$bundle/bin/$side"
  log="$(mktemp)"; msgs="$(mktemp)"
  if ! (cd "$bundle/$side" && env -u CARGO_TARGET_DIR cargo build --workspace --bins --target-dir "$work/target-$side" --message-format=json >"$msgs" 2>"$log"); then
    why="$(grep -E '^error' "$log" | head -n 4 | tr '\n' ' ')"; rm -f "$log" "$msgs"
    [ "$side" = result ] && fail "the change does not build: $why"
    broke "$STACK_TRUNK does not build: $why"
  fi
  jq -r 'select(.reason=="compiler-artifact" and .executable!=null and (.target.kind|index("bin"))) | .executable' "$msgs" 2>/dev/null |
    while read -r exe; do cp -- "$exe" "$bundle/bin/$side/"; done
  rm -f "$log" "$msgs"
  rm -rf -- "$bundle/$side/target"
done
cp "$RS_CONTRACT" "$bundle/criteria/contract.md" || broke "could not copy the contract, so Verify has no criteria"
cp "$RS_HERE/variations.sh" "$bundle/variations.sh" || broke "could not copy variations.sh for Verify"
printf '%s\n' "$regress" | grep -E '^variation | \(under ' > "$D/evidence/$number/variations.log" || true
host="$(rs_host_record "$reviewed" "$bundle")"; [ -z "$host" ] || rs_note "Guard: $host"

# A script writes the pull request body, so no model composes it.
{
  echo "## Tests"; echo
  echo "Added $(rs_new_tests | grep -c .), removed $(rs_removed_test_count). $(stack_where_suite_runs)"
  rs_new_tests | while read -r f fn; do printf '%s\n' "- $f::$fn"; done
  echo
  changed="$(rs_changed_unit_tests)"
  changed_files="$(git diff -U0 "origin/$STACK_TRUNK" -- ':(glob)**/tests/**' ':(glob)tests/**' 2>/dev/null | awk '/^--- a\//{f=substr($2,3); next} /^@@/{split($2,a,","); o=substr(a[1],2)+0; next} /^---/{next} /^-/{ if ($0 !~ /^-[ \t]*$/) print f ":" o ": " substr($0,2); o++ }')"
  if [ -n "$changed$changed_files" ]; then
    echo "## Existing tests changed"; echo
    echo "These lines of tests that trunk already holds were changed or removed (the old line, as on trunk). Check that no assertion was weakened."; echo
    echo '```'; printf '%s\n%s\n' "$changed" "$changed_files" | grep . | head -n 60; echo '```'; echo
  fi
  if grep -q '^## Findings' .transit/verdict.md 2>/dev/null; then awk '/^## Findings/{p=1} p' .transit/verdict.md | grep -v '^Track:'; fi
  rs_release_note_block
  printf '\n---\n`transit/%s`\n' "$card_id"
} > .transit/pr-body.md
cp .transit/*.md "$D/evidence/$number/" 2>/dev/null || true
rs_deliver guard "guarded:$(git rev-parse HEAD)"
rs_note "Guarded $(git rev-parse --short HEAD): the sealed files are intact, nothing that passes on $STACK_TRUNK fails, and Verify has its folder."
exit 0
