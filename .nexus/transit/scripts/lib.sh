#!/bin/bash
# Helpers for every script here. Source it, never run it.

RS_HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=stack.sh
. "$RS_HERE/stack.sh"
# shellcheck source=board.conf
if [ -f "$RS_HERE/board.conf" ]; then . "$RS_HERE/board.conf" || return 1; fi
RSDLC_MERGE="${RSDLC_MERGE:-owner}"
RSDLC_COVERAGE="${RSDLC_COVERAGE:-off}"
[ -z "${RSDLC_TRUNK:-}" ] && [ -n "${RSDLC_TRUNK_BRANCH:-}" ] && STACK_TRUNK="$RSDLC_TRUNK_BRANCH"

rs_die() { printf '%s\n' "$*" >&2; exit 1; }

# The board folder.
rs_board() { if [ -n "${RSDLC_BOARD:-}" ]; then printf '%s' "$RSDLC_BOARD"; elif [ -d "$RS_HERE/../seals" ] || [ -f "$RS_HERE/../preset.yaml" ]; then (cd "$RS_HERE/.." && pwd); fi; }
rs_project() { local t; t="$(rs_board)"; [ -n "$t" ] && (cd "$t/../.." && pwd); }
# Run data lives outside the installed folder, so `preset verify` compares only installed files.
rs_data() { local p; p="$(rs_project)"; [ -n "$p" ] && printf '%s/.nexus/transit-run' "$p"; }

# From a confirm_check, where only $workspace is known.
rs_project_from_workspace() { printf '%s' "${RSDLC_PROJECT:-${workspace%-clones/*}}"; }

rs_note() { # rs_note <text>
  local p; p="$(rs_project)"; [ -z "$p" ] && return 0
  nexus transit log add "$1" --card "${card_id:-}" --project "$p" >/dev/null 2>&1 || true
}

rs_deliver() { [ -n "${TRANSIT_DELIVERABLES:-}" ] && printf '%s %s\n' "$1" "$2" >> "$TRANSIT_DELIVERABLES"; }

# Before a push: signs off the branch's new commits for their author (RSDLC_SIGNOFF=on), and signs them when the
# owner's git config signs, since Transit's author rewrite drops signatures.
rs_sign_branch() {
  local base c unsigned=0 gpg
  gpg="$(git config --type=bool --get commit.gpgsign 2>/dev/null || true)"
  [ "$gpg" = true ] || [ "${RSDLC_SIGNOFF:-off}" = on ] || return 0
  base="$(git merge-base HEAD "origin/$STACK_TRUNK" 2>/dev/null)" || return 0
  if [ "${RSDLC_SIGNOFF:-off}" = on ]; then
    git rebase -q --exec 'by="Signed-off-by: $(git log -1 --format="%an <%ae>")"; git log -1 --format=%B | grep -qxF "$by" || git commit -q --amend --no-edit --trailer "$by"' "$base" \
      || { git rebase --abort 2>/dev/null; return 1; }
  fi
  [ "$gpg" = true ] || return 0
  for c in $(git rev-list "$base..HEAD"); do git cat-file commit "$c" | grep -q '^gpgsig' || unsigned=1; done
  [ "$unsigned" = 0 ] || git rebase -q --exec 'git commit -q --amend --no-edit -S' "$base"
}

# The lease names origin's commit explicitly: a single-branch clone has no tracking ref.
rs_push_branch() {
  local b="transit/${card_id:?}" cur
  rs_sign_branch || { echo "could not sign the branch's commits" >&2; return 1; }
  cur="$(git ls-remote origin "refs/heads/$b" 2>/dev/null | cut -f1)"
  if [ -n "$cur" ]; then git push -q "--force-with-lease=refs/heads/$b:$cur" origin "HEAD:refs/heads/$b"
  else git push -q origin "HEAD:refs/heads/$b"; fi
}

rs_push_why() {
  sed -E 's#(https?://)[^/@[:space:]]+@#\1#g' "$1" 2>/dev/null | grep -E 'rejected|refus|denied|error|fatal|^remote:' | tr '\n' ' ' | tr -s ' ' | cut -c1-300
}

# Passes the host run's record to Verify only when its `Commit:` line names the reviewed commit.
rs_host_record() {
  local f=.transit/host-result.md want="$1" got
  [ -f "$f" ] || return 0
  got="$(sed -n '1s/^Commit:[[:space:]]*\([0-9a-f]\{7,40\}\).*/\1/p' "$f")"
  if [ -n "$got" ] && [ "${want#"$got"}" != "$want" ]; then
    cp "$f" "$2/host-result.md" && echo "Verify gets the host record for $got."
  else
    echo "the host record is not given to Verify: its first line must be 'Commit: <sha>' naming the reviewed commit ${want:0:12}."
  fi
}

