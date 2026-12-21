#!/bin/bash
# board.sh <command> ...   What an owner runs that Nexus does not. (The stages' own scripts are route.sh, guard.sh, ship.sh,
# observe.sh; gate.sh and regress.sh are the checks; lib.sh and stack.sh are shared; board.conf holds the settings.)
# Not here, because Nexus does it: `nexus transit preset install` (install and settings), `nexus transit restart <card> Plan`
# (trunk moved under a card), `nexus transit cost` (spend), `nexus transit needs` (who waits, with the commands).
#   start [daemon|run|tick]      check what the board needs (preflight.sh), then start Transit with the environment the capsules need
#   preflight                    only the check: the programs, here and inside the capsules, the GitHub token, Transit's fetch, and the trunk's tests
#   operator setup|start|stop    the standing operator capsule
board_env() {   # the board's settings and toolchain. Sets here, the board folder, and project
  # Capsules get only the variables their manifest lists, so the daemon must hold them first.
  here="$(cd "$(dirname "$0")/.." && pwd)"
  project="$(cd "$here/../.." && pwd)"
  # shellcheck source=board.conf
  if [ -f "$here/scripts/board.conf" ]; then . "$here/scripts/board.conf" || exit 1; fi
  export RUSTUP_HOME="${RSDLC_RUSTUP_HOME:-${RUSTUP_HOME:-$HOME/.rustup}}"
  export CARGO_HOME="${RSDLC_CARGO_HOME:-${CARGO_HOME:-$HOME/.cargo}}"
  export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-$(rustup show active-toolchain 2>/dev/null | cut -d' ' -f1)}"
  [ -n "$RUSTUP_TOOLCHAIN" ] || { echo "board.sh $cmd: no active rust toolchain; set RUSTUP_TOOLCHAIN" >&2; exit 1; }
  export RSDLC_PERF_LOCK="${RSDLC_PERF_LOCK:-/tmp/rsdlc-perf.lock}"
  export RSDLC_TRUNK="${RSDLC_TRUNK:-${RSDLC_TRUNK_BRANCH:-main}}"   # the branch cards merge into (board.conf)
}

cmd_start() (
  board_env
  mode="${1:-daemon}"
  [ -z "${RSDLC_VERIFY_DIR:-}" ] || mkdir -p "$RSDLC_VERIFY_DIR/bundles" "$RSDLC_VERIFY_DIR/work" "$RSDLC_VERIFY_DIR/contracts"
  bash "$here/scripts/preflight.sh" || exit 1
  case "$mode" in
    daemon) exec nexus transit daemon --project "$project" "${@:2}" ;;
    run)    exec nexus transit run --project "$project" "${@:2}" ;;
    tick)   exec nexus transit tick --project "$project" "${@:2}" ;;
    *) echo "usage: board.sh start [daemon|run|tick]" >&2; exit 2 ;;
  esac
)

cmd_operator() (
  # The operator capsule runs on the subscription; its rules are in capsules/operator-rules.md.
  set -e
  here="$(cd "$(dirname "$0")/.." && pwd)"
  project="$(cd "$here/../.." && pwd)"
  op="$here/operators/operator"
  port="${RSDLC_OPERATOR_PORT:-4588}"
  case "${1:-}" in
  setup)
    nexus transit operator init --name operator --model claude-subscription --tool-port "$port" --project "$project" >/dev/null
    sed -i '/^## This board: runtime-rust-sdlc/,$d' "$op/instructions.md"
    sed -i -e :a -e '/^\n*$/{$d;N;ba' -e '}' "$op/instructions.md"
    cat "$here/capsules/operator-rules.md" >> "$op/instructions.md"
    echo "operator written to $op (verbs: $(sed -n 's/.*verbs: //p' "$op/murmur.yaml"))" ;;
  start)
    mkdir -p "$op/run"
    mkdir -p "${project}-clones"   # the capsule's work folder: the cards' clones live here, and it must exist before the first card
    pgrep -f "nexus transit serve --port $port" >/dev/null || (setsid nohup nexus transit serve --port "$port" --project "$project" > "$op/run/serve.log" 2>&1 &)
    for _ in $(seq 1 20); do [ -f "$HOME/.nexus/transit/tool.key" ] && break; sleep 1; done
    mur config set -g credentials.NEXUS_TRANSIT_TOOL_KEY "$(cat "$HOME/.nexus/transit/tool.key")" >/dev/null
    (cd "$op" && mur install >/dev/null 2>&1)
    (cd "$op" && setsid nohup mur run --workdir "${project}-clones" > "$op/run/capsule.log" 2>&1 &)
    for _ in $(seq 1 30); do door="$(sed -n 's/^murmur: url //p' "$op/run/capsule.log" | head -n 1)"; [ -n "$door" ] && break; sleep 1; done
    [ -n "${door:-}" ] || { echo "the operator capsule printed no door; see $op/run/capsule.log" >&2; exit 1; }
    nexus transit subscribe "$door" --name operator --operator --events escalation --project "$project"
    echo "operator running at $door" ;;
  stop)
    pkill -f "nexus transit serve --port $port" 2>/dev/null || true
    pkill -f "mur run --workdir ${project}-clones" 2>/dev/null || true
    nexus transit unsubscribe operator --project "$project" 2>/dev/null || true ;;
  *) echo "usage: board.sh operator setup|start|stop" >&2; exit 2 ;;
  esac
)

cmd="${1:-}"; [ $# -gt 0 ] && shift
case "$cmd" in
  start|operator) "cmd_$cmd" "$@" ;;
  preflight) board_env; exec bash "$here/scripts/preflight.sh" ;;
  *) sed -n '2,8p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2 ;;
esac
