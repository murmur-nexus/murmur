#!/bin/bash
# Ship: pushes the branch, opens the pull request and, when RSDLC_MERGE=auto, merges it, all through github.sh.
# Idempotent. `ship.sh check` hands the card to the rescue capsule when this route fails twice.
RS_SUPERSEDED="Superseded: this change is being redone"
ship_check() (
  # Check exits: 0 merged, 1 waiting, 2 closed or cannot be kept current, 3 a tool failed.
  cd "${workspace:?}" || exit 3
  # shellcheck source=lib.sh
  . "$(dirname "$0")/lib.sh" || exit 3
  export RSDLC_HOST=1
  stack_env
  P="$(rs_project_from_workspace)"; D="$P/.nexus/transit-run"; mkdir -p "$D/seals"
  branch="transit/$card_id"
  count="$D/seals/$card_id.toolfail"
  err="$D/seals/$card_id.check.err"

  toolfail() { # toolfail <message> [sha]   exit 3, and on the second in a row call in the capsule
    local n sha="${2:-}"; n=$(( $(cat "$count" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$count"
    [ -n "$sha" ] && echo "$sha" > "$count.sha"
    echo "$1" >&2
    if [ "$n" -eq 2 ]; then
      sha="$(cat "$count.sha" 2>/dev/null || true)"
      rs_note "Ship: the host check failed twice ($1). Handing the card to the shipper capsule, which publishes the branch and the pull request itself.${sha:+ Push exactly commit $sha: it is the rebased, re-proved branch and its objects are in your clone (git reset --hard $sha first).}"
      nexus transit mv "$card_id" Ship.rescue --yes --project "$P" >/dev/null 2>&1 || true
    fi
    exit 3
  }

  rs_fetch_trunk 2>"$err" || toolfail "cannot fetch $STACK_TRUNK: $(rs_why "$err")"
  out="$(rs_gh_ask --arg h "$(rs_gh_owner):$branch" --arg b "$branch" '[{op: "pr_list", head: $h, state: "all"}, {op: "branch_view", branch: $b}]' 2>"$err")" ||
    toolfail "cannot read this card's pull requests: $(rs_why "$err")"
  prs="$(rs_gh_data "$out" 0 | rs_pr_mine)"; remote_tip="$(rs_gh_data "$out" 1 | jq -r '.head_sha // ""')"
  merged="$(rs_merged_pr "$prs" 2>"$err")"; mrc=$?   # this card's own merged pull request wins over a later duplicate
  if [ "$mrc" = 0 ]; then
    # A person may merge before CI proved the `ci` criteria: the card stays here until it has, on the merged head.
    if [ -n "$(rs_ci_list 1)" ]; then
      mn="${merged%% *}"
      rs_ci_proof "$mn" "$(jq -r --argjson n "$mn" '[.[] | select(.number == $n)][0].head_sha // empty' <<< "$prs")" merged 2>"$err"
      case $? in
        0) ;;
        1) exit 1 ;;
        2) echo "pull request #$mn was merged before CI proved what it claims: $(cat "$err")" >&2; exit 2 ;;
        *) toolfail "cannot read the CI of the merged pull request #$mn: $(rs_why "$err")" ;;
      esac
    fi
    rm -f "$count" "$count.sha"; echo "merged: pull request #${merged%% *}"; exit 0
  fi
  [ "$mrc" = 2 ] && toolfail "cannot read the commits of this card's merged pull request: $(rs_why "$err")"
  num="$(jq -r '[.[] | select(.state == "open")][0].number // empty' <<< "$prs")"
  if [ -z "$num" ]; then
    for n in $(jq -r '.[] | select(.state == "closed" and (.merged | not)) | .number' <<< "$prs"); do
      rs_pr_need "$n" 2>"$err" || toolfail "cannot read pull request #$n: $(rs_why "$err")"
      case "$(jq -r --arg s "$RS_SUPERSEDED" 'if .comments == null then "unread" else any(.comments[]; .body | startswith($s)) end' <<< "$RS_PR_VIEW")" in
        true) ;;   # the board closed it
        false) echo "pull request #$n was closed without merging" >&2; exit 2 ;;
        *) toolfail "cannot read the comments of the closed pull request #$n: $(rs_pr_get '[.missing[]? | select(.field == "comments") | "\(.message) (needs \(.needs))"][0] // "no reason given"')" ;;
      esac
    done
    toolfail "no pull request has head $branch into $STACK_TRUNK (the host could not publish it)"
  fi

  behind="$(git rev-list HEAD..origin/$STACK_TRUNK | head -n 1)"
  # Leave the pull request alone when trunk moved in other files, where a rebase only costs a CI run, unless the
  # repository requires an up-to-date branch: then GitHub refuses the merge until it is rebased.
  if [ -n "$behind" ] && [ "$(git rev-parse HEAD)" = "$remote_tip" ]; then
    rs_rebase_wanted "$num" 2>"$err"
    case $? in 1) behind="" ;; 2) toolfail "cannot read pull request #$num: $(rs_why "$err")" ;; esac
  fi
  if [ -n "$behind" ] || [ "$(git rev-parse HEAD)" != "$remote_tip" ]; then
    before="$(git rev-parse HEAD)"
    if [ -n "$behind" ] && ! rs_rebase; then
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
    rs_push_branch >/dev/null 2>"$err" || { git reset -q --hard "$before"; toolfail "cannot push the rebased branch: $(rs_why "$err")" "$newhead"; }
    rs_note "Ship: rebased PR #$num onto $STACK_TRUNK $(git rev-parse --short origin/$STACK_TRUNK) and re-checked (gate and regression comparison passed), pushed. $([ "$RSDLC_MERGE" = auto ] && echo 'The check merges it when CI has passed.' || echo 'Waiting for the owner to merge it.')"
  fi
  rm -f "$count" "$count.sha"
  # The `ci` criteria, whatever full_suite is: their checks must pass on this commit and show their lines.
  rs_ci_proof "$num" "$(git rev-parse HEAD)" 2>"$err"
  case $? in
    0) ;;
    1) exit 1 ;;
    2) cat "$err" >&2; exit 2 ;;
    *) toolfail "cannot read the CI of pull request #$num: $(rs_why "$err")" ;;
  esac
  if stack_scoped; then
    rs_ci_load "$num" 2>"$err" || toolfail "cannot read the checks of pull request #$num: $(rs_why "$err")"
    case "$RS_CI" in
      success) rm -f "$count.nochecks" ;;
      pending) exit 1 ;;
      failure) rs_ci_failed "$num" 2>"$err"; crc=$?
               [ "$crc" != 3 ] || toolfail "cannot read the failed CI run of pull request #$num: $(rs_why "$err")"
               cat "$err" >&2; exit "$crc" ;;
      none) nc=$(( $(cat "$count.nochecks" 2>/dev/null || echo 0) + 1 )); echo "$nc" > "$count.nochecks"
            [ "$nc" -ge 5 ] && { echo "pull request #$num has no CI check after ten minutes, and full_suite is ci: nothing has run the suite" >&2; exit 2; }
            exit 1 ;;
    esac
  fi
  if [ "$RSDLC_MERGE" = auto ]; then
    # No $(...): what rs_merge_pr read of the pull request is used again below.
    if rs_merge_pr "$num" > "$err" 2>&1; then rm -f "$count.merge" "$count.pending" "$count.stuck"; exit 1; fi   # merged or queued: the next check sees it
    why="$(head -n 1 "$err")"
    case "$why" in
      "trunk moved"*) ;;   # not a refusal: the next check re-proves on the new trunk first
      "CI has not proven"*) ;;   # not a refusal: rs_ci_proof proves the new head on the next check
      *) rs_ci_load "$num" 2>"$err" || why="$why; its checks could not be read: $(rs_why "$err")"
         if [ "$RS_CI" = pending ]; then   # a required check is still running: not a refusal, and nobody needs to act
           [ -f "$count.pending" ] || { : > "$count.pending"; rs_note "Ship: pull request #$num waits for its required checks to finish; the check tries the merge again every two minutes."; }
           exit 1
         fi
         rm -f "$count.pending"
         mf=$(( $(cat "$count.merge" 2>/dev/null || echo 0) + 1 )); echo "$mf" > "$count.merge"
         [ "$mf" = 1 ] && rs_note "WAITING FOR THE OWNER: pull request #$num is verified but GitHub refuses the board's merge ($why). A required review or a branch policy needs a person: review and merge it, or change the policy. Do NOT record the merge event by hand: the check sees the merge itself."
         [ "$mf" -ge 3 ] && { echo "pull request #$num is open and verified, but the merge is refused: $why" >&2; exit 2; } ;;
    esac
    # Blocked after checks finished will not clear by waiting: ask a person.
    rs_pr_need "$num" 2>"$err" || toolfail "cannot read pull request #$num: $(rs_why "$err")"
    if [ "$(rs_pr_get .mergeable_state)" = blocked ] && rs_ci_load "$num" 2>"$err" && [ "$RS_CI" != pending ]; then
      sk=$(( $(cat "$count.stuck" 2>/dev/null || echo 0) + 1 )); echo "$sk" > "$count.stuck"
      [ "$sk" -ge 2 ] && { echo "pull request #$num stays blocked on GitHub and its checks are done: $(rs_blocked_reason "$num")" >&2; exit 2; }
    else rm -f "$count.stuck"; fi
  fi
  exit 1
)
[ "${1:-}" = check ] && { ship_check; exit $?; }
if [ "${1:-}" = reverse ]; then
  # Reverse: close the card's pull request and delete its branch, so a restarted card has no stale one. On a failure the
  # reason is the only line on stderr: Nexus shows it and leaves the card where it is.
  cd "${workspace:?}" || exit 0
  # Not when going back to fix CI: the fix goes to the same pull request.
  keep="${workspace%-clones/*}/.nexus/transit-run/seals/$card_id.ci.keeppr"
  [ ! -f "$keep" ] || { rm -f "$keep"; exit 0; }
  # shellcheck source=lib.sh
  . "$(dirname "$0")/lib.sh" || exit 1
  ! rs_origin_local || exit 0
  branch="transit/$card_id"
  out="$(rs_gh_ask --arg h "$(rs_gh_owner):$branch" --arg b "$branch" '[{op: "pr_list", head: $h, state: "open"}, {op: "branch_view", branch: $b}]')" || exit 1
  open="$(rs_gh_data "$out" 0 | jq -c --arg b "$branch" '[.prs[] | select(.head_ref == $b) | .number]')"
  exists="$(rs_gh_data "$out" 1 | jq -r .exists)"
  # The branch also goes when no pull request is open: an earlier reverse may have closed it and failed on the branch.
  [ "$open" != "[]" ] || [ "$exists" = true ] || exit 0
  rs_gh_ask --argjson open "$open" --argjson exists "$exists" --arg b "$branch" --arg c "$RS_SUPERSEDED on the current trunk." \
    '[($open[] | {op: "pr_close", number: ., comment: $c}), (if $exists then {op: "branch_delete", branch: $b} else empty end)]' >/dev/null || exit 1
  exit 0
