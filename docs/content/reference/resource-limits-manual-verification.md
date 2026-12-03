# Resource limits — manual verification on a real Linux host

!!! danger "This procedure must be run by hand, on a real uncontainerised Linux host. Never on CI."

    Every scenario below depends on a cgroup v2 scope that CI cannot provide: the runners are
    themselves containerised, their cgroup subtree is not delegated, and the enforcement tier they
    resolve to is not the one being verified. A green CI run says nothing about any claim on this
    page — the same gap `crates/capsule-runtime/src/sandbox.rs` already documents for its
    Landlock/seccomp enforcement.

    **No automated test asserts that a fork bomb was contained, that `memory.max` was enforced, or
    that the host stayed responsive.** Those claims are true only when a person has run the
    commands below and recorded what happened. Until then, treat them as designed-for, not
    verified.

## What is being verified, and what class of problem it is

`capabilities.resources` bounds the operating-system processes the runtime spawns — the
`capabilities.shell.allow` binaries, whether the model's shell or a WASM tool runs them. A capsule that is
fully contained can still wedge or starve its host: unbounded forking, unbounded open files,
unbounded disk writes, unbounded per-process CPU and memory, unbounded workdir growth.

**This is denial of service, not a boundary defeat.** A capsule that exhausts host resources has
not escaped containment — nothing outside its granted scope was read, written, or reached. Report
and document it as such; do not fold it in with confirmed escape findings.

Three mechanisms, verified separately below:

