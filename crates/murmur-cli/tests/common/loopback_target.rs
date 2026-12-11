//! A `mur deploy run` target on loopback: no VM, container, root or network.
//!
//! The target is a temp dir `T` holding `T/root` (the target's `HOME`), `T/usr/local/bin` and
//! `T/tmp`. Deploy reaches it through `ssh` and `scp` shims that [`LoopbackTarget::path_env`]
//! puts first on the deploying process's `PATH`:
//!
//! - `ssh` drops every option but those the host-key check and the connection sharing below read,
//!   keeps the login and the host of the `user@host` word, appends the command it was
//!   given to `T/commands.log` as one NUL-terminated record, rewrites `/root/`, `/usr/local/bin`
//!   and `/tmp/` into `T` and `/etc/systemd/system/` into the user manager's [`unit_dir`] in one
//!   pass (a path already under `T`, such as one the target printed, is left alone), turns a unit
//!   file's `Environment=HOME=/root` line into `HOME=T/root` plus a `PATH` that starts with
//!   `T/noop-bin`, so a unit's own scripts reach the firewall stand-ins, and runs the result with
//!   `sh -c` in an environment of its own, as a real `ssh` would: `HOME` is `T/root` for the
//!   `root` login and `T/home/<user>` (created) for any other, `USER`, `LOGNAME` and
//!   `MUR_LOOPBACK_LOGIN` name the login, and `PATH` starts with
//!   `T/login-bin` (the `id` and `sudo` stand-ins) and `T/noop-bin` (stand-ins for `sysctl`,
//!   `iptables` and `ufw`, so the host's firewall is never touched; each appends its name to
//!   `T/noop.log`, one line per run, and [`LoopbackTarget::fail_on_target`] makes one fail).
//!   `sysctl` keeps one file per key under `T/sysctl/`: `-w <key>=<value>` writes it, `-n <key>`
//!   prints it (`0` for a key never written). `iptables` keeps the rules it is given: `-t <table>
//!   -A|-C|-D <chain> <rule…>` appends, checks or deletes (one copy) the line `<table> <chain>
//!   <rule…>` in `T/iptables.rules`, `-C`/`-D` of a missing rule printing iptables' `Bad rule` and
//!   exiting 1; anything else exits 0. `ufw` keeps `T/ufw.rules`: `allow <rule>` adds a line (or
//!   prints `Skipping adding existing rule`), `delete allow <rule>` removes it or prints `Could not
//!   delete non-existent rule`, exiting 0 either way; `status` prints `Status: active`, or `Status:
//!   inactive` after [`LoopbackTarget::set_ufw_inactive`]. [`LoopbackTarget::fail_verb_on_target`]
//!   makes one verb of either fail. Nothing else of the deploying process's environment reaches
//!   the target. [`LoopbackTarget::host_state`] lists what a deployment can leave on the target.
//! - Both shims check the target's SSH host key first, as OpenSSH 9.6 does, before anything is
//!   logged or run: a refused connection leaves `T/commands.log` and `T/scp.log` untouched. The
//!   target presents [`HOST_KEY_A`] until [`LoopbackTarget::set_host_key`] gives it another key,
//!   as a VM rebuilt at the same address. The shims read `-o StrictHostKeyChecking=`,
//!   `UserKnownHostsFile=` (a whitespace-separated list), `GlobalKnownHostsFile=`, `LogLevel=` and
//!   `PubkeyAuthentication=`, the first value of each winning. When `StrictHostKeyChecking` is
//!   not `yes` or `accept-new`, `UserKnownHostsFile` is missing, or a listed file is `/dev/null`,
//!   they print `loopback ssh: host key checking disabled: <option>` and exit 97. At `LogLevel=
//!   DEBUG1` they print `debug1: Server host key: ssh-ed25519 <fingerprint>`. The host of the
//!   `user@host` word is looked up in the listed files (lines whose first field, an `@marker`
//!   aside, lists it among its comma-separated names): a line with the target's key trusts it;
//!   lines for the host with none of them print OpenSSH's changed-key block, naming the first
//!   such line as `Offending ED25519 key in <file>:<n>`, and `Host key verification failed.`,
//!   exiting 255; no line under `accept-new` appends `<host> <key>` to the first listed file
//!   (printing `Warning: Permanently added …` above `LogLevel=ERROR`); no line under `yes` prints
//!   `No ED25519 host key is known for <host> …` and `Host key verification failed.`, exiting 255.
//!   With `PubkeyAuthentication=no` the `ssh` shim then prints `<login>@<host>: Permission denied
//!   (publickey).` and exits 255 without logging or running anything, as deploy's host-key probe
//!   expects. [`LoopbackTarget::ssh`] and [`LoopbackTarget::ssh_as`] trust whatever key the target
//!   presents.
//! - `ssh -G` prints the configuration `ssh` would use and connects to nothing, as OpenSSH's does:
//!   `host <host>`, `hostname <mapped>`, `user <login>` and `port 22`, then exits 0, before the
//!   host-key check, logging and running nothing. `<mapped>` is the hostname
//!   [`LoopbackTarget::ssh_alias`] gave the host, else the host itself. Both shims look `<mapped>`
//!   up in the known-hosts files, as OpenSSH does for a `Host` entry with a `HostName`.
//! - Connection sharing, as OpenSSH's `ControlMaster`: a master (`-o ControlMaster=yes`, or
//!   `-M`) exits 97 with `loopback ssh: control directory open to others: <dir>` unless its `ControlPath`'s directory is mode
//!   `0700` and owned by this user; otherwise it appends `connect` to `T/connections.log`, checks
//!   the host key, creates the `ControlPath` file, starts a holder process (`sleep`, in a session
//!   of its own) whose pid goes in `<ControlPath>.pid` and `T/masters`, and exits 0. A client
//!   passing `ControlMaster` other than `no` exits 97 (`loopback ssh: client opens a master`). A
//!   client whose `ControlPath` names a live master runs its command with only the host-key
//!   guard (exit 97 below) and logs no `connect`; any other `ssh` or `scp` (no `ControlPath`,
//!   `ControlPath=none`, a master gone) appends `connect` and connects as described below. `-O
//!   check` prints `Master running (pid=N)` or exits 255; `-O exit` ends the holder and removes
//!   the socket and pid files. [`LoopbackTarget::connections`] counts the `connect` lines and
//!   [`LoopbackTarget::masters_running`] lists the holders still alive.
//!   [`LoopbackTarget::hold_logins`] hangs each later master before it is logged in.
//! - [`LoopbackTarget::refuse_ssh`] makes every later connection the `ssh` shim opens exit 255 with
//!   `ssh: connect to host 127.0.0.1 port 22: Connection refused`, after counting it and before
//!   its host-key check, logging and running nothing; a client of a live master is not refused.
//!   [`LoopbackTarget::refuse_ssh_for`] does the same for each command holding a given text, after
//!   logging it.
//! - `id -u` answers `0` for the `root` login, which the test process is not; anything else goes
//!   to the real `id`.
//! - `sudo` is the [`Sudo`] variant the target was made with: passwordless (logs its arguments to
//!   `T/sudo.log`, NUL-separated arguments with each record ended by NUL and a newline, so an
//!   argument may hold newlines, takes `-n`, `-H` and `--`, and runs the rest
//!   as this user with `HOME=T/root` and the login `root`, in the environment `ssh` gave),
//!   password-required (prints `sudo: a password is required`, exits 1) or absent (no `sudo` on the
//!   target's `PATH`: each host `PATH` directory holding one is replaced by a copy of its links
//!   without it). A real `sudo` granting root needs root, so none is exercised.
//! - Before a command that starts a unit (`systemctl start mur-…`, which follows the first unit
//!   file's write; not the final unit file's write, which also names `mur run --manifest`) it
//!   writes a listing of `T/root/.murmur/compiled` to `T/compiled-before-start.txt` and appends
//!   `start <ns>` to `T/timings.log`; around a
//!   `mur precompile` command it appends `precompile <start ns> <end ns>`. Times are
//!   `CLOCK_REALTIME` nanoseconds (`date +%s%N`), the only sub-millisecond clock a shell has, so
//!   compare them with [`now_ns`].
//! - `scp` copies the local source, never rewritten, to the rewritten remote path (a path already
//!   under `T` is used as is), honouring `-r`, and appends `scp [-r] <remote path>` to
//!   `T/scp.log`.
//!
//! The target's system manager is this user's systemd user manager, behind two stand-ins first on
//! the target's `PATH` (`T/noop-bin`):
//!
//! - `systemd-run` exits 97 when its arguments hold `--user` or `--scope` (a deploy asking for the
//!   wrong manager), appends its argument list to `T/systemd-run.log` (each argument
//!   NUL-terminated, one invocation per line), then runs the real `systemd-run` with `--user` and
//!   `--setenv=PATH=<the target's PATH>` added, every `--uid=`/`--gid=` dropped and
//!   `--setenv=HOME=…` replaced by `--setenv=HOME=T/root`.
//! - `systemctl` appends its argument list to `T/systemctl.log` (the same record format) and runs
//!   the real `systemctl --user` with its arguments, adding `--runtime` to `enable` and `disable`
//!   so nothing lands in this user's `~/.config/systemd/user`.
//!
//! Both export `XDG_RUNTIME_DIR` (this process's, or `/run/user/<uid>`), which the `ssh` shim's
//! clean environment drops. [`LoopbackTarget::units`] lists the units this target started or
//! enabled, [`LoopbackTarget::simulate_reboot`] stops and starts them as a reboot does, and
//! dropping the target stops, disables and removes each of them before it kills what is left. A
//! test that starts a capsule through the stand-ins calls [`skip_without_user_manager`] first.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use tempfile::TempDir;