# Fetches the trunk and moves origin/<trunk>, also in a single-branch clone.
rs_fetch_trunk() {
  local spec="+refs/heads/$STACK_TRUNK:refs/remotes/origin/$STACK_TRUNK"
  git fetch -q origin "$spec" || return 1
  git config --get-all remote.origin.fetch 2>/dev/null | grep -qxF "$spec" || git config --add remote.origin.fetch "$spec"
}

# Plan's commit subjects start `plan(` or `plan:`.
# Finishes a conflicted rebase with the markers committed; returns 1 when Build cannot be asked to resolve it.
rs_rebase_keep_markers() {
  local files="" f odd n=0
  give_up() { git rebase --abort >/dev/null 2>&1; printf '%s' "$1"; return 1; }
  while [ -d "$(git rev-parse --git-path rebase-merge)" ] || [ -d "$(git rev-parse --git-path rebase-apply)" ]; do
    n=$((n + 1)); [ "$n" -le 20 ] || { give_up "the rebase did not finish"; return 1; }
    odd="$(git status --porcelain | grep -E '^(DD|AU|UD|UA|DU) ' | cut -c4- | tr '\n' ' ')"
    [ -z "$odd" ] || { give_up "a file was deleted or renamed on one side and changed on the other: $odd"; return 1; }
    for f in $(git diff --name-only --diff-filter=U); do
      ! stack_protected "$f" || { give_up "the conflict is in $f, which only Plan may write"; return 1; }
      grep -q '^<<<<<<< ' "$f" 2>/dev/null || { give_up "$f conflicts and holds no markers to resolve"; return 1; }
      git add -- "$f" || { give_up "could not stage $f"; return 1; }
      case " $files " in *" $f "*) ;; *) files="$files $f" ;; esac
    done
    GIT_EDITOR=true git rebase --continue >/dev/null 2>&1 || true
  done
  [ -n "$files" ] || { printf 'the rebase stopped without a conflicted file'; return 1; }
  printf '%s' "${files# }"
}
rs_conflict_markers() {
  git diff --no-renames -U0 "origin/$STACK_TRUNK" 2>/dev/null |
    awk '/^\+\+\+ /{ f = substr($0, 7); next } /^\+(<<<<<<< |>>>>>>> )/{ print f }' | sort -u | tr '\n' ' ' | sed 's/ $//'
}
rs_is_plan_commit() { case "$(git log -1 --format=%s "$1")" in [Pp]lan\(*|[Pp]lan:*) return 0 ;; esac; return 1; }

# Files Plan changed but does not own. A later Route checks only Plan's own commits.
rs_plan_stray() {
  local c f own="$STACK_PROTECTED_RE|$STACK_REGISTRY_RE"
  if [ ! -f "$(rs_data)/seals/${card_id:?}.manifest" ]; then
    git diff --name-only --no-renames "origin/$STACK_TRUNK" | grep -Ev "$own" | while read -r f; do
      rs_only_adds_lines "origin/$STACK_TRUNK" HEAD "$f" || echo "$f"
    done
    return 0
  fi
  for c in $(git rev-list --reverse "origin/$STACK_TRUNK..HEAD"); do
    rs_is_plan_commit "$c" || continue
    git diff-tree --no-commit-id --name-only --no-renames -r --root "$c" | grep -Ev "$own" | while read -r f; do
      rs_only_adds_lines "$c^" "$c" "$f" || echo "$f"
    done
  done | sort -u
  return 0
}

# True when Plan may add lines to <file> and only added some.
rs_only_adds_lines() {
  printf '%s' "$3" | grep -Eq "$STACK_APPEND_RE" || return 1
  git cat-file -e "$1:$3" 2>/dev/null && git cat-file -e "$2:$3" 2>/dev/null || return 1
  [ "$(git diff --numstat --no-renames "$1" "$2" -- "$3" | cut -f2)" = 0 ]
}

# On a later Route, protected files that someone other than Plan changed.
rs_outside_plan_protected() {
  local c f
  [ -f "$(rs_data)/seals/${card_id:?}.manifest" ] || return 0
  for c in $(git rev-list --reverse "origin/$STACK_TRUNK..HEAD"); do
    rs_is_plan_commit "$c" && continue
    for f in $(git diff-tree --no-commit-id --name-only -r --root "$c"); do stack_protected "$f" && echo "$f"; done
  done | sort -u
  return 0
}

# True when trunk changed a file this branch also changes.
rs_trunk_overlap() {
  local base mine theirs
  base="$(git merge-base HEAD "origin/$STACK_TRUNK")" || return 0
  mine="$(git diff --name-only "$base" HEAD | sort)"; theirs="$(git diff --name-only "$base" "origin/$STACK_TRUNK" | sort)"
  [ -n "$(comm -12 <(printf '%s\n' "$mine") <(printf '%s\n' "$theirs"))" ]
}

# True when GitHub reports pull request <pr> as BEHIND its base. GitHub reports BEHIND only when branch protection
# requires branches to be up to date before merging, so a repository without that rule never sees it.
rs_pr_behind() {
  [ "$(gh pr view "$1" --json mergeStateStatus --jq .mergeStateStatus 2>/dev/null)" = BEHIND ]
}

