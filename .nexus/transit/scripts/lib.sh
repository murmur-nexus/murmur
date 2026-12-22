#!/bin/bash
# Helpers for every script here. Source it, never run it.

RS_HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=stack.sh
. "$RS_HERE/stack.sh"
# shellcheck source=board.conf
if [ -f "$RS_HERE/board.conf" ]; then . "$RS_HERE/board.conf" || return 1; fi
# shellcheck source=github.sh
. "$RS_HERE/github.sh"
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

# The folder the regression comparison of this clone works in: both trees and both sides' target folders. After stack_env.
rs_regress_dir() { printf '%s/regress-%s' "${RSDLC_CACHE:?}" "${RSDLC_TARGET_KEY:?}"; }
# Removes that folder and what an earlier removal left of one. It is renamed first, so the next run never meets half of it.
# With `detach` the removal outlives this script: `set -m` gives it its own process group, which the SIGKILL after a stop
# does not reach, and it holds none of this script's output, whose end Nexus waits for.
rs_regress_drop() { # rs_regress_drop [detach]
  local dir how="${1:-}" remove='rm -rf -- "$@" || { chmod -R u+rwx "$@"; rm -rf -- "$@"; }'   # a test can leave a folder it may not write
  dir="$(rs_regress_dir)" || return 1
  [ ! -d "$dir" ] || mv -- "$dir" "$dir.gone.$$" 2>/dev/null
  set -- "$dir".gone.*
  [ -e "$1" ] || return 0
  if [ "$how" = detach ]; then ( set -m; bash -c "$remove" rm "$@" </dev/null >/dev/null 2>&1 & )
  else bash -c "$remove" rm "$@" </dev/null >/dev/null 2>&1; fi
}
# Has this script remove the folder however it ends, unless the script that started it does. Starts without an old one.
rs_regress_own() {
  [ -z "${RS_REGRESS_OWNED:-}" ] || return 0
  export RS_REGRESS_OWNED=1
  trap 'rs_regress_drop' EXIT
  trap 'trap - EXIT; rs_regress_drop detach; exit 1' INT TERM HUP
  rs_regress_drop
}

rs_note() { # rs_note <text>
  local p; p="$(rs_project)"; [ -z "$p" ] && return 0
  nexus transit log add "$1" --card "${card_id:-}" --project "$p" >/dev/null 2>&1 || true
}

rs_deliver() { [ -n "${TRANSIT_DELIVERABLES:-}" ] && printf '%s %s\n' "$1" "$2" >> "$TRANSIT_DELIVERABLES"; }

# The board's commits are unsigned: a script cannot answer a key's passphrase prompt, and the GitHub tool refuses to push a
# signed commit. This turns signing off for every git command here, after whatever git configuration the environment holds.
rs_no_signing() {
  local n="${GIT_CONFIG_COUNT:-0}" i k v last=""
  for ((i = 0; i < n; i++)); do
    k="GIT_CONFIG_KEY_$i"; v="GIT_CONFIG_VALUE_$i"; k="${!k:-}"
    [ "${k,,}" != commit.gpgsign ] || last="${!v:-}"
  done
  [ "$last" != false ] || return 0   # a script that sourced this started us
  export "GIT_CONFIG_KEY_$n=commit.gpgsign" "GIT_CONFIG_VALUE_$n=false" "GIT_CONFIG_COUNT=$((n + 1))"
}
rs_no_signing

# The card in a commit subject: the last 8 characters of its ID. The first ones are a timestamp, which cards share.
rs_card_ref() { printf '%s' "${card_id:?}" | tail -c 8; }

# Takes `#12` apart in <file>. GitHub links it to issue 12, and `fixes #12` in a merged commit closes that issue.
rs_unlink_numbers() { # rs_unlink_numbers <file>
  sed -i -E 's/^([[:space:]]*)#([0-9])/\1\2/; s/([^[:alnum:]&])#([0-9])/\1# \2/g' "$1"
}

# Before a push: signs the branch's new commits off for their author (RSDLC_SIGNOFF=on), then makes them again when one
# holds a signature. Trees, authors, author dates and messages stay.
rs_sign_branch() {
  local base c
  base="$(git merge-base HEAD "origin/$STACK_TRUNK" 2>/dev/null)" || return 0
  if [ "${RSDLC_SIGNOFF:-off}" = on ]; then
    git rebase -q --exec 'by="Signed-off-by: $(git log -1 --format="%an <%ae>")"; git log -1 --format=%B | grep -qxF "$by" || git commit -q --amend --no-edit --trailer "$by"' "$base" \
      || { git rebase --abort 2>/dev/null; return 1; }
  fi
  for c in $(git rev-list "$base..HEAD"); do
    git cat-file commit "$c" | sed '/^$/q' | grep -q '^gpgsig' || continue
    git rebase -q --force-rebase "$base" || { git rebase --abort 2>/dev/null; return 1; }
    return 0
  done
}

# A bare repository in a work folder, holding this clone's HEAD and trunk. The capsule moves commits through it, so it never
# writes in the clone. --update-shallow: the clone is shallow.
rs_gh_repo() { # rs_gh_repo <work folder>
  local r="refs/remotes/origin/$STACK_TRUNK" refs=("+HEAD:refs/heads/card")
  ! git rev-parse -q --verify "$r^{commit}" >/dev/null 2>&1 || refs+=("+$r:$r")
  git -C "$1" init -q --bare repo && git -C "$1/repo" fetch -q --no-tags --update-shallow "$PWD" "${refs[@]}"
}

