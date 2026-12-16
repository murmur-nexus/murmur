#!/bin/bash
# Ship: the host pushes the branch, opens the pull request and, when RSDLC_MERGE=auto, merges it.
# Idempotent. `ship.sh check` hands the card to the rescue capsule when this route fails twice.
RS_SUPERSEDED="Superseded: this change is being redone"
ship_check() (
  # Check exits: 0 merged, 1 waiting, 2 closed or cannot be kept current, 3 a tool failed.
  cd "${workspace:?}" || exit 3
  # shellcheck source=lib.sh
  . "$(dirname "$0")/lib.sh"
  export RSDLC_HOST=1
  stack_env
  P="$(rs_project_from_workspace)"; D="$P/.nexus/transit-run"; mkdir -p "$D/seals"
  branch="transit/$card_id"
  count="$D/seals/$card_id.toolfail"

  toolfail() { # toolfail <message> [sha]   exit 3, and on the second in a row call in the capsule
    local n sha="${2:-}"; n=$(( $(cat "$count" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$count"
    [ -n "$sha" ] && echo "$sha" > "$count.sha"
    echo "$1" >&2
    if [ "$n" -eq 2 ]; then
      sha="$(cat "$count.sha" 2>/dev/null || true)"
      rs_note "Ship: the host check failed twice ($1). Handing the card to the shipper capsule, which uses murmur/tool-github instead of the host's git and gh.${sha:+ Push exactly commit $sha: it is the rebased, re-proved branch and its objects are in your clone (git reset --hard $sha first).}"
      nexus transit mv "$card_id" Ship.rescue --yes --project "$P" >/dev/null 2>&1 || true
    fi
    exit 3
  }

  rs_fetch_trunk 2>/dev/null || toolfail "cannot fetch origin"
  merged="$(rs_merged_pr)"; mrc=$?   # this card's own merged pull request wins over a later duplicate
  [ "$mrc" = 0 ] && { rm -f "$count" "$count.sha"; echo "merged: pull request #${merged%% *}"; exit 0; }
  [ "$mrc" = 2 ] && toolfail "gh cannot list pull requests"
  pr="$(gh pr list --head "$branch" --base "$STACK_TRUNK" --state all --json number,state,comments --jq 'map(select(.state == "OPEN" or (.state == "CLOSED" and (any(.comments[]?; .body | startswith("'"$RS_SUPERSEDED"'")) | not)))) | sort_by(if .state == "OPEN" then 0 else 1 end) | .[0] // empty | "\(.number) \(.state)"' 2>/dev/null)" || toolfail "gh cannot list pull requests"
  [ -n "$pr" ] || toolfail "no pull request has head $branch into $STACK_TRUNK (the host could not publish it)"
  num="${pr%% *}"; state="${pr#* }"
  case "$state" in
    CLOSED) echo "pull request #$num was closed without merging" >&2; exit 2 ;;
  esac

  remote_tip="$(git ls-remote origin "refs/heads/$branch" 2>/dev/null | cut -f1)"
  behind="$(git rev-list HEAD..origin/$STACK_TRUNK | head -n 1)"
  # Leave the pull request alone when trunk moved in other files, where a rebase only costs a CI run, unless the
  # repository requires an up-to-date branch: then GitHub refuses the merge until it is rebased.
  [ -z "$behind" ] || [ "$(git rev-parse HEAD)" != "$remote_tip" ] || rs_rebase_wanted "$num" || behind=""
  if [ -n "$behind" ] || [ "$(git rev-parse HEAD)" != "$remote_tip" ]; then
    before="$(git rev-parse HEAD)"
    if [ -n "$behind" ] && ! git rebase -q origin/$STACK_TRUNK >/dev/null 2>&1; then
      git rebase --abort >/dev/null 2>&1
      rs_note "Ship: trunk moved and PR #$num no longer rebases cleanly. A person (or the operator) re-plans it on the new trunk: nexus transit restart $number Plan"
      echo "pull request #$num conflicts with $STACK_TRUNK" >&2; exit 2
    fi
    seal="$(rs_verify_seal "$D/seals/$card_id.manifest")"; src=$?
    gate=""; grc=0; mut=""; mrc=0
    if [ "$src" = 0 ]; then gate="$(bash "$RS_HERE/gate.sh" host)"; grc=$?; fi
    if [ "$src" = 0 ] && [ "$grc" = 0 ]; then mut="$(bash "$RS_HERE/regress.sh")"; mrc=$?; fi
    if [ "$src" = 0 ] && [ "$grc" = 75 ]; then
      git reset -q --hard "$before"
      echo "the host is too busy to measure performance proofs; the re-proof of PR #$num waits for a quiet host" >&2
      exit 1
    fi
    if [ "$src" != 0 ] || [ "$grc" != 0 ] || [ "$mrc" != 0 ]; then
      git reset -q --hard "$before"
      rs_note "Ship: after rebasing onto $STACK_TRUNK the change fails its proofs ($(printf '%s%s%s' "${seal:-}" "$(printf '%s' "${gate:-}" | grep -E '^FAIL' | head -n 2)" "$(printf '%s' "${mut:-}" | grep REGRESSED | head -n 2)" | tr '\n' ' ' | cut -c1-500)). Trunk now breaks PR #$num: nexus transit restart $number Plan"
      echo "pull request #$num fails its proofs on the new $STACK_TRUNK" >&2; exit 2
    fi
    newhead="$(git rev-parse HEAD)"
    mkdir -p "$D/seals"
    rs_push_branch >/dev/null 2>"$D/seals/$card_id.push.err" || { git reset -q --hard "$before"; toolfail "cannot push the rebased branch: $(rs_push_why "$D/seals/$card_id.push.err")" "$newhead"; }
    rs_note "Ship: rebased PR #$num onto $STACK_TRUNK $(git rev-parse --short origin/$STACK_TRUNK) and re-checked (gate and regression comparison passed), pushed. $([ "$RSDLC_MERGE" = auto ] && echo 'The check merges it when CI has passed.' || echo 'Waiting for the owner to merge it.')"
  fi
  rm -f "$count" "$count.sha"
  if stack_scoped; then
    case "$(rs_ci_state "$num")" in
      success) rm -f "$count.nochecks" ;;
      pending) exit 1 ;;
      failure) rs_ci_failed "$num"; exit $? ;;
      none) nc=$(( $(cat "$count.nochecks" 2>/dev/null || echo 0) + 1 )); echo "$nc" > "$count.nochecks"
            [ "$nc" -ge 5 ] && { echo "pull request #$num has no CI check after ten minutes, and full_suite is ci: nothing has run the suite" >&2; exit 2; }
            exit 1 ;;
      *) toolfail "gh cannot read the checks of pull request #$num" ;;
    esac
  fi
  if [ "$RSDLC_MERGE" = auto ]; then
    if why="$(rs_merge_pr "$num")"; then rm -f "$count.merge"
    else
      case "$why" in
        "trunk moved"*) ;;   # not a refusal: the next check re-proves on the new trunk first
        *) if rs_checks_pending "$num"; then   # a required check is still running: not a refusal, and nobody needs to act
             [ -f "$count.pending" ] || { : > "$count.pending"; rs_note "Ship: pull request #$num waits for its required checks to finish; the check tries the merge again every two minutes."; }
             exit 1
           fi
           rm -f "$count.pending"
           mf=$(( $(cat "$count.merge" 2>/dev/null || echo 0) + 1 )); echo "$mf" > "$count.merge"
           [ "$mf" = 1 ] && rs_note "WAITING FOR THE OWNER: pull request #$num is verified but GitHub refuses the board's merge ($why). A required review or a branch policy needs a person: review and merge it, or change the policy. Do NOT record the merge event by hand: the check sees the merge itself."
           [ "$mf" -ge 3 ] && { echo "pull request #$num is open and verified, but the merge is refused: $why" >&2; exit 2; } ;;
      esac
    fi
    # Blocked after checks finished will not clear by waiting: ask a person.
    if [ "$(gh pr view "$num" --json mergeStateStatus --jq .mergeStateStatus 2>/dev/null)" = BLOCKED ] && ! rs_checks_pending "$num"; then
      sk=$(( $(cat "$count.stuck" 2>/dev/null || echo 0) + 1 )); echo "$sk" > "$count.stuck"
      [ "$sk" -ge 2 ] && { echo "pull request #$num stays blocked on GitHub and its checks are done: $(rs_blocked_reason "$num")" >&2; exit 2; }
    else rm -f "$count.stuck"; fi
  fi
  exit 1
)
[ "${1:-}" = check ] && { ship_check; exit $?; }
if [ "${1:-}" = reverse ]; then
  # Reverse: close the card's pull request so a restarted card has no stale one.
  cd "${workspace:?}" || exit 0
  # Not when going back to fix CI: the fix goes to the same pull request.
  keep="${workspace%-clones/*}/.nexus/transit-run/seals/$card_id.ci.keeppr"
  [ ! -f "$keep" ] || { rm -f "$keep"; exit 0; }
  pr="$(gh pr list --head "transit/$card_id" --state open --json number --jq '.[0].number' 2>/dev/null || true)"
  if [ -n "$pr" ] && [ "$pr" != null ]; then
    # Not `gh pr close --delete-branch`: that also checks out the default branch in this clone.
    gh pr close "$pr" --comment "$RS_SUPERSEDED on the current trunk." >/dev/null 2>&1 &&
      gh api -X DELETE "repos/{owner}/{repo}/git/refs/heads/transit/$card_id" >/dev/null 2>&1
  fi
  exit 0