/// The listing the shim snapshots and [`LoopbackTarget::compiled_listing`] returns: `absent`, or
/// the directory's mode then one `name inode size mtime mode` line per entry, sorted.
const LIST_COMPILED: &str = r#"#!/bin/sh
dir="$1/root/.murmur/compiled"
if [ -d "$dir" ]; then
  stat -c 'dir %a' "$dir"
  find "$dir" -mindepth 1 -maxdepth 1 -printf '%f %i %s %T@ %m\n' | LC_ALL=C sort
else
  echo absent
fi
"#;

/// The `-o` options both shims read, each set once (the first value wins, as in `ssh`), as shell
/// variables: `strict`, `known` (with `known_set`), `global` (with `global_set`), `loglevel` and
/// `pubkey`.
const READ_OPTIONS: &str = r#"strict=; known=; known_set=; global=; global_set=; loglevel=; pubkey=
cmaster=; cpath=
read_option() {
  case "$1" in
    StrictHostKeyChecking=*) [ -n "$strict" ] || strict=${1#*=} ;;
    UserKnownHostsFile=*) [ -n "$known_set" ] || { known=${1#*=}; known_set=1; } ;;
    GlobalKnownHostsFile=*) [ -n "$global_set" ] || { global=${1#*=}; global_set=1; } ;;
    LogLevel=*) [ -n "$loglevel" ] || loglevel=${1#*=} ;;
    PubkeyAuthentication=*) [ -n "$pubkey" ] || pubkey=${1#*=} ;;
    ControlMaster=*) [ -n "$cmaster" ] || cmaster=${1#*=} ;;
    ControlPath=*) [ -n "$cpath" ] || cpath=${1#*=} ;;
  esac
}
# The `HostName` `ssh-aliases` gives host $1, else $1.
hostname_of() {
  if [ -f "$T/ssh-aliases" ]; then
    while read -r name to; do
      if [ "$name" = "$1" ]; then echo "$to"; return; fi
    done < "$T/ssh-aliases"
  fi
  echo "$1"
}
# Whether the master behind `ControlPath` is up: its socket stand-in and its holder alive.
master_live() {
  [ -n "$cpath" ] && [ "$cpath" != none ] && [ -f "$cpath" ] && [ -f "$cpath.pid" ] \
    && kill -0 "$(cat "$cpath.pid")" 2>/dev/null
}"#;

/// The host-key check both shims run before anything else reaches the target, as OpenSSH 9.6
/// does. Arguments: `strict`, `known_set`, `known`, `global_set`, `global`, `loglevel` and the
/// host of the `user@host` word. Exits 0 for a trusted key (after writing a new one under
/// `accept-new`), 255 for a refused one, 97 when the options turn the check off.
const HOST_KEY_CHECK: &str = r#"#!/bin/sh
T=@T@
strict=$1 known_set=$2 known=$3 global_set=$4 global=$5 loglevel=$6 host=$7 guard_only=$8
disabled() {
  echo "loopback ssh: host key checking disabled: $1" >&2
  exit 97
}
case "$strict" in
  yes|accept-new) ;;
  *) disabled "StrictHostKeyChecking=${strict:-(unset)}" ;;
esac
[ -n "$known_set" ] || disabled "UserKnownHostsFile=(unset)"
set -f
for file in $known $global; do
  [ "$file" = /dev/null ] && disabled "a known-hosts file is /dev/null"
done
[ -z "$guard_only" ] || exit 0
key=$(cat "$T/host_key")
fp=$(cat "$T/host_key.fp")
type=${key%% *}
blob=${key#* }
blob=${blob%% *}
case "$loglevel" in DEBUG*) echo "debug1: Server host key: $type $fp" >&2 ;; esac
offending=
for file in $known $global; do
  [ -f "$file" ] || continue
  n=0
  while IFS= read -r line || [ -n "$line" ]; do
    n=$((n + 1))
    set -- $line
    case "$1" in @*) shift ;; esac
    [ $# -ge 3 ] || continue
    case ",$1," in *",$host,"*) ;; *) continue ;; esac
    if [ "$2" = "$type" ] && [ "$3" = "$blob" ]; then exit 0; fi
    [ -n "$offending" ] || offending="$file:$n"
  done < "$file"
done
set -- $known
first=$1
if [ -n "$offending" ]; then
  cat >&2 <<CHANGED
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @
@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@
IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!
Someone could be eavesdropping on you right now (man-in-the-middle attack)!
It is also possible that a host key has just been changed.
The fingerprint for the ED25519 key sent by the remote host is
$fp.
Please contact your system administrator.
Add correct host key in $first to get rid of this message.
Offending ED25519 key in $offending
  remove with:
  ssh-keygen -f '${offending%:*}' -R '$host'