fi
cd "${workspace:?}" || exit 1
# shellcheck source=lib.sh
. "$(dirname "$0")/lib.sh" || exit 1
export RSDLC_HOST=1
T="$(rs_board)"; D="$(rs_data)"
branch="transit/$card_id"
mkdir -p "$D/seals"; rm -f "$D/seals/$card_id.ci.sent"
err="$D/seals/$card_id.ship.err"
# A rerun after the merge must not open a second pull request.
merged="$(rs_merged_pr 2>"$err")"
case $? in
  0) rs_note "Ship: pull request #${merged%% *} for this card is already merged; nothing to publish."; rs_deliver change "${merged#* }"; exit 0 ;;
  2) [ ! -f .transit/pr-body.md ] || rs_unlink_numbers .transit/pr-body.md   # the rescue capsule sends this file as it is
     rs_note "Ship: the host could not read this card's pull requests ($(rs_why "$err")); the check hands the card to the rescue capsule when it fails too."; exit 0 ;;
esac
report="$(nexus transit deliverables "$card_id" --kind verification --json --project "$(rs_project)" 2>/dev/null | jq -r '[.deliverables[] | select(.state=="current") | .path] | last // empty')"
if [ -f .transit/pr-body.md ]; then
  sed -i '/^<!-- verification -->$/,/^<!-- \/verification -->$/d' .transit/pr-body.md
  if [ -n "$report" ] && [ -f "$report" ]; then
    mkdir -p "$D/evidence/$number"; cp "$report" "$D/evidence/$number/verification.md"
  else
    report=""; rs_note "Ship: no verification report was found to put in the pull request."
  fi
  if [ -n "$report" ] || [ -f "$RS_CONTRACT" ]; then
    { echo '<!-- verification -->'
      [ -z "$report" ] || rs_verification "$report"
      [ ! -f "$RS_CONTRACT" ] || { rs_unran_criteria "$RS_CONTRACT"; echo; }
      echo '<!-- /verification -->'; cat .transit/pr-body.md; } > .transit/pr-body.new
    mv .transit/pr-body.new .transit/pr-body.md
  fi
  rs_unlink_numbers .transit/pr-body.md