fi
cd "${workspace:?}" || exit 1
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh"
export RSDLC_HOST=1
T="$(rs_board)"; D="$(rs_data)"
branch="transit/$card_id"
mkdir -p "$D/seals"; rm -f "$D/seals/$card_id.ci.sent"
# A rerun after the merge must not open a second pull request.
if merged="$(rs_merged_pr)"; then
  rs_note "Ship: pull request #${merged%% *} for this card is already merged; nothing to publish."; rs_deliver change "${merged#* }"; exit 0
fi
report="$(nexus transit deliverables "$card_id" --kind verification --json --project "$(rs_project)" 2>/dev/null | jq -r '[.deliverables[] | select(.state=="current") | .path] | last // empty')"
if [ -f .transit/pr-body.md ]; then
  sed -i '/^<!-- verification -->$/,/^<!-- \/verification -->$/d' .transit/pr-body.md
  if [ -n "$report" ] && [ -f "$report" ]; then
    mkdir -p "$D/evidence/$number"; cp "$report" "$D/evidence/$number/verification.md"
    { echo '<!-- verification -->'; rs_verification "$report"; echo '<!-- /verification -->'; cat .transit/pr-body.md; } > .transit/pr-body.new
    mv .transit/pr-body.new .transit/pr-body.md
  else
    rs_note "Ship: no verification report was found to put in the pull request."
  fi