Host key for $host has changed and you have requested strict checking.
Host key verification failed.
CHANGED
  exit 255
fi
if [ "$strict" = accept-new ]; then
  printf '%s %s %s\n' "$host" "$type" "$blob" >> "$first"
  case "$loglevel" in
    QUIET|FATAL|ERROR) ;;
    *) echo "Warning: Permanently added '$host' (ED25519) to the list of known hosts." >&2 ;;
  esac
  exit 0
fi
echo "No ED25519 host key is known for $host and you have requested strict checking." >&2
echo "Host key verification failed." >&2
exit 255
"#;

const SSH: &str = r#"#!/bin/sh
T=@T@
@READ_OPTIONS@
op=; dump=
while [ $# -gt 0 ]; do
  case "$1" in
    -o) read_option "$2"; shift 2 ;;
    -O) op=$2; shift 2 ;;
    -S) [ -n "$cpath" ] || cpath=$2; shift 2 ;;
    -i|-p|-l|-F|-E) shift 2 ;;
    -M) [ -n "$cmaster" ] || cmaster=yes; shift ;;
    -G) dump=1; shift ;;
    -*) shift ;;
    *) break ;;
  esac
done
login="${1%@*}"
host="${1##*@}"
shift
mapped=$(hostname_of "$host")
if [ -n "$dump" ]; then
  printf 'host %s\nhostname %s\nuser %s\nport 22\n' "$host" "$mapped" "$login"
  exit 0
fi
case "$op" in
  check)
    if master_live; then
      echo "Master running (pid=$(cat "$cpath.pid"))" >&2
      exit 0
    fi
    echo "Control socket connect($cpath): No such file or directory" >&2
    exit 255 ;;
  exit)
    if [ -f "$cpath.pid" ]; then
      kill "$(cat "$cpath.pid")" 2>/dev/null
      rm -f "$cpath" "$cpath.pid"
      echo "Exit request sent." >&2
      exit 0
    fi
    echo "Control socket connect($cpath): No such file or directory" >&2
    exit 255 ;;
  ?*) echo "loopback ssh: unknown -O $op" >&2; exit 97 ;;
esac
check_key() {
  "$T/host-key-check" "$strict" "$known_set" "$known" "$global_set" "$global" "$loglevel" \
    "$mapped" "$@"
}
refused() {
  if [ -f "$T/ssh-refuses" ]; then
    echo "ssh: connect to host 127.0.0.1 port 22: Connection refused" >&2
    exit 255
  fi
}
case "$cmaster" in
  yes)
    dir=$(dirname "$cpath")
    if [ "$(stat -c '%a %u' "$dir" 2>/dev/null)" != "700 $(id -u)" ]; then
      echo "loopback ssh: control directory open to others: $dir" >&2
      exit 97
    fi
    echo connect >> "$T/connections.log"
    refused
    if [ -f "$T/login-held" ]; then
      : > "$T/login-waiting"
      while [ -f "$T/login-held" ]; do sleep 0.05; done
    fi
    check_key || exit $?
    if [ "$pubkey" = no ]; then
      echo "$login@$host: Permission denied (publickey)." >&2
      exit 255
    fi
    : > "$cpath"
    setsid sleep 120 </dev/null >/dev/null 2>&1 &
    echo $! > "$cpath.pid"
    echo $! >> "$T/masters"
    exit 0 ;;
  ''|no) ;;
  *) echo "loopback ssh: client opens a master: ControlMaster=$cmaster" >&2; exit 97 ;;
esac
if master_live; then
  check_key guard || exit $?
else
  echo connect >> "$T/connections.log"
  refused
  check_key || exit $?
fi
if [ "$pubkey" = no ]; then
  echo "$login@$host: Permission denied (publickey)." >&2
  exit 255
fi
cmd="$*"
printf '%s\0' "$cmd" >> "$T/commands.log"
if [ -f "$T/ssh-refuses-for" ]; then
  case "$cmd" in *"$(cat "$T/ssh-refuses-for")"*)
    echo "ssh: connect to host 127.0.0.1 port 22: Connection refused" >&2
    exit 255 ;;
  esac
fi
if [ "$login" = root ]; then
  home="$T/root"
else
  home="$T/home/$login"
  mkdir -p "$home"
fi
remote=$(printf '%s\n' "$cmd" | sed -e "s#$T/#@@MUR_T@@#g" \
  -e 's#^Environment=HOME=/root$#Environment=HOME=@@MUR_HOME@@\nEnvironment=PATH=@@MUR_PATH@@#' \
  -e 's#/etc/systemd/system/#@@MUR_UNITS@@#g' \
  -e 's#/root/#@@MUR_ROOT@@#g' -e 's#/usr/local/bin#@@MUR_BIN@@#g' -e 's#/tmp/#@@MUR_TMP@@#g' \
  -e "s#@@MUR_ROOT@@#$T/root/#g" -e "s#@@MUR_BIN@@#$T/usr/local/bin#g" \
  -e "s#@@MUR_TMP@@#$T/tmp/#g" -e "s#@@MUR_UNITS@@#@UNITS@/#g" -e "s#@@MUR_HOME@@#$T/root#g" \
  -e "s#@@MUR_PATH@@#$T/noop-bin:@TARGET_PATH@#g" -e "s#@@MUR_T@@#$T/#g")
run() {
  env -i HOME="$home" USER="$login" LOGNAME="$login" MUR_LOOPBACK_LOGIN="$login" \
    PATH="$T/login-bin:$T/noop-bin:@TARGET_PATH@" LANG=C.UTF-8 sh -c "$remote"
}
case "$cmd" in
  *"systemctl start mur-"*)
    "$T/list-compiled" "$T" > "$T/compiled-before-start.txt"
    echo "start $(date +%s%N)" >> "$T/timings.log"
    run
    ;;
  *"bin/mur precompile "*)
    started=$(date +%s%N)
    run
    status=$?
    echo "precompile $started $(date +%s%N)" >> "$T/timings.log"
    exit $status
    ;;
  *)
    run
    ;;
esac
"#;

const SCP: &str = r#"#!/bin/sh
T=@T@
recursive=
@READ_OPTIONS@
while [ $# -gt 0 ]; do
  case "$1" in
    -o) read_option "$2"; shift 2 ;;
    -i|-P|-F|-S) shift 2 ;;
    -r) recursive=-r; shift ;;
    -*) shift ;;
    *) break ;;
  esac
done
source="$1"
remote="${2#*:}"
host="${2%%:*}"
host="${host##*@}"
host=$(hostname_of "$host")
case "$cmaster" in
  ''|no) ;;
  *) echo "loopback scp: opens a master: ControlMaster=$cmaster" >&2; exit 97 ;;
esac
if master_live; then
  "$T/host-key-check" "$strict" "$known_set" "$known" "$global_set" "$global" "$loglevel" \
    "$host" guard || exit $?
else
  echo connect >> "$T/connections.log"
  "$T/host-key-check" "$strict" "$known_set" "$known" "$global_set" "$global" "$loglevel" \
    "$host" || exit $?
