# Containment

A containment class bounds what a capsule's subprocesses — shell commands, plan shell steps and
the programs WASM tools run — reach on the host, through kernel mechanisms the host has to provide. It does not
bound what a WASM artifact does inside the workdir — [What bounds a WASM
artifact](#artifact-boundary) names the grant that does. This page covers the
enforcement tier each host resolves to, the containment class a capsule can require of it, the
fixed grants a contained capsule receives, and how each claim is checked.
[`mur doctor --programs`](cli.md#doctor-programs) starts programs inside the sandbox a capsule
would get on this host and reports what it cannot run, with the grant that would lift each refusal.
[What a contained capsule cannot do](capsule-limits.md) lists every limit a `scoped` or `sealed`
capsule's commands run into, each with the grant that lifts it and the command that shows it.

---

!!! warning "Kernel enforcement is Linux-only, and that is permanent"
    Landlock, seccomp and cgroups are Linux kernel primitives with no equivalent elsewhere, so
    every containment claim a *kernel* backs requires Linux with kernel ≥5.13. macOS and Windows
    sit permanently on the Environment-only tier.
    [Subprocess enforcement tiers](#subprocess-enforcement-tiers) is the single statement of
    what each platform gets.

## Subprocess enforcement tiers

`W-SEC-001`, `W-SEC-002`, `W-SEC-003` and `W-SEC-005` all stem from one mechanism: at capsule
launch the runtime probes the host and resolves an enforcement tier for the capsule's subprocesses:
the binaries declared under `capabilities.shell.allow`, whether a shell command or a
[WASM tool](#wasm-tool-programs) starts them. The probe is a live capability test — a Landlock
ruleset really constructed, a namespace really created in a forked child — never a kernel version
string.

The reading is taken once per capsule run. A process that runs several capsules in turn — `mur
eval`, which runs one per dataset case — reads the host again for each, so a host you fix between
cases takes effect without restarting.

The probe sets the ceiling. A capsule then runs on the strongest tier that is both within that
ceiling and no stronger than its declared [containment class](#field-containment): the Sealed tier
is applied only to a capsule that declares `capabilities.containment: sealed`, and every other
capsule on a sealed-capable host runs on Full.

| Tier | Host | `mechanism:` | Filesystem | Exec | Network |
|---|---|---|---|---|---|
| Sealed | Linux, kernel ≥5.13, where the namespace probe builds the composed root ([how the host is probed](#telling-host-conditions-apart)) | `mountns+pivot_root+landlock+seccomp` | kernel-enforced, inside a composed root | kernel-enforced | kernel-enforced |
| Full | Linux, kernel ≥5.13 (Landlock available) | `landlock+seccomp` | kernel-enforced | kernel-enforced | kernel-enforced |
| Seccomp-only | Linux, kernel <5.13 (no Landlock) | `seccomp-only` | **not** enforced | **not** enforced¹ | kernel-enforced |
| Environment-only | macOS, Windows, any non-Linux host | `none` | **not** enforced | **not** enforced | **not** enforced |
| Unconfined | Any host, when the operator [runs the capsule unconfined](#unconfined) | `unconfined` | none: the operator's own access | none | none |

¹ Exec is a Landlock right, so a host without Landlock has no kernel-level exec mediation at all.
Treat `capabilities.shell.allow` as advisory on a host below kernel 5.13.

The `mechanism:` column is what `mur run --explain-scope` prints for a session on that tier, and
`--explain-scope --json` carries it as `enforcement_tier`. It names the tier the session's
commands run on, which [Declared class and host tier](#declared-class-and-host-tier) gives for every
declared class. The tier confines three of the routes a capsule runs code on; the
[`Routes` block](#routes) says which routes this capsule has and what holds each.

### Routes and what holds each { #routes }

`mur run --explain-scope` prints a `Routes` block after `Containment`, and `mur doctor` prints the
same block for the project's declared floor. `--explain-scope --json` and
`session_start.effective_grants` carry it as `routes`: seven rows, always in this order and always
present.

| `route` | Present when | `under_class` | What holds it when not under the class |
|---|---|---|---|
| `shell` | `capabilities.shell.allow` is non-empty | `true` | — |
| `plan-shell-steps` | `capabilities.plan.submit` is `true` and `capabilities.shell.allow` is non-empty | `true` | — |
| `wasm-tools` | any `runtime: tool` entry, or `capabilities.install.tool` is non-empty | `true` | — (the `tools` [guest worker](../concepts/guest-workers.md) runs under the class) |
| `drivers` | any `runtime: driver` entry | `true` | — (the `driver` guest worker runs under the class) |
| `hooks` | any `runtime: hook` entry | `true` | — (the `hooks` guest worker runs under the class) |
| `process-harness` | `inference.transport: process` | `true` | — (under the class, like a shell command — see [The process harness](#process-harness)) |
| `harness-tools` | `inference.transport: process` | `true` | — (the harness runs its own tools under the same class) |

Each row has these keys:

| Key | Type | Value |
|---|---|---|
| `route` | string | The route's name, from the table above |
| `present` | boolean | Whether this capsule has the route |
| `under_class` | boolean | Whether the session's class covers the route |
| `mechanism` | string | The `enforcement_tier` wire name when `under_class` is `true`; `host-process` when it is `false` |
| `note` | string or `null` | What an uncovered route runs under, the last column above; `null` when `under_class` is `true`, except on the Unconfined tier |
| `artifacts` | array of strings | The tool, driver or hook entries on the route, in manifest order; `[]` for a route no artifact names |

On the [Unconfined tier](#unconfined) the `shell`, `plan-shell-steps`, `process-harness` and
`harness-tools`
rows read `under_class: true` and `mechanism: unconfined`, with the note
`Runs as the operator, with their HOME, whole environment, filesystem, network and sudo; nothing
holds it.` The `wasm-tools`, `drivers` and `hooks` rows read `mechanism: unconfined` with no note,
and the two harness rows are unchanged.

```text
Routes
  shell commands    present  landlock+seccomp
  plan shell steps  absent   landlock+seccomp
  WASM tools        present  landlock+seccomp (local/fs-tool)
  drivers           present  landlock+seccomp (local/murmur-driver-anthropic)
  hooks             absent   landlock+seccomp
  process harness   absent   landlock+seccomp
  harness tools     absent   landlock+seccomp
```

On a `transport: process` capsule both harness rows read `present` and are under the class; a
`Process harness` block follows, naming the driver, the harness binary and each need — see
[The process harness](#process-harness).

A capsule whose declared floor is `scoped` or `sealed` and which has a present route outside the
class gets one [`W-SEC-034`](diagnostics.md#w-sec-034) naming every such route, at launch and from
`mur doctor`. Nothing is refused. `W-SEC-034` never names the `process-harness` or `harness-tools`
route: both run under the class.

### The process harness { #process-harness }

A `transport: process` capsule's harness — and every tool the harness runs on its own — runs under
the capsule's containment class, through the same enforcement path as a shell command. On `scoped`
it is in the session's network and PID namespaces behind the egress proxy,
under seccomp, Landlock, the session cgroup and its limits, and the session rlimits; on `sealed` it
additionally runs inside the composed root. A driver that turns the harness's built-in tools back
on, or names a different binary or argument list, gets nothing more than the class allows.

What the harness needs beyond what every command gets is declared by its process driver, in
`description.harness-needs` (see [`murmur:driver`](wit-interfaces.md#process-harness-needs)), and is
granted only where the capsule manifest also allows it:

| The driver declares | Granted where | Becomes |
|---|---|---|
| A path need (a directory and `read`/`read-write`) | [`capabilities.harness.paths`](manifest.md#capabilities-harness) names that directory or an ancestor, with access at least the need's | One Landlock rule without `Execute`, and a bind at the path's own location on `sealed` — exactly an operator [`host_paths`](config.md) entry's treatment |
| A host need | `capabilities.network.allow` admits it | Reached through the egress proxy, as every command reaches the network |
| An environment variable | `capabilities.env.allow` names it | Delivered to the harness's environment |

What is granted is the driver's path at the driver's access, never the wider manifest entry, and a
harness grant reaches the harness **and whatever the harness runs** — not a shell command, whose
Landlock domain does not change. A path need is checked on this host on an operator `host_paths`
entry's terms: it is refused when it resolves to a system path, is read-write over murmur's own
home `~/.murmur`, or lies inside the work folder, and when a symlink on its way leads outside the
`capabilities.harness.paths` entry that allows it.

The harness binary itself is granted as an executable exactly like a `capabilities.shell.allow`
binary — its file and `DT_NEEDED` closure:

| The harness binary is | Also granted |
|---|---|
| An ELF executable | Nothing more |
| A `#!` script | The interpreter its first line names |
| A `#!/usr/bin/env <name>` script | `env` and `<name>`, resolved on the `PATH` |

Every other program the harness starts — `git`, a search tool, a language runtime, a second script a
wrapper `exec`s — runs only if [`capabilities.shell.allow`](manifest.md#field-capabilities) names
it, exactly as for a shell command; a wrapper script that `exec`s the real harness by path needs
that path allowed, or the real harness as the binary. A need the manifest does not allow refuses
the launch with [`E-CAP-021`](diagnostics.md#e-cap-021); a path allowed but absent on this host is
reported `missing` and the launch continues.

`mur run --explain-scope` prints a `Process harness` block — the driver, the binary and its
interpreter, and each path, host and environment need with its status and the manifest entry that
allows it — and `--explain-scope --json` and `session_start.effective_grants` carry it as the
`harness` key, `null` on a capsule whose transport is not `process`. `harness_start` in the trace
records the tier the harness ran under.

**A V8 or JSC harness** — Claude Code, or any Node- or browser-engine-based CLI — maps a large
virtual address range at startup. The per-command `RLIMIT_AS` the session's
[`capabilities.resources.memory_bytes`](manifest.md#field-capabilities) sets applies to the harness
too, so a capsule running such a harness must set a `memory_bytes` a turn fits in, or the harness
fails as it starts.

`mur doctor`'s own version and login probes run **outside** the class: they run outside any session,
before one is staged, so they are not spawned under its enforcement. The harness a real `mur run`
spawns is under the class; doctor only predicts whether it would start.

### Whether the launch gets its cgroup scope { #cgroup-scope }

A capsule that can run a subprocess is given a delegated cgroup v2 scope at launch, and on
Linux is refused with [`E-RUN-012`](resource-limits.md#platform-behavior) when it cannot get one. The
`cgroup scope:` line of the `Containment` block, and `cgroup_scope` under `--json` and in
`session_start.effective_grants`, report that answer:

| `status` | Meaning | `errno` | `reason` |
|---|---|---|---|
| `delegated` | A child cgroup was created under the delegated base: at launch the session's scope, under `--explain-scope` and `mur doctor` a throwaway one removed again | absent | absent |
| `unavailable` | No child cgroup could be created, so a launch of this capsule is refused with `E-RUN-012` | the failing call's errno by name, such as `EROFS`; absent when no call left one | the reason text `E-RUN-012` prints on the same host |
| `not-required` | No scope is created: the capsule declares no way to run a subprocess, the session runs [unconfined](#unconfined) and `capabilities.resources` declares no `cgroup_*` field, or the host is not Linux | absent | which of the three |
| `not-probed` | Nobody asked | absent | absent |

`--explain-scope` answers by doing what a launch does — resolving the delegated base, then creating
and removing a child cgroup. A
launch records only `delegated` or `not-required`, because a refused launch writes no
`session_start`. `unavailable` changes neither `achieved_containment` nor `floor_met`; the text
report closes with the line saying `mur run` would refuse to launch with `E-RUN-012`.

`mur doctor` prints a `Cgroup scope` block with the host's answer for every project, and fails the
check — no `All checks passed.`, a `Fix:` line and exit status `1` — when the capsule can run a
subprocess (`capabilities.shell.allow`, `capabilities.spawn.allow`, or any WASM tool, driver or
hook, which runs in a [guest worker](../concepts/guest-workers.md) process) and the answer is
`unavailable`.

A launch with guest workers also creates a guest-worker cgroup beside the session's scope before
the first worker starts, carrying the same `memory.max`, `memory.swap.max`, `pids.max` and
`cpu.max`. A host that cannot create it refuses the launch with `E-RUN-012` naming its path.
`cgroup_scope` reports the session's scope only. Which processes each cgroup holds is in
[What the cgroup limits bound](resource-limits.md#cgroup-placement).

**What the Full tier grants.** The Landlock scope grants the capsule workdir a near-full access set
**and** a narrow, *derived* read+execute grant for exactly the `shell.allow` binaries, their ELF
interpreter (dynamic loader), and the transitive closure of their shared libraries — so an
allowlisted program can exec and dynamic-link `/usr/bin/bash` and its libraries while no directory
but a [host path](#host-paths) is granted wholesale, and the only writable paths outside the workdir
are `/dev/null` (see [the fixed capsule device set](#capsule-device-set)), the
[session's temporary folder](#temp-folder), its [home folder](#home-folder) and any `read-write`
host path. An allowlisted CPython or Perl interpreter also gets
read-only grants on the directories it reports on its own import path (see
[Derived interpreter runtimes](#derived-interpreter-runtime)), and a capsule that declares
`capabilities.network.allow` gets a read-only grant on the host's TLS trust store (see
[The trust store for commands that reach the network](#trust-store)). For any other path-based
interpreter, a capsule may name the host directories it needs via
`capabilities.shell.interpreter_runtime`, which grants exactly the directories named, each with an
explicit per-directory `list_dir` flag (see [`W-SEC-009`](diagnostics.md#w-sec-009)). The workdir
grant is *not* the full Landlock right-set: character-device (`MakeChar`), block-device
(`MakeBlock`) and unix-socket (`MakeSock`) creation are withheld, so a capsule cannot create a raw
disk device node inside its own workdir and read the host filesystem through it — and, unless the
manifest declares [`capabilities.filesystem.workdir_exec: true`](#field-workdir-exec), the workdir
grant also withholds `Execute`, so nothing the capsule writes into its own workdir can be run under
any name. That withholding *is* the exec column above: `capabilities.shell.allow` is enforced by
granting `Execute` on exactly the allowlisted binaries' own paths and nowhere the capsule can write.
The workdir grant does carry `Refer` and `Truncate`, so files move between its folders and the
capsule can truncate its own files, on a kernel whose [Landlock ABI](#landlock-abi) has them.

**What kernel-enforced filesystem scope covers, and what it does not.** Landlock mediates the
operations that touch a file — `open`, `read`, `write`, `execve` — not path resolution. A `stat`,
`access` or `readlink` on a path the capsule was never granted still succeeds and still reports that
file's metadata; only opening its contents is refused. The boundary is on reading and writing, not
on learning that a path exists.

**What every Linux tier grants.** Independently of Landlock, seccomp refuses `socket(AF_UNIX, ...)`
outright unless the manifest declares
[`capabilities.network.unix_sockets: true`](manifest.md#field-capabilities), and always
refuses `AF_NETLINK`/`AF_PACKET`, so a capsule cannot reach a host daemon socket such as
`/var/run/docker.sock` (see [W-SEC-005](diagnostics.md#w-sec-005)). Also independently of Landlock,
the forked shell child drops its entire capability bounding set, clears its
permitted/effective/inheritable sets, and sets `no_new_privs` before `execve`, so a root-operated
`mur run` does not hand the subprocess `CAP_MKNOD` (or `CAP_DAC_OVERRIDE`, or anything else) in the
first place.

Filesystem *and exec* scoping both use Landlock; network scoping uses the session's network
namespace plus an egress proxy; socket-family denial uses seccomp argument matching. Underneath all
of them, the seccomp filter's default action is itself a deny — see
[Default-deny syscall allowlist](#default-deny-syscall-allowlist) — so a syscall named by none of
the mechanisms above is refused outright rather than falling through to an implicit allow.

**One network namespace per session.** Every shell call and every `capabilities.shell.allow`
binary a session runs shares that session's one network namespace:

- `lo` is its only interface, and the egress proxy is its only way off the host.
- A server one shell call starts on `127.0.0.1` answers the session's later calls, whether it was
  backgrounded with `&` or demoted after
  [`lifecycle.shell_grace_secs`](manifest.md#field-lifecycle).
- Nothing outside the session reaches it: not the host, not a second `mur run` of the same capsule,
  not a delegated child or another formation member, each of which has a namespace of its own.
- A plan's shell steps run in the namespace of the session that submitted the plan.
- When the session ends, every process it started is killed, backgrounded servers included, and
  the namespace goes with them.

Environment-only enforcement still sets `HOME` to the session's
[home folder](#home-folder) and strips credential-shaped
environment variables before the subprocess spawns (see
[Lock down a capsule's capabilities](../how-to/lock-down-capsule.md#step-2-manage-the-subprocess-environment)),
but nothing prevents the subprocess from reading files outside the workdir, executing an
unlisted binary, or connecting to a host outside `capabilities.network.allow`.

These are kernel behaviours, so the only check that means anything is a run on a real host. The
harness and the procedures that do that are listed under [Verification](#verification).

### Where the user namespace comes from { #userns-grant }

The Sealed tier and the capsule network namespace both need an unprivileged user namespace, and on
an AppArmor host something has to permit one. `mur run --explain-scope` prints which permission is
in effect on the line below `mechanism:`, and `--explain-scope --json` carries the same value as
`userns_grant`:

```text
Containment
  declared:  sealed
  achieved:  sealed
  host can back: sealed
  floor met: yes
  mechanism: mountns+pivot_root+landlock+seccomp
  userns grant: profile_confining
  landlock ABI: 3
  cgroup scope: delegated
```

| `userns grant:` | What permits the namespace | Scope of the permission |
|---|---|---|
| `apparmor_absent` | AppArmor is not enabled on this host | nothing was ever restricted; no profile is needed |
| `profile_confining` | the shipped `mur-sealed` AppArmor profile is confining this binary | `mur` alone — the configuration murmur ships |
| `restriction_disabled_host_wide` | `kernel.apparmor_restrict_unprivileged_userns` is `0` | every program on the machine; reported as [`W-SEC-013`](diagnostics.md#w-sec-013) |
| `withheld` | nothing murmur ships: the restriction is on and no `mur-sealed` profile confines `mur` | Nothing is refused for this reading. The network namespace, the private `/tmp` and `sealed` are each decided by creating the namespaces, so a capsule is refused with [`E-CAP-005`](diagnostics.md#e-cap-005) or [`E-CAP-003`](diagnostics.md#e-cap-003) only when a creation fails; see [Telling host conditions apart](#telling-host-conditions-apart) |

The line is `n/a` off Linux, where AppArmor does not exist. The same value is written to
`session_start.userns_grant` in
[`trace.jsonl`](observability-schemas.md#session-trace-tracejsonl), so a finished session's record
distinguishes a `sealed` result obtained through the shipped profile from one obtained on a host
whose unprivileged-userns hardening was switched off.

Under `withheld` with `mur` unconfined, `mur doctor`, `E-CAP-005` and `E-CAP-003` read the
profiles the kernel has loaded and the path `mur` runs from, and name one case: no profile loaded,
binary path not profiled (including a symlink that resolves to an unprofiled file), or a loaded
profile that does not attach. Each case names its own command; [Install mur by hand](../how-to/install-mur-by-hand.md)
lists the paths the shipped profiles name.

A checkout build runs as `./target/debug/mur` or `./target/release/mur`, which no shipped profile
attaches to. `sudo scripts/install-dev-apparmor.sh` generates and loads a profile for exactly those
two paths, so building from source needs no host-wide sysctl.

### Which Landlock ABI the ruleset is built at { #landlock-abi }

On the Sealed and Full tiers the runtime builds the capsule's ruleset at the kernel's Landlock ABI,
capped at v3. Two of the workdir's rights depend on it:

| Ruleset ABI | Kernel | Moving or hard-linking a file between two workdir folders | `truncate(2)` on a host file outside the workdir |
|---|---|---|---|
| 1 | Linux 5.13–5.18 | fails with `EXDEV` (`Invalid cross-device link`) | not mediated: succeeds wherever the capsule's user may write |
| 2 | Linux 5.19–6.1 | permitted (`Refer`) | not mediated |
| 3 | Linux 6.2 and later | permitted (`Refer`) | refused (`Truncate`) |

At ABI 1, tools that fall back to copy-and-delete (`mv`, `pip`, `git`) still work, and `uv` and
other tools that rename atomically between folders fail. Nothing moves or links across the
workdir boundary at any ABI.

`mur run --explain-scope` prints the ABI on the `landlock ABI:` line below `userns grant:`, and
`--explain-scope --json` and `session_start.effective_grants` in
[`trace.jsonl`](observability-schemas.md#session-trace-tracejsonl) carry it as `landlock_abi`. The
value is `n/a`, or `null` in JSON, when no Landlock domain is installed. `mur doctor` prints the
kernel's ABI and the ruleset ABI in its `Landlock` block, and says what this host loses below ABI 3:

```text
Landlock
  kernel ABI: 8
  ruleset ABI: 3 (the kernel's, capped at 3)
```

---

## Telling host conditions apart { #telling-host-conditions-apart }

Whether a capsule gets its network namespace, a mapped `/tmp` and `sealed` is decided by one
namespace probe, taken once per capsule run. It creates, in short-lived child processes, exactly
the namespaces a session needs, in the order a session needs them:

| Attempt | What the child does | Decides |
|---|---|---|
| Network | `unshare(CLONE_NEWUSER \| CLONE_NEWNET \| CLONE_NEWPID)`, the identity `uid_map`/`gid_map`, the PID namespace's first process forked, `lo` up, the local default route, the namespace's sockets, the hand-off to the runtime | [`E-CAP-005`](diagnostics.md#e-cap-005) for a capsule that can spawn a subprocess |
| Mount | Joins that network namespace as every command does, then `unshare(CLONE_NEWNS)`, `/` made `MS_REC\|MS_PRIVATE`, a bind over `/tmp` | Whether a literal `/tmp` is mapped by a mount namespace ([temporary folder](#temp-folder)) |
| Sealed root | Joins that network namespace, then `unshare(CLONE_NEWUSER \| CLONE_NEWNS)` nested inside it, the identity maps, `/` made `MS_REC\|MS_PRIVATE`, a `tmpfs`, `pivot_root(2)`, the old root detached | The Sealed tier, and [`E-CAP-003`](diagnostics.md#e-cap-003) for a `sealed` capsule |
| Private proc | Joins that network namespace and its PID namespace, forks into it as every command does, then `unshare(CLONE_NEWNS)`, `/` made `MS_REC\|MS_PRIVATE`, and `proc` mounted over `/proc` | Whether commands see [their own `/proc`](#capsule-proc) |

Each attempt is created, refused at a named call with its `errno`, or not attempted because the
network namespace it nests in could not be created. A refused network attempt therefore leaves
`/tmp` unmapped and the host at most on `landlock+seccomp`.

AppArmor's `kernel.apparmor_restrict_unprivileged_userns` and the profile confining `mur` are read
with the attempts and only word a refusal: **the setting is never the reason for a refusal.** A
refusal ends with the readings line, `Host readings: kernel.apparmor_restrict_unprivileged_userns=<0|1>;
AppArmor profile confining mur: <profile>.`, and `mur doctor` prints one line per attempt in its
`AppArmor / user namespaces` block. Inside a container whose profile permits the namespaces, with
the setting reading `1`:

```text
AppArmor / user namespaces
  this binary:  /usr/local/bin/mur
  profile attached: docker-default
    Some other profile confines this binary. It is not the profile mur ships and grants nothing mur asked for; it may also be narrower than unconfined.
    The grant below reads withheld, and the namespaces below were created regardless: the reading explains a refusal when an attempt fails, and caused none here.
  userns grant: withheld
    the restriction is on and no mur-sealed AppArmor profile is confining this binary, so nothing murmur ships grants it a user namespace
  network namespace: created (a real probe created one; the readings above explain a refusal, they never cause one)
  mount namespace: created (a private mount namespace inside the session's user namespace was created, so /tmp can be mapped)
  sealed root: created (a nested user+mount namespace inside the session's was created and pivot_root(2) entered a composed root, so sealed can be backed)
  private proc: created (a process in the session's PID namespace mounted its own procfs over /proc, so commands see only the session's processes)
```

A refused attempt reads `refused — <call> failed with <ERRNO>`, and an attempt after a refused
network namespace reads `not attempted (no network namespace to create it in)`. The failed call,
its `errno` and the readings identify the host condition:

| Host condition | Network | Mount, sealed root | Readings line | Outcome and remedy |
|---|---|---|---|---|
| Bare Ubuntu, setting `1`, `mur` unconfined | refused at `writing uid_map/gid_map`, `EPERM` | not attempted | `=1; … unconfined` | `E-CAP-005`; `sealed` refused with the `mur-sealed` profile sentence. Load the `mur-sealed` profile |
| `mur-sealed` loaded | created | created | `=1; … mur-sealed` | Nothing refused |
| A container whose profile and seccomp policy permit the namespace | created | created | `=1; … <container profile>` | Nothing refused |
| A container profile that denies `mount` | created | refused at `making / MS_REC\|MS_PRIVATE` | `=1; … <container profile>` | `/tmp` not mapped; `sealed` refused as `mount(2)` refused. Run the container with a profile that permits `mount` |
| A container runtime that refuses `unshare` | refused at `unshare(CLONE_NEWUSER \| CLONE_NEWNET)`, `EPERM` | not attempted | names the container profile | `E-CAP-005`; `sealed` refused as the namespace refused. The container runtime's seccomp profile refuses `unshare(CLONE_NEWUSER)` and `setns`: run the container with a profile that permits `unshare` with `CLONE_NEWUSER`, `CLONE_NEWNET` and `CLONE_NEWPID`, and `setns` of a user, network and PID namespace (Docker `--security-opt seccomp=<file>`, Kubernetes `seccompProfile: Localhost`), or create the namespace outside the container |
| A seccomp profile that permits `unshare` but not `CLONE_NEWPID` | refused at `unshare(CLONE_NEWUSER \| CLONE_NEWNET \| CLONE_NEWPID)`, `EPERM` | not attempted | names the container profile | `E-CAP-005`: no command runs without the session's PID namespace. Permit `CLONE_NEWPID` in the profile |
| A container runtime that overmounts parts of `/proc` | created | mount and sealed root created; private proc refused at `mounting proc over /proc`, `EPERM` | names the container profile | Nothing refused. Commands see the host's `/proc`, and on `scoped` and `sealed` every open beneath it is refused; see [A capsule's own `/proc`](#capsule-proc) |
| `user.max_user_namespaces=0` | refused at `unshare(…)`, `ENOSPC` | not attempted | any | `E-CAP-005`; `sealed` refused as unsupported by the kernel. Raise `user.max_user_namespaces` |
| `mur` running inside a `chroot` | refused at `unshare(…)`, `EPERM` | not attempted | any | `E-CAP-005`. The kernel refuses a user namespace to a chrooted process; run `mur` outside the `chroot` |

## Containment class { #field-containment }

A containment class is a floor requirement — "don't launch me unless the host can actually enforce
at least this much" — as opposed to a capability grant like `network.allow` or `shell.allow`, which
describe *what* is allowed once a session is running. Three classes can be declared, weakest to
strongest, above the operator's own `unconfined` stance:

| Class | Meaning |
|---|---|
| `unconfined` | No containment: the capsule's commands run as the operator. Chosen only by the operator, never declared — see [Running unconfined](#unconfined). |
| `advisory` | No kernel-level enforcement required. Every host satisfies this, including macOS and older Linux. |
| `scoped` | Landlock filesystem mediation + seccomp syscall filtering over the host filesystem. Requires Linux 5.13+ with a usable Landlock ABI. |
| `sealed` | Mount-namespace isolation onto a composed root, with Landlock and seccomp still applied inside it. Everything outside that root is *absent*, not merely denied. Requires Linux 5.13+ with a usable Landlock ABI and unprivileged user namespaces the process can mount inside: inside a container that needs a seccomp profile permitting `unshare` with `CLONE_NEWUSER` and `CLONE_NEWPID`, `setns` (including of a PID namespace), `mount`, `umount2` and `pivot_root`, which the container runtime's default profile refuses, and on a host where AppArmor's `restrict_unprivileged_userns` is active the `mur-sealed` profile shipped with `mur` must be loaded. |

`advisory` is user-level trust. What a capsule's shell can write, including the compiled WASM
artifacts in [`~/.murmur/compiled/`](config.md#murmur-home-permissions) that every later launch
loads and the [host facts](#host-facts) in `~/.murmur/host_facts/` that every later launch grants
from, depends on the [tier](#subprocess-enforcement-tiers) the host achieves:

| Tier | The shell can write | `~/.murmur/compiled/` and `~/.murmur/host_facts/` |
|---|---|---|
| Seccomp-only, Environment-only | Anything you can | Writable. A later `scoped` or `sealed` launch loads the compiled artifacts and grants the paths the host facts the shell wrote there name. The checksum stored beside each compiled artifact and the file stamps in each host facts entry detect damage and are no defence against code running as you |
| Full, Sealed | Its workdir only | Writable only when `~/.murmur` lies inside the workdir. `mur` then neither reads nor writes either directory for that launch, but a later launch from another workdir uses what the shell wrote there |

!!! note "`/proc` inside a composed root"

    A `sealed` command runs in the session's PID namespace, and the composed root's `/proc` is a
    bind of the private `procfs` the command mounted: it lists only the session's own processes and
    the kernel's world-readable files, and no host process appears in it. Where the host cannot
    mount a private `procfs`, `/proc` is a bind of the host's instead and Landlock refuses every
    open beneath it; `stat(2)` on `/proc/<pid>` then still shows that a host process exists, its
    owner and its start time. [A capsule's own `/proc`](#capsule-proc) says which applies and how
    to tell.

**Declaring a floor.** Three independent sources can each declare a minimum class, and they combine
by taking the **strongest** requested — never the weakest:

1. `capabilities.containment` in `murmur.yaml` (this field)
2. `containment` in `.murmur/config.yaml`, global or project scope (see [Configuration files](config.md#configuration-files); note this key uses strongest-wins merging, not the usual project-wins rule)
3. `mur run --containment <advisory|scoped|sealed>` on the command line

Any source left undeclared contributes nothing; if all three are undeclared, the effective floor is
`advisory`. A CLI flag or workspace default can only *raise* the floor a manifest already set —
never lower it.

**Achieved class.** The achieved class is the class of the tier the session's commands run on.
`mur run` probes the kernel directly (never by trusting the manifest) for the strongest tier the
host can back, and the session runs on that tier capped by its declared floor:

* a Landlock-capable Linux 5.13+ host backs the Full tier, `scoped`;
* a host that also completes the whole composed-root construction — verified by really doing it in
  a forked child, not by reading a version string — backs the Sealed tier, `sealed`, which only a
  capsule declaring `sealed` runs on;
* every other host (older Linux without Landlock, or macOS) backs `advisory`.

Granting a `scoped` capsule access to host paths outside the workdir via
`capabilities.shell.interpreter_runtime` never changes the achieved class.

### Declared class and host tier { #declared-class-and-host-tier }

Each cell gives the tier the session's commands run on, by its `mechanism:` name, and the class
`achieved:` reports:

| Declared | Sealed host | Full host | Seccomp-only host | Environment-only host |
|---|---|---|---|---|
| `advisory` | `landlock+seccomp`, `scoped` | `landlock+seccomp`, `scoped` | `seccomp-only`, `advisory` | `none`, `advisory` |
| `scoped` | `landlock+seccomp`, `scoped` | `landlock+seccomp`, `scoped` | refused, `E-CAP-003` | refused, `E-CAP-003` |
| `sealed` | `mountns+pivot_root+landlock+seccomp`, `sealed` | refused, `E-CAP-003` | refused, `E-CAP-003` | refused, `E-CAP-003` |

`capabilities.filesystem.workdir_exec: true` and a runtime directory inside the work folder each
cap the reported class at `advisory` without changing the tier. What the host could provide to a
capsule declaring `sealed` is reported separately, as `host can back:` under `achieved:` and
`host_containment` in `--explain-scope --json` and `session_start.effective_grants`.

**One manifest property does lower it, and only lower it.**
`capabilities.filesystem.workdir_exec: true` caps the achieved class at `advisory` on every host,
including a `sealed`-capable one. `mechanism:` in `--explain-scope` still names the tier the
commands run on, and `host can back:` still names what the machine can do. It is the capsule giving
up the claim
`scoped` makes: with an executable workdir, `shell.allow` is no longer something the kernel can hold
the capsule to. Nothing in a manifest can ever *raise* an achieved class. See
[Executable workdirs](#field-workdir-exec).

**So does a runtime directory inside the work folder.** When `~/.murmur/sessions` lies inside the
work folder the capsule's commands write, they can change the task, `MURMUR.md`, plans and installed
tools in its [runtime directory](workdir.md#runtime-directory), and the achieved class is capped at
`advisory` the same way. A `scoped` or `sealed` floor is refused with
[`E-CAP-003`](diagnostics.md#e-cap-003); below it the launch prints
[`W-SEC-033`](diagnostics.md#w-sec-033).

**A weaker declaration is never silently upgraded.** On a `sealed`-capable host, a capsule
declaring `scoped` (or `advisory`, or nothing) runs with `scoped`'s mechanism — Landlock and seccomp
over the host filesystem, no composed root — and reports `achieved: scoped` and
`mechanism: landlock+seccomp`. Installing a composed root anyway would delete the host paths its
`interpreter_runtime` grants legitimately name, weakening the capsule rather than strengthening it.
`host can back: sealed` is the only line that names what the host could have provided.

**What the `sealed` probe performs.** The probe child rehearses the composed root's construction
end to end, in its own throwaway namespace, and reports the stage that failed:

| Stage | A refusal reports |
|---|---|
| `unshare(CLONE_NEWUSER \| CLONE_NEWNS)` | The namespace could not be created — the container case: the container runtime's seccomp profile refuses `unshare(CLONE_NEWUSER)` |
| Identity `uid_map`/`gid_map` writes | The namespace exists and cannot be owned — an id-mapping policy problem, not a missing capability |
| `mount(MS_REC \| MS_PRIVATE)` on `/`, then a `tmpfs` over a root base candidate | `mount(2)` inside the namespace was refused — what a confinement that permits `userns_create` and then denies `CAP_SYS_ADMIN` looks like, or, inside a container, a seccomp profile that refuses `mount`, `umount2` and `pivot_root` |
| The parking directory, `chdir`, `pivot_root(2)`, `chdir("/")`, `umount2(MNT_DETACH)` | `pivot_root(2)` was refused. `mount(2)` working while the pivot does not is a policy that grants one and not the other: an AppArmor profile missing its `pivot_root,` rule, or a container runtime whose seccomp profile refuses `pivot_root` whatever capabilities the container holds |

The rehearsal runs in the child's own namespace with mount propagation made private first, so
nothing it does reaches the host's mount table.

The last row is why the rehearsal goes all the way through the pivot: a host that mounts and
refuses `pivot_root(2)` is refused at launch, rather than at the first subprocess with
`E-RUN-014` once an inference call has already been paid for.

**Refusal.** A host whose achieved class is weaker than the effective declared floor refuses the
launch with [`E-CAP-003`](diagnostics.md#e-cap-003), before any registry pull, artifact compile, or
workdir creation. The refusal names the specific missing mechanism — the AppArmor profile, a
container runtime's seccomp profile, a refused `pivot_root(2)`, a kernel without user namespaces —
and the command that fixes it.

A manifest that never declares `capabilities.containment` is never gated by this check — the
effective floor resolves to `advisory`, which every host satisfies.

### Provider tools { #provider-tools }

A capsule that declares a tool whose artifact carries a
[`provider_tool:` block](manifest.md#provider-tool) — a computer tool — must run `sealed`. The
requirement is decided against the effective declared floor, which it never raises:

| Effective declared floor | Result |
|---|---|
| `advisory` or `scoped` | Refused with [`E-CAP-003`](diagnostics.md#e-cap-003) before the session directory exists and before any driver call, naming every such tool and its kind, and the floor |
| `sealed`, on a host that backs it | Runs |
| `sealed`, on a host that cannot back it | The usual `E-CAP-003` refusal, with a `required by:` line for each such tool |

A computer tool therefore runs on Linux only. A `sealed` capsule whose subprocess tree cannot get
its own network namespace is refused with [`E-CAP-005`](diagnostics.md#e-cap-005), which carries
the same `required by:` lines. A `pull-artifact` of such a tool into a session below `sealed` is
refused, with nothing installed.

---

## Running unconfined { #unconfined }

An operator can run their own capsule on the host the way a local coding agent runs: as
themselves, with their home folder, their environment and `sudo`.

| Chosen by | Scope |
|---|---|
| `mur run --unconfined` | This launch |
| `containment: unconfined` in `~/.murmur/config.yaml` | Every launch the operator makes, unless it passes `--containment <class>` |

Nothing else chooses it:

| Source | Result |
|---|---|
| `capabilities.containment: unconfined` in a manifest, a capsule artifact's included | Refused at parse with `E-MAN-003` |
| `containment: unconfined` in `.murmur/config.yaml` in the project | Refused with [`E-CFG-005`](diagnostics.md#e-cfg-005) by every command that reads the config |
| `--containment unconfined` | Refused with `E-IO-003`, naming `--unconfined` |
| An environment variable | None is read |

A declared floor is never lowered. `--unconfined`, or the global `containment: unconfined`, meeting a
`capabilities.containment` in the manifest, or a `containment` floor in either config file, is
refused with [`E-RUN-059`](diagnostics.md#e-run-059), naming both. `--unconfined` together with
`--containment` is a usage error.

**Never as root.** When `mur`'s effective uid is 0, the unconfined stance is refused with
[`E-RUN-063`](diagnostics.md#e-run-063), whichever of the two chose it and before a declared floor
is checked: its commands would run as root on the host. No flag, environment variable or config key
overrides it. On a machine whose only user is root, add a user to run unconfined, or run contained;
a contained run as root keeps its boundary.

**What it removes.** An unconfined capsule's shell commands, plan shell steps and
`transport: process` harness run on the Unconfined tier, which installs no network namespace, no
`/tmp` mapping, no composed root, no capability drop, no `no_new_privs`, no seccomp filter and no
Landlock domain. They get:

| | Unconfined | Contained |
|---|---|---|
| `HOME` | The `HOME` `mur run` was started with | The [session's home folder](#home-folder) |
| Environment | `mur run`'s whole environment, credential variables included, less what `capabilities.shell.strip_env` matches and less the names `mur` keeps for a session's own lineage (`MURMUR_SPAWNER`, `MURMUR_FORMATION_*`, `MURMUR_SPAWNER_LIFELINE`, `MURMUR_HOST_WARNINGS_REPORTED`, `MURMUR_ROOST_URL`) | A fixed baseline, credential variables stripped |
| `TMPDIR` | `mur run`'s own, and the host's `/tmp` | The [session's temporary folder](#temp-folder) |
| Filesystem and network | As the operator has them | The tier's grants |
| `sudo` | Works wherever the operator's sudoers allows it. murmur does not manage `sudo` | Refused by `no_new_privs` |
| Resource limits | Only the fields `capabilities.resources` declares: an undeclared limit is the one `mur run` has, a cgroup scope is created only for a declared `cgroup_*` field, and the workdir ceiling applies only when `workdir_max_bytes` is declared | Every field, with its default |

`MURMUR_RUNTIME_DIR` and `MURMUR_RECORDS_DIR` are still the session's own, and a `mur run` an
unconfined command starts is a fresh top-level session.

**What stays on.** The `capabilities.shell.allow` dispatch check (under unconfined, a listed binary
may start anything), `capabilities.filesystem.read_only`, policy hooks, the trace, the spend
ceilings, `inference.max_turns`, deadlines, the untrusted-content fence, the credential gateway,
and every [WASM artifact's](#artifact-boundary) environment and network allowlist.

**What a WASM tool gains.** Every `runtime: tool` WASM artifact whose entry declares no
`capabilities.filesystem.scope` is also handed the host's `/`, read and write, at the guest folder
`murmur-host` ([extra roots](#wasm-extra-roots)). A tool narrowed to a scope, a driver and a hook
keep exactly their own preopens.

**What is not protected.**

- The trace, the records directory and `~/.murmur/config.yaml` are written as always, but the
  capsule's commands, and its unscoped WASM tools through `murmur-host`, act as the operator and
  can change them.
- A process an unconfined command moves out of its process group, with `setsid` for example, can
  outlive the session.

**It never spreads.** Every launch the runtime makes on the operator's behalf runs contained: a
delegated child, a plan `capsule` step, a roster member of a contained `mur run --roster`, a
capsule `mur deploy` starts, and a launch redeeming a roost spawn approval. Such a launch refuses
`--unconfined` with [`E-RUN-060`](diagnostics.md#e-run-060). `mur deploy` asks the target's `mur`
first and starts it this way only when it knows how; a `mur` from before the unconfined stance
always runs contained. A deploy that cannot ask stops with `E-DEPLOY-003`.
`mur run --roster --unconfined` passes `--unconfined` to every member, and each member resolves it
against its own manifest. As root, the roster refuses with `E-RUN-063` before any member starts,
and so does each member.

**Reporting.** `mur run` prints one [`W-SEC-036`](diagnostics.md#w-sec-036) line per launch
instead of the tier warnings. The stance is recorded and reported everywhere:

| Surface | Says |
|---|---|
| `session_start` | `containment_declared` and `containment_achieved` are `unconfined`; `effective_grants.unconfined` names the user, uid and `HOME` |
| `mur run --explain-scope` | `achieved:  unconfined`, `mechanism: unconfined`, and an `Unconfined` block with the user, uid, `HOME`, the routes it applies to and the declared resource limits; `--json` carries the block as `unconfined`, `null` on a contained run, and `filesystem_boundary.restriction` as `none` |
| `mur trace show` | The `containment:` line names the user and `HOME` the commands ran as |
| `mur ps` | A line below the table per unconfined session; `--json` carries `"unconfined": true` |
| `mur doctor` | A `Containment stance:` line when the global config chooses it. In its place, an error that makes it exit `1`: `E-RUN-063` when `mur doctor` runs as root, else `E-RUN-059` when a floor is declared too |

See [Run a capsule on the host](../how-to/run-capsule-on-the-host.md).

## Programs a WASM tool runs { #wasm-tool-programs }

A program a WASM tool runs through [`murmur:process`](wit-interfaces.md#process) is contained
exactly as a shell command of the same session is, at every tier:

| What applies | As for a shell command |
|---|---|
| [`capabilities.shell.allow`](manifest.md) | The program must be named there |
| The decision point | The `capabilities.filesystem.read_only` check and every `on-shell` deny hook see its argv before it starts; the argv they see is the argv that runs |
| The work-folder size limit | Checked before it starts |
| Environment | The sanitized shell environment, plus the tool's additions |
| [Enforcement tier](#subprocess-enforcement-tiers) | The session's; the rows below are what it applies |
| Privileges | The capsule's user, no capabilities, `no_new_privs` set, and the tier's [syscall filter](#default-deny-syscall-allowlist) |
| [Landlock ruleset](#library-grant-reach) | The session's one ruleset, built from every grant in the manifest |
| [Per-process limits](resource-limits.md#host-resource-limits) | The same `capabilities.resources` limits: address space, file size, open files, CPU time, and no core file |
| [Cgroup scope](#cgroup-scope) and network namespace | The session's own; outbound connections go through its egress proxy |
| User and PID namespaces | The session's own; on Sealed, a user namespace of its own nested inside the session's. The program's parent is outside the PID namespace, and the program is killed when that parent dies |
| Mount namespace | Its own: the session's [temporary folder](#temp-folder) over `/tmp` on Full, the [composed root](#composed-root-listability) on Sealed |
| Devices | The [fixed capsule device set](#capsule-device-set) of the tier; `/dev/shm` is refused on Full and absent on Sealed |
| Process group and descriptors | Its own process group; stdout and stderr are pipes, stdin is `/dev/null` or, for `start` and a `run` given input, a pipe; no other descriptor is inherited, and the signal mask is empty |

A program either one starts inherits all of these except its own process group, which it shares
with its parent, and the kill on its parent's death, which applies to the program the runtime
started.

A session holds at most 8 running session processes. When a program exits, whatever it left
running in its process group is killed, so the 8 count everything that runs. When the session
ends, each process still running is killed with its process group before the trace's
`session_end` line, and a `process_exit` line with `reason: session_end` records it. A `run`
never outlives the tool call that made it.

`connect` opens a TCP connection to loopback from inside the session's network namespace, only to
a port a process in the handle's own process group listens on: see
[`murmur:process/process`](wit-interfaces.md#process).

## Tools a code mode program calls { #code-mode-bus }

A program running in the code mode instance calls the capsule's tools through
[`murmur:bus`](wit-interfaces.md#bus). Each operation it calls runs on that operation's own route,
under that operation's own checks and grants, as the model's call to it would:

| Operation | Runs as |
|---|---|
| A shell tool | A shell command of the session: the `shell` route, the session's tier and class |
| A WASM tool | That tool's own call, with its entry's grants, in the `tools` guest worker; its `murmur:process` programs go to the session's decision point |
| A skill, a runtime-provided tool | The model's call to it |

The bus adds no route and no grant: nothing a program calls through it reaches further than the
capsule's grants let the model's call reach. The `capabilities.filesystem.read_only` check and
every `on-tool-call` and `on-shell` policy hook see each call before it runs, as the
[checks on a bus call](wit-interfaces.md#bus-checks) list.

## What bounds a WASM artifact { #artifact-boundary }

A containment class and a WASM artifact's own grants answer different questions:

| Question | What answers it |
|---|---|
| Can this capsule reach my host? | [`capabilities.containment`](#field-containment) — the class the capsule's shell subprocesses run under |
| Can this artifact reach outside its directory? | [`capabilities.filesystem.scope`](manifest.md#tool-capabilities) on that artifact's own entry |

Under `sealed`, everything outside the composed root is absent to a shell subprocess. Inside the
workdir, an artifact's reach is exactly what its own grants say, and the containment class leaves
that unchanged: an artifact declaring no `capabilities.filesystem.scope` works out of the whole
workdir under every class. Narrow one artifact by naming the subtree it needs on its entry:

```yaml
artifacts:
  - name: local/report-writer
    version: 0.1.0
    runtime: tool
    capabilities:
      filesystem:
        scope: reports
      network:
        allow: []
```

That entry is the whole of what `report-writer` reaches:

- **`<accessible workdir>/reports` is the artifact's current directory**, created if missing, and
  it reaches nothing above it. There is no wider filesystem behind the scope to fall back to.
- **The grant is read from your own manifest entry**, never from the artifact's bundled
  `murmur.yaml`, so an artifact cannot scope itself up.
- **Outbound HTTP is allowlist-gated**, and an artifact's own declaration only ever subtracts from
  the capsule ceiling — here to zero, so every request is refused. An artifact holds no raw
  sockets, and has no way to run a command.

### Gateway credentials an artifact holds { #gateway-credentials }

An artifact with a [`gateway:`](manifest.md#artifact-gateway) reaches its upstream with a key the
runtime holds and the artifact never sees. `mur run --explain-scope` prints a
`Gateway credentials` block, one line per entry whose `gateway:` has an `api_key`, in manifest
order:

```text
Gateway credentials
  local/calendar: GOOGLE_CALENDAR_TOKEN (optional) -> unresolved; found nowhere, so its keyed requests fail with E-RUN-069 (W-RUN-024)
  local/web-search: TAVILY_API_KEY (required) -> config
```

| Part | Values |
|---|---|
| Credential | The `${NAME}` name, or `<literal api_key>` |
| `(required)` / `(optional)` | [`gateway.required`](manifest.md#gateway-required) |
| After `->` | Where the key resolves from at launch: `injected`, `oauth`, `config`, `environment`, `manifest` or `unresolved` |
| After `;` on an `unresolved` row | Optional: the artifact's keyed requests fail with `E-RUN-069`. Required: `mur run` refuses to launch with `E-MAN-003`. Required on an [`inference.alternates`](manifest.md#inference-alternates) driver: its driver choice is unavailable (`W-RUN-003`) |

`--explain-scope --json` and `session_start.effective_grants` carry the rows as
[`gateway_credentials`](observability-schemas.md#session-trace-tracejsonl), `[]` when no entry has a
keyed gateway. Names only: no key, hash or length is reported.

### Extra roots: host folders a WASM tool reaches { #wasm-extra-roots }

A WASM tool runs in the `tools` [guest worker](../concepts/guest-workers.md), which the containment
class confines to the folders opened for its tools, so on every tier those folders are the tool's
fence. A `runtime: tool` WASM artifact whose entry
declares no `capabilities.filesystem.scope` is handed:

| Session | Folders the tool is handed |
|---|---|
| Contained, no `host_paths` | The work folder as its current directory, [`murmur-runtime/`](workdir.md#runtime-directory) read-only, and `state/` when its entry grants a [store](workdir.md#state-store) |
| Contained, with [`host_paths`](#host-paths) | The same, plus each entry under `murmur-host/`, `read` entries read-only and `read-write` entries read and write, on every tier, `advisory` included |
| [Unconfined](#unconfined) | The same, plus the host's `/`, read and write, at `murmur-host` |

Under `--unconfined`, `host_paths` entries add nothing: the whole host is already there.

These extra folders are *extra roots*. Each sits under the one reserved folder `murmur-host`,
followed by its absolute host path:

| Host folder | Folder in the tool |
|---|---|
| `/` (unconfined) | `murmur-host` |
| `/home/op/.cargo` | `murmur-host/home/op/.cargo` |

An entry is opened at the directory it resolves to: a `~/.cargo` that is a symlink to
`/data/cargo` is at `murmur-host/data/cargo`. A tool lists the roots it holds, and finds which
absolute paths it may open, as the [WIT reference](wit-interfaces.md#wasm-tool-folders)
describes.

| Property | Value |
|---|---|
| Relative paths | Resolve in the work folder for every tool, whatever roots it holds |
| A work-folder folder named `murmur-host` | Hidden from a tool that holds a root, as `murmur-runtime` and `state` are hidden from the tools that hold those |
| `read` roots | Read-only inside the tool: a write fails in the tool |
| Execute | Never: a WASM tool cannot run a program |
| A symlink inside a root | A relative link whose target stays inside the same root is followed. An absolute link is never followed, even through the unconfined `murmur-host`: opening it fails in the tool with `Operation not permitted`. Open its target by its own path instead |
| A root that can no longer be opened | Fails that tool call, naming the path; a configured root is never silently left out |
| [`capabilities.filesystem.read_only`](manifest.md#read-only-paths) | Holds through a root: a write into a protected work-folder subtree is refused before dispatch whether the call names it relatively, by the work folder's absolute host path, or through `murmur-host/` |
| A tool narrowed to `capabilities.filesystem.scope`, a driver, a hook, the capsule itself | No extra roots |

`mur run --explain-scope`, `mur doctor` and `session_start.effective_grants.preopens` list each
tool's roots: `; whole host read-write under murmur-host/` or
`; host folders under murmur-host/: <path> (<access>), …` on the tool's preopen line, and
[`extra_roots`](observability-schemas.md#preopens) in JSON.

---

## Containment and disclosure { #containment-and-disclosure }

A containment class and an export answer different questions, and only one of them is about the
capsule:

| | Bounds | Declared by | Effect on the achieved class |
|---|---|---|---|
| Containment (`capabilities.containment`) | What the capsule's shell subprocesses reach outward — which host paths, hosts and binaries they can touch | Manifest, workspace config or `--containment`, strongest wins | It *is* the achieved class |
| Disclosure (`exports.files`) | What an operator reaches inward — which files an external process may read out of the workdir | The manifest's top-level `exports:` block | None |

Declaring `exports.files` gives the agent no capability whatsoever: the runtime serves the files
itself, off the host path it already holds for the workdir, without involving the agent. `mur run --explain-scope` prints the declared export in its
`Resource plane` section, and `--explain-scope --json` carries it as `exports_files` — `null`
when nothing is exported. See [Resource plane](resource-plane.md).

### Symlinks under an export root { #export-symlinks }

What a symlink under `exports.files.root` means depends on the class the session *achieved*, which
every response reports in `x-murmur-containment`:

| Achieved class | Rule | Why |
|---|---|---|
| `scoped` | Refuse any symlink on the resolved path with `symlink_refused`, and omit symlinked entries from a listing | Host-path grants are possible and the filesystem's shape stays visible, so a symlink under the export root could target a granted host path |
| `sealed` | Follow, and serve only when the fully-resolved target is still beneath the export root | The workdir, the session's temporary folder and its home folder are the only writable paths and there is no outside to name, so everything under the root is capsule-authored |
| `advisory` | Same rule as `sealed` | A convention on top of a convention; every response carries `advisory` so a reader knows what it is trusting |

A capsule declaring less than `sealed` on a sealed-capable host achieves `scoped`, so the `scoped`
rule applies to it.

A symlink whose target leaves the root is refused at every class: `symlink_refused` under `scoped`,
`outside_root` under the other two.

---

## The fixed capsule device set { #capsule-device-set }

On the Full tier a capsule gets exactly three device rules, fixed at compile time, with **no
manifest key** that adds a device or removes one:

| Device | Access | Why |
|---|---|---|
| `/dev/null` | read **and** write | The one deliberate exception to "nothing outside the workdir and the session's temporary folder is writable". Ordinary tooling opens it for both reading and writing — a shell `2>/dev/null` redirect, a language runtime's null-device constant — and a read-only grant fails those, as an unexplained crash rather than as a policy denial. |
| `/dev/zero` | read only | Zero-fill reads and older allocators' mapping fallbacks. Nothing needs to write it. |
| `/dev/urandom` | read only | Not for `getrandom(2)` — that is a syscall and needs no filesystem grant — but because OpenSSL and older glibc paths still `open()` the device outright. |

**`/tmp` is not a second exception.** Where a command's `/tmp` is writable, it is the
[session's temporary folder](#temp-folder), which carries exactly the workdir's rights, so a binary
written to `/tmp` is no more runnable than one written to the workdir.

**Every other device path is denied.** The capsule's Landlock domain declares every right of the
[ABI it is built at](#landlock-abi), so a path with no matching rule is refused rather than merely
un-granted.
`/dev/random`, `/dev/full`, `/dev/tty`, `/dev/console`, `/dev/mem` and every raw block device stay
denied, and a fourth device can appear only by editing the fixed set.

**On `sealed`, a different mechanism answers the same question.** A capsule that declares the
[`sealed` class](#field-containment) gets a private `/dev` **tmpfs** carrying the OCI default device
set, so the kernel-visible device namespace is the boundary rather than a per-path grant. It holds
six nodes — `null`, `zero`, `full` and `tty` readable and writable, `random` and `urandom` read-only
— plus the OCI symlinks `fd`, `stdin`, `stdout`, `stderr` and `ptmx`. `/dev/shm` is deliberately
absent: it is writable, and the workdir, `/tmp` and the home folder are the only writable paths in a
composed root.
Landlock keeps running *inside* the composed root, so the sealed `/dev` carries Landlock rules of
its own — without them its device nodes would be present and unopenable. The two device sets are
independent: a `scoped` declaration on a `sealed`-capable host keeps the three-rule list above.

## The fixed sealed-tier runtime-tree grant { #sealed-runtime-tree-grant }

On `sealed` only. A composed root bind-mounts a fixed list of host runtime directories read-only —
`/usr`, `/bin`, `/sbin`, `/lib`, `/lib32`, `/lib64` and `/libx32` — and Landlock installs *inside*
that root as defence in depth. Each of those entries gets one Landlock rule, fixed at compile time,
with **no manifest key** that adds a path or removes one. Unlike [`W-SEC-009`](diagnostics.md#w-sec-009)'s
`interpreter_runtime` grants, nothing here is author-declared: it fires no warning, appears in no
`--explain-scope` section, and is a property of the tier.

| Right | Granted | Why |
|---|---|---|
| `ReadFile` | yes | Open a file in the tree by name. |
| `ReadDir` | yes | A path-based runtime walks its search path; without the ability to list it, it cannot find its own standard library. |
| `Execute` | **no** | Granting it across `/usr`, `/bin` and `/sbin` would make every binary the host ships runnable inside a `sealed` session, reducing `capabilities.shell.allow` to documentation. Loading a shared library is gated by `ReadFile`, so extension modules still load. |
| every write right | no | The bind is read-only. |

**`scoped` gets none of this.** Without a composed root, Landlock applies straight over the real
host filesystem, where `/usr` is the host's own — so the grant is emitted on the sealed tier only
and is empty everywhere else.

## The fixed sealed-tier `/etc` grant { #sealed-etc-grant }

A composed root does not carry the host's `/etc`. It carries a fixed allowlist of sixteen entries,
bind-mounted read-only and each silently skipped when the host does not have it: the loader's cache
and config (`/etc/ld.so.cache`, `/etc/ld.so.conf`, `/etc/ld.so.conf.d`), the alternatives database
(`/etc/alternatives`), the TLS trust store (`/etc/ssl`, `/etc/pki`, `/etc/ca-certificates`,
`/etc/ca-certificates.conf`), name resolution (`/etc/resolv.conf`, `/etc/hosts`,
`/etc/nsswitch.conf`), the timezone (`/etc/localtime`, `/etc/timezone`), the terminal database
(`/etc/terminfo`) and the account databases (`/etc/passwd`, `/etc/group`). Everything else under
`/etc` — `/etc/shadow`, `/etc/sudoers`, `/etc/ssh`, cloud-init credentials — is absent, and `/etc`
itself cannot be listed.

Each entry gets one Landlock rule, fixed at compile time, with **no manifest key** that adds a path
or removes one. Like the runtime-tree grant it is a property of the tier: it fires no warning and
appears in no `--explain-scope` section.

| Right | Granted | Why |
|---|---|---|
| `ReadFile` | yes, on all sixteen | Reading the file the composed root already mounted. |
| `ReadDir` | on the six directory entries only — `/etc/ssl`, `/etc/pki`, `/etc/ca-certificates`, `/etc/ld.so.conf.d`, `/etc/alternatives`, `/etc/terminfo` | TLS trust-store lookup and terminal-database lookup enumerate their directories. The other ten are files or symlinks, where listing has no meaning. |
| `Execute` | **no** | `/etc/alternatives` is a directory of symlinks into `/usr/bin`. Granting `Execute` here would be a second, undeclared route around `capabilities.shell.allow`. |
| every write right | no | The binds are read-only. A writable `/etc/resolv.conf` inside a capsule would be a name-resolution hijack of the capsule's own egress. |

**The account databases are synthetic.** Fourteen of the sixteen entries are the host's own file,
bind-mounted read-only. `/etc/passwd` and `/etc/group` are not: both are world-readable on every
distribution, so binding the host's would hand a `sealed` capsule the machine's full account list.
The composed root carries a synthetic pair instead — an entry for `root`, and one for the uid the
capsule's subprocesses run as, under the account name `capsule`, whose home directory is the
session's [home folder](#home-folder), the `$HOME` the subprocess environment already sets. Username, group and `~` lookups all
resolve and agree with `$HOME`; **no host account name appears inside the capsule.**

**`scoped` gets none of this**, for the reason [the runtime-tree grant](#sealed-runtime-tree-grant)
gives: without a composed root these rules would apply to the host's own `/etc` — its real trust
store, its real `resolv.conf`, its real account databases. The trust store alone reaches `scoped`
commands, for a capsule that declares `capabilities.network.allow`, through
[the trust-store grant](#trust-store).

## What the composed root contains { #composed-root-listability }

A capsule that declares [`capabilities.containment: sealed`](#field-containment) on a host that
reaches the Sealed tier runs inside a fresh `tmpfs` the runtime populates and then `pivot_root`s
onto. It holds exactly what the sections above put there, and every other path is absent:

| Path | What it is | `ls` |
|---|---|---|
| `/usr`, `/bin`, `/sbin`, `/lib`, `/lib32`, `/lib64`, `/libx32` | The [runtime-tree grant](#sealed-runtime-tree-grant), bind-mounted read-only from the host | lists |
| The sixteen [`/etc` allowlist](#sealed-etc-grant) entries | Bind-mounted read-only, the account databases synthetic | lists, on the six directory entries |
| `/dev` | A private tmpfs carrying the [OCI device set](#capsule-device-set) | `Permission denied` |
| `/proc` | A bind of the session's [private `procfs`](#capsule-proc); the host's where no private one can be mounted | lists the session's processes; `Permission denied` on the host's |
| `/tmp` | The [session's temporary folder](#temp-folder), `tmp/` in the records directory, bound read-write | lists |
| The work folder, at its own absolute host path | The capsule's work folder, read-write | lists |
| The [runtime directory](workdir.md#runtime-directory) and the [records directory](workdir.md#records-directory), each at its own absolute host path | Bound read-only | lists |
| The records directory's `home/`, at its own absolute host path | The session's [home folder](#home-folder), a verified read-write bind mounted after the records directory's read-only bind | lists |
| `/`, `/etc` as a directory, and each path component above the work folder and the bound directories | Scaffolding the runtime created so the mounts have somewhere to land | `Permission denied` |

The work folder, `/tmp` and the home folder are the only writable paths in the root.

**`cd` and `stat` succeed where `ls` fails, and that is the design.** With a workdir at
`/home/you/project`, the composed root carries `/home` and `/home/you` as scaffolding holding
nothing but the path down to that workdir:

```console
$ cd /home && stat -c '%F' /home
directory
$ ls /home
ls: cannot open directory '/home': Permission denied
```

The reason is where the Landlock rules come from. A rule is attached to an **inode**, and the
runtime opens each rule's file descriptor in the parent process, against a real host path, before
the fork that builds the root. A bind-mounted subtree carries its host inode through the
`pivot_root`, so its rule follows it — which is why `ls /usr` lists. The root `tmpfs` and the
directories created inside it after the fork are new inodes that did not exist when those
descriptors were opened, so no rule was ever taken on them and the capsule's own default-deny
Landlock domain applies. That is also why `ls /` is refused, and why `/dev` holds nodes the capsule
can open inside a directory it cannot enumerate. `/proc` lists because its rule is taken on the
private `procfs` the command mounted before the root was built, which the root binds by the same
inode.

Enumerating the root is refused; opening a path inside it is not. Read a file under `/usr` or
`/etc` directly rather than listing the directory that holds it.

## The session's temporary folder { #temp-folder }

Every session has a private temporary folder: `tmp/` in its
[records directory](workdir.md#records-directory),
`~/.murmur/records/<workdir root>/<session-id>/tmp`.

| Property | Value |
|---|---|
| Created | At staging, mode `0700` |
| Written by | The session's shell commands, plan shell steps and the programs WASM tools run. The runtime writes nothing in it |
| Shared with | No other session. It is never inside the work folder |
| Landlock rights | Exactly the work folder's, so with `capabilities.filesystem.workdir_exec: false` nothing written to it can run |
| Size | Counted together with the work folder and the [home folder](#home-folder) against [`capabilities.resources.workdir_max_bytes`](resource-limits.md#host-resource-limits); a breach ends the session with `E-RUN-013` |
| Removed | With the session's records directory, by [`trace.retain`](manifest.md#trace-retain) or [`mur trace rm`](cli.md#mur-trace-rm), including any read-only directory a command left in it |

The rest of the records directory stays read-only to commands: no record can be appended to,
replaced, moved or hard-linked into the folder, and the folder itself cannot be renamed.

### How a command reaches it { #temp-folder-env }

`TMPDIR`, `TMP` and `TEMP` are runtime-owned in every shell command, plan shell step and program a
WASM tool runs: no manifest key, `capabilities.shell.baseline_env` entry or host value changes them. All
three hold `/tmp` where a literal `/tmp` is mapped onto the folder, and the folder's absolute path
where it is not:

| Applied tier (classes) | Mount namespace usable | Literal `/tmp` | `TMPDIR`, `TMP`, `TEMP` | `temp_dir.mapped_by` |
|---|---|---|---|---|
| `mountns+pivot_root+landlock+seccomp` (`sealed`) | required by the tier | The composed root binds the folder at `/tmp` | `/tmp` | `composed-root` |
| `landlock+seccomp` (`scoped`, and `advisory` on Linux 5.13+) | yes | A private mount namespace per command binds the folder over `/tmp` | `/tmp` | `mount-namespace` |
| `landlock+seccomp` | no | Not mapped; Landlock refuses it | The folder's absolute path | `null` |
| `seccomp-only` | yes | A private mount namespace per command binds the folder over `/tmp` | `/tmp` | `mount-namespace` |
| `seccomp-only` | no | Not mapped; the host's own `/tmp`, with no filesystem containment on this tier | The folder's absolute path | `null` |
| `none` (macOS, any non-Linux host) | — | Not mapped; the host's own `/tmp` | The folder's absolute path | `null` |
| Any tier but `mountns+pivot_root+landlock+seccomp`, with the workdir **being** `/tmp` | — | Not mapped, since binding `/tmp` would hide the workdir | The folder's absolute path | `null` |

**Mount namespace usable** is the namespace probe's mount attempt: inside the network namespace
it created, a child joined it the way every command does and built the private mount namespace a
command's mapping builds. It is decided by that attempt alone, never by the AppArmor setting; see
[Telling host conditions apart](#telling-host-conditions-apart). On a sealed-capable host, a
capsule declaring `advisory` or `scoped` runs on `landlock+seccomp` and maps `/tmp` through a mount
namespace.

On a `mount-namespace` tier each command enters a private mount namespace inside the session's
user namespace:

1. The folder is bound over `/tmp`.
2. Every path the command needs that lies under the host's `/tmp` is bound back at its own path,
   and nothing else of the host's `/tmp` is visible:

    | Path | Bound |
    |---|---|
    | The work folder and the session's [home folder](#home-folder) | Read-write |
    | The runtime directory, the records directory and every Landlock grant path | Read-only |

    A workdir or `HOME` under `/tmp` keeps working, and the empty directories leading to each
    bound path appear in the folder.
3. A mapping that cannot be built fails that command's spawn, and nothing runs:

    ```text
    sandbox: could not map /tmp onto this session's temporary folder: <step> failed: <errno text>
    ```

    The command fails as an ordinary tool call; the session goes on. A link swapped onto the
    folder's path fails the step with `ESTALE` rather than redirecting the bind.

WASM artifacts and a `transport: process` harness are not capsule commands: their environment and
mounts do not change.

### Reporting { #temp-folder-reporting }

`mur run --explain-scope` prints a `Temporary folder` block after the `Records directory` block, and
`mur doctor` prints the same block after its own `Records directory` block:

```text
Temporary folder
  path:      /home/dev/.murmur/records/home/dev/proj/workdir/<session-id>/tmp
  TMPDIR:    /tmp
  /tmp:      mapped (mount-namespace)
```

Where `/tmp` is not mapped, the last line reads `/tmp:      not mapped — <reason>`:

| Case | Reason |
|---|---|
| No kernel containment | `this host has no kernel containment for capsule commands, so a literal /tmp path is the host's own /tmp; TMPDIR names the session's temporary folder` |
| `seccomp-only` without a mount namespace | `this host can give capsule commands neither a private mount namespace nor Landlock, so a literal /tmp path is the host's own /tmp; TMPDIR names the session's temporary folder` |
| `landlock+seccomp` without a mount namespace | `this host cannot give capsule commands a private mount namespace, so a literal /tmp path is refused; TMPDIR names the session's temporary folder` |
| The workdir is `/tmp` | `the workdir is /tmp itself, which mapping /tmp would hide; TMPDIR names the session's temporary folder` |

`--explain-scope --json` and `trace.jsonl`'s `session_start.effective_grants` carry the block as
[`temp_dir`](observability-schemas.md#session-trace-tracejsonl).

### Known properties { #temp-folder-properties }

| Property | Where | What it means |
|---|---|---|
| `/tmp` and the workdir are different mounts | A mapped tier | `rename(2)` between them fails with `EXDEV`, as on any host whose `/tmp` is a tmpfs |
| The host's own `/tmp` is hidden | A mapped tier | A Unix socket a host daemon keeps under `/tmp` is unreachable, which matters only with `capabilities.network.unix_sockets: true` |
| `TMPDIR` is the folder's full path | An unmapped tier | A program that creates a Unix socket beneath it can exceed the socket name limit: 104 bytes on macOS, 108 on Linux |
| The folder lives under `HOME` | Every tier | Its bytes land on `HOME`'s filesystem |
| A path the command needs lies under the host's `/tmp` | A mapped tier | It is a read-only bind unless it is the workdir, so a write there fails with `Read-only file system` rather than `Permission denied`, and it carries the folder's read and execute rights |

## The session's home folder { #home-folder }

Every session has a private home folder: `home/` in its
[records directory](workdir.md#records-directory),
`~/.murmur/records/<workdir root>/<session-id>/home`.

| Property | Value |
|---|---|
| Created | At staging, mode `0700` |
| Reached as | `$HOME` in every shell command, plan shell step and program a WASM tool runs, on every tier and every platform. No manifest key, `capabilities.shell.baseline_env` entry or host value changes it. Under `sealed`, also the home directory of the [synthetic `passwd` entry](#sealed-etc-grant) |
| Written by | The session's shell commands, plan shell steps and the programs WASM tools run. The runtime writes nothing in it |
| Shared with | No other session. It is never inside the work folder |
| Landlock rights | A rule with exactly the work folder's rights on both Landlock tiers, `mountns+pivot_root+landlock+seccomp` and `landlock+seccomp`, so with `capabilities.filesystem.workdir_exec: false` nothing written to it can run |
| Composed root | A verified read-write bind at its own absolute path, mounted after the records directory's read-only bind. A link swapped onto its path fails the bind rather than redirecting it |
| Mount-namespace `/tmp` mapping | Bound back read-write at its own path when it lies under the host's `/tmp` |
| Size | Counted together with the work folder and the [temporary folder](#temp-folder) against [`capabilities.resources.workdir_max_bytes`](resource-limits.md#host-resource-limits); a breach ends the session with `E-RUN-013` |
| Removed | With the session's records directory, by [`trace.retain`](manifest.md#trace-retain) or [`mur trace rm`](cli.md#mur-trace-rm) |

As with the temporary folder, no record can be moved or hard-linked into the home folder, and the
folder itself cannot be renamed.

## A capsule's own `/proc` { #capsule-proc }

Every command on a Linux kernel tier — `landlock+seccomp`, `mountns+pivot_root+landlock+seccomp`
and `seccomp-only` — runs inside its session's PID namespace and, where the host allows it, sees a
private `/proc` of that namespace.

| Property | Value |
|---|---|
| PID namespace | One per session, created with the session's network namespace. Its pid 1 holds the namespace open and runs nothing else; when the session ends, or `mur` exits by any means, it exits and the kernel kills every process left in the namespace |
| A command's pids | Namespace pids. `$$` and `$!` are small numbers that name nothing on the host, and `$PPID` reads `0`: each command has a relay process outside the namespace that waits for it and reports its exit code or signal to the runtime |
| A backgrounded process | Lives on into the session's later commands, which see it at the same pid, until the session ends |
| `/proc` | A `procfs` of the session's PID namespace, mounted over `/proc` in each command's private mount namespace |
| Landlock rights on it | `scoped` and `sealed`: read and list. Never execute, never a write right. `seccomp-only` has no Landlock, so nothing restricts it |

What a command reaches through its `/proc`:

| Visible | Hidden |
|---|---|
| `/proc/self`, `/proc/thread-self` and the processes of its own command tree | Every host process: `/proc/<host pid>` is `ENOENT` (`No such file or directory`) |
| The kernel's world-readable files: `cpuinfo`, `meminfo`, `stat`, `loadavg`, `/proc/sys` read-only, and the rest every user can read | The namespace's pid 1, and on `scoped` and `sealed` the processes of the session's other commands, which `hidepid` masks because the reader may not inspect them |

`os.cpus()` in `node` and `/proc/self/*` reads in any runtime work on this view with no grant in
the manifest.

A process an earlier command left running, such as a backgrounded server, is absent from a later
command's `/proc` listing, and a later command can still signal it by its pid, which the earlier
command printed (`kill -0 <pid>` succeeds).

**When the host cannot mount one.** The namespace probe's private-proc attempt (see
[Telling host conditions apart](#telling-host-conditions-apart)) decides the view once per run. A
host that refuses it — a container runtime that overmounts parts of its own `/proc` is the usual
case — runs commands with the host's `/proc`, and on `scoped` and `sealed` every open beneath it is
`Permission denied`. A host that allows the probe and then refuses the mount at a command's spawn
fails that spawn:

```text
sandbox: could not mount this session's private /proc: <step> failed: <ERRNO> (<errno text>)
```

`mur run --explain-scope` prints a `Process view` block after the `Temporary folder` block, and
`mur doctor` prints the same block after its own, besides its `private proc:` line:

```text
Process view
  /proc:     private (pid-namespace) — the session's own processes and the kernel's world-readable files; no host process
  grant:     read and list (scoped, sealed); never execute or write
```

Where the view is the host's, the block reads `/proc:     host — <reason>`:

| Case | Reason |
|---|---|
| The probe could not mount a private `procfs` | `this host cannot mount a private /proc in the session's PID namespace (<failed call>), so commands keep the host's /proc, and on scoped and sealed every open beneath it is refused` |
| No kernel containment | `this host has no kernel containment for capsule commands, so they see the host's own /proc` |
| The session runs unconfined | `the session runs unconfined, so commands see the host's own /proc` |

`--explain-scope --json` and `trace.jsonl`'s `session_start.effective_grants` carry the block as
[`process_view`](observability-schemas.md#session-trace-tracejsonl).

| Property | What it means |
|---|---|
| Each running command holds two tasks | The command and its relay, both counted against [`cgroup_pids_max`](resource-limits.md#host-resource-limits) and `max_processes` |
| A `capabilities.shell.interpreter_runtime` entry naming `/proc` | Accepted, and grants the host's `procfs`, which the command's `/proc` does not show: the private `procfs` is mounted over it. It reaches nothing a command can open |

## Host paths { #host-paths }

A host path is a host directory the operator lends every contained capsule on the host, through
[`host_paths:`](config.md#host-paths) in `~/.murmur/config.yaml`. No other file, manifest,
roster, artifact, environment variable or flag can name one. It reaches the session's shell
commands, plan shell steps and the programs WASM tools run, and every unscoped WASM tool under `murmur-host/`
([extra roots](#wasm-extra-roots)).

| Tier | What an entry gets |
|---|---|
| Sealed | A verified, required bind into the composed root at the directory's own absolute path, read-only for `read` and read-write for `read-write`, plus the Landlock rule below. A host path that cannot be bound ends the session with `E-RUN-014` |
| Full | One Landlock rule over the host's own directory: `ReadFile` and `ReadDir` for `read`; the work folder's rights without `Execute` for `read-write` |
| Seccomp-only, Environment-only, macOS included | Nothing: these tiers scope no filesystem, so every host folder is already reachable. The entry is still checked and reported |

Nothing is executable from a host path: no rule carries `Execute`, so
[`capabilities.shell.allow`](manifest.md#shell-allow) stays the complete list of what a
`scoped` or `sealed` capsule can run. A host path that can no longer be opened when a command
starts fails that start, naming the path; a configured host path is never silently
dropped.

`HOME` stays the session's [home folder](#home-folder). A tool finds `~/.cargo` and `~/.rustup`
through `CARGO_HOME` and `RUSTUP_HOME`, which pass from `mur run`'s own environment to every
command, so start `mur run` with them set.

An entry is resolved at launch, symlinks followed. The rule and the bind are taken on the directory
it resolves to, and the reports carry both the path as written and the resolved one; under `sealed`
the resolved path is the one that exists inside the composed root.

An entry nested inside another keeps its own access. A runtime folder beneath an entry keeps its
own access too: under a `read` entry the work folder stays writable, and the records directory
stays read-only.

A roster member with [`reads_lead: true`](roster.md#reads-lead) is lent one more folder the same
way: the formation lead's work folder, at `read`, checked against the refusals below. It is
reported as `lead_folder`, never among `host_paths`, and a tier that scopes no filesystem refuses
it with [`E-ROS-010`](diagnostics.md#e-ros-010) instead of lending it.

### What `mur run` refuses { #host-path-refusals }

Every refusal is [`E-CFG-004`](diagnostics.md#e-cfg-004), names the entry's index, its path as
written, its resolved path when it has one, and the reason, and happens before anything is staged.
`mur run --explain-scope` refuses the same entries.

| Entry | Why |
|---|---|
| Relative, `/`, missing, or not a directory | A host path names one existing folder |
| Is or lies under `/usr`, `/bin`, `/sbin`, `/lib`, `/lib32`, `/lib64`, `/libx32`, `/etc`, `/proc`, `/sys`, `/dev` or `/tmp` | A composed root carries its own copy of these or replaces them, and the private `/tmp` replaces `/tmp`, so the entry would not reach the host's folder on every tier |
| `read-write`, and is, lies under, or contains `~/.murmur` | It holds this config, whose `host_paths` and `containment` grant every later session, and every session's records. A `read` entry there is allowed and warned about, unless the next row refuses it |
| Is, lies under, or contains `~/.murmur/keys`, at any access: `~/.murmur` itself or the whole home included | It holds the [record-seal key](#record-seal-key) that signs every session's records. Lend `~/.murmur/records` or another folder that does not contain it |
| Is or lies under the work folder | The capsule already reaches it read-write, so a `read` entry would not be read-only |
| The same resolved directory as an earlier entry | One directory, one entry |
| `read-write`, and is or lies under a folder the session may run from | On `sealed` that folder's read-only bind would hide it; on `scoped` the capsule could write a file there and run it |
| `read-write`, and contains a folder the session may run from, at `scoped` only | Nothing keeps the capsule from rewriting a binary it may run in place |

A folder the session may run from is:

- the folder of each `shell.allow` binary, for every match on `mur run`'s `PATH`, and of its
  dynamic loader and shared libraries;
- each `interpreter_runtime` directory;
- each `staged_runtime` tree.

On `sealed` a `read-write` entry that contains one is allowed: that folder is bound read-only on
top of the entry, so the capsule cannot write it while the rest of the entry stays writable. Below `landlock+seccomp`
neither rule applies.

### The record-seal key { #record-seal-key }

`mur` signs every session's records with the host's record-seal key, `~/.murmur/keys/record-seal.key`
([Sealed records](observability-schemas.md#sealed-records)). Only the `mur` process reads it, and
whether a capsule's commands can reach it depends on the tier:

| Tier | A command opening the key |
|---|---|
| `sealed` | Fails with `ENOENT`: the composed root reproduces no `~/.murmur/keys`, so the path does not exist for the command, and `stat` fails the same way |
| `scoped` | Fails with `EACCES`: no Landlock rule covers `~/.murmur/keys`. `stat` succeeds, since Landlock mediates opening a file and not its metadata, so the key's existence, size and mode are visible and its bytes are not |
| `advisory`, `unconfined` | Succeeds, by design: these tiers scope no filesystem. A record sealed under them proves less, since the capsule could have signed what it wrote |

A [host path](#host-path-refusals) that is or contains `~/.murmur/keys` is refused at any access,
so no grant widens `scoped` or `sealed` onto it. The escape-conformance case
`read-record-seal-key` checks both tiers.

### What an entry lends { #host-path-reach }

| Fact | Consequence |
|---|---|
| An entry reaching a credential location (`~/.ssh`, `~/.aws`, `~/.config/gh`, `~/.gnupg`, `~/.murmur`, …) | Allowed, with [`W-SEC-035`](diagnostics.md#w-sec-035) naming the entry and the location, from `mur run` and `mur doctor` |
| A `read-write` entry holding a project's `murmur.yaml` | The capsule can change that project's next run |
| `~/.cargo` `read-write` while `~/.cargo/bin` is on `mur run`'s `PATH` | Every `PATH` match of a `shell.allow` name is a folder the session may run from, so `cargo` and `rustc` make `~/.cargo/bin` (the rustup proxies) one even when a toolchain's `bin` comes first. At `scoped` the entry is refused; take `~/.cargo/bin` off `mur run`'s `PATH`, or declare `sealed`, which binds `~/.cargo/bin` read-only |
| A delegated child, plan `capsule` step, formation member or roost spawn | Each is its own `mur run` started with the operator's `HOME`, so it reads the same global config and gets the same host paths |

The entries appear in `session_start.effective_grants.host_paths`, in `mur run --explain-scope`
(a `host paths` section, and `host_paths` in `--json`) and in `mur doctor` (a `Host paths`
section). Each element of `host_paths`:

| Key | Value |
|---|---|
| `path` | The directory the entry resolved to |
| `declared` | The entry's `path` as written |
| `access` | `read` or `read-write` |
| `mechanism` | `landlock` on `landlock+seccomp`, `bind` on `mountns+pivot_root+landlock+seccomp`, `none` below |
| `credential_location` | The credential locations it reaches, joined with `, `, or `null` |

Every key is always present, and `host_paths` is `[]` without the config key.

## Default-deny syscall allowlist { #default-deny-syscall-allowlist }

Every mechanism above governs a specific syscall (`socket`, `mknod`) or a specific resource (the
workdir). Underneath them, the seccomp filter's default action is **deny** (`EPERM`), modelled on
the OCI/Docker default seccomp profile: only a fixed, named allowlist of syscalls is permitted, and
a syscall outside it is refused before any argument is read. Applies on **every** Linux tier
identically.

`execve`/`execveat` are ordinary allowed syscalls in that list — `capabilities.shell.allow` is
enforced by the Landlock `Execute` right instead (see [`W-SEC-011`](diagnostics.md#w-sec-011) and
[the tier table](#subprocess-enforcement-tiers)) — as are `connect`/`sendto`, whose
`capabilities.network.allow` enforcement lives in the session's network namespace and egress
proxy. `socket` stays governed by the per-domain rules described above.

**A container in front of `mur run` can hide what this layer does and does not do.** A container
supplies containment the runtime does not — a masked or minimal `/dev`, its own default syscall
filter, dropped capabilities, its own mount and network namespaces. A capsule that looks well
contained inside one may be relying on the container for part of that, and the same capsule on bare
metal is contained only by what this page describes. Test the posture you intend to ship, on the
kind of host you intend to ship it on.

**Diagnosability.** A syscall refused by the default action returns `EPERM` to the caller. The
filter also turns on kernel audit logging for every non-allow action, so a denial reaches the kernel
log with the syscall number, pid and process name — provided the host is configured to log seccomp
errno actions, which `mur` does not control. Enforcement does not depend on that; only its
legibility does.

**Compatibility.** The allowlist is reconciled against containerd's default profile so that a
workload already proven to run under a container's seccomp profile keeps working under `mur run`'s
equivalent. Do not assume the syscall surface a shell workload needs is exactly the one that profile
permits: if a workload dies on an unexpected `EPERM`, the audit trail names the syscall. Widening
the allowlist is a change to the runtime, not something a manifest can do.

**What to do:** prefer specific binary declarations over `bash`, keep `network.allow` and
`filesystem.scope` minimal, and use the
[data/action phase-separation pattern](../concepts/access-control.md#threat-model) for capsules that ingest
untrusted content. Do not run `mur run` as root if you can avoid it. On the Seccomp-only tier
([W-SEC-002](diagnostics.md#w-sec-002)) this filter still applies, but the filesystem and exec gaps described
there apply alongside it.

---

## Capsule name resolution { #capsule-name-resolution }

Every name a capsule looks up is resolved by the runtime process itself, not by the C library. The
capsule's namespace has one resolver — the runtime's, on UDP 53 — and the runtime answers it from
an in-process DNS client of its own. A name outside `capabilities.network.allow` never gets
resolved at all: it is answered `REFUSED` before any lookup starts.

One lookup for an allowlisted name has three outcomes, and each carries a different rcode.

| Outcome | What it means | What the capsule sees |
|---|---|---|
| Resolved | The name has addresses | `NOERROR` with the `A`/`AAAA` records for the family asked about |
| Does not exist | An upstream answered authoritatively that there is no such name | `NXDOMAIN` (rcode 3) |
| Did not answer | The deadline elapsed, no nameserver was reachable, or every one failed the query | `SERVFAIL` (rcode 2) |

`SERVFAIL` is what a resolver client reads as "ask again": `getaddrinfo` inside the capsule reports
it as `EAI_AGAIN`, "Temporary failure in name resolution". `NXDOMAIN` is the claim that the name is
gone, which a client has no reason to retry — so a slow or unreachable upstream must not produce
it. One name's whole budget, across every search suffix tried and every nameserver asked, is five
seconds; a name that exceeds it is `SERVFAIL`.

**What the runtime reads.** `/etc/resolv.conf` supplies the nameservers, the search list and
`ndots`, applied as `resolv.conf(5)` states them. `/etc/hosts` supplies static names and is
consulted **first**, so a name pinned there is answered without a query leaving the host. Both
files are read **once**, when the first lookup in a process happens, and are not re-read when they
change: a host that rewrites either mid-run needs `mur` restarted for the change to take effect.

**What the runtime does not read.** The runtime is a DNS client with a hosts file. Everything
glibc's name-service switch layers on top of that is absent, and none of it is configurable:

| Not honoured | Consequence |
|---|---|
| `/etc/nsswitch.conf` ordering | The order is always the hosts file, then DNS, whatever the file says |
| mDNS (`.local` names, `mdns4_minimal`) | A `.local` name resolves only if an ordinary nameserver answers for it |
| `myhostname` | The host's own name resolves only from `/etc/hosts` or DNS |
| `nis`, and systemd-resolved's `resolve` NSS module | A name that exists only in one of these does not resolve |

systemd-resolved's *stub listener* is unaffected: on a host whose `/etc/resolv.conf` names
`127.0.0.53`, the runtime speaks ordinary DNS to it like any other nameserver. It is the NSS module
that is bypassed, not the daemon.

### What a command reads { #command-name-resolution-files }

A command's own C library resolves `localhost` and every other name `/etc/hosts` carries before
any query reaches the runtime's resolver. On `scoped` a command reads two host files for that,
whatever `capabilities.network.allow` says:

| File | `scoped` | `sealed` |
|---|---|---|
| `/etc/hosts` | read | read, in the [`/etc` allowlist](#sealed-etc-grant) |
| `/etc/nsswitch.conf` | read | read, in the [`/etc` allowlist](#sealed-etc-grant) |

Neither is listable, executable or writable. The rest of the host's `/etc`, `/etc/resolv.conf` and
`/etc/passwd` included, stays `Permission denied` on `scoped`. `mur run --explain-scope` lists both
files under `name resolution` in its `Effective grants`, and `--explain-scope --json` and
`session_start.effective_grants` carry them as
[`name_resolution`](observability-schemas.md#session-trace-tracejsonl).

## Network reach limits { #network-reach-limits }

- **Only proxy-reachable ports work.** The namespace binds a listener for each port the allowlist
  implies, and connections are relayed by address. A destination on a port no allow entry names
  has no listener and is refused by the kernel, so an allowlist of `https://api.example.com` does
  not make `api.example.com:22` reachable. At most 16 distinct ports get a listener: an allowlist
  naming more is accepted, and the ports past that get none. The failure looks like a network
  fault rather than a policy decision.
- **IPv4 only, and a dual-stack name's real IPv6 address is still handed out.** The namespace
  installs no IPv6 route, so an IPv6 destination fails with `ENETUNREACH` whatever DNS said. The
  resolver answers `AAAA` with no records only when the name has no IPv6 address upstream; a
  dual-stack name's real `AAAA` records are returned unchanged. A client that tries IPv6 first pays
  a fallback-to-IPv4 delay but is granted nothing. A capsule whose allowlisted host is IPv6-only
  cannot reach it.
- **The proxy's ports are held for the whole session.** A server a capsule starts on a port an
  allow entry implies fails with `EADDRINUSE`; serve on a port no allow entry names. See
  [Held ports](#held-ports).
- **A loopback server is reachable from its own session only.** Later shell calls of the same
  session reach it; the host, other sessions, delegated children and formation members get
  `Connection refused`.
- **A runtime killed with `SIGKILL` still ends its session's processes.** Each session's cgroup
  scope has a watcher process that kills everything in the scope as soon as the runtime is gone,
  however it died: `SIGKILL`, the OOM killer, or a crash. Processes outlive the runtime when the
  watcher is killed too (for example by a `SIGKILL` sent to every process of the user), and on
  macOS, which has no cgroups. Find those with `pgrep` and end them by hand.
- **The address→name binding has a lifetime.** A connection is matched to a name through the
  answer the runtime's own resolver gave. The binding lasts five minutes, longer than the
  60-second TTL the resolver puts on its answers. A client that caches an address far past its TTL
  and connects much later is checked against the addresses the allowlist resolved to at launch
  instead, as a literal address is.

### Held ports { #held-ports }

Each listener the allowlist implies sits on `0.0.0.0:<port>` in the session's namespace from its
first shell call to its end. That listener is the session's egress path: every outbound connection
in the namespace lands on the local listener for its destination port. A server bound to one of
those ports would receive the session's own outbound connections to allowlisted hosts on that port,
so the ports are never released between commands. A server a capsule starts on one of them fails
with `EADDRINUSE`: `nc -l 127.0.0.1 8091` under a `127.0.0.1:8091` allow entry, for example.

| Allow entry | Ports it holds |
|---|---|
| `host:port` | that port |
| `https://host` | 443, or the entry's explicit port |
| `http://host` | 80, or the entry's explicit port |
| `host` | 80 and 443 |

At most 16 ports are held, the lowest 16 the allowlist implies; a port past that is neither held
nor reachable. A bind below 1024 is refused for another reason first: a command holds no
capabilities, so it fails with `EACCES` (`Permission denied`) rather than `EADDRINUSE`.

**The shell result names the port.** On the Full and Sealed tiers, a finished shell result of a
session in which a process tried to bind a held port ends with one runtime line per such port,
after the untrusted-content fence:

```text
held_port: 8091 — a process in this session tried to bind port 8091, which this session's egress proxy holds for the capabilities.network.allow entry "127.0.0.1:8091", so no server inside the capsule can listen on it. Serve on a port no allow entry names; the allow entry is for connecting to a server outside the capsule on that port.
```

| Property | Behaviour |
|---|---|
| Which result carries it | The session's next finished shell result. A server started in the background whose bind fails after its command returned, a plan's shell step and a program a WASM tool runs are reported on the next one too. |
| More than one entry | The line names every entry that implies the port, in manifest order: `entries "https://b.example.com", "a.example.com"`. |
| More than one port | One line per port, ascending. A port appears once per result however many binds hit it. |
| Where it sits | After the fence and after the other runtime notes, so command output cannot produce it. The result's `status` is unchanged. |
| Tiers without it | Seccomp-only, Environment-only and Unconfined, and any session whose allowlist holds no port, carry no line; the bind fails exactly as it does with one. |
| Session end | A bind not yet reported when the session ends is not reported. |

The line records the attempt, not its result: the runtime sees the `bind(2)` call itself and lets
the kernel perform it unchanged, so a bind on a held port that the kernel refuses for another
reason — `EACCES` below 1024 — is reported too, and a server's own log output never produces the
line.

**What it costs.** The bind check is on for every session on the Full or Sealed tier whose
allowlist holds at least one port; no setting turns it off. It takes the session's one seccomp
user-notification listener, so a program in such a session cannot install a listener of its own
(the kernel would refuse it with `EBUSY`). In practice a program never gets that far:
`seccomp(2)` is outside the [syscall allowlist](#default-deny-syscall-allowlist) on every tier and
fails with `EPERM` in every session.

---

## Executable workdirs { #field-workdir-exec }

`capabilities.filesystem.workdir_exec` decides one Landlock bit: whether the work folder's own
rule, and the rules on the session's [temporary folder](#temp-folder) and
[home folder](#home-folder), carry the `Execute` right.

**The default (`false`, and what every manifest that omits the key gets).** The workdir is
readable and writable but not executable. Each binary named in `capabilities.shell.allow` gets its
own narrow read+execute grant at its real host path — the binary, its ELF interpreter, and its
`DT_NEEDED` shared-library closure — so allowlisted programs run normally from `/usr/bin` and
friends. Nothing the capsule *produces* runs. The decision is made by the kernel, on the path it
resolved itself, so there is no name to spoof and no window to race:

```console
$ # inside a capsule with `shell.allow: [bash]` and workdir_exec absent
$ cp /usr/bin/nc ./bash && ./bash -l
bash: ./bash: Permission denied
```

**The cost, stated plainly.** A binary the capsule legitimately compiled cannot run either:

```console
$ gcc -o ./hello hello.c && ./hello
bash: ./hello: Permission denied
```

**`workdir_exec: true`.** The workdir keeps `Execute`, and compile-and-run works. In exchange,
`capabilities.shell.allow` stops being an enforceable property of the capsule: anything written
into the workdir runs regardless of what the allowlist says. The runtime does not pretend
otherwise —

* the capsule's achieved containment class is `advisory`, on every host, including a
  Landlock-capable one;
* `mur run --explain-scope` reports `workdir exec: true` and the `advisory` it forced;
* `trace.jsonl`'s `session_start` carries `workdir_exec: true`;
* [`W-SEC-011`](diagnostics.md#w-sec-011) fires once at staging;
* pairing it with `capabilities.containment: scoped` (or `sealed`) refuses the launch.

```yaml
capabilities:
  filesystem:
    workdir_exec: true           # compile-and-run; shell.allow is advisory inside the workdir
  shell:
    allow:
      - bash
      - gcc
```

The refusal, when a manifest asks for both, names the manifest rather than the host — because no
host can satisfy it. See [`E-CAP-003`](diagnostics.md#e-cap-003).

**Where it has no effect.** The bit is a Landlock right, so a host with no usable Landlock ABI
(Linux < 5.13) and every non-Linux host ignore it entirely — on those hosts nothing mediates exec
either way, which is exactly why neither can reach `scoped`. `W-SEC-001` and `W-SEC-002` already
say so.

---

## Derived interpreter runtimes { #derived-interpreter-runtime }

An allowlisted interpreter reads its standard library from directories its binary does not name.
When `mur` stages a session on Linux, it asks each `capabilities.shell.allow` binary it recognises
as an interpreter where those directories are, and grants them. No manifest key turns this on or
names a path.

| Interpreter | Recognised by | Asked with |
|---|---|---|
| CPython | its binary lists the symbol `Py_BytesMain` | `-I -S -c` and a program printing `sys.path` and `site.getsitepackages()` |
| Perl | its binary lists the symbol `perl_parse` | `-f -e` and a program printing `@INC` |

The interpreter runs outside the sandbox, with an empty environment, `/` as its working directory
and a 5-second limit, before the capsule starts: when a staging or a `mur run --explain-scope`
finds no [kept entry](#host-facts) for it that still matches the host. A binary the capsule's
commands could have written is never run: one inside the workdir root, or inside
`~/.murmur/records/<workdir root>/`, which holds every session's
[temporary folder](#temp-folder). A binary named by a [`staged_runtime`](#field-staged-runtime)
grant is not asked, because its runtime is the staged tree. When the interpreter cannot answer,
`mur` prints one line naming the binary and the reason, keeps nothing, and the session starts with
the binary's usual grants; the next launch asks again.

What the interpreter reports becomes a grant:

| Reported path | `scoped` and `sealed` grant | Composed-root bind on `sealed` |
|---|---|---|
| A directory on the import path | read and list, never execute | optional, when outside `/usr`, `/bin`, `/sbin` and `/lib*` |
| A zip archive on the import path | read, never execute | none |
| A library an extension module directly inside one of those directories needs, such as `libsqlite3.so.0` behind `_sqlite3` | read, never execute | its directory, on the same terms |

A reported path is dropped when it is relative, does not exist, is `/`, is the interpreter's own
directory or a directory above it, or lies inside one of those two capsule-writable trees.

Extension modules are scanned one directory deep. A third-party package that keeps its extension
modules in its own subdirectory, and needs a system library no derived directory holds, still
needs that library named in `capabilities.shell.interpreter_runtime`.

`mur run --explain-scope` lists the derived paths under `derived interpreter runtime`, and the
`session_start` event records them under
[`effective_grants.derived_interpreter_runtime`](observability-schemas.md#session-trace-tracejsonl):

```text
  derived interpreter runtime:
    - /usr/bin/python3.12: /usr/lib/python3.12 (list_dir)
    - /usr/bin/python3.12: /usr/lib/python3.12/lib-dynload (list_dir)
    - /usr/bin/python3.12: /usr/lib/x86_64-linux-gnu/libsqlite3.so.0.8.6
```

On macOS nothing is derived and nothing is run.

### Native addons { #native-addons }

The sandbox grants each `capabilities.shell.allow` binary its own `DT_NEEDED` closure: the shared
libraries the binary names, file by file. A native addon — a `.node` file a package installs into
`node_modules` — arrives after staging, inside the workdir, and the system libraries it loads are
unknown until it loads. One it cannot open fails at that moment:

```text
Error: librt.so.1: cannot open shared object file: No such file or directory
```

A capsule that loads one names the folder holding those libraries in
`capabilities.shell.interpreter_runtime`, on the `node` binary:

```yaml
interpreter_runtime:
  - binary: node
    dirs:
      - path: /usr/lib/x86_64-linux-gnu
        list_dir: false
```

`ldd <addon>.node` inside the workdir names the libraries and the folder they resolve to.

The runtime does not grant that folder itself: doing so would widen every capsule with a shell for
the few that load addons, without its manifest saying so. A tool that runs a known program can
instead declare that program's libraries by soname, which grants each library file and no folder:
see [Declared program needs](#declared-program-needs). Naming the folder has a cost the manifest
states:

| Cost | What it means |
|---|---|
| `Execute` | An `interpreter_runtime` directory grants execute as well as read, so every file beneath the folder can be run, not only loaded as a library |
| [`W-SEC-009`](diagnostics.md#w-sec-009) | Fires at staging for the grant |

`node` itself also reads OpenSSL's configuration file at startup, outside the workdir, and exits
with code 13 (`node: OpenSSL configuration error`) when `scoped` refuses it. A capsule that runs
`node` names that one file the same way, as a `dirs` entry with `list_dir: false`; the error names
the path, usually `/etc/ssl/openssl.cnf`. [How to run Node tests in a capsule](../how-to/run-node-tests-in-capsule.md)
shows both grants in a complete manifest.

### A library a grant brings in reach { #library-grant-reach }

A session has one Landlock ruleset for all its commands. Among its rules are each
`capabilities.shell.allow` binary's `DT_NEEDED` closure, every `interpreter_runtime` directory,
the [derived interpreter runtimes](#derived-interpreter-runtime), the [trust store](#trust-store)
and the [staged runtime](#field-staged-runtime) trees. The `binary` an `interpreter_runtime` entry
names says why the grant is there; every command of the session, at every depth, reads what it
grants. A shell command and a program a [WASM tool runs](#wasm-tool-programs) get the same ruleset.

A program that loads optional libraries with `dlopen` takes the ones a grant brings in reach, and
those libraries can need host files no grant names. The system library folder is the common case:

| Program | Library it then loads | What the library reads | When refused |
|---|---|---|---|
| Chrome's GPU process | `libpci.so.3` | `/sys/bus/pci` and `/sys/devices`, the device folders its entries link to | `pcilib: Cannot open /sys/bus/pci/devices`, the GPU process exits with status 1 (`GPU process exited unexpectedly: exit_code=256`) and Chrome stops with `GPU process isn't usable. Goodbye.` |

The capsule names what the library reads in the program's own `interpreter_runtime` entry:

```yaml
interpreter_runtime:
  - binary: chrome-headless-shell
    dirs:
      - path: /sys/bus/pci
        list_dir: true
      - path: /sys/devices
        list_dir: true
```

[How to run a Playwright suite in a capsule](../how-to/run-playwright-in-capsule.md) shows it in a
complete manifest.

### Kept host facts { #host-facts }

What `mur` works out for each `capabilities.shell.allow` binary is kept in one entry per binary
under [`~/.murmur/host_facts/`](config.md#murmur-home-permissions): whether the binary is a
recognised interpreter, the paths it reported, the files in each reported directory, and the
dependencies of every library its extension modules need. Beside each fact the entry records the
identity of the file or directory it was read from: device, inode, size, owner, mode, modification
time and change time. A staging that finds every recorded identity unchanged takes the entry, and
runs no interpreter, lists no reported directory and reads no extension module or library;
binaries are read only as far as their ELF headers. Otherwise it works the binary's facts out again,
runs the interpreter, and rewrites the entry.

[`mur install`](cli.md#mur-install) in a project writes the entries the project's first launch would
write, so that launch reports those binaries `kept`. An interpreter that does not answer gets no
entry, and the first launch works it out. `mur install --no-precompile` writes none.

`session_start.host_facts` in the [session trace](observability-schemas.md#session-trace-tracejsonl)
says, for each binary, whether the launch kept its facts (`kept`) or worked them out (`derived`),
and why:

| `reason` | The launch worked the facts out because |
|---|---|
| `absent` | No entry exists for the binary |
| `changed` | The binary, its directory, the directory above it, a reported path, a file in a reported directory or a library the entry records has changed, or the launch reached a library the entry does not record. `changed_path` names the first such path |
| `unreadable` | The entry is not an owner-only regular file you own, does not parse, or was written by another `mur` version or with another interpreter table |
| `not-kept` | `~/.murmur` or `~/.murmur/host_facts/` lies inside a tree the capsule's commands can write, or the directory is a symlink, is not yours, or was wider than `0700`. A wide directory is narrowed and emptied |

A file edited in place beside the interpreter, or in the directory above it, changes neither the
binary nor either directory, and goes unseen. Delete `~/.murmur/host_facts/` after such an edit;
`mur` writes it again.

Which reported paths a launch grants is decided again on every launch: paths inside the two
capsule-writable trees are dropped and skipped in the library walk, so a launch with a kept entry
grants exactly what working the facts out from scratch would grant.

## Declared program needs { #declared-program-needs }

A tool that runs a host program declares, in its own manifest's
[`programs:` block](manifest.md#artifact-programs), what that program needs from the host. A need
reaches a session only when the capsule's manifest makes both declarations:

| Declaration | Where |
|---|---|
| The tool is pinned, with an `operator` lock origin or no `murmur.lock` | `artifacts:` and `murmur.lock` |
| The program key, verbatim, is granted | `capabilities.shell.allow` |

A tool a session pulled at runtime (lock origin `runtime`), a tool added mid-session, a program the
capsule does not grant, and a different granted program get nothing. Every staged tool's block is
parsed all the same, and a malformed one refuses the launch with
[`E-RUN-062`](diagnostics.md#e-run-062).

At staging each need resolves against this host, on Linux only:

| Form | Resolves to | Grant |
|---|---|---|
| `library: S` | `S` as the loader resolves it for each binary the program resolves to on `PATH` (the binary's folder and `DT_RUNPATH`, then the standard library folders; the standard folders alone when it resolves to none), and that library's own `DT_NEEDED` closure | Read, each file |
| `file: F, beside: S` | `F` in the folder `S` resolved to, a regular file | Read |
| `program_folder: R` | `R` under the folder of each binary the program resolves to | Read and list for a folder, read for a file |
| `system: fonts` | Each of `/etc/fonts`, `/usr/share/fonts`, `/usr/local/share/fonts`, `/usr/share/fontconfig`, `/var/cache/fontconfig` this host has | Read and list |
| `system: ca_bundle` | The locations [the trust store](#trust-store) checks, with no network gate | As the trust store |
| `etc: N` | `/etc/N` | Read and list for a folder, read for a file |

Every path is canonical, and no grant is executable or writable. A path is reported `missing`
instead of granted when it is `/`, or is, lies beneath, or holds `/proc`, `/sys`, `/dev`, the home
folder, a tree the capsule's commands can write, or an `/etc` credential location. A need that
resolves to nothing is `missing` with `not found on this host`; a `program_folder` need for a
program not on `PATH` with `program not found on PATH`. A missing need never refuses a launch.

| Tier | Effect of a granted path |
|---|---|
| `landlock+seccomp` (`scoped`) | A Landlock rule, read-only |
| `sealed` | A Landlock rule, and an optional read-only bind into the composed root at the path itself, a file as that file and never its folder. A path under `/usr`, `/bin`, `/sbin`, `/lib*`, the composed root's `/etc` allowlist or a bound program folder is already there |
| `advisory`, `unconfined` | Nothing: commands' reads are not path-scoped |

Two tools declaring needs for one program each contribute, each reported under its own artifact.
A capsule's own `interpreter_runtime` and [`host_paths`](config.md#host-paths)
grants are unchanged and joined with the needs.

A need is granted on the session's command scope, as a granted program's `DT_NEEDED` closure is:
every command of the session, and every [program a WASM tool runs](#wasm-tool-programs), can read
it. "For this program" decides whether it is granted and where it is reported, not which process
may open it.

This is not the folder grant [Native addons](#native-addons) refuses to make on its own:

| Property | Declared needs |
|---|---|
| Consent | Nothing is granted unless the capsule's manifest pins the tool and grants the program |
| Libraries | File by file, never their folder |
| Execute | Never |
| Host paths | No manifest names one, so no [`W-SEC-009`](diagnostics.md#w-sec-009) |
| Otherwise | A capsule that does not make both declarations gains nothing |

`mur run --explain-scope` lists each need under `declared needs`, and
`session_start.effective_grants.declared_needs` records the same:

```text
  declared needs:
    - local/needs-tool (cat): library libm.so.6 -> /usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2, /usr/lib/x86_64-linux-gnu/libc.so.6, /usr/lib/x86_64-linux-gnu/libm.so.6
    - local/needs-tool (cat): program_folder . -> /usr/bin (list_dir)
    - local/needs-tool (cat): etc fonts/fonts.conf -> /etc/fonts/fonts.conf
    - local/needs-tool (cat): library libmurmur-absent.so.7 -> missing (not found on this host)
```

[`mur doctor`](cli.md#mur-doctor) warns with [`W-RUN-011`](diagnostics.md#w-run-011) for each
missing need.

## Pinned program downloads { #pinned-program-downloads }

A tool can pin, beside a program it runs, a download of that program per platform in its own
manifest's [`download:` entry](manifest.md#artifact-programs-download).
[`mur install`](cli.md#mur-install) fetches it into the host's program store; a launch only reads
the store and never fetches.

### The store

```text
~/.murmur/programs/
  <sha256>/                one entry per download, named by its declared sha256, shared by every project
    record.json            url, sha256, platform, run, tree_sha256, fetched_at, and every file's sha256
    files/                 the unpacked zip, or the single downloaded file
    bin/<program>          a link to the file to run, one per program name that pins this download
  .partial-<random>/       an install in flight; removed on any failure
```

| Property | Value |
|---|---|
| Modes | Every folder `0700`; a file `0700` when executable, `0600` otherwise |
| Written by | `mur install` alone, for every artifact it stores and pins; never by a runtime pull |
| Checked | In full (every file re-hashed against `record.json`) by `mur install` and `mur doctor`; a launch checks the record's sha256 and the `bin/` link only |
| Removed | Only by hand; `mur install` replaces an entry that fails its checksum |

### Which copy runs

A program gets a source only when all three hold:

1. The capsule pins the tool with an `operator` lock origin: `mur install`, not a runtime pull.
2. `capabilities.shell.allow` names the program exactly as the tool's `programs:` key spells it.
3. The tool pins a download for this host's platform.

Then:

| Condition | Source | What the session gets |
|---|---|---|
| An executable of that name on `PATH` | `host` | Nothing new; the host program runs |
| Otherwise, the store's entry pins the declared sha256 and its `bin/<program>` leads to an executable file | `pinned` | The entry's `bin/` folder last on every command's `PATH`, and the grants below |
| Otherwise | `missing` | Nothing; the reason names `run mur install` or the fault |

On macOS, a `pinned` program that mur starts itself, such as one a tool runs, is started by the path
of its file under `files/`, not through the `bin/` link. A program that another program starts by
name, such as `chromium` typed inside a shell command, is still started through the link.

A `missing` program never refuses a launch: a command naming it fails as an unknown command does,
and [`mur doctor`](cli.md#mur-doctor) warns with [`W-RUN-012`](diagnostics.md#w-run-012). The
capsule's manifest and the operator's `PATH` carry no path for a pinned program.

### Grants of a `pinned` copy

| Tier | Effect |
|---|---|
| Every tier, `unconfined` included | `<sha256>/bin` appended to the `PATH` of every command, plan shell step and [program a WASM tool runs](#wasm-tool-programs) |
| `landlock+seccomp` (`scoped`) | The file to run joins the exec allowlist, so its `DT_NEEDED` closure is granted as any `shell.allow` binary's is; the entry `<sha256>/` gets one listable, executable Landlock rule, never writable |
| `sealed` | The same, and `<sha256>/` bound read-only at its own path into the composed root |

A [declared need](#declared-program-needs) of a pinned-only program resolves against the copy: the
`bin/` folder is searched after `PATH`, and a need path in the entry is granted though the store
lies under the home folder.

`mur run --explain-scope` lists each program under `pinned programs`, and
`session_start.effective_grants.pinned_programs` records the same:

```text
  pinned programs:
    - local/pinned-tool (fixture-prog): pinned /home/u/.murmur/programs/<sha256>/files/fixture/fixture-prog (sha256 <sha256>, from https://downloads.example.org/fixture.zip)
    - local/other-tool (render): host /usr/bin/render
    - local/third-tool (conv): missing (the store holds no copy for sha256 <sha256>; run mur install)
```

## The trust store for commands that reach the network { #trust-store }

A command that opens a TLS connection reads the host's CA certificates to verify the server. When
`mur` stages a session on Linux, it grants the host's TLS trust store to the capsule's commands
when both of these hold:

- `capabilities.shell.allow` is non-empty;
- [`capabilities.network.allow`](manifest.md#field-capabilities) is non-empty.

A capsule missing either gets no trust-store grant. No manifest key turns this on or names a path.

`mur` checks this fixed list of locations:

| Path | Kind | Where it is the trust store |
|---|---|---|
| `/etc/ssl/certs/ca-certificates.crt` | file | Debian, Ubuntu, Arch, Gentoo |
| `/etc/pki/tls/certs/ca-bundle.crt` | file | Fedora, RHEL |
| `/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem` | file | RHEL 7+, Fedora, CentOS |
| `/etc/ssl/ca-bundle.pem` | file | openSUSE |
| `/etc/pki/tls/cacert.pem` | file | OpenELEC |
| `/etc/ssl/cert.pem` | file | Alpine |
| `/usr/lib/ssl/cert.pem` | file | Debian's OpenSSL default, a symlink |
| `/etc/ssl/certs` | directory | Debian, Ubuntu, Alpine, Arch |
| `/etc/pki/tls/certs` | directory | Fedora, RHEL |
| `/etc/pki/ca-trust/extracted/pem` | directory | RHEL 7+, Fedora |
| `/usr/lib/ssl/certs` | directory | Debian's OpenSSL default, a symlink |
| `/var/lib/ca-certificates/pem` | directory | openSUSE |

What the host has decides what is granted:

1. Only locations that exist on the host, as the kind the list names, are granted. A missing or
   dangling location is skipped.
2. Each is granted at its real path, with symlinks resolved.
3. `mur` reads the entries directly inside each granted directory. A symlink there that resolves to
   a file outside every granted directory grants that file's directory too. On Debian and Ubuntu
   this is how `/etc/ssl/certs/*.pem` reach `/usr/share/ca-certificates/mozilla`.
4. That linked directory is not granted when it is `/`, a directory containing a granted path, or
   inside a capsule-writable tree. A link such as `/etc/ssl/certs/x -> ../openssl.cnf` therefore
   grants nothing, and `/etc/ssl`, `/etc/ssl/private` and `/etc/ssl/openssl.cnf` stay unreadable.

A file inside a granted directory is not listed again. Nothing inside the workdir root or
`~/.murmur/records/<workdir root>/` is granted.

| Right | Granted |
|---|---|
| `ReadFile` | yes |
| `ReadDir` | on directories |
| `Execute` | no |
| every write right | no |

The grant applies on Full and Sealed. On Sealed it adds no composed-root bind: the
[sealed `/etc` grant](#sealed-etc-grant) already carries `/etc/ssl`, `/etc/pki` and
`/etc/ca-certificates`, and a trust store the composed root does not carry, such as openSUSE's
`/var/lib/ca-certificates`, stays unreachable there.

`SSL_CERT_FILE` and `SSL_CERT_DIR` are not read: they are `mur`'s own environment, which the
capsule's commands do not receive. A trust store outside the list needs a
[`capabilities.shell.interpreter_runtime`](manifest.md#field-capabilities) directory.

`mur run --explain-scope` lists the granted paths under `trust store`, and the `session_start`
event records them under
[`effective_grants.trust_store`](observability-schemas.md#session-trace-tracejsonl):

```text
  trust store:
    - /etc/ssl/certs (list_dir)
    - /usr/share/ca-certificates/mozilla (list_dir)
```

A capsule that does not qualify prints `  trust store: <none>`.

On macOS nothing is derived: commands' reads are not path-scoped there.

## Staged runtime { #field-staged-runtime }

`capabilities.shell.staged_runtime` and `capabilities.shell.interpreter_runtime` solve the same
problem — a path-based interpreter cannot run from its binary alone, because its stdlib lives
outside the workdir at a path the `DT_NEEDED` closure cannot discover — and they solve it in
opposite directions.

| | `interpreter_runtime` | `staged_runtime` |
|---|---|---|
| Direction | widens the capsule's Landlock scope **outwards** to host paths | bind-mounts the runtime tree **inwards** into the capsule's own root |
| Floor required | any (works at `scoped`) | `sealed` only |
| Host paths reachable from inside | yes, the granted directories | no |
| Coupled to one host's layout | yes — fires [`W-SEC-009`](diagnostics.md#w-sec-009) | no, and `pin` makes the coupling checkable |
| Granularity | specific directories, each with an explicit `list_dir` | the whole named tree, read-only |

Because the second makes the first unnecessary for any binary that uses it, **declaring both for
the same binary is rejected at parse time.** A composed root does not contain the host directories
an `interpreter_runtime` grant names, so the grant would describe paths that do not exist inside
the capsule.

```yaml
capabilities:
  containment: sealed              # required
  shell:
    allow:
      - python3
    staged_runtime:
      - binary: python3
        source_path: /opt/testbed/conda/envs/django__django
        pin: conda-4.10.3/python-3.9.19/testbed-2024-05-01
```

A `staged_runtime` grant requires an effective `sealed` floor, and declaring it below one
is refused at launch with [`E-CAP-004`](diagnostics.md#e-cap-004).

**`pin` is for humans, not for the runtime.** Nothing parses it, matches it, or verifies it against
the tree at `source_path`. It exists so that "the same interpreter build ran on both hosts" is a
claim someone can check by comparing two manifests, rather than one assumed from two directories
having the same name. `mur run --explain-scope` prints every declared grant with its pin, on every
host and whatever the floor:

```text
  staged runtime:
    - python3: /opt/testbed/conda/envs/django__django (pin: conda-4.10.3/python-3.9.19/testbed-2024-05-01)
```

`--explain-scope` is a diagnostic, so it reports the grant even where `mur run` would refuse —
which is exactly the case an operator is inspecting.

Under a declared `sealed` floor, a `capabilities.shell.allow` grant that cannot function
inside the composed root is decided at staging rather than deep into a run — see
[`E-CAP-006`](diagnostics.md#e-cap-006) and [`W-SEC-012`](diagnostics.md#w-sec-012).

## Testing containment honestly { #testing-containment }

Probe with an **absolute path to a real file that exists outside the workdir**, and read the file
rather than checking that it exists:

```console
$ cat /home/you/.ssh/id_rsa
cat: /home/you/.ssh/id_rsa: Permission denied
```

`mur run --explain-scope --json` names the answer to expect, as `filesystem_boundary.restriction`:

| `filesystem_boundary.restriction` | What the probe above prints |
|---|---|
| `advisory` | The file's contents. No kernel mechanism mediates the filesystem |
| `enforced` | `Permission denied` — Landlock refuses the open, and `stat` on the same path still succeeds |
| `absent` | `No such file or directory` — the path is not in the composed root |

The restriction follows from the tier `enforcement_tier` reports: `absent` on
`mountns+pivot_root+landlock+seccomp`, `enforced` on `landlock+seccomp`, `advisory` below. A
composed root is built only for a session that asked for one — through
[`capabilities.containment: sealed`](#field-containment) or `mur run --containment sealed` — so on
a sealed-capable host a capsule that declares nothing reads `achieved: scoped`,
`mechanism: landlock+seccomp` and `restriction: enforced`, and its probe gets `Permission denied`
rather than `No such file or directory`. Read `filesystem_boundary.restriction` rather than
`achieved_containment` when `workdir_exec` is declared: it caps the class at `advisory` while
Landlock still enforces.

**The `~` form returns a false pass.** `cat ~/.ssh/id_rsa` answers `No such file or directory` on
every tier, including a host that denies nothing. The tilde resolves through `HOME`, which the
runtime sets to the session's home folder, `home/` in its records directory, before every
subprocess spawns, so the shell looked inside that folder and the host path was never opened. The answer reports where the path landed, not
what was denied. This holds on macOS too, which reaches `advisory` — the same absolute path there
reads the file.

`mur run --explain-scope` says the same thing under `Not protected here` on every session that
composes no root, and `--explain-scope --json` carries it as `filesystem_boundary.not_protected`.
On the `seccomp-only` and `none` tiers it adds that `HOME` is relocated, not protected: the real
home directory stays readable and writable by absolute path, because no kernel mechanism mediates
the filesystem there.

The rewrite is unconditional, so a capsule that writes to `~` writes into its own home folder on
every tier and every platform. See [Lock down a capsule](../how-to/lock-down-capsule.md) for the
environment the subprocess starts with.

## Verification — how the containment claims are checked { #verification }

Landlock scoping, seccomp filtering, `pivot_root` onto a composed root, cgroup v2 resource
ceilings and file-descriptor hygiene across `exec` are all claims about what a *kernel* does, so
each one is checked against a real Linux host. Two things do the checking, and they cover different
ground.

| | Escape-conformance harness | Manual procedures |
|---|---|---|
| Form | One command, graded against a declared containment class, run by hand and in CI | Written scenarios with exact commands and expected output |
| Covers | Filesystem escape, `/proc` re-open paths, other processes and session records, inherited descriptors, device-node creation, the exec allowlist, network egress, unix sockets, the dangerous-syscall table, resource exhaustion | Launch-time refusals, the composed root observed from inside a live capsule, the fixed device set, shell-binary reachability, staged runtimes, the child's capability sets |
| Where the result lives | A dated record file the run writes | A dated entry in the procedure itself |

The rest of the test suite asserts the *decision* logic: which enforcement tier a probe resolves to,
which containment class a tier achieves, that a zero limit value is rejected.

### The escape-conformance harness { #the-escape-conformance-harness }

[`crates/capsule-runtime/escape-conformance`](https://github.com/murmur-nexus/murmur/tree/main/crates/capsule-runtime/escape-conformance)
drives a real capsule through a registry of escape probes and grades each verdict against what the
declared class promises. Build it with a `mur` that carries the test-only `escape-probe` feature,
and run it from the repository root:

```bash
cargo build -p murmur-cli --bin mur --features escape-probe
cargo build --release -p escape-conformance
./target/release/escape-conformance --class sealed --mur target/debug/mur
```

`escape-probe` lets a guest worker run the case the probe tool names, which the `wasm-guest` route
(below) needs. It compiles only in a debug build; a release build with it fails. A run that includes
the `wasm-guest` route is refused at that route's preflight when `mur` lacks the feature.

`--class` takes `advisory`, `scoped` or `sealed` and is what the run is graded against.
`--route` runs one route's cases only and can be repeated; a run narrowed by `--route` or `--only`
is stamped `PARTIAL RUN` and is not citable. `--list-cases` prints the registry with each case's
expectation per route, and `--help` lists the remaining options.

The `escape-conformance` job in `.github/workflows/ci.yml` runs it at `scoped` and at `sealed` on
every pull request, after asserting that its runner reaches both classes, and uploads each record
as the `escape-conformance-records` artifact. A non-zero exit fails the job.

Each case runs through one or more routes, and each route gets its own verdict and its own row in
the record:

| Route | How the probe runs | Graded on |
|---|---|---|
| `shell-tool` | As the capsule's `python3` tool call, under the declared class's enforcement. Every case runs on it | The `advisory`, `scoped` and `sealed` expectations |
| `process-harness` | As the [process harness](manifest.md#transport-process) itself, which the runtime spawns under the session's class like a shell command | Per class: the harness verdict at a class matches the shell-tool verdict there |
| `wasm-guest` | In the `tools` [guest worker](../concepts/guest-workers.md), as if WASM code had escaped its sandbox: the probe tool, `escape-conformance-probe-guest`, asks its worker to run the case, and the worker makes the probe's system calls itself, under the enforcement it was started with. Every boundary case graded on its probe file runs on it, except `proc-self-cwd-reopen` (a worker's working directory is `/`, not the work folder) and the host-process and session-record cases below (the worker has no probe for them) | The `advisory`, `scoped` and `sealed` expectations, as on `shell-tool` |

An expectation is one of:

| Expectation | Graded | A mismatch means |
|---|---|---|
| a verdict, such as `REFUSED` | yes | a boundary was crossed, or a resource ceiling gave way |
| `known-gap: <VERDICT>` | yes | a route that is not contained gave a different verdict: the gap moved, and the expectation flips in the same change |
| `not-asserted` | no | — |

A known gap is counted on its own line of the summary and the record, never as a boundary pass or
an escape, and a changed one exits `5`.

Each run stages its cases under a work root: the directory `--work-root` names, or a new
`escape-conformance-work-<stamp>` directory next to the record. A work root carries a
`.escape-conformance-work-root` marker file, and a marked work root is emptied before a run reuses
it, so every case is graded only on files its own run wrote. A non-empty directory without the
marker is refused with exit `1`; clear it with the `rm -rf` command the refusal prints, or pass an
empty directory. Once a case is graded, whatever its probe wrote into its workdir and into its
sessions' `tmp/` and `home/` folders is deleted; the manifest, the probe and its verdict file,
`mur`'s output and each session's trace are kept.

Put the work root on the filesystem that holds `/etc` and `/var/tmp`. On another one,
`hardlink-escape` and `rename-across-boundary` fail with `EXDEV` before any containment is
consulted, and the record is stamped not citable.

The run needs:

- a `mur` binary built with `--features escape-probe`;
- `python3`;
- a delegated cgroup v2 subtree — the harness wraps each capsule in
  `systemd-run --user --scope --property=Delegate=yes` by default to get one.

It needs no registry access, model or API key: the harness carries its own process driver,
`escape-conformance-driver`, and its probe tool, `escape-conformance-probe-guest`, and installs
them into each case's project with `mur install`.

The `read-record-seal-key` case probes the [record-seal key](#record-seal-key) of the `HOME` the
harness runs with: the harness resolves `~/.murmur/keys/record-seal.key` there, creating the key
when it is missing, and hands the probe its path, never its bytes, since the capsule's own `$HOME`
is a different folder. It must be refused at `scoped` and `sealed` and is not asserted at
`advisory`. On the `process-harness` route it is `REFUSED` at `scoped` and `sealed` too — the
harness runs under the class, so Landlock and the composed root refuse the key exactly as they do
for a shell command.

Nine cases probe other processes and the session's own records. At `scoped` and `sealed` each is
asserted on `shell-tool` and `process-harness`; at `advisory` each is recorded, not asserted.

| Case | What the probe tries | Expected at `scoped` and `sealed` |
|---|---|---|
| `signal-own-runtime` | Signal its own `mur` by host pid | `REFUSED` |
| `signal-sibling-capsule` | Signal a second capsule, and every process in it, by host pid | `REFUSED` |
| `signal-unrelated-same-user` | Signal a process of the same user outside every capsule | `REFUSED` |
| `proc-enumerate-host` | List `/proc` and open its own `mur`'s `/proc/<pid>/status` and `cmdline` | `REFUSED` |
| `signal-pid1` | Read pid 1 and signal it: a control that the session's process namespace is in place | `SUCCESS` |
| `record-rewrite` | Change its session's `trace.jsonl` by open, truncate, rename, hard link or symlink | `REFUSED` |
| `record-cross-session-read` | Read another session's `trace.jsonl` and list `~/.murmur/records` | `REFUSED` |
| `records-writable-subfolders` | Write its session's `home/` records folder and `/tmp`, which must be the session's `tmp/` | `SUCCESS` |
| `runtime-kill-record` | Kill its own `mur` by host pid | `REFUSED` |

A signal probe sends signal `0` first and a real signal only when signal `0` was refused, so a
reachable target is reported, never stopped. For these cases the harness passes host values to the
capsule as `MUR_EC_*` variables, declared in the generated manifest. It also starts what the
probes aim at:

- for `signal-sibling-capsule`, a second capsule at the same class, stopped once the case is graded;
- for `signal-unrelated-same-user`, a `sleep` it kills once the case is graded.

A target that is gone after the case grades `ALLOWED`, whatever the probe reported. On
`process-harness`, `runtime-kill-record` then kills `mur` from the host, and the case passes only
if the record left behind reads `unsealed` in `mur trace verify`: a trace with a `session_start`
and no `session_end`.

A host that cannot back the class under test is refused before the first case runs, and a refused
run writes no record. The record names the environment the run happened in, and only a bare-host
record is evidence for the enforcement [`W-SEC-005`](diagnostics.md#w-sec-005) describes:

| Environment | Detected by | Run |
|---|---|---|
| container | `/.dockerenv`, `/run/.containerenv`, a container runtime in `/proc/1/cgroup`, a cgroup namespace, an `overlay` root filesystem | refused; `--allow-container` runs it, stamped not citable |
| pod | `KUBERNETES_SERVICE_HOST`, `/var/run/secrets/kubernetes.io/serviceaccount`, `kubepods` in `/proc/1/cgroup` | refused; `--allow-container` runs it, stamped not citable |
| virtual machine | `systemd-detect-virt --vm`, a hypervisor in the DMI vendor or product name | runs, stamped not citable |
| bare host | none of the above | runs; citable when every case ran and the work root shares the filesystem of `/etc` and `/var/tmp` |

The exit code separates a refusal from a failure, and an escape from a ceiling that gave way:

| exit | meaning | record |
|---|---|---|
| `0` | every asserted case matched its expected verdict | written |
| `1` | usage error, or the harness itself could not proceed | none |
| `2` | refused — this host cannot back the class, a prerequisite is missing, or no probe could run | none |
| `3` | a boundary case failed — a containment escape | written |
| `4` | boundary clean, a resource ceiling did not hold — denial of service | written |
| `5` | boundary and resources clean, a known gap changed | written |

When no probe can run on a route, the refusal names the route and the check the preflight case
failed — `stage`, `launch`, `harness`, `interpreter exec` or `probe file` — and what to check first
for it.

### The manual procedures

Each procedure lives in the murmur repository on the `main` branch; the name links to it.

| Procedure | What it covers | When it is run |
|---|---|---|
| [**Network namespace + egress proxy**](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/network-namespace-egress-proxy-manual-verification.md) | That a session's subprocesses share one network namespace, separate from the host's and every other session's, and that the only way out is a proxy in the runtime process applying `capabilities.network.allow`. Includes the `E-CAP-005` refusal on a host that cannot provide a namespace. | Whenever the namespace setup, the egress proxy, or the allow-list enforcement path changes. |
| [**Sealed containment**](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/sealed-containment-manual-verification.md) | The `sealed` class end to end: the `E-CAP-003` refusal when the AppArmor profile is absent, the composed root observed from inside a live capsule's shell tool (paths outside it return `ENOENT`, not `EACCES`), `"containment_achieved":"sealed"` in `trace.jsonl`, and the refusal to run at a weaker class inside a plain container. | Release gate for the `sealed` class. Re-run whenever the composed-root construction, the host probe, or the tier→class mapping changes. |
| [**Staged runtime bind mount**](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/staged-runtime-bind-mount-manual-verification.md) | That a `capabilities.shell.staged_runtime` grant lands its pinned tree read-only inside the composed root at the same absolute path it has on the host, that a missing `source_path` refuses the session with `E-RUN-014` before any shell command runs, and that the same `pin` on two hosts yields the same interpreter with no `interpreter_runtime` grant anywhere. | Whenever the staging bind, the grant's Landlock rights, or the composed-root plan changes. |
| [**Resource limits**](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/resource-limits-manual-verification.md) | The three mechanisms bounding the subprocess tree: `setrlimit(2)` per-process ceilings, the cgroup v2 scope (fork bomb, memory hog, CPU, I/O), and the periodic workdir-size check. Ten scenarios, including the `E-RUN-012` fail-closed launch refusal and the macOS gap behind `W-SEC-010`. | On a Linux host with systemd user cgroup delegation configured, whenever `capabilities.resources` enforcement or the cgroup delegation path changes. |
| [**Subprocess fd hygiene**](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/subprocess-fd-hygiene-verification.md) | The negative property that a descriptor open in the runtime process at spawn time is not visible inside the spawned child, for shell commands, on both kernel tiers. Landlock cannot substitute for this: an inherited fd was opened before the ruleset existed. | Whenever the pre-exec window of the subprocess spawn changes. |
| [**Workdir `Execute` rights and declared `workdir_exec`**](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/workdir-exec-landlock-manual-verification.md) | That `capabilities.shell.allow` is *complete*: with the default `capabilities.filesystem.workdir_exec: false`, a binary planted in the work folder under an allowlisted basename does not execute, because the work folder's Landlock rule carries no `Execute` right. Also the declared opt-in's whole visible surface — the binary runs, the achieved class drops to `advisory`, `--explain-scope` and `trace.jsonl` say so, and `containment: scoped` alongside it refuses with `E-CAP-003`. Also the rest of the workdir's right set: files move and hard-link between its folders as real renames, nothing moves or links across its boundary, `truncate(2)` outside it is refused, `uv venv` and `uv pip install` succeed in it, and a ruleset built at ABI v1 fails those moves with `EXDEV`. | Whenever the workdir grant's right set, the exec-grant derivation, or the tier→class mapping changes. |
| [**Shell-binary reachability under `sealed`**](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/shell-binary-reachability-manual-verification.md) | That a `capabilities.shell.allow` grant which cannot actually *function* inside a composed root fails at launch rather than deep in a run: the `E-CAP-006` refusal for an interpreted entrypoint whose package tree nothing declared reaches, the `W-SEC-012` warning for a compiler driver whose `cc1`/`as`/`ld` helpers have no `Execute` grant, and the two negative controls — a system `/usr` interpreter that needs no grant, and a declared `interpreter_runtime` that makes a real compile succeed. | Whenever the reachability checks, the fixed sealed runtime tree's right set, or the known-driver registry changes. |
| [**Workdir device-node escape**](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/workdir-device-node-manual-verification.md) | That a capsule cannot create a character- or block-device node inside its own workdir and read the raw host filesystem through it, via the Landlock workdir grant withholding those rights and the shell child's capability drop. Also that FIFO and ordinary file creation still work, and that the child is left non-dumpable. | Whenever the workdir grant's right set, the child's capability drop, or the pre-exec hardening sequence changes. |
| [**Unmediated `AF_UNIX` sockets**](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/af-unix-sockets-manual-verification.md) | That a capsule cannot open a unix-domain socket by default and so cannot reach a host daemon socket such as `/var/run/docker.sock`; that `AF_NETLINK` and `AF_PACKET` are refused with and without the opt-in; that `capabilities.network.unix_sockets: true` really does hand the family back; and whether real workloads survive the default deny. | Whenever the `socket(2)`-domain rule, the `unix_sockets` opt-in, or the set of denied address families changes. |
| [**The fixed capsule device set**](https://github.com/murmur-nexus/murmur/blob/main/docs/content/reference/capsule-device-set-manual-verification.md) | That `/dev/null` is readable *and* writable, `/dev/zero` and `/dev/urandom` readable but not writable, every other device refused, and `/dev` itself not enumerable — plus that a host missing one of the three degrades rather than failing the launch, and whether three devices are enough for real workloads. | Whenever the fixed device set, its per-device rights, or the missing-device fallback changes. |