# True when a trunk move must be rebased under pull request <pr>: trunk changed a file this branch changes,
# or the repository requires an up-to-date branch.
rs_rebase_wanted() { rs_trunk_overlap || rs_pr_behind "$1"; }

# The `release-note` block of a pull request body, when RSDLC_RELEASE_NOTE=on: the title for feat and fix, else NONE.
rs_release_note_block() {
  local note
  [ "${RSDLC_RELEASE_NOTE:-off}" = on ] || return 0
  case "${commit_type:-chore}" in feat|fix) note="$title" ;; *) note=NONE ;; esac
  printf '\n```release-note\n%s\n```\n' "$note"
}

# The merged pull request that holds this clone's work. Exit 1: none; 2: gh failed.
# The branch name alone is not enough.
rs_merged_pr() {
  local list n url oid
  list="$(gh pr list --head "transit/${card_id:?}" --base "$STACK_TRUNK" --state merged --json number,url,headRefOid --jq '.[] | "\(.number) \(.url) \(.headRefOid)"' 2>/dev/null)" || return 2
  while read -r n url oid; do
    [ -n "$oid" ] || continue
    if git reflog show --format=%H HEAD 2>/dev/null | grep -qx "$oid"; then echo "$n $url"; return 0; fi
    git cat-file -e "$oid^{commit}" 2>/dev/null || git fetch -q origin "refs/pull/$n/head" 2>/dev/null
    if git merge-base --is-ancestor HEAD "$oid" 2>/dev/null; then echo "$n $url"; return 0; fi
  done <<< "$list"
  return 1
}

rs_checks_pending() { [ "$(rs_ci_state "$1")" = pending ]; }

# CI state of a pull request: success, failure, pending, none or unknown.
# Fine-grained tokens cannot read check runs, so Actions runs are the fallback.
RS_CI_VERDICT='if length == 0 then "none"
  elif any(.[]; . == "PENDING" or . == "EXPECTED") then "pending"
  elif all(.[]; . == "SUCCESS" or . == "SKIPPED" or . == "NEUTRAL") then "success"
  else "failure" end'
rs_ci_state() {
  local s sha
  s="$(gh pr view "$1" --json statusCheckRollup --jq '
    [.statusCheckRollup[]? | if .status then (if .status != "COMPLETED" then "PENDING" else .conclusion end) else .state end]
    | '"$RS_CI_VERDICT" 2>/dev/null)" || s=none
  if [ "$s" = none ]; then
    sha="$(gh pr view "$1" --json headRefOid --jq .headRefOid 2>/dev/null)" && [ -n "$sha" ] || { echo unknown; return; }
    s="$(gh run list --commit "$sha" --json status,conclusion --jq '
      [.[] | if .status != "completed" then "PENDING" else (.conclusion | ascii_upcase) end] | '"$RS_CI_VERDICT" 2>/dev/null)" || { echo unknown; return; }
  fi
  echo "$s"
}
# A job's log without its colour codes. A gh that knows --allow-escape-sequences prints nothing for a body holding them
# unless given it, and an older gh refuses the flag.
rs_job_log() { # rs_job_log <job id>
  { gh api --allow-escape-sequences "repos/{owner}/{repo}/actions/jobs/$1/logs" 2>/dev/null || gh api "repos/{owner}/{repo}/actions/jobs/$1/logs" 2>/dev/null; } |
    sed "s/$(printf '\033')\[[0-9;?]*[A-Za-z]//g"
}
rs_ci_log() { # rs_ci_log <run id>
  local j raw
  for j in $(gh run view "$1" --json jobs --jq '.jobs[] | select(.conclusion == "failure" or .conclusion == "timed_out") | .databaseId' 2>/dev/null); do
    raw="$(rs_job_log "$j")"
    echo "== job $j"
    printf '%s\n' "$raw" | grep -E -A6 "$STACK_CI_CODE_FAILURE" | head -n 120 | cut -c1-300
    echo "-- end of the job's log:"; printf '%s\n' "$raw" | tail -n 40 | cut -c1-300
  done
}
# A failure the code caused goes back to Build, at most three times. Returns 2 when a person is needed.
rs_ci_failed() {
  local n="$1" sha id log tries st="$D/seals/$card_id.ci"
  sha="$(git rev-parse HEAD)"
  [ "$(cat "$st.sent" 2>/dev/null)" != "$sha" ] || return 1
  id="$(gh run list --commit "$sha" --json databaseId,conclusion --jq '[.[] | select(.conclusion == "failure" or .conclusion == "timed_out" or .conclusion == "cancelled" or .conclusion == "startup_failure")][0].databaseId // empty' 2>/dev/null)"
  [ -n "$id" ] || { echo "pull request #$n has a failing check that is not a GitHub Actions run I can read" >&2; return 2; }
  log="$(rs_ci_log "$id")"
  if ! printf '%s' "$log" | grep -Eq "$STACK_CI_CODE_FAILURE"; then
    if [ "$(cat "$st.rerun" 2>/dev/null)" != "$sha" ] && gh run rerun "$id" --failed >/dev/null 2>&1; then
      echo "$sha" > "$st.rerun"; rs_note "Ship: CI failed on pull request #$n with no sign that the code did it; rerunning the failed jobs once."; return 1
    fi
    echo "CI failed on pull request #$n and nothing in the log says the code did it" >&2; return 2
  fi
  tries=$(( $(cat "$st.tries" 2>/dev/null || echo 0) + 1 ))
  [ "$tries" -le 3 ] || { echo "CI still fails on pull request #$n after three fixes" >&2; return 2; }
  { echo "CI failed on pull request #$n at commit $sha (fix attempt $tries of 3)."; printf '%s\n' "$log"; } > .transit/ci-failure.log
  rs_note "CI failed on pull request #$n (fix attempt $tries of 3). The failing log is in .transit/ci-failure.log: fix the code, run only the failing and affected tests, never delete, skip or weaken a test. If the code did not cause it, report blocked."
  : > "$st.keeppr"   # the move runs Ship's reverse, which must leave this pull request open for the fix
  nexus transit mv "$card_id" Build --yes --project "$P" --reason "CI failed: fix attempt $tries of 3" >/dev/null 2>&1 || { rm -f "$st.keeppr"; echo "could not move the card to Build after CI failed" >&2; return 2; }
  echo "$tries" > "$st.tries"; echo "$sha" > "$st.sent"
  return 1
}

