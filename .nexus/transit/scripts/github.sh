#!/bin/bash
# The scripts' only route to GitHub: murmur/tool-github calls, run by the script capsule in capsules/github. No model, no tokens.
# lib.sh and preflight.sh source it; it only defines functions. mur holds the GitHub token and the capsule's gateway
# attaches it, so no script sees it. RS_GH_CAPSULE is the capsule folder and RS_GH_ROOT holds the work folders; left unset
# they are lib.sh's board folder and run data.

rs_gh_capsule() { if [ -n "${RS_GH_CAPSULE:-}" ]; then printf '%s' "$RS_GH_CAPSULE"; else printf '%s/capsules/github' "$(rs_board)"; fi; }
rs_gh_root() { # fails when there is no board to keep run data for
  local data="${RS_GH_ROOT:-}"
  [ -n "$data" ] || { data="$(rs_data)"; [ -n "$data" ] || { echo "no board folder to keep run data for: RSDLC_BOARD is not set" >&2; return 1; }; data="$data/github"; }
  printf '%s' "$data"
}
rs_gh_owner() { printf '%s' "${RSDLC_GITHUB_REPO%%/*}"; }

# A fresh work folder for the capsule; the caller removes it. One a killed script left is removed after a day.
rs_gh_dir() {
  local root; root="$(rs_gh_root)" || return 1
  mkdir -p "$root" || return 1
  find "$root" -mindepth 1 -maxdepth 1 -type d -name 'run.*' -mmin +1440 -exec rm -rf -- {} + 2>/dev/null
  mktemp -d "$root/run.XXXXXX"
}
rs_gh_in() { # rs_gh_in <function> [args]   runs `<function> <fresh work folder> [args]` in this shell, then removes the folder
  local d rc outer="${RS_GH_OPEN:-}"; d="$(rs_gh_dir)" || return 1
  RS_GH_OPEN="$d"   # the folder in use, for a script that cleans up when it is interrupted
  "$1" "$d" "${@:2}"; rc=$?
  rm -rf -- "$d"; RS_GH_OPEN="$outer"
  return "$rc"
}

# mur's own line from its output on stdin: the one with an error code, else the last one.
rs_gh_mur_why() { awk '/E-[A-Z]+(-[A-Z]+)?-[0-9][0-9][0-9]/ { hit = $0; exit } NF { last = $0 } END { $0 = (hit != "") ? hit : last; sub(/^[ \t]+/, ""); print }'; }

# The pinned tool, installed once per board. Nexus pins only the capsules a stage names, so this folder is the scripts' to install.
rs_gh_ready() {
  local c v have root out rc
  c="$(rs_gh_capsule)"
  v="$(sed -n '/^- name: murmur\/tool-github$/,/resolved_version:/s/^ *resolved_version: *//p' "$c/murmur.lock" 2>/dev/null)"
  [ -n "$v" ] || { echo "$c/murmur.lock pins no murmur/tool-github: run nexus transit preset install again" >&2; return 1; }
  have="$c/.murmur/artifacts/murmur/tool-github/$v"
  [ ! -d "$have" ] || return 0
  root="$(rs_gh_root)" || return 1
  mkdir -p "$(dirname "$root")" || return 1
  out="$(
    exec 9>"$root.lock" 2>&1
    flock -w 300 9 || { echo "another script has held $root.lock for 300 seconds"; exit 1; }
    [ ! -d "$have" ] || exit 0
    cd "$c" && timeout -k 10 300 mur install --frozen </dev/null 9>&-
  )"; rc=$?
  [ "$rc" != 0 ] || return 0
  case "$rc" in 124|137) out="it did not finish within 300 seconds" ;; *) out="$(rs_gh_mur_why <<< "$out")" ;; esac
  printf 'mur install --frozen in %s: %s\n' "$c" "${out:-exit $rc}" >&2
  return 1
}

