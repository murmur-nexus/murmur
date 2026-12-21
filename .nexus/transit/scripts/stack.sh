#!/bin/bash
# Everything Rust-specific in scripts/. For another stack, rewrite these functions and keep their contracts:
# each runs in the repository root, prints little, and returns 0 for pass.

[ -f "$(dirname "${BASH_SOURCE[0]}")/env.sh" ] && . "$(dirname "${BASH_SOURCE[0]}")/env.sh"
STACK_TRUNK="${RSDLC_TRUNK:-main}"
# Paths only Plan may change, in the root package and in workspace members.
STACK_PROTECTED_RE='^((crates/[^/]+/)?tests/|AGENTS\.md$|rust-toolchain)'
# Paths only Review may add; matched before STACK_PROTECTED_RE.
STACK_REGRESS_RE='^(tests|crates/[^/]+/tests)/regress_[^/]*\.rs$'
# Test registries: whoever adds a test file declares it there.
STACK_REGISTRY_RE='^(\.config/nextest\.toml|(crates/[^/]+/)?tests/[^/]+/main\.rs)$'
# Lists Plan may add lines to but not otherwise change.
STACK_APPEND_RE='^\.config/test-classes\.tsv$'
stack_protected() { printf '%s' "$1" | grep -Eq "$STACK_PROTECTED_RE" && ! printf '%s' "$1" | grep -Eq "$STACK_REGRESS_RE|$STACK_REGISTRY_RE"; }
stack_proof_file() { # a proof named <file>::<fn> lives in tests/<file>.rs or in a workspace member's crates/<m>/tests/<file>.rs
  local f="${1%%::*}" p
  if [ -f "tests/$f.rs" ]; then printf 'tests/%s.rs' "$f"; return; fi
  for p in crates/*/tests/"$f".rs; do [ -f "$p" ] && { printf '%s' "$p"; return; }; done
  printf 'tests/%s.rs' "$f"
}
stack_proof_pkg() { case "$1" in crates/*/tests/*) sed -n 's/^name *= *"\(.*\)"/\1/p' "crates/$(printf '%s' "$1" | cut -d/ -f2)/Cargo.toml" | head -n 1 ;; esac; }
stack_proof_fn() { printf '%s' "${1##*::}"; }
# Test name prefixes: perf_ runs serially, host_ needs the host, ns_ needs OS isolation.
STACK_PERF_PREFIX='perf_'
STACK_HOST_PREFIX='host_'
STACK_NS_PREFIX='ns_'
# A test that prints this skipped itself and proves nothing.
STACK_SKIP_MARK='\[SKIP[A-Za-z -]*\]'

# One build folder per clone: a shared one makes clones run each other's binaries.
stack_large() { [ -f Cargo.lock ] && [ "$(grep -c '^name = ' Cargo.lock)" -gt "${RSDLC_SEED_MIN_PACKAGES:-300}" ]; }
# Follow Nexus's rebase_on_start: it moves the branch but not the clone's origin/<trunk>.
stack_follow_start_point() {
  local sp; sp="$(git rev-parse -q --verify refs/remotes/nexus-transit/start-point 2>/dev/null)" || return 0
  git merge-base --is-ancestor "origin/$STACK_TRUNK" "$sp" 2>/dev/null && git merge-base --is-ancestor "$sp" HEAD 2>/dev/null \
    && git update-ref "refs/remotes/origin/$STACK_TRUNK" "$sp" 2>/dev/null
  return 0
}
stack_env() {
  export CARGO_TERM_COLOR=never CARGO_INCREMENTAL=0 RUST_BACKTRACE=0
  stack_follow_start_point
  if [ "${RSDLC_HOST:-0}" = 1 ]; then
    RSDLC_CACHE="${RSDLC_CACHE:-$HOME/.cache/rsdlc}"; export RSDLC_CACHE
    RSDLC_TARGET_KEY="${RSDLC_TARGET_KEY:-$(pwd | sha1sum | cut -c1-10)}"; export RSDLC_TARGET_KEY
    export CARGO_TARGET_DIR="$RSDLC_CACHE/target-$RSDLC_TARGET_KEY"
    mkdir -p "$CARGO_TARGET_DIR"
    # Some tests write under <checkout>/target even when cargo builds elsewhere.
    [ ! -f Cargo.toml ] || mkdir -p target
    [ -f "$CARGO_TARGET_DIR/CACHEDIR.TAG" ] || printf 'Signature: 8a477f597d28d172789f06886806bc55\n# Cargo build cache of runtime-rust-sdlc.\n' > "$CARGO_TARGET_DIR/CACHEDIR.TAG"
    if stack_large; then export CARGO_PROFILE_DEV_DEBUG="${RSDLC_DEBUGINFO:-0}" CARGO_PROFILE_TEST_DEBUG="${RSDLC_DEBUGINFO:-0}"; fi
  else
    # Jobs and test threads follow the capsule's CPU limit.
    if [ -n "${RSDLC_CAPSULE_JOBS:-}" ]; then
      export CARGO_BUILD_JOBS="$RSDLC_CAPSULE_JOBS" NEXTEST_TEST_THREADS="$RSDLC_CAPSULE_JOBS" RUST_TEST_THREADS="$RSDLC_CAPSULE_JOBS"
    fi
    stack_distrust_seed
  fi
}

# A seeded target can hold another clone's workspace crates: mark sources newer so they rebuild.
stack_distrust_seed() {
  [ -n "${CARGO_TARGET_DIR:-}" ] && [ -d "$CARGO_TARGET_DIR" ] && [ ! -f "$CARGO_TARGET_DIR/.rsdlc-sources-newer" ] || return 0
  git ls-files -z | xargs -0 touch -c -- && : > "$CARGO_TARGET_DIR/.rsdlc-sources-newer"
}

# A project with class-* nextest profiles decides what runs where; a plain `cargo test` in a capsule
# would skip isolation tests and still pass.
stack_has_classes() { [ -f .config/nextest.toml ] && grep -q '^\[profile\.class-capsule\]' .config/nextest.toml; }
stack_classes() { stack_has_classes && command -v cargo-nextest >/dev/null; }
stack_class_args() { sed -n 's/^args = \[\(.*\)\]/\1/p' .config/test-classes.toml 2>/dev/null | head -n 1 | tr -d '",'; }
stack_added_test_files() { git diff --name-only --no-renames --diff-filter=A "origin/$STACK_TRUNK" 2>/dev/null | grep -E '^(crates/[^/]+/)?tests/[^/]+\.rs$'; }
# New test files that no test binary compiles.
stack_orphans() {
  local p bad=0
  while read -r p; do
    stack_test_target "$p" >/dev/null && continue
    echo "$p is compiled by no test binary: declare it in a merged binary's tests/<binary>/main.rs as '#[path = \"../$(basename "$p")\"] mod $(basename "$p" .rs);', in sorted order"
    bad=1
  done < <(stack_added_test_files)
  return $bad
}
stack_class_filters() {
  awk '/^\[/{on=($0 ~ /^\[+profile\.class-[a-z]+\]$/)} on && !/^[[:space:]]*#/' .config/nextest.toml | tr '\n' ' ' | tr -s ' '
}
# New test files that no class profile selects.
stack_unclassified() {
  local p bad=0 pkg bin mod target filters
  stack_classes && [ -f scripts/test-classes.py ] || return 0
  filters="$(stack_class_filters)"
  while read -r p; do
    target="$(stack_test_target "$p")" || continue   # stack_orphans names it
    read -r bin mod <<<"$target"; pkg="$(stack_proof_pkg "$p")"; [ -n "$pkg" ] || pkg="$(sed -n 's/^name *= *"\(.*\)"/\1/p' Cargo.toml | head -n 1)"
    if [ -z "$mod" ]; then
      grep -qF "binary_id($pkg::$bin)" <<<"$filters" && continue
      echo "$p is in no test class: add '| binary_id($pkg::$bin)' to the default-filter of [profile.class-capsule] (of [profile.class-isolation] if the file has ${STACK_NS_PREFIX} tests) in .config/nextest.toml"
    else
      grep -Eq "binary_id\($pkg::$bin\) *& *test\((/\^\(?([A-Za-z0-9_]+\|)*$mod(\|[A-Za-z0-9_]+)*\)?::|=$mod::)" <<<"$filters" && continue
      grep -Eq "binary_id\($pkg::$bin\)[ )]*(\||\"|$)" <<<"$filters" && continue
      echo "$p is in no test class: in .config/nextest.toml add '|$mod' to the module list of binary_id($pkg::$bin) in [profile.class-capsule] (in [profile.class-isolation] if the file has ${STACK_NS_PREFIX} tests)"
    fi
    bad=1
  done < <(stack_added_test_files)
  return $bad
}
# New tests with no row in .config/test-classes.tsv, with the command that adds each one.
stack_missing_class_rows() {
  local list=.config/test-classes.tsv new pkg manifest json tests found work bid test ignored tkind like prev row bad=0 tab=$'\t'
  [ -f "$list" ] && stack_classes || return 0
  new="$(rs_new_tests | while read -r f fn; do printf '%s %s\n' "$(stack_pkg_name "$(stack_crate_dir "$f")")" "$fn"; done | sort -u)"
  [ -n "$new" ] || return 0
  found=""
  for pkg in $(printf '%s\n' "$new" | cut -d' ' -f1 | sort -u); do
    manifest="$(grep -l "^name *= *\"$pkg\"" Cargo.toml crates/*/Cargo.toml 2>/dev/null | head -n 1)"
    if ! json="$(cargo nextest list -p "$pkg" $(stack_features "$manifest") --run-ignored all --message-format json 2>/dev/null)"; then
      echo "not checked: cargo nextest could not list the tests of $pkg"; continue
    fi
    tests="$(printf '%s' "$json" | jq -r '."rust-suites"[] | ."binary-id" as $b | .kind as $k | .testcases | to_entries[] | [$b, .key, (.value.ignored | tostring), $k] | @tsv')"
    found="$found$(printf '%s\n' "$tests" | awk -F'\t' -v want="$(printf '%s\n' "$new" | awk -v p="$pkg" '$1==p {printf "%s ", $2}')" '
      BEGIN { n = split(want, w, " "); for (i = 1; i <= n; i++) is[w[i]] = 1 }
      NF == 4 { m = split($2, a, "::"); if (a[m] in is) print }')"$'\n'
  done
  work="$(mktemp)"; cp "$list" "$work"
  while IFS=$'\t' read -r bid test ignored tkind; do
    [ -n "$test" ] || continue
    awk -F'\t' -v b="$bid" -v t="$test" '$1==b && $2==t {f=1} END {exit !f}' "$work" && continue
    like="$(awk -F'\t' -v b="$bid" -v m="${test%::*}::" 'NF==6 && $1==b { if (any=="") any=$3 FS $4 FS $5; if (index($2,m)==1) { print $3 FS $4 FS $5; hit=1; exit } } END { if (!hit && any!="") print any }' "$work")"
    if [ -z "$like" ]; then
      case "$tkind" in lib|bin|proc-macro) like="capsule${tab}unit${tab}beta-all" ;; *) like="capsule${tab}integration${tab}beta-all" ;; esac
    fi
    prev="$(LC_ALL=C awk -F'\t' -v b="$bid" -v t="$test" 'NF==6 && $1!="binary_id" { k = $1 "\001" $2; if (k < b "\001" t && k > best) { best = k; p = $1 "\\t" $2 } } END { print p }' "$work")"
    [ -n "$prev" ] || prev='binary_id\ttest'
    row="$bid${tab}$test${tab}$like${tab}$ignored"
    echo "$bid $test has no row in $list. Add it with:"
    printf "  sed -i '/^%s\\\\t/a %s' %s\n" "$prev" "${row//$tab/\\t}" "$list"
    printf '%s\n' "$row" >> "$work"
    bad=1
  done < <(printf '%s' "$found" | grep . | LC_ALL=C sort -u)
  rm -f -- "$work"
  return $bad
}
# The class list may gain names, never lose one.
stack_classlist_lost() {
  git cat-file -e "origin/$STACK_TRUNK:.config/nextest.toml" 2>/dev/null || return 0
  comm -23 <(git show "origin/$STACK_TRUNK:.config/nextest.toml" | grep -oE '[A-Za-z0-9_:=-]+' | sort) \
           <(grep -oE '[A-Za-z0-9_:=-]+' .config/nextest.toml | sort) | head -n 5
}

