# preset-runtime-rust-sdlc 0.28.0

A Transit board that takes one change to a Rust command line project from request to merged code. It
spends most of its effort checking that the result is real: it runs the program built from main and
from the change, and looks for the difference the card asked for.

## Stages

| Stage | What happens |
|---|---|
| Intake | A person approves the card by moving it to Plan |
| Plan | A capsule writes what must be true when the change is done, and tests for what must stay true |
| Route | A script rebases the branch and picks how carefully to review |
| Build | A capsule writes the code |
| Review | A capsule reviews the diff |
| Host | A person runs the checks no capsule can |
| Guard | A script checks that no working test broke |
| Verify | A capsule checks the result against the plan, without seeing the diff |
| Ship | A script opens the pull request, and merges it if you allow that |
| Observe | A script checks the merged code and proposes follow-up cards |

Plan, Build, Review, Verify and Ship's rescue each bind a team of one, a roster folder under `rosters/`:

| Stage or track | Roster | Model | Effort |
|---|---|---|---|
| Plan | `rosters/plan` | `claude-opus-5-5` | `medium` |
| Build | `rosters/build` | `claude-sonnet-5-5` | `high` |
| Review.standard | `rosters/review-standard` | `claude-sonnet-5-5` | `medium` |
| Review.careful | `rosters/review-careful` | `claude-opus-5-5` | `medium` |
| Verify | `rosters/verify` | `claude-sonnet-5-5` | `medium` |
| Ship.rescue | `rosters/ship-rescue` | `claude-haiku-5-5` | `medium` |

Each roster's one member runs the capsule `capsules/<transport>/<role>/`, with thinking enabled. The
member's `model`, `effort` and `thinking` in `roster.yaml` are what the stage runs with; the capsule's
`murmur.yaml` holds the role's defaults under `inference`, and its instructions are the
`instructions.md` beside it.

What must be true is the card's contract. It stays on the board: in the card's clone, and after the
merge in `.nexus/transit-run/contracts/`, where the next cards' Plan reads it. No commit the board
pushes holds one, so a project may ignore `contracts/` or use a folder of that name for itself.

## Criteria the capsules cannot run

A criterion about what a program or test does passes only when something ran it. Verify runs most of
them. When one needs a program no capsule has, such as `node` or `npm`, Plan gives it one of these
kinds:

| Kind | Who runs it | What the card waits for |
|---|---|---|
| `ci` | The pull request's CI. The criterion names the check and a line its log prints: ``ci: check `test` shows `llms.txt has no HTML comments` `` | Ship merges, and the card leaves Ship, only when that check succeeded on the pull request's head commit and its log shows the line. A check that failed sends the card back to Build with its log. A check that did not run, was skipped, or ran without the line stops the card for a person, also when a person merged the pull request first |
| `host` | A person, at Host | Verify judges the output they recorded |

Route sends a `ci` criterion back to Plan when its check is not written that way, or when no file
under `.github/workflows/` names the check. Verify gives a `ci` criterion the outcome `CI` and does
not stand in for it with a search of the source. The pull request lists both kinds under
`### Not run by the capsules`, or says the capsules ran every criterion.

## What you need

- `mur` from murmur v0.18.0 or later, and nexus 0.6.0 or later
- rustup with `rustfmt` and `clippy`, `git`, `jq` and a C compiler
- The system libraries the project links, such as `libseccomp-dev`. Name them in `apt_packages`
  ("System packages")
- A Claude Code login, or an Anthropic API key
- A GitHub token for the project's repository

The project is a GitHub repository with a committed `Cargo.lock` and an `AGENTS.md`.

## Install and start

```sh
nexus transit preset install <this folder> --project <project>
bash <project>/.nexus/transit/scripts/board.sh start daemon
```

The install asks for each setting and lists what is left to do, the GitHub token's permissions
included. `board.sh start` names anything missing before it starts. It also starts each program the
tests need inside the Build, Review and Verify capsules, and compiles the trunk's tests offline. The
first compile can take as long as a full build; later ones compile only what changed.

## Size a new project

Each capsule has a memory limit, and may have a CPU limit. A run that needs more memory than its limit
is killed, and one held to a CPU limit gets slower when it needs more.

The defaults fit the host. Every CPU and memory setting is `auto`:

| Setting | On `auto` |
|---|---|
| `<stage>_cpu_percent` | No CPU limit: the kernel shares the cores among the capsules running |
| `<stage>_memory_bytes` | The host's total memory less `capacity.memory_reserve`, divided by `max_concurrent_capsules`, rounded down to 512 MiB |

Each machine works `auto` out when it installs, so the capsule manifests are files of each machine.
On a 32 vCPU host with 128 GiB, each capsule may use 42 GiB. Where the host gives no memory figure,
a memory setting on `auto` is 2 GiB. Each capsule runs cargo with as many jobs as the smaller of
Build's and Review's CPU in cores; on `auto`, the host's vCPUs divided by `max_concurrent_capsules`.

Set a number when:

- the host is shared with other work, and the board should use less of it;
- you know what a stage needs. Murmur uses these for Build, Review and Verify:

```sh
nexus transit preset install <this folder> --project <project> \
  --set build_cpu_percent=600 --set build_memory_bytes=10737418240 \
  --set review_cpu_percent=600 --set review_memory_bytes=10737418240 \
  --set verify_cpu_percent=600 --set verify_memory_bytes=10737418240
```

