#!/bin/bash
# Checks what the board needs before it starts and names everything missing. Never reads or prints the token.
# The push checks create rsdlc-preflight-* branches and delete them. Exit 0 ready, 1 missing, 2 usage.
here="$(cd "$(dirname "$0")/.." && pwd)"   # .nexus/transit when installed
cd "$here/../.." || exit 2                    # the project
if [ -f "$here/scripts/board.conf" ]; then . "$here/scripts/board.conf" || exit 1; fi
# shellcheck source=github.sh
. "$here/scripts/github.sh"
RS_GH_CAPSULE="$here/capsules/github"; RS_GH_ROOT="$PWD/.nexus/transit-run/github"
missing=()   # each reason need was given, in order
need() { echo "MISSING  $1"; missing+=("$1"); }
ok() { echo "ok       $1"; }
note() { echo "note     $1"; }

out="" why="" kind="" http=""
# One question to GitHub. Sets out (the call's data), and for a refusal why, kind (empty when mur gave no result) and http.
ask() { rs_gh_in ask_in "$@"; }   # ask [jq options] '<one call>'
ask_in() { # ask_in <work folder> ...
  local result rc
  result="$(rs_gh "$1" "$(rs_gh_calls "${@:2}")" 2>"$1/why")"; rc=$?
  why="$(cat "$1/why")"; kind="$(rs_gh_kind "$result")"
  out="$(rs_gh_data "$result" 0 2>/dev/null)"
  http="$(jq -r '.http_status // ""' <<< "$out")"
  return "$rc"
}

probes=()
# Pushes a commit without a parent that holds one file. The branch is noted first, so an interrupted run deletes it too.
push_probe() { # push_probe <branch> <path> <text>
  probes+=("$1")
  why="the probe commit could not be made"; kind=""
  rs_gh_in push_probe_in "$@" && return 0
  case "$kind" in ""|transport_error|upstream_error) ;; *) unset 'probes[-1]' ;; esac   # GitHub refused: there is no branch
  return 1
}
push_probe_in() { # push_probe_in <work folder> <branch> <path> <text>
  local d="$1" rest="$3" name type=blob mode=100644 id sha
  git -C "$d" init -q --bare repo || return 1
  id="$(printf '%s' "$4" | git -C "$d/repo" hash-object -w --stdin)" || return 1
  while :; do   # one tree for each folder of the path, the deepest first
    name="${rest##*/}"
    id="$(printf '%s %s %s\t%s\n' "$mode" "$type" "$id" "$name" | git -C "$d/repo" mktree)" || return 1
    [ "$name" != "$rest" ] || break
    rest="${rest%/*}"; type=tree mode=040000
  done
  sha="$(GIT_AUTHOR_NAME=preflight GIT_AUTHOR_EMAIL=preflight@localhost GIT_COMMITTER_NAME=preflight GIT_COMMITTER_EMAIL=preflight@localhost \
    git -C "$d/repo" commit-tree --no-gpg-sign -m "preflight probe [skip ci]" "$id")" || return 1
  ask_in "$d" --arg s "$sha" --arg b "$2" '[{op: "push", repo_path: "repo", head_sha: $s, remote_branch: $b, force: true, expected_remote_sha: ("0" * 40)}]'
}
delete_probes() {
  local b all=("${probes[@]}"); probes=()
  for b in "${all[@]}"; do ask --arg b "$b" '[{op: "branch_delete", branch: $b}]' || note "delete the branch $b on $repo by hand: $why"; done
}
trap 'delete_probes; [ -z "${RS_GH_OPEN:-}" ] || rm -rf -- "$RS_GH_OPEN"' EXIT
trap 'exit 1' INT TERM HUP