fi
rs_push_branch >/dev/null 2>"$D/seals/$card_id.push.err" || { rs_note "Ship: the host could not push $branch ($(rs_push_why "$D/seals/$card_id.push.err")); the rescue capsule will, through tool-github."; exit 0; }
pr="$(gh pr list --head "$branch" --state open --json number --jq '.[0].number' 2>/dev/null)"
if [ -z "$pr" ] || [ "$pr" = null ]; then
  gh pr create --head "$branch" --base "$STACK_TRUNK" --title "${commit_type:-chore}(#$number): $title" --body-file .transit/pr-body.md >/dev/null 2>&1 \
    || { rs_note "Ship: the host could not open the pull request; the rescue capsule will, through tool-github."; exit 0; }
  pr="$(gh pr list --head "$branch" --state open --json number --jq '.[0].number' 2>/dev/null)"
else
  gh pr edit "$pr" --body-file .transit/pr-body.md >/dev/null 2>&1 || true   # a pull request kept open through a CI fix: this run's results
fi
url="$(gh pr view "$pr" --json url --jq .url 2>/dev/null)"
[ -n "$url" ] && rs_deliver change "$url"
if [ "$RSDLC_MERGE" = auto ]; then
  if why="$(rs_merge_pr "$pr")"; then rs_note "Ship: asked GitHub to merge pull request #$pr (squash) from the host${why:+: $why}."
  elif stack_scoped && [ "$(rs_ci_state "$pr")" != success ]; then rs_note "Ship: pull request #$pr waits for CI, which runs the full suite; the check merges it when every check has passed."
  elif rs_checks_pending "$pr"; then rs_note "Ship: pull request #$pr waits for its required checks to finish; the check tries the merge again every two minutes."
  else rs_note "Ship: pull request #$pr is open and could not be merged now ($why). The check keeps trying and keeps it on trunk; a required review or a conflict needs a person."; fi
else
  rs_note "WAITING FOR THE OWNER: merge pull request #$pr ($url). RSDLC_MERGE=owner. The check keeps it on trunk while it waits."
fi
exit 0
