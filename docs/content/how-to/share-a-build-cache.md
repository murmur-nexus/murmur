# How to share a build cache between capsules

A capsule that builds a Rust project in a fresh clone compiles every dependency from scratch, and
on a large workspace that takes most of the run. You can build the project once on the host and
import its target folder with [`mur build-cache add`](../reference/cli.md#mur-build-cache). From
then on, every capsule whose work folder holds the same `Cargo.lock` starts with a private copy of
that target folder as `CARGO_TARGET_DIR`, and Cargo reports the dependencies `Fresh` instead of
compiling them. Each capsule writes only its own copy, so no clone can change what another reads,
and nothing is fetched, so it works with no network.

The relevant manifest options are:

| Option | Controls |
|---|---|
| [capabilities.containment](../reference/containment.md#field-containment) | Which containment class the capsule's commands must run under |
| [capabilities.shell.allow](../reference/manifest.md#field-capabilities) | Which programs the capsule's commands may run, by name |
| [capabilities.filesystem.workdir_exec](../reference/containment.md#field-workdir-exec) | Whether build scripts the capsule compiles may run |
| [capabilities.resources.workdir_max_bytes](../reference/resource-limits.md#host-resource-limits) | The ceiling the seed counts against with the work folder |

---

## Step 1 — put the dependency sources at one fixed path

Cargo treats a compiled dependency as up to date only when its source sits at the same absolute
path as in the build that compiled it. Vendor the dependencies once into a folder outside every
clone:

```bash
cd ~/src/app
cargo vendor --locked /srv/vendor/app > /dev/null
```

In each clone a capsule will work in, create a `.cargo/config.toml` file pointing Cargo at that
folder:

```toml
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "/srv/vendor/app"
```

A shared `CARGO_HOME` registry at a fixed path works the same way. A vendored folder inside each
clone does not: its path differs per clone, so every dependency compiles again.

Build the seed in Step 2 against the same folder the capsules' clones read. `mur build-cache add`
compares the two and warns when they differ, and `mur run` leaves such an entry out.

## Step 2 — build the project on the host

Build in one clone, with an empty `CARGO_HOME` and the toolchain the capsules will use, into a
target folder of its own:

```bash
cd ~/src/app
CARGO_HOME=$(mktemp -d) cargo build --offline --locked --target-dir ~/build/app-target
```

Use the same Cargo command and profile the capsules will run: a `cargo check` target serves
`cargo check`, a `cargo build` target serves `cargo build`.

## Step 3 — import the target folder

```bash
mur build-cache add --lockfile ~/src/app/Cargo.lock ~/build/app-target
mur build-cache list
```

```text
added 3f1c…9a2e (2140 files, 812736410 bytes) from /home/alice/build/app-target
limit: 10737418240 bytes, the default: no --manifest or --workdir-max-bytes given
3f1c…9a2e  2140 files  812736410 bytes  rustc 1.0.0 (abcdef012 2026-01-01)  2026-11-20T21:00:00Z  /home/alice/build/app-target
```

The entry is keyed by the SHA-256 of that `Cargo.lock` and kept under `~/.murmur/build-cache/`.
Run `add` again after the lockfile or the toolchain changes; it replaces the entry for the same
lockfile whole. To remove an entry, delete its folder.

When your capsules declare a larger `workdir_max_bytes` than the default, pass the capsule's
`murmur.yaml`, or the folder holding it, as `--manifest`, so the target folder is judged by the
limit those capsules really have.

Before copying anything, `add` checks the target folder:

| Check | On failure |
|---|---|
| Its size against the work folder limit on the `limit:` line: `--workdir-max-bytes <BYTES>`, else the [`capabilities.resources.workdir_max_bytes`](../reference/resource-limits.md#host-resource-limits) of the capsule `--manifest <PATH>` names, else `10737418240` bytes | Refused with [`E-IO-005`](../reference/diagnostics.md#e-io-005), naming both sizes and where the limit came from; the store is unchanged |
| The folders its dependencies were compiled from, read from Cargo's dep-info files, against the folder the lockfile's project reads its dependencies from (its `.cargo/config.toml`, or Cargo's registry) | Stored, with a [`W-RUN-022`](../reference/diagnostics.md#w-run-022) warning naming both folders: a seed built from other sources gives no reused units |

```text
warning[W-RUN-022]: mur build-cache add: it was built from dependency sources in /home/alice/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f but the project at /home/alice/src/app reads its dependencies from /srv/vendor/app, so a capsule seeded with it gets no reused units: Cargo compiles every dependency again (https://docs.murmur.nexus/reference/diagnostics/#w-run-022)
```

[Checks](../reference/cli.md#build-cache-checks) lists how each folder is read and when two
folders match.

## Step 4 — lend the toolchain and the vendored folder

A contained capsule reads only what it is granted. In `~/.murmur/config.yaml`, lend the toolchain
and the vendored folder `read` through [`host_paths`](../reference/config.md#host-paths):

```yaml
host_paths:
  - path: /home/alice/.rustup/toolchains/stable-x86_64-unknown-linux-gnu
    access: read
  - path: /srv/vendor/app
    access: read
```

Then create the capsule's `murmur.yaml`, here in `~/capsules/app`, with a containment class and
the programs Cargo runs:

```yaml
capabilities:
  containment: scoped
  shell:
    allow: [bash, cargo, rustc]
```

This is enough for a project whose crates have no build scripts. A project with build scripts
or procedural macros needs more:

| Need | Grant |
|---|---|
| Linking build scripts and procedural macros | `cc`, `ld`, `as` and `ar` on `shell.allow`, and an `interpreter_runtime` entry for `cc` naming the folders it reads, as [Derived interpreter runtimes](../reference/containment.md#derived-interpreter-runtime) describes |
| Compiling large crates | A larger [`capabilities.resources.memory_bytes`](../reference/resource-limits.md#address-space-and-memory): `rustc` on a large crate needs more address space than the default |
| Running a test that starts the crate's own binary | `cc` and `ld` on `shell.allow` and the `interpreter_runtime` entry for `cc`, plus `workdir_exec: true`. The seed's copy of such a test names the host build's target folder, which the capsule cannot reach, so the copy is dropped at staging and Cargo links the test again in the capsule |
| Running build scripts | [`capabilities.filesystem.workdir_exec: true`](../reference/containment.md#field-workdir-exec), which caps the achieved class at `advisory`: a build script is a program the capsule compiled, and `scoped` and `sealed` run none. Commands still run under Landlock on Linux, so the store stays out of their reach. Every workspace crate with a `build.rs` compiles and runs it again in each clone, so this applies even when every dependency is seeded |

[Cargo and rustup](../reference/capsule-limits.md#cargo) lists the error each missing grant gives
and a complete manifest for a build through the rustup proxies.

Put the toolchain's own `bin` folder first on `PATH` when you run `mur`, so `cargo` and `rustc`
resolve to the toolchain you lent rather than to the rustup proxies in `~/.cargo/bin`, which read
`~/.rustup` outside it.

## Step 5 — check a clone

```bash
mur build-cache check --manifest ~/capsules/app ~/clones/app-2
```

```text
work folder: /home/alice/clones/app-2
limit:       10737418240 bytes, the default: /home/alice/capsules/app/murmur.yaml declares no capabilities.resources.workdir_max_bytes
Cargo.lock:  3f1c…9a2e
entry:       /home/alice/.murmur/build-cache/3f1c…9a2e (2140 files, 812736410 bytes, rustc 1.0.0 (abcdef012 2026-01-01))
size:        812736410 bytes in the entry + 1840221 bytes in the work folder = 814576631 of 10737418240 bytes (capabilities.resources.workdir_max_bytes): fits
sources:     built from /srv/vendor/app; this work folder reads its dependencies from /srv/vendor/app: they match
reuse:       212 of 212 dependency units would be reused; workspace members always rebuild
result:      the entry applies: a session here is seeded with it
```

`check` reads only: it builds nothing and writes nothing. It exits `0` when the entry applies and
`1` when there is no `Cargo.lock`, no entry, or the entry does not apply. The size is judged
against the same limit as `add`: `--workdir-max-bytes` when given, else what the `--manifest`
declares, else `10737418240` bytes. Name the capsule's manifest whenever it declares a larger
`workdir_max_bytes`: without it, a work folder only that capsule can hold reports `does not fit`.
[`mur build-cache`](../reference/cli.md#build-cache-output) lists every line.

## Step 6 — run a capsule on another clone

```bash
mur run --task task.md --workdir ~/clones/app-2
```

```text
build cache: seeded 2140 files, 812736410 bytes from /home/alice/.murmur/build-cache/3f1c…9a2e in 412 ms (2140 reflinked, 0 copied); CARGO_TARGET_DIR=/home/alice/.murmur/records/home/alice/clones/app-2/ses_019ed2af53da75c2aefee84ee10c34af/home/.cache/cargo-target
murmur: url localhost:52222
session: ses_019ed2af53da75c2aefee84ee10c34af
status:  ok
```

The copy is in the session's own home folder, so it never touches the work folder, and it is
removed when the session ends. A command that runs `cargo build -v --offline` prints
`Fresh <crate>` for every dependency in the entry, and `Compiling <crate>` for the clone's own
crates, whatever their file times. The seed holds Cargo's outputs for every package, but its
record of what is built only for the packages `Cargo.lock` lists from a registry or git source:
workspace members and path dependencies have none, so Cargo compiles them from the clone. Cargo's
copies of built programs at the top of `debug/` and `debug/examples/` are left out too, so no
program built in another checkout runs from `$CARGO_TARGET_DIR`. `session_start.build_cache` in
the trace records the same
[fields](../reference/observability-schemas.md#session-start-build-cache).

When the entry matches but cannot be used, the run prints
[`W-RUN-014`](../reference/diagnostics.md#w-run-014) with the reason and builds without it. That
includes an entry whose dependencies were compiled from folders this clone does not read:

```text
warning[W-RUN-014]: build cache entry /home/alice/.murmur/build-cache/3f1c…9a2e matches this work folder's Cargo.lock but was not seeded: it was built from dependency sources in /srv/vendor/app but this work folder reads its dependencies from /srv/vendor/app-2, so Cargo would reuse none of its units; this run builds without it (https://docs.murmur.nexus/reference/diagnostics/#w-run-014)
```

An entry added by an earlier `mur` records no folders, and a configuration `mur` cannot read (an
inline table, a `local-registry` source, a `.cargo` that is a link) gives an unknown result; both
are seeded as if they matched.

## Limits

| Limit | What it means |
|---|---|
| Exact lockfile match | A `Cargo.lock` that differs by one byte finds no entry and builds cold. No nearest match is tried |
| Same inputs as the host build | A unit is `Fresh` only with the same `rustc`, the same effective Cargo configuration and its sources at the same absolute path. A `~/.cargo/config.toml` the host build read but the capsule cannot changes the profile and rebuilds everything: lend it, or build without it |
| A target folder copied by hand | Only a seed leaves out the record of the clone's own crates. A target folder you copy yourself and point `CARGO_TARGET_DIR` at is judged by Cargo on file times alone, so a checkout whose sources are older than that build reuses the other checkout's crates and runs its programs |
| Same dependency folder | An entry built from other dependency folders is stored with `W-RUN-022` and left out at staging with `W-RUN-014`. The check reads `.cargo/config.toml` in the work folder and its parents; it cannot see a `CARGO_HOME` or `--config` the capsule's commands set themselves |
| The store is yours to fill | Only `mur build-cache add` writes the store; nothing a capsule produces is copied into it. Whatever folder you import becomes what every later capsule on that lockfile starts from. `add` refuses a folder inside `~/.murmur` |
| Containment | On a Linux host with Landlock no command can open the store, whatever class the capsule declares, `workdir_exec: true` included. On a host without Landlock (macOS, older Linux) and under `mur run --unconfined`, nothing in the kernel stops a command that names the store by its path; the seed is still provided |
| Disk | The seed counts against `capabilities.resources.workdir_max_bytes` at its full size, reflinked or not. An entry that would pass the ceiling is not seeded. On btrfs and XFS the copy shares extents with the store and costs almost nothing; on other filesystems it is a full copy. A `mur` process killed before its session ends leaves the seed in the session's records directory until [`trace.retain`](../reference/manifest.md#trace-retain) removes it |
| Cargo only | The lookup reads `Cargo.lock` at the work folder's root and sets `CARGO_TARGET_DIR`; no other toolchain is cached |

## Summary

| Feature / setting | How it works |
|---|---|
| `mur build-cache add --lockfile <lock> <target>` | Imports a host-built target folder, keyed by the lockfile's SHA-256 |
| `mur build-cache add --manifest <murmur.yaml>` | Refuses a target folder larger than the capsule's `workdir_max_bytes` (`E-IO-005`); the `limit:` line names the manifest |
| `--workdir-max-bytes <bytes>` on `add` or `check` | The work folder limit in bytes; wins over `--manifest`. With neither, `10737418240` |
| `mur build-cache check [--manifest <murmur.yaml>] [workdir]` | Reports whether an entry applies: limit, size, sources, reused units; exit `0` or `1` |
| `mur build-cache list` | Shows every entry: key, files, bytes, `rustc`, when added, source |
| Matching | `Cargo.lock` at the `--workdir` root, byte for byte |
| The seed | A private copy in `<records_dir>/home/.cache/cargo-target`, named by `CARGO_TARGET_DIR` in every command, removed when the session ends |
| Reporting | One `build cache:` line on stderr, `session_start.build_cache` in the trace, `W-RUN-014` when an entry was not used, `W-RUN-022` when `add` stores an entry built from other sources |