fi
echo "scp${recursive:+ -r} $remote" >> "$T/scp.log"
case "$remote" in
  "$T"/*) local="$remote" ;;
  *) local=$(printf '%s\n' "$remote" | sed \
    -e 's#^/root/#@@MUR_ROOT@@#' -e 's#^/usr/local/bin#@@MUR_BIN@@#' -e 's#^/tmp/#@@MUR_TMP@@#' \
    -e "s#@@MUR_ROOT@@#$T/root/#" -e "s#@@MUR_BIN@@#$T/usr/local/bin#" -e "s#@@MUR_TMP@@#$T/tmp/#") ;;
esac
exec cp $recursive "$source" "$local"
"#;

/// A stand-in that fails: logs `@NAME@` to `T/noop.log`, prints `@LINE@` to stderr and exits 1.
const FAILING: &str = "#!/bin/sh\necho @NAME@ >> @T@/noop.log\necho @LINE@ >&2\nexit 1\n";

/// The stateful `iptables` stand-in. A verb with a file `T/fail/iptables.<verb>` prints that file
/// to stderr and exits 4, as `iptables` does when it cannot act (a missing rule is exit 1).
const IPTABLES: &str = r#"#!/bin/sh
T=@T@
echo iptables >> "$T/noop.log"
rules="$T/iptables.rules"
touch "$rules"
table=filter
if [ "$1" = -t ]; then table=$2; shift 2; fi
verb=$1
[ $# -gt 0 ] && shift
if [ -f "$T/fail/iptables.$verb" ]; then cat "$T/fail/iptables.$verb" >&2; exit 4; fi
line="$table $*"
case "$verb" in
  -A) printf '%s\n' "$line" >> "$rules" ;;
  -C|-D)
    if ! grep -qxF -- "$line" "$rules"; then
      echo "iptables: Bad rule (does a matching rule exist in that chain?)." >&2
      exit 1
    fi
    if [ "$verb" = -D ]; then
      awk -v l="$line" 'done || $0 != l { print; next } { done = 1 }' "$rules" > "$rules.new"
      mv "$rules.new" "$rules"
    fi ;;
esac
exit 0
"#;

/// The stateful `ufw` stand-in. A verb (`allow`, `delete`) with a file `T/fail/ufw.<verb>` prints
/// that file to stderr and exits 1.
const UFW: &str = r#"#!/bin/sh
T=@T@
echo ufw >> "$T/noop.log"
rules="$T/ufw.rules"
touch "$rules"
verb=$1
[ $# -gt 0 ] && shift
if [ -f "$T/fail/ufw.$verb" ]; then cat "$T/fail/ufw.$verb" >&2; exit 1; fi
case "$verb" in
  allow)
    if grep -qxF -- "$*" "$rules"; then echo "Skipping adding existing rule"
    else printf '%s\n' "$*" >> "$rules"; echo "Rule added"; fi ;;
  status)
    if [ -f "$T/ufw-inactive" ]; then echo "Status: inactive"; else echo "Status: active"; fi ;;
  delete)
    [ "$1" = allow ] && shift
    if grep -qxF -- "$*" "$rules"; then
      grep -vxF -- "$*" "$rules" > "$rules.new"
      mv "$rules.new" "$rules"
      echo "Rule deleted"
    else
      echo "Could not delete non-existent rule"
    fi ;;
esac
exit 0
"#;

/// The stateful `sysctl` stand-in: `-w <key>=<value>` writes `T/sysctl/<key>`, `-n <key>` prints
/// it, `0` for a key never written.
const SYSCTL: &str = r#"#!/bin/sh
T=@T@
echo sysctl >> "$T/noop.log"
mkdir -p "$T/sysctl"
case "$1" in
  -w) key=${2%%=*}; value=${2#*=}; printf '%s\n' "$value" > "$T/sysctl/$key"; echo "$key = $value" ;;
  -n) if [ -f "$T/sysctl/$2" ]; then cat "$T/sysctl/$2"; else echo 0; fi ;;
esac
exit 0
"#;

const ID: &str = r#"#!/bin/sh
if [ "$MUR_LOOPBACK_LOGIN" = root ] && [ "$#" = 1 ] && [ "$1" = -u ]; then
  echo 0
  exit 0
fi
exec @ID@ "$@"
"#;

const SUDO_PASSWORDLESS: &str = r#"#!/bin/sh
T=@T@
printf '%s\0' "$@" >> "$T/sudo.log"
printf '\n' >> "$T/sudo.log"
while [ $# -gt 0 ]; do
  case "$1" in
    -n|-H) shift ;;
    --) shift; break ;;
    -*) echo "sudo stand-in: unexpected option $1" >&2; exit 1 ;;
    *) break ;;
  esac
done
HOME="$T/root" USER=root LOGNAME=root MUR_LOOPBACK_LOGIN=root exec "$@"
"#;

const SUDO_PASSWORD_REQUIRED: &str = "#!/bin/sh\necho 'sudo: a password is required' >&2\nexit 1\n";

/// The `sudo` a [`LoopbackTarget`]'s logins find.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sudo {
    /// Runs any command as root without a password.
    Passwordless,
    /// Wants a password, which `sudo -n` never gives it.
    PasswordRequired,
    /// Not on the target's `PATH`.
    Absent,
}

const SYSTEMD_RUN: &str = r#"#!/bin/sh
T=@T@
for arg in "$@"; do
  case "$arg" in
    --user|--scope)
      echo "systemd-run stand-in: the deploy asked for $arg; a deployed capsule is a system service" >&2
      exit 97 ;;
  esac
done
printf '%s\0' "$@" >> "$T/systemd-run.log"
printf '\n' >> "$T/systemd-run.log"
export XDG_RUNTIME_DIR=@XDG@
first=1
for arg in "$@"; do
  if [ "$first" = 1 ]; then
    set -- --user "--setenv=PATH=$T/noop-bin:@PATH@"
    first=0
  fi
  case "$arg" in
    --uid=*|--gid=*) ;;
    --setenv=HOME=*) set -- "$@" "--setenv=HOME=$T/root" ;;
    *) set -- "$@" "$arg" ;;
  esac
done
exec @SYSTEMD_RUN@ "$@"
"#;

const SYSTEMCTL: &str = r#"#!/bin/sh
T=@T@
printf '%s\0' "$@" >> "$T/systemctl.log"
printf '\n' >> "$T/systemctl.log"
export XDG_RUNTIME_DIR=@XDG@
case "$1" in
  enable|disable) exec @SYSTEMCTL@ --user --runtime "$@" ;;
esac
exec @SYSTEMCTL@ --user "$@"
"#;

/// This process's `XDG_RUNTIME_DIR`, or `/run/user/<uid>` without one.
fn runtime_dir() -> String {
    std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| {
        // SAFETY: `getuid` takes no arguments and cannot fail.
        format!("/run/user/{}", unsafe { libc::getuid() })
    })
}

/// The user manager's runtime unit directory, `$XDG_RUNTIME_DIR/systemd/user`, where the `ssh`
/// shim puts the unit files a deploy writes to `/etc/systemd/system`.
pub fn unit_dir() -> PathBuf {
    Path::new(&runtime_dir()).join("systemd/user")
}

/// The absolute path of `program` on this process's `PATH`, or `program` itself when none is.
fn on_path(program: &str) -> String {
    std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .map(|dir| Path::new(dir).join(program))
        .find(|candidate| candidate.is_file())
        .map_or_else(|| program.to_string(), |path| path.display().to_string())
}

/// The real `systemctl --user`, with this process's runtime dir.
fn user_systemctl() -> std::process::Command {
    let mut command = std::process::Command::new(on_path("systemctl"));
    command.env("XDG_RUNTIME_DIR", runtime_dir()).arg("--user");
    command
}

/// Prints `[SKIP-HOST] <test>: no systemd user manager` and returns true when `systemctl --user`
/// reaches no manager, which the loopback target's system-manager stand-in needs.
pub fn skip_without_user_manager(test_name: &str) -> bool {
    let state = user_systemctl()
        .arg("is-system-running")
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_default();
    let reachable = matches!(
        state.as_str(),
        "running" | "degraded" | "starting" | "initializing" | "maintenance" | "stopping"
    );
    if !reachable {
        eprintln!("[SKIP-HOST] {test_name}: no systemd user manager");
    }
    !reachable
}

/// The keys (`<type> <base64 blob>`) the known-hosts file `known_hosts` holds for `name`: each line
/// whose first field, an `@marker` aside, lists `name` among its comma-separated names, in order.
pub fn pinned_keys(known_hosts: &Path, name: &str) -> Vec<String> {
    fs::read_to_string(known_hosts)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let mut names = fields.next()?;
            if names.starts_with('@') {
                names = fields.next()?;
            }
            names
                .split(',')
                .any(|n| n == name)
                .then(|| fields.take(2).collect::<Vec<_>>().join(" "))
        })
        .collect()
}

/// Nanoseconds since the epoch on the clock the shims stamp with.
pub fn now_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

/// The SSH host key a [`LoopbackTarget`] presents until [`LoopbackTarget::set_host_key`], and two
/// others, with their fingerprints as `ssh-keygen -lf` printed them.
pub const HOST_KEY_A: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDPffA0QjabJt3n6WVyRDur5dxRrwnMSPYnMy7jKaRhS";
pub const HOST_KEY_A_FP: &str = "SHA256:kzr/y9EcuycCNU29fZzIaBMOyFCYpURfcG/V8p92o8k";
pub const HOST_KEY_B: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINzS1WC9gXDiIEdJ6qt2joi3DCWdm91WiQ2S1fiIhyyF";
pub const HOST_KEY_B_FP: &str = "SHA256:TN555rQ53BTzdLQziEYXbxwz3tKuKPjYOJ1gIgqZ8ao";
pub const HOST_KEY_C: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAICAX/G/vn2o3+IGNqWSOwQ4tmYQJ3m1pBzggbxczpXnQ";
pub const HOST_KEY_C_FP: &str = "SHA256:EotzW75sB9xR5yGr/bFQHpAmq1lKxbjkC1MwV3qjrR4";

pub struct LoopbackTarget {
    dir: TempDir,
}

impl Default for LoopbackTarget {
    fn default() -> Self {
        Self::new()
    }
}

impl LoopbackTarget {
    /// A target whose logins have a passwordless `sudo`.
    pub fn new() -> Self {
        Self::with_sudo(Sudo::Passwordless)
    }

    /// A target whose logins find the `sudo` of `sudo`.
    pub fn with_sudo(sudo: Sudo) -> Self {
        let dir = tempfile::Builder::new()
            .prefix("mur-target-")
            .tempdir()
            .unwrap();
        let t = dir.path();
        // The rewrite is a sed replacement between `#` delimiters, inside double quotes.
        assert!(
            t.to_str()
                .unwrap()
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c)),
            "{} needs quoting the shims do not do",
            t.display()
        );
        for sub in [
            "root",
            "usr/local/bin",
            "tmp",
            "shim",
            "noop-bin",
            "login-bin",
        ] {
            fs::create_dir_all(t.join(sub)).unwrap();
        }
        let quoted = format!("'{}'", t.display());
        let host_path = std::env::var("PATH").unwrap_or_default();
        let xdg = format!("'{}'", runtime_dir());
        write_executable(
            &t.join("noop-bin/systemd-run"),
            &SYSTEMD_RUN
                .replace("@T@", &quoted)
                .replace("@XDG@", &xdg)
                .replace("@PATH@", &host_path)
                .replace("@SYSTEMD_RUN@", &format!("'{}'", on_path("systemd-run"))),
        );
        write_executable(
            &t.join("noop-bin/systemctl"),
            &SYSTEMCTL
                .replace("@T@", &quoted)
                .replace("@XDG@", &xdg)
                .replace("@SYSTEMCTL@", &format!("'{}'", on_path("systemctl"))),
        );
        let target_path = if sudo == Sudo::Absent {
            path_without(t, &host_path, "sudo")
        } else {
            host_path.clone()
        };
        let units = unit_dir();
        fs::create_dir_all(&units).unwrap();
        assert!(
            units
                .to_str()
                .unwrap()
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c)),
            "{} needs quoting the shims do not do",
            units.display()
        );
        write_executable(
            &t.join("shim/ssh"),
            &SSH.replace("@T@", &quoted)
                .replace("@READ_OPTIONS@", READ_OPTIONS)
                .replace("@UNITS@", units.to_str().unwrap())
                .replace("@TARGET_PATH@", &target_path),
        );
        write_executable(
            &t.join("login-bin/id"),
            &ID.replace("@ID@", &format!("'{}'", on_path("id"))),
        );
        match sudo {
            Sudo::Passwordless => write_executable(
                &t.join("login-bin/sudo"),
                &SUDO_PASSWORDLESS.replace("@T@", &quoted),
            ),
            Sudo::PasswordRequired => {
                write_executable(&t.join("login-bin/sudo"), SUDO_PASSWORD_REQUIRED)
            }
            Sudo::Absent => {}
        }
        write_executable(
            &t.join("shim/scp"),
            &SCP.replace("@T@", &quoted)
                .replace("@READ_OPTIONS@", READ_OPTIONS),
        );
        write_executable(
            &t.join("host-key-check"),
            &HOST_KEY_CHECK.replace("@T@", &quoted),
        );
        write_executable(&t.join("list-compiled"), LIST_COMPILED);
        write_executable(&t.join("noop-bin/sysctl"), &SYSCTL.replace("@T@", &quoted));
        write_executable(
            &t.join("noop-bin/iptables"),
            &IPTABLES.replace("@T@", &quoted),
        );
        write_executable(&t.join("noop-bin/ufw"), &UFW.replace("@T@", &quoted));
        let target = Self { dir };
        target.set_host_key(HOST_KEY_A);
        target
    }

    /// Makes the target present `key_line` (`<type> <base64 blob>`) as its SSH host key from now
    /// on, as a VM rebuilt at the same address does.
    pub fn set_host_key(&self, key_line: &str) {
        use base64::Engine as _;
        use sha2::Digest as _;
        let blob = key_line.split_whitespace().nth(1).expect("a key line");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(blob)
            .expect("a base64 key blob");
        let fingerprint = format!(
            "SHA256:{}",
            base64::engine::general_purpose::STANDARD_NO_PAD.encode(sha2::Sha256::digest(bytes))
        );
        fs::write(
            self.path().join("host_key"),
            format!("{}\n", key_line.trim()),
        )
        .unwrap();
        fs::write(self.path().join("host_key.fp"), format!("{fingerprint}\n")).unwrap();
    }

    /// Makes `verb` of the target's `program` (`iptables` `-A`/`-C`/`-D`, `ufw` `allow`/`delete`)
    /// print `stderr_line` and exit non-zero (`iptables` 4, `ufw` 1), leaving its rules as they are;
    /// its other verbs still work.
    pub fn fail_verb_on_target(&self, program: &str, verb: &str, stderr_line: &str) {
        let dir = self.path().join("fail");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join(format!("{program}.{verb}")),
            format!("{stderr_line}\n"),
        )
        .unwrap();
    }

    /// Undoes [`Self::fail_verb_on_target`] for `verb` of `program`.
    pub fn heal_verb_on_target(&self, program: &str, verb: &str) {
        let _ = fs::remove_file(self.path().join("fail").join(format!("{program}.{verb}")));
    }

    /// Runs the target's `program` stand-in (`sysctl`, `iptables` or `ufw`) with `args` directly,
    /// not through `ssh`, so seeding its rules logs no command.
    pub fn firewall(&self, program: &str, args: &[&str]) -> std::process::Output {
        std::process::Command::new(self.path().join("noop-bin").join(program))
            .args(args)
            .output()
            .unwrap()
    }

    /// The rules the `iptables` stand-in holds, one `<table> <chain> <rule…>` line each, in order.
    pub fn iptables_rules(&self) -> Vec<String> {
        lines_of(&self.path().join("iptables.rules"))
    }

    /// The rules the `ufw` stand-in holds, one `<rule>` (such as `9000/tcp`) each, in order.
    pub fn ufw_rules(&self) -> Vec<String> {
        lines_of(&self.path().join("ufw.rules"))
    }

    /// Makes the `ufw` stand-in's `status` answer `Status: inactive`, as an installed `ufw` that
    /// was never enabled does.
    pub fn set_ufw_inactive(&self) {
        fs::write(self.path().join("ufw-inactive"), "").unwrap();
    }

    /// The value the `sysctl` stand-in holds for `key`; `0` for a key never written.
    pub fn sysctl(&self, key: &str) -> String {
        fs::read_to_string(self.path().join("sysctl").join(key))
            .map(|value| value.trim().to_string())
            .unwrap_or_else(|_| "0".to_string())
    }

    /// What a deployment can leave on the target, sorted: every path under `T/root` and
    /// `T/usr/local/bin` with its type and mode (`<path> <type> <mode>`, the path relative to `T`),
    /// each line of `T/iptables.rules` and `T/ufw.rules`, `sysctl <key>=<value>` for
    /// `net.ipv4.conf.all.route_localnet` and every other key the `sysctl` stand-in holds, every
    /// `mur-*` unit this target started that the user manager still has loaded, and the unit file
    /// ([`Self::unit_file`]) and each `*.wants/` link of every unit this target started. Only this
    /// target's units are listed: the unit folder is the real user manager's.
    pub fn host_state(&self) -> Vec<String> {
        use std::os::unix::fs::MetadataExt;
        let t = self.path();
        let mut state = Vec::new();
        let mut pending = vec![t.join("root"), t.join("usr/local/bin")];
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let meta = fs::symlink_metadata(&path).unwrap();
                let kind = if meta.is_dir() {
                    pending.push(path.clone());
                    "dir"
                } else if meta.is_file() {
                    "file"
                } else if meta.file_type().is_symlink() {
                    "link"
                } else {
                    "other"
                };
                state.push(format!(
                    "{} {kind} {:o}",
                    path.strip_prefix(t).unwrap().display(),
                    meta.mode() & 0o7777
                ));
            }
        }
        state.extend(
            self.iptables_rules()
                .into_iter()
                .map(|r| format!("iptables {r}")),
        );
        state.extend(self.ufw_rules().into_iter().map(|r| format!("ufw {r}")));
        let mut keys = vec!["net.ipv4.conf.all.route_localnet".to_string()];
        for entry in fs::read_dir(t.join("sysctl"))
            .into_iter()
            .flatten()
            .flatten()
        {
            keys.push(entry.file_name().to_string_lossy().into_owned());
        }
        keys.sort();
        keys.dedup();
        state.extend(
            keys.iter()
                .map(|key| format!("sysctl {key}={}", self.sysctl(key))),
        );
        let started = self.units();
        let listed = user_systemctl()
            .args(["list-units", "--all", "--plain", "--no-legend", "mur-*"])
            .output()
            .unwrap();
        state.extend(
            String::from_utf8_lossy(&listed.stdout)
                .lines()
                .filter_map(|line| line.split_whitespace().next())
                .filter(|unit| started.iter().any(|s| s == unit))
                .map(|unit| format!("unit {unit}")),
        );
        let wants: Vec<PathBuf> = fs::read_dir(unit_dir())
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|x| x == "wants"))
            .collect();
        for unit in &started {
            if fs::symlink_metadata(self.unit_file(unit)).is_ok() {
                state.push(format!("unit-file {unit}"));
            }
            for dir in &wants {
                if fs::symlink_metadata(dir.join(unit)).is_ok() {
                    let name = dir.file_name().unwrap().to_string_lossy();
                    state.push(format!("unit-link {name}/{unit}"));
                }
            }
        }
        state.sort();
        state
    }

    /// Makes `alias` an SSH config `Host` entry whose `HostName` is `hostname`: `ssh -G
    /// <login>@<alias>` prints `hostname <hostname>` from now on. Every `ssh` still lands on this
    /// target, whatever host it names.
    pub fn ssh_alias(&self, alias: &str, hostname: &str) {
        use std::io::Write as _;
        let mut aliases = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.path().join("ssh-aliases"))
            .unwrap();
        writeln!(aliases, "{alias} {hostname}").unwrap();
    }

    /// Makes every later connection the `ssh` shim opens fail as a refused connection does: exit
    /// 255 with `ssh: connect to host 127.0.0.1 port 22: Connection refused`, logging and running
    /// nothing. A client of a master already up is not refused.
    pub fn refuse_ssh(&self) {
        fs::write(self.path().join("ssh-refuses"), "").unwrap();
    }

    /// Makes every later `ssh` whose command holds `fragment` fail as [`Self::refuse_ssh`] does,
    /// after logging the command; other commands run as before.
    pub fn refuse_ssh_for(&self, fragment: &str) {
        fs::write(self.path().join("ssh-refuses-for"), fragment).unwrap();
    }

    /// Makes the target's `program` (`sysctl`, `iptables`, `ufw` or `systemctl`) print
    /// `stderr_line` to stderr and exit 1, still logging its run to `T/noop.log`.
    pub fn fail_on_target(&self, program: &str, stderr_line: &str) {
        assert!(
            stderr_line
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || " :._-".contains(c)),
            "{stderr_line:?} needs quoting the stand-in does not do"
        );
        write_executable(
            &self.path().join("noop-bin").join(program),
            &FAILING
                .replace("@NAME@", program)
                .replace("@T@", &format!("'{}'", self.path().display()))
                .replace("@LINE@", &format!("'{stderr_line}'")),
        );
    }

    /// The firewall tool stand-ins that ran, one name per run, in order.
    pub fn firewall_runs(&self) -> Vec<String> {
        fs::read_to_string(self.path().join("noop.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// `T`.
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// `T/root`, the target's `HOME`.
    pub fn root(&self) -> PathBuf {
        self.path().join("root")
    }

    /// The `HOME` the `ssh` shim gives `login`: `T/root` for `root`, `T/home/<login>` otherwise.
    pub fn home_of(&self, login: &str) -> PathBuf {
        if login == "root" {
            self.root()
        } else {
            self.path().join("home").join(login)
        }
    }

    /// What a failed or interrupted deploy must not leave on the target: every `mur-*` directory
    /// under [`Self::root`], every `.mur-deploy-*` staging directory in a login's home, and every
    /// file named `.env` anywhere under `T`. Symbolic links are not followed.
    pub fn leftover_secrets(&self) -> Vec<PathBuf> {
        let entries = |dir: PathBuf| fs::read_dir(dir).into_iter().flatten().flatten();
        let mut homes = vec![self.root()];
        homes.extend(entries(self.path().join("home")).map(|entry| entry.path()));
        let mut found: Vec<PathBuf> = homes
            .into_iter()
            .flat_map(entries)
            .filter(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let deploy_dir = name.starts_with("mur-") || name.starts_with(".mur-deploy-");
                deploy_dir && entry.file_type().is_ok_and(|kind| kind.is_dir())
            })
            .map(|entry| entry.path())
            .collect();
        let mut dirs = vec![self.path().to_path_buf()];
        while let Some(dir) = dirs.pop() {
            for entry in entries(dir) {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => dirs.push(entry.path()),
                    Ok(_) if entry.file_name() == ".env" => found.push(entry.path()),
                    _ => {}
                }
            }
        }
        found
    }

    /// The remote path of every `scp`, in the order they ran; none when nothing was uploaded.
    pub fn scp_destinations(&self) -> Vec<String> {
        fs::read_to_string(self.path().join("scp.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| line.rsplit(' ').next().unwrap_or_default().to_string())
            .collect()
    }

    /// The argument list of every passwordless `sudo` the target ran, in order.
    pub fn sudo_runs(&self) -> Vec<Vec<String>> {
        records(&self.path().join("sudo.log"))
    }

    /// The `PATH` for a deploying process: the shims first, then this process's own.
    pub fn path_env(&self) -> String {
        format!(
            "{}:{}",
            self.path().join("shim").display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }

    /// Makes every later master the `ssh` shim is asked to open hang in its login for as long as
    /// the target lives, as one whose SSH agent never answers does.
    pub fn hold_logins(&self) {
        fs::write(self.path().join("login-held"), "").unwrap();
    }

    /// Whether a master is hanging in the login [`Self::hold_logins`] holds.
    pub fn login_waiting(&self) -> bool {
        self.path().join("login-waiting").exists()
    }

    /// How many SSH connections the shims opened: a master, the host-key probe, and each `ssh`
    /// or `scp` that went through no live master. A refused connection counts.
    pub fn connections(&self) -> usize {
        lines_of(&self.path().join("connections.log")).len()
    }

    /// The pids of the masters the `ssh` shim started that are still running.
    pub fn masters_running(&self) -> Vec<u32> {
        lines_of(&self.path().join("masters"))
            .iter()
            .filter_map(|line| line.parse::<u32>().ok())
            .filter(|&pid| {
                let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                let state = stat.rsplit_once(')').map(|(_, rest)| rest.trim_start());
                !matches!(state.and_then(|s| s.chars().next()), None | Some('Z'))
            })
            .collect()
    }

    /// Every command the `ssh` shim was given, verbatim, in the order it was given them.
    pub fn commands(&self) -> Vec<String> {
        let log = fs::read(self.path().join("commands.log")).unwrap_or_default();
        log.split(|&b| b == 0)
            .filter(|record| !record.is_empty())
            .map(|record| String::from_utf8_lossy(record).into_owned())
            .collect()
    }

    /// The listing of `T/root/.murmur/compiled` taken just before the last `mur run` started.
    pub fn compiled_before_start(&self) -> String {
        fs::read_to_string(self.path().join("compiled-before-start.txt"))
            .expect("the shim ran no `mur run` command")
    }

    /// The listing of `T/root/.murmur/compiled` now, in the shim's format.
    pub fn compiled_listing(&self) -> String {
        let output = std::process::Command::new(self.path().join("list-compiled"))
            .arg(self.path())
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    }

    /// The `start` timestamps, in order.
    pub fn start_times(&self) -> Vec<u128> {
        self.timings("start")
            .into_iter()
            .map(|fields| fields[0])
            .collect()
    }

    /// The `(start, end)` of every `mur precompile` command, in order.
    pub fn precompile_times(&self) -> Vec<(u128, u128)> {
        self.timings("precompile")
            .into_iter()
            .map(|fields| (fields[0], fields[1]))
            .collect()
    }

    fn timings(&self, kind: &str) -> Vec<Vec<u128>> {
        fs::read_to_string(self.path().join("timings.log"))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.strip_prefix(kind)?.strip_prefix(' '))
            .map(|rest| rest.split(' ').map(|n| n.parse().unwrap()).collect())
            .collect()
    }

    /// Runs `command` through the `ssh` shim as `root`, as deploy would, and returns its output.
    pub fn ssh(&self, command: &str) -> std::process::Output {
        self.ssh_as("root@127.0.0.1", command)
    }

    /// Runs `command` through the `ssh` shim with the login word `login` (`user@host`).
    /// The shim checks the host key against a known-hosts file of the test's own, made afresh for
    /// each run, so it trusts whatever key the target presents.
    pub fn ssh_as(&self, login: &str, command: &str) -> std::process::Output {
        let known = self.path().join("test-known-hosts");
        let _ = fs::remove_file(&known);
        std::process::Command::new(self.path().join("shim/ssh"))
            .args([
                "-o",
                "LogLevel=ERROR",
                "-o",
                "StrictHostKeyChecking=accept-new",
                "-o",
            ])
            .arg(format!("UserKnownHostsFile={}", known.display()))
            .args([login, command])
            .output()
            .unwrap()
    }

    /// The argument list of every `systemd-run` the target was given, in order.
    pub fn systemd_runs(&self) -> Vec<Vec<String>> {
        records(&self.path().join("systemd-run.log"))
    }

    /// The argument list of every `systemctl` the target ran, in order.
    pub fn systemctl_runs(&self) -> Vec<Vec<String>> {
        records(&self.path().join("systemctl.log"))
    }

    /// The units this target started or enabled, once each, in the order it first named them: the
    /// `--unit=` of each `systemd-run`, and each unit of a `systemctl start` or `enable`.
    pub fn units(&self) -> Vec<String> {
        let transient = self.systemd_runs().into_iter().flat_map(|run| {
            run.into_iter()
                .filter_map(|arg| arg.strip_prefix("--unit=").map(str::to_string))
                .collect::<Vec<_>>()
        });
        let started = self.systemctl_runs().into_iter().flat_map(|run| {
            let verb = run.first().cloned().unwrap_or_default();
            run.into_iter()
                .skip(1)
                .filter(move |_| verb == "start" || verb == "enable")
                .filter(|arg| arg.ends_with(".service") && !arg.starts_with('-'))
                .collect::<Vec<_>>()
        });
        let mut units: Vec<String> = Vec::new();
        for unit in transient.chain(started) {
            if !units.contains(&unit) {
                units.push(unit);
            }
        }
        units
    }

    /// Where the unit file a deploy writes for `unit` lands on this target.
    pub fn unit_file(&self, unit: &str) -> PathBuf {
        unit_dir().join(unit)
    }

    /// `systemctl --user is-enabled <unit>`'s answer, such as `enabled-runtime` or `not-found`.
    pub fn unit_enabled_state(&self, unit: &str) -> String {
        let output = user_systemctl()
            .args(["is-enabled", unit])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// `systemctl --user status <unit>`'s exit code: 0 running, 3 not running, 4 no such unit.
    pub fn unit_status_code(&self, unit: &str) -> i32 {
        user_systemctl()
            .args(["status", "--no-pager", unit])
            .output()
            .unwrap()
            .status
            .code()
            .unwrap_or(-1)
    }

    /// What a reboot does to this target's units, and to nothing else on the shared user manager:
    /// each is stopped through the manager, as a shutdown stops it; the `iptables` rules, which do
    /// not survive a reboot, are emptied; then each unit `is-enabled` reports `enabled` or
    /// `enabled-runtime` is started, as the boot starts `multi-user.target`'s wants.
    pub fn simulate_reboot(&self) {
        let units = self.units();
        for unit in &units {
            let _ = user_systemctl().args(["stop", unit]).output();
        }
        let _ = fs::write(self.path().join("iptables.rules"), "");
        for unit in &units {
            let _ = user_systemctl().args(["reset-failed", unit]).output();
            if matches!(
                self.unit_enabled_state(unit).as_str(),
                "enabled" | "enabled-runtime"
            ) {
                let _ = user_systemctl().args(["start", unit]).output();
            }
        }
    }

    /// The value of `property` of `unit` in the user manager, as `systemctl show --value` prints it.
    pub fn unit_property(&self, unit: &str, property: &str) -> String {
        let output = user_systemctl()
            .args(["show", "-p", property, "--value", unit])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// `unit`'s `MainPID`; 0 when it runs none.
    pub fn main_pid(&self, unit: &str) -> u32 {
        self.unit_property(unit, "MainPID").parse().unwrap_or(0)
    }

    /// `unit`'s `ControlGroup`, relative to the cgroup2 root; empty when it has none.
    pub fn control_group(&self, unit: &str) -> String {
        self.unit_property(unit, "ControlGroup")
    }

    /// Whether `unit` is active.
    pub fn unit_active(&self, unit: &str) -> bool {
        user_systemctl()
            .args(["is-active", "--quiet", unit])
            .status()
            .is_ok_and(|status| status.success())
    }

    /// Stops `unit` and waits for the stop.
    pub fn stop_unit(&self, unit: &str) {
        let _ = user_systemctl().args(["stop", unit]).output();
    }

    /// Kills every process whose command line names `T`, and waits for them to go.
    pub fn stop_capsules(&self) {
        for unit in self.units() {
            self.stop_unit(&unit);
        }
        let survivors = self.kill_all();
        assert!(
            survivors.is_empty(),
            "processes under {} survived SIGKILL: {survivors:?}",
            self.path().display()
        );
    }

    /// [`Self::stop_capsules`] without the assertion: the pids still alive after ten seconds.
    fn kill_all(&self) -> Vec<i32> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let pids = self.processes();
            if pids.is_empty() || Instant::now() > deadline {
                return pids;
            }
            for pid in &pids {
                // SAFETY: `kill` takes no pointers; a pid that has exited meanwhile is ESRCH.
                unsafe {
                    libc::kill(*pid, libc::SIGKILL);
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Waits, up to `bound`, until no process naming the target is alive.
    pub fn await_no_processes(&self, bound: std::time::Duration) {
        let deadline = std::time::Instant::now() + bound;
        loop {
            let alive = self.processes();
            if alive.is_empty() {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "processes under {} still alive: {alive:?}",
                self.path().display()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Live, non-zombie processes whose command line names `T`, other than this one.
    pub fn processes(&self) -> Vec<i32> {
        let needle = self.path().to_str().unwrap().as_bytes().to_vec();
        let own = std::process::id() as i32;
        fs::read_dir("/proc")
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
            .filter(|&pid| pid != own)
            .filter(|pid| {
                let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
                let state = stat.rsplit_once(')').map(|(_, rest)| rest.trim_start());
                !matches!(state.and_then(|s| s.chars().next()), None | Some('Z'))
            })
            .filter(|pid| {
                fs::read(format!("/proc/{pid}/cmdline"))
                    .is_ok_and(|cmdline| cmdline.windows(needle.len()).any(|w| w == needle))
            })
            .collect()
    }
}

impl Drop for LoopbackTarget {
    fn drop(&mut self) {
        // No assertion: a panic here while a failing test unwinds would abort the whole binary.
        let units = self.units();
        for unit in &units {
            self.stop_unit(unit);
            let _ = user_systemctl()
                .args(["--runtime", "disable", unit])
                .output();
            let _ = fs::remove_file(self.unit_file(unit));
            let _ = fs::remove_file(unit_dir().join(format!(".{unit}.new")));
        }
        if !units.is_empty() {
            let _ = user_systemctl().arg("daemon-reload").output();
            for unit in &units {
                let _ = user_systemctl().args(["reset-failed", unit]).output();
            }
        }
        self.kill_all();
    }
}

/// The non-empty lines of `path`; none when it does not exist.
fn lines_of(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// The records of a log the stand-ins write, each a list of NUL-terminated fields followed by a
/// newline. A field may hold newlines, as a unit file's text does.
fn records(log: &Path) -> Vec<Vec<String>> {
    let log = fs::read(log).unwrap_or_default();
    let mut records = Vec::new();
    let mut rest = &log[..];
    while let Some(at) = rest.windows(2).position(|pair| pair == b"\0\n") {
        records.push(&rest[..at]);
        rest = &rest[at + 2..];
    }
    records
        .into_iter()
        .filter(|record| !record.is_empty())
        .map(|record| {
            record
                .split(|&b| b == 0)
                .filter(|arg| !arg.is_empty())
                .map(|arg| String::from_utf8_lossy(arg).into_owned())
                .collect()
        })
        .collect()
}

/// `path` with each directory that holds `program` replaced by a directory under `T/without` of
/// links to everything else in it, so `program` is on no entry of the result.
fn path_without(t: &Path, path: &str, program: &str) -> String {
    path.split(':')
        .enumerate()
        .map(|(index, dir)| {
            if !Path::new(dir).join(program).exists() {
                return dir.to_string();
            }
            let copy = t.join("without").join(index.to_string());
            fs::create_dir_all(&copy).unwrap();
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                if entry.file_name() != program {
                    let _ = std::os::unix::fs::symlink(entry.path(), copy.join(entry.file_name()));
                }
            }
            copy.display().to_string()
        })
        .collect::<Vec<_>>()
        .join(":")
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