stack_compile() {
  if stack_classes; then cargo nextest run --profile class-capsule $(stack_class_args) --no-run 2>&1; return; fi
  cargo test --workspace --no-run --all-targets -q 2>&1
}
# Why a compile failed, in one line: the missing library, the first error and where it is.
stack_compile_why() { # stack_compile_why <log>
  {
    grep -m1 -oE "cannot find -l[^ :]+|unable to find library -l[^ :]+|The system library .* was not found" "$1"
    grep -m1 -E '^error(\[E[0-9]+\])?: ' "$1"
    grep -m1 -E '^ +--> ' "$1" | sed 's/^ *--> /at /'
  } | tr -s '\r\n' ' ' | sed 's/ $//' | cut -c1-400
}
stack_fmt() { cargo fmt --all --check 2>&1; }
# Seeds mur's build cache from the host build, for large workspaces only.
stack_seed_build_cache() {
  command -v mur >/dev/null 2>&1 && [ -f Cargo.lock ] && [ -d "${CARGO_TARGET_DIR:-}" ] || return 0
  [ "$(grep -c '^name = ' Cargo.lock)" -gt "${RSDLC_SEED_MIN_PACKAGES:-300}" ] || return 0
  stack_forget_members "$CARGO_TARGET_DIR" || { echo "not seeded: could not list the workspace crates, and a seed that holds them can run another clone's binary"; return 0; }
  # --workdir-max-bytes must match the capsules' workdir_max_bytes.
  mur build-cache add --lockfile "$PWD/Cargo.lock" --workdir-max-bytes "${RSDLC_WORKDIR_MAX_BYTES:-42949672960}" "$CARGO_TARGET_DIR" 2>&1 | head -n 1
}
# Drops workspace fingerprints from the seed, so a capsule never runs another clone's binary.
stack_forget_members() { # stack_forget_members <target dir>
  local names n
  names="$(cargo metadata --offline --format-version 1 2>/dev/null | jq -r '.packages[] | select(.source == null) | .name')"
  [ -n "$names" ] || return 1
  for n in $names; do
    find "$1" -type d -regextype posix-extended \( -regex ".*/\.fingerprint/$n-[0-9a-f]{16}" -o -regex ".*/build/$n/[0-9a-f]{16}/fingerprint" \) -prune -exec rm -rf -- {} + || return 1
  done
}
stack_lint() { cargo clippy --workspace --all-targets -q -- -D warnings 2>&1; }