# Why GitHub still blocks a pull request whose checks are done.
rs_blocked_reason() {
  local n="$1" rd bad
  rd="$(gh pr view "$n" --json reviewDecision --jq '.reviewDecision' 2>/dev/null)"
  bad="$(gh api "repos/{owner}/{repo}/pulls/$n/commits" --jq '[.[] | select(.commit.verification.verified | not)] | length' 2>/dev/null)"
  printf 'review decision: %s; commits without a verified signature: %s' "${rd:-none required}" "${bad:-unknown}"
}

rs_merge_pr() {
  local n="$1" out
  # Merge only on top of the trunk this commit was verified against.
  rs_fetch_trunk 2>/dev/null || { echo "trunk moved or could not be read: cannot fetch $STACK_TRUNK"; return 1; }
  [ "$(git merge-base HEAD "origin/$STACK_TRUNK")" = "$(git rev-parse "origin/$STACK_TRUNK")" ] || ! rs_trunk_overlap || { echo "trunk moved in files this change also touches: it is re-proved on the new trunk first"; return 1; }
  [ "$(git merge-base HEAD "origin/$STACK_TRUNK")" = "$(git rev-parse "origin/$STACK_TRUNK")" ] || ! rs_pr_behind "$n" || { echo "trunk moved and $STACK_TRUNK requires an up-to-date branch: it is rebased and re-proved first"; return 1; }
  ! stack_scoped || [ "$(rs_ci_state "$n")" = success ] || { echo "CI has not passed on pull request #$n"; return 1; }
  { cat .transit/pr-body.md; printf '\n\n%s\n' "${TRANSIT_CO_AUTHOR:-}"; } > .transit/merge-body.md
  out="$(gh pr merge "$n" --squash --subject "${commit_type:-chore}(#$number): $title (#$n)" --body-file .transit/merge-body.md 2>&1)" && return 0
  case "$out" in
    *"merge queue"*)
      # A merge queue builds the message from the pull request, so the co-author line goes into the body.
      gh pr edit "$n" --body-file .transit/merge-body.md >/dev/null 2>&1 || { echo "could not add the co-author line to the body before queueing"; return 1; }
      out="$(gh pr merge "$n" 2>&1)" && { echo "queued in the merge queue"; return 0; } ;;
  esac
  printf '%s' "$out" | head -n 1 | cut -c1-200; return 1
}

# Vendors locked dependencies once per Cargo.lock so a capsule can build offline.
rs_vendor_prepare() {
  stack_needs_vendor || return 0
  local vendor="${RSDLC_VENDOR_DIR:-${RSDLC_CACHE:-$HOME/.cache/rsdlc}/vendor}" proj dir; proj="$(rs_project)"
  dir="$vendor/$(printf '%s' "$proj" | sha1sum | cut -c1-10)"
  stack_vendor "$dir" || { echo "could not vendor the dependencies (cargo vendor --locked failed)"; return 1; }
  stack_vendor_config "$dir"
  grep -qx '.cargo/' .git/info/exclude 2>/dev/null || echo '.cargo/' >> .git/info/exclude
}
# End to end coverage may not fall below the floor last seen on trunk.
rs_floor_file() { printf '%s/ratchet/coverage%s' "$(rs_board)" "${1:+-$1}"; }   # rs_floor_file [capsule]: the capsule's floor leaves out the ns_ proofs
rs_coverage_ok() { # rs_coverage_ok <pct>   prints a message and returns 1 when below the floor
  local floor; floor="$(cat "$(rs_floor_file)" 2>/dev/null)"; [ -n "$floor" ] || return 0
  awk -v p="$1" -v f="$floor" 'BEGIN{exit !(p+0.5 < f)}' && { echo "end to end line coverage fell from $floor% (trunk) to $1%: the new code is not covered by the end to end proofs"; return 1; }
  return 0
}
rs_coverage_raise() { # rs_coverage_raise <pct> [capsule]   keep the higher of the floor and trunk's coverage
  local f; f="$(rs_floor_file "${2:-}")"; mkdir -p "$(dirname "$f")"
  awk -v p="$1" -v f="$(cat "$f" 2>/dev/null || echo 0)" 'BEGIN{exit !(p+0>f+0)}' && echo "$1" > "$f"
}

