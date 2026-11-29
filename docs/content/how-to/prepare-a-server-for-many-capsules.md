# How to prepare a server to launch many capsules at once

A capsule that can start a subprocess, through a shell or spawn grant or any WASM tool, driver or
hook, launches only inside a delegated cgroup v2 scope that bounds memory, processes and CPU across
its whole process tree. A desktop login gets that scope from the systemd user manager with no setup.
A fresh cloud server often cannot give one, and its first sealed launch fails with `E-RUN-012`. This
guide takes such a server to a host where hundreds of sealed capsules launch at once: it shows how
to tell whether the host needs setup, the two ways to provide the scope, the host limits a long
burst runs into, and how many launches in flight still raise throughput.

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
    The rates and thresholds in the steps come from one AWS `m7i.8xlarge` (32 vCPU, 16 cores)
    running a fresh Ubuntu 22.04 with kernel 6.8 and systemd 249, launching sealed capsules against
    a stub model that does no inference, 1,500 launches per run. Those in
    [Launching many capsules at once](#many-at-once) come from one AWS `m7i.16xlarge` (64 vCPU, 32
    cores) with the same Ubuntu, kernel and systemd. The example output comes from a fresh Ubuntu
    22.04 VM with 16 vCPU. Thresholds move on other hosts: treat each number as the
    order of magnitude to expect, and measure your own.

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
  open files: 1024 (hard 1048576) — below 65536, too few to launch many capsules at once
```

`delegated parent: not adopted` and `delegated scope: not adopted` are expected here: a login
session's cgroups are not yours to build under, so a launch asks the user manager for its scope
instead. The `delegated scope:` line names the no-root way to skip that request,
[a delegated user scope](#user-scope).

Every launch then asks the user manager for a scope over the session bus. On the measurement host
this path launched 1,500 capsules at 800 in flight with no refusal in six runs, at 139–156 launches
per second with 50 in flight and 126–143 with 800, while the user manager itself used 18–23 % of a
CPU at 50 in flight.

## Step 3 — option two: launch from a delegated parent { #delegated-parent }

A host that launches many capsules at once can give `mur` a cgroup to build under directly. The
launcher runs in a system unit with `Delegate=yes` as your user, and every `mur run` it starts
adopts the unit's cgroup as its [delegated parent](../reference/resource-limits.md#delegated-parent):
it makes no systemd request and needs no session bus. On the measurement host this launched 1,500
capsules at 50, 200, 300, 500 and 800 in flight with no refusal, at 148–169 launches per second,
with the systemd user manager at 0 % CPU.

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
  `sh -c '…'` line. Use `delegated-launch.sh` instead: in the one-line form `systemd-run` turns
  `echo $$` into `echo $`, so the line stops with `sh: 1: echo: echo: I/O error` and the launcher
  never starts.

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

For one launch, start `mur` itself in the scope:

```bash
systemd-run --user --scope -p Delegate=yes mur run --task task.md
```

| Started as | `mur` builds in | Serves |
|---|---|---|
| `… bash $HOME/delegated-launch.sh <launcher command>` | `<scope>/murmur-<pid>-p`, one per launch, while `mur` stays in `<scope>/launcher` | any number of launches at once |
| `… mur run …` | the scope itself, after moving into `<scope>/murmur-supervisor` | one launch per scope |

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
  open files: 1048576 (hard 1048576)
```

With `mur doctor` itself in the scope, the `delegated scope:` line says the scope would be adopted:

```bash
systemd-run --user --scope -p Delegate=yes mur doctor
```

```text
Cgroup scope
  cgroup scope: delegated
  host setup: systemd user manager (user@1000.service) — a launch adopts mur's own delegated scope /sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/run-r3ce3cb33cc06455886cf5ea093cab7b1.scope
  delegated parent: not adopted — parent is not a delegation boundary: its parent is also owned by this uid, and the systemd user manager does not confirm it: unit app.slice does not have Delegate=yes
  delegated scope: would be adopted — /sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/run-r3ce3cb33cc06455886cf5ea093cab7b1.scope (the systemd user manager confirms run-r3ce3cb33cc06455886cf5ea093cab7b1.scope has Delegate=yes)
  open files: 1048576 (hard 1048576)
```

The scope's name, `run-<id>.scope`, changes with every `systemd-run`; systemd 249 names it
`run-u<n>.scope`. While a launch runs through `delegated-launch.sh`, the scope holds a
`murmur-<pid>-p` for it and its `/proc/<pid>/cgroup` ends in `run-<id>.scope/launcher`; when
`mur run` was started in the scope directly, the path ends in `run-<id>.scope/murmur-supervisor`. A
path with `murmur-<pid>-0.scope` in it means the launch asked the user manager for a scope after all; the
`delegated parent:` and `delegated scope:` lines name why, and a scope the user manager confirmed
but the launch could not use prints a warning on the launch's stderr.

## Step 4 — raise the launcher's open-file limit { #open-files }