fi
rs_push_branch >/dev/null 2>"$err" || { rs_note "Ship: the host could not push $branch ($(rs_why "$err")); the rescue capsule will."; exit 0; }

# Opens the card's pull request or gives the open one this run's body, and sets pr and url. Returns 1 when none could be
# opened, 2 when an open one could not be edited; the reason is on stderr.
publish() { # publish <work folder>
  local d="$1" out rc mine
  cp .transit/pr-body.md "$d/pr-body.md" || return 1
  mine="$(rs_pr_list open)" || return 1
  pr="$(jq -r '.[0].number // empty' <<< "$mine")"
  if [ -z "$pr" ]; then
    out="$(rs_gh "$d" "$(rs_gh_calls --arg h "$branch" --arg b "$STACK_TRUNK" --arg t "${commit_type:-chore}: $title" \
      '[{op: "pr_create", head: $h, base: $b, title: $t, body_file: "pr-body.md"}]')" 2>"$d/why")"; rc=$?
    # The pull request is open, and GitHub kept another body than the one sent.
    if [ "$rc" != 0 ] && [ "$(rs_gh_kind "$out")" = body_mismatch ]; then pr="$(rs_gh_data "$out" 0 | jq -r '.number // empty')"; fi
    [ "$rc" = 0 ] || [ -n "$pr" ] || { cat "$d/why" >&2; return 1; }
  else
    out="$(edit_body "$d" 2>"$d/why")"; rc=$?   # a pull request kept open through a CI fix: this run's results
    [ "$rc" = 0 ] || [ "$(rs_gh_kind "$out")" = body_mismatch ] || { cat "$d/why" >&2; return 2; }
  fi
  [ "$rc" = 0 ] || out="$(edit_body "$d")" || return 2
  rs_pr_forget
  pr="$(rs_gh_data "$out" 0 | jq -r .number)"; url="$(rs_gh_data "$out" 0 | jq -r '.url // ""')"
}
edit_body() { rs_gh "$1" "$(rs_gh_calls --argjson n "$pr" '[{op: "pr_edit", number: $n, body_file: "pr-body.md"}]')"; }

