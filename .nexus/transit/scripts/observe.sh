#!/bin/bash
# Observe: reruns the lasting proofs on a fresh clone of main; failures and untested flags become cards.
cd "${workspace:?}" || exit 1
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
export RSDLC_HOST=1
T="$(rs_board)"; P="$(rs_project)"; D="$(rs_data)"
mkdir -p "$D/evidence/$number"
printf '%s\n' "$T" > "$workspace/board-dir"     # the card's effect measure (preset.yaml, effect:) runs in this workspace and finds the board's scripts from here
# The card merged: its contract joins the ones later cards can read.
if [ -f "$D/evidence/$number/contract.md" ]; then
  mkdir -p "$D/contracts" && cp "$D/evidence/$number/contract.md" "$D/contracts/$number.md"
  shelf="$(rs_contract_shelf "$(cd "$P" && pwd -P)-clones")" && mkdir -p "$shelf" && cp "$D/contracts/"*.md "$shelf/" || rs_note "Observe: could not copy the contracts to where Plan reads them."
fi
# Skip when an Observe started after this card merged.
start="$(date +%s)"; stamp="$D/seals/observed.at"; mkdir -p "$D/seals"
url="$(git -C "$P" remote get-url origin)" || { echo "the project has no origin" >&2; exit 1; }
merged=""
if [ -z "${effect_measure:-}" ] && [ -f "$stamp" ] && ! rs_origin_local "$url"; then
  list="$(rs_pr_list closed)" || exit 1   # the reason is on stderr
  merged="$(jq -r 'map(.merged_at | select(.)) | max // ""' <<< "$list")"
fi
if [ -n "$merged" ] && [ "$(date -d "$merged" +%s 2>/dev/null || echo 9999999999)" -lt "$(cat "$stamp")" ]; then
  printf '# Observation\nCovered: an Observe that started at %s, after this card merged, passed on trunk.\n' "$(date -ud "@$(cat "$stamp")" '+%H:%M UTC')" > "$workspace/observation.md"
  rs_note "Observe: covered by an Observation that started after this card merged."
  cd "$workspace" && rs_deliver observation observation.md
  exit 0
fi
# The clone is outside /tmp: Murmur refuses a grant there, and some tests fail there.
key="observe-$(printf '%s' "$P" | sha1sum | cut -c1-8)"
clone="${RSDLC_CACHE:-$HOME/.cache/rsdlc}/clone-$key"
mkdir -p "$(dirname "$clone")"
rm -rf -- "${workspace:?}/main"
checkout() { # checkout <work folder>   trunk as GitHub has it now, at depth 1, in a new checkout at $clone
  local d="$1" r="refs/remotes/origin/$STACK_TRUNK" here
  git -C "$d" init -q --bare repo || return 1
  # What this machine holds already is not downloaded again. Without it the fetch is only longer.
  git -C "$d/repo" fetch -q --no-tags --depth 1 "$clone" "+HEAD:$r" 2>/dev/null ||
    for here in "$r" "refs/heads/$STACK_TRUNK"; do git -C "$d/repo" fetch -q --no-tags --depth 1 "$P" "+$here:$r" 2>/dev/null && break; done
  RS_GH_TIMEOUT=1500 rs_gh "$d" "$(rs_gh_calls --arg b "$STACK_TRUNK" '[{op: "fetch", repo_path: "repo", branch: $b, depth: 1}]')" >/dev/null || return 1
  rm -rf -- "$clone"
  git -C "$(dirname "$clone")" init -q -b "$STACK_TRUNK" "$clone" &&
    git -C "$clone" remote add origin "$(printf '%s' "$url" | sed -E 's#(https?://)[^/@]+@#\1#')" &&
    git -C "$clone" fetch -q --no-tags --update-shallow "$d/repo" "+$r:$r" &&
    git -C "$clone" checkout -q -B "$STACK_TRUNK" "$r"
}
if rs_origin_local "$url"; then
  rm -rf -- "$clone"
  git clone -q --branch "$STACK_TRUNK" "$url" "$clone" || { echo "cannot clone $STACK_TRUNK of $url" >&2; exit 1; }
else
  rs_gh_in checkout 2>"$workspace/fetch.err" || { echo "cannot fetch $STACK_TRUNK: $(rs_why "$workspace/fetch.err")" >&2; exit 1; }
fi
ln -s "$clone" "$workspace/main" || exit 1
cd "$clone" || exit 1
# One warm build folder per board.
RSDLC_TARGET_KEY="$key"; export RSDLC_TARGET_KEY
stack_env
sha="$(git rev-parse --short HEAD)"

gate_ok=0; busy=0
if stack_scoped; then
  grc=0; mkdir -p .transit; : > .transit/gate.md   # the full suite runs in CI, which passed before the merge; nothing is run twice
else
  bash "$RS_HERE/gate.sh" host > "$workspace/gate.out" 2>&1; grc=$?
  # A gate that names no failing step did not finish: run it once more.
  if [ "$grc" = 1 ] && ! grep -q '^FAIL' .transit/gate.md 2>/dev/null; then bash "$RS_HERE/gate.sh" host > "$workspace/gate.out" 2>&1; grc=$?; fi