# The contract is a table: | id | kind | claim | proof | threshold |, kind one of new, keep, host, perf.
rs_rows() {
  # Read from both ends, so a pipe inside the claim does not shift columns.
  awk -F'|' '
    function trim(s){gsub(/^[ \t]+|[ \t]+$/,"",s); gsub(/`/,"",s); return s}
    /^\|[ \t]*C[A-Za-z0-9_-]*[ \t]*\|/ {
      claim=""; for (i=4; i<=NF-3; i++) claim = claim (i>4 ? "|" : "") $i
      print trim($2) "|" trim($3) "|" trim($(NF-2)) "|" trim($(NF-1)) "|" trim(claim)
    }
  ' "$1"
}

# `keep` proofs that plan.md's `## Ran here` does not show as PASS.
rs_unran_keeps() { # rs_unran_keeps <contract> <plan.md>
  local row proof fn
  rs_rows "$1" | while IFS='|' read -r _ kind proof _; do
    [ "$kind" = keep ] || continue
    fn="${proof##*::}"
    case "$fn" in ns_*|host_*|perf_*) continue ;; esac
    awk '/^##[ \t]+Ran here/ { on = 1; next } /^##[ \t]/ { on = 0 } on' "$2" 2>/dev/null | grep -F "$fn" | grep -q 'PASS' && continue
    echo "$proof"
  done
}

# How many tests a `cargo test` or `cargo nextest run` command selects; fails when that cannot be told.
# The command is model-written: xargs splits it, and only listing flags reach cargo, so no test runs.
rs_count_tests() { # rs_count_tests <command>
  local w a tool i out rc args=() tail=()
  mapfile -t w < <(printf '%s' "$1" | xargs printf '%s\n' 2>/dev/null)
  case "${w[*]:0:3}" in
    "cargo nextest run") tool=nextest; i=3 ;;
    "cargo test "*|"cargo test") tool=test; i=2 ;;
    *) return 1 ;;
  esac
  while [ "$i" -lt "${#w[@]}" ]; do
    a="${w[$i]}"; i=$((i+1))
    case "$a" in
      -p|--package|-E|--filterset|--filter-expr|-P|--profile|-F|--features|--test|--run-ignored) args+=("$a" "${w[$i]:-}"); i=$((i+1)) ;;
      --package=*|--filterset=*|--filter-expr=*|--profile=*|--features=*|--test=*|--run-ignored=*) args+=("$a") ;;
      --all-features|--no-default-features|--workspace|--tests|--lib|--bins|--offline|--locked) args+=("$a") ;;
      --no-fail-fast|--no-capture|--nocapture|-q|--quiet) ;;
      --) for a in "${w[@]:$i}"; do case "$a" in --nocapture) ;; --exact) tail+=("$a") ;; -*) return 1 ;; *) tail+=("$a") ;; esac; done; break ;;
      -*) return 1 ;;
      *) args+=("$a") ;;
    esac
  done
  if [ "$tool" = test ]; then
    out="$(cargo test "${args[@]}" -- --list "${tail[@]}" </dev/null 2>/dev/null)" || return 1
    printf '%s\n' "$out" | grep -c ': test$' || true
    return 0
  fi
  out="$(cargo nextest list "${args[@]}" --message-format json ${tail[@]:+-- "${tail[@]}"} </dev/null 2>/dev/null)"; rc=$?
  [ "$rc" = 94 ] && { echo 0; return 0; }   # a filter naming no binary
  [ "$rc" = 0 ] || return 1
  printf '%s' "$out" | jq '[."rust-suites"[].testcases[] | select(."filter-match".status == "matches")] | length'
}

# Prints "none <command>" or "unknown <command>" for each `test (guard)` command that is not seen to run a test.
rs_guard_tests() { # rs_guard_tests <contract>
  local cmd n
  grep -E '^\|[[:space:]]*C[A-Za-z0-9_-]*[[:space:]]*\|' "$1" | grep -F 'test (guard)' | grep -oE '`cargo (nextest run|test)( [^`]*)?`' | tr -d '`' |
    while IFS= read -r cmd; do
      if n="$(rs_count_tests "$cmd")"; then [ "$n" != 0 ] || echo "none $cmd"
      else echo "unknown $cmd"; fi
    done
}