# With full_suite=ci, local stages run only the tests the diff affects.
stack_scoped() { [ "${RSDLC_FULL_SUITE:-local}" = ci ]; }
# Log lines that mean the code failed, not the runner or the network.
STACK_CI_CODE_FAILURE='error(\[E[0-9]+\])?: |(FAIL|TIMEOUT) \[|test result: FAILED|panicked at|Diff in '
stack_where_suite_runs() { if stack_scoped; then echo "The full suite runs in CI on the pull request."; else echo "The full suite ran on the host."; fi; }
stack_changed() { git diff --name-only --no-renames "origin/$STACK_TRUNK" 2>/dev/null; }
stack_crate_dir() { case "$1" in crates/*/*) printf 'crates/%s/' "$(printf '%s' "$1" | cut -d/ -f2)" ;; esac; }
stack_pkg_name() { sed -n 's/^name *= *"\(.*\)"/\1/p' "${1}Cargo.toml" | head -n 1; }
# Names a test could mention for this diff.
stack_diff_names() {
  local diff; diff="$(git diff -U0 "origin/$STACK_TRUNK" -- '*.rs' ':(exclude,glob)**/tests/**' ':(exclude,glob)tests/**' 2>/dev/null)"
  {
    printf '%s\n' "$diff" | grep -E '^([+-]|@@)' | grep -oE '\b(fn|struct|enum|trait|const|static) +[A-Za-z_][A-Za-z0-9_]{3,}' | awk '{print $2}'
    printf '%s\n' "$diff" | grep -E '^[+-]' | grep -oE -- '--[a-z][a-z0-9-]{2,}'
    printf '%s\n' "$diff" | grep -E '^[+-]' | grep -oE '\b[EW]-[A-Z]+-[0-9]+\b'
  } | grep -vxE 'main|test|tests|from|default|new|run|build|fmt|parse|--help|--version|--' | grep -v '^[[:space:]]*$' | sort -u
}
# A name found in too many test files selects the whole suite, so it is not used.
stack_name_hits() {
  local w
  stack_diff_names | while read -r w; do
    echo "$(git grep -lwF -e "$w" -- 'tests/*.rs' 'crates/*/tests/*.rs' 2>/dev/null | grep -c .) $w"
  done
}
stack_common_names() { stack_name_hits | awk -v m="${RSDLC_SURFACE_MAX:-25}" '$1>m {printf "%s(%s files) ", $2, $1}'; }
stack_surface() {
  { stack_name_hits | awk -v m="${RSDLC_SURFACE_MAX:-25}" '$1<=m {print $2}'
    cat .transit/surface.txt 2>/dev/null
  } | grep -v '^[[:space:]]*$' | sort -u
}
# Prints "<package> <target arguments> <module or ->", tab separated.
stack_affected() {
  local p dir pkg rel mod target bin words files re cp ct cm
  {
    while read -r p; do
      [[ "$p" =~ ^(crates/[^/]+/)?src/(.+)\.rs$ ]] || continue
      dir="${BASH_REMATCH[1]}"; rel="${BASH_REMATCH[2]}"; pkg="$(stack_pkg_name "$dir")"
      if [[ "$rel" =~ ^bin/([^/]+) ]]; then printf '%s\t--bin %s\t-\n' "$pkg" "${BASH_REMATCH[1]}"; continue; fi
      mod="${rel%/mod}"; case "$mod" in lib|main) mod=- ;; *) mod="${mod//\//::}" ;; esac
      if [ -f "${dir}src/lib.rs" ]; then printf '%s\t--lib\t%s\n' "$pkg" "$mod"; else printf '%s\t--bins\t%s\n' "$pkg" "$mod"; fi
    done < <(stack_changed)
    words="$(stack_surface)"
    files="$({ stack_changed
               [ -z "$words" ] || git grep -lwF $(printf -- '-e %s ' $words) -- 'tests/*.rs' 'crates/*/tests/*.rs' 2>/dev/null
             } | grep -E '^(crates/[^/]+/)?tests/[^/]+\.rs$' | sort -u)"
    for p in $files; do
      [ -f "$p" ] || continue
      target="$(stack_test_target "$p")" || continue
      read -r bin mod <<<"$target"; dir="$(stack_crate_dir "$p")"
      printf '%s\t--test %s\t%s\n' "$(stack_pkg_name "$dir")" "$bin" "${mod:--}"
    done
    if [ -f .config/rsdlc-cross-tests ]; then
      while IFS=$'\t' read -r re cp ct cm; do
        case "$re" in ''|'#'*) continue ;; esac
        stack_changed | grep -Eq "$re" && printf '%s\t--test %s\t%s\n' "$cp" "$ct" "${cm:--}"
      done < .config/rsdlc-cross-tests
    fi
  } | sort -u
}
stack_file_targets() {
  local p dir pkg rel mod target bin
  while read -r p; do
    if [[ "$p" =~ ^(crates/[^/]+/)?src/(.+)\.rs$ ]]; then
      dir="${BASH_REMATCH[1]}"; rel="${BASH_REMATCH[2]}"; pkg="$(stack_pkg_name "$dir")"
      if [[ "$rel" =~ ^bin/([^/]+) ]]; then printf '%s\t--bin %s\t-\n' "$pkg" "${BASH_REMATCH[1]}"; continue; fi
      mod="${rel%/mod}"; case "$mod" in lib|main) mod=- ;; *) mod="${mod//\//::}" ;; esac
      if [ -f "${dir}src/lib.rs" ]; then printf '%s\t--lib\t%s\n' "$pkg" "$mod"; else printf '%s\t--bins\t%s\n' "$pkg" "$mod"; fi
    elif [[ "$p" =~ ^(crates/[^/]+/)?tests/[^/]+\.rs$ ]] && [ -f "$p" ]; then
      target="$(stack_test_target "$p")" || continue
      read -r bin mod <<<"$target"; dir="$(stack_crate_dir "$p")"
      printf '%s\t--test %s\t%s\n' "$(stack_pkg_name "$dir")" "$bin" "${mod:--}"
    fi
  done | sort -u
}
stack_test_affected() { # stack_test_affected [profile]
  local list pkg target mods filter manifest feat rc=0 profile="${1:-class-capsule}" extra
  list="$(stack_affected)"
  local common; common="$(stack_common_names)"
  [ -z "$common" ] || echo "too common to select tests by, left to CI: $common"
  [ -n "$list" ] || { echo "no test is affected by this change"; return 0; }
  echo "affected tests:"; printf '%s\n' "$list" | sed 's/^/  /'
  while IFS=$'\t' read -r pkg target; do
    mods="$(printf '%s\n' "$list" | awk -F'\t' -v p="$pkg" -v t="$target" '$1==p && $2==t {print $3}')"
    printf '%s\n' "$mods" | grep -qx -- - && mods=""   # the whole target
    manifest="$(grep -l "^name *= *\"$pkg\"" Cargo.toml crates/*/Cargo.toml 2>/dev/null | head -n 1)"
    feat="$(stack_features "$manifest")"
    if stack_classes; then
      filter=""; [ -z "$mods" ] || filter="test(/^($(printf '%s|' $mods | sed 's/|$//'))::/)"
      extra=""; [ "${RSDLC_HOST:-0}" != 1 ] && [ -s .config/rsdlc-capsule-exclude ] && extra="not ($(tr '\n' ' ' < .config/rsdlc-capsule-exclude))"
      [ -n "$extra" ] && filter="${filter:+($filter) & }$extra"
      cargo nextest run --profile "$profile" -p "$pkg" $feat $target --no-tests=pass --no-fail-fast ${filter:+-E "$filter"} 2>&1 || rc=1
    else
      cargo test -q -p "$pkg" $feat $target -- $(for m in $mods; do printf '%s:: ' "$m"; done) $([ "${RSDLC_HOST:-0}" = 1 ] || printf -- '--skip %s' "$STACK_NS_PREFIX") 2>&1 || rc=1
    fi
  done < <(printf '%s\n' "$list" | cut -f1,2 | sort -u)
  return $rc
}
stack_lint_affected() {
  local p dir pkgs=""
  while read -r p; do
    case "$p" in *.rs|*Cargo.toml) ;; *) continue ;; esac
    dir="$(stack_crate_dir "$p")"; pkgs="$pkgs$(stack_pkg_name "$dir")"$'\n'
  done < <(stack_changed)
  pkgs="$(printf '%s' "$pkgs" | grep . | sort -u)"
  [ -n "$pkgs" ] || return 0
  cargo clippy $(for p in $pkgs; do printf -- '-p %s ' "$p"; done) --all-targets -q -- -D warnings 2>&1
}
# Everything that needs no host, isolation or perf run.
# .config/rsdlc-capsule-exclude lists tests that cannot pass in a capsule.
stack_test_fast() {
  if stack_scoped; then stack_test_affected; return; fi
  if stack_classes; then
    if [ "${RSDLC_HOST:-0}" != 1 ] && [ -s .config/rsdlc-capsule-exclude ]; then
      cargo nextest run --profile class-capsule $(stack_class_args) --no-fail-fast -E "not ($(tr '\n' ' ' < .config/rsdlc-capsule-exclude))" 2>&1; return
    fi
    cargo nextest run --profile class-capsule $(stack_class_args) --no-fail-fast 2>&1; return
  fi
  cargo test -q --workspace -- --skip "$STACK_NS_PREFIX" 2>&1
}
# The host-only tests.
stack_test_ns() {
  if stack_scoped; then echo "isolation tests and the class check run in CI"; return 0; fi
  if stack_classes; then
    if [ -f scripts/test-classes.py ]; then python3 -I scripts/test-classes.py check 2>&1 || { echo "FAIL test classes: a test is unclassified or doubly classified"; return 1; }; fi
    systemd-run --user --scope --quiet --collect -p Delegate=yes -p TasksMax=infinity -- \
      cargo nextest run --profile class-isolation $(stack_class_args) --no-fail-fast 2>&1; return
  fi
  cargo test -q --workspace -- "$STACK_NS_PREFIX" 2>&1
}
# Perf proofs wait for a quiet host; a busy host is BUSY (exit 75), never a FAIL.
stack_test_perf() {
  local lock="${RSDLC_PERF_LOCK:-/tmp/rsdlc-perf.lock}" rc
  export RSDLC_PERF_TIMES="$lock.times"
  echo "$(date +%s.%N) ask $$ $PWD" >> "$RSDLC_PERF_TIMES"
  flock "$lock" bash -c '
    mark() { echo "$(date +%s.%N) $1 $PPID $PWD" >> "$RSDLC_PERF_TIMES"; }
    mark got
    max="${RSDLC_PERF_MAX_LOAD:-$(nproc)}"
    load() { cut -d" " -f1 /proc/loadavg | cut -d. -f1; }
    for _ in $(seq 1 $(( ${RSDLC_PERF_WAIT_SECS:-300} / 3 + 1 ))); do
      if [ "$(load)" -le "$max" ] && ! pgrep -x rustc >/dev/null; then break; fi
      sleep 3
    done
    mark quiet
    out=""
    for try in 1 2 3; do
      if out="$(cargo test -q --workspace -- --ignored "$0" --test-threads=1 2>&1)"; then printf "%s\n" "$out"; exit 0; fi
    done
    printf "%s\n" "$out"
    if [ "$(load)" -gt "$max" ]; then echo "BUSY: host load $(load) is above $max, so the perf proof could not be measured fairly"; exit 75; fi
    exit 1' "$STACK_PERF_PREFIX" 2>&1
  rc=$?
  echo "$(date +%s.%N) done $$ $PWD" >> "$RSDLC_PERF_TIMES"
  return "$rc"
}