rs_gh_in publish 2>"$err"
case $? in
  0) ;;
  2) why="could not write the body of pull request #$pr: $(rs_why "$err")"; rs_note "Ship: the host $why"; echo "$why" >&2; exit 1 ;;
  *) rs_note "Ship: the host could not open the pull request ($(rs_why "$err")); the rescue capsule will."; exit 0 ;;
esac
[ -n "$url" ] && rs_deliver change "$url"
ci_ids="$(rs_ci_list 1)"; ci_names="$(rs_ci_list 2)"
# The note below names the checks, so the check's first wait need not.
[ -z "$ci_ids" ] || git rev-parse HEAD > "$D/seals/$card_id.ci.waits"
if [ "$RSDLC_MERGE" = auto ]; then
  rs_merge_pr "$pr" > "$err" 2>&1; mrc=$?; why="$(head -n 1 "$err")"
  if [ "$mrc" = 0 ]; then rs_note "Ship: asked GitHub to merge pull request #$pr (squash) from the host${why:+: $why}."; exit 0; fi
  case "$why" in
    "CI has not proven"*) rs_note "Ship: pull request #$pr waits for CI check(s) $ci_names, which prove $ci_ids; the check merges it when they have."; exit 0 ;;
  esac
  rs_ci_load "$pr" 2>"$err" || why="$why; its checks could not be read: $(rs_why "$err")"
  if [ -n "$RS_CI" ] && [ "$RS_CI" != success ] && stack_scoped; then rs_note "Ship: pull request #$pr waits for CI, which runs the full suite; the check merges it when every check has passed."
  elif [ "$RS_CI" = pending ]; then rs_note "Ship: pull request #$pr waits for its required checks to finish; the check tries the merge again every two minutes."
  else rs_note "Ship: pull request #$pr is open and could not be merged now ($why). The check keeps trying and keeps it on trunk; a required review or a conflict needs a person."; fi
else
  rs_note "WAITING FOR THE OWNER: merge pull request #$pr ($url). RSDLC_MERGE=owner. The check keeps it on trunk while it waits.${ci_ids:+ Merge it only after CI check(s) $ci_names passed: they prove $ci_ids.}"
fi
exit 0