# The pull request's verification part: the criteria table, then commands and output folded away.
rs_verification() { # rs_verification <verification.md>
  local part
  part() { awk -v h="## $1" '$0 == h { on = 1; next } /^## (Criteria|Evidence|Verdict)$/ { on = 0 } on && !/^Track:/' "$2"; }
  printf '## Verification\n\nBy an agent that tested the built result against the criteria without the diff.\n\n'
  part Criteria "$1" | head -n 60
  printf '\n<details><summary>Commands and output</summary>\n\n````text\n'
  part Evidence "$1" | head -n 150
  printf '````\n\n</details>\n\n'
}

rs_contracts() {
  { git diff --name-only origin/$STACK_TRUNK -- contracts 2>/dev/null; git ls-files -o --exclude-standard -- contracts 2>/dev/null; } | sort -u | grep '\.md$' || true
}

rs_lint() {
  local cardkind="${kind:-}"   # the card's kind, before `kind` below becomes a claim's
  local f="$1" n=0 id kind proof thr claim file fn ids="" bad=0 src
  [ -f "$f" ] || { echo "$f: no such contract"; return 1; }
  while IFS='|' read -r id kind proof thr claim; do
    n=$((n+1))
    case " $ids " in *" $id "*) echo "$f $id: duplicate claim id"; bad=1;; esac; ids="$ids $id"
    case "$kind" in new|keep|host|perf) ;; *) echo "$f $id: kind \"$kind\" is not new, keep, host or perf"; bad=1;; esac
    [ -z "$claim" ] && { echo "$f $id: the claim is empty"; bad=1; }
    case "$thr" in ""|TBD|tbd|-) echo "$f $id: no threshold; say what number or output passes"; bad=1;; esac
    if ! printf '%s' "$proof" | grep -Eq '^[a-z][a-z0-9_]*::[a-z0-9_]+$'; then
      echo "$f $id: proof \"$proof\" must be check::<name> or <test file>::<function>"; bad=1; continue
    fi
    case "$proof" in check::*)
      case "$kind" in host|perf) echo "$f $id: a $kind claim cannot be a one-time check: name a test"; bad=1 ;; esac
      grep -Eq "^${proof#check::} *\(\)" .transit/checks.sh 2>/dev/null || { echo "$f $id: .transit/checks.sh has no function ${proof#check::}"; bad=1; }
      continue ;;
    esac
    file="$(stack_proof_file "$proof")"; fn="$(stack_proof_fn "$proof")"
    if [ ! -f "$file" ]; then echo "$f $id: proof file $file does not exist"; bad=1; continue; fi
    if ! grep -Eq "fn[[:space:]]+$fn[[:space:]]*\(" "$file"; then echo "$f $id: $file has no function $fn"; bad=1; continue; fi
    # A new test must fail without the change, so `keep` is a check or an existing test.
    if [ "$kind" = keep ] && [ "${RSDLC_HOST:-0}" = 1 ] && [ "$cardkind" != proof-gap ] && [ "$cardkind" != contract-change ] \
       && ! git show "origin/$STACK_TRUNK:$file" 2>/dev/null | grep -Eq "fn[[:space:]]+$fn[[:space:]]*\("; then
      echo "$f $id: a keep claim cannot add a test (it would pass with or without the change): use check::<name> or a test main already has"; bad=1
    fi
    case "$kind" in
      perf) case "$fn" in ${STACK_PERF_PREFIX}*) ;; *) echo "$f $id: a perf proof's function must start with ${STACK_PERF_PREFIX}"; bad=1;; esac ;;
      host) case "$fn" in ${STACK_HOST_PREFIX}*) ;; *) echo "$f $id: a host proof's function must start with ${STACK_HOST_PREFIX}"; bad=1;; esac ;;
      *) case "$fn" in ${STACK_PERF_PREFIX}*|${STACK_HOST_PREFIX}*) echo "$f $id: a $kind proof must not start with ${STACK_PERF_PREFIX} or ${STACK_HOST_PREFIX}"; bad=1;; esac ;;
    esac
    case "$kind" in perf|host)
      src="$(grep -B3 -E "fn[[:space:]]+$fn[[:space:]]*\(" "$file")"
      printf '%s' "$src" | grep -q '#\[ignore' || { echo "$f $id: $kind proofs must be marked #[ignore]"; bad=1; } ;;
    esac
  done < <(rs_rows "$f")
  [ "$n" -eq 0 ] && { echo "$f: no claims; the table needs rows starting | C1 |"; bad=1; }
  return $bad
}