A launcher holds pipes and files for every launch in flight. An ssh login on Ubuntu 22.04 starts
with a soft limit of 1,024 open files, and a launcher with 500 launches in flight crashed at that
limit until it was raised to 65,536. Check the limit in the shell that starts the launcher:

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
| Removed memory cgroups the kernel still keeps | Under 0.01 per launch through a [delegated parent](#delegated-parent). 2 per launch on the user manager path on kernel 6.8; an older `mur` left 2 per launch on both paths, about 62,000 after 30,000 launches, when launches with 50 in flight were 16–20 % slower than on a fresh host | `grep nr_dying_descendants /sys/fs/cgroup/cgroup.stat` |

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

For a big run, start on a fresh VM, or drop the kernel's caches between waves of launches: the
kernel then frees the removed cgroups that only cached pages were keeping.

```bash
sync; echo 3 | sudo tee /proc/sys/vm/drop_caches
grep nr_dying_descendants /sys/fs/cgroup/cgroup.stat
```

```text
3
nr_dying_descendants 507
```

On the measurement host, with an older `mur` that left about four removed cgroups per launch, 1,500
launches took 17.3–17.5 s with 166,387 removed cgroups, 10.4–10.7 s after `drop_caches` left
1,311 of them, and 9.3–9.5 s on a fresh host. `drop_caches` does not clear the count every time:
after 30,000 launches with an older `mur`, which left 2 per launch, it left between 15 and 1,821.

## Launching many capsules at once { #many-at-once }

The figures in this section come from one AWS `m7i.16xlarge` (32 cores, 64 vCPU) running a fresh
Ubuntu 22.04 with kernel 6.8 and systemd 249, launching sealed capsules whose driver runs in a guest
worker, against a stub model that does no inference.

Through a [delegated parent](#delegated-parent) at 800 in flight, `mur` launched
213 to 218 launches per second (median 217) in three runs of 4,000, with 0 refused and under 0.01
removed cgroups per launch: it creates no cgroup for itself and never moves, so the kernel's
`cgroup_mutex` (below) has less to serialize.

With an older `mur`, which moved itself into a cgroup made for each launch, throughput had stopped
rising by 800 launches in flight and stayed at 130 to 150 launches per second up to 2,000: past
800, more in flight bought nothing. No launch refused at 800,
1,200, 1,600 or 2,000 in flight on either path; above 2,000 was not tested. The bound is the
kernel's `cgroup_mutex`, one lock that serializes every cgroup create, remove and process move on
the host: launching through a delegated parent at 800 in flight, it was held 86 to 93% of the time.
Host CPU peaked at 79 to 88%, and splitting the launches across 1 to 8 launchers gave the same or a
lower total.

With that older `mur`, bursts ran faster through a [delegated parent](#delegated-parent), and no
launch through it refused:

| Measured | Delegated parent ([Step 3](#delegated-parent)) | User manager ([Step 2](#user-manager)) |
|---|---|---|
| 37,044 capsules, three waves of 12,348 at 2,000 in flight | 297 s, 0 refused | 361 s, 0 refused |
| First wave of 12,348 | 96 s | 106 s |
| Launches per second, 800 to 2,000 in flight | 132 to 149 | 151 at 800, about 135 at 2,000 |
| CPU of the systemd user manager, 800 to 2,000 in flight | 0% | Peaks at 96 to 100% of one core, averages 41 to 48% |
| The same wave of 12,348 run three times, page cache not dropped | Runs 2 and 3 took 5% and 30% longer than run 1, 0 refused | Runs 2 and 3 took 14% and 26% longer than run 1, with 19 and 389 refused; on a second VM 17% and 33% longer, 0 refused |

Later bursts slow down when every launch leaves 2 removed cgroups that the kernel keeps, as every
launch did with that older `mur` and a user manager launch still does. The kernel keeps them while
the page cache holds pages of what that launch's `mur` wrote: in the measured runs its records,
conversation log, `--output` file and filesystem metadata. 30 s of idle released none. On the
user manager path they can also bring refusals back, when the user manager takes longer than the
30 s a launch waits for its scope. Six identical waves of 12,348 at 2,000 in flight on that path ran:

- waves 1 to 3 with no refusal;
- waves 4, 5 and 6 with 709, 844 and 253 launches refused with `E-RUN-012`, the first after 37,044
  launches with 71,760 removed cgroups on the host;
- after a page cache drop left 46 removed cgroups, a seventh wave like the first: 0 refused, at
  120.4 launches per second against 121.5.

Drop the page cache between bursts with `sync; echo 3 | sudo tee /proc/sys/vm/drop_caches`, which
needs root; [Step 5](#long-bursts) reads the count of removed cgroups before and after.

A launcher with the 1,024 open-file soft limit of an ssh login crashed at 500 launches in flight on
the 16-core `m7i.8xlarge`; [Step 4](#open-files) raises the limit.

Every number here comes from one host type, one kernel (6.8) and one systemd (249), and will differ
on others. Lock contention grows with the number of cores, so a larger host may level off at a
different point.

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
| `journalctl --disk-usage`, `nr_dying_descendants` | Read what a long burst leaves behind; a fresh VM or `drop_caches` between waves recovers launch speed |
| [Launches in flight](#many-at-once) | On a 32-core host, 217 launches per second at 800 in flight through a delegated parent; an older `mur` levelled off at 130 to 150 from 800 to 2,000 in flight, bound by the kernel's `cgroup_mutex` |