# Pushes HEAD to the card's branch, only while the branch holds the commit read just before.
rs_push_branch() {
  rs_sign_branch || { echo "could not sign off the branch's commits" >&2; return 1; }
  rs_pr_forget
  rs_gh_in rs_push_head
}
rs_push_head() { # rs_push_head <work folder>
  local b="transit/${card_id:?}" head out cur
  head="$(git rev-parse HEAD)" || return 1
  # GitHub answers "no such branch" for a repository the token cannot see; the list beside it fails for one.
  out="$(rs_gh "$1" "$(rs_gh_calls --arg h "$(rs_gh_owner):$b" --arg b "$b" '[{op: "pr_list", head: $h, state: "open"}, {op: "branch_view", branch: $b}]')")" || return 1
  cur="$(rs_gh_data "$out" 1 | jq -r '.head_sha // ""')"
  [ "$cur" != "$head" ] || return 0
  rs_gh_repo "$1" || return 1
  rs_gh "$1" "$(rs_gh_calls --arg s "$head" --arg b "$b" --arg cur "${cur:-0000000000000000000000000000000000000000}" \
    '[{op: "push", repo_path: "repo", head_sha: $s, remote_branch: $b, force: true, expected_remote_sha: $cur}]')" >/dev/null
}

# The reason in a file of error output: its first refusal, else its last line.
rs_why() {
  sed -E 's#(https?://)[^/@[:space:]]+@#\1#g' "$1" 2>/dev/null |
    awk 'hit == "" && /fatal:|error:|rejected|denied|refused/ { hit = $0 } NF { last = $0 } END { print (hit != "" ? hit : last) }' | cut -c1-600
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

# True when origin is a repository on this machine: plain git reads it, and GitHub has nothing of it.
rs_origin_local() { # rs_origin_local [url]
  local u="${1:-$(git remote get-url origin 2>/dev/null)}"
  case "$u" in file://*) return 0 ;; esac
  [ -n "$u" ] && [ -d "$u" ]
}

# Fetches the trunk and moves origin/<trunk>, also in a single-branch clone. Returns 1 with the reason on stderr.
rs_fetch_trunk() {
  local spec="+refs/heads/$STACK_TRUNK:refs/remotes/origin/$STACK_TRUNK"
  if rs_origin_local; then git fetch -q origin "$spec" || return 1
  else rs_gh_in rs_fetch_ref "refs/remotes/origin/$STACK_TRUNK" --arg b "$STACK_TRUNK" '[{op: "fetch", repo_path: "repo", branch: $b}]' || return 1; fi
  git config --get-all remote.origin.fetch 2>/dev/null | grep -qxF "$spec" || git config --add remote.origin.fetch "$spec"
}
rs_fetch_ref() { # rs_fetch_ref <work folder> <ref the call writes> [jq options] '<fetch call>'   brings that ref into the clone
  rs_gh_repo "$1" || return 1
  rs_gh "$1" "$(rs_gh_calls "${@:3}")" >/dev/null || return 1
  git fetch -q --no-tags --update-shallow "$1/repo" "+$2:$2"
}

# The changelog files (RSDLC_CHANGELOG_FILES) are left out of the touch lock, so two cards can add to one at once. A name
# with a / is that path from the repository root; one without is that file name in any folder, as in .gitattributes.
rs_is_changelog() { # rs_is_changelog <path>
  local c
  for c in ${RSDLC_CHANGELOG_FILES:-}; do
    case "$c" in */*) [ "$1" != "${c#/}" ] || return 0 ;; *) [ "${1##*/}" != "$c" ] || return 0 ;; esac
  done
  return 1
}
# Gives the files that match a pattern git's built-in union driver in this clone, which keeps both sides, and takes it from
# every other file an earlier call named. With RSDLC_CHANGELOG_FILES it also holds for Nexus's own rebase, before Build.
rs_changelog_attributes() { # rs_changelog_attributes [pattern...]
  local file c
  file="$(git rev-parse --git-path info/attributes)"; mkdir -p "$(dirname "$file")"
  { [ ! -f "$file" ] || sed -e '/^# changelogs: begin$/,/^# changelogs: end$/d' -e '$a\' "$file"
    echo "# changelogs: begin"
    for c in "$@"; do printf '%s merge=union\n' "$c"; done
    echo "# changelogs: end"; } > "$file.new" && mv "$file.new" "$file"
}
# Prints <path> with what trunk and the card each added since <base>, trunk's first. Returns 1 when one side changed or
# removed a line where the other side added, a conflict somebody has to read, and when the file is not text.
rs_changelog_merge() { # rs_changelog_merge <base> <path>
  local d=.transit/changelog
  git cat-file -e "origin/$STACK_TRUNK:$2" 2>/dev/null && git cat-file -e "HEAD:$2" 2>/dev/null || return 1
  git cat-file blob "$1:$2" 2>/dev/null | sed -e '$a\' > "$d/base"
  git cat-file blob "origin/$STACK_TRUNK:$2" | sed -e '$a\' > "$d/trunk"
  git cat-file blob "HEAD:$2" | sed -e '$a\' > "$d/card"
  git merge-file -p --diff3 --marker-size=40 "$d/trunk" "$d/base" "$d/card" > "$d/merged" 2>/dev/null
  [ $? -lt 128 ] || return 1   # below that it is the number of conflicts
  rs_changelog_join < "$d/merged"
}
# Rebases the card onto trunk and keeps both sides' changelog entries. Returns 1, with the rebase stopped, on any other
# conflict. Only a file whose two changes can be joined gets the union driver; the rest conflict as git has them.
rs_rebase() { # rs_rebase [git rebase option...]
  local base f n=0 joined=()
  mkdir -p .transit/changelog; rm -f -- .transit/changelog/*.path
  base="$(git merge-base HEAD "origin/$STACK_TRUNK")"
  while IFS= read -r f; do
    rs_is_changelog "$f" || continue
    n=$((n + 1))
    rs_changelog_merge "$base" "$f" > ".transit/changelog/$n" || continue
    printf '%s\n' "$f" > ".transit/changelog/$n.path"; joined+=("\"/$f\"")
  done < <(comm -12 <(git -c core.quotePath=false log --format= --no-renames --name-only "$base..HEAD" 2>/dev/null | sort -u) \
                    <(git -c core.quotePath=false diff --no-renames --name-only "$base" "origin/$STACK_TRUNK" 2>/dev/null | sort -u))
  rs_changelog_attributes "${joined[@]}"
  git rebase -q "$@" "origin/$STACK_TRUNK" >/dev/null 2>&1 || return 1
  rs_changelog_keep
}
# After the rebase. Git replays commit by commit, so an entry the card reworded in a later commit would stand there twice:
# the file gets the text rs_rebase worked out from the whole change. Uncommitted work stays as it is, and uncommitted.
rs_changelog_keep() {
  local p f files=()
  rs_changelog_attributes ${RSDLC_CHANGELOG_FILES:-}
  [ "$(git rev-parse HEAD)" != "$(git rev-parse "origin/$STACK_TRUNK")" ] || return 0
  for p in .transit/changelog/*.path; do
    [ -f "$p" ] || continue
    f="$(cat "$p")"
    [ ! -L "$f" ] && git diff --quiet HEAD -- "$f" && ! cmp -s "${p%.path}" "$f" || continue
    cp -- "${p%.path}" "$f" && files+=("$f")
  done
  [ "${#files[@]}" -eq 0 ] || git commit -q --amend --no-edit --allow-empty --only -- "${files[@]}"
}
# Reads that merge and prints the file. Where both sides added lines, the lines they share at the top are printed once. The
# rest of each side is cut into runs: the entries before its first heading, then a heading with all that is under it. The
# deepest run goes first and trunk's before the card's, so every entry stays under the heading it was written under.
# Returns 1 on a hunk whose base is not empty.
rs_changelog_join() {
  awk '
    # depth: 2 for "## ", 99 for a line that is no heading, such as a # line in a code block
    function add(a, i, s) {
      if (s ~ /^[ \t]*(```|~~~)/) fence = !fence
      a[i] = s ""   # a string: 1.1 and 1.10 are two lines
      a[i, "depth"] = !fence && match(s, /^#+[ \t]/) ? RLENGTH - 1 : 99
    }
    function empty(s) { return s == "" || s == "\r" }
    function gap() { print(last ~ /\r$/ ? "\r" : "") }   # a blank line that ends as the line before it does
    # Prints a run without the blank lines at its end, and one blank line before it where it needs one to stand apart.
    function part(a, from, to,   i, end) {
      for (end = to; end >= from && empty(a[end]);) end--
      if (end >= from) {
        if (!empty(last) && !empty(a[from]) && (a[from, "depth"] < 99 ? cut || seam : cut && a[from] !~ /^[ \t]*([-*+]|[0-9]+[.)])[ \t]/)) gap()
        for (i = from; i <= end; i++) print a[i]
        last = a[end]; seam = 1; cut = 0
      }
      if (end < to) cut = 1
    }
    function run(a, from, to,   i) {
      for (i = from + 1; i <= to && a[i, "depth"] >= a[from, "depth"];) i++
      part(a, from, i - 1); return i
    }
    function hunk(   p, i, j, blank) {
      for (p = 0; p < t && p < n && T[p + 1] == C[p + 1];) { last = T[++p]; print last }
      blank = (t > p && empty(T[t])) || (n > p && empty(C[n]))
      seam = cut = 0; i = j = p + 1
      while (i <= t || j <= n) {
        if (j > n || (i <= t && T[i, "depth"] >= C[j, "depth"])) i = run(T, i, t); else j = run(C, j, n)
      }
      if (blank && !empty(last)) { gap(); last = "" }
    }
    function bar(c,   s) { s = c; while (length(s) < 40) s = s c; return s }
    BEGIN { o = bar("<"); b = bar("|"); e = bar("="); c = bar(">"); last = "" }
    { k = substr($0, 1, 40) }
    side == 0 && k == o { side = 1; t = n = fence = 0; next }
    side == 1 && k == b { side = 2; next }
    side == 2 && k == e && length($0) < 42 { side = 3; fence = 0; next }
    side == 2 { bad = 1; exit 1 }
    side == 3 && k == c { hunk(); side = 0; next }
    side == 1 { add(T, ++t, $0); next }
    side == 3 { add(C, ++n, $0); next }
    { print; last = $0 }
    END { exit bad }
  '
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

# One pr_view costs six requests, so the board reads a pull request once and everything below shares the copy, until a push,
# an edit or a merge. The copy lives in this shell: call these outside `$(...)` to keep it.
RS_PR_VIEW="" RS_CI=""
rs_pr_forget() { RS_PR_VIEW="" RS_CI=""; }
rs_pr_load() { # rs_pr_load <pr>   reads the pull request from GitHub into RS_PR_VIEW
  local out
  rs_pr_forget
  out="$(rs_gh_ask --argjson n "$1" '[{op: "pr_view", number: $n}]')" || return 1
  RS_PR_VIEW="$(rs_gh_data "$out" 0)"
}
rs_pr_need() { # rs_pr_need <pr>   loads it unless RS_PR_VIEW holds it
  [ -n "$RS_PR_VIEW" ] && [ "$(rs_pr_get .number)" = "$1" ] || rs_pr_load "$1"
}
rs_pr_get() { jq -r "$1" <<< "$RS_PR_VIEW"; }   # rs_pr_get <jq expression>

# This card's pull requests into the trunk, newest first: a JSON array.
rs_pr_list() { # rs_pr_list <open|closed|all>
  local out
  out="$(rs_gh_ask --arg h "$(rs_gh_owner):transit/${card_id:?}" --arg s "$1" '[{op: "pr_list", head: $h, state: $s}]')" || return 1
  rs_gh_data "$out" 0 | rs_pr_mine
}
rs_pr_mine() { jq -c --arg b "transit/${card_id:?}" --arg t "$STACK_TRUNK" '[.prs[] | select(.head_ref == $b and .base_ref == $t)] | sort_by(-.number)'; }

# Exit 0 when GitHub reports pull request <pr> behind its base, 1 when it does not, 2 when it cannot be read. GitHub reports
# it only when branch protection requires branches to be up to date before merging.
rs_pr_behind() {
  rs_pr_need "$1" || return 2
  [ "$(rs_pr_get .mergeable_state)" = behind ]
}

# Exit 0 when a trunk move must be rebased under pull request <pr>: trunk changed a file this branch changes,
# or the repository requires an up-to-date branch. Otherwise rs_pr_behind's exit.
rs_rebase_wanted() { rs_trunk_overlap || rs_pr_behind "$1"; }

# The `release-note` block of a pull request body, when RSDLC_RELEASE_NOTE=on: the title for feat and fix, else NONE.
rs_release_note_block() {
  local note
  [ "${RSDLC_RELEASE_NOTE:-off}" = on ] || return 0
  case "${commit_type:-chore}" in feat|fix) note="$title" ;; *) note=NONE ;; esac
  printf '\n```release-note\n%s\n```\n' "$note"
}

# The merged pull request that holds this clone's work, as "<number> <url>". Exit 1: none; 2: a call failed, reason on stderr.
# The branch name alone is not enough.
rs_merged_pr() { # rs_merged_pr [list]   the list rs_pr_list printed, when the caller has it
  local list="${1:-}" n url oid
  [ -n "$list" ] || list="$(rs_pr_list closed)" || return 2
  while read -r n url oid; do
    [ -n "$oid" ] || continue
    if git reflog show --format=%H HEAD 2>/dev/null | grep -qx "$oid"; then echo "$n $url"; return 0; fi
    git cat-file -e "$oid^{commit}" 2>/dev/null || rs_gh_in rs_fetch_ref "refs/remotes/origin/pull/$n/head" --argjson n "$n" '[{op: "fetch", repo_path: "repo", number: $n}]' || return 2
    if git merge-base --is-ancestor HEAD "$oid" 2>/dev/null; then echo "$n $url"; return 0; fi
  done <<< "$(jq -r '.[] | select(.merged) | "\(.number) \(.url) \(.head_sha)"' <<< "$list")"
  return 1
}

rs_checks_pending() { [ "$(rs_ci_state "$1")" = pending ]; }

RS_CI_VERDICT='if length == 0 then "none"
  elif any(.[]; . == "PENDING" or . == "EXPECTED") then "pending"
  elif all(.[]; . == "SUCCESS" or . == "SKIPPED" or . == "NEUTRAL") then "success"
  else "failure" end'
# CI state of a pull request: success, failure, pending, none, or unknown with the reason on stderr.
rs_ci_state() { rs_ci_load "$1"; printf '%s\n' "${RS_CI:-unknown}"; }
# Sets RS_CI to that state; returns 1 and leaves it empty when it cannot be told. A fine-grained token is always refused the
# check runs of a private repository, and the tool gives only the first 30, so the commit's Actions runs are read beside them.
# Nothing stands in for a part lost in any other way: a commit status is never an Actions run.
rs_ci_load() {
  local sha out lost runs='{"runs":[]}'
  rs_pr_need "$1" || return 1
  [ -z "$RS_CI" ] || return 0
  sha="$(git rev-parse HEAD)"
  [ "$(rs_pr_get .head_sha)" = "$sha" ] || { RS_CI=pending; return 0; }   # GitHub has not seen the push yet
  lost="$(rs_pr_get '[.missing[]? | select(.field == "checks" and ((.needs == "Checks: read" and .error_kind == "upstream_forbidden") | not))][0] // empty
    | "pr_view: \(.message) (\(.error_kind), needs \(.needs))"')" || return 1
  [ -z "$lost" ] || { printf '%s\n' "$lost" >&2; return 1; }
  if jq -e '((.checks // []) | length) == 0 or any(.missing[]?; .field == "checks") or ([.checks[] | select(.kind == "check_run")] | length) >= 30' <<< "$RS_PR_VIEW" >/dev/null; then
    out="$(rs_gh_ask --arg s "$sha" '[{op: "run_list", head_sha: $s}]')" || return 1
    runs="$(rs_gh_data "$out" 0)"
    jq -e '(.runs | length) >= (.total_count // 0)' <<< "$runs" >/dev/null ||
      { echo "run_list: GitHub has $(jq .total_count <<< "$runs") workflow runs for commit $sha and gives only $(jq '.runs | length' <<< "$runs")" >&2; return 1; }
  fi
  RS_CI="$(printf '%s\n%s\n' "$RS_PR_VIEW" "$runs" | jq -rs '[(.[0].checks // [])[], .[1].runs[]]
    | map(if .status != "completed" then "PENDING" else (.conclusion // "none" | ascii_upcase) end) | '"$RS_CI_VERDICT")"
  [ -n "$RS_CI" ]
}

rs_job_log() { # rs_job_log <job id>   the log's last 5000 lines without colour codes; on failure the reason on stderr
  local out
  out="$(rs_gh_ask --argjson j "$1" '[{op: "job_log", job_id: $j, tail_lines: 5000}]')" || return 1
  rs_gh_data "$out" 0 | jq -r .log | sed "s/$(printf '\033')\[[0-9;?]*[A-Za-z]//g"
}
# The failed jobs' logs. One that cannot be read is a line starting NO LOG with the reason.
rs_ci_log() { rs_gh_in rs_ci_log_in "$1"; }   # rs_ci_log <run id>
rs_ci_log_in() {
  local j raw out
  out="$(rs_gh "$1" "$(rs_gh_calls --argjson r "$2" '[{op: "run_jobs", run_id: $r}]')" 2>"$1/why")" || { echo "NO LOG of run $2: $(cat "$1/why")"; return 0; }
  for j in $(rs_gh_data "$out" 0 | jq -r '.jobs[] | select(.conclusion == "failure" or .conclusion == "timed_out") | .id'); do
    echo "== job $j"
    raw="$(rs_job_log "$j" 2>"$1/why")" || { echo "NO LOG of job $j: $(cat "$1/why")"; continue; }
    printf '%s\n' "$raw" | grep -E -A6 "$STACK_CI_CODE_FAILURE" | head -n 120 | cut -c1-300
    echo "-- end of the job's log:"; printf '%s\n' "$raw" | tail -n 40 | cut -c1-300
  done
}
# A failure the code caused goes back to Build, at most three times. Returns 1 to wait, 2 when a person is needed, 3 when
# GitHub could not be asked; 2 and 3 with the reason on stderr.
rs_ci_failed() {
  local n="$1" sha out id log tries why st="$D/seals/$card_id.ci"
  sha="$(git rev-parse HEAD)"
  [ "$(cat "$st.sent" 2>/dev/null)" != "$sha" ] || return 1
  out="$(rs_gh_ask --arg s "$sha" '[{op: "run_list", head_sha: $s}]')" || return 3
  id="$(rs_gh_data "$out" 0 | jq -r '[.runs[] | select(.conclusion == "failure" or .conclusion == "timed_out" or .conclusion == "cancelled" or .conclusion == "startup_failure")][0].id // empty')"
  [ -n "$id" ] || { echo "pull request #$n has a failing check that is not a GitHub Actions run I can read" >&2; return 2; }
  log="$(rs_ci_log "$id")"
  if ! grep -v '^NO LOG of ' <<< "$log" | grep -Eq "$STACK_CI_CODE_FAILURE"; then
    why="$(grep -m1 '^NO LOG of ' <<< "$log")"
    if [ "$(cat "$st.rerun" 2>/dev/null)" != "$sha" ]; then
      if out="$(rs_gh_ask --argjson r "$id" '[{op: "run_rerun_failed", run_id: $r}]' 2>&1 >/dev/null)"; then
        echo "$sha" > "$st.rerun"; rs_note "Ship: CI failed on pull request #$n with no sign that the code did it; rerunning the failed jobs once.${why:+ ($why)}"; return 1
      fi
      why="${why:+$why; }the failed jobs could not be rerun: $out"
    fi
    echo "CI failed on pull request #$n and nothing in the log says the code did it${why:+ ($why)}" >&2; return 2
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

# Proves the card's `ci` criteria on commit <sha> of pull request <pr>: each names a job, which must have succeeded and whose
# log must show the criterion's line. Returns 0 when they hold (or there are none), 1 to wait, 2 when a person is needed and
# 3 when GitHub could not be asked; 2 and 3 with the reason on stderr. A failed job goes to rs_ci_failed, unless the pull
# request is already `merged`: then nothing can send it back. Needs D, P, card_id; run in the clone.
rs_ci_proof() { # rs_ci_proof <pr> <sha> [merged]
  local n="$1" sha="$2" merged="${3:-}" st="${D:?}/seals/$card_id.ci" rows out runs jobs open id check text job jid c
  local waiting="" proved="" said="" none log
  rows="$(rs_ci_rows "$RS_CONTRACT")"
  [ -n "$rows" ] || return 0
  [ "$(cat "$st.proven" 2>/dev/null)" != "$sha" ] || return 0
  [ -n "$sha" ] || { echo "the head commit of pull request #$n is not known, so CI cannot prove $(rs_ci_list 1)" >&2; return 2; }
  out="$(rs_gh_ask --arg s "$sha" '[{op: "run_list", head_sha: $s}]')" || return 3
  runs="$(rs_gh_data "$out" 0)"
  if [ "$(jq '.runs | length' <<< "$runs")" = 0 ]; then
    none="$(awk -v s="$sha" '$1 == s { print $2 }' "$st.none" 2>/dev/null)"; none=$(( ${none:-0} + 1 ))
    echo "$sha $none" > "$st.none"
    [ "$none" -lt 5 ] || { echo "no CI run for commit ${sha:0:7} of pull request #$n after ten minutes: $(rs_ci_rows "$RS_CONTRACT" | awk -F'\t' '{ printf "%s%s (check `%s`)", (n++ ? ", " : ""), $1, $2 }') is unproven" >&2; return 2; }
    rs_ci_waiting "$n" "$sha" "$(rs_ci_list 2)" "$(rs_ci_list 1)"; return 1
  fi
  rm -f "$st.none"
  out="$(rs_gh_ask --argjson r "$(jq -c '[.runs[].id]' <<< "$runs")" '[$r[] | {op: "run_jobs", run_id: .}]')" || return 3
  # Every job, with the run it is in; the newest run first.
  jobs="$(jq -c --argjson runs "$runs" '[.calls | to_entries[] | $runs.runs[.key] as $r | (.value.data | fromjson).jobs[]
    | . + {run: $r.id, run_done: ($r.status == "completed")}] | sort_by(-.run)' <<< "$out")" || { echo "run_jobs: GitHub's answer could not be read" >&2; return 3; }
  open="$(jq -r 'any(.runs[]; .status != "completed")' <<< "$runs")"
  while IFS=$'\t' read -r -u 9 id check text; do
    job="$(jq -c --arg c "$check" 'map(select(.name == $c))[0] // empty' <<< "$jobs")"
    if [ -z "$job" ]; then
      [ "$open" = true ] && { waiting+="$id"$'\t'"$check"$'\n'; continue; }
      echo "check \`$check\` did not run on pull request #$n: $id is unproven. The jobs that ran: $(jq -r '[.[].name] | unique | .[:10] | join(", ")' <<< "$jobs")" >&2
      return 2
    fi
    c="$(jq -r 'if .status != "completed" then "" else .conclusion // "" end' <<< "$job")"
    case "$c" in
      "") waiting+="$id"$'\t'"$check"$'\n' ;;
      success)
        jid="$(jq -r .id <<< "$job")"
        log="$(rs_job_log "$jid")" || return 3
        grep -qF -- "$text" <<< "$log" || { echo "check \`$check\` passed but its log does not show \`$text\`: $id did not run what it claims" >&2; return 2; }
        proved+="${proved:+, }$id"; said+="${said:+; }check \`$check\` succeeded on ${sha:0:7} and its log shows \`$text\`" ;;
      failure|timed_out|cancelled)
        if [ -n "$merged" ]; then echo "check \`$check\` ended $c on pull request #$n, which is merged: $id failed" >&2; return 2; fi
        # rs_ci_failed reads the failed run, which is done only when all its jobs are.
        [ "$(jq -r .run_done <<< "$job")" = true ] || { waiting+="$id"$'\t'"$check"$'\n'; continue; }
        rs_ci_failed "$n"; return $? ;;
      *) echo "check \`$check\` was $c: $id did not run" >&2; return 2 ;;
    esac
  done 9<<< "$rows"
  if [ -n "$waiting" ]; then
    rs_ci_waiting "$n" "$sha" "$(printf '%s' "$waiting" | awk -F'\t' '!s[$2]++ { printf "%s`%s`", (n++ ? ", " : ""), $2 }')" "$(printf '%s' "$waiting" | cut -f1 | paste -sd, | sed 's/,/, /g')"
    return 1
  fi
  echo "$sha" > "$st.proven"; rm -f "$st.none"
  rs_note "Ship: CI proved $proved: $said."
  return 0
}
# The first wait for a commit says so once; the check comes back every two minutes.
rs_ci_waiting() { # rs_ci_waiting <pr> <sha> <checks> <ids>
  [ "$(cat "$D/seals/$card_id.ci.waits" 2>/dev/null)" != "$2" ] || return 0
  echo "$2" > "$D/seals/$card_id.ci.waits"
  rs_note "Ship: pull request #$1 waits for CI check(s) $3 on ${2:0:7}, which prove $4; the card does not merge or finish without them."
}

# Why GitHub still blocks a pull request whose checks are done.
rs_blocked_reason() {
  rs_pr_need "$1" || return 1
  rs_pr_get '(if .reviews == null then "reviews: could not be read"
      elif .reviews == [] then "reviews: none"
      else "reviews: " + (reduce .reviews[] as $r ({}; .[$r.user] = $r.state) | to_entries | map("\(.key) \(.value | ascii_downcase)") | join(", ")) end)
    + "; commits without a verified signature: \(.unverified_commits // "unknown")"'
}

# Merges pull request <pr>, or queues it. Prints why when it does not and returns 1.
rs_merge_pr() { rs_gh_in rs_merge_in "$1"; }
rs_merge_in() { # rs_merge_in <work folder> <pr>
  local d="$1" n="$2" out head said ids
  # A `ci` criterion holds only once rs_ci_proof has seen its check pass on this very commit.
  ids="$(rs_ci_list 1)"
  if [ -n "$ids" ] && [ "$(cat "${D:-$(rs_data)}/seals/$card_id.ci.proven" 2>/dev/null)" != "$(git rev-parse HEAD)" ]; then
    echo "CI has not proven $ids yet"; return 1
  fi
  # Merge only on top of the trunk this commit was verified against.
  rs_fetch_trunk 2>"$d/why" || { echo "trunk moved or could not be read: cannot fetch $STACK_TRUNK: $(rs_why "$d/why")"; return 1; }
  if [ "$(git merge-base HEAD "origin/$STACK_TRUNK")" != "$(git rev-parse "origin/$STACK_TRUNK")" ]; then
    ! rs_trunk_overlap || { echo "trunk moved in files this change also touches: it is re-proved on the new trunk first"; return 1; }
    rs_pr_behind "$n" 2>"$d/why"
    case $? in
      0) echo "trunk moved and $STACK_TRUNK requires an up-to-date branch: it is rebased and re-proved first"; return 1 ;;
      2) echo "pull request #$n could not be read: $(cat "$d/why")"; return 1 ;;
    esac
  fi
  if stack_scoped; then
    rs_ci_load "$n" 2>"$d/why"
    [ "$RS_CI" = success ] || { echo "CI has not passed on pull request #$n$([ -n "$RS_CI" ] || printf ': %s' "$(cat "$d/why")")"; return 1; }
  fi
  head="$(git rev-parse HEAD)"
  { cat .transit/pr-body.md; printf '\n\n%s\n' "${TRANSIT_CO_AUTHOR:-}"; } > .transit/merge-body.md
  out="$(rs_gh "$d" "$(rs_gh_calls --argjson n "$n" --arg s "$head" --rawfile m .transit/merge-body.md \
    '[{op: "pr_merge", number: $n, method: "squash", expected_head_sha: $s, message: $m}]')" 2>"$d/why")" && { rs_pr_forget; return 0; }
  said="$([ -z "$out" ] || jq -r '(.calls[0].data // "{}" | fromjson) | "\(.message // "") \(.request.github_message // "")"' <<< "$out" 2>/dev/null)"
  if [ "$(rs_gh_kind "$out")" = not_mergeable ] && grep -qi 'merge queue' <<< "$said"; then
    # A merge queue builds the message from the pull request, so the co-author line goes into the body.
    if [ -n "${TRANSIT_CO_AUTHOR:-}" ]; then
      rs_pr_need "$n" 2>"$d/why" || { echo "pull request #$n could not be read before queueing: $(cat "$d/why")"; return 1; }
      if ! rs_pr_get .body | tr -d '\r' | grep -qxF -- "$TRANSIT_CO_AUTHOR"; then
        cp .transit/merge-body.md "$d/merge-body.md"
        rs_gh "$d" "$(rs_gh_calls --argjson n "$n" '[{op: "pr_edit", number: $n, body_file: "merge-body.md"}]')" >/dev/null 2>"$d/why" ||
          { echo "could not add the co-author line to the body before queueing: $(cat "$d/why")"; return 1; }
        rs_pr_forget
      fi
    fi
    rs_gh "$d" "$(rs_gh_calls --argjson n "$n" --arg s "$head" '[{op: "pr_enqueue", number: $n, expected_head_sha: $s}]')" >/dev/null 2>"$d/why" ||
      grep -qiE 'already (been )?(queued|enqueued|(in|added to) (the|a) (merge )?queue)' "$d/why" || { cat "$d/why"; return 1; }
    rs_pr_forget; echo "queued in the merge queue"; return 0
  fi
  cat "$d/why"; return 1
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

# The contract is a table: | id | kind | claim | proof | threshold |, kind one of new, keep, host, ci, perf.
rs_rows() {
  # Read from both ends, so a pipe inside the claim does not shift columns. An id has a digit after the C, so a
  # header such as `Criterion` or `Contract` is not a row.
  awk -F'|' '
    function trim(s){gsub(/^[ \t]+|[ \t]+$/,"",s); gsub(/`/,"",s); return s}
    /^\|[ \t]*C[0-9][A-Za-z0-9_-]*[ \t]*\|/ {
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
  grep -E '^\|[[:space:]]*C[0-9][A-Za-z0-9_-]*[[:space:]]*\|' "$1" | grep -F 'test (guard)' | grep -oE '`cargo (nextest run|test)( [^`]*)?`' | tr -d '`' |
    while IFS= read -r cmd; do
      if n="$(rs_count_tests "$cmd")"; then [ "$n" != 0 ] || echo "none $cmd"
      else echo "unknown $cmd"; fi
    done
}

# The `ci` rows of a contract, one line each: "<id>\t<check>\t<text>", from a `how to observe` cell
# ci: check `<check>` shows `<text>` [more words]. A cell without that shape gives an empty check and text. Reads the
# table lines itself, because rs_rows drops the backticks.
rs_ci_rows() { # rs_ci_rows <contract>
  local id kind how re='^[[:space:]]*ci:[[:space:]]*check[[:space:]]+`([^`]+)`[[:space:]]+shows[[:space:]]+`([^`]+)`'
  [ -f "$1" ] || return 0
  grep -E '^\|[[:space:]]*C[0-9][A-Za-z0-9_-]*[[:space:]]*\|' "$1" |
    awk -F'|' 'function trim(s){gsub(/^[ \t]+|[ \t]+$/,"",s); return s} { k=trim($3); gsub(/`/,"",k); print trim($2) "\t" k "\t" trim($(NF-2)) }' |
    while IFS=$'\t' read -r id kind how; do
      [ "$kind" = ci ] || continue
      if [[ $how =~ $re ]]; then printf '%s\t%s\t%s\n' "$id" "${BASH_REMATCH[1]}" "${BASH_REMATCH[2]}"
      else printf '%s\t\t\n' "$id"; fi
    done
}
# The ids (field 1) or the backticked check names (field 2) of the card's `ci` rows, as "C1, C2" or "`a`, `b`".
rs_ci_list() { # rs_ci_list <1 or 2>
  rs_ci_rows "$RS_CONTRACT" | cut -f"$1" | awk -v q="$([ "$1" = 2 ] && printf '`')" 'NF && !seen[$0]++ { printf "%s%s%s%s", (n++ ? ", " : ""), q, $0, q }'
}

# One sentence for each `ci` row Route must refuse: one without the shape, any when .github/workflows/ holds no workflow,
# and one whose check no workflow file names. Run in the clone.
rs_ci_refusals() { # rs_ci_refusals <contract>
  local id check text wf=0 then="Name a check that runs it on pull requests, or make the criterion host."
  [ ! -d .github/workflows ] || wf="$(find .github/workflows -type f \( -name '*.yml' -o -name '*.yaml' \) | wc -l)"
  rs_ci_rows "$1" | while IFS=$'\t' read -r id check text; do
    if [ -z "$check" ] || [ -z "$text" ]; then
      echo "$id is a ci criterion, but its how to observe is not ci: check \`<name>\` shows \`<text>\`, so nothing can hold CI to it. $then"
    elif [ "$wf" = 0 ]; then
      echo "$id names CI check \`$check\`, but .github/workflows/ holds no workflow, so no CI check runs it. $then"
    elif ! grep -rqF -- "${check%% (*}" .github/workflows; then
      echo "$id names CI check \`$check\`, which no file under .github/workflows/ names. $then"
    fi
  done
}

rs_cell() { printf '%s' "$1" | sed 's/|/\\|/g'; }   # rs_cell <text>   a table cell: a pipe written \|
# The part of the pull request body that lists the criteria no capsule ran: `ci` rows, which a CI check proves, and `host`
# rows, which a person ran.
rs_unran_criteria() { # rs_unran_criteria <contract>
  local id kind crit check text rows=""
  while IFS='|' read -r id kind _ _ crit; do
    case "$kind" in
      ci) IFS=$'\t' read -r _ check text < <(rs_ci_rows "$1" | awk -F'\t' -v i="$id" '$1 == i' | head -n 1)
          rows+="| $id | ci | $(rs_cell "$crit") | CI check \`$(rs_cell "$check")\`, whose log must show \`$(rs_cell "$text")\`; the merge waits for it |"$'\n' ;;
      host) rows+="| $id | host | $(rs_cell "$crit") | a person at Host; Verify judged the output they recorded |"$'\n' ;;
    esac
  done < <(rs_rows "$1")
  printf '### Not run by the capsules\n\n'
  if [ -z "$rows" ]; then echo "The capsules ran every criterion."
  else printf '| id | kind | criterion | proved by |\n|---|---|---|---|\n%s' "$rows"; fi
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

# The card's contract, in the clone's git-ignored .transit/. Prints nothing when there is none.
RS_CONTRACT=.transit/contract.md
rs_contracts() { [ ! -f "$RS_CONTRACT" ] || echo "$RS_CONTRACT"; }

# Contracts in the commits the board would push, as "<short sha> <path>": the card's contract under any name,
# or a contract table under contracts/. Every commit counts, so one added and then deleted is found too, and so is one a merge commit adds.
rs_committed_contracts() {
  local want="" c blob path
  [ ! -f "$RS_CONTRACT" ] || want="$(git hash-object -- "$RS_CONTRACT")"
  for c in $(git rev-list --reverse "origin/$STACK_TRUNK..HEAD"); do
    git -c core.quotePath=false diff-tree -c --no-commit-id --no-renames --diff-filter=AM -r --root "$c" | while IFS=$'\t' read -r blob path; do
      blob="$(awk '{ print $(NF-1) }' <<< "$blob")"   # a merge commit's line names one blob per parent before its own
      if [ "$blob" != "$want" ]; then
        case "$path" in contracts/*.md) ;; *) continue ;; esac
        [ -n "$(rs_rows <(git cat-file blob "$blob"))" ] || continue
      fi
      echo "$(git rev-parse --short "$c") $path"
    done
  done
}

# Where Observe puts the contracts of merged cards for Plan to read, outside /tmp and the clones: one folder per board,
# named after the folder that holds the board's clones.
rs_contract_shelf() { printf '%s/contracts/%s' "${RSDLC_VERIFY_DIR:?}" "$(printf '%s' "$1" | tr / _)"; }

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

# A card may add to existing tests, not weaken them, unless its kind is contract-change.
rs_weakened() {
  [ "${kind:-}" = contract-change ] && return 0
  local st p n src gone added ignored
  git diff --name-status --no-renames "origin/$STACK_TRUNK" 2>/dev/null | while read -r st p; do
    printf '%s' "$p" | grep -Eq '^(crates/[^/]+/)?tests/' || continue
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

# `lib.sh contracts`, run first by Plan: copies the contracts of merged cards to .transit/earlier/.
if [ "${BASH_SOURCE[0]}" = "$0" ] && [ "${1:-}" = contracts ]; then
  cd "$(git rev-parse --show-toplevel)" || exit 2
  shelf="$(rs_contract_shelf "$(dirname "$(pwd -P)")")"
  mkdir -p .transit/earlier && rm -f -- .transit/earlier/*.md
  cp "$shelf/"*.md .transit/earlier/ 2>/dev/null || { echo "no earlier contracts on this board"; exit 0; }
  ls .transit/earlier
fi