rs_claims_table() { # rs_claims_table "<gate output>" "<mutation output>"
  local c id kind proof thr claim res wo
  echo '| Claim | Kind | Proof | Threshold | Result | Without the card'"'"'s code |'
  echo '|---|---|---|---|---|---|'
  for c in $(rs_contracts); do
    while IFS='|' read -r id kind proof thr claim; do
      res="$(printf '%s\n' "$1" | grep -E "^(PASS|FAIL|HAND|SKIP)  $id " | head -n 1 | cut -c1-4)"
      case "$res" in PASS) res="PASS";; HAND) res="HANDED OVER";; FAIL) res="FAIL";; *) res="-";; esac
      wo="$(printf '%s\n' "$2" | grep -E "^(OK|BAD|SKIP)  *$id " | head -n 1)"
      case "$wo" in *"fails without"*) wo="fails";; *"passes without"*) wo="passes (keep)";; *) wo="-";; esac
      printf '| %s: %s | %s | `%s` | %s | %s | %s |\n' "$id" "$(printf '%s' "$claim" | sed 's/|/\\|/g')" "$kind" "$proof" "$(printf '%s' "$thr" | sed 's/|/\\|/g')" "$res" "$wo"
    done < <(rs_rows "$c")
  done
}

# The manifest holds sha256 of every protected file the card added or changed, plus .transit/checks.sh.
rs_manifest_now() { # prints "<sha256>  <path>" for protected files this card changed against main
  local p
  { git diff --name-only origin/$STACK_TRUNK 2>/dev/null; git ls-files -o --exclude-standard 2>/dev/null; } | sort -u | while read -r p; do
    [ -f "$p" ] || continue
    if stack_protected "$p"; then sha256sum "$p"; fi
  done
  [ ! -f .transit/checks.sh ] || sha256sum .transit/checks.sh
}

rs_verify_seal() {
  local m="$1" bad=0 p want got lock
  [ -f "$m" ] || { echo "no seal manifest at $m"; return 1; }
  while read -r want p; do
    got="$(sha256sum "$p" 2>/dev/null | cut -d' ' -f1)"
    [ "$got" = "$want" ] || { echo "protected file $p changed since Plan sealed it"; bad=1; }
  done < "$m"
  # A protected path that differs from main and is not in the manifest was touched by Build. Tests are the exception.
  if [ -f .transit/checks.sh ] && ! grep -q '  .transit/checks.sh$' "$m"; then
    echo ".transit/checks.sh appeared after Route: only Plan writes it"; bad=1
  fi
  while read -r p; do
    stack_protected "$p" || continue
    case "$p" in tests/*|crates/*/tests/*) continue ;; esac
    grep -q "  $p\$" "$m" || { echo "protected file $p changed but was never sealed"; bad=1; }
  done < <({ git diff --name-only origin/$STACK_TRUNK; git ls-files -o --exclude-standard; } 2>/dev/null | sort -u)
  return $bad
}

# A card may add to existing tests and contracts, not weaken them, unless its kind is contract-change.
rs_weakened() {
  [ "${kind:-}" = contract-change ] && return 0
  local st p n src gone added ignored
  git diff --name-status --no-renames "origin/$STACK_TRUNK" 2>/dev/null | while read -r st p; do
    printf '%s' "$p" | grep -Eq '^(contracts/|(crates/[^/]+/)?tests/)' || continue
    printf '%s' "$p" | grep -Eq '(^|/)tests/(golden|fixtures)/' && continue
    case "$st" in
      D) echo "$p: deleted" ;;
      M) n="$(git diff "origin/$STACK_TRUNK" -- "$p" | grep -E '^-' | grep -Ecv '^--- |^-[[:space:]]*$')"
         [ "$n" = 0 ] || echo "$p: $n existing line(s) changed or removed" ;;
    esac
  done
  src="$(git diff "origin/$STACK_TRUNK" -- . ':(exclude,glob)**/tests/**' ':(exclude,glob)tests/**' 2>/dev/null)"
  gone="$(printf '%s\n' "$src" | grep -Ec '^-[[:space:]]*#\[(tokio::)?test')"
  added="$(printf '%s\n' "$src" | grep -Ec '^\+[[:space:]]*#\[(tokio::)?test')"
  ignored="$(printf '%s\n' "$src" | grep -Ec '^\+[[:space:]]*#\[ignore')"
  [ "$gone" -le "$added" ] || echo "sources: $((gone - added)) test function(s) removed"
  [ "$ignored" = 0 ] || echo "sources: $ignored test(s) newly marked ignored"
}

# Changed or removed lines of existing unit tests, listed for the reviewer, not refused.
# Braces inside strings can end a test region early or late.
rs_test_regions() { # stdin: a Rust file. Prints "<first line> <last line>" per region.
  awk '
    function count(s,   i, c) { for (i = 1; i <= length(s); i++) { c = substr(s, i, 1); if (c == "{") { depth++; seen = 1 } else if (c == "}") depth-- } }
    !on && /^[ \t]*#\[cfg\(test\)\]/ { on = 1; start = NR; depth = 0; seen = 0; next }
    on { count($0); if ((seen && depth <= 0) || (!seen && $0 ~ /;[ \t]*(\/\/.*)?$/)) { print start, NR; on = 0 } }
    END { if (on) print start, NR }'
}
rs_changed_unit_tests() {
  local p ranges
  git diff --name-only --diff-filter=M "origin/$STACK_TRUNK" -- '*.rs' ':(exclude,glob)**/tests/**' ':(exclude,glob)tests/**' 2>/dev/null | while read -r p; do
    case "$p" in
      tests.rs|*/tests.rs) ranges="1 999999" ;;
      *) ranges="$(git show "origin/$STACK_TRUNK:$p" 2>/dev/null | rs_test_regions)"; [ -n "$ranges" ] || continue ;;
    esac
    git diff -U0 "origin/$STACK_TRUNK" -- "$p" | awk -v f="$p" -v r="$ranges" '
      BEGIN { n = split(r, rl, "\n") }
      function intest(l,   i, ab) { for (i = 1; i <= n; i++) { split(rl[i], ab, " "); if (l >= ab[1] && l <= ab[2]) return 1 } return 0 }
      /^@@/ { split($2, a, ","); o = substr(a[1], 2) + 0; next }
      /^---/ { next }
      /^-/ { if (intest(o) && $0 !~ /^-[ \t]*$/) print f ":" o ": " substr($0, 2); o++ }'
  done
}

