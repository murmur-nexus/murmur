# Resource Limits

`capabilities.limits` bounds the components the runtime runs; `capabilities.resources` bounds the
operating-system processes it spawns. Field types, defaults and validation for both blocks are in
the [manifest reference](manifest.md#field-capabilities); this page covers what enforces them, what
happens when one is crossed, and what each platform can enforce.

Both blocks are optional field by field, and an omitted block is the same as omitting every field
in it. What an omitted field means:

| Field | Omitted |
|---|---|
| `capabilities.resources.cpu_seconds` | No CPU-time limit: a process keeps the `RLIMIT_CPU` `mur` was started with |
| `capabilities.resources.cgroup_cpu_percent` | No CPU cap: the scope's `cpu.max` stays at the kernel's `max` |
| Every other field | Its default, listed in the [manifest reference](manifest.md#field-capabilities) |

A field declared as `0` is rejected when the manifest is parsed, before any component runs:

```
error[E-MAN-003]: murmur.yaml: invalid capability config for 'capabilities.limits.memory_bytes': must be greater than zero
```

---

## Execution limits { #execution-limits }

`capabilities.limits` bounds every component call — a capsule `run`, a tool or driver `run`, and
each hook lifecycle call — in wall-clock time and in the memory, table space and instances it may
take. See [Execution limits](../concepts/capsules.md#execution-limits) for how a deadline stops a
call that is computing and one that is waiting on the host.

```yaml
capabilities:
  limits:
    memory_bytes: 16777216   # 16 MiB
    table_elements: 10000
    instances: 100
    deadline_seconds: 30
```

| Field crossed | What happens |
|---|---|
| `deadline_seconds` | The call is stopped, whether it is computing or waiting on the host, and fails with `E-RUN-001` naming the deadline that fired. A call stopped while waiting on the host is recorded as [`call_deadline`](observability-schemas.md#call-deadline) |
| `memory_bytes`, `table_elements` | The growth is refused and the call fails with `E-RUN-001` naming the limit and the size it tried to reach |

Both are reported distinctly from a plain crash — see [CLI error codes](diagnostics.md#index).

A hook's own `artifacts:` entry can set `capabilities.limits.deadline_seconds` for that hook alone.
Its other `limits` fields are inert there and draw [`W-SEC-006`](diagnostics.md#w-sec-006).

| Call | Deadline |
|---|---|
| Capsule `run`, tool or driver `run` | `capabilities.limits.deadline_seconds`, else 600 |
| Hook lifecycle call | `capabilities.limits.deadline_seconds` on the hook's entry, else the capsule-wide value, else 30 |

## Host resource limits { #host-resource-limits }

`capabilities.resources` bounds the operating-system processes the runtime spawns:
`capabilities.shell.allow` binaries, whether a shell command or a WASM tool starts them, and
`capabilities.spawn.allow` sub-capsules. A capsule that cannot escape its containment can still
wedge the host it runs on by forking, allocating, opening files or writing without bound; this
block is what stops that.

```yaml
capabilities:
  shell:
    allow: [bash]
  resources:
    max_processes: 32
    max_open_files: 64
    cpu_seconds: 60
    cgroup_pids_max: 64
    workdir_max_bytes: 1073741824   # 1 GiB
```

The `Resources` block of [`mur run --explain-scope`](cli.md#mur-run) prints the value of every field
this session would run under, and whether the manifest declared it or the default applies.

To set a limit from a measured run, read
[`session_end.resources_used`](observability-schemas.md#resources-used) in that run's trace: the
peak the session reached against each limit.

Three mechanisms enforce the block, in descending order of portability:

| Mechanism | Fields | Platforms | Notes |
|---|---|---|---|
| `setrlimit(2)` ceilings, applied to each spawned process before it execs | `max_processes`, `max_open_files`, `max_file_size_bytes`, `cpu_seconds`, `memory_bytes` | Every platform | Set as hard limits, so a process cannot raise them from inside. `cpu_seconds` is the exception: the process gets `SIGXCPU` at `cpu_seconds` and `SIGKILL` one second later, so it can neither raise the bound nor run more than one second past it. With no `cpu_seconds`, `RLIMIT_CPU` is left as `mur` inherited it. A declared value above the ceiling `mur` itself inherited is clamped down to that ceiling rather than rejected. Core dumps are disabled outright, with no manifest field; see [No core dumps](#no-core-dumps). `max_processes` applies only to a process with no cgroup scope; see [`max_processes` by platform](#max-processes-headroom) |
| Two cgroup v2 scopes: the session cgroup around the whole subprocess tree, and the guest-worker cgroup around the guest workers; see [What the cgroup limits bound](#cgroup-placement) | `cgroup_memory_bytes`, `cgroup_pids_max`, `cgroup_cpu_percent`, `cgroup_io_bytes_per_sec` | Linux only | The only bound that applies to a tree in aggregate. `cgroup_memory_bytes` is each scope's `memory.max`, and its `memory.swap.max` is `0`, so the ceiling bounds the tree's whole footprint rather than only its resident memory. On a kernel built without swap support, or booted with swap accounting off, a scope has no `memory.swap.max`: the launch proceeds with swap unbounded, and [`mur doctor`](cli.md#doctor-memory-bound) reports it. `cgroup_pids_max` is the process bound for a subprocess in a scope: it counts only the capsule's own tree, where `RLIMIT_NPROC` counts every thread the user account owns on the host. `cgroup_cpu_percent` is the scope's `cpu.max`, written only when declared |
| A periodic workdir-size check | `workdir_max_bytes` | Every platform | The [work folder](workdir.md#work-folder-ceiling), the [session's temporary folder](containment.md#temp-folder) and its [home folder](containment.md#home-folder) are walked every 250 ms (longer when a walk itself is slow) and their sizes summed, and once more, synchronously, before the session's final status is decided. The cadence has no manifest field: it decides how far past the ceiling a writer gets, never whether the breach is reported. A breach kills every process in the session's cgroup scope, and ends the session with `E-RUN-013` — `work folder, $HOME and $TMPDIR together grew to <N> bytes, past the <M> byte ceiling (capabilities.resources.workdir_max_bytes)` — and blocks any further subprocess. The breach's `logs/bootstrap.log` line appends `; measured: <work folder>, <tmp>, <home>` |

### `memory_bytes` and `cgroup_memory_bytes` { #address-space-and-memory }

The two memory fields bound different things:

| Field | Bounds | Mechanism |
|---|---|---|
| `memory_bytes` | Each process's address space: what it reserves, used or not | `RLIMIT_AS` on Linux, `RLIMIT_DATA` on macOS |
| `cgroup_memory_bytes` | The memory the whole subprocess tree actually uses, and separately the memory the guest workers use | The `memory.max` of the session cgroup and of the guest-worker cgroup; see [What the cgroup limits bound](#cgroup-placement) |

`memory_bytes` defaults to 34359738368 (32 GiB): 128 MiB of address space for each of the 256
tasks `cgroup_pids_max` allows by default. Every thread a process starts reserves address space for
its stack and, under glibc, for a malloc arena once it allocates. A program that starts a thread
per core, such as the `rust-lld` linker, reserves more the more cores the host has. At the
defaults, such a program on Linux reaches `cgroup_pids_max` before `memory_bytes`, and the memory
it actually uses counts against `cgroup_memory_bytes`.

A build whose tasks outnumber `cgroup_pids_max` — on a host with far more cores, or running many
links at once — fails with `resource_limit: cgroup_pids_max` (see
[Which limit a subprocess hit](#which-limit)). Raise `cgroup_pids_max` for it, and `memory_bytes`
by 128 MiB per added task when one process starts most of those threads.

Runtimes that reserve far more address space than they use fail under `memory_bytes` well below
their real memory use: V8, the engine in `node`, fails with `Cannot allocate Wasm memory` below
32 GiB, and the JVM fails to start its heap. For those, keep `memory_bytes` at 32 GiB or above —
`68719476736` (64 GiB) runs `node` — and cap RAM with `cgroup_memory_bytes`. A capsule whose
`capabilities.shell.allow` names `node` or `nodejs` under a declared limit below 32 GiB draws
[`W-RUN-010`](diagnostics.md#w-run-010).

### What the cgroup limits bound { #cgroup-placement }

On Linux, a launch that needs a cgroup scope builds two capsule cgroups under the delegated base.
Where `mur` itself lives depends on the base:

| Base | `mur`'s cgroup |
|---|---|
| A [delegated parent](#delegated-parent): `<parent>/murmur-<pid>-p`, which `mur` creates | The cgroup its launcher started it in, a sibling of `murmur-<pid>-p`. `mur` never enters `murmur-<pid>-p` |
| A systemd scope, a [delegated scope](#delegated-scope) or an inherited cgroup | `<base>/murmur-supervisor`, beside the capsule cgroups |

| cgroup | Holds | Declared limits |
|---|---|---|
| The supervisor's cgroup (above) | `mur`, its scope watchers and the session's network-namespace holders | None |
| `<base>/murmur-<session_id>-<pid>-<n>`, the session cgroup | Shell commands, `murmur:process` programs, a `transport: process` harness and every process they start | `memory.max` from `cgroup_memory_bytes`, `memory.swap.max` `0`, `pids.max` from `cgroup_pids_max`, `cpu.max` when `cgroup_cpu_percent` is declared, `io.max` from `cgroup_io_bytes_per_sec` ([best effort](#io-max-report)) |
| `<base>/murmur-<session_id>-workers-<pid>-<n>`, the guest-worker cgroup | The [guest workers](../concepts/guest-workers.md) `driver`, `tools` and `hooks`, and the process each one is started through | The same `memory.max`, `memory.swap.max`, `pids.max` and `cpu.max`; no `io.max` |

Each of the two capsule cgroups carries the declared values on its own: a capsule's commands may
use up to `cgroup_memory_bytes`, and its guest workers up to `cgroup_memory_bytes` more, so the
capsule as a whole stays under twice each declared value. A fork bomb or a memory hog among the
shell commands therefore cannot stop the driver. `mur` itself runs outside every declared limit.
`cgroup_io_bytes_per_sec` bounds the session cgroup only.

Under a delegated parent, a limit an operator puts on the launcher's own cgroup also bounds every
`mur` started from it, with their watchers and holders. It never reaches the capsule cgroups, which
sit in `murmur-<pid>-p`, a sibling subtree:

- `memory.max` and `pids.max` on the launcher's cgroup count only what is in it, and the page cache
  `mur` writes is charged there, never to a capsule cgroup.
- A process `mur` starts for a capsule counts against the launcher's cgroup until it moves itself
  into its capsule cgroup, before it runs any capsule code. A full `pids.max` there makes that
  start fail with an error; the process never runs outside its capsule cgroup.
- Under CPU saturation the launcher's cgroup is one sibling among the launches' `murmur-<pid>-p`
  for `cpu.weight`. At the default 100 every `mur` together gets one launch's share, and busy
  capsules can slow their supervisors: a `mur stop`, a cancel or a child's deadline then takes
  longer than asked. The launcher's cgroup belongs to the operator and `mur` never writes to it; a
  higher weight there, such as `echo 10000 > "$U/launcher/cpu.weight"` after the controllers are
  turned on in [the launcher script](../how-to/prepare-a-server-for-many-capsules.md#delegated-parent),
  keeps the supervisors' share as launches grow.

On every other base `mur` sits in `murmur-supervisor`, which carries no limit, inside the scope or
cgroup that holds the capsule cgroups.

A capsule with no way to run a subprocess gets neither capsule cgroup: a script capsule with no
artifacts and no `capabilities.shell.allow` or `capabilities.spawn.allow` runs its component in a
`driver` worker bounded by [`capabilities.limits`](#execution-limits) alone.

The guest-worker cgroup is created before the first guest worker starts. A host that cannot
create it, or refuses one of its limit writes, refuses the launch with
`E-RUN-012` naming its path. It is removed once the workers have
exited, and killed with everything in it if `mur` dies.

`cgroup_pids_max` counts threads. Each worker runs a fixed number of them:

| Worker | Most tasks it puts in the guest-worker cgroup |
|---|---|
| `driver` | 13 |
| `tools` | 22 |
| `hooks` | 13 |
| All three | 48 |

Each count is the worker's main thread, its timer thread, a standard-input reader, the process it
is started through, its request threads (4 for `tools`, 2 for the others) and its file-work
threads (14 for `tools`, 7 for the others); file work past that bound waits its turn. A declared
`cgroup_pids_max` of 64 leaves headroom over all three. Below 48, the kernel may refuse a worker a
thread; the run then fails with [`E-RUN-065`](diagnostics.md#e-run-065) or
[`E-RUN-066`](diagnostics.md#e-run-066) naming `capabilities.resources.cgroup_pids_max`.

[`mur run --explain-scope`](cli.md#mur-run) prints a `bounds:` line under every field of its
`Resources` block naming the processes that field bounds on this host. For a capsule that gets no
cgroup, the four `cgroup_*` lines read `nothing: this capsule declares no way to run a subprocess,
so a launch creates no cgroup for it`.

### No core dumps { #no-core-dumps }

Every process a capsule spawns runs with `RLIMIT_CORE` at one byte, except under `unconfined`,
which keeps the limit `mur` inherited. The limit has no manifest field. On Linux that value stops
a core dump under any `kernel.core_pattern`:

- **A file name, such as `core`:** the crashed process writes no core file, because a dump smaller
  than one page is never written.
- **A program, a pattern that starts with `|`, such as Ubuntu's apport or systemd-coredump:** the
  crashed process is never handed to the program. The kernel ignores `RLIMIT_CORE` for a program,
  except that at one byte it aborts the dump and logs `RLIMIT_CORE is set to 1, aborting core`.

The crashed process exits at once, and the command that ran it gets its signal status.

The limit is clamped to the hard `RLIMIT_CORE` `mur` inherited. Under an inherited hard limit of
`0`, a host whose `kernel.core_pattern` names a program still receives the dump, and the crashed
process waits until that program has read the dump or closed its input.

### `max_processes` by platform { #max-processes-headroom }

`RLIMIT_NPROC` counts everything the user account owns on the host rather than the processes in the
capsule's tree, so `max_processes` is headroom above that count, and only where no cgroup scope
bounds the tree:

| Subprocess | Process bound | Effect of `max_processes` |
|---|---|---|
| Linux, in a cgroup scope (every capsule that can spawn a subprocess) | `cgroup_pids_max`, counted over the capsule's own tree | None. The subprocess keeps the `RLIMIT_NPROC` that `mur` inherited |
| Linux, with no cgroup scope | `RLIMIT_NPROC` | The account's thread count at that spawn, plus `max_processes` |
| macOS | `RLIMIT_NPROC` | The account's process count at that spawn, plus `max_processes` |

The count is taken at each spawn, so threads and processes the rest of the host starts during a
session do not use up the capsule's headroom.

On a Linux kernel tier each running command holds one task more than the program itself: a relay
outside the session's [PID namespace](containment.md#capsule-proc) that waits for it. The relay
counts against `cgroup_pids_max`, or against `max_processes` where no scope bounds the tree.

### Platform behavior { #platform-behavior }

**Linux.** A capsule that can spawn any subprocess refuses to launch with `E-RUN-012` when the
host cannot delegate a cgroup, rather than running that tree with no aggregate ceiling. A capsule
can spawn a subprocess when it declares `capabilities.shell.allow` or `capabilities.spawn.allow`,
or has any `runtime: tool`, `runtime: driver` or `runtime: hook` artifact or a non-empty
`capabilities.install.tool`, each of which runs in a [guest worker](../concepts/guest-workers.md)
process. On launch, `mur` first checks whether it already sits in a
[delegated parent](#delegated-parent) cgroup its own uid owns, or directly in a
[delegated user scope](#delegated-scope) the systemd user manager confirms, or in a delegated
[system unit](#delegated-system-unit) the systemd system manager confirms, and takes it when
every check passes, without asking systemd for a scope. A `mur` whose cgroup is a system unit stays
in it: it is never attached to a persistent user scope and never asks the user manager for a scope
of its own, and uses the cgroup it is in. Otherwise, when
[`cgroup.user_scope`](config.md#cgroup) names a [persistent user scope](#persistent-user-scope)
that passes its checks, the user manager attaches `mur` to it. Otherwise it asks the systemd user session for a fresh delegated
scope of its own — the same mechanism rootless Podman and Docker use — so it works from an
ordinary shell without any setup. What happens next depends on how systemd answers:

| systemd | `mur` |
|---|---|
| Moves `mur` into the scope within 30 s of the request | Builds the session's cgroup under that scope |
| Is unreachable, or refuses the request | Uses the cgroup it inherited |
| Accepts the request but does not move `mur` within 30 s | Stops the unit, then uses the cgroup it inherited; a refusal then names the unit it gave up on |
| Does not answer the request within 30 s, does not confirm the stop within 5 s, or moves `mur` into the unit while stopping it | Refuses with `E-RUN-012` |

An inherited cgroup must itself carry `Delegate=yes` for `memory pids cpu io` (for example, by
running under a unit configured that way, or via `systemd-run --user --scope
--property=Delegate=yes`); otherwise the launch refuses with `E-RUN-012`. A capsule with none of
these, such as one made only of skills, is never blocked. A refusal after nothing was adopted
ends with `; no delegated parent was adopted: <reason>`, followed by
[the `systemd-run` hint](#delegated-scope-hint) when it applies. See
[Verification](containment.md#verification) for how these bounds are checked by hand.

`mur` confirms it may create a child cgroup under the delegated base by asking the kernel for write
and search permission on it, without creating one.

To learn which setup a host is in before launching, run `mur doctor` in the project: its
[`Cgroup scope`](cli.md#doctor-cgroup-scope) block names the setup (systemd user manager, login
session, system unit or another cgroup), where a launch takes its scope from, whether a delegated
parent or a delegated scope would be adopted, and the open-file limit. On a host where a launch gets no scope it also
prints the cause and the commands that fix it, which `E-RUN-012` repeats as `this host: <cause>`
and its hint.

#### Delegated parent { #delegated-parent }

A launcher that starts hundreds of capsules at once can give `mur` a cgroup to build under
directly, so no launch asks the systemd user manager for a scope and no session bus is needed.
The operator provides the parent once:

1. Run the launcher in a system unit with `Delegate=yes` and `User=` set to the uid that runs
   `mur`, for example `systemd-run --uid=<user> -p Delegate=yes <launcher>`.
2. Have the launcher move itself into a leaf of the unit's cgroup, such as `<unit>/launcher`.
3. Enable `memory pids cpu` for the unit's children, and `io` as well when a capsule declares
   `cgroup_io_bytes_per_sec`: write `+memory +pids +cpu +io` to the unit cgroup's
   `cgroup.subtree_control`.

A `mur` started from the launcher then creates `<unit>/murmur-<pid>-p` and builds the
[two capsule cgroups](#cgroup-placement) inside it:
`murmur-<pid>-p/murmur-<session_id>-<pid>-<n>` for the session's subprocesses and
`murmur-<pid>-p/murmur-<session_id>-workers-<pid>-<n>` for its guest workers, both with the
declared limits. `mur` never moves: it stays in the launcher's cgroup for the whole run, and no
`murmur-supervisor` cgroup is created. Adoption is confirmed by `<unit>/murmur-<pid>-p` existing
while a launch runs. `mur run --explain-scope` prints `cgroup scope: delegated`, as it does for a
systemd scope.

The parent is the cgroup above the one `mur` starts in. It is adopted only when every check
passes, in this order; the first that fails is the reason it is declined:

| # | Check | Decline reason |
|---|---|---|
| 1 | `/proc/self/cgroup` has a `0::` line | `no cgroup v2 unified hierarchy` |
| 2 | `mur`'s cgroup is not the root of the visible hierarchy | `this process's cgroup has no parent` |
| 3 | The parent is not the hierarchy's true root cgroup | `parent is the root cgroup` |
| 4 | The parent directory is owned by `mur`'s effective uid | `parent not owned by this uid` |
| 5 | The parent is not named `user@<n>.service` | `parent is a systemd user manager's own cgroup` |
| 6 | The parent is the root of the visible cgroup mount, or its own parent is not owned by this uid, or the systemd user manager confirms it | `parent is not a delegation boundary: its parent is also owned by this uid` |
| 7 | The parent's `cgroup.subtree_control` lists `memory`, `pids` and `cpu`, and `io` when the capsule declares `cgroup_io_bytes_per_sec` | `parent does not enable <missing>` |
| 8 | `mur`'s own `cgroup.controllers` lists the same | `this process's cgroup does not list <missing>` |

`<missing>` names the absent controllers comma-joined in the order `memory,pids,cpu,io`. Check 6
keeps a launch from a desktop terminal on the systemd scope: under a systemd user manager every
cgroup below `user@<uid>.service` is owned by the user, though the manager never delegated it. It
passes in three ways:

| Parent | Passes check 6 because |
|---|---|
| A system unit | `system.slice` above the unit is owned by root |
| The root of a cgroup namespace rooted at a delegated cgroup | it is the root of the visible mount |
| A unit strictly below `user@<uid>.service`, such as a `systemd-run --user --scope -p Delegate=yes` scope | the systemd user manager confirms it is a unit of this user with `Delegate=yes` and the needed controllers, asked over the session bus as in [Delegated scope](#delegated-scope-questions) |

The user manager is asked only when the owner shows no boundary, the parent lies strictly below
`user@<uid>.service`, and its name does not start with `murmur-`. When it was asked and does not
confirm, the reason gains the failed question:
`parent is not a delegation boundary: its parent is also owned by this uid, and the systemd user
manager does not confirm it: <question>`. A `mur` started by another `mur` under an adopted parent
starts in the launcher's cgroup too and adopts the parent with a `murmur-<pid>-p` of its own. One
started from inside a capsule cgroup, whose parent is a `murmur-*` cgroup, is never asked about and
declines at check 6. Nothing a capsule can write takes part in the checks, and no setting forces or
disables adoption.

One more reason declines a parent that passed the checks: `could not create <path>: <error>`. A
`murmur-<pid>-p` left by an earlier process with the same pid that cannot be removed declines with
`<path> already exists and could not be removed: <error>`. A declined parent leaves the launch
on the systemd path in the table above.

`mur` removes its own `murmur-<pid>-p` at exit: it kills what is left inside and removes the tree,
moving nothing, since `mur` was never inside. A launch killed by a signal cannot, and its
`murmur-<pid>-p` stays, unpopulated. A launch reads only its own name: it creates
`<parent>/murmur-<pid>-p` without listing the parent. What removes the cgroups other launches
left:

| Remover | When | Removes |
|---|---|---|
| The launch whose own `murmur-<pid>-p` already exists | A dead launch with the same pid left it: pids have wrapped | Every empty `murmur-<pid>-p` under the parent whose process is gone, its own stale name among them |
| [`mur cgroup sweep`](cli.md#mur-cgroup-sweep) | An operator runs it | Every empty `murmur-<pid>-p` under the parent whose process is gone |
| The unit's stop | The unit ends | Everything left |

Both sweeps use `rmdir` alone: a populated cgroup refuses with `EBUSY` and stays, a cgroup named
for a live process is skipped, no other name is matched (the launcher's cgroup included), and no
process is killed or moved. `mur doctor` names every stale
`murmur-<pid>-p` under the parent on the `stale cgroups:` line of its `Cgroup scope` block and in
[`cgroup_host.delegated_parent.stale_cgroups`](cli.md#doctor-cgroup-scope).

Where an adopted parent differs from a systemd scope:

- **Where `mur` lives.** In the launcher's cgroup, bounded by whatever limit the operator put on it,
  at whatever `cpu.weight` the operator gave it, rather than in a `murmur-supervisor` leaf with no
  limit.
- **Cgroups the kernel keeps after a launch.** None: no launch removes a cgroup `mur` was in. A
  systemd scope per launch leaves its scope and its `murmur-supervisor` leaf held by the kernel for
  a while after each launch.
- **`pids.max` above the session cgroup.** A systemd scope carries systemd's default `pids.max`;
  `murmur-<pid>-p` shows `max`, and the unit's own `TasksMax` applies one level up. Neither is a
  declared capsule limit.
- **A declined parent with the session bus visible.** The launch takes the systemd path, which
  moves it out of the unit into a user manager scope: contained, but no longer bounded by the
  unit's own limits.
- **After `SIGKILL` of `mur`.** `murmur-<pid>-p` stays until `mur cgroup sweep`, the unit's
  stop, or a later launch that gets the same pid; `mur doctor` names it meanwhile.

The declared limits sit on the session cgroup and the guest-worker cgroup in both.

The whole setup on a fresh server, with the script and the `systemd-run` command, is in [How to prepare a server to launch many capsules at once](../how-to/prepare-a-server-for-many-capsules.md#delegated-parent).

#### Delegated scope { #delegated-scope }

An operator without root can have `mur` build its cgroups in a scope the systemd user manager
delegates, so no launch asks the user manager for a scope of its own:

| Shape | Started with | Where `mur` sits | What is adopted |
|---|---|---|---|
| One launch | `systemd-run --user --scope -p Delegate=yes mur run …` | directly in `…/run-<id>.scope` | `mur`'s own cgroup: `mur` moves into `<scope>/murmur-supervisor` and builds the session's cgroups beside it, as in a scope it asked for |
| One launch as a system service | `systemd-run -p Delegate=yes … mur run …`, as [`mur deploy run`](cli.md#deploy-service) starts a capsule | directly in `/system.slice/<name>.service` | `mur`'s own cgroup, as for one launch, once the systemd system manager confirms it ([Delegated system unit](#delegated-system-unit)) |
| Many launches | `systemd-run --user --scope -p Delegate=yes bash delegated-launch.sh <launcher>` | in a leaf the launcher moved into, `…/run-<id>.scope/launcher` | the scope as a [delegated parent](#delegated-parent): each launch creates `<scope>/murmur-<pid>-p` |

A scope that holds the launcher cannot hand controllers to cgroups below it, so a burst of
launches needs the second shape; the first serves one `mur` per scope. `mur doctor` started in the
first shape says so on its `bursts:` line and warns with [`W-RUN-018`](diagnostics.md#w-run-018).
The whole setup is in
[How to prepare a server to launch many capsules at once](../how-to/prepare-a-server-for-many-capsules.md#user-scope).

`mur`'s own cgroup is adopted when the [delegated parent](#delegated-parent) is not and every check
below passes, in this order; the first that fails is the reason:

| # | Check | Decline reason |
|---|---|---|
| S1 | `mur`'s cgroup lies strictly below `user@<uid>.service`, or is a system unit: outside `/user.slice/`, ending in a `.service` or `.scope` | `mur's cgroup is not in this user's systemd user manager` |
| S2 | Its name does not start with `murmur-` | `mur's cgroup is one mur created for another launch` |
| S3 | Its directory is owned by `mur`'s effective uid | `mur's cgroup is not owned by this uid` |
| S4 | Its `cgroup.controllers` lists `memory`, `pids` and `cpu`, and `io` when the capsule declares `cgroup_io_bytes_per_sec` | `mur's cgroup does not list <missing>` |
| S6 | The systemd user manager confirms it; for a system unit, the systemd system manager | `the systemd user manager does not confirm mur's cgroup: <question>`; `system manager` for a system unit |
| S5 | Its `cgroup.procs` lists no process but `mur` and its guest workers | `mur's cgroup holds processes other than this launch, so it cannot hand controllers to cgroups below it` |

S6 comes before S5, so a terminal's or login's scope, which holds other processes and answers
`Delegate=no`, is declined for its `Delegate` answer. A `cgroup.procs` that cannot be read
declines with `could not read mur's cgroup.procs`.

##### The questions { #delegated-scope-questions }

`mur` asks the systemd user manager over the session bus (`$DBUS_SESSION_BUS_ADDRESS`, else
`$XDG_RUNTIME_DIR/bus`), once per process, about the parent and its own cgroup together. The
questions are reads: no unit is created, started, stopped or changed. Connecting and every call
together are bounded at 2 s. Any error, timeout, missing property or property of another type
fails the question.

| # | Question | Asked with | Failed question text |
|---|---|---|---|
| Q1 | Is there a session bus? | the address lookup above | `no session bus to ask the systemd user manager` |
| Q2 | Does it answer? | connecting and the calls below, within 2 s | `the systemd user manager did not answer within 2 s`, or `could not ask the systemd user manager: <error>` |
| Q3 | Is `org.freedesktop.systemd1` on that bus this uid's user manager? | `org.freedesktop.DBus.GetConnectionUnixUser` | `org.freedesktop.systemd1 on the session bus is not owned by uid <uid>` |
| Q4 | Does one of its units own this exact cgroup? | `GetUnit` on the cgroup's last component, then the unit's `ControlGroup` | `no unit of the systemd user manager owns <relative path>` |
| Q5 | Does that unit have `Delegate=yes`? | the unit's `Delegate` | `unit <name> does not have Delegate=yes` |
| Q6 | Does it delegate every controller the capsule needs? | the unit's `DelegateControllers` | `unit <name> does not delegate <missing>` |

Q4 accepts `.scope`, `.service` and `.slice` units, and a `ControlGroup` equal to the cgroup's path
in `/proc/self/cgroup`. A cgroup that is not strictly below `user@<uid>.service`, or whose name
starts with `murmur-`, is never asked about, and a system unit or cgroup namespace passes check 6
without any connection. A confirmed parent must still pass checks 7 and 8, and a confirmed own
cgroup S4 and S5, which read the controllers the kernel actually provides. No setting forces or
disables adoption.

##### Delegated system unit { #delegated-system-unit }

When `mur`'s own cgroup is a system unit (S1's second case) whose name does not start with
`murmur-`, `mur` asks Q4 to Q6 of the systemd **system** manager instead, over the system bus
(`$DBUS_SYSTEM_BUS_ADDRESS`, else `/run/dbus/system_bus_socket`), with one more connection bounded
at 2 s. No other cgroup asks the system manager anything.

| # | Question | Failed question text |
|---|---|---|
| Q1 | Is there a system bus? | `no system bus to ask the systemd system manager` |
| Q2 | Does it answer? | `the systemd system manager did not answer within 2 s`, or `could not ask the systemd system manager: <error>` |
| Q3 | Is `org.freedesktop.systemd1` on that bus owned by uid 0? | `org.freedesktop.systemd1 on the system bus is not owned by uid 0` |
| Q4 to Q6 | As for the user manager | `no unit of the systemd system manager owns <relative path>`, then Q5 and Q6's texts |

This is how a root `mur` adopts the service [`mur deploy run`](cli.md#deploy-service) starts it in:
root owns every cgroup, so no owner shows a delegation boundary, and the system manager's answer
does. `mur doctor` names the route on its `delegated scope:` line,
`(the systemd system manager confirms <unit> has Delegate=yes)`. A system unit the system manager
does not confirm is declined, and `mur` builds under the cgroup it is in or refuses with `E-RUN-012`;
it never leaves the unit.

##### When nothing is adopted { #delegated-scope-hint }

The decline reason is the parent's, followed by
`; mur's own cgroup was not adopted either: <S reason>` when the own cgroup got past S1 and S2. A
cgroup namespace and a nested launch keep the parent's reason alone. The launch then asks the user
manager for a scope of its own, as in [Platform behavior](#platform-behavior), unless `mur`'s
cgroup is a system unit.

`mur doctor`'s `delegated scope:` line and an `E-RUN-012` decline end with
`; start mur with systemd-run --user --scope -p Delegate=yes <mur command> to have its scope adopted`
when every one of these holds:

1. Nothing was adopted.
2. The own cgroup declined at S1, or at Q4 or Q5 of S6, and is not a system unit.
3. A session bus is reachable.
4. The user manager's cgroup lists `memory`, `pids` and `cpu`, and `io` when the capsule declares
   `cgroup_io_bytes_per_sec`.

When the user manager confirms the parent or `mur`'s own cgroup but the launch still does not
adopt it, for example because the scope holds another process, the `mur` the operator started
prints once on stderr:

```text
[capsule-runtime] warning: the systemd user manager confirms <unit> has Delegate=yes, but this launch did not adopt it (<reason>), so it asks the user manager for a scope of its own — see https://docs.murmur.nexus/reference/resource-limits/#delegated-scope
```

A launch from a desktop terminal or login, whose units answer `Delegate=no`, prints no warning.

**macOS and other non-Linux hosts.** No cgroup can exist, so the launch proceeds with rlimits alone
and [`W-SEC-010`](diagnostics.md#w-sec-010) names the residual gap: no aggregate bound across the
tree, and no per-process memory bound either, because macOS has no `RLIMIT_AS` and its kernel does
not enforce `RLIMIT_DATA`.

#### Persistent user scope { #persistent-user-scope }

An operator without root can install one delegated user unit once and name it in
`~/.murmur/config.yaml`:

```yaml
cgroup:
  user_scope: capsules.service
```

A launch that would otherwise ask the systemd user manager for a scope of its own is then attached
by the user manager to the unit's `launches` leaf, and builds its capsule cgroups under the unit as
under a [delegated parent](#delegated-parent). Per launch there is no transient unit, no systemd
job, no unit stop, and no removed cgroup left behind. The setting is off by default; unset, a
launch never asks about any unit.

Where it sits among the routes, first that applies:

| # | Route | Asks the user manager |
|---|---|---|
| 1 | The [delegated parent](#delegated-parent) `mur` sits in | Only to confirm a parent below `user@<uid>.service` |
| 2 | `mur`'s own cgroup as a [delegated scope](#delegated-scope) | To confirm it |
| 3 | The persistent user scope `cgroup.user_scope` names | To confirm it, then one attach |
| 4 | A transient scope of its own ([Platform behavior](#platform-behavior)) | One scope per launch |

A launch that takes route 1 or 2 is never attached to the unit. Its read-only questions about the
unit go in the same batch as the route 1 and 2 questions, so they are asked unless the delegated
parent passes check 6 by its owner alone.

The unit's shape, which the setup `mur doctor` prints creates:

| Cgroup | Holds |
|---|---|
| `<unit>/holder` | The unit's one process, a `sleep` that keeps it running |
| `<unit>/launches` | Every attached `mur` |
| `<unit>/murmur-<pid>-p/…` | Each launch's [two capsule cgroups](#cgroup-placement), with the declared limits |

The unit is used only when every check passes, in this order; the first that fails is the reason
it is not. `<cgroup>` and `<leaf>` are absolute paths under the cgroup2 mount; the controllers are
`memory`, `pids` and `cpu`, and `io` when the capsule declares `cgroup_io_bytes_per_sec`;
`<missing>` names the absent ones comma-joined in the order `memory,pids,cpu,io`.

| # | Check | Reason |
|---|---|---|
| U1 | The name is not empty, has no `/`, and ends `.service` or `.scope` | `cgroup.user_scope <name> is not a .service or .scope unit name` |
| U2 | The name does not start with `murmur-` | `cgroup.user_scope <name> starts with murmur-, the prefix of the cgroups mur creates and removes itself` |
| U3 | The user manager was asked | `the systemd user manager was not asked about <unit>: mur's parent cgroup is a delegation boundary this uid owns` |
| U4 | The bus answers as this uid's user manager | Q1 to Q3's texts in [The questions](#delegated-scope-questions) |
| U5 | The unit is loaded, running, and its `ControlGroup` lies strictly below `user@<uid>.service` | `no unit <name> is loaded in the systemd user manager`, `unit <name> has no cgroup: it is not running`, or `unit <name> is not in this user's systemd user manager` |
| U6 | Its `Delegate` is `true` | `unit <name> does not have Delegate=yes` |
| U7 | Its `DelegateControllers` lists the controllers | `unit <name> does not delegate <missing>` |
| U8 | Its cgroup is owned by `mur`'s effective uid | `<cgroup> is not owned by uid <uid>` |
| U9 | Its `cgroup.subtree_control` enables the controllers | `<cgroup> does not enable <missing> for the cgroups below it` |
| U10 | Its `cpu.weight` is at most 100 | `unit <name> has cpu.weight <n>, above the default 100, so its launches together would outweigh the owner's other processes`, or `could not read <cgroup>/cpu.weight` |
| U11 | `<cgroup>/launches` is a directory owned by `mur`'s effective uid | `<leaf> does not exist`, or `<leaf> is not owned by uid <uid>` |
| U12 | The leaf's `cgroup.controllers` lists the controllers | `<leaf> does not list <missing>` |

U1 and U2 are judged before anything is asked. U4 to U7 are asked with the parent's and own
cgroup's questions, in the same read-only batch bounded at 2 s: `GetUnit(<name>)`, then the unit's
`ControlGroup`, `Delegate` and `DelegateControllers`. When every check passes, `mur` sends one
request, `AttachProcessesToUnit(<unit>, "/launches", <mur and its guest workers>)`, and waits up to
30 s for `/proc/self/cgroup` to name the leaf. It then adopts the unit's cgroup as its delegated
parent, the user manager's answer standing in for check 6. Each step can still fail:

| Step | Reason |
|---|---|
| The user manager answers the attach with an error | `the systemd user manager refused to attach this launch to <unit>: <error>` |
| `mur` is not in the leaf within 30 s | `the systemd user manager did not attach this launch to <unit> within 30 s` |
| The unit's cgroup is declined as the delegated parent | `this launch was attached to <leaf>, but <unit>'s cgroup was declined as its delegated parent: <reason>` |

On any failed check or step, the launch asks for a scope of its own, as without the setting, and
the `mur` the operator started prints once on stderr:

```text
[capsule-runtime] warning: cgroup.user_scope names <unit>, but this launch is not attached to it (<reason>), so it asks the systemd user manager for a scope of its own — see https://docs.murmur.nexus/reference/resource-limits/#persistent-user-scope
```

A launch refused with `E-RUN-012` after that adds `; cgroup.user_scope <unit> was not used:
<reason>` after the decline clause. The containment class and the tier are never changed by the
setting.

What `mur` writes and never writes:

| `mur` | Under the unit |
|---|---|
| Creates and removes | Its own `<unit>/murmur-<pid>-p` and the capsule cgroups inside it, as under any delegated parent |
| Never creates, starts, stops or removes | The unit, `holder` or `launches` |
| Never writes | Any control file of the unit or the leaf |

A launch's exit and [`mur cgroup sweep`](cli.md#mur-cgroup-sweep) remove only `murmur-<pid>-p`
directories, never `launches` or `holder`. Stopping the unit kills every launch attached to it, so
remove it only when no launch runs.

**CPU priority.** The leaf carries no CPU weight, priority or limit of its own. All the launches
attached to the unit share the unit's one weight, 100 by default, against the owner's other
processes: less CPU in total than per-launch scopes, each of which gets weight 100, never more. U10
declines a unit whose weight is above 100.

**Memory charged to the leaf.** Pages a `mur` touches, such as the file cache of the binary and the
artifacts it reads, are charged to `launches`, the cgroup it lives in. File pages stay charged
until the kernel reclaims them or the file is deleted; they are reclaimable and bounded by the
host's memory. A memory limit belongs on the unit (`MemoryHigh=`, which bounds every capsule under
it too) or on the user's slice, never on the leaf. The count of memory cgroups stays constant,
where per-launch scopes leave two removed cgroups per launch for the kernel to free.

**What a capsule can reach of it.** Nothing in the unit is granted to a capsule:

| Tier | `/sys/fs/cgroup` |
|---|---|
| `sealed` | Not in the composed root; a `host_paths` entry under `/sys` is refused with [`E-CFG-004`](diagnostics.md#e-cfg-004), and `mount` is denied by seccomp |
| `scoped` | No Landlock grant under `/sys` from `mur`; a capsule's own [`interpreter_runtime`](containment.md#library-grant-reach) entry can name a `/sys` folder to read and run, never to write |
| `advisory`, `unconfined` | As without the setting: the user's own cgroups, reachable as the user |

The setup, with a `.service` that survives a reboot, is in
[How to prepare a server to launch many capsules at once](../how-to/prepare-a-server-for-many-capsules.md#persistent-user-scope).

### Whether the I/O ceiling applied { #io-max-report }

`cgroup_io_bytes_per_sec` is the one cgroup limit whose failure does not refuse a launch.
`memory.max`, `pids.max`, `cpu.max` when `cgroup_cpu_percent` is set, and `memory.swap.max`
wherever the kernel has it, are settable on any cgroup v2 host once the controllers are delegated,
so a failure there means the bound genuinely does not exist and the session must not start. `io.max` names a block device by
`MAJ:MIN`, and a filesystem with no block device behind it — tmpfs, overlayfs, FUSE and network
mounts — has none to name. A capsule that saturates disk
bandwidth is slow; one that exhausts memory or pids is fatal.

Every session reports what became of the ceiling, in an `io_max` object carried by
`mur run --explain-scope --json` and by `session_start.effective_grants` in `trace.jsonl`:

| Field | Type | Meaning |
|---|---|---|
| `declared_bytes_per_sec` | integer | The effective `capabilities.resources.cgroup_io_bytes_per_sec`, after the default is applied. Present whatever the status |
| `status` | string | One of the four below |
| `reason` | string | Why, for every status but `enforced`. Absent when there is nothing to say |

| `status` | Means |
|---|---|
| `enforced` | The `io.max` write succeeded against the device backing the workdir. The ceiling is on the scope |
| `unavailable` | A scope exists and the write did not succeed. `memory.max` and `pids.max` are still enforced on it, and so is `cpu.max` when `cgroup_cpu_percent` is set; I/O bandwidth is not bounded. [`W-SEC-021`](diagnostics.md#w-sec-021) reports it |
| `not-required` | No scope was asked for: the capsule can reach no subprocess, or this is not Linux |
| `not-probed` | The write was never attempted, so nothing is claimed either way |

`mur run --explain-scope` reports the status a launch would reach: it creates a throwaway cgroup,
performs the same write, and removes the directory again.

The device that write names is resolved in three steps, because neither of the two numbers closest
to hand is one the block layer accepts:

| Step | Read from | Why |
|---|---|---|
| The filesystem behind the workdir | `st_dev` of the nearest existing ancestor of the path | Under `--explain-scope` the workdir does not exist yet, and a launch's workdir sits on the same filesystem as the project directory |
| The device it was mounted from | `/proc/self/mountinfo` | btrfs, overlayfs, tmpfs and every FUSE mount are given an anonymous device number, which names no device |
| The whole disk carrying that device | `/sys/dev/block/MAJ:MIN` | An `io.max` entry binds to a request queue and only a whole disk carries one, so the kernel refuses a partition such as `/dev/nvme0n1p7` |

A filesystem that survives all three has a ceiling written against it; one that reaches the second
step with a source such as `tmpfs` has no device, and that is what `unavailable` reports.

To see both statuses on one host, run the same capsule from a project on a tmpfs and from one on a
block-device-backed filesystem:

```console
$ mkdir -p /dev/shm/io-demo && cp murmur.yaml /dev/shm/io-demo/
$ mur run --manifest /dev/shm/io-demo/murmur.yaml --explain-scope --json | jq .io_max.status
"unavailable"
$ mur run --manifest ./murmur.yaml --explain-scope --json | jq .io_max.status
"enforced"
```

### Which limit a subprocess hit { #which-limit }

When a subprocess dies or fails on a resource ceiling and the kernel's own evidence names exactly
one limit, the `shell` event in `trace.jsonl` carries a `resource_limit` field:

| `resource_limit` | Evidence |
|---|---|
| `cpu_seconds` | The process was killed by `SIGXCPU` |
| `max_file_size_bytes` | The process was killed by `SIGXFSZ` |
| `cgroup_memory_bytes` | The scope's `memory.events` `oom_kill` counter moved, and no other shell command ran in the scope while this one did |
| `cgroup_pids_max` | The scope's `pids.events` `max` counter moved, and no other shell command ran in the scope while this one did |

A process that ignores `SIGXCPU` is killed one second later with `SIGKILL`, which is left unnamed.

Every other case is left unnamed rather than guessed at: `memory_bytes` surfaces as an allocation
failure inside the process, `max_processes`, where it applies, as a `fork()` failing with
`EAGAIN`, and `max_open_files` as an `open()` failing with `EMFILE` — none of which kills anything
the runtime can attribute. An absent `resource_limit` means the limit could not be identified, not that no limit
was involved.

The model reads the same attribution as a `resource_limit:` line that names the field and what to
do about it:

| How the command ended | Where the line appears |
|---|---|
| Finished within the shell call | After the fenced tool output, on its own line |
| Moved to the background | In the completion message for that command |

For `cgroup_pids_max` the line reads:

```text
resource_limit: cgroup_pids_max — the capsule reached its process limit while this command ran, so starting a new process failed (EAGAIN). Retry with fewer parallel processes, or ask the operator to raise capabilities.resources.cgroup_pids_max.
```

The tool result's status is the same with or without the line.