check_github() {
  local number sha="" probe
  if ask '[{op: "pr_list", state: "all"}]'; then ok "token can read $repo"
  else
    case "$kind" in
      upstream_unauthorized) need "the GitHub token in mur's credentials is not valid: $why" ;;
      not_found) need "the token cannot see $repo: the repository name, or the token's access to it: $why" ;;
      upstream_forbidden) need "token cannot read Pull requests on $repo: give it Pull requests: read and write: $why" ;;
      *) need "cannot read $repo: $why" ;;
    esac
    return
  fi
  number="$(jq -r '.prs[0].number // empty' <<< "$out")"

  if ! ask --arg b "$trunk" '[{op: "branch_view", branch: $b}]'; then need "cannot read the branch $trunk of $repo: give the token Contents: read and write: $why"
  elif sha="$(jq -r '.head_sha // ""' <<< "$out")"; [ -z "$sha" ]; then need "$repo has no branch $trunk: cards start from it and merge into it"
  else ok "$repo has the branch $trunk"; fi

  if [ -z "$sha" ]; then note "Actions read not checked: no commit to ask about"
  elif ask --arg s "$sha" '[{op: "run_list", head_sha: $s}]'; then ok "token can read Actions"
  else need "token cannot read Actions on $repo: give it Actions: read and write (the CI check cannot see a run without it): $why"; fi

  if [ -z "$number" ]; then note "could not tell whether the token can read Commit statuses: $repo has no pull request to read them from"
  elif ! ask --argjson n "$number" '[{op: "pr_view", number: $n}]'; then need "cannot read pull request #$number of $repo: $why"
  elif jq -e 'any(.missing[]?; .needs == "Commit statuses: read")' <<< "$out" >/dev/null; then need "token cannot read Commit statuses on $repo: give it Commit statuses: read"
  else ok "token can read Commit statuses"; fi

  # Each write below asks for something that cannot succeed: no permission and no such thing are different answers.
  if ask '[{op: "run_rerun_failed", run_id: 1}]' || [ "$kind" = not_found ] || [ "$http" = 422 ]; then ok "token can write Actions (re-run)"
  elif [ "$kind" = upstream_forbidden ]; then need "token cannot write Actions on $repo: give it Actions: read and write (the CI check re-runs a run): $why"
  else note "could not tell whether the token can write Actions: $why"; fi

  if ask --arg b "$trunk" '[{op: "pr_create", title: "preflight", head: "rsdlc-no-such-branch", base: $b}]' || [ "$http" = 422 ]; then ok "token can write Pull requests"
  else
    case "$kind" in
      upstream_forbidden|not_found) need "token cannot open pull requests on $repo: give it Pull requests: read and write: $why" ;;
      *) note "could not tell whether the token can write Pull requests: $why" ;;
    esac
  fi

  probe="rsdlc-preflight-$$-$(date +%s)"
  if push_probe "$probe" preflight.txt 'A preflight probe of the runtime-rust-sdlc board. Delete this branch.
'; then
    ok "token can push a branch (Contents write)"
    if push_probe "$probe-wf" ".github/workflows/$probe.yml" 'name: preflight probe
on: workflow_dispatch
jobs:
  none:
    runs-on: ubuntu-latest
    steps:
      - run: "true"
'; then ok "token can push a workflow file (Workflows write)"
    else need "token cannot push a workflow file to $repo: give it Workflows: read and write (a push that touches .github/workflows is refused without it): $why"; fi
  else
    need "token cannot push a branch to $repo: give it Contents: read and write: $why"
  fi
  delete_probes
}

command -v git >/dev/null || need "git is not installed"
command -v nexus >/dev/null && ok "nexus" || need "nexus is not installed"
command -v cargo >/dev/null && ok "cargo" || need "cargo is not on PATH"
command -v cargo-nextest >/dev/null || cargo nextest --version >/dev/null 2>&1 || note "cargo-nextest not found: a project with test classes needs it"

tools=1
for c in jq flock timeout; do command -v "$c" >/dev/null || { need "$c is not installed (every GitHub call needs it)"; tools=0; }; done
command -v mur >/dev/null && ok "mur" || { need "mur is not installed (it runs the capsules, and every GitHub call)"; tools=0; }
repo="${RSDLC_GITHUB_REPO:-}"; trunk="${RSDLC_TRUNK_BRANCH:-main}"
if [ -z "$repo" ]; then need "no repository: board.conf has no RSDLC_GITHUB_REPO"
elif [ "$tools" = 1 ]; then
  if why="$(rs_gh_ready 2>&1)"; then ok "murmur/tool-github is installed"; check_github
  else need "the GitHub tool could not be installed: $why"; fi
fi

if why="$(GIT_TERMINAL_PROMPT=0 git ls-remote origin "refs/heads/$trunk" 2>&1 >/dev/null)"; then ok "this host's git can read origin (Transit fetches $trunk for each card)"
else
  need "this host's git cannot read origin ($(sed -E 's#(https?://)[^/@[:space:]]+@#\1#g' <<< "$why" | grep -m1 -E 'fatal|error|denied' || echo "it gave no reason")): Transit fetches $trunk for each card with this host's git, so a private repository needs a read-only git credential here (Contents: read). A public repository needs none."
fi
[ "${#missing[@]}" != 0 ] || { echo "preflight: all present"; exit 0; }

# One line on stderr with every reason: `nexus transit target provision` quotes only the last line a start command writes there.
reasons=""
for why in "${missing[@]}"; do
  line=""
  while read -r part; do part="${part%$'\r'}"; [ -z "$part" ] || line+="${line:+ }$part"; done <<< "$why"
  reasons+="${reasons:+; }$line"
done
echo "preflight: nothing was started. Missing: $reasons" >&2
exit 1
