#!/bin/bash
# Checks what the board needs before it starts and names everything missing. Never reads or prints the token.
# The push checks create rsdlc-preflight-* branches and delete them. The last two checks start the programs inside the
# capsules and compile the trunk's tests in a clone of its own, under RSDLC_CACHE. Exit 0 ready, 1 missing, 2 usage.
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
build=""   # the running compile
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
trap '[ -z "$build" ] || kill "$build" 2>/dev/null; delete_probes; [ -z "${RS_GH_OPEN:-}" ] || rm -rf -- "$RS_GH_OPEN"' EXIT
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

# The trunk as origin has it, in a clone of its own: the project's checkout is not touched. Files that did not change keep
# their times, so a later start compiles only what changed. .cargo/ holds the offline settings the last compile wrote
# there, and with them cargo could not vendor a Cargo.lock that changed.
trunk_clone() { # trunk_clone <dir>
  mkdir -p "$(dirname "$1")" &&
    GIT_TERMINAL_PROMPT=0 git fetch -q --no-tags origin "+refs/heads/$trunk:refs/remotes/origin/$trunk" &&
    { [ -d "$1/.git" ] || git -C "$(dirname "$1")" init -q "$1"; } &&
    git -C "$1" fetch -q --no-tags --update-shallow "$PWD" "+refs/remotes/origin/$trunk:refs/remotes/origin/$trunk" &&
    git -C "$1" clean -fdxq -- .cargo &&
    git -C "$1" checkout -q -f --detach "refs/remotes/origin/$trunk"
}
# Whether a program fails outside the capsules too. Not run in the project: its checkout stays as it is.
fails_here() { ! (cd "${TMPDIR:-/tmp}" && timeout -k 5 30 "$@") </dev/null >/dev/null 2>&1; }   # fails_here <program> <argument>...
# Whether each program starts inside the capsules that use it: shell.allow, the sandbox and this host together.
check_programs() { # check_programs <program>...
  local role names said rows="" line probe
  names="$(IFS=,; echo "$*")"
  for role in builder reviewer verifier; do
    # The exit code is not read: it also covers findings that are not about programs.
    said="$(cd "$here/capsules/${RSDLC_TRANSPORT:-set1-process}/$role" 2>/dev/null && timeout 300 mur doctor --json --programs "$names" 2>/dev/null)"
    rows+="$(jq -c --arg role "$role" '
      if (.programs.probed | type) == "array" then .programs.probed[] | select(.status != "runs")
        | {program, $role, cause, probe, why: (.reason + (if .cause == "failed" then " (" + (.detail | split("\n")[0]) + ")" else "" end))}
      else {program: null, $role, cause: null, why: ([.findings[]? | select(.severity == "error") | .message][0] // "it named no program")} end' <<< "${said:-null}" 2>/dev/null ||
      jq -nc --arg role "$role" '{program: null, $role, cause: null, why: "it gave no result"}')"$'\n'
  done
  # mur asks most programs for their --version, and some know no such argument. A probe that fails on this machine too does
  # not show that the capsule is the reason. The probes of cargo and cc compile files that only mur has, so they cannot be
  # repeated here; cargo-nextest knows --version.
  while IFS= read -r line; do
    mapfile -t probe < <(jq -r '.probe[]' <<< "$line")
    fails_here "${probe[@]}" || continue
    note "${probe[0]} starts in the capsules, but \"${probe[*]}\" fails on this machine too, so it could not be checked"
    rows="$(jq -c --arg p "${probe[0]}" 'select(.program != $p or .cause != "failed")' <<< "$rows")"
    names="$(jq -rn --arg n "$names" --arg p "${probe[0]}" '$n | split(",") - [$p] | join(",")')"
  done < <(jq -cs 'map(select(.cause == "failed" and .probe[0] == .program and (.program | IN("cargo", "cargo-nextest", "cc") | not))) | unique_by(.program)[]' <<< "$rows")
  if [ -z "${rows//$'\n'/}" ]; then [ -z "$names" ] || ok "the builder, reviewer and verifier capsules run: ${names//,/, }"; return; fi
  while IFS= read -r line; do need "$line"; done < <(jq -rs --arg extra " ${RSDLC_EXTRA_PROGRAMS:-} " '
    def capsules: map(.role) | if length > 1 then (.[:-1] | join(", ")) + " and " + .[-1] + " capsules" else .[0] + " capsule" end;
    group_by([.program, .why])[] | .[0] as $f
    | if $f.program == null then "mur doctor could not check the programs of the \(capsules): \($f.why)"
      else "\($f.program) does not run in the \(capsules): \($f.why)"
        + (if $f.cause == "not-in-shell-allow" then "; the manifests on this machine are older than the settings: run nexus transit preset install preset-runtime-rust-sdlc again"
           elif $f.cause == "not-installed" then "; install it on this machine"
           elif ($extra | contains(" " + $f.program + " ")) then "; extra_programs only allows a program by name, and this one needs more (README.md, \"Extra programs\"): take it out of extra_programs"
           else "" end) end' <<< "$rows")
}
# The packages of RSDLC_APT_PACKAGES that dpkg-query says this machine lacks, as "; apt_packages names …", else
# nothing. Nothing either without dpkg-query, and nothing of a package dpkg-query cannot answer for. Installs nothing.
apt_missing() {
  local p said rc lacks="" pkgs=()
  read -ra pkgs <<< "${RSDLC_APT_PACKAGES:-}"
  [ "${#pkgs[@]}" != 0 ] && command -v dpkg-query >/dev/null || return 0
  for p in "${pkgs[@]}"; do
    said="$(dpkg-query -W -f='${db:Status-Status}' "$p" </dev/null 2>/dev/null)"; rc=$?
    if { [ "$rc" = 0 ] && [ "$said" != installed ]; } || [ "$rc" = 1 ]; then lacks+="${lacks:+, }$p"; fi
  done
  [ -z "$lacks" ] || printf '; apt_packages names packages this machine does not have: %s' "$lacks"
}
check_tests() { # check_tests <clone>
  local log="$1.log" said rc secs="${RSDLC_ROUTE_TIMEOUT_SECS:-900}"
  [ -f "$1/Cargo.toml" ] || { note "$trunk has no Cargo.toml: there are no tests to compile"; return; }
  note "compiling the tests of $trunk (the first time can take as long as a full build)"
  said="$(mktemp)"
  # In the background, so that stopping preflight stops the build too.
  timeout "$secs" bash "$here/scripts/trunk-tests.sh" "$1" "$log" > "$said" 2>/dev/null & build=$!
  wait "$build"; rc=$?; build=""
  case "$rc" in
    0) ok "the tests of $trunk compile" ;;
    124) need "the tests of $trunk did not compile within $secs s (route_timeout_secs): what is built is kept, so start again, or raise it" ;;
    *) need "the tests of $trunk do not compile: $(cat "$said") (cargo's output: $log)$(apt_missing)" ;;
  esac
  rm -f -- "$said"
}
no_login() { sed -E 's#(https?://)[^/@[:space:]]+@#\1#g'; }   # git names the remote in its errors, with a token the URL holds