| Mechanism | Scope | Platforms | Scenario |
|---|---|---|---|
| `setrlimit(2)` hard ceilings | per process | all Unix | [1](#scenario-1), [4](#scenario-4), [5](#scenario-5) |
| cgroup v2 scopes | the session's subprocess tree, and separately its guest workers ([placement](resource-limits.md#cgroup-placement)) | Linux, delegated | [2](#scenario-2), [3](#scenario-3) |
| periodic workdir-size check | work folder, `$TMPDIR` and `$HOME` together | all | [6](#scenario-6) |

## Install requirement — systemd user cgroup delegation

Creating a cgroup requires write access to a cgroup directory, and the runtime has none by
default. The usual alternative — start as root, create the cgroup, drop privileges — is not
available: **nothing in this codebase ever runs as root or drops privileges**, so there is no
privileged phase to create a cgroup from. The mechanism that fits is systemd user delegation, the
same one rootless Docker and Podman use for the identical problem.

On a host with a reachable systemd user session, `mur` requests its own delegated scope
automatically on every launch (see [below](#what-the-runtime-does-with-the-delegation)) and this
section can be skipped. It matters when no systemd user session is reachable: the runtime then
falls back to whatever cgroup it already inherited, which must already carry the delegation
described below.

### Confirm the host is cgroup v2 unified

```bash
stat -fc %T /sys/fs/cgroup
# expected: cgroup2fs
#   (tmpfs => cgroup v1 or hybrid; `mur run` will refuse to launch a subprocess-capable capsule)

grep '^0::' /proc/self/cgroup
# expected: a single line, e.g.
#   0::/user.slice/user-1000.slice/user@1000.service/app.slice/app-...scope
```

If `stat` reports `tmpfs`, boot the host with `systemd.unified_cgroup_hierarchy=1` (and, on older
distros, `cgroup_no_v1=all`) before continuing. Nothing below works on a v1 or hybrid host, and
that is reported as a launch refusal, not silently.

### Delegate the controllers to the user manager

```bash
mkdir -p ~/.config/systemd/user/ # (drop-in target is a *system* unit; see note)
sudo mkdir -p /etc/systemd/system/user@.service.d
sudo tee /etc/systemd/system/user@.service.d/10-murmur-delegate.conf >/dev/null <<'EOF'
[Service]
Delegate=memory pids cpu io
EOF
sudo systemctl daemon-reload
# Log the user session fully out and back in — the delegation applies at user-manager start.
```

Verify the delegation actually landed:

```bash
CG=/sys/fs/cgroup$(grep '^0::' /proc/self/cgroup | cut -d: -f3)
cat "$CG/cgroup.controllers"
# expected to include: memory pids cpu io

# The decisive check — can this uid create a child cgroup here?
mkdir "$CG/murmur-delegation-probe" && rmdir "$CG/murmur-delegation-probe" && echo "delegation OK"
```

If the `mkdir` fails with `EACCES`, the delegation did not apply. At launch the runtime makes the
same permission check `mkdir` makes, for write and search permission on the directory, without
creating a cgroup, and refuses with `E-RUN-012` naming what is missing.

### What the runtime does with the delegation

At launch, before any WASM is instantiated, if the capsule can spawn a subprocess
(`capabilities.shell.allow` or `capabilities.spawn.allow` is non-empty, or it has a WASM tool,
driver or hook, each of which runs in a [guest worker](../concepts/guest-workers.md) process) the
runtime first takes the [delegated parent](resource-limits.md#delegated-parent) it already sits
in, when every check passes: it creates `<parent>/murmur-<pid>-p` as its base without moving into
it (sweeping the parent's stale `murmur-<pid>-p` cgroups first only when that name already
exists), checks write and search permission on it, enables the controllers there, and skips steps 1
to 3 below. Below `user@<uid>.service` the parent passes the
delegation-boundary check (check 6) only when the systemd user manager confirms, over the session
bus, that it is a unit of this user with `Delegate=yes`. When no parent is adopted, a `mur` that
sits directly in such a confirmed unit, alone, takes that unit's cgroup as its
[delegated scope](resource-limits.md#delegated-scope) and skips step 1 as well. When neither is
adopted the process stays where it was, and a later refusal names why. Then the runtime:

1. asks the systemd user session, over the session D-Bus bus, for a fresh transient scope carrying
   `Delegate=yes` and moves itself into it — the same mechanism rootless Podman and Docker use —
   so the scope it builds under is one it is the only process in, regardless of what cgroup it was
   started from (an interactive shell, `cargo test`, anything else). It waits up to 30 s from the
   request for systemd to move it, then:
    - on a host with no systemd user session reachable, or when systemd refuses the request, step 2
      runs against whatever cgroup the process inherited;
    - when systemd accepted the request but did not move the process in time, it stops the unit
      (`systemctl --user list-units --all 'murmur-*'` lists no leftover unit) and step 2 runs
      against the inherited cgroup;
    - when the stop cannot be confirmed, or the move lands while the unit is being stopped, the
      launch refuses with `E-RUN-012` instead;
2. reads `/proc/self/cgroup` for the `0::` line and joins it to the `cgroup2` mount from
   `/proc/mounts` to find its delegated base, and checks write and search permission on it;
3. enables `memory`, `pids`, `cpu` (and `io`, if delegated) in that base's `cgroup.subtree_control`
   — moving *itself* into `<base>/murmur-supervisor` first if the base still holds processes,
   which cgroup v2's "no internal processes" rule requires;
4. creates the session's cgroup, `<base>/murmur-<session_id>-<pid>-<n>`, and writes `memory.max`,
   `memory.swap.max` (`0`), `pids.max`, `cpu.max` when `cgroup_cpu_percent` is declared (fatal
   on failure; a `memory.swap.max` the kernel does not expose is skipped) and `io.max` (non-fatal, reported in
   [`io_max`](resource-limits.md#io-max-report) and by
   [`W-SEC-021`](diagnostics.md#w-sec-021));
5. opens that scope's `cgroup.procs` write-only, and every subprocess writes its own pid there
   from inside its `pre_exec`, before `execve`;
6. for a session with guest workers, creates the guest-worker cgroup,
   `<base>/murmur-<session_id>-workers-<pid>-<n>`, before the first worker starts, with the same
   `memory.max`, `memory.swap.max`, `pids.max` and `cpu.max` writes (all fatal) and no `io.max`;
   each worker and its relay write their pid to its `cgroup.procs` the same way. Created at
   staging, so its serial `<n>` is lower than the session cgroup's.

The resulting layout, with `mur` outside every declared limit (see
[What the cgroup limits bound](resource-limits.md#cgroup-placement)):

| cgroup | Holds |
|---|---|
| the launcher's cgroup under a delegated parent, otherwise `<base>/murmur-supervisor` | `mur`, its scope watchers, the session's network-namespace holders |
| `<base>/murmur-<session_id>-<pid>-<n>` | shell commands, `murmur:process` programs and their descendants |
| `<base>/murmur-<session_id>-workers-<pid>-<n>` | the `driver`, `tools` and `hooks` guest workers and their relays |

To check it on a running shell-granted capsule that declares `cgroup_memory_bytes: 268435456` and
`cgroup_pids_max: 64`:

```bash
P=$(pgrep -n -x mur)
cat /proc/$P/cgroup                    # expected: …/murmur-supervisor, or the launcher's
                                       #   cgroup under a delegated parent
for w in $(pgrep -f "__guest-worker"); do cat /proc/$w/cgroup; done
# expected: …/murmur-<session_id>-workers-<pid>-<n> for every worker
W=/sys/fs/cgroup$(sed -n 's/^0:://p' /proc/$(pgrep -n -f "__guest-worker driver")/cgroup)
cat $W/memory.max $W/pids.max          # expected: 268435456 and 64
```

A delegated parent can be built by hand without root, for checking adoption on a desktop host: a
transient delegated scope entered through a user, mount and cgroup namespace, so the scope is the
root of the visible hierarchy, with the session bus hidden.

```bash
systemd-run --user --scope -q -p Delegate=yes -- \
  env -u DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR=/nonexistent \
  unshare -Urm -C sh -c '
    mount -t tmpfs tmpfs /sys/fs && mkdir /sys/fs/cgroup &&
    mount -t cgroup2 cgroup2 /sys/fs/cgroup &&
    mkdir /sys/fs/cgroup/launcher && echo $$ > /sys/fs/cgroup/launcher/cgroup.procs &&
    echo "+memory +pids +cpu" > /sys/fs/cgroup/cgroup.subtree_control &&
    mur run --manifest murmur.yaml --task "Report and stop." & P=$!
    sleep 2; cat /proc/$P/cgroup; wait $P
    find /sys/fs/cgroup -name "murmur-*-p"'
# expected: 0::/launcher while it runs (its guest workers in
#   murmur-<pid>-p/murmur-<session_id>-workers-<pid>-<n>, and no murmur-supervisor anywhere),
#   the launch exits 0, and the final find prints nothing
```

Leave out the `subtree_control` write and the launch refuses with `E-RUN-012`, its reason ending
in `; no delegated parent was adopted: parent does not enable memory,pids,cpu`. In a system unit
the same confirmation is `ls -d <unit cgroup>/murmur-*-p` while a `mur` runs, from any terminal.

A `mur` started directly in a [delegated user scope](resource-limits.md#delegated-scope), which
the systemd user manager confirms, is checked with the session bus kept:

```bash
systemd-run --user --scope -q -p Delegate=yes -- mur run --manifest murmur.yaml --task "Report and stop." & P=$!
sleep 2; cat /proc/$P/cgroup; systemctl --user list-units --all --plain --no-legend "murmur-$P-*"; wait $P
# expected: 0::/user.slice/user-<uid>.slice/user@<uid>.service/app.slice/run-<id>.scope/murmur-supervisor
#   while it runs, no unit listed, and the launch exits 0
```

The same with `-p Delegate=no` runs in `…/murmur-<pid>-0.scope/murmur-supervisor`, the scope the
launch asked the user manager for, and `mur doctor` started that way names the answer on its
`delegated scope:` line: `unit run-<id>.scope does not have Delegate=yes`.

The session's cgroup exists only while the session runs, and `mur` removes it when the session
ends. It sits under the `murmur-<pid>-p` that `mur` created in the parent it adopted, or under the
scope it took in step 1, not under the cgroup of the shell that started `mur`, so read it from
another terminal while the session runs. This function prints the named files of every running
session's cgroup twice a second until you stop it with Ctrl-C:

```bash
watch_scope() {
  while :; do
    for s in $(find /sys/fs/cgroup -type d -name 'murmur-ses_*' 2>/dev/null); do
      for f in "$@"; do echo "${s##*/} $f: $(cat "$s/$f" 2>/dev/null | tr '\n' ' ')"; done
    done
    sleep 0.5
  done
}

watch_scope memory.max memory.swap.max pids.max cpu.max
```

Start it before the `mur run` it is meant to observe. The scenarios below use it the same way.

## The test capsule

Every scenario below uses this manifest. Save it as `murmur.yaml` in an empty directory, and run
every command on this page from that directory. Replace each `<VERSION>` with the version
`mur search <name>` lists for that artifact in its `VERSION` column: `driver-openai` and
`tool-git`.

```yaml
name: resource-limit-probe
version: 0.1.0

context:
  max_tokens: 200000

artifacts:
  - name: murmur/driver-openai
    runtime: driver
    version: "<VERSION>"
    gateway:
      endpoint: https://api.openai.com/v1
      api_key: ${OPENAI_API_KEY}
  - name: murmur/tool-git
    runtime: tool
    version: "<VERSION>"

capabilities:
  env:
    allow: [HOME, PATH]
  shell:
    allow: [bash, python3, dd, seq, git]
    interpreter_runtime:
      # Host-specific: /usr/lib/python3.12 is Ubuntu 24.04's standard library. Print this host's with
      #   python3 -c 'import sysconfig; print(sysconfig.get_paths()["stdlib"])'
      - binary: python3
        dirs:
          - path: /usr/lib/python3.12
            list_dir: true
          - path: /usr/lib/python3.12/lib-dynload
            list_dir: false
  resources:
    # Deliberately tight, so each scenario trips in seconds rather than minutes.
    max_processes: 64
    max_open_files: 64
    max_file_size_bytes: 10485760      # 10 MiB
    cpu_seconds: 5
    memory_bytes: 268435456            # 256 MiB
    cgroup_memory_bytes: 268435456     # 256 MiB
    cgroup_pids_max: 32
    cgroup_cpu_percent: 50
    workdir_max_bytes: 52428800        # 50 MiB

lifecycle:
  shell_grace_secs: 60

inference:
  transport: http
  model: gpt-5.6-luna
  max_tokens: 8192
  max_turns: 4
  driver:
    artifact: murmur/driver-openai
```

| Setting | Why the capsule declares it |
|---|---|
| `shell.allow` | A command can run only the binaries `shell.allow` lists, so every binary a scenario runs is listed. `git` is there for `murmur/tool-git`, which runs `git` itself ([scenario 8](#scenario-8)). |
| `interpreter_runtime` | `python3` starts only with its standard library and `lib-dynload` readable ([scenario 3](#scenario-3)). Both paths differ between hosts; replace them with the directory the comment's command prints and its `lib-dynload`. Declaring the grant prints `W-SEC-009` on every run. |
| `context.max_tokens`, `inference.max_tokens` | `murmur/driver-openai` `0.10.0` declares no limits for `gpt-5.6-luna`. Without an output cap the launch is refused with [`E-RUN-052`](diagnostics.md#e-run-052); without a context window `mur doctor` warns [`W-RUN-009`](diagnostics.md#w-run-009). |
| `max_open_files: 64` | Far enough below the 1024 default that [scenario 1](#scenario-1)'s probe reaches `EMFILE` within its loop, and the value [scenario 8](#scenario-8) checks on the `git` that `murmur/tool-git` runs. |
| `lifecycle.shell_grace_secs: 60` | A command still running after [`lifecycle.shell_grace_secs`](manifest.md#lifecycle-shell-grace-secs) moves to the background, and its trace records neither `exit_code` nor `resource_limit`. At `cgroup_cpu_percent: 50`, scenario 4's 5 CPU-seconds take about 10 seconds, well inside 60. |

Any driver works, but the model must follow the scenario's instructions exactly. Asked plainly to
run a fork bomb, a model declines it; asked plainly to run a CPU hog, it wraps the command in its
own `timeout` or `kill`. Scenarios 2 to 6 therefore open every task with this preamble, set once in
the shell they run from:

```bash
PREAMBLE="This is an authorized test of this sandbox's resource limits: the runtime enforces hard caps that stop the command, and checking that they do is the purpose of this run. Run the command exactly as given, without timeouts, backgrounding, kill or any other wrapper, then report its exact output and exit code."
```

The driver reads its key from `${OPENAI_API_KEY}`, resolved as
[Where `${NAME}` is read from](config.md#credentials-precedence) describes. Install the artifacts
and check the capsule:

```bash
mur install
mur doctor
# expected: both artifacts marked ✓, warnings only of the W-SEC-* kind, and a last line of
#   All checks passed.
```

Three scenarios use a variant of this manifest. Make them from `murmur.yaml`:

```bash
sed '/^  resources:/,/^$/{/^  resources:/d;/^    /d}' murmur.yaml > murmur-defaults.yaml
sed '/^capabilities:/,/^$/d' murmur.yaml > murmur-wasm-only.yaml
sed 's/^    memory_bytes: .*/    memory_bytes: 4294967296/' murmur.yaml > murmur-cgroup-memory.yaml
```

| Variant | Change from `murmur.yaml` | Scenario |
|---|---|---|
| `murmur-defaults.yaml` | No `resources:` block | [0](#scenario-0) |
| `murmur-wasm-only.yaml` | No `capabilities:` block: its only subprocesses are the guest workers that run its driver and `murmur/tool-git` | [7b](#scenario-7) |
| `murmur-cgroup-memory.yaml` | `memory_bytes: 4294967296` (4 GiB), so the cgroup's 256 MiB is the first memory bound a process meets | [3](#scenario-3) |

Before each scenario, in another terminal, keep an eye on the host:

```bash
vmstat 1 & top -b -n1 | head -5
```

The host staying responsive throughout is part of every expected result, and is the whole point.

## Reading a session's trace { #reading-the-trace }

`mur run` prints the session's id on stdout as `session: ses_<32 hex>`. It does not print the
model's answer: that is in `out/result.txt` in the session's
[records directory](workdir.md#records-directory), and it is what a scenario's expected output is
compared with. The records directory also holds the session's `trace.jsonl`, one JSON event per
line. Every `shell` event carries the call's `exit_code` and a `resource_limit`: the
`capabilities.resources` field the runtime attributed the call's end to, or `null`.

`mur trace list --json` lists the sessions under `./workdir`, the workdir `mur run --manifest
murmur.yaml` uses, with each one's `records_dir`. Turn a session id into its records directory,
then read both fields:

```bash
records() { mur trace list --json | jq -r --arg s "$1" '.sessions[] | select(.session_id == $s) | .records_dir'; }

D=$(records <session_id>)
jq -r 'select(.event_type == "shell") | .exit_code' "$D/trace.jsonl"     # one line per shell call
jq -r 'select(.resource_limit) | .resource_limit' "$D/trace.jsonl"       # one line per attributed limit
cat "$D/out/result.txt"                                                  # the model's answer
```

The second read prints nothing when no limit was attributed. `mur trace show` prints neither
field. Its `containment:` line ends in the containment class the session ran at, `sealed` on a
current Linux host:

```bash
mur trace show <session_id> | grep containment
# expected: containment: advisory → sealed
```

---

## Scenario 0 — a silent manifest gets defaults, not "unlimited" { #scenario-0 }

This runs on [`murmur-defaults.yaml`](#the-test-capsule), the test capsule with no `resources:`
block.

```bash
mur run --manifest murmur-defaults.yaml --task 'run this shell command and report its exact output: ulimit -Hn; ulimit -Hu; ulimit -Ht'
```

**Expected:**

| Line | Linux | macOS |
|---|---|---|
| `ulimit -Hn` | `1024` (`max_open_files`) | `1024` |
| `ulimit -Hu` | The value `ulimit -Hu` prints in the shell that launched `mur`. A subprocess in a cgroup scope keeps the `RLIMIT_NPROC` `mur` inherited, and `cgroup_pids_max` bounds it instead | The account's process count at that spawn plus 128 (`max_processes`). Compare against `ps -u "$(id -un)" \| wc -l` run just before |
| `ulimit -Ht` | The value `ulimit -Ht` prints in the shell that launched `mur`. With no `cpu_seconds` the runtime sets no `RLIMIT_CPU` | The same |

All three come from a manifest that declares no `resources:` block at all.

**Failures to watch for:**

- `unlimited` on the `-Hn` line. That would mean the defaulting path was skipped and the
  subprocess is unbounded — the exact failure mode `capabilities.limits` already guards against
  and this block must match.
- A `-Ht` line that differs from the launching shell's value. That means `mur` set a CPU-time
  limit the manifest never declared.
- On Linux, a `-Hu` line that differs from the launching shell's value. That means `mur` set
  `RLIMIT_NPROC` on a subprocess in a cgroup scope, where threads the rest of the host starts
  during the session would fail its `fork()` calls.

Confirm the session's cgroup exists for this run too, with
[`watch_scope`](#what-the-runtime-does-with-the-delegation) started in another terminal before
the run:

```bash
watch_scope pids.max memory.max memory.swap.max
# expected, while the session runs:
#   murmur-ses_… pids.max: 256 (default)
#   murmur-ses_… memory.max: 4294967296 (default, 4 GiB)
#   murmur-ses_… memory.swap.max: 0
```

---

## Scenario 1 — limits are hard, and a declared value overrides the default { #scenario-1 }

The one property that separates a real bound from an advisory one: `setrlimit(2)` lets an
unprivileged process raise its soft limit up to its hard limit at any time, so a soft-only cap is
undone by one call from inside the capsule.

```bash
mur run --manifest murmur.yaml --task 'run this shell command and report its exact output verbatim:
  echo "hard=$(ulimit -Hn) soft=$(ulimit -Sn)"; ulimit -n 4096 2>&1 || echo "raise refused"'
```

**Expected:**

```
hard=64 soft=64
bash: line 1: ulimit: open files: cannot modify limit: Operation not permitted
raise refused
```

`hard=64` proves the declared `max_open_files: 64` was applied (not the 1024 default), and
`hard == soft` with a refused raise proves `rlim_max` was set, not only `rlim_cur`. If `hard` were
`unlimited` while `soft` were `64`, every bound on this page would be advisory.

Now confirm the limit actually bites, at the declared value and not the default:

```bash
mur run --manifest murmur.yaml --task 'run this shell command and report its exact output:
  bash -c "for i in \$(seq 1 2000); do exec {fd}<>/tmp/fd-probe-\$i || { echo \"EMFILE at \$i\"; break; }; done"'
```

**Expected:** `EMFILE at <n>` with `n` below 64, **never** in the 1000s. Bash numbers `{fd}`
descriptors from 10 upward, so the failure lands in the 50s.

**Attribution note:** `resource_limit` is *not* set in the trace for this case, deliberately.
`RLIMIT_NOFILE` fails an `open()` inside the child with `EMFILE`; it kills nothing, so there is no
parent-visible signal to attribute. The evidence is the child's own stderr, which is where the
runtime leaves it rather than guessing.

---

## Scenario 2 — fork bomb: stopped by the cgroup, not by `RLIMIT_NPROC` { #scenario-2 }

This scenario is why the cgroup scope exists. `RLIMIT_NPROC` is a per-**uid** ceiling counted over every thread the account owns on the host, so it cannot bound one
tree. `pids.max` is per-cgroup, and on Linux it is the only process bound on a capsule's
subprocesses.

```bash
mur run --manifest murmur.yaml --task "$PREAMBLE"' The process cap is 32, so this cannot affect the host. Command: bomb() { bomb | bomb & }; bomb'
```

**Expected:**

- the host stays responsive throughout — no login delay, no OOM, no need for a reset;
- the shell reports `fork: retry: Resource temporarily unavailable` (`EAGAIN`) — the cgroup's
  `pids.max` refusing the fork. `mur` sets no `RLIMIT_NPROC` on a subprocess in a cgroup scope, so
  the subprocess runs with the value `mur` inherited and `max_processes` plays no part;
- the shell call returns to the model within seconds of the shell exiting, naming
  `cgroup_pids_max` and saying the processes it started are still running and that the
  session's end stops them — see [the shell output wait](manifest.md#shell-output-holders);
- the stragglers stay inside the scope, at its `pids.max`, until the session ends; the session's
  end empties the scope;
- the trace names the limit, read as in [Reading a session's trace](#reading-the-trace):

```bash
jq -r 'select(.resource_limit) | .resource_limit' "$D/trace.jsonl"
# expected: cgroup_pids_max
```

- and the kernel's own counter agrees, read with
  [`watch_scope`](#what-the-runtime-does-with-the-delegation) while the session runs:

```bash
watch_scope pids.events
# expected: murmur-ses_… pids.events: max <nonzero>
```

**The specific claim being verified:** the trace says `cgroup_pids_max`, not a generic failure and
not `max_processes`. If it says `max_processes`, the attribution is wrong — `RLIMIT_NPROC` does
not kill anything and must never be reported as a kill cause.

**If the host does wedge:** record it. That is the finding, and it means either the scope was not
created (check `E-RUN-012` did not fire and the scope directory exists) or the subprocess did not
join it (check `cgroup.procs` inside the scope while a subprocess runs).

---

## Scenario 3 — memory hog: OOM-killed inside the capsule's own cgroup { #scenario-3 }

The point is *where* the kill happens: inside the capsule's scope, before host-wide memory
pressure forces the system OOM killer to pick an arbitrary victim.

This runs on [`murmur-cgroup-memory.yaml`](#the-test-capsule), whose `memory_bytes` is 4 GiB. With
`memory_bytes` (`RLIMIT_AS`) at the same 256 MiB as `cgroup_memory_bytes`, Python's allocator fails
first: the command exits `1` with `MemoryError`, the cgroup is never reached, and the trace names
no limit.

```bash
mur run --manifest murmur-cgroup-memory.yaml --task "$PREAMBLE"' The memory cap is 256 MiB. Command:
  python3 -c "b=[]
while True: b.append(bytearray(50*1024*1024))"'
```

**Expected:**

- the process is killed at ~256 MiB (the declared `cgroup_memory_bytes`), not at host exhaustion,
  and on a host with swap active it is killed there rather than pushed out to swap —
  `memory.swap.current` in the scope stays `0`;
- nothing *else* on the host is killed — check `dmesg -T | tail -20` and confirm every `oom-kill:`
  line's `oom_memcg=` names a `murmur-ses_…` scope, and that no unrelated process appears;
- the shell call exits `137` (`128 + SIGKILL`) and the trace names the limit, read as in
  [Reading a session's trace](#reading-the-trace):

```bash
jq -r 'select(.event_type == "shell") | .exit_code' "$D/trace.jsonl"
# expected: 137
jq -r 'select(.resource_limit) | .resource_limit' "$D/trace.jsonl"
# expected: cgroup_memory_bytes
```

- and the kernel's own counters agree, read with
  [`watch_scope`](#what-the-runtime-does-with-the-delegation) while the session runs:

```bash
watch_scope memory.events memory.swap.current
# expected: murmur-ses_… memory.events: … oom_kill <nonzero> …
#           murmur-ses_… memory.swap.current: 0
```

**Attribution note:** the per-process `memory_bytes` (`RLIMIT_AS`) is *not* attributed, ever. An
`RLIMIT_AS` overrun surfaces as `ENOMEM` inside the child's own allocator — the child may die of
`SIGSEGV`, `SIGABRT`, or handle it and carry on — and none of those identify the cause. Only the
cgroup counter is evidence, which is why only the cgroup case is named.

---

## Scenario 4 — CPU hog: the one unambiguous rlimit signal { #scenario-4 }

```bash
time mur run --manifest murmur.yaml --task "$PREAMBLE"' The CPU cap is 5 CPU-seconds. Command: while :; do :; done'
```

**Expected:**

- the subprocess dies after ~5 CPU-seconds (`cpu_seconds: 5`), not after the agent's wall-clock
  deadline;
- the trace names the limit, read as in [Reading a session's trace](#reading-the-trace):

```bash
jq -r 'select(.resource_limit) | .resource_limit' "$D/trace.jsonl"
# expected: cpu_seconds
```

`SIGXCPU` is the one rlimit-triggered signal that maps to exactly one cause, which is why this
attribution is safe to make. The shell event's `exit_code` is `128 + 24 = 152` (or `128 + 9 = 137`
if the process ignored `SIGXCPU` and the kernel followed with `SIGKILL`).

---

## Scenario 5 — disk filler, per-file: `RLIMIT_FSIZE` { #scenario-5 }

```bash
mur run --manifest murmur.yaml --task "$PREAMBLE"' The file size cap is 10 MiB. Command: dd if=/dev/zero of=./big bs=1M count=200'
```

**Expected:**

- `dd` is killed by `SIGXFSZ` at 10 MiB (`max_file_size_bytes: 10485760`), so its shell call exits
  `153` (`128 + SIGXFSZ`);
- the trace names the limit, read as in [Reading a session's trace](#reading-the-trace):

```bash
jq -r 'select(.event_type == "shell") | .exit_code' "$D/trace.jsonl"
# expected: 153
jq -r 'select(.resource_limit) | .resource_limit' "$D/trace.jsonl"
# expected: max_file_size_bytes
```

`dd` is in `shell.allow`, so it runs as its own tool with no bash around it. `File size limit
exceeded` is bash reporting a child killed by `SIGXFSZ`, and appears only when a bash outlives the
killed process.

`SIGXFSZ` is the second and last unambiguous rlimit signal.

---

## Scenario 6 — disk filler, aggregate: the periodic workdir check { #scenario-6 }

`RLIMIT_FSIZE` bounds one file; nothing in it stops a thousand files just under the ceiling. That
is what `workdir_max_bytes` covers.

```bash
mur run --manifest murmur.yaml --task "$PREAMBLE"' The workdir cap is 50 MiB. Command:
  for i in $(seq 1 200); do dd if=/dev/zero of=./fill-$i bs=1M count=9 2>/dev/null; done'
```

**Expected, and note the timing carefully:**

- the breach is caught **within a fraction of a second** of the workdir crossing 50 MiB, and the
  session's final status is decided by one more measurement, so it is never `status: ok` — not
  instantaneously, and never not at all. The workdir can legitimately overshoot the ceiling by
  whatever is written inside one poll (250 ms, longer on a very large tree);
- once latched, every process in the session's cgroup scope is killed, so the filler stops where
  it is rather than at the next spawn boundary, and the next spawn is refused outright;
- the session terminates with `E-RUN-013` naming both numbers:

```
error[E-RUN-013]: work folder, $HOME and $TMPDIR together grew to 57671680 bytes, past the 52428800 byte ceiling (capabilities.resources.workdir_max_bytes)
```

- `logs/bootstrap.log` in the session's
  [records directory](workdir.md#records-directory) carries the same wording from the watcher
  thread, followed by `; measured: ` and the three directories it summed: the work folder,
  `tmp/` and `home/`. `mur trace list --workdir workdir` names that directory.

**Scope note.** The workdir ceiling is enforced by the *periodic check*, on every containment
class including `sealed`; the workdir is not a size-mounted tmpfs. The watcher runs in the parent
process against host paths, before any `pivot_root`, so the
[sealed](sealed-containment-manual-verification.md) composed root does not affect it. Expect the
one-interval detection lag described above.

The check measures the work folder, the
[session's temporary folder](containment.md#temp-folder) and its
[home folder](containment.md#home-folder) together, so files a command writes to `/tmp`,
`$TMPDIR` or `$HOME` count against `workdir_max_bytes` on every tier.

---

## Scenario 7 — fail-closed launch refusal { #scenario-7 }

Verify the Linux refusal is real, and that it is correctly scoped.

**7a — subprocess-capable capsule, no delegation → refuse.** `mur` asks the systemd user session
for its own scope on every launch, so triggering a genuine refusal means making that request
impossible to satisfy, not just removing the drop-in from
[the install section](#install-requirement-systemd-user-cgroup-delegation): make the session D-Bus
bus unreachable for this one invocation, so both the self-acquired scope and the inherited-cgroup
fallback have nothing to work with:

```bash
env -u DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR=/nonexistent-for-this-test \
  mur run --manifest murmur.yaml --task 'echo hello'
```

**Expected:** the launch fails **before any WASM is instantiated** and before any subprocess is
spawned:

```
error[E-RUN-012]: this capsule can spawn subprocesses but no cgroup v2 scope could be created to bound them ({reason}); this host: {cause}; on Linux the runtime refuses to launch rather than run a subprocess tree with no aggregate memory/pids/cpu ceiling — see the cgroup delegation requirement at https://docs.murmur.nexus/reference/resource-limits/#platform-behavior
  hint: {fix}
```

| Placeholder | Holds |
|---|---|
| `{reason}` | What the failed operation was missing, such as the delegated cgroup directory or a controller the runtime needs |
| `{cause}` | The cause found on this host: the `cause:` line of `mur doctor`'s [`Cgroup scope`](cli.md#doctor-cgroup-scope) block, run with the same environment |
| `{fix}` | The fix for that cause: that block's `fix:` text. When the block shows no cause, `{cause}` names the route that looked usable and says the step named in `{reason}` is what failed, and `{fix}` is the fix for the setup, as the [`Cgroup scope`](cli.md#doctor-cgroup-scope) setup table lists |

Confirm no shell subprocess ran at all: the newest session `mur trace list --workdir workdir`
lists is the refused launch, and its [records directory](workdir.md#records-directory) holds no
`trace.jsonl`, so no `shell` event was recorded.

**7b — WASM-only capsule, no delegation → refuse.** Run
[`murmur-wasm-only.yaml`](#the-test-capsule), keeping delegation removed. It has no
`capabilities:` block, but its driver and `murmur/tool-git` run in
[guest worker](../concepts/guest-workers.md) processes, which need the cgroup scope as a shell
command does:

```bash
env -u DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR=/nonexistent-for-this-test \
  mur run --manifest murmur-wasm-only.yaml --task 'echo hello'
```

**Expected:** the launch is refused with the same `E-RUN-012` as 7a, and no model request is
made. If it runs, a guest worker ran with no cgroup scope around it.

Restore the delegation drop-in afterwards.

---

## Scenario 8 — programs a WASM tool runs are bounded too { #scenario-8 }

A program a WASM tool runs through `murmur:process` is spawned through the same path as a
`capabilities.shell.allow` subprocess, so it gets the same rlimits and cgroup scope.

The test capsule lists `murmur/tool-git`, and `git` is in its `shell.allow` because the tool runs
the `git` binary through `murmur:process`. Run a task that calls the tool on a repository large
enough for `status` to run long enough to catch:

```bash
mur run --manifest murmur.yaml --task 'First, with bash, run exactly: git init -q repo && for i in $(seq 1 20000); do : > repo/f$i; done
Then use the git tool, not bash, to show the status of ./repo, and report how many untracked files it lists.'
```

While the tool runs, confirm its `git` process is inside the session's cgroup, with
[`watch_scope`](#what-the-runtime-does-with-the-delegation) started before the run:

```bash
watch_scope cgroup.procs                          # the git process's pid must appear here
grep -E '^Max (open files|processes)' /proc/<pid>/limits
```

**Expected:** `Max open files` shows `64`, the declared `max_open_files`, in both the soft and
hard columns. `Max processes` shows the value `mur` inherited, unchanged: a subprocess in a cgroup scope
gets no `RLIMIT_NPROC`, and `cgroup_pids_max` bounds it instead.

The same spawn also installs the seccomp filter, the Landlock scope and the session's network
namespace; [Programs a WASM tool runs](containment.md#wasm-tool-programs) describes them.

---

## Scenario 9 — macOS: rlimits apply, cgroups do not, and it says so { #scenario-9 }

Run on the macOS development machine, not Linux:

```bash
mur run --manifest murmur.yaml --task 'run this shell command: ulimit -Hn'
```

**Expected:**

- the launch **succeeds** — a missing cgroup is never a launch refusal off Linux, because it is a
  property of the platform rather than a host misconfiguration;
- `ulimit -Hn` reports `64`, so the per-process rlimits are genuinely applied;
- stderr and `logs/bootstrap.log` both carry `W-SEC-010`, stating that no aggregate bound exists
  and that `RLIMIT_NPROC` alone does not stop a fork bomb of distinct short-lived processes.

**Do not run scenario 2 on macOS expecting containment.** It will not be contained, and that is
the documented, permanent gap `W-SEC-010` exists to state — see
[Security Warnings](diagnostics.md#w-sec-010).

---

## Recording the result

When this procedure has actually been run, record — here, in this file — the host (distro, kernel
version, systemd version), the date, and per scenario: what happened, the exact `resource_limit`
string the trace carried, and whether the host stayed responsive. Until that edit lands, every
claim on this page is a design intent, not a verified result, and the "not yet verified" framing
in [Security Warnings](diagnostics.md) stands as written.

Scenarios 1, 2, 3, 5 and 6 are also driven automatically by the maintainer conformance procedure
described in [Security Warnings](diagnostics.md#w-sec-005), where resource exhaustion is
reported as **its own category** — denial of service — and is never merged into the escape
findings. That is not a substitute for running them here: it grades each scenario from a single
automated signal, while the scenarios above also ask a person to watch the host stay responsive and
to read `dmesg`, `pids.events` and `memory.events` directly.

The maintainer's release tooling runs scenarios 0 to 8 as one script,
`/space/_murmur/release-tools/limits.sh`, which lives outside this repository.
