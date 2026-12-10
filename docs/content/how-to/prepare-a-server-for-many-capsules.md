# How to prepare a server to launch many capsules at once

A capsule that can start a subprocess, through a shell or spawn grant or any WASM tool, driver or
hook, launches only inside a delegated cgroup v2 scope that bounds memory, processes and CPU across
its whole process tree. A desktop login gets that scope from the systemd user manager with no setup.
A fresh cloud server often cannot give one, and its first sealed launch fails with `E-RUN-012`. This
guide takes such a server to a host where hundreds of sealed capsules launch at once: it shows how
to tell whether the host needs setup, the two ways to provide the scope, the host limits a long
burst runs into, and how the launch rate measured on one host changed with the number of launches
in flight and with the disk.

??? definition "What is a delegated cgroup?"
    A **delegated cgroup** is a cgroup v2 directory the kernel lets your own user manage, with the
    memory, pids and cpu controllers turned on for the cgroups below it. `mur` creates each
    capsule's cgroups inside it and sets the capsule's memory, process and CPU limits on them.

    Where a launch gets one:

    - **The systemd user manager**: `mur` asks it for a scope over the session bus.
    - **A delegated parent**: `mur` already runs inside a cgroup its user owns, such as a system
      unit started with `Delegate=yes`, and builds under it without asking systemd.
    - **A delegated user scope**: `mur` runs inside a `systemd-run --user --scope -p Delegate=yes`
      scope, which the systemd user manager confirms is delegated, and builds in it without asking
      for another.

The host settings this guide changes are:

| Setting | Controls |
|---|---|
| `Delegate=` on `user@.service` | Which controllers the systemd user manager hands to the scopes it creates |
| `Delegate=yes` on a system unit | Whether the unit's cgroup belongs to the user who runs the launcher |
| `cgroup.subtree_control` of the unit's cgroup | Which controllers the cgroups below the unit get |
| `LimitNOFILE=` or `ulimit -n` | How many files the launcher may hold open |