command -v git >/dev/null || need "git is not installed"
command -v nexus >/dev/null && ok "nexus" || need "nexus is not installed"
command -v cargo >/dev/null && ok "cargo" || need "cargo is not on PATH"

tools=1
for c in jq flock timeout; do command -v "$c" >/dev/null || { need "$c is not installed (every GitHub call needs it)"; tools=0; }; done
command -v mur >/dev/null && ok "mur" || { need "mur is not installed (it runs the capsules, and every GitHub call)"; tools=0; }
repo="${RSDLC_GITHUB_REPO:-}"; trunk="${RSDLC_TRUNK_BRANCH:-main}"
if [ -z "$repo" ]; then need "no repository: board.conf has no RSDLC_GITHUB_REPO"
elif [ "$tools" = 1 ]; then
  if why="$(rs_gh_ready 2>&1)"; then ok "murmur/tool-github is installed"; check_github
  else need "the GitHub tool could not be installed: $why"; fi
fi

export RSDLC_CACHE="${RSDLC_CACHE:-$HOME/.cache/rsdlc}"
RSDLC_TARGET_KEY="preflight-$(printf '%s' "$PWD" | sha1sum | cut -c1-8)"; export RSDLC_TARGET_KEY
clone="$RSDLC_CACHE/clone-$RSDLC_TARGET_KEY"; cloned=0
if why="$(GIT_TERMINAL_PROMPT=0 git ls-remote origin "refs/heads/$trunk" 2>&1 >/dev/null)"; then ok "this host's git can read origin (Transit fetches $trunk for each card)"
  if why="$(trunk_clone "$clone" 2>&1)"; then cloned=1; else need "cannot check out $trunk to compile its tests: $(no_login <<< "$why")"; fi
else
  need "this host's git cannot read origin ($(no_login <<< "$why" | grep -m1 -E 'fatal|error|denied' || echo "it gave no reason")): Transit fetches $trunk for each card with this host's git, so a private repository needs a read-only git credential here (Contents: read). A public repository needs none."
fi

programs=()
command -v cargo >/dev/null && programs+=(cargo)
# shellcheck source=stack.sh
if [ "$cloned" = 1 ] && (cd "$clone" && . "$here/scripts/stack.sh" && stack_has_classes); then
  if command -v cargo-nextest >/dev/null; then programs+=(cargo-nextest)
  else need "cargo-nextest is not on PATH, and the project has test classes (.config/nextest.toml)"; fi
fi
for c in ${RSDLC_EXTRA_PROGRAMS:-}; do case " ${programs[*]} " in *" $c "*) ;; *) programs+=("$c") ;; esac; done
if [ "$tools" = 1 ] && [ "${#programs[@]}" != 0 ]; then check_programs "${programs[@]}"; fi
if [ "$cloned" = 1 ] && command -v cargo >/dev/null && command -v timeout >/dev/null; then check_tests "$clone"; fi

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