# One run. Never take the reason from mur's stderr when there is a result file: there it is a wasm backtrace.
rs_gh_once() {
  local d="$1" rc why out="$1/out/result.txt" limit="${RS_GH_TIMEOUT:-540}"
  rm -f "$out"
  printf '{"calls":%s}\n' "$2" > "$d/calls.json"
  (cd "$(rs_gh_capsule)" && timeout -k 10 "$limit" mur run --workdir "$d" --task "$d/calls.json") </dev/null >/dev/null 2>"$d/mur.err"; rc=$?
  [ ! -f "$out" ] || cat "$out"
  [ "$rc" != 0 ] || return 0
  if [ -f "$out" ]; then
    why="$(jq -r 'if .outcome == "running" then "the GitHub capsule did not finish" else
      (.calls[.failed_call // 0] // {}) as $c | (try ($c.data | fromjson) catch {}) as $e
      | ($e.message // .error // "failed") as $m | ($e.request.github_message // "") as $g
      | (if $m | contains($g) then $m else "\($m): \($g)" end) as $said
      | "\($c.input.op // "call"): \($said[0:450])\(if $e.error_kind then " (\($e.error_kind))" else "" end)" end' "$out" 2>/dev/null)"
  else
    why="$(rs_gh_mur_why < "$d/mur.err")"
  fi
  case "$rc" in 124|137) why="mur run did not finish within $limit seconds" ;; esac
  printf '%s\n' "${why:-mur run exited $rc}" | tr '\n' ' ' | cut -c1-600 | sed 's/ *$//' >&2
  return 1
}

# rs_gh <work folder> <calls, a JSON array>   Runs the calls in order, stopping at the first that does not pass, and prints the
# result file. Exit 0: every call passed. Exit 1: the reason is one line on stderr. A list of reads is tried once more when the
# network or GitHub's server failed; a write never is.
rs_gh() {
  local out rc
  rs_gh_ready || return 1
  out="$(rs_gh_once "$1" "$2" 2>"$1/once.err")"; rc=$?
  if [ "$rc" != 0 ] && rs_gh_again "$2" "$out"; then
    sleep "${RS_GH_RETRY_WAIT:-5}"
    out="$(rs_gh_once "$1" "$2" 2>"$1/once.err")"; rc=$?
  fi
  [ -z "$out" ] || printf '%s\n' "$out"
  [ "$rc" = 0 ] || cat "$1/once.err" >&2
  return "$rc"
}
rs_gh_again() { # rs_gh_again <calls> <result>
  [ -n "$2" ] || return 1
  jq -e 'all(.[]; .input.op | IN("branch_view", "pr_list", "pr_view", "run_list", "run_jobs", "job_log", "fetch"))' <<< "$1" >/dev/null 2>&1 || return 1
  jq -e '(.calls[.failed_call // 0].data // "{}" | fromjson) | .error_kind == "transport_error" or (.error_kind == "upstream_error" and (.http_status // 0) >= 500)' <<< "$2" >/dev/null 2>&1
}

rs_gh_calls() { # rs_gh_calls [jq options] '<jq array of tool-github inputs>'   the calls array, every value quoted by jq
  jq -cn "${@:1:$#-1}" "${*: -1} | map({tool: \"tool-github\", input: .})"
}
rs_gh_ask() { rs_gh_in rs_gh_ask_in "$@"; }   # rs_gh_ask [jq options] '<inputs>'   rs_gh for calls that need no file
rs_gh_ask_in() { rs_gh "$1" "$(rs_gh_calls "${@:2}")"; }
rs_gh_data() { jq -c --argjson i "$2" '.calls[$i].data | fromjson' <<< "$1"; }   # rs_gh_data <result> <call index>
rs_gh_kind() { jq -r '(.calls[.failed_call // 0].data // "{}" | fromjson | .error_kind) // ""' <<< "$1" 2>/dev/null; }   # the refused call's error_kind