!!! note "What was measured, and on what"
    Every rate and threshold on this page comes from AWS hosts running a fresh Ubuntu 22.04 with
    kernel 6.8 and systemd 249, launching sealed capsules against a stub model that does no
    inference:

    | Figures | Host | Disk |
    |---|---|---|
    | Steps 2 to 4, 1,500 launches per run | `m7i.8xlarge` (32 vCPU, 16 cores) | Not recorded |
    | [Launching many capsules at once](#many-at-once) | `m7i.16xlarge` (64 vCPU, 32 cores) | Named in each subsection: a gp3 root volume of 200 GB at 3,000 IOPS and 125 MB/s, an EBS root volume, or not recorded |

    "In flight" in a figure is the launcher's setting, how many launches it was allowed to run at
    once. Where the mean actually in flight was measured, it was lower than the setting; [Launching
    many capsules at once](#many-at-once) gives those means. The example output comes from a fresh
    Ubuntu 22.04 VM with 16 vCPU. Thresholds move on other hosts: treat each number as the order of
    magnitude to expect, and measure your own.

You need `mur` installed (see [Install](../getting-started/install.md)), `sudo` on the server, and a
project folder whose `murmur.yaml` declares a capsule that starts subprocesses.

---

## Step 1 — check whether the host needs this { #check-the-host }

Run `mur doctor` in the project folder and read its `Cgroup scope` block:

```bash
mur doctor
```

On a fresh Ubuntu 22.04 server, over ssh:

```text
Cgroup scope
  cgroup scope: unavailable — cgroup controllers [cpu] are not delegated to /sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/murmur-8065-0.scope; the unit `mur` runs under needs `Delegate=yes` (or `Delegate=memory pids cpu io`); no delegated parent was adopted: parent not owned by this uid
  host setup: login session (session-23.scope) — a launch asks the systemd user manager for a scope; it delegates memory, pids
  delegated parent: not adopted — parent not owned by this uid
  open files: 1024 (hard 1048576) — below 65536, too few to launch many capsules at once
  cause: this host's systemd user manager (user@1000.service) delegates only memory, pids to the scopes it creates, and a launch needs memory, pids, cpu
  fix: give the systemd user manager memory, pids, cpu and io to delegate (see https://docs.murmur.nexus/reference/resource-limits/#platform-behavior), then restart it — the restart ends this user's running processes; on a desktop, log out and back in instead:
      sudo mkdir -p /etc/systemd/system/user@.service.d
      printf "[Service]\nDelegate=memory pids cpu io\n" | sudo tee /etc/systemd/system/user@.service.d/delegate.conf
      sudo systemctl daemon-reload && sudo systemctl restart user@$(id -u).service && sudo loginctl enable-linger $(whoami)
  refused: `mur run` refuses this capsule here with E-RUN-012, because it can run a subprocess and no cgroup scope can be created to bound it
```

The uid (`1000`), the session and the `murmur-<pid>-0.scope` name differ on your host. Below the
block, `mur doctor` warns about the open-file limit, and its tally counts the warning:

```text
[mur doctor] warning[W-RUN-016]: the open-file limit here is 1024 (hard 1048576), below 65536: a launcher started with it runs out of file descriptors with a few hundred capsules in flight
```

| Line | What it tells you |
|---|---|
| `cgroup scope:` | Whether a launch from this shell gets its scope |
| `host setup:` | Where `mur` runs, and where a launch takes its scope from |
| `delegated parent:` | Whether a launch would build under the cgroup above `mur`'s, and the first check that declines it |
| `delegated scope:` | Whether a launch would build in `mur`'s own cgroup as a [delegated user scope](#user-scope); printed when `mur` runs below the user manager or when starting it in such a scope would work |
| `bursts:` | Whether the route a launch from this shell takes suits a burst, and when it does not, the one line that starts a launcher for bursts; printed when a launch gets its scope. See [Routes for a user without root](#burst-routes) |
| `open files:` | The open-file limit of this shell, the subject of [Step 4](#open-files); below 65,536 it says so, and `mur doctor` warns with [`W-RUN-016`](../reference/diagnostics.md#w-run-016) |
| `cause:` | Why a launch gets no scope here; printed only then |
| `fix:` | The commands that fix that cause; `mur doctor` prints them and runs nothing |

A launch on that host refuses with `E-RUN-012`, naming the same cause after `this host:` and the
same fix as its hint:

```bash
mur run --task task.md
```

```text
status:  failed
error[E-RUN-012]: this capsule can spawn subprocesses but no cgroup v2 scope could be created to bound them (cgroup controllers [cpu] are not delegated to /sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/murmur-8085-0.scope; the unit `mur` runs under needs `Delegate=yes` (or `Delegate=memory pids cpu io`); no delegated parent was adopted: parent not owned by this uid); this host: this host's systemd user manager (user@1000.service) delegates only memory, pids to the scopes it creates, and a launch needs memory, pids, cpu; on Linux the runtime refuses to launch rather than run a subprocess tree with no aggregate memory/pids/cpu ceiling — see the cgroup delegation requirement at https://docs.murmur.nexus/reference/resource-limits/#platform-behavior
  hint: give the systemd user manager memory, pids, cpu and io to delegate (see https://docs.murmur.nexus/reference/resource-limits/#platform-behavior), then restart it — the restart ends this user's running processes; on a desktop, log out and back in instead:
    sudo mkdir -p /etc/systemd/system/user@.service.d
    printf "[Service]\nDelegate=memory pids cpu io\n" | sudo tee /etc/systemd/system/user@.service.d/delegate.conf
    sudo systemctl daemon-reload && sudo systemctl restart user@$(id -u).service && sudo loginctl enable-linger $(whoami)
```

The `fix:` and the hint are option one, [Step 2](#user-manager).

When the block prints no `cause:` or `fix:` line, a launch gets its scope and the host needs no
setup for a handful of capsules; [Step 3](#delegated-parent) is still the setup for many at once.
Every line of the block is described in [Cgroup scope](../reference/cli.md#doctor-cgroup-scope), how
a launch gets its scope in
[Whether the launch gets its cgroup scope](../reference/containment.md#cgroup-scope), and the code in
the [diagnostics index](../reference/diagnostics.md#index).

## Step 2 — option one: let the systemd user manager delegate { #user-manager }

The stock Ubuntu 22.04 user manager delegates only `memory pids`. Give it `memory pids cpu io` with a
drop-in for `user@.service`, then restart it:

```bash
sudo mkdir -p /etc/systemd/system/user@.service.d
printf "[Service]\nDelegate=memory pids cpu io\n" | sudo tee /etc/systemd/system/user@.service.d/delegate.conf
sudo systemctl daemon-reload && sudo systemctl restart user@$(id -u).service && sudo loginctl enable-linger $(whoami)
```

The restart ends every process your user runs under the user manager; on a desktop, log out and
back in instead of restarting. Over ssh, the restart line can fail, and on a fresh Ubuntu 22.04
server it does:

```text
Job for user@1000.service failed because the control process exited with error code.
See "systemctl status user@1000.service" and "journalctl -xeu user@1000.service" for details.
```

The drop-in is in place all the same. Log out of the server and log in again: the new login starts
the user manager, within seconds, with the new delegation. The failed restart also skipped
`enable-linger`, which keeps the user manager running when no one is logged in, so run it after
logging back in:

```bash
sudo loginctl enable-linger $(whoami)
```

Confirm what the user manager can now delegate:

```bash
cat /sys/fs/cgroup/user.slice/user-$(id -u).slice/user@$(id -u).service/cgroup.controllers
```

```text
cpu io memory pids
```

Before the drop-in, the same file lists `memory pids`. Confirm that linger is on:

```bash
loginctl show-user $(whoami) -p Linger
```

```text
Linger=yes
```

Run `mur doctor` again in the project folder:

```bash
mur doctor
```

Its `Cgroup scope` block now prints no `cause:` or `fix:` line, and `mur run --task task.md` from
the ssh login ends `status:  ok`:

```text
Cgroup scope
  cgroup scope: delegated
  host setup: login session (session-36.scope) — a launch asks the systemd user manager for a scope; it delegates memory, pids, cpu, io
  delegated parent: not adopted — parent not owned by this uid
  delegated scope: not adopted — mur's cgroup is not in this user's systemd user manager; start mur with systemd-run --user --scope -p Delegate=yes <mur command> to have its scope adopted
  user scope: not configured — set cgroup.user_scope in ~/.murmur/config.yaml to a unit installed once, and every launch is attached to it instead of asking for a scope of its own — see https://docs.murmur.nexus/reference/resource-limits/#persistent-user-scope
  bursts: slower — every launch asks the systemd user manager for a scope of its own; for bursts, start the launcher once in one delegated user scope, so every launch adopts it as its delegated parent:
      systemd-run --user --scope -p Delegate=yes sh -c 'U=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); mkdir -p "$U/launcher" && echo $$ > "$U/launcher/cgroup.procs" && echo "+memory +pids +cpu +io" > "$U/cgroup.subtree_control" && exec "$@"' sh <launcher command>
  open files: 1024 (hard 1048576) — below 65536, too few to launch many capsules at once
```

`delegated parent: not adopted` and `delegated scope: not adopted` are expected here: a login
session's cgroups are not yours to build under, so a launch asks the user manager for its scope
instead. The `delegated scope:` line names the no-root way to skip that request for one launch,
[a delegated user scope](#user-scope). The `bursts:` line names the one for many: its
`systemd-run` line starts a launcher in one delegated user scope, the faster route in
[Routes for a user without root](#burst-routes).

Every launch then asks the user manager for a scope over the session bus. On the `m7i.8xlarge`
measurement host (disk not recorded, kernel 6.8, systemd 249) this path launched 1,500 capsules at
a launcher setting of 800 in flight with no refusal in six runs, at 139–156 launches per second at
a setting of 50 and 126–143 at 800, while the user manager itself used 18–23 % of a CPU at a
setting of 50. The mean actually in flight was not measured for these runs; see
[what in flight means](#many-at-once).

## Step 3 — option two: launch from a delegated parent { #delegated-parent }

A host that launches many capsules at once can give `mur` a cgroup to build under directly. The
launcher runs in a system unit with `Delegate=yes` as your user, and every `mur run` it starts
adopts the unit's cgroup as its [delegated parent](../reference/resource-limits.md#delegated-parent):
it makes no systemd request and needs no session bus. On the `m7i.8xlarge` measurement host (disk
not recorded, kernel 6.8, systemd 249) this launched 1,500 capsules at launcher settings of 50, 200,
300, 500 and 800 in flight with no refusal, at 148–169 launches per second, with the systemd user
manager at 0 % CPU. The mean actually in flight was not measured for these runs.

Create a `delegated-launch.sh` file in your home folder:

```bash
#!/usr/bin/env bash
U=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup)
mkdir -p "$U/launcher" && echo $$ > "$U/launcher/cgroup.procs"
echo "+memory +pids +cpu +io" > "$U/cgroup.subtree_control" || echo "delegated-launch: enable failed" >&2
exec "$@"
```

Start the launcher through it, from the project folder, with `<launcher command>` replaced by the
program that starts your `mur run` commands:

```bash
sudo systemd-run --uid=$(id -u) --gid=$(id -g) -p Delegate=yes -p LimitNOFILE=65536 \
  --wait --collect --pipe --working-directory=$PWD \
  --setenv=HOME=$HOME --setenv=PATH=$PATH \
  bash $HOME/delegated-launch.sh <launcher command>
```

| Part | What it does |
|---|---|
| `sudo systemd-run --uid=$(id -u) --gid=$(id -g)` | Starts a transient system unit that runs as you |
| `-p Delegate=yes` | Hands the unit's cgroup to your user, so `mur` may create cgroups in it |
| `-p LimitNOFILE=65536` | Raises the launcher's open-file limit; see [Step 4](#open-files) |
| `--wait --pipe` | Keeps the launcher in the foreground of your shell, with its output and exit status |
| `--collect` | Removes the unit when the launcher ends, together with any cgroup a killed launch left in it |
| `--working-directory=$PWD` | Starts the launcher in the current folder |
| `--setenv=HOME=$HOME --setenv=PATH=$PATH` | Gives the launcher your home folder and the `PATH` that finds `mur` |
| `delegated-launch.sh`, line 2 | Finds the unit's cgroup |
| `delegated-launch.sh`, line 3 | Moves the script into a `launcher` cgroup below it: a cgroup that hands controllers to the cgroups below it may hold no process itself |
| `delegated-launch.sh`, line 4 | Turns on `memory pids cpu io` for the cgroups below the unit |
| `delegated-launch.sh`, line 5 | Replaces the script with the launcher |

Every `mur run` the launcher starts sees the unit's cgroup as its parent, passes the
[parent checks](../reference/resource-limits.md#delegated-parent), and builds its cgroups in
`murmur-<pid>-p` there.

### Confirm that launches adopt the unit's cgroup { #confirm-adoption }

Run the checks through the same command, with a `mur` command as the launcher. `mur run
--explain-scope` prints the scope report without contacting a model:

```bash
sudo systemd-run --uid=$(id -u) --gid=$(id -g) -p Delegate=yes -p LimitNOFILE=65536 \
  --wait --collect --pipe --working-directory=$PWD \
  --setenv=HOME=$HOME --setenv=PATH=$PATH \
  bash $HOME/delegated-launch.sh mur run --explain-scope
```

```text
Running as unit: run-u70.service
Containment
  declared:  sealed
  achieved:  sealed
  host can back: sealed
  floor met: yes
  mechanism: mountns+pivot_root+landlock+seccomp
  userns grant: restriction_disabled_host_wide
  landlock ABI: 3
  cgroup scope: delegated
```

`mur doctor` run the same way names the parent a launch adopts:

```bash
sudo systemd-run --uid=$(id -u) --gid=$(id -g) -p Delegate=yes -p LimitNOFILE=65536 \
  --wait --collect --pipe --working-directory=$PWD \
  --setenv=HOME=$HOME --setenv=PATH=$PATH \
  bash $HOME/delegated-launch.sh mur doctor
```

```text
Cgroup scope
  cgroup scope: delegated
  host setup: system unit (run-u71.service) — a launch adopts the delegated parent /sys/fs/cgroup/system.slice/run-u71.service
  delegated parent: would be adopted — /sys/fs/cgroup/system.slice/run-u71.service
  bursts: suited — every launch started here builds under the delegated parent, with no request to the systemd user manager
  open files: 65536 (hard 65536)
```

The unit name, `run-u<n>.service`, changes with every `systemd-run`.

While a launch started through the unit runs, list the launch cgroups in the unit from another
shell:

```bash
ls -d /sys/fs/cgroup/system.slice/run-u72.service/murmur-*-p
```

```text
/sys/fs/cgroup/system.slice/run-u72.service/murmur-8185-p
```

Each running launch has a `murmur-<pid>-p`, where `<pid>` is that `mur`'s process id. It holds the
launch's capsule cgroups; `mur` itself stays in the launcher's cgroup, so
`cat /proc/8185/cgroup` prints the launcher's path, such as
`0::/system.slice/run-u72.service/launcher`.

!!! warning "Check adoption before a large run"
    A parent that fails a check is declined, and the reason is printed on the `delegated parent:`
    line. When the session bus is visible, a launch from a declined parent asks the systemd user
    manager for a scope instead, which moves it out of the unit: the capsule is still contained,
    but the unit's own limits no longer bound it. A unit without `Delegate=yes` declines with
    `parent not owned by this uid`; a script that did not turn on the controllers declines with
    `parent does not enable memory,pids,cpu`.

`systemd-run` rewrites `$` in the command it is given: `$$` becomes `$`, and `${NAME}` becomes the
value of `NAME` in the unit's own environment. Your shell has already expanded `$(id -u)`, `$PWD`
and `$HOME` by then, and the `$` signs in `delegated-launch.sh` sit in the file, where
`systemd-run` does not look. Two things follow:

- Put a launcher that uses shell variables in a script file, and pass the file as
  `<launcher command>`.
- In a system unit without `Delegate=yes`, the `fix:` of `mur doctor` prints this setup as one
  `sh -c '…'` line with every `$` in the body doubled: `systemd-run` turns each `$$` back into the
  `$` that `sh` needs, so paste the line as printed and replace `<launcher command>`.
  `delegated-launch.sh` is the same setup kept in a file. The printed line sets no working folder,
  so the launcher starts in `/`: add `--working-directory=$PWD` after `--pipe` to start it in your
  project folder.

### Run the launcher { #run-the-launcher }

With adoption confirmed, start the real launcher the same way. For example, this launcher starts
200 launches, 50 at a time, and counts the outcomes:

```bash
sudo systemd-run --uid=$(id -u) --gid=$(id -g) -p Delegate=yes -p LimitNOFILE=65536 \
  --wait --collect --pipe --working-directory=$PWD \
  --setenv=HOME=$HOME --setenv=PATH=$PATH \
  bash $HOME/delegated-launch.sh sh -c 'seq 200 | xargs -P 50 -I{} mur run --task task.md' > burst.log 2>&1
grep -c "status:  ok" burst.log; grep -c E-RUN-012 burst.log
```

```text
200
0
```

200 launches ended `status:  ok` and none refused. `grep -c` exits with status 1 when it counts 0.

### Clear what killed launches leave { #killed-launch-leftovers }

A launch removes its own `murmur-<pid>-p` when it exits. A launch killed with `SIGKILL`, by
`kill -9`, the OOM killer or a supervisor's timeout, cannot, and its empty `murmur-<pid>-p` stays
under the unit's cgroup until the unit stops. A launcher that runs for days gathers them. `mur
doctor`, run through the unit as in [Confirm that launches adopt the unit's
cgroup](#confirm-adoption), names them:

```text
Cgroup scope
  cgroup scope: delegated
  host setup: system unit (run-u72.service) — a launch adopts the delegated parent /sys/fs/cgroup/system.slice/run-u72.service
  delegated parent: would be adopted — /sys/fs/cgroup/system.slice/run-u72.service
  stale cgroups: 2 under /sys/fs/cgroup/system.slice/run-u72.service left by launches that are gone (murmur-8190-p, murmur-8214-p) — mur cgroup sweep removes them
  bursts: suited — every launch started here builds under the delegated parent, with no request to the systemd user manager
  open files: 65536 (hard 65536)
```

Remove them from any shell of the same user, naming the unit's cgroup, while the launcher keeps
running:

```bash
mur cgroup sweep --parent /sys/fs/cgroup/system.slice/run-u72.service
```

```text
swept /sys/fs/cgroup/system.slice/run-u72.service
  removed  murmur-8190-p
  removed  murmur-8214-p
removed 2, running 50, left 0
```

The sweep removes only empty cgroups of processes that are gone: the cgroups of running launches
are counted and left alone. See [`mur cgroup sweep`](../reference/cli.md#mur-cgroup-sweep).

### Without sudo at launch time: a delegated user scope { #user-scope }

`systemd-run --user` asks your own systemd user manager for a scope, with no `sudo`. With
`-p Delegate=yes`, `mur` asks the user manager whether that scope is one of your units with
`Delegate=yes`, and on a yes builds its cgroups there, with no per-launch request for a scope of
its own. The checks are in [Delegated scope](../reference/resource-limits.md#delegated-scope).

It needs what [Step 2](#user-manager) sets up once:

| Prerequisite | Why |
|---|---|
| The `user@.service` drop-in delegating `memory pids cpu io` | A user scope gets only the controllers the user manager has |
| `loginctl enable-linger` | Keeps the user manager, and the session bus `mur` asks it over, running without a login |
| A shell that reaches the session bus (`DBUS_SESSION_BUS_ADDRESS` or `$XDG_RUNTIME_DIR/bus`) | `systemd-run --user` and `mur` both talk to the user manager over it; an ssh login has it, `su` and `sudo` do not |

For many launches, start the launcher through the same `delegated-launch.sh` as above, so each
`mur run` adopts the scope as its delegated parent:

```bash
systemd-run --user --scope -p Delegate=yes bash $HOME/delegated-launch.sh <launcher command>
```

`mur doctor`'s `bursts:` line prints the same setup as one `systemd-run … sh -c '…'` line, which
needs no `delegated-launch.sh`: with `--scope`, `systemd-run` runs the command itself and leaves its
`$` signs alone. systemd 254 and later print
`Scope command line contains environment variable, which is not expanded by default for now, …` on
stderr, and the line runs all the same. A `systemd-run` that expands them, by default or with
`--expand-environment=yes`, breaks the line as a system unit does; start the launcher through
`delegated-launch.sh` there.

For one launch, start `mur` itself in the scope. This form serves that one launch; a burst of such
scopes fails in `systemd-run` itself, as [Routes for a user without root](#burst-routes) measures:

```bash
systemd-run --user --scope -p Delegate=yes mur run --task task.md
```

| Started as | `mur` builds in | Serves |
|---|---|---|
| `… bash $HOME/delegated-launch.sh <launcher command>` | `<scope>/murmur-<pid>-p`, one per launch, while `mur` stays in `<scope>/launcher` | any number of launches at once |
| `… mur run …` | the scope itself, after moving into `<scope>/murmur-supervisor` | one launch per scope; a burst of such scopes fails ([measured](#burst-routes)) |

A scope that holds the launcher cannot hand controllers to the cgroups below it, so a launcher
that starts `mur run` without `delegated-launch.sh` is declined, and every launch asks the user
manager for a scope of its own.

Confirm adoption with `mur doctor` started the same way. Through `delegated-launch.sh`:

```bash
systemd-run --user --scope -p Delegate=yes bash $HOME/delegated-launch.sh mur doctor
```

The block names the scope as the parent and says the user manager confirmed it:

```text
Cgroup scope
  cgroup scope: delegated
  host setup: systemd user manager (user@1000.service) — a launch adopts the delegated parent /sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/run-r1f962de85c524613adfac4678dd5c9f0.scope
  delegated parent: would be adopted — /sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/run-r1f962de85c524613adfac4678dd5c9f0.scope (the systemd user manager confirms run-r1f962de85c524613adfac4678dd5c9f0.scope has Delegate=yes)
  bursts: suited — every launch started here builds under the delegated parent, with no request to the systemd user manager
  open files: 1048576 (hard 1048576)
```

With `mur doctor` itself in the scope, the `delegated scope:` line says the scope would be adopted,
and the `bursts:` line says that form does not suit a burst:

```bash
systemd-run --user --scope -p Delegate=yes mur doctor
```

```text
Cgroup scope
  cgroup scope: delegated
  host setup: systemd user manager (user@1000.service) — a launch adopts mur's own delegated scope /sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/run-r3ce3cb33cc06455886cf5ea093cab7b1.scope
  delegated parent: not adopted — parent is not a delegation boundary: its parent is also owned by this uid, and the systemd user manager does not confirm it: unit app.slice does not have Delegate=yes
  delegated scope: would be adopted — /sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/run-r3ce3cb33cc06455886cf5ea093cab7b1.scope (the systemd user manager confirms run-r3ce3cb33cc06455886cf5ea093cab7b1.scope has Delegate=yes)
  bursts: not suited — this mur runs alone in a delegated user scope, one scope per launch, and a burst of such scopes fails in systemd-run itself; for bursts, start the launcher once in one delegated user scope:
      systemd-run --user --scope -p Delegate=yes sh -c 'U=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); mkdir -p "$U/launcher" && echo $$ > "$U/launcher/cgroup.procs" && echo "+memory +pids +cpu +io" > "$U/cgroup.subtree_control" && exec "$@"' sh <launcher command>
  open files: 1048576 (hard 1048576)
```

Below the block, `mur doctor` warns with
[`W-RUN-018`](../reference/diagnostics.md#w-run-018), and its tally counts the warning:

```text
[mur doctor] warning[W-RUN-018]: mur doctor runs alone in a delegated user scope: one systemd-run --user --scope per launch serves one launch, and a burst of them fails in systemd-run itself
```

The scope's name, `run-<id>.scope`, changes with every `systemd-run`; systemd 249 names it
`run-u<n>.scope`. While a launch runs through `delegated-launch.sh`, the scope holds a
`murmur-<pid>-p` for it and its `/proc/<pid>/cgroup` ends in `run-<id>.scope/launcher`; when
`mur run` was started in the scope directly, the path ends in `run-<id>.scope/murmur-supervisor`. A
path with `murmur-<pid>-0.scope` in it means the launch asked the user manager for a scope after all; the
`delegated parent:` and `delegated scope:` lines name why, and a scope the user manager confirmed
but the launch could not use prints a warning on the launch's stderr.

### A persistent user scope { #persistent-user-scope }

When many launches start in a burst from a user without root, and no launcher can wrap them in
`delegated-launch.sh`, install one delegated user unit once and name it in
`~/.murmur/config.yaml`. Every launch that would ask the user manager for a scope of its own is
attached to the unit's `launches` leaf instead, with no unit, job or stop per launch and no removed
cgroups left behind. A single `mur run` does not need it, and behaves exactly as without it when
the setting is unset.

It needs the [Step 2](#user-manager) prerequisites listed above. Name the unit first:

```yaml
cgroup:
  user_scope: capsules.service
```

Then run `mur doctor` in a project. Its `Cgroup scope` block says the unit is not used yet and
prints the commands that install it, for the name you chose. For a `.service`, which comes back
after a reboot:

```bash
mkdir -p ~/.config/systemd/user && printf '%s\n' '[Unit]
Description=Persistent delegated cgroup for mur launches
[Service]
Delegate=yes
TasksMax=infinity
ExecStart=/bin/sh -c "C=/sys/fs/cgroup$$(cut -d: -f3 /proc/self/cgroup); mkdir -p $$C/holder $$C/launches && echo $$$$ > $$C/holder/cgroup.procs && echo +memory +pids +cpu +io > $$C/cgroup.subtree_control && exec sleep infinity"
[Install]
WantedBy=default.target' > ~/.config/systemd/user/capsules.service
systemctl --user daemon-reload && systemctl --user enable --now capsules.service
```

On a server without a login session, keep the user manager running so the unit starts at boot:

```bash
sudo loginctl enable-linger $(whoami)
```

The unit runs one `sleep` in `holder`, enables the controllers for the cgroups below it, and keeps a
`launches` leaf for every `mur`. A name ending `.scope` gets a one-line `systemd-run --user --scope`
setup instead, which lasts until the next reboot.

Confirm with `mur doctor`:

```text
  user scope: capsules.service is used — a launch is attached to /sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/capsules.service/launches (the systemd user manager confirms capsules.service has Delegate=yes)
      remove it with: systemctl --user disable --now capsules.service && rm ~/.config/systemd/user/capsules.service && systemctl --user daemon-reload
  bursts: suited — every launch is attached to capsules.service by one request to the systemd user manager, with no scope of its own
```

While launches run, each `mur`'s `/proc/<pid>/cgroup` ends in `capsules.service/launches`, its
capsules sit in `capsules.service/murmur-<pid>-p/…`, and `systemctl --user list-units 'murmur-*'`
lists no unit for it. A unit that cannot be used prints one warning line per launch and doctor
warns with [`W-RUN-020`](../reference/diagnostics.md#w-run-020); the launch goes on as without the
setting. The checks the unit must pass, and what it means for CPU and memory, are in
[Persistent user scope](../reference/resource-limits.md#persistent-user-scope).

Remove it with the `remove it with:` command, only when no launch runs: stopping the unit kills
every launch attached to it. Then delete `cgroup.user_scope` from the config.

## Step 4 — raise the launcher's open-file limit { #open-files }

A launcher holds pipes and files for every launch in flight. An ssh login on Ubuntu 22.04 starts
with a soft limit of 1,024 open files. On the `m7i.8xlarge` measurement host (disk not recorded,
kernel 6.8, systemd 249), a launcher at a setting of 500 launches in flight crashed at that limit
until it was raised to 65,536; the mean actually in flight was not measured for that run. Check the
limit in the shell that starts the launcher:

```bash
ulimit -n
```

The unit in [Step 3](#delegated-parent) sets it with `-p LimitNOFILE=65536`. A launcher started
from a shell, as in [Step 2](#user-manager), needs it raised in that shell first:

```bash
ulimit -n 65536
ulimit -n
mur doctor | grep "open files"
```

```text
65536
  open files: 65536 (hard 65536)
```

`ulimit -n 65536` needs a hard limit of at least 65,536; `mur doctor`'s `open files:` line prints
both. The raised limit lasts for that shell and what it starts.

Below a soft limit of 65,536, `mur doctor` warns with
[`W-RUN-016`](../reference/diagnostics.md#w-run-016), and its `Fix:` line names
`LimitNOFILE=65536` and `ulimit -n 65536`. At 65,536 or above the warning is gone.

## Step 5 — watch the journal, conversation records and removed memory cgroups on long bursts { #long-bursts }

Three things build up over tens of thousands of launches on one host:

| Grows | Measured | How to read it |
|---|---|---|
| Conversation records under `~/.murmur/conversations/` | A one-task capsule that leaves [`lifecycle.conversation`](../reference/manifest.md#lifecycle-conversation) out adds one context directory per launch: about 15 KB per launch and 573 MB after about 37,000 launches, with an older `mur` on an AWS VM. One that declares `lifecycle.conversation: stateless` leaves nothing there — see [What a stateless capsule leaves on disk](../reference/workdir.md#stateless-on-disk) | `du -sh ~/.murmur/conversations` |
| The system journal | 4,801 lines per 1,500 launches and 328 MB after about 60,000 launches, with an older `mur` on the user manager path. With a `mur` that moved itself into a cgroup made for each launch, on a 16 vCPU VM, 200 launches added 207 lines from an ssh login (option one) and 6 through the unit of option two | `journalctl --disk-usage` |
| Removed memory cgroups the kernel still keeps | Under 0.01 per launch through a [delegated parent](#delegated-parent). 2 per launch on the user manager path on kernel 6.8; an older `mur` left 2 per launch on both paths, about 62,000 after 30,000 launches | `grep nr_dying_descendants /sys/fs/cgroup/cgroup.stat` |

Read the journal's size, and shrink it when it grows too large:

```bash
journalctl --disk-usage
sudo journalctl --vacuum-size=500M
```

```text
Archived and active journals take up 16.0M in the file system.
Vacuuming done, freed 0B of archived journals from /run/log/journal.
Vacuuming done, freed 0B of archived journals from /var/log/journal.
Vacuuming done, freed 0B of archived journals from /var/log/journal/ec2b0f7650a1d007005c979e6fa7f9a7.
```

Read the count of removed memory cgroups:

```bash
grep nr_dying_descendants /sys/fs/cgroup/cgroup.stat
```

```text
nr_dying_descendants 889
```

How fast later waves of launches run does not follow this count: see
[Why identical bursts slow down](#wave-drift).

## Launching many capsules at once { #many-at-once }

The figures in this section come from AWS `m7i.16xlarge` hosts (32 cores, 64 vCPU) running a fresh
Ubuntu 22.04 with kernel 6.8 and systemd 249, launching sealed capsules whose driver runs in a guest
worker, against a stub model that does no inference, through a launcher written in Python. Every
number here comes from one host type, one kernel (6.8) and one systemd (249), and will differ on
others. Each subsection names its disk and the `mur` it measured:

| `mur` | Disk | Subsections |
|---|---|---|
| A `mur` that created no cgroup for itself and synced its [running-capsule record](../reference/cli.md#running-capsule-records) to disk on every launch | A gp3 root volume of 200 GB at 3,000 IOPS and 125 MB/s, ext4 with a 64 MB journal | [How many launches to keep in flight](#in-flight) (its table), [What binds a burst on a default volume](#disk-bound), [Why identical bursts slow down](#wave-drift) |
| The same `mur` | An EBS root volume | [Routes for a user without root](#burst-routes), and the `trace.records: on_failure` figure in [Why identical bursts slow down](#wave-drift) |
| An older `mur`, which moved itself into a cgroup made for each launch | Not recorded | The older figures in [How many launches to keep in flight](#in-flight) |

A figure's "in flight" is the launcher's setting: how many `mur run` commands the launcher was
allowed to run at once. Where it was measured, the Python launcher held fewer. For the `mur` that
synced its running-capsule record, launching through a [delegated parent](#delegated-parent) on the
gp3 volume, settings of 100, 200, 400, 800 and 1,600 held a mean of 91, 178, 338, 491 and 526
launches actually in flight, with peaks of 754 and 766 at the last two. A figure below that gives no
mean comes from runs where the mean actually in flight was not measured. `xargs -P N`, as in [Run
the launcher](#run-the-launcher), holds N in flight.

A one-shot launch starts 2 async worker threads, and a launch that serves many tasks, delegates or
runs in a formation starts one per CPU. A capsule that keeps many model streams open at once in a
one-shot launch should set `MURMUR_SUPERVISOR_WORKERS` to the CPU count; see
[Async worker threads](../reference/cli.md#mur-run-worker-threads).

### Routes for a user without root { #burst-routes }

A user without root has three routes to a scope for each launch. On the AWS `m7i.16xlarge` (64
vCPU, an EBS root volume, kernel 6.8, systemd 249), with the `mur` that synced its running-capsule
record, 4,000 launches per route at a launcher setting of 800 ran as below. The mean actually in
flight was not measured for these runs.

| Route | Launches per second | Failed | Removed cgroups per launch | User manager CPU per launch |
|---|---|---|---|---|
| A launcher in one `systemd-run --user --scope -p Delegate=yes` scope, through `delegated-launch.sh` ([delegated user scope](#user-scope)) | 223.3 | 0 | 0.003 | 0.11 ms |
| The plain user path: every launch asks the user manager for a scope ([Step 2](#user-manager)) | 177.5 | 0 | 2.0 | 3.0 ms |
| `systemd-run --user --scope -p Delegate=yes mur …`, one scope per launch | about 20 | 481 of 4,000 | 1.76 | 41.2 ms |

For bursts, start one scope around a launcher: not one scope per launch, and not the plain path.
The 481 launches of the third route failed in `systemd-run` itself, before `mur` started:

```text
Failed to request invocation ID for scope: Connection timed out
```

`mur doctor`'s `bursts:` line names the route a launch from that shell takes: `suited` for a
delegated parent, `slower` for the plain path, `not suited` for one scope per launch. Under the two
that do not suit a burst it prints the `systemd-run` line that starts a launcher in one scope, and
for one scope per launch it also warns with
[`W-RUN-018`](../reference/diagnostics.md#w-run-018). That line enables the controllers this host's
user manager delegates: `+memory +pids +cpu +io` with the [Step 2](#user-manager) drop-in, as in the
examples on this page, and `+memory +pids +cpu` on a user manager that delegates no io.

### How many launches to keep in flight { #in-flight }

On the AWS `m7i.16xlarge` (64 vCPU, a gp3 root volume of 200 GB at 3,000 IOPS and 125 MB/s, kernel
6.8, systemd 249), the `mur` that synced its running-capsule record launched through a
[delegated parent](#delegated-parent) at these launcher settings, 4,000 launches per run and 3 runs
per setting:

| Launcher setting | Mean actually in flight | Launches per second |
|---|---|---|
| 100 | 91 | 269.2 ± 5.9 |
| 200 | 178 | 268.2 ± 5.6 |
| 400 | 338 | 238.1 ± 5.4 |
| 800 | 491 | 217.6 ± 3.0 |
| 1,600 | 526 | 209.7 ± 5.9 |

The rate peaked at settings of 100 to 200 and fell as the setting rose. At a setting of 1,600 the
launcher held a mean of only 526 launches actually in flight. What bound the rate on this volume is
in [What binds a burst on a default volume](#disk-bound).

An older `mur`, which moved itself into a cgroup made for each launch, was measured on the same host
type with the disk not recorded, through the Python launcher at settings of 800 to 2,000; the mean
actually in flight was not measured for any of these runs. With that older `mur` and the Python
launcher, throughput had stopped rising by a setting of 800 and stayed at 130 to 150 launches per
second up to 2,000. No launch refused at settings of 800, 1,200, 1,600 or 2,000 on either path;
above 2,000 was not tested. The bound for that older `mur` was the kernel's `cgroup_mutex`, one lock
that serializes every cgroup create, remove and process move on the host: launching through a
delegated parent at a setting of 800, it was held 86 to 93% of the time. Host CPU peaked at 79 to
88%, and splitting the launches across 1 to 8 launchers gave the same or a lower total.

With that older `mur`, bursts ran faster through a [delegated parent](#delegated-parent), and no
launch through it refused:

| Measured | Delegated parent ([Step 3](#delegated-parent)) | User manager ([Step 2](#user-manager)) |
|---|---|---|
| 37,044 capsules, three waves of 12,348 at a launcher setting of 2,000 | 297 s, 0 refused | 361 s, 0 refused |
| First wave of 12,348 | 96 s | 106 s |
| Launches per second, settings of 800 to 2,000 | 132 to 149 | 151 at 800, about 135 at 2,000 |
| CPU of the systemd user manager, settings of 800 to 2,000 | 0% | Peaks at 96 to 100% of one core, averages 41 to 48% |
| The same wave of 12,348 run three times, back to back | Runs 2 and 3 took 5% and 30% longer than run 1, 0 refused | Runs 2 and 3 took 14% and 26% longer than run 1, with 19 and 389 refused; on a second VM 17% and 33% longer, 0 refused |

On the user manager path a launch waits 30 s for its scope, and when the user manager takes longer
the launch refuses with `E-RUN-012`. With that older `mur`, six identical waves of 12,348 at a
launcher setting of 2,000 on that path ran:

- waves 1 to 3 with no refusal;
- waves 4, 5 and 6 with 709, 844 and 253 launches refused with `E-RUN-012`.

A launcher with the 1,024 open-file soft limit of an ssh login crashed at a setting of 500 launches
in flight on the 16-core `m7i.8xlarge`; [Step 4](#open-files) raises the limit.

### What binds a burst on a default volume { #disk-bound }

On the AWS `m7i.16xlarge` (64 vCPU, kernel 6.8, systemd 249) with a gp3 root volume of 200 GB at
3,000 IOPS and 125 MB/s, ext4 with a 64 MB journal, the `mur` measured here synced its
[running-capsule record](../reference/cli.md#running-capsule-records) to disk on every launch. It
launched through a delegated parent at a launcher setting of 800, 4,000 launches per run and 3 runs
per control. On the default volume that setting held a mean of 491 launches actually in flight; the
mean was not measured for the other controls:

| Control | Launches per second |
|---|---|
| The default volume | 212 to 230, with a launch waiting 189 ms on average for space in the ext4 journal |
| `~/.murmur` and the workdirs on a tmpfs | 330 |
| The same volume raised to 16,000 IOPS and 1,000 MB/s | 302 to 308, against 186 to 200 before the change on the same host |

On that host, where a launch's files lived set the rate. A tmpfs keeps its files only until the
host restarts.

The sync of the running-capsule record forced an ext4 journal commit on every launch, so files a
launch created and removed reached the disk. A control on a fresh default volume made only that
sync do nothing, 3 runs each:

| Running-capsule record | Launches per second | Written per launch |
|---|---|---|
| Synced on every launch | 241.8, 221.5, 211.6 | 319 to 367 KB |
| Sync made a no-op | 325.7, 326.0, 321.0 | 99 to 109 KB |

### Why identical bursts slow down { #wave-drift }

The same wave launched again runs at a different speed. On the AWS `m7i.16xlarge` (64 vCPU, a gp3
root volume of 200 GB at 3,000 IOPS and 125 MB/s, kernel 6.8, systemd 249), with the `mur` that
synced its running-capsule record, identical waves run back to back gave:

- **Measured**: 12 waves of 12,348 launches, through a launcher in one delegated user scope
  ([the first route](#burst-routes)), ran 63.0 to 72.0 s each, with no trend. Each wave's duration correlated
  0.94 with the disk's mean write latency and 0.95 with its queue depth, while writes sat at 3,039
  to 3,079 per second in every wave: the volume's cap of 3,000 IOPS. 6 waves on a tmpfs ran 41.0 to
  43.6 s.
- **Cause**: the disk's write latency at the volume's IOPS cap. The slowdown between identical waves
  that earlier runs on this host type showed was EBS write latency rising during those runs.
- **Ruled out**: dropping the page, dentry and inode caches made no difference over 15 waves, and
  waves ran at the same speed with 7,500 or 950,000 dentries cached.
- **On a fresh VM**: 18 back-to-back waves, with nothing, a `sync`, a 10 s pause, or the page,
  dentry and inode caches dropped between waves, had a spread under 4%.

Fewer writes per launch ran faster. On the same host type with an EBS root volume, at a launcher
setting of 2,000 with the mean actually in flight not measured,
[trace.records: on_failure](../reference/manifest.md#trace-records-on-failure), which keeps no
records for a launch that succeeds, ran a first wave of 12,348 at 298 launches per second against
193 under `light`. What a launch writes and where is in
[What binds a burst on a default volume](#disk-bound).

## What a laptop already has { #laptop }

A desktop or laptop needs none of the steps above for a handful of capsules:

- A graphical login runs a systemd user manager, and `mur` reaches it on the session bus.
- A recent systemd delegates `cpu` as well as `memory pids` to that user manager by default.

Check what yours delegates:

```bash
systemctl cat user@.service | grep Delegate
```

On Ubuntu 24.04 with systemd 255 the stock unit carries `Delegate=pids memory cpu`. On Ubuntu 22.04
with systemd 249 it carries `Delegate=pids memory`, which is why the server in
[Step 1](#check-the-host) refuses. A `Delegate=` line from a drop-in, such as the one in
[Step 2](#user-manager), prints after the stock one. Check `ulimit -n` in the
terminal that starts a launcher before a large burst there as well.

## Summary

| Feature / setting | How it works |
|---|---|
| `mur doctor`, `Cgroup scope` block | Names the host setup, where a launch takes its scope from, and, when it gets none, the `cause:` and the `fix:` |
| `E-RUN-012` | Refuses a capsule that can start subprocesses when no delegated scope is available; carries the same cause and fix |
| `user@.service` drop-in, `Delegate=memory pids cpu io` | The systemd user manager hands every scope it creates the controllers a launch needs |
| System unit with `Delegate=yes` and `delegated-launch.sh` | Every `mur run` the launcher starts builds under the unit's cgroup, with no systemd request and no session bus |
| `mur run --explain-scope`, `delegated parent:`, `murmur-<pid>-p` | Confirm that launches adopt the unit's cgroup |
| `LimitNOFILE=65536` or `ulimit -n 65536` | Lets the launcher hold the files of hundreds of launches in flight |
| `journalctl --disk-usage`, `nr_dying_descendants` | Read what a long burst leaves behind |
| `mur doctor`'s `bursts:` line, `W-RUN-018` | Names whether the route a launch from this shell takes suits a burst, and prints the `systemd-run` line that starts a launcher in one delegated user scope; `W-RUN-018` warns when `mur` runs in one scope per launch |
| [Wave drift](#wave-drift) | On a gp3 volume at its 3,000 IOPS cap, identical waves ran 63.0 to 72.0 s with no trend, following the disk's write latency; `trace.records: on_failure` writes fewer files per launch |
| [Launches in flight](#in-flight) | "In flight" is the launcher's setting. On a 32-core host with a gp3 volume, through a delegated parent, 269.2 launches per second at a setting of 100 (a mean of 91 actually in flight) and 217.6 at 800 (a mean of 491); an older `mur` with a Python launcher stayed at 130 to 150 from settings of 800 to 2,000, bound by the kernel's `cgroup_mutex` |
| [What binds a burst](#disk-bound) | On that gp3 volume, where a launch's files lived set the rate: 212 to 230 launches per second on the volume, 330 with `~/.murmur` and the workdirs on a tmpfs |
