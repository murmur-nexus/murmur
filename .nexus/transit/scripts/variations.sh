# Situations next to the card's own, each run on trunk and on the result. Set your own list in VARIATIONS;
# names in VARIATIONS_IN_TREE_TARGET build into the copy's target/.
VARIATIONS="home_under_tmp tree_under_tmp umask_0002 no_cargo_target_dir"
VARIATIONS_IN_TREE_TARGET="no_cargo_target_dir"

variation_home_under_tmp() {
  local h rc; h="$(mktemp -d /tmp/var-home.XXXXXX)" || return 1
  CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" HOME="$h" "$@"; rc=$?
  rm -rf -- "$h"; return $rc
}
variation_tree_under_tmp() {
  local d rc; d="$(mktemp -d /tmp/var-tree.XXXXXX)" || return 1
  mkdir "$d/tree" && cp -r . "$d/tree" || { rm -rf -- "$d"; return 1; }
  ( cd "$d/tree" && "$@" ); rc=$?
  rm -rf -- "$d"; return $rc
}
variation_umask_0002() { ( umask 0002; "$@" ); }
variation_no_cargo_target_dir() { env -u CARGO_TARGET_DIR "$@"; }
