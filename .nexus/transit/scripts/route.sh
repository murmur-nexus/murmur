#!/bin/bash
# Route: rebases onto main; creates child cards on a split; otherwise picks the Review track and hashes the
# contract and Plan's tests. Exit 99 (the branch does not rebase) goes back to Plan.
route_check() (
  # Check exits: 0 sealed, 1 waiting for split children, 2 broken.
  # shellcheck source=lib.sh
  . "$(dirname "$0")/lib.sh"
  P="$(rs_project_from_workspace)"
  kids="$(rs_data)/seals/$card_id.children"
  if [ ! -f "$kids" ]; then
    echo "sealed"; exit 0
  fi
  all="$(nexus transit ls --all --json --project "$P" 2>/dev/null)" || exit 2
  open=""
  for n in $(cat "$kids"); do
    st="$(printf '%s' "$all" | jq -r --argjson n "$n" '.[] | select(.card.number==$n) | if .card.archivedAt then "Done" else .card.stage end')"
    [ "$st" = "Done" ] || open="$open #$n($st)"
  done
  if [ -z "$open" ]; then
    nexus transit mv "$card_id" Done --yes --project "$P" --reason "split parent: every child card is Done" >/dev/null 2>&1 || exit 2
    exit 1
  fi
  exit 1
)
[ "${1:-}" = check ] && { route_check; exit $?; }
cd "${workspace:?}" || exit 1
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
export RSDLC_HOST=1
stack_env
T="$(rs_board)"; P="$(rs_project)"; D="$(rs_data)"
mkdir -p "$D/seals" .transit
# Exit 99 returns the card to Plan; exit 1 stalls it.
refuse() { # refuse <text...>   returns the card to Plan with the whole text as the note
  printf '%s\n' "$*" > .transit/seal-refusal.md
  rs_note "Route refused this card: $(printf '%s' "$*" | tr '\n' ' ' | cut -c1-900)"
  printf 'Route refused: %s\n' "$*" >&2
  exit 99
}
broke() { # broke <text...>   the script itself failed; no route, the card stalls
  rs_note "Route could not run: $(printf '%s' "$*" | tr '\n' ' ' | cut -c1-900)"
  printf 'Route could not run: %s\n' "$*" >&2
  exit 1
}

grep -qx '.transit/' .git/info/exclude 2>/dev/null || echo '.transit/' >> .git/info/exclude
grep -qx '*.profraw' .git/info/exclude 2>/dev/null || echo '*.profraw' >> .git/info/exclude   # coverage output must never make a clone "dirty"

rs_fetch_trunk 2>.transit/fetch.err || broke "cannot fetch $STACK_TRUNK: $(rs_why .transit/fetch.err)"
if [ -n "$(git rev-list HEAD..origin/$STACK_TRUNK 2>/dev/null | head -n 1)" ]; then
  rs_rebase --autostash || { git rebase --abort >/dev/null 2>&1; refuse "The card's branch does not rebase onto $STACK_TRUNK: it changed files Plan changed. Plan again from the current $STACK_TRUNK."; }
fi
echo "export RSDLC_TRUNK=$STACK_TRUNK" > .transit/env.sh

vend="$(rs_vendor_prepare)" || broke "$vend"

if [ -f "$D/seals/$card_id.children" ]; then
  rs_deliver split "split:$(tr '\n' ',' < "$D/seals/$card_id.children" | sed 's/,$//')"; exit 0
fi
if grep -qi '^Split: *yes' .transit/plan.md 2>/dev/null; then
  files="$(ls .transit/split/*.md 2>/dev/null | sort | head -n 6)"
  [ -n "$files" ] || broke "plan.md says Split: yes but .transit/split/ holds no child briefs."
  prev=""; nums=""
  for f in $files; do
    title="$(grep -m1 '^# ' "$f" | sed 's/^# *//')"
    body="$(grep -v '^# ' "$f")"
    [ -n "$title" ] && [ -n "$body" ] || broke "child brief $f needs a '# title' line and a request body."
    args=(--field "request=$body" --field kind=child --field "parent=$number" --epic "card-$number")
    [ -n "$prev" ] && args+=(--depends-on "$prev")
    out="$(nexus transit add "$title" "${args[@]}" --project "$P" 2>&1)" || broke "could not add child card: $out"
    n="$(printf '%s' "$out" | sed -n 's/^created *card \([0-9]*\).*/\1/p' | head -n 1)"
    prev="$n"; nums="$nums $n"
  done
  printf '%s\n' $nums > "$D/seals/$card_id.children"
  rs_deliver split "split:$(printf '%s' "$nums" | sed 's/^ //; s/ /,/g')"
  rs_note "SPLIT: this card became cards$(printf '%s' "$nums" | sed 's/ /, #/g; s/^,/ /') in Intake. A person approves each by moving it to Plan. This card waits at Route and moves itself to Done when they are all Done."
  exit 0
fi

