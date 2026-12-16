#!/bin/bash
# Checks what the board needs before it starts and names everything missing. Never prints a token.
# The push checks create a rsdlc-preflight-* branch and delete it. Exit 0 ready, 1 missing, 2 usage.
here="$(cd "$(dirname "$0")/.." && pwd)"   # .nexus/transit when installed
cd "$here/../.." || exit 2                    # the project
if [ -f "$here/scripts/board.conf" ]; then . "$here/scripts/board.conf" || exit 1; fi
missing=0
need() { echo "MISSING  $1"; missing=1; }
ok() { echo "ok       $1"; }
push_workflow() {
  local base tree commit
  base="$(gh api "repos/$repo/git/commits/$sha" --jq .tree.sha 2>/dev/null)" || return 1
  tree="$(printf '{"base_tree":"%s","tree":[{"path":".github/workflows/%s.yml","mode":"100644","type":"blob","content":"name: preflight probe\\non: workflow_dispatch\\njobs:\\n  none:\\n    runs-on: ubuntu-latest\\n    steps:\\n      - run: \\"true\\"\\n"}]}' "$base" "$1" |
    gh api -X POST "repos/$repo/git/trees" --input - --jq .sha 2>/dev/null)" || return 1
  commit="$(gh api -X POST "repos/$repo/git/commits" -f "message=preflight probe [skip ci]" -f "tree=$tree" -f "parents[]=$sha" --jq .sha 2>/dev/null)" || return 1
  gh api -X POST "repos/$repo/git/refs" -f "ref=refs/heads/$1" -f "sha=$commit" >/dev/null 2>&1
}

command -v git >/dev/null || need "git is not installed"
command -v nexus >/dev/null && ok "nexus" || need "nexus is not installed"
command -v cargo >/dev/null && ok "cargo" || need "cargo is not on PATH"
command -v cargo-nextest >/dev/null || cargo nextest --version >/dev/null 2>&1 || echo "note     cargo-nextest not found: a project with test classes needs it"

if ! command -v gh >/dev/null; then
  need "gh is not installed (Ship, Observe and the CI check call it)"
else
  if gh auth status >/dev/null 2>&1; then ok "gh is logged in"; else need "gh has no login: run 'gh auth login', or set GH_TOKEN for this shell (a token with Contents and Pull requests read/write, Actions read/write, Commit statuses read)"; fi
  repo="${RSDLC_GITHUB_REPO:-}"
  [ -n "$repo" ] || repo="$(gh repo view --json nameWithOwner --jq .nameWithOwner 2>/dev/null)"
  if [ -z "$repo" ]; then
    need "no repository: board.conf has no RSDLC_GITHUB_REPO and this folder is not a GitHub clone"
  else
    if git ls-remote "https://github.com/$repo.git" HEAD >/dev/null 2>&1; then ok "can read $repo over git"; else need "cannot read $repo over git (git ls-remote failed): the repository name, the network, or the token's Contents permission"; fi
    if gh api "repos/$repo" --jq .full_name >/dev/null 2>&1; then
      ok "token can read $repo"
      gh api "repos/$repo/actions/runs?per_page=1" --jq .total_count >/dev/null 2>&1 && ok "token can read Actions" || need "token cannot read Actions on $repo: give it Actions: read (the CI check cannot see a run without it)"
      sha="$(gh api "repos/$repo/commits/${RSDLC_TRUNK_BRANCH:-main}" --jq .sha 2>/dev/null)"
      if [ -n "$sha" ] && gh api "repos/$repo/commits/$sha/status" --jq .state >/dev/null 2>&1; then ok "token can read Commit statuses"; else need "token cannot read Commit statuses on $repo (or the branch ${RSDLC_TRUNK_BRANCH:-main} is missing): give it Commit statuses: read"; fi
      code="$(gh api -i -X POST "repos/$repo/actions/runs/0/rerun-failed-jobs" 2>/dev/null | sed -n '1s/^[^ ]* \([0-9]*\).*/\1/p')"
      case "$code" in
        404|422) ok "token can write Actions (re-run)" ;;
        403|401) need "token cannot write Actions on $repo: give it Actions: read and write (the CI check re-runs a run)" ;;
        *) echo "note     could not tell whether the token can write Actions (answer '${code:-none}')" ;;
      esac
      code="$(gh api -i -X POST "repos/$repo/pulls" -f title=preflight -f head=rsdlc-no-such-branch -f base="${RSDLC_TRUNK_BRANCH:-main}" 2>/dev/null | sed -n '1s/^[^ ]* \([0-9]*\).*/\1/p')"
      case "$code" in
        422) ok "token can write Pull requests" ;;
        403|401|404) need "token cannot open pull requests on $repo: give it Pull requests: read and write" ;;
        *) echo "note     could not tell whether the token can write Pull requests (answer '${code:-none}')" ;;
      esac
      if [ -z "$sha" ]; then
        echo "note     push permissions not checked: no commit to branch from"
      else
        probe="rsdlc-preflight-$$-$(date +%s)"
        if gh api -X POST "repos/$repo/git/refs" -f "ref=refs/heads/$probe" -f "sha=$sha" >/dev/null 2>&1; then
          ok "token can push a branch (Contents write)"
          gh api -X DELETE "repos/$repo/git/refs/heads/$probe" >/dev/null 2>&1 || echo "note     delete the branch $probe on $repo by hand"
          if push_workflow "$probe-wf"; then
            ok "token can push a workflow file (Workflows write)"
            gh api -X DELETE "repos/$repo/git/refs/heads/$probe-wf" >/dev/null 2>&1 || echo "note     delete the branch $probe-wf on $repo by hand"
          else
            need "token cannot push a workflow file to $repo: give it Workflows: read and write (a push that touches .github/workflows is refused without it)"
          fi
        else
          need "token cannot push a branch to $repo: give it Contents: read and write"
        fi
      fi
    else
      need "token cannot read $repo through the API: the repository name or the token's access to it"
    fi
  fi
fi
[ "$missing" = 0 ] && echo "preflight: all present" || echo "preflight: something is missing (listed above); nothing was started"
exit "$missing"