# The test binary and module that compile a test file.
stack_test_target() {
  local path="$1" dir stem main mod manifest
  dir="$(dirname "$path")"; stem="$(basename "$path" .rs)"; manifest="$(dirname "$dir")/Cargo.toml"
  for main in "$dir"/*/main.rs; do
    [ -f "$main" ] || continue
    mod="$(tr '\n' ' ' < "$main" | grep -oE "#\[path *= *\"\.\./$stem\.rs\"\] *(pub(\(crate\))? +)?mod +[A-Za-z0-9_]+" | head -n 1 | sed 's/.* //')"
    [ -n "$mod" ] && { printf '%s %s' "$(basename "$(dirname "$main")")" "$mod"; return 0; }
  done
  if ! grep -Eq '^autotests *= *false' "$manifest" 2>/dev/null || awk -v s="$stem" '/^\[/{t=($0=="[[test]]")} t && $0 ~ "^name *= *\"" s "\""{f=1} END{exit !f}' "$manifest"; then
    printf '%s ' "$stem"; return 0
  fi
  return 1
}
stack_features() { # stack_features <Cargo.toml>
  local f; f="$(stack_class_args | grep -oE -- '--features[= ][A-Za-z0-9_,-]+' | head -n 1 | sed 's/--features[= ]//')"
  [ -n "$f" ] && grep -Eq "^$f *=" "$1" 2>/dev/null && printf -- '--features %s' "$f"
}
# A one-time check: a shell function in .transit/checks.sh.
stack_check() {
  local f="${RSDLC_CHECKS:-.transit/checks.sh}" link="" verdict
  { [ -f "$f" ] && grep -Eq "^$1 *\(\)" "$f"; } || { echo NONE; return; }
  if [ -n "${CARGO_TARGET_DIR:-}" ] && [ -f Cargo.toml ] && [ ! -e target/debug ]; then
    case "$CARGO_TARGET_DIR" in "$PWD"/target*|target*) ;; *) mkdir -p target "$CARGO_TARGET_DIR/debug" && ln -s "$CARGO_TARGET_DIR/debug" target/debug 2>/dev/null && link=1 ;; esac
  fi
  if bash -c 'set -eo pipefail; . "$1"; "$2"' _ "$f" "$1" >"$(dirname "$f")/check-$1.log" 2>&1 </dev/null; then verdict=PASS; else verdict=FAIL; fi
  [ -z "$link" ] || rm -f target/debug
  echo "$verdict"
}

# Runs a check against a program that does nothing: a check that still passes is vacuous.
stack_check_silent() {
  local f="${RSDLC_CHECKS:-.transit/checks.sh}" d b verdict aside=""
  { [ -f "$f" ] && grep -Eq "^$1 *\(\)" "$f"; } || { echo NONE; return; }
  d="$(mktemp -d)"; mkdir -p "$d/bin" "$d/target/debug"
  printf '#!/bin/sh\necho x >> "%s/used"\nexit 0\n' "$d" > "$d/stub"; chmod +x "$d/stub"
  cp "$d/stub" "$d/bin/cargo"
  for b in $(cargo metadata --no-deps --offline --format-version 1 2>/dev/null | jq -r '.packages[].targets[] | select(.kind | index("bin")) | .name' 2>/dev/null); do cp "$d/stub" "$d/target/debug/$b"; done
  mkdir -p target
  if [ -e target/debug ] || [ -L target/debug ]; then aside="target/debug.rsdlc-real"; [ ! -e "$aside" ] || rm -r -- "$aside"; mv target/debug "$aside"; fi
  ln -s "$d/target/debug" target/debug
  if env PATH="$d/bin:$PATH" CARGO_TARGET_DIR="$d/target" bash -c 'set -eo pipefail; . "$1"; "$2"' _ "$f" "$1" >"$(dirname "$f")/check-$1.silent.log" 2>&1 </dev/null; then verdict=PASS; else verdict=FAIL; fi
  rm -f target/debug; [ -z "$aside" ] || mv "$aside" target/debug
  [ -f "$d/used" ] || verdict=UNUSED
  rm -r -- "$d"
  echo "$verdict"
}

# Prints PASS, FAIL or NONE for a proof or check.
stack_proof() {
  local file fn out path pkg pa=() target bin mod
  case "$1" in check::*) stack_check "${1#check::}"; return ;; esac
  file="${1%%::*}"; fn="${1##*::}"
  path="$(stack_proof_file "$1")"; pkg="$(stack_proof_pkg "$path")"; [ -n "$pkg" ] && pa=(-p "$pkg")
  target="$(stack_test_target "$path")" || { echo NONE; return; }
  read -r bin mod <<<"$target"
  if stack_classes; then
    # nextest, because some tests skip themselves under plain `cargo test`.
    out="$(cargo nextest run "${pa[@]}" $(stack_features "$(dirname "$(dirname "$path")")/Cargo.toml") --test "$bin" -E "test(=${mod:+$mod::}$fn)" --run-ignored all --no-fail-fast --no-capture 2>&1)"
    if printf '%s' "$out" | grep -q 'error: could not compile\|error\[E'; then echo FAIL; return; fi
    if printf '%s' "$out" | grep -Eq "$STACK_SKIP_MARK"; then echo NONE; return; fi
    if printf '%s' "$out" | grep -Eq '1 tests? run: 1 passed'; then echo PASS
    elif printf '%s' "$out" | grep -Eq '1 tests? run: .*1 failed|Summary.* 1 failed'; then echo FAIL
    else echo NONE; fi
    return
  fi
  out="$(cargo test -q "${pa[@]}" $(stack_features "$(dirname "$(dirname "$path")")/Cargo.toml") --test "$bin" -- --exact "${mod:+$mod::}$fn" --include-ignored --nocapture 2>&1)"
  if printf '%s' "$out" | grep -q 'error: could not compile\|error\[E'; then echo FAIL; return; fi
  if printf '%s' "$out" | grep -Eq "$STACK_SKIP_MARK"; then echo NONE; return; fi
  if printf '%s' "$out" | grep -q '^test result: ok. 1 passed'; then echo PASS
  elif printf '%s' "$out" | grep -q '^test result: FAILED'; then echo FAIL
  else echo NONE; fi
}

# A capsule has no network, so dependencies are vendored once per Cargo.lock.
stack_needs_vendor() { [ -f Cargo.lock ] && grep -q 'source = "registry' Cargo.lock; }
stack_vendor() {
  local dir="$1" sum; sum="$(sha256sum Cargo.lock | cut -c1-16)"
  [ "$(cat "$dir/.lockhash" 2>/dev/null)" = "$sum" ] && return 0
  mkdir -p "$dir"
  cargo vendor --locked "$dir" >/dev/null 2>&1 || return 1
  echo "$sum" > "$dir/.lockhash"
}
stack_vendor_config() {
  mkdir -p .cargo
  printf '[source.crates-io]\nreplace-with = "vendored-sources"\n[source.vendored-sources]\ndirectory = "%s"\n[net]\noffline = true\n' "$1" > .cargo/config.toml
  # Large workspaces build without debug info, or they outgrow the capsule's work folder.
  if stack_large; then
    printf '[profile.dev]\ndebug = %s\n[profile.test]\ndebug = %s\n' "${RSDLC_DEBUGINFO:-0}" "${RSDLC_DEBUGINFO:-0}" >> .cargo/config.toml
  fi
}

# Percentage of source lines the end to end proofs execute; nothing when it cannot be measured.
stack_coverage() {  # stack_coverage [capsule]: "capsule" leaves out the ns_ proofs, which a capsule cannot run
  local d="$PWD/target/rsdlc-cov" sysroot bin tests f args=() host skip=()
  [ "${1:-}" = capsule ] && skip=(-- --skip "$STACK_NS_PREFIX")
  # Say why on stderr: silence must not pass for a measurement.
  command -v jq >/dev/null || { echo "coverage: jq is not installed" >&2; return 0; }
  sysroot="$(rustc --print sysroot)"; host="$(rustc -vV | sed -n 's/^host: //p')"
  bin="$sysroot/lib/rustlib/$host/bin"; [ -x "$bin/llvm-cov" ] || { echo "coverage: llvm-tools is missing from the toolchain (rustup component add llvm-tools)" >&2; return 0; }
  [ -d "$d" ] && rm -r -- "$d"; mkdir -p "$d"
  tests="$(stack_proof_sources)"; [ -n "$tests" ] || { echo "coverage: the project has no end to end proofs to measure" >&2; return 0; }
  for f in $tests; do args+=(--test "$(basename "$f" .rs)"); done
  LLVM_PROFILE_FILE="$d/%p-%m.profraw" RUSTFLAGS="-C instrument-coverage" CARGO_TARGET_DIR="$d/t" \
    cargo test -q --workspace "${args[@]}" "${skip[@]}" >/dev/null 2>&1 ; rc=$?
  rm -f ./default_*.profraw ./*.profraw 2>/dev/null   # strays from a proof that did not pass LLVM_PROFILE_FILE on; they block the teardown of the clone
  [ "$rc" = 0 ] || { echo "coverage: the proofs failed under instrumentation" >&2; return 0; }
  rm -f ./default_*.profraw ./*.profraw 2>/dev/null   # a proof that ran the program without LLVM_PROFILE_FILE leaves these in the clone root
  "$bin/llvm-profdata" merge -sparse "$d"/*.profraw -o "$d/all.profdata" 2>/dev/null || { echo "coverage: the proofs left no usable profile data" >&2; return 0; }
  local paths=() extra=() b
  for b in $(cargo metadata --no-deps --format-version 1 2>/dev/null | jq -r '.packages[].targets[]|select(.kind[]=="bin")|.name'); do
    [ -x "$d/t/debug/$b" ] && paths+=("$d/t/debug/$b")
  done
  [ "${#paths[@]}" -gt 0 ] || { echo "coverage: no instrumented program was built" >&2; return 0; }
  for b in "${paths[@]:1}"; do extra+=(-object "$b"); done
  "$bin/llvm-cov" export -summary-only -instr-profile="$d/all.profdata" --ignore-filename-regex='/\.cargo/|/rustc/|/tests/|/vendor/|rsdlc-cov' \
    "${paths[0]}" "${extra[@]}" 2>/dev/null > "$d/export.json"
  # Least covered files, lowest first.
  jq -r '.data[0].files[] | "\(.summary.lines.percent|floor) \(.filename)"' "$d/export.json" 2>/dev/null | sort -n | head -n 8 > .transit/coverage-files.txt 2>/dev/null
  jq -r '.data[0].totals.lines.percent' "$d/export.json" | cut -c1-5
}

# The program's flags, one per line.
stack_flags() { cargo run -q -- --help 2>/dev/null | grep -oE -- '--[a-z][a-z-]*' | sort -u; }
stack_proof_sources() { ls tests/e2e_*.rs tests/regress_*.rs crates/*/tests/e2e_*.rs crates/*/tests/regress_*.rs 2>/dev/null; }

stack_version_cmd() { cargo run -q -- --version 2>/dev/null; }