fi
[ "$grc" = 0 ] && gate_ok=1
[ "$grc" = 75 ] && busy=1       # performance could not be measured on a busy host: not a failure of main
if [ "$gate_ok" = 1 ] && [ "$RSDLC_COVERAGE" = on ] && ! stack_scoped; then
  cpct="$(stack_coverage 2>"$workspace/coverage.err")"
  if [ -n "$cpct" ]; then rs_coverage_raise "$cpct"; else covwhy="$(head -n 1 "$workspace/coverage.err")"; rs_note "OBSERVE: the coverage ratchet is on and nothing was measured on trunk: ${covwhy:-no reason given}"; fi
  kpct="$(stack_coverage capsule 2>/dev/null)"; [ -n "$kpct" ] && rs_coverage_raise "$kpct" capsule
fi
proofs="$(grep -h -c '#\[test\]' tests/*.rs 2>/dev/null | paste -sd+ | bc 2>/dev/null || echo '?')"
contracts="$(ls "$D/contracts/"*.md 2>/dev/null | wc -l)"

proposals=()
if [ "$gate_ok" = 0 ] && [ "$busy" = 0 ]; then
  first="$(grep -A1 -m1 'failures:' .transit/gate.md | tail -n 1 | tr -d ' ')"
  [ -n "$first" ] || first="$(grep -m1 '^FAIL' .transit/gate.md | sed 's/^FAIL  *//' | cut -c1-90)"
  [ -n "$first" ] || first="the gate did not complete on trunk $sha (see the observation)"
  proposals+=("fix|Main fails a lasting proof: $first|Main at $sha fails the host gate. First failure: $first. Fix main or revert the card that broke it. Evidence: $D/evidence/$number/observation.md")
fi
missing=""
srcs="$(stack_proof_sources)"
for f in $([ "${RSDLC_PROPOSE_GAPS:-off}" = on ] && stack_flags); do
  [ -n "$srcs" ] && grep -q -- "$f" $srcs 2>/dev/null && continue
  missing="$missing $f"
  proposals+=("proof-gap|Add an end to end proof for flag $f|The program advertises $f in --help but no end to end proof mentions it. Add a test that runs the real binary with $f.")
done

{
  echo "# Observation of $STACK_TRUNK at $sha (card $number merged)"
  echo
  echo "## Results"
  if stack_scoped; then echo "- not run here: the full suite runs in CI, which passed before the merge (full_suite: ci)"; else echo "- host gate on a fresh clone: $([ "$gate_ok" = 1 ] && echo PASS || { [ "$busy" = 1 ] && echo "BUSY (everything passed; perf proofs could not be measured fairly on a busy host)" || echo FAIL; })"; fi
  [ -n "${cpct:-}" ] && echo "- end to end line coverage on trunk: $cpct% (the new floor)"
  [ -n "${covwhy:-}" ] && echo "- end to end line coverage on trunk: NOT MEASURED ($covwhy)"
  echo "- tests found: $proofs; contracts kept: $contracts"
  echo "- flags with no end to end proof:${missing:- none}"
  [ "$gate_ok" = 0 ] && [ "$busy" = 0 ] && { echo; sed 's/^/    /' .transit/gate.md | head -n 30; }
  echo
  echo "## Proposals"
} > "$workspace/observation.md"

all="$(nexus transit ls --all --json --project "$P" 2>/dev/null || echo '[]')"
added=0
for pr in "${proposals[@]}"; do
  [ "$added" -ge 5 ] && break
  kind="${pr%%|*}"; rest="${pr#*|}"; title="${rest%%|*}"; body="${rest#*|}"
  if printf '%s' "$all" | jq -e --arg t "$title" '.[] | select(.card.title==$t and .card.archivedAt==null)' >/dev/null 2>&1; then
    echo "- already on the board: $title" >> "$workspace/observation.md"; continue
  fi
  out="$(nexus transit add "$title" --field "request=$body" --field "kind=$kind" --field "parent=$number" --project "$P" 2>&1)" \
    && { echo "- card added in Intake: $title" >> "$workspace/observation.md"; added=$((added+1)); } \
    || echo "- could not add \"$title\": $out" >> "$workspace/observation.md"
done
[ "${#proposals[@]}" -eq 0 ] && echo "- none" >> "$workspace/observation.md"
cp "$workspace/observation.md" "$D/evidence/$number/observation.md"
[ "$gate_ok" = 1 ] && echo "$start" > "$stamp"   # trunk as this run cloned it passed
cd "$workspace" && rs_deliver observation observation.md
[ "$gate_ok" = 1 ] || [ "$busy" = 1 ] || rs_note "OBSERVE: main at $sha fails its lasting proofs. A fix card is in Intake."
find "${RSDLC_CACHE:-$HOME/.cache/rsdlc}" -maxdepth 1 \( -name "target-*" -o -name "mut-*" -o -name "regress-*" \) -mtime +7 -exec rm -r -- {} + 2>/dev/null
exit 0