rs_new_tests() {
  git diff --no-renames -U3 "origin/$STACK_TRUNK" -- '*.rs' 2>/dev/null | awk '
    /^\+\+\+ / { file = substr($0, 7); armed = 0; next }
    /^\+[ \t]*#\[(tokio::)?test/ { armed = 1; next }
    armed && /^[+ ][ \t]*(pub(\([a-z]+\))? )?(async )?fn [A-Za-z0-9_]+/ {
      line = $0; sub(/.*fn /, "", line); sub(/[^A-Za-z0-9_].*/, "", line); print file, line; armed = 0 }'
}
rs_removed_test_count() { git diff --no-renames "origin/$STACK_TRUNK" -- '*.rs' 2>/dev/null | grep -Ec '^-[[:space:]]*#\[(tokio::)?test'; }
# The line that says which regression a new test guards.
rs_guard_line() { # rs_guard_line <file> <function>
  # shellcheck disable=SC2046
  cat .transit/plan.md .transit/verdict.md $(rs_contracts) 2>/dev/null | grep -E "(^|[^A-Za-z0-9_])$(basename "$1" .rs)(\\.rs)?::$2\`? +guards: *[^ ]" | head -n 1   # the path form <dir>/<file>.rs::<fn> too
}
# New tests that are neither a claim's proof nor a regress test with a named regression.
rs_unaccounted_tests() {
  local f fn proofs c
  proofs="$(for c in $(rs_contracts); do rs_rows "$c" | cut -d'|' -f3; done)"
  rs_new_tests | while read -r f fn; do
    [ -n "$fn" ] || continue
    if printf '%s' "$f" | grep -Eq '^(crates/[^/]+/)?tests/' && ! printf '%s' "$f" | grep -Eq "$STACK_REGRESS_RE"; then
      printf '%s\n' "$proofs" | grep -qx "$(basename "$f" .rs)::$fn" || echo "$f::$fn is a new test that no claim names: make it a claim's proof, or remove it"
    fi
    [ -n "$(rs_guard_line "$f" "$fn")" ] || echo "$f::$fn has no line '- $(basename "$f" .rs)::$fn guards: <the regression no existing test catches>' under ## Tests"
  done
}

# Regress proofs this card added or changed.
rs_regress_files() {
  { git diff --name-only "origin/$STACK_TRUNK" 2>/dev/null; git ls-files -o --exclude-standard 2>/dev/null; } | sort -u \
    | grep -E "$STACK_REGRESS_RE" | while read -r f; do [ -f "$f" ] && echo "$f"; done
}

# One "sha256  path" line per regress proof Review wrote.
rs_lock_check() {
  local lock="$1" h p bad=0 now
  while read -r h p; do
    case "$h" in ''|'#'*) continue ;; esac
    [ -f "$p" ] && [ "$(sha256sum "$p" | cut -d' ' -f1)" = "$h" ] || { echo "$p changed or is gone since Review locked it"; bad=1; }
  done < "$lock"
  for now in $(rs_regress_files); do
    grep -q "  $now\$" "$lock" || { echo "$now was added or changed after Review locked the proofs"; bad=1; }
  done
  return $bad
}

# `lib.sh lock`, run last by Review, so no model ever copies a hash.
if [ "${BASH_SOURCE[0]}" = "$0" ] && [ "${1:-}" = lock ]; then
  cd "$(git rev-parse --show-toplevel)" || exit 2
  mkdir -p .transit
  { echo "# regress proofs this card added (sha256  path)"; rs_regress_files | xargs -r sha256sum; } > .transit/proof-lock.txt
  cat .transit/proof-lock.txt
fi