The board never changes a number you give: every later install keeps it. `--set <name>=auto` gives
the setting back to the host.

A new project needs nothing more. When the kernel kills a run at a memory limit on `auto`, the board
raises that stage's limit, runs the card again, and keeps the new limit for the next run in
`.nexus/transit/learned-limits.json`, which install keeps out of git. A limit you give with `--set` is never
raised: the card stalls with the `--set` that gives the stage more. `nexus transit capacity` lists
what the board learned under `learned limits`; delete the file, or an entry, to undo it.

To measure a project, run one card through the board, then `nexus transit capacity --project
<project>`. Under `suggested limits` it shows what each stage used at its peak, and suggests a limit
for each. A suggestion for a setting on `auto` is for information only. For a number, it names the
`--set` that applies it, and the command on its `apply` line applies them all; commit what changed.

The stage then starts again with no measured run, because the capsule's manifest changed. Until 3 runs
are measured, the scheduler expects the new CPU limit, and the memory that `expected_memory` in
`preset.yaml` gives the stage.

| To | Do it after |
|---|---|
| Raise a limit | One run |
| Lower a limit | Several cards of different sizes |

A memory peak includes cached files, so a build can reach a small limit without needing more.

`capacity` does not size Route, which is a script. `route_timeout_secs` is 3600 by default, enough
for a cold build of a large workspace; give a larger number with `--set route_timeout_secs=<seconds>`
when Route needs more.

## Extra programs

`extra_programs` lets the Build, Review and Verify capsules run more programs, by name. Plan and Ship
do not get them.

| To | Do |
|---|---|
| Allow programs | Install again with `--set extra_programs=python3,cmake` |
| Allow a script, such as one that starts with `#!/usr/bin/python3` | Name its interpreter too: `--set extra_programs=<script>,python3` |
| Allow none | Install again with `--set extra_programs=` |
| Run `cargo-nextest` | Nothing: Plan, Build, Review and Verify may run it already |
| Allow a name such as `g++` or `python3.12` | Not possible: a name holds only letters, digits, `_` and `-` |
| Allow `npm` | Not possible: run the tests that need it in the pull request's CI ("Criteria the capsules cannot run") |

`extra_programs` allows a program by its name and nothing else. `npm` needs more: `node`, read access
to Node's install folder, `/etc/ssl` and `/usr/bin` (`interpreter_runtime` in the manifests), and a
package registry in `network.allow`. The board gives none of these, so `board.sh start` refuses `npm`
and any other program that needs more than its name.

`board.sh start` checks most programs with `<program> --version`. When that fails on this machine too,
as it does for `openssl` and `tmux`, the program cannot be checked: the start prints a `note` and goes
on.

## System packages

`apt_packages` names the Debian or Ubuntu packages this machine must have for the project to compile,
such as a library the project links: `libseccomp-dev`. It is recorded in the project, like every
setting.

| To | Do |
|---|---|
| Name packages | Install again with `--set apt_packages=libseccomp-dev,zlib1g-dev` |
| Name none | Install again with `--set apt_packages=` |
| See what a project names | `nexus transit preset needs preset-runtime-rust-sdlc --project <project> --json`, or `--repo <url>`, under `systemPackages` |

Each item must be an apt package name: lower-case letters, digits, `+`, `-` and `.`, starting with a
letter or digit, at least two characters. The install refuses anything else, such as `-y`, `foo;rm`,
`http://x` or `libfoo=1.0`, and writes nothing.

nexus installs none of these packages and needs no root. A person, or the program that prepares the
machine, reads them from `preset needs` and installs them. When the tests of the trunk do not compile,
`board.sh preflight` and `board.sh start` add the packages that `dpkg-query` says this machine does not
have to the `MISSING` line. On a machine without `dpkg-query` they add nothing.

## Build output

A cargo build can take many gigabytes, so the board removes what nothing reuses.

Removed:

- **Verify's target folders**, when its run ends in any way. This covers the capsule's `/tmp` and home
  folder, which `mur` keeps with the session's records, and the card's folder under `<verify_dir>/work/`.
  `verification.md`, the trace and the logs stay.
- **The regression comparison's folder**, `~/.cache/rsdlc/regress-<key>`, when Guard or Ship is done with
  it or is stopped. Each comparison therefore compiles from nothing.
- **Old build folders** in `~/.cache/rsdlc`, by Observe, once they are more than 7 days old.

Kept, because a later run uses it:

- **The vendored crates** in `vendor_dir`: the capsules build offline from them.
- **mur's build cache**: for a large workspace, the board fills it so that a capsule does not start from
  nothing.
- **`target-<key>`** in `~/.cache/rsdlc`, one for each card's clone: Route, the gate on the host and Ship
  share it. Observe removes it once it is more than 7 days old.
- **Observe's clone and target folder**, `clone-observe-<hash>` and `target-observe-<hash>`: one pair for
  each board, used by every Observe.
- **The bundle** in `<verify_dir>/bundles/<card>`: the sources and programs Verify gets, with no target
  folder. A retry of Verify needs it.

## More

- Every setting, with its default: `package.yaml`
- Model, effort and thinking per stage: `rosters/<stage>/roster.yaml`; the defaults: each capsule's `murmur.yaml`
- Everything specific to Rust, to adapt the board to another language: `scripts/stack.sh`
- Design and decisions: `DESIGN.md`