[ -f "$RS_CONTRACT" ] && [ -n "$(rs_rows "$RS_CONTRACT")" ] || refuse "There is no contract with criteria rows (| C1 | ...) at $RS_CONTRACT. Write it there and attach it as contract."
held="$(rs_committed_contracts)"
[ -z "$held" ] || refuse "A contract is in a commit and would reach the remote: $(tr '\n' ';' <<< "$held") Keep it only at $RS_CONTRACT, and take it out of the commit that added it (git reset --soft to the commit before, then commit the rest again). A later commit that deletes it is not enough."

# A changelog holds no card back: every card adds to it, and rs_rebase keeps both entries.
kept=""; left=""
while IFS= read -r line || [ -n "$line" ]; do
  read -r f <<< "$line"; while [ "${f#./}" != "$f" ]; do f="${f#./}"; done
  if [ "${f#\#}" = "$f" ] && rs_is_changelog "$f"; then left="$left $f"; else kept="$kept$line"$'\n'; fi
done < <(cat .transit/touch.txt 2>/dev/null)
if [ -n "$left" ]; then
  printf '%s' "$kept" > .transit/touch.txt
  nexus transit touches "$number" --file "$PWD/.transit/touch.txt" --project "$P" >/dev/null 2>&1 ||
    rs_note "Route: could not take$left out of the card's files, so this card and others that list it wait for each other."
fi
rs_changelog_attributes ${RSDLC_CHANGELOG_FILES:-}

# The host may raise Plan's track, never lower it.
touched() { grep -v '^[[:space:]]*$' .transit/touch.txt 2>/dev/null; }
code() { touched | grep -vE '(\.md$|^docs/|^\.config/test-classes\.tsv$)'; }
contracts="$(rs_contracts)"
want="$(grep -iE '^ *track: *`?Review\.(standard|careful)`?' .transit/plan.md 2>/dev/null | tail -n 1 | grep -oiE 'standard|careful' | tr 'A-Z' 'a-z')"
why=""
[ "$(code | wc -l)" -gt 3 ] && why="more than three files besides documentation"
touched | grep -qE '(^|/)Cargo\.(toml|lock)$' && why="${why:-a Cargo change}"
[ "$(code | grep -oE '^crates/[^/]+' | sort -u | wc -l)" -gt 1 ] && why="${why:-files in more than one crate}"
for c in $contracts; do rs_rows "$c"; done | cut -d'|' -f2 | grep -qxE 'host|perf' && why="${why:-a host or perf criterion}"
if [ -n "$why" ] && [ "$want" != careful ]; then
  sed -i '/^ *[Tt]rack:/d' .transit/plan.md; printf '\nTrack: Review.careful\n' >> .transit/plan.md
  rs_note "Route: raised the reviewer to Review.careful ($why); Plan had chosen ${want:-nothing}."
elif [ -z "$want" ]; then
  printf '\nTrack: Review.standard\n' >> .transit/plan.md
  rs_note "Route: Plan wrote no valid Track line; the reviewer is Review.standard."
else
  rs_note "Route: the reviewer is Review.$want, as Plan chose ($(code | wc -l) file(s) besides documentation${why:+; $why})."
fi

# Warm build only; failures are Build's to find.
stack_compile >/dev/null 2>&1 || rs_note "Route: the branch does not compile yet; Build starts from a cold or partial cache."
stack_lint >/dev/null 2>&1 || true

# A guard test that selects nothing would pass every later stage unnoticed.
guards="$(for c in $contracts; do rs_guard_tests "$c"; done)"
unknown="$(printf '%s\n' "$guards" | sed -n 's/^unknown //p' | tr '\n' ';')"
[ -z "$unknown" ] || rs_note "Route: could not list what these guard commands run, so they are unchecked: $unknown"
dead="$(printf '%s\n' "$guards" | sed -n 's/^none //p' | tr '\n' ';')"
[ -z "$dead" ] || refuse "These test (guard) commands run no test on $STACK_TRUNK: $dead Name tests that exist; cargo nextest list shows which binary holds a module."
# A `ci` criterion passes only on a check Ship can find: one that a workflow of this branch names.
ref="$(rs_ci_refusals "$RS_CONTRACT")"
[ -z "$ref" ] || refuse "$ref"

seeded="$(stack_seed_build_cache)"; [ -n "$seeded" ] && rs_note "Route: capsule build cache: $seeded"

rs_manifest_now > "$D/seals/$card_id.manifest"
sha256sum "$RS_CONTRACT" .transit/plan.md >> "$D/seals/$card_id.manifest"   # Build re-attaches plan.md to pick the track; Guard refuses a changed one
sum="$(sha256sum "$D/seals/$card_id.manifest" | cut -c1-16)"
[ -s .transit/touch.txt ] || [ -n "$left" ] || rs_note "Route: Plan wrote no .transit/touch.txt, so this card declares no paths and Nexus cannot hold it back for overlapping another."
[ -f "$(rs_floor_file capsule)" ] && cp "$(rs_floor_file capsule)" .transit/coverage-floor
rs_deliver seal "seal:$sum"
rs_note "Sealed $(wc -l < "$D/seals/$card_id.manifest") file(s), seal $sum."
exit 0
