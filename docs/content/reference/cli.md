# CLI Commands

Every `mur` command, its flags, and what each one does.

## Commands

| Command | Purpose |
|---|---|
| `mur build` | Build a `.mur.zip` from a source directory |
| `mur new` | Scaffold a formation, or (beta) generate a `murmur.yaml` from a plain-language task description |
| `mur publish` | Publish a built artifact into the global store |
| `mur install` | Fetch and install artifacts from the global store, the configured sources, or a file |
| `mur precompile` | Compile WASM artifact files for this machine, so their first launch skips compiling |
| `mur build-cache add` | Import a Cargo target folder built on this host, so capsules on a matching `Cargo.lock` start warm |
| `mur build-cache check` | Report whether a work folder's `Cargo.lock` has an entry and whether a session there is seeded with it |
| `mur build-cache list` | List the imported Cargo target folders |
| `mur cgroup sweep` | Remove the cgroups killed launches left under the delegated parent |
| `mur list` | List installed artifacts in the project or global store |
| `mur pins` | Show what `murmur.lock` pins for each artifact `murmur.yaml` declares, and whether each pin fits this `mur`; changes nothing |
| `mur pins set` | Pick an exact version of one declared artifact, in `murmur.yaml` and `murmur.lock` |
| `mur pins apply` | Move every pin that does not fit this `mur` to a version that does, in `murmur.yaml` and `murmur.lock` |
| `mur doctor` | Check every artifact declared in `murmur.yaml` against the project and global stores |
| `mur version` | Print this `mur`'s version, the WIT level it serves and that level's package versions |
| `mur run` | Run a capsule with lockfile-aware artifact resolution |
| `mur ps` | List the capsules running on this machine |
| `mur token` | Print a door token of a running capsule |
| `mur auth` | Write an OAuth credential's entry, sign in to it, show whether it is signed in, and sign out |
| `mur watch` | Stream live events from a running capsule's output to stdout |
| `mur cancel` | Stop one running task on a capsule, leaving the session running |
| `mur stop` | End one running capsule, or every member of a formation, and report what was left behind |
| `mur control` | Show or change what a running capsule's `control:` block lets a controller change |
| `mur deploy run` | Upload a capsule to an existing VM and return its public URL |
| `mur deploy ls` | List every deployment and whether its capsule answers now |
| `mur destroy` | Take a deployment down on its host and remove its record |
| `mur conversation ls` | List the durable conversation records, or place one message id in them |
| `mur conversation show` | Print one context: its record header, every message and its harness session |
| `mur conversation rm` | Remove one context's record directory, whole, or every conversation of one capsule |
| `mur conversation truncate` | Drop the oldest messages from a record, keeping the newest N |
| `mur trace show` | Human-readable summary of a single `trace.jsonl` session |
| `mur trace steps` | Turn-by-turn tree of what one session's agent did |
| `mur trace diff` | Side-by-side metric comparison of two sessions |
| `mur trace report` | Aggregate statistics across a set of sessions |
| `mur trace list` | List the sessions of one workdir root, newest first |
| `mur trace rm` | Remove one ended session's records directory, the work folder the runtime created for it, and its stale running record |
| `mur trace sweep` | Remove every empty directory under `~/.murmur/records` |
| `mur trace verify` | Check a session's sealed records with the host's public key alone, naming the first line that changed |
| `mur trace attach` | Attach an outside party's judgment to a session's sealed record, as a separate file |
| `mur trace export` | Pack one ended session's sealed record into a bundle that verifies anywhere with the host's public key |
| `mur eval show` | Human-readable (or JSON) summary of a single `eval.jsonl` session |
| `mur eval diff` | Side-by-side scorer comparison of two eval sessions, or with `--run` the arms of one `mur eval run` |
| `mur eval run` | Drive a multi-case dataset against a capsule, and optionally a variant, and judge each run by the case's check |
| `mur search` | Search an artifact index for artifacts matching a keyword |
| `mur index` | Write the artifact index for one release's `.mur.zip` assets |
| `mur topology` | Render capsule sessions as a DAG from Grafana Tempo OTel data |

---

## Piped output { #piped-output }

Every `mur` command stops writing when the program reading its output goes away, as
`mur trace show <session> | head -1` does after one line, and exits with the status it would have
had with its output open.

| What happens to the output | Effect on the command |
|---|---|
| Its reader closes standard output or standard error | The rest of that stream's output is dropped. The command finishes its work — an install or removal completes — and exits with its own status |
| Its reader closes the stream under [`mur watch`](#mur-watch) | The watch ends with exit 0. The capsule keeps running |
| A write to standard output fails for another reason, such as a full disk | A command that otherwise succeeded reports `E-IO-003` `failed to write to standard output` and exits 1. A command that failed keeps its own error |
| Its reader closes either stream under [`mur run`](#mur-run) | The session keeps running to its own end and keeps the lines it could not write. See [A closed stream](#mur-run-closed-stream) |

---

## Driving mur from another program { #machine-interface }

A program that runs `mur` and parses its output asks [`mur version --json`](#mur-version) once what
this `mur` serves, and looks its command up in `commands`:

| What `commands` holds for the command | What the program does |
|---|---|
| A number the program was written for | Run the command and parse its output |
| A number the program does not know | Refuse with a message: the command's output changed shape |
| No key | Refuse with a message: this `mur` does not serve the command |

Compare `commands`, not `mur_version`. A release reports `X.Y.Z`. A build from `main` reports
`X.Y.Z-dev`, where `X.Y.Z` is the next release, and its `commit` names the build, or is `null` for
a build made outside a git checkout.

A command's number moves only when its output breaks for an existing consumer:

- a key removed or renamed;
- a key's type or meaning changed;
- a different number of lines or objects.

A new key does not move it, and a consumer ignores keys it does not know. A command that is removed
loses its key.

`mur --version` prints `murmur-cli <version>`, for people and installers.

| Key | Number | Output |
|---|---:|---|
| `auth configure --json` | 1 | [`mur auth configure --json`](#mur-auth-configure): one object naming the entry written; exit 0 when it is written, 1 with an error code when it is refused |
| `auth import` | 1 | [`mur auth import`](#mur-auth-import): reads one refresh token on standard input; exit 0 when it is stored, 1 with `E-AUTH-001` or `E-AUTH-005` when it is refused |
| `auth status --json` | 1 | [`mur auth status --json`](#mur-auth-status-json) |
| `control show --json` | 1 | [`mur control`](#mur-control) |
| `conversation ls --json` | 1 | [`mur conversation ls`](#mur-conversation-ls) |
| `conversation show --json` | 1 | [`mur conversation show`](#mur-conversation-show) |
| `deploy run --json` | 1 | [`mur deploy run`](#mur-deploy-run-output), in a build with `mur deploy` |
| `doctor --json` | 1 | [`mur doctor --json`](#mur-doctor-json) |
| `eval diff --run --json` | 1 | [`mur eval diff --run`](#mur-eval-diff-run) |
| `eval show --json` | 1 | [`mur eval show`](#mur-eval-show) |
| `install --json` | 1 | [`mur install --json`](#mur-install-json): one object naming what was installed and each failure; exit 0 when everything installed, 1 when anything failed |
| `list --json` | 1 | [`mur list --json`](#mur-list-json) |
| `pins --json` | 1 | [`mur pins --json`](#mur-pins-json) |
| `precompile --json` | 1 | [`mur precompile`](#mur-precompile) |
| `ps --json` | 1 | [`mur ps --json`](#mur-ps-json) |
| `run --explain-scope --json` | 4 | The `--explain-scope` row of [`mur run`](#mur-run). Schema 3 carries `inference`; schema 4 adds `inference.from_roster`, the keys a [roster member](roster.md#member-inference) set. A `mur` reporting 3 or higher honours the [`effort` and `thinking`](manifest.md#inference-effort-thinking) keys; one reporting a lower number warns [`W-SEC-019`](diagnostics.md#w-sec-019) and runs without them |
| `run --json` | 1 | [Readiness line](#mur-run-json) |
| `run --output` | 1 | The `--output` row of [`mur run`](#mur-run) |
| `run --roster --json` | 1 | [Launching a formation](#mur-run-roster) |
| `token` | 1 | [`mur token`](#mur-token): standard output is the token |
| `trace attach --json` | 1 | [`mur trace attach`](#mur-trace-attach) |
| `trace export --json` | 1 | [`mur trace export`](#mur-trace-export) |
| `trace list --json` | 1 | [`mur trace list`](#mur-trace-list) |
| `trace rm --json` | 1 | [`mur trace rm`](#mur-trace-rm) |
| `trace verify --json` | 1 | [`mur trace verify`](#mur-trace-verify) |
| `version --json` | 1 | [`mur version`](#mur-version) |

---

## Session addresses { #session-addresses }

Every command that names a session spells the address the same way.

| Form | Example | Names |
|---|---|---|
| Full ID | `ses_019f01a940ce7761854e768ecbe3d399` | The session with that ID: `ses_` followed by 32 hex characters. In the recorded set it is looked up in the workdir root's records group first, then in every records group under `~/.murmur/records`, so it resolves from any folder |
| Suffix | `d399` | The one session whose ID ends with those characters, matched case-insensitively. Any length in the recorded set; 4 characters or more in the running set. Two or more matches are refused, and the refusal lists them. In the recorded set, only the workdir root's sessions are matched |
| Ordinal | `@1`, `@2` | The most recent session, the second most recent, and so on. Session IDs sort in creation order, so `@N` counts back from the newest. In the recorded set, only the workdir root's sessions are counted |
| Path | `~/.murmur/records/…/ses_019f…/trace.jsonl` | The record file at that literal path, taken verbatim. `mur run --resume` also accepts the session's records directory itself |

What an address is resolved against depends on what the command needs.

| Command | Candidate set | `@1` means |
|---|---|---|
| [`mur run --resume`](#mur-run), [`mur trace show`](#mur-trace-show), [`mur trace steps`](#mur-trace-steps), [`mur trace diff`](#mur-trace-diff), [`mur trace report`](#mur-trace-report), [`mur eval show`](#mur-eval-show), [`mur eval diff`](#mur-eval-diff) | The `ses_*` [records directories](workdir.md#records-directory) of one workdir root, whether or not the session is still running. A full ID missing from that root is also looked up in every other records group under `~/.murmur/records`, delegated children's included | The most recent recorded session |
| [`mur watch`](#mur-watch), [`mur cancel`](#mur-cancel), [`mur stop`](#mur-stop), [`mur token`](#mur-token) | The [running-capsule records](#running-capsule-records) for this whole machine | The most recent running session |

The recorded set is the records group of one workdir root: the directory a run was given as
`--workdir`, or `<manifest-dir>/workdir`. [`mur trace list`](#mur-trace-list) prints it in `@N`
order. The `mur trace` and `mur eval` commands take it as their
own `--workdir`, `./workdir` by default; `mur run --resume` uses its launch's own. Each group is under
`~/.murmur/records`, so these commands need a `HOME` that can hold `~/.murmur` and are refused with
[`E-IO-004`](diagnostics.md#e-io-004) otherwise; the path form reads no group. See
[Records directory](workdir.md#records-directory).

`mur watch`, `mur cancel`, `mur stop` and `mur token` have to reach a process, so they take the three forms that
name a session and refuse the path form: a path names a directory on disk, which says nothing
about whether a process is running. An address naming a session that has stopped reports
[`E-RUN-022`](diagnostics.md#e-run-022) rather than resolving to a different capsule.

Omitting the address selects a default:

| Command | Bare form means |
|---|---|
| `mur run --resume` | `@1` |
| `mur trace show` | `@1` |
| `mur trace steps` | `@1` |
| `mur trace diff` | `@2 @1` |
| `mur trace report` | every session in the workdir |
| `mur eval show` | `@1` |
| `mur eval diff` | `@2 @1` |
| `mur eval diff --run` | `@1`, the most recent [eval run](#mur-eval-diff-run) |
| `mur watch` | `@1` |
| `mur token` | `@1` |

`mur trace diff` and `mur eval diff` take their arguments in *before, after* order, so the bare
`@2 @1` puts the older run in the Run A column and the delta column reads forwards in time. Both
take two addresses or none; one address is refused.

A full ID in the recorded set is refused in two cases:

| Case | The refusal |
|---|---|
| No records group holds it | Names the workdir root's records group, `~/.murmur/records`, and how many other records groups it looked in |
| The workdir root's group does not hold it and two or more other records groups do | Lists each session's records directory and asks for the path form: the session's `trace.jsonl`, or its `hooks/eval.jsonl` under `mur eval` |

An address matching no session, or several, is refused with
[`E-TRC-002`](diagnostics.md) under `mur run` and `mur trace`,
[`E-EVAL-002`](diagnostics.md) under `mur eval`, and
[`E-RUN-022`](diagnostics.md#e-run-022) under `mur watch`, `mur cancel`, `mur stop` and `mur token`.

---

## Running-capsule records { #running-capsule-records }

Every running session holds one record on this machine, and removes it when the session ends. An
agent session's record says where its [A2A door](../how-to/capsules-a2a-messaging.md) is; a
[script capsule](../concepts/capsules.md#script-capsules) binds no door, and its record's `url` is
`null`.

| Property | Value |
|---|---|
| Location | `~/.murmur/running/<session_id>.json` |
| Directory mode | `0700` |
| File mode | `0600` |
| Written by | The runtime: for an agent session, once the capsule is serving its door and just before `mur run` prints its URL; for a script capsule, once its trace's `session_start` is written |
| Durability | Renamed into place, so a reader never sees half a record, but not synced to disk: after a power loss or kernel crash a record can be missing, empty or cut short, and an empty or cut-short record is unreadable and is removed on the next read like any other |
| Removed by | The runtime, when the session ends |

A session whose manifest declares `control:` also holds its control token beside its record, at
`~/.murmur/running/<session_id>.control`, mode `0600`, removed with the record — see
[Control surface](control-surface.md#token).

Each record carries the session id, the capsule address as `url` (`null` for a script capsule),
the process id and its start time, the capsule name and version, the session's work folder as
`workdir`, the session's [records directory](workdir.md#records-directory) as `records_dir`,
whether the session outlives its launcher, and the time it started. It carries nothing from the
environment: no API key, no granted variable.

A record that is a JSON object with a string `session_id` and no `records_dir` key was written by
an older `mur`. Its capsule may still be running, and only the `mur` that started it can stop it.

| Command | What it does with an older `mur`'s record |
|---|---|
| [`mur ps`](#mur-ps) | Names it on stderr, as a `skipped:` line, and lists no row for it |
| Every command, `mur ps` included | Leaves it in place: none reads, verifies, signals or removes it, so `mur stop`, `mur watch`, `mur cancel` and `mur token` answer as if it were absent |

A session that is a [member of a formation](#mur-run-formation) also records its formation, and a
member [`mur run --roster`](#mur-run-roster) launched records its roster name and whether it is the
entry member. A session in no formation writes none of these keys. They group and label records;
none grants anything.

| Key | Written when | Value |
|---|---|---|
| `formation_id` | The session is a member of a formation, a member's delegated sub-capsule and a session started by hand with `MURMUR_FORMATION_ID` included | The formation id |
| `formation_member` | `mur run --roster` launched the session as a member. A member's delegated sub-capsule and a session started by hand with `MURMUR_FORMATION_ID` write no such key | The member's roster name, the `session_start.formation_member` of its [trace](observability-schemas.md#session-trace-tracejsonl). Members running the same capsule share a `capsule_name`; this name tells them apart |
| `formation_entry` | `mur run --roster` launched the session as the formation's [entry member](roster.md#entry-member), as its formation channel says. Every other member, a member's delegated sub-capsule and a session in no formation write no such key | `true` |

A record whose `formation_id` is not a formation id, or whose `formation_member` is not a
[member name](roster.md#fields), is unreadable, and is removed on the next read like any other
unreadable record.

Three more keys say what ends the session other than `mur stop`. Each is written only when it
applies, so a standalone session's record carries none of them.

| Key | Written when | Value |
|---|---|---|
| `formation_lifeline` | The session holds a formation lifeline: [`mur run --roster`](#mur-run-formation) started it | `true` |
| `formation_launcher` | The session holds a formation lifeline and its formation channel named the launcher | `{"pid": <pid>, "process_start": "<start time>"}` — the launcher's process id and start time, read the same way as the record's own |
| `spawned_by` | The session is a delegated sub-capsule | The session id of the session that delegated to it |

[`mur stop <formation-id>`](#mur-stop-formation) reads these keys to find the launcher and to
decide which members it stops itself. A `formation_launcher` that is not an object with an integer
`pid` and a string `process_start` makes the record unreadable.

A session whose manifest declares [`network.authentication`](manifest.md#field-network-authentication)
also records every door token it minted. A public door's record carries neither key.

| Key | Written when | Value |
|---|---|---|
| `door_token` | The manifest declares `network.authentication` | The operator token. [`mur ps`](#mur-ps), [`mur stop`](#mur-stop), [`mur watch`](#mur-watch) and [`mur cancel`](#mur-cancel) present it to the door when they name the session by address |
| `credentials` | `network.authentication.credentials` declares at least one credential | `{"<name>": "<token>", …}`, one entry per declared credential. The operator token is never an entry |

[`mur token`](#mur-token) prints either. `mur ps` prints neither.

Taken together the records are a map of every reachable capsule on the machine, readable by
anything running as the same user. The `0700` directory and `0600` files are what keep that map
owner-only, and both modes are reapplied on every write.

### A record is a hint { #running-record-is-a-hint }

Nothing can guarantee a record is removed — a capsule killed outright writes no farewell — so every
read verifies it in three layers, and a session is reported as running only when all three hold.

| Layer | Question | Alone it proves |
|---|---|---|
| 1 | Is a process holding that process id? | Little: process ids are handed out again |
| 2 | Did that process start when the record says it did? | That the process id was not reused by something unrelated |
| 3 | Does the capsule's agent card answer, naming that session? | That the capsule is the one being addressed and can still respond |

Layer 3 reads the public card, or, for a record holding a `door_token`, the
[extended card](agent-card.md#extended-card) with that token. A record with a `null` `url` has no
door to ask: layers 1 and 2 decide it, and a process that passes both is running.

Reading the records removes a record only on evidence that its process is gone — that is the only
sweep there is, and it is enough because a record is never treated as truth.

| Reading | The record | Signalled by `mur stop` |
|---|---|---|
| Layer 1: no process holds the process id | Removed | No |
| Layer 2: the process started at another time | Removed — the process id was reused | No |
| Layer 2: the process's start time could not be read | Kept, reported as unreachable | No |
| Layer 3: the agent card did not answer for the session | Kept, reported as unreachable | Yes |

A kept record names a process that is alive, and the command reports
[`E-RUN-023`](diagnostics.md#e-run-023) instead of throwing the address away. A capsule started by
`mur` v0.4.0 or earlier fails layer 3 until it ends: this version cannot read a session from
[its agent card](agent-card.md#no-supported-interfaces).

When `~/.murmur/running/` itself cannot be read, every command that reads the records fails with
[`E-RUN-028`](diagnostics.md#e-run-028) and removes nothing.

Ordinals count over records that pass layers 1 and 2, so a capsule that has stopped never shifts
the numbering of the ones still running.

### Whether a capsule outlives its launcher { #outlives-launcher }

The `outlives_launcher` field is read from whether the launching process has a controlling
terminal, which `/dev/tty` answers regardless of where the streams were redirected.

| Launch | Controlling terminal | `outlives_launcher` |
|---|---|---|
| Started in a terminal window | Yes | `false` — the capsule ends with that window |
| Started with no terminal attached — `nohup`, a service manager, a detached session | No | `true` |
| Started with [`--parent-pid`](#mur-run-parent-pid) | Either | `false` — the capsule ends with the process it names |

---

## `mur new` { #mur-new }

`mur new` has two forms:

| Form | Writes | Available |
|---|---|---|
| [`mur new --roster <NAME>`](#mur-new-roster) | `./<NAME>/`: a formation of two capsules, from fixed templates | In every build |
| [`mur new "<task description>"`](#mur-new-task) | `./murmur.yaml`, generated by a model | Beta: only after `mur beta enable mur-new`; see [`mur beta`](#mur-beta) for the builds that include it |

`--roster` cannot be combined with `<task description>`; together they are a usage error, exit
status 2. Both forms take `--index`.

Both forms write every artifact they declare at the newest version that fits this `mur` in a
published [artifact index](artifact-index.md), chosen as
[`mur install <scope>/<name>`](#mur-install) chooses a version: the index on the latest
murmur-artifacts release, read through the built-in `murmur` source `mur install` reads it from, or
the index `--index` names. `mur new` has no version of its own: with no index to read it refuses
with `E-NEW-006`, and with no fitting version in it with `E-NEW-007`.

### `mur new --roster` { #mur-new-roster }

Write a new directory holding a formation that [roster admission](roster.md#admission) accepts
and [`mur run --roster`](#mur-run-roster) launches without editing. The files are fixed templates
filled in with the name, the `inference:` block of `~/.murmur/config.yaml`, and the driver version
read from an artifact index: no model is called, no key is read, and no store is contacted.

```bash
mur new --roster <NAME> [--index <PATH|URL>]
```

| Argument / Flag | Required | Description |
|---|---|---|
| `--roster <NAME>` | yes | The formation's name: the directory written, and the prefix of each member's capsule name. `<NAME>`, `<NAME>-lead` and `<NAME>-worker` must all be artifact names: lowercase letters, digits and `-`, not starting or ending with `-`, at most 100 characters. Anything else is `E-NEW-002` |
| `--index <PATH\|URL>` | no | The artifact index the driver version comes from; see [Driver version](#mur-new-roster-driver-version). Default: the index on the latest murmur-artifacts release |

#### Layout { #mur-new-roster-layout }

```text
<NAME>/
  roster.yaml          the formation: lead is the entry member, and lead may call worker
  lead/murmur.yaml     the entry member, capsule local/<NAME>-lead
  worker/murmur.yaml   the member lead may call, capsule local/<NAME>-worker
```

| Convention | Value |
|---|---|
| Formation directory | `./<NAME>/`, the directory `mur run --roster <NAME>` takes |
| Roster | `<NAME>/roster.yaml`, at the directory's root |
| Member sources | `<NAME>/<member>/murmur.yaml`: one subdirectory per member, named after the member |
| Capsule names | `<NAME>-<member>` in each member's `murmur.yaml`, so two scaffolded formations never share a capsule name. A member's `.mur.zip` is installed from a file, so the roster runs it as `local/<NAME>-<member>` |
| Versions | `0.1.0` for every capsule |
| Install scope | The global store, `mur install -g`. The directory has no top-level `murmur.yaml`, so `mur install` without `-g` refuses there |

#### Generated files { #mur-new-roster-files }

Every key carries a YAML comment saying what it does, and every top-level key's comment links its
section of this reference.

`roster.yaml`:

| Key | Value |
|---|---|
| [`roster_version`](roster.md#fields) | `1` |
| [`members[0]`](roster.md#members) | `name: lead`, `capsule: local/<NAME>-lead`, `version: 0.1.0` |
| [`members[0].entry`](roster.md#entry-member) | `true` |
| [`members[1]`](roster.md#members) | `name: worker`, `capsule: local/<NAME>-worker`, `version: 0.1.0` |
| [`reachability`](roster.md#reachability) | One rule: `from: lead`, `to: [worker]`. Its comment explains that `all` would grant nothing here: `all` pairs only members that both serve peers, and `lead` does not |

`lead/murmur.yaml` and `worker/murmur.yaml`:

| Key | `lead` | `worker` |
|---|---|---|
| [`name`](manifest.md#field-identity) | `<NAME>-lead` | `<NAME>-worker` |
| [`version`](manifest.md#field-identity) | `0.1.0` | `0.1.0` |
| [`runtime`](manifest.md#artifact-manifest) | `capsule` | `capsule` |
| [`execution`](manifest.md#artifact-manifest) | `static`: `mur build` packs only the `murmur.yaml` | `static` |
| [`artifacts[0].name`, `.version`](manifest.md#field-artifacts) | The provider's driver, from [Provider](#mur-new-roster-provider) | The same |
| [`artifacts[0].runtime`](manifest.md#field-artifacts) | `driver` | `driver` |
| [`artifacts[0].gateway.endpoint`](manifest.md#artifact-gateway) | The provider's endpoint | The same |
| [`artifacts[0].gateway.api_key`](manifest.md#gateway-api-key) | The provider's key reference, never a key | The same |
| [`inference.transport`](manifest.md#field-inference) | `http` | `http` |
| [`inference.model`](manifest.md#field-inference) | The provider's model | The same |
| [`inference.driver.artifact`](manifest.md#field-inference) | The provider's driver | The same |
| [`inference.system_prompt`](manifest.md#field-inference) | Names the member and the formation, and the hand-off: `lead` does not do the task itself, its first reply hands the task to `worker` with [`call-member`](runtime-provided-tools.md#call-member), it ends the turn while `worker` works, and it answers with `worker`'s answer when it arrives | One sentence naming the member and the formation |
| [`lifecycle`](manifest.md#field-lifecycle) | Absent. A comment in its place says that [`mur run --roster`](#mur-run-roster) sets the entry member's lifecycle on every launch | `task_acceptance: queue`, `after_task: sleep`: it waits at its door while the formation runs |
| [`capabilities.network.allow`](manifest.md#field-capabilities) | `[localhost]`, the entry through which `call-member` reaches `worker`'s door — see [Giving a member work](roster.md#member-calls) | Absent: `worker` declares no `capabilities` |
| [`exports.peer_tasks.accept`](manifest.md#field-exports-peer-tasks) | Absent: `lead` serves no peer | `true`, because the rule calls `worker` |
| [`network.authentication.scheme`](manifest.md#field-network-authentication) | `bearer`, because a roster with a rule needs every member's door authenticated | `bearer` |

Neither member declares `capabilities.spawn.allow`, which `network.authentication` refuses.
Without `lead`'s `capabilities.network.allow`, every `call-member` call fails and the launch prints
[`W-RUN-008`](diagnostics.md#w-run-008).

#### Provider { #mur-new-roster-provider }

The provider comes from `inference.provider`, `inference.endpoint` and `inference.model` in
`~/.murmur/config.yaml`. Only the global file is read, and `mur new --roster` never writes it.
`inference.api_key` is ignored. An empty or absent field takes the provider's default.

| `inference.provider` | Driver | Default endpoint | Default model | `gateway.api_key` |
|---|---|---|---|---|
| `anthropic`, empty, or no `inference:` block | `murmur/driver-anthropic`, `{{ v.murmur_driver_anthropic }}` in the latest release | `https://api.anthropic.com` | `claude-haiku-4-5-20251001` | `${ANTHROPIC_API_KEY}` |
| `openai` | `murmur/driver-openai`, `{{ v.murmur_driver_openai }}` in the latest release | `https://api.openai.com/v1` | `gpt-5.6-luna` | `${OPENAI_API_KEY}` |
| Any other value | Refused with `E-NEW-004` | — | — | — |

The driver's version is resolved each time the command runs; see
[Driver version](#mur-new-roster-driver-version).

A configured `inference.endpoint` must pass [`gateway.endpoint` validation](manifest.md#gateway-endpoint-validation),
or the command refuses with `E-MAN-003` naming `inference.endpoint`.

#### Driver version { #mur-new-roster-driver-version }

Both members pin the newest version of the provider's driver that fits this `mur`'s WIT level,
as [`mur search`](#mur-search) lists in its `VERSION` column and
`mur install <scope>/<name>` with no version installs.

| `--index` | Index read |
|---|---|
| Omitted | `artifacts-index.json` on the latest release of `murmur-nexus/murmur-artifacts`, through the built-in `murmur` source. A `GITHUB_TOKEN`, or the source's `token:`, is sent as `mur install` sends it |
| A value starting `http://` or `https://` | That URL, fetched by `mur` |
| `local` | Refused with `E-NEW-005` before the config is read: the global store is not a published index |
| Any other value | A file path, relative to the working directory or absolute |

The index must be a schema 1 [artifact index](artifact-index.md) (`E-IDX-002` otherwise). The
driver is looked up as `murmur/<name>`, so an index that lists other scopes beside `murmur` also
serves.

#### Output { #mur-new-roster-output }

On success, stdout lists the files written, then the steps that install and launch the
formation. For `mur new --roster crew` with no `inference:` block:

```text
Scaffolded formation 'crew' in ./crew
  crew/roster.yaml          lead is the entry member; lead may call worker
  crew/lead/murmur.yaml     capsule local/crew-lead@0.1.0
  crew/worker/murmur.yaml   capsule local/crew-worker@0.1.0, serves peers
  Driver: murmur/driver-anthropic@1.0.0, the newest that fits this mur in github:murmur-nexus/murmur-artifacts v1.0.0

Next:
  mur config set -g credentials.ANTHROPIC_API_KEY <your key>
  mur install -g murmur/driver-anthropic@1.0.0
  mur build crew/lead && mur install -g crew/lead/crew-lead-0.1.0.mur.zip
  mur build crew/worker && mur install -g crew/worker/crew-worker-0.1.0.mur.zip
  mur run --roster crew --task "<your task>"
```

The `Driver:` line names the driver version the members pin and the index it was taken from:
`<source> <release tag>` for the default index, else the `--index` value as given.

| Step | Does |
|---|---|
| `mur config set -g credentials.<KEY> <your key>` | Stores the key `gateway.api_key` references in `~/.murmur/config.yaml`, where `mur run` re-reads it at launch — see [`gateway.api_key` resolution](manifest.md#gateway-api-key). `mur run --roster` fails without it |
| `mur install -g <driver>@<version>` | Installs the driver both members declare |
| `mur build <NAME>/<member> && mur install -g …` | Packs each member and installs it into the global store, where admission finds it |
| `mur run --roster <NAME> --task "…"` | Admits and launches the formation, with `lead` as the entry member |

None of the steps changes a generated file.

#### Writing { #mur-new-roster-writing }

1. `<NAME>` and both capsule names are checked. A refusal writes nothing.
2. `--index local` is refused.
3. `~/.murmur/config.yaml` is read and the provider chosen.
4. `./<NAME>` is refused if anything exists at that path: a directory, a file or a symlink.
5. The artifact index is read and the driver version chosen. A refusal writes nothing.
6. Every file is rendered and parsed: `roster.yaml` as a roster, each `murmur.yaml` as a capsule
   manifest. A refusal writes nothing.
7. The files are written into a new `./.<NAME>.tmp-<id>`, which is then renamed to `./<NAME>`. A
   failure at any step removes the temporary directory.

**Error codes:**

| Code | Meaning |
|---|---|
| `E-NEW-002` | `<NAME>`, `<NAME>-lead` or `<NAME>-worker` is not an artifact name. The message quotes the name and the reason |
| `E-NEW-003` | `./<NAME>` already exists |
| `E-NEW-004` | `inference.provider` names a provider other than `anthropic` or `openai` |
| `E-NEW-005` | `--index local`: the global store is not a published artifact index |
| `E-NEW-006` | The artifact index could not be read: the default source did not answer, or the `--index` URL or file could not be read. The hint names `--index` |
| `E-NEW-007` | The default source's index lists another scope, or the index does not list the driver or lists no version of it that fits this `mur`. The message names the driver and the index |
| `E-IDX-002` | The index is not a schema 1 index |
| `E-MAN-003` | `inference.endpoint` is not a usable `gateway.endpoint` |
| `E-IO-003` | `~/.murmur/config.yaml` could not be read or parsed, or a file could not be written |

### `mur new "<task description>"` (beta) { #mur-new-task }

!!! warning "Beta feature"

    This form runs only after `mur beta enable mur-new`, in a
    [`mur` that includes the feature](#mur-beta). Otherwise it exits 1 and
    [says which of the two is missing](#beta-refusals).

Generate a ready-to-refine `murmur.yaml` in the current directory from a plain-language task description. `mur new` cold-boots a short-lived generator capsule backed by the configured inference provider, which searches an artifact index and produces a manifest tailored to the task.

```bash
mur new "<task description>" [--index <PATH|URL>]
```

| Argument / Flag | Required | Description |
|---|---|---|
| `<task description>` | yes | Plain-language description of what the capsule should do |
| `--index` | no | Artifact index the generator searches and its artifacts' versions come from; see [The `--index` value](#mur-new-task-index). Omit for the index on the latest murmur-artifacts release. `--registry` is refused with exit status 2 and a hint naming `--index` |

**Prerequisites:**

- Inference provider configured — detected in this order:
    1. `inference:` section in `~/.murmur/config.yaml` (recommended)
    2. `ANTHROPIC_API_KEY` env var (uses `claude-haiku-4-5-20251001` by default)
    3. `OPENAI_API_KEY` env var (uses `gpt-5.6-luna` by default)
    4. Interactive first-run wizard (requires a TTY; saves result to `~/.murmur/config.yaml`)

    `mur new` reads and writes the global file only — it does not consult or write the
    project-level `<cwd>/.murmur/config.yaml` file described in
    [Configuration files](config.md#configuration-files).
- The generator's own artifacts must be installed, each at the newest version that fits this
  `mur` in the same index (in the latest release: the version shown):
    - the driver for your chosen provider — `murmur/driver-anthropic@{{ v.murmur_driver_anthropic }}` or `murmur/driver-openai@{{ v.murmur_driver_openai }}`
    - `murmur/tool-registry-search@{{ v.murmur_tool_registry_search }}`
    - `murmur/tool-editor@{{ v.murmur_tool_editor }}`
    - `murmur/skill-create-manifest@{{ v.murmur_skill_create_manifest }}`

The generator reads them from the global store, so install them with
`mur install -g <name>`, which installs the same version. `mur new` exits with `E-RUN-008` naming
the first one the global store does not hold, and the `mur install -g <name>@<version>` command
that installs it.

#### The `--index` value { #mur-new-task-index }

`mur new` reads `--index` before anything else, so a refused value needs no inference provider.
The same index decides the version of the generator's driver, tools and skill, as
[Driver version](#mur-new-roster-driver-version) describes for `--roster`: `E-NEW-006` when it
cannot be read, `E-NEW-007` naming the first artifact it lists no fitting version of.

| Value | What the generator's `murmur/tool-registry-search` reads |
|---|---|
| Omitted | The index on the latest murmur-artifacts release, `https://github.com/murmur-nexus/murmur-artifacts/releases/latest/download/artifacts-index.json`, passed as the tool's `index` input |
| A value starting `http://` or `https://` | That URL, passed as the tool's `index` input. Its origin, `<scheme>://<host>[:<port>]`, is added to the generator's `capabilities.network.allow` unless it is `https://github.com` or `https://release-assets.githubusercontent.com`, which the generator always lists |
| `local` | Refused with `E-NEW-005`: the global store is not a published index, and the generator capsule cannot read it. `mur search <query> --index local` lists it |
| Any other value | A file path, relative to the working directory or absolute. `mur` reads it once and checks it is a schema 1 [artifact index](artifact-index.md), then copies it unchanged into the generator's work folder as `artifacts-index.json` and passes `artifacts-index.json` as the tool's `index` input |

**Output:**

- `murmur.yaml` written to the current working directory
- Nothing is written if the generator fails or produces invalid YAML

**Examples:**

```bash
# Generate a manifest for a PR security review capsule
mur new "review this PR for security issues"

# Search another source's index
mur new "summarise a document" --index https://github.com/ana/murmur-artifacts/releases/latest/download/artifacts-index.json

# Search an index file in the working directory
mur new "summarise a document" --index ./artifacts-index.json

# Research/report task — generator adds a spawn capability
mur new "research climate change trends and produce a report"
```

**Single capsule vs orchestrator:**

The generator automatically infers whether the task is:

- **Single capsule** — focused, bounded task (e.g. "review this PR", "summarise a document"): produces a minimal manifest without `spawn`.
- **Orchestrator** — research, multi-step, pipeline, or report tasks: adds a `capabilities.spawn` block so the capsule can spawn child capsules.

**Generator behavior:**

The generator reads its manifest guide, calls `murmur/tool-registry-search` to find artifacts for the task, and writes the manifest to `out/murmur.yaml` in its own work folder. The CLI reads that file, validates the YAML, then writes it to `murmur.yaml` in the current directory through a temporary file and a rename, so an interrupted run leaves no partial manifest. A generator that writes no `out/murmur.yaml` fails with `E-NEW-001`, quoting whatever the agent did produce.

If the generated YAML fails validation, nothing is written to CWD and the error is printed to stderr.

**The generated manifest is a starting point.** Review it and refine versions, capabilities, and inference settings before running.

**After generation:**

```bash
mur build .           # package the capsule
mur run --manifest murmur.yaml  # run it locally
```

**Error codes:**

| Code | Meaning |
|---|---|
| `E-NEW-005` | `--index local` was given |
| `E-IO-003` | The `--index` file could not be read |
| `E-IDX-002` | The `--index` file is not a schema 1 artifact index |
| `E-CFG-001` | No inference provider configured and wizard cannot run in non-interactive mode |
| `E-RUN-008` | A required generator artifact is not installed |
| `E-MAN-002` | Generated YAML failed structural validation |
| `E-NEW-001` | The generator produced no `out/murmur.yaml` |
| `E-IO-003` | `out/murmur.yaml` could not be read, or `murmur.yaml` could not be written to the current directory |

See the `mur new` how-to guide for a full walkthrough.

---

## `mur build`

Build a `.mur.zip` artifact from a source folder.

| `mur build <source>` with | Mode |
|---|---|
| A root file whose name lowercases to `skill.md` | [Skill packaging](#skill-packaging-skill) |
| `<source>/murmur.yaml` and no such file | [Standard build](#standard-build) |
| `<source>/murmur.yaml` declaring `runtime: roster` | A [published roster](roster.md#roster-archive): the roster, its packed members and a generated summary. A member folder that cannot be packed fails with [`E-BLD-012`](diagnostics.md#e-bld-012) |
| `<source>/murmur.yaml` declaring `runtime: preset` | Fails with [`E-BLD-013`](diagnostics.md#e-bld-013): nexus packs a [preset](installing-artifacts.md#presets). Nothing is written |
| Neither | Fails with `E-IO-001` `murmur.yaml not found at …` |

### Standard build

```bash
mur build [source] [--output <path-or-dir>]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `source` | `.` | Source directory containing `murmur.yaml` |
| `--output` | `<source>/<name>-<version>.mur.zip` | Output path or directory |

```bash
mur build .
# Built artifact: ./my-capsule-0.1.0.mur.zip (WIT level 5)
```

- Reads `murmur.yaml` (requires `name` and `version` fields)
- Scans `murmur.yaml` for literal secret patterns and emits warnings
- Packages **`murmur.yaml` plus exactly the files listed in `requires_files:`** — the rest of the
  source directory (`src/`, `Cargo.toml`, `README.md`, editor files, build output) is not packaged.
  `mur build` never compiles anything, so a `.wasm` payload must already exist on disk and be
  declared. A static artifact that declares no `requires_files:` builds to a
  manifest-only archive; a **wasm** artifact does not — with no root `*.wasm` to pack it fails
  with [`E-BLD-003`](diagnostics.md#e-bld-003).
- Validates the manifest `name:`, the `requires_files:` paths and the resulting payload shape,
  and warns about redundant or misplaced declarations — see [Build Lints](diagnostics.md). `name:`
  is the artifact's bare name: a `/` in it is refused with [`E-BLD-001`](diagnostics.md#e-bld-001),
  because the scope comes from where the artifact is installed from — see
  [Artifact names](../concepts/registry.md#artifact-names)
- Output written **inside the source directory** unless `--output` is specified
- Appends `murmur-build.json` to the archive, recording the artifact's
  [built-at WIT level](wit-levels.md#built-at-level): the newest level this `mur` knows that the
  packed component's `murmur:*` interfaces fit. A payload with no component fits every level. A
  `requires_files:` entry packing as `murmur-build.json` is refused with
  [`E-BLD-002`](diagnostics.md#e-bld-002)

| `Built artifact:` line ends | Means |
|---|---|
| ` (WIT level <N>)` | `murmur-build.json` records level `<N>` |
| ` (fits no WIT level this mur knows)` | The payload fits no level, and no `murmur-build.json` is packed |

A `murmur.yaml` declaring `runtime: skill` is refused with
[`E-BLD-009`](diagnostics.md#e-bld-009): a skill is built from a folder holding `SKILL.md`. A skill
build writes the same `murmur-build.json` entry and the same line; a skill fits every level.

### Skill packaging { #skill-packaging-skill }

Package a skill folder that follows the [Agent Skills standard](https://agentskills.io/specification) — a folder named for the skill, holding `SKILL.md` and the files its body points at — into a `.mur.zip` artifact.

```bash
mur build <folder> [--output <path-or-dir>]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<folder>` | `.` | The skill folder. Its name, the last component of its canonical path, is the name the front block's `name` must equal |
| `--output` | `./<name>-<version>.mur.zip` | Output directory (receives `<name>-<version>.mur.zip`) or output file |

**Front block** — `SKILL.md` opens with a line `---`, a YAML mapping, and a closing line `---`. An optional UTF-8 BOM before it is allowed.

| Key | Required | Rule |
|---|---:|---|
| `name` | yes | A string of 1–64 ASCII lowercase letters, digits and `-`, with no `-` at the start or end and no `--`. Equal to the folder's name |
| `description` | yes | A string, non-empty after trimming, at most 1024 characters after trimming |
| `metadata.version` | yes | A string semver accepts, such as `"1.2.0"` |

Every other key (`license`, `compatibility`, `allowed-tools`, other `metadata` entries, harness keys such as `when_to_use`) is not read. A block that is not valid YAML is refused with the YAML error; quote a value that holds `: `. Each broken rule is [`E-BLD-009`](diagnostics.md#e-bld-009).

**Generated manifest** — the archive's `murmur.yaml` is generated from the front block:

| Field | Value |
|---|---|
| `name` | `name` |
| `version` | `metadata.version` |
| `runtime` | `skill` |
| `description` | `description` |

**Packed files** — every regular file at any depth, at its path relative to the folder:

| Entry | Result |
|---|---|
| Root `SKILL.md` | Packed byte for byte |
| A `SKILL.md`, `skill.md` or `murmur.yaml` in a subfolder | Packed as a supporting file |
| A name starting with `.`, at any depth (`.git/`, `.DS_Store`) | Skipped |
| A file ending `.mur.zip`, and the output file | Skipped |
| A root file whose name lowercases to `skill.md` and is not `SKILL.md` | Refused, `E-BLD-009` |
| A root `murmur.yaml`, in any casing | Refused, `E-BLD-009` |
| A symlink anywhere | Refused, `E-BLD-002` |
| Root `murmur-build.json` | Refused, `E-BLD-002` |

The archive holds `murmur.yaml`, `SKILL.md`, every supporting file and `murmur-build.json`.

**Output location** — the current directory unless `--output` is given (not the source directory). Written atomically via a temp file + rename, so a failed write never leaves a partial zip.

```bash
cd /tmp && mur build ~/skills/pdf-helper
# Built artifact: /tmp/pdf-helper-1.2.0.mur.zip (WIT level 5)
```

**Error cases:**

| Code | Meaning |
|---|---|
| `E-BLD-002` | The folder holds a symlink or a root `murmur-build.json` |
| `E-BLD-009` | The folder or its `SKILL.md` front block does not follow the Agent Skills standard |

See also: [Package a skill into an artifact](../how-to/package-skill-artifact.md), [mur publish](#mur-publish), [mur install](#mur-install)

---

## `mur publish`

Publish an existing artifact into the global store as `local/<name>`, at `~/.murmur/artifacts/local/<name>/<version>/`. `<name>` is the `name:` the artifact's own `murmur.yaml` declares.

```bash
mur publish [artifact_path]
```

- If `artifact_path` is omitted, CLI infers `<name>-<version>.mur.zip` from local `murmur.yaml`
- `--registry` is refused with exit status 2 and a hint naming the global store
- A payload whose `murmur.yaml` declares `implementation: native` or `execution: native` is refused with [`E-REG-012`](diagnostics.md#e-reg-012), and nothing is stored
- A payload whose `murmur.yaml` declares `runtime: skill` and that holds no root `SKILL.md` is refused with [`E-REG-017`](diagnostics.md#e-reg-017), and nothing is stored
- A [preset](installing-artifacts.md#presets) is stored as is. One holding an entry named from `/` or with a `..` component, a symlink, two entries naming one path, or more than the decompression ceiling, is refused with [`E-REG-021`](diagnostics.md#e-reg-021), and nothing is stored
- A payload whose [`requires.mur`](manifest.md#artifact-requires) is a later release than this `mur` is refused with [`E-REG-020`](diagnostics.md#e-reg-020), and a roster whose [summary](roster.md#roster-summary) does not match its files with [`E-REG-019`](diagnostics.md#e-reg-019). Nothing is stored

Example:

```bash
mur publish my-tool-0.1.0.mur.zip
```

```text
Published local/my-tool@0.1.0
```

Reserved versions rejected:

- `latest`
- `stable`
- `edge`

---

## `mur install`

Fetch and install artifacts from the global store, the configured sources, or a file. `mur install` is the canonical way to seed a project's dependencies before `mur run` — equivalent to `npm install` or `cargo fetch` in those ecosystems.

```bash
# Install what the project root runs: its murmur.yaml's artifacts, its roster.yaml's members
mur install

# Install exactly what murmur.lock pins, never writing murmur.lock (CI)
mur install --frozen

# Install a specific artifact by scope/name@version: the global store, then the configured sources
mur install <scope/name@version>

# Install from a GitHub source directly
mur install github:<owner>/<repo>@<tag>

# Install several references, in the order given, compiling them together
mur install <ref>...

# Install into the global store (~/.murmur/artifacts/) instead of the project store
mur install -g <ref>

# Any form above, reporting what was installed and each failure as one JSON object
mur install --json [<ref>...]

```

| Form | Behavior |
|---|---|
| `mur install` (no args) | In the [project root](installing-artifacts.md#local-artifact-cache), the nearest directory at or above CWD holding `murmur.yaml` or `roster.yaml`: fetches every artifact `murmur.yaml` declares in parallel, then installs every member `roster.yaml` names with what each pins, in roster order (see [Capsules and rosters](installing-artifacts.md#capsules-and-rosters)). Either file alone installs its part; with both, `murmur.yaml`'s artifacts come first. Everything goes into the project-local store, `.murmur/artifacts/` in the project root |
| `mur install --frozen` | Installs `murmur.yaml`'s artifacts at exactly the versions and hashes `murmur.lock` pins, and never writes `murmur.lock`. Refused with [`E-REG-005`](workdir.md#lockfile-murmurlock) before anything is fetched when there is no `murmur.lock`, when a declared artifact has no entry, or when its `murmur.yaml` version is not the one its entry pins; an artifact whose bytes disagree with its entry, fails with `E-REG-005` before it is stored. A `roster.yaml` in the same root installs as without the flag. Takes no reference or `-g` (exit status 2) |
| `mur install <scope/name@version>` | Fetches a specific artifact into the project-local store. A `local/` artifact is taken from the global store only; no source is asked. A version that does not [fit this `mur`](installing-artifacts.md#version-selection) is refused with [`E-WIT-LEVEL-001`](diagnostics.md#e-wit-level-001) before anything is fetched |
| `mur install <scope/name>` | Fetches the newest version that [fits this `mur`](installing-artifacts.md#version-selection) from the source of the scope |
| `mur install github:<owner>/<repo>@<tag>` | Fetches every asset of a GitHub release into the project-local store, each under the repository's scope |
| `mur install <path>` | Installs a `.mur.zip` file as `local/<name>`, `<name>` being the name its `murmur.yaml` declares |
| `mur install <ref> <ref>...` | Installs each reference in the order given, then compiles them together; see [Several references](#mur-install-several) |
| `mur install -g <ref>` | Fetches into the global store (`~/.murmur/artifacts/`) |
| `mur install --json` | Prints one JSON object on standard output, and every other line on standard error; see [JSON output](#mur-install-json). Combines with every form above |
| `mur install --no-precompile` | Installs without compiling and without keeping host facts; a project install then writes nothing under `~/.murmur` except the [global-store copy](installing-artifacts.md#local-artifact-cache) of each payload it downloads. Without the flag, `mur install` compiles each WASM tool, driver and hook it installs into [`~/.murmur/compiled/`](config.md#murmur-home-permissions), for this machine and this `mur` build, so the first `mur run` loads it instead of compiling it. With no arguments that includes each manifest artifact already in the store, and one whose compiled form is already there is not compiled again. A compile that fails does not fail the install or change its output; that artifact compiles on its first launch. In a project it also keeps the [host facts](containment.md#host-facts) of the manifest's `capabilities.shell.allow` binaries, Behavior step 7 below |

Every form takes a [preset](installing-artifacts.md#presets): the archive is stored as is, nothing it holds or names is installed, and an archive with an unsafe entry is refused with [`E-REG-021`](diagnostics.md#e-reg-021) before anything is stored.

`mur install` (no args) is the standard pre-run step. It reads `murmur.yaml`, resolves every artifact listed in it, and if an artifact is in neither the project store nor the global store it fetches it from the [source of its scope](installing-artifacts.md#sources-and-scopes), by the [download location](workdir.md#lock-download) its `murmur.lock` entry records when there is one. A pinned version that does not [fit this `mur`](installing-artifacts.md#version-selection) is refused. An install refused for any reason before its first write leaves the project as it was, with no `.murmur/artifacts/` created. See [Resolution order](config.md#resolution-order). `--registry` is refused with exit status 2 and a hint naming that order.

Example — seed a project before running:

```bash
mur install
mur run
```

Example — install what `murmur.lock` pins in CI, failing when `murmur.yaml` and the lock disagree:

```bash
mur install --frozen
```

Example — install a specific artifact:

```bash
mur install murmur/tool-git@{{ v.murmur_tool_git }}
```

Behavior:

1. Resolve a `name@version` artifact from the global store `~/.murmur/artifacts/`
2. On a hit, verify the bytes against the SHA-256 the global store records; on a miss, look the artifact up in the index of its scope's source, download it, and check it against the index — see [Index resolution](installing-artifacts.md#index-resolution). `mur install` with no argument first uses the [download location](workdir.md#lock-download) a `murmur.lock` entry records, and checks the bytes against the entry's `sha256.any`
3. Store into the project-local store (or global store with `-g`). A project install also [keeps a copy](installing-artifacts.md#local-artifact-cache) of a downloaded payload in the global store
4. Pin the name, resolved version, SHA-256 and, for a payload a source served, the scope's [owner id](installing-artifacts.md#owner-identity) in `murmur.lock` as [`origin: operator`](workdir.md#lock-origin) — project installs only, since `-g` has no project to pin, and never with `--frozen`. The entries `mur install` (no args) changes:

    | Entry | Change |
    |---|---|
    | Pins the version `murmur.yaml` declares, same bytes | None |
    | Pins the version `murmur.yaml` declares, other bytes | None: the artifact fails with [`E-REG-005`](workdir.md#lockfile-murmurlock) and is not stored |
    | Pins another version than `murmur.yaml` declares | Replaced by the declared version and its SHA-256 |
    | Missing for a declared artifact | Added |
    | For an artifact `murmur.yaml` does not declare | None |

    Each replaced entry prints one line, in manifest order, after the lock is written:

    ```text
    Updated murmur.lock: murmur/tool-report 1.0.0 → 1.1.0
    ```

    An artifact that fails to install keeps its entry. A named install `mur install <scope/name@version>` refuses other bytes for the pinned version the same way; for another version, one served by a source replaces the entry, and one served by the global store is refused with `E-REG-005`. An entry a capsule pinned through `manage.pull()` is adopted as operator-declared, with one line after the lock is written:

    ```text
    Adopted ana/some-tool@1.2.3 as operator-declared (it was pulled at runtime by session ses_0190a1b2c3d4...)
    ```

5. Install the pins of each capsule package named by a reference or a roster member, into the store the capsule went to; see [Capsules and rosters](installing-artifacts.md#capsules-and-rosters). Each pin prints the `Installed` line of the form that stored it, ending with the capsule that pinned it:

    ```text
    Installed ana/helper-capsule@0.1.0 from github:ana/murmur-artifacts
    Installed ana/driver-anthropic@1.0.0 from github:ana/murmur-artifacts (pinned by ana/helper-capsule@0.1.0)
    Installed ana/tool-search@1.0.0, already in ~/.murmur/artifacts (pinned by ana/helper-capsule@0.1.0)
    ```

    A pin or member that fails does not stop the others. The report on standard error, `<K> of <N> pinned artifacts failed to install:` (`<K> of <N> roster members and pinned artifacts failed to install:` for a roster), names each with its error, a pin as `<pin> (pinned by <capsule>)`, and `mur install` exits 1
6. Compile each WASM tool, driver and hook for this machine into `~/.murmur/compiled/`, unless `--no-precompile` is given (see the table above). Everything one command installs is compiled together, as many artifacts at a time as there are CPUs available to `mur`. Unless `--no-precompile` is given, it also writes the `cl100k` tokenizer tables to [`~/.murmur/token_tables/`](config.md#murmur-home-permissions) when no file this `mur` trusts is there, so no launch builds them in its own process. When another process is already writing the file, it waits for that file instead of writing it again. A write that fails prints one line, `could not write the shared token table at <path>: <cause>; each launch builds the tables in process instead`, and changes neither the output nor the exit status
7. Keep the [host facts](containment.md#host-facts) of each `capabilities.shell.allow` binary in `~/.murmur/host_facts/`, worked out as a `mur run` of the project without `--workdir` would work them out, so the first launch keeps them instead of running each interpreter. Project installs only, and not with `--no-precompile`. When at least one binary's facts are kept, install prints one line after the lines reporting what it installed:

    ```text
    Kept host facts for 3 allowlisted binaries
    ```

    A binary that is not a recognised interpreter is kept too, and counts in that line. A binary that is not on `PATH`, or an interpreter that does not answer, is skipped without a message and never fails the install; the first launch works out what install could not
8. For each `runtime: tool` artifact it stored and pinned whose own `murmur.yaml` [pins a download](manifest.md#artifact-programs-download) of a program, fetch the download for this host's platform into `~/.murmur/programs/<sha256>/` — see [Pinned program downloads](containment.md#pinned-program-downloads). Every entry point does this: no arguments (artifacts already in the store included), references, a `.mur.zip` file and `-g`. A runtime pull never does. One line per program:

    | Line | When |
    |---|---|
    | `  fetched <program> for <platform> (<artifact>): <size>, sha256 verified` | The store had no copy; the download was fetched and checked |
    | `  <program> for <platform> (<artifact>): already in the store` | The stored copy verifies in full; nothing is fetched |
    | `  <program> for <platform> (<artifact>): the stored copy failed its checksum; fetched again` | A stored file changed since install; the copy is replaced |
    | `  <program> (<artifact>): no pinned download for <platform>; a host program of that name is used if the capsule grants it` | The tool pins downloads for other platforms only |

    A download that cannot be fetched ([`E-REG-013`](diagnostics.md#e-reg-013)), does not match its sha256 ([`E-REG-014`](diagnostics.md#e-reg-014)) or cannot be unpacked ([`E-REG-015`](diagnostics.md#e-reg-015)) is reported under its artifact on standard error and makes `mur install` exit 1; nothing of it is stored, and the artifact stays installed and pinned, so the next `mur install` retries it
9. For each artifact it installed whose own packed `murmur.yaml` declares an [`auth:` block](manifest.md#artifact-auth) that needs a credential, print a block naming the credential and how to provide it. The blocks are the last lines on standard output, after every line above, one per artifact in install order: argument order for references, release order within a `github:` release, manifest order with no arguments (artifacts already in the store included). Each block follows one empty line:

    ```text
    murmur/tool-tavily@1.0.0 needs a credential (required)
      API key  TAVILY_API_KEY  for https://api.tavily.com
      Set it:  mur config set -g credentials.TAVILY_API_KEY <key>
    ```

    | Block declares | Printed |
    |---|---|
    | `requirement: required` or `optional` | The header names it: `(required)` or `(optional)` |
    | Two or more methods | The header ends `; any one of these works:`, and each method follows in the block's order |
    | `api_key`, or `oauth2` without `supplied_by` | The credential's name, its endpoint when the method gives one, and the `mur config set -g credentials.<NAME> <key>` command |
    | `oauth2` with `supplied_by: gateway` | The credential's name and endpoint, then `Sign in:  mur auth login <NAME> --artifact <scope>/<name> --client-id <client id>` and a line naming the host of `authorize_url`, where the client id comes from registering an app; see [`mur auth login`](#mur-auth-login) |
    | `oauth2` with `supplied_by: controller` | The credential's name, and that a controller such as Nexus supplies it as the control secret of that name; no command |
    | `env_token` | The credential's name when the method gives one, and that the artifact reads its own token; no command |
    | A `note` | A third line, `Note:` and the note |
    | No `auth:` block, `requirement: none`, or a malformed block | Nothing |

    `<key>` and `<client id>` are printed as written. The block holds names only: install does not look up, print or check the credential's value, and the block never changes the exit status. An artifact that failed to install prints no block

A `local/` artifact missing from the global store is refused without asking a source:

```text
error[E-REG-001]: artifact local/x@1.0.0 is not in the store, and no source serves the 'local' scope
  hint: a local/ artifact is installed from its .mur.zip file: mur install ./x-1.0.0.mur.zip
```

A scope outside [`registry.scopes.allow`](config.md#allowed-scopes) is refused with [`E-REG-018`](diagnostics.md#e-reg-018) before any request; with no config file, only `murmur` is allowed.

A name that is not `<scope>/<name>` is refused with [`E-REG-007`](diagnostics.md#e-reg-007). The reference forms and what each one stores are in [Installing artifacts](installing-artifacts.md#reference-forms).

### Several references { #mur-install-several }

With more than one reference, `mur install`:

1. Parses every reference first. One that cannot be parsed, such as a name that is not `<scope>/<name>`, refuses the whole command before anything is installed
2. Installs each reference in the order given, printing its `Installed` lines before the next reference starts
3. Compiles every WASM artifact the command installed, as many at a time as there are CPUs available to `mur`
4. Keeps host facts once, as in Behavior step 7, when at least one reference was installed
5. When any reference failed, prints a report on standard error naming each failed reference with its error, in the order given, and exits 1. A reference that fails does not stop the ones after it. Standard output:

    ```text
    Installed local/tool-read@0.2.0 from ./tool-read-0.2.0.mur.zip
    Installed local/tool-write@0.2.0 from ./tool-write-0.2.0.mur.zip
    ```

    Standard error:

    ```text
    1 of 3 references failed to install:

      ./missing.mur.zip
        error[E-IO-003]: failed to read ./missing.mur.zip: No such file or directory (os error 2)
    ```

6. Prints the credential block of each installed artifact that declares one, as in Behavior step 9

### Output streams and JSON output { #mur-install-json }

Every failure report and `error[…]` line goes to standard error, whatever standard output is connected to:

| Lines | Without `--json` | With `--json` |
|---|---|---|
| `Installed …`, `Updated murmur.lock: …`, `Adopted …`, pinned-download lines, `Kept host facts …`, the `installed <N> artifacts` line after a failure, credential blocks | Standard output | Standard error |
| `<K> of <N> artifacts failed to install:`, `<K> of <N> references failed to install:`, `<K> of <N> pinned artifacts failed to install:`, `<K> of <N> roster members and pinned artifacts failed to install:`, `<K> of <N> assets of github:<owner>/<repo>@<tag> failed to install:` and `<K> pinned downloads failed:` reports, each `error[…]` line and its hint, warnings, progress | Standard error | Standard error |
| The JSON object | — | Standard output |

**JSON output** (`--json`) — exactly one line on standard output, printed on exit 0 and exit 1 alike. A usage error (exit 2) prints none:

```json
{"installed":[{"name":"murmur/tool-git","version":"1.2.0"}],"failed":[{"subject":"local/x@1.0.0","stage":"install","code":"E-REG-001","message":"artifact local/x@1.0.0 is not in the store, and no source serves the 'local' scope","hint":"a local/ artifact is installed from its .mur.zip file: mur install ./x-1.0.0.mur.zip"}]}
```

| Field | Type | Description |
|---|---|---|
| `installed[]` | array | One entry per artifact installed, in install order: manifest order with no arguments, then roster order; argument order for references; release order within a `github:` release. A capsule's pins follow it, in the order its manifest lists them. With no arguments, a `murmur.lock` that cannot be written leaves the stored artifacts listed beside the failure |
| `installed[].name`, `installed[].version` | string | The full name and the version as stored |
| `installed[].pinned_by`, `failed[].pinned_by` | string | `<scope>/<name>@<version>` of the capsule whose pin brought the entry in. Omitted on every other entry |
| `failed[]` | array | One entry per failure, in the order the text report names them; with references, the pinned-download failures follow |
| `failed[].subject` | string or `null` | `name@version` with no arguments, for a pinned download, a roster member and a capsule's pin; the reference as given; the asset's file name for a failed asset of a `github:` release, which has one entry per failed asset; `null` when the error belongs to the whole command, such as a reference that does not parse, no `murmur.yaml`, a `--frozen` refusal or, with no arguments, a `murmur.lock` that cannot be written |
| `failed[].stage` | string | `pinned_download` for a program download Behavior step 8 fetches, else `install` |
| `failed[].code` | string | The error code, as in `error[<code>]` |
| `failed[].message` | string | The error's message, without `error[<code>]: ` and without the hint |
| `failed[].hint` | string or `null` | The hint, without `hint: `; `null` when the error has none |

**Exit status:** `0` when `failed` is empty; `1` otherwise.

---

## `mur precompile`

Compile `.mur.zip` files for this machine into [`~/.murmur/compiled/`](config.md#murmur-home-permissions), so the first `mur run` that stages them loads the compiled form instead of compiling. It reads only the files it is given: it resolves nothing, installs nothing and writes no `murmur.lock`. It also writes the `cl100k` tokenizer tables to [`~/.murmur/token_tables/`](config.md#murmur-home-permissions), as `mur install` does, without changing the report or the exit status, and waits for another process already writing that file instead of writing it again. [`mur deploy run`](#mur-deploy-run) runs it on the target.

```bash
mur precompile [--workdir <dir>] [--json] <ZIP>...
```

| Flag | Default | Description |
|---|---|---|
| `<ZIP>...` | — | One or more `.mur.zip` files (required) |
| `--workdir` | — | The `--workdir` of the `mur run` that will launch these artifacts. When `~/.murmur` is inside it, nothing is stored, as that launch would neither read nor write `compiled/` |
| `--json` | off | Print the report as one JSON object on stdout |

Each WASM tool, driver and hook is compiled under this machine's `mur` build and [`MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES`](../concepts/registry.md#artifact-integrity) value; a later launch loads the form only under the same two. Files are compiled in parallel, as many at a time as there are CPUs available to `mur`, and reported in argument order, one outcome each:

| Outcome (text) | Outcome (JSON) | Meaning |
|---|---|---|
| `compiled` | `compiled` | Compiled, and stored unless `compiled/` cannot be written or `--workdir` holds it back |
| `already stored` | `already_stored` | A usable compiled form was already in `compiled/`; nothing was written |
| `not wasm` | `not_wasm` | A skill or a capsule; nothing to compile |
| `failed` | `failed` | The file could not be read, is not a `.mur.zip`, has no `murmur.yaml` that parses, or its WASM does not compile. Its first launch compiles it, or fails, as it would have |

**Text output** — one line per file: the outcome, then `name@version`, or the path when the file has no readable manifest.

```text
compiled        tool-echo@1.0.0
not wasm        tool-git@{{ v.murmur_tool_git }}
failed          ./broken.mur.zip
```

**JSON output** (`--json`) — exactly one line:

```json
{"mur_version":"1.0.0","decompression_ceiling":524288000,"artifacts":[{"path":"./echo.mur.zip","name":"tool-echo","version":"1.0.0","outcome":"compiled"},{"path":"./broken.mur.zip","name":null,"version":null,"outcome":"failed"}]}
```

| Field | Type | Description |
|---|---|---|
| `mur_version` | string | Version of the `mur` that compiled |
| `decompression_ceiling` | integer | The `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES` value the forms were compiled under, in bytes |
| `artifacts[].path` | string | The path as given |
| `artifacts[].name`, `artifacts[].version` | string or `null` | From the file's `murmur.yaml`, so the name is the bare name; `null` when there is none that parses |
| `artifacts[].outcome` | string | One of the JSON outcomes above |

**Exit status:** `0` when no file is `failed`; `1`, after the full report, when any is.

A `mur` release older than this command exits with `error: unrecognized subcommand 'precompile'`. A deploy whose target runs such a release prints [`W-DEPLOY-001`](diagnostics.md#w-deploy-001) and continues; set [`deploy.mur_version`](manifest.md#field-deploy) in the manifest to a release that has `mur precompile`, or pass `--mur-binary`.

---

## `mur build-cache` { #mur-build-cache }

Import a Cargo target folder you built on this host into the build cache store, `~/.murmur/build-cache/`, check whether an entry applies to a work folder, and list what the store holds. Every capsule launched with a `--workdir` whose root holds a byte-identical `Cargo.lock` starts with a private copy of the matching entry as `CARGO_TARGET_DIR`: see [Share a build cache between capsules](../how-to/share-a-build-cache.md).

```bash
mur build-cache add --lockfile <Cargo.lock> [--manifest <PATH>] [--workdir-max-bytes <BYTES>] <TARGET>
mur build-cache check [--manifest <PATH>] [--workdir-max-bytes <BYTES>] [WORKDIR]
mur build-cache list
```

| Argument or flag | Default | Description |
|---|---|---|
| `add --lockfile` | — | The `Cargo.lock` the target folder was built from (required). The entry is keyed by the SHA-256 of its bytes |
| `add <TARGET>` | — | The target folder (required): one holding `CACHEDIR.TAG` or `.rustc_info.json`, which Cargo writes into every target folder it uses |
| `add --manifest`, `check --manifest` | — | The capsule's `murmur.yaml`, or a folder holding one. Its [`capabilities.resources.workdir_max_bytes`](resource-limits.md#host-resource-limits) is the work folder limit unless `--workdir-max-bytes` is given. Always read, so a manifest that cannot be read is refused even beside `--workdir-max-bytes` |
| `add --workdir-max-bytes`, `check --workdir-max-bytes` | `10737418240` | The work folder limit in bytes. Wins over `--manifest` |
| `check [WORKDIR]` | the current directory | The work folder whose root `Cargo.lock` is looked up |

The work folder limit is the one `add` refuses a larger target folder by and `check` judges the size by:

| Given | Limit |
|---|---|
| `--workdir-max-bytes` | The flag's value, with or without `--manifest` |
| `--manifest` only, declaring `workdir_max_bytes` | The manifest's value |
| `--manifest` only, declaring none | `10737418240` |
| Neither | `10737418240` |

`add` copies the target folder into `~/.murmur/build-cache/<sha256>/target/`, reflinked where the filesystem can share extents and copied otherwise, keeping every file's modification time and narrowing modes to `0700` for directories and executable files and `0600` for the rest. Links inside it are recreated, never followed. A file it cannot read fails the import. A second `add` of the same lockfile replaces the entry whole: the new entry is assembled in a `.partial-*` folder and moved into place by one rename. Whatever the target folder holds becomes what every later capsule on that lockfile starts from.

The store is written only by `mur build-cache add`. `mur run` reads it at staging and copies nothing a capsule produced into it. To remove an entry, delete its folder.

### Checks { #build-cache-checks }

`add`, `check` and staging run the same checks. Nothing is built and no `cargo` or `rustc` runs for any of them.

| Check | `add` | `check` | Staging (`mur run`) |
|---|---|---|---|
| Size: the target folder's bytes against `workdir_max_bytes` | Refused with `E-IO-005` when larger, before anything is written | Entry bytes plus what the work folder holds, against the work folder limit | Entry bytes plus what the work folder and the session's `tmp/` and `home/` hold; left out with `W-RUN-014` when larger |
| Sources: the folders the dependency units were compiled from against the folder the project reads its dependencies from | Stored, with a `W-RUN-022` warning on a mismatch | Reported; a mismatch makes the entry not apply | Left out with `W-RUN-014` on a mismatch |
| Record: `entry.json` readable | — | Reported; unreadable makes the entry not apply | Left out with `W-RUN-014` |

The **seed's folders** are read from the Cargo dep-info files (`*.d`) in the target folder: for each compiled unit of a package `Cargo.lock` lists from a `registry+`, `sparse+` or `git+` source, the folder holding the package's own folder. Workspace members, path dependencies and build scripts are not counted.

The **project's folder** is read from `.cargo/config.toml` (or `.cargo/config`) in the work folder and each folder above it, a deeper file's keys replacing an ancestor's:

| Configuration | The project reads its dependencies from |
|---|---|
| `[source.crates-io] replace-with = "<name>"` and `[source.<name>] directory = "<path>"` | `<path>`; a relative path resolves against the folder holding `.cargo` |
| No replacement of crates-io | Cargo's registry, `<CARGO_HOME>/registry/src/` (and `git/checkouts/` for git packages) |
| Anything else: an inline table, dotted `source.` keys, a `local-registry`, `registry` or `git` source, a `.cargo` or configuration file in the work folder that is a link, a file that cannot be read | Unknown |

| Seed's folders | Project's folder | Result |
|---|---|---|
| A directory | The same directory | Match |
| A directory | Another directory, or Cargo's registry | Mismatch: Cargo compiles every dependency again |
| Cargo's registry | A directory | Mismatch |
| Cargo's registry | Cargo's registry | Match, when the capsule reads the same Cargo home at the same path |
| Not recorded (an entry added by an earlier `mur`) | any | Unknown |
| any | Unknown | Unknown |

A seed with several folders mismatches only when every folder does. Unknown is treated as a match everywhere, so an entry is never left out on a guess; `check` says it could not tell.

At staging, the seed loses the output of any test unit that compiled a path inside the operator's target folder (`CARGO_BIN_EXE_<name>` or `CARGO_TARGET_TMPDIR`), so Cargo compiles that unit again against the seed's own path. Without that, an integration test that starts the crate's binary would start the operator's copy, which the capsule cannot reach. Linking the test again needs the linker in the capsule.

### Entry layout { #build-cache-entry }

```text
~/.murmur/build-cache/
  <sha256>/
    entry.json
    target/
```

| `entry.json` field | Type | Description |
|---|---|---|
| `lockfile_sha256` | string | SHA-256 of the `Cargo.lock`, the folder name |
| `added_at` | string | When the entry was added, RFC 3339 UTC |
| `source` | string | The target folder imported, as an absolute path |
| `files` | integer | Regular files under `target/` |
| `bytes` | integer | Bytes of regular-file content under `target/` |
| `rustc` | string or `null` | The first line of the `rustc -vV` output Cargo recorded in the target folder's `.rustc_info.json`; `null` when it recorded none |
| `project` | string, optional | The folder holding the `--lockfile`, as an absolute path |
| `dependency_sources` | array of strings, optional | The seed's folders, sorted. Absent in an entry added by an earlier `mur`, whose sources are unknown |
| `dependency_units` | integer, optional | How many dependency units the target folder holds |

### Output { #build-cache-output }

| Command | Prints |
|---|---|
| `add` | stdout: `added <sha256> (<n> files, <m> bytes) from <source>`, then `limit: <limit>` |
| `add`, sources mismatch | also, on stderr: `warning[W-RUN-022]: mur build-cache add: it was built from dependency sources in <seed's folders> but the project at <project> reads its dependencies from <project's folder>, so a capsule seeded with it gets no reused units: Cargo compiles every dependency again (<link>)` |
| `check` | stdout: the report below |
| `list`, entries stored | stdout: one line per entry, sorted by key: `<sha256>  <n> files  <m> bytes  <rustc or ->  <added_at>  <source>` |
| `list`, an entry whose `entry.json` cannot be read | stdout: `<sha256>  unreadable entry record: <reason>` |
| `list`, nothing stored | stdout: `no build cache entries in <store>` |

```text
$ mur build-cache add --lockfile ~/src/app/Cargo.lock ~/build/app-target
added 3f1c…9a2e (2140 files, 812736410 bytes) from /home/alice/build/app-target
limit: 10737418240 bytes, the default: no --manifest or --workdir-max-bytes given
$ mur build-cache list
3f1c…9a2e  2140 files  812736410 bytes  rustc 1.0.0 (abcdef012 2026-01-01)  2026-11-20T21:00:00Z  /home/alice/build/app-target
```

The `limit:` line of `add` and `check` names the work folder limit and where it came from. A manifest is named by its absolute path:

| Source | `<limit>` |
|---|---|
| Neither flag | `<n> bytes, the default: no --manifest or --workdir-max-bytes given` |
| `--manifest`, declaring none | `<n> bytes, the default: <manifest> declares no capabilities.resources.workdir_max_bytes` |
| `--manifest` | `<n> bytes, declared by <manifest>` |
| `--workdir-max-bytes` | `<n> bytes, from --workdir-max-bytes` |
| `--workdir-max-bytes` and `--manifest` | `<n> bytes, from --workdir-max-bytes, which wins over the <m> bytes <manifest> declares`, or `<n> bytes, from --workdir-max-bytes; <manifest> declares none` |

`check` prints one line per check, and stops after `Cargo.lock:` or `entry:` when there is nothing further to check:

| Line | Holds |
|---|---|
| `work folder:` | The work folder, as an absolute path |
| `limit:` | The work folder limit and its source, as above |
| `Cargo.lock:` | The SHA-256 of its root `Cargo.lock`, or `none at the work folder's root` |
| `entry:` | The entry folder with its files, bytes and `rustc`; or `none for this Cargo.lock in <store>`; or why its record cannot be read |
| `size:` | `<entry> bytes in the entry + <held> bytes in the work folder = <sum> of <limit> bytes (capabilities.resources.workdir_max_bytes): fits` or `does not fit` |
| `sources:` | The seed's folders and the project's folder, then `they match`, `they do not match, so a seed gives no reused units`, or `cannot tell: <why>` |
| `reuse:` | `<reused> of <total> dependency units would be reused; workspace members always rebuild` |
| `result:` | `the entry applies: a session here is seeded with it`, `the entry does not apply: <reasons>`, or `no entry applies: <reason>` |

```text
$ mur build-cache check --manifest ~/capsules/app ~/src/app
work folder: /home/alice/src/app
limit:       10737418240 bytes, the default: /home/alice/capsules/app/murmur.yaml declares no capabilities.resources.workdir_max_bytes
Cargo.lock:  3f1c…9a2e
entry:       /home/alice/.murmur/build-cache/3f1c…9a2e (2140 files, 812736410 bytes, rustc 1.0.0 (abcdef012 2026-01-01))
size:        812736410 bytes in the entry + 1840221 bytes in the work folder = 814576631 of 10737418240 bytes (capabilities.resources.workdir_max_bytes): fits
sources:     built from /srv/vendor; this work folder reads its dependencies from /srv/vendor: they match
reuse:       212 of 212 dependency units would be reused; workspace members always rebuild
result:      the entry applies: a session here is seeded with it
```

| `check` exit status | When |
|---|---|
| `0` | An entry exists for the work folder's `Cargo.lock` and applies |
| `1` | No `Cargo.lock`, no entry, or the entry does not apply |

### Refusals { #build-cache-refusals }

Each exits non-zero, names the path and the reason, and leaves the store unchanged.

| Code | Refused when |
|---|---|
| [`E-IO-001`](diagnostics.md#index) | The `--lockfile`, the `--manifest`, the target folder or the `check` work folder does not exist |
| [`E-IO-005`](diagnostics.md#e-io-005) | The `--lockfile` is not a regular file; the target folder holds neither `CACHEDIR.TAG` nor `.rustc_info.json`, or is not a directory; it lies inside `~/.murmur`, where every session's records and home folder live; or it holds more bytes than the work folder limit. The size refusal ends with `; limit used: <limit>` |
| [`E-IO-002`](diagnostics.md#index) | A file of the target folder, the `--manifest` or the `check` work folder cannot be read for lack of permission |
| [`E-IO-003`](diagnostics.md#index) | Any other read or write failed |
| [`E-MAN-002`](diagnostics.md#index) | The `--manifest` is not valid YAML |
| [`E-MAN-003`](diagnostics.md#e-man-003) | The `--manifest` declares a `capabilities.resources.workdir_max_bytes` that is not a non-negative integer |

A `--manifest` refusal comes before anything is read or written: `check` prints nothing on stdout.

---

## `mur cgroup sweep` { #mur-cgroup-sweep }

Remove the cgroups that launches killed before their exit hook ran left under a
[delegated parent](resource-limits.md#delegated-parent): every `murmur-<pid>-p` directly under the
parent whose process is gone, with its empty subdirectories. `mur doctor` names them on its
[`stale cgroups:`](#doctor-cgroup-scope) line.

```bash
mur cgroup sweep [--parent <PATH>]
```

| Flag | Default | Description |
|---|---|---|
| `--parent` | The parent of `mur`'s own cgroup, from `/proc/self/cgroup` under the cgroup2 mount | The parent cgroup directory to sweep. Must be a directory owned by `mur`'s uid |

For every directory directly under the parent named `murmur-<digits>-p`:

| The directory | What the sweep does |
|---|---|
| Named for a pid that has a process | Skips it and counts it as running |
| Named for a pid with no process | `rmdir` of its subdirectories, deepest first, then of it |

The sweep uses `rmdir` alone. It never removes:

- a cgroup that holds a process: `rmdir` refuses it with `EBUSY`, and it is reported as left;
- a cgroup named for a live process, such as a running launch's own;
- any other name, file or symlink.

It writes no control file and kills or moves no process, so it is safe to run while launches are running.

### Output { #mur-cgroup-sweep-output }

On stdout, `removed` lines first, then `left` lines, each sorted by name:

```text
swept /sys/fs/cgroup/system.slice/launch.service
  removed  murmur-48213-p
  left     murmur-50117-p: Device or resource busy (os error 16)
removed 1, running 12, left 1
```

| Line | Reads |
|---|---|
| `swept <parent>` | The parent swept |
| `removed  <name>` | A cgroup removed |
| `left     <name>: <error>` | A cgroup of a gone process that `rmdir` refused, with its error |
| `removed <n>, running <n>, left <n>` | The counts; running cgroups are only counted |

The exit status is `0` whenever the sweep ran, cgroups left included.

### Refusals { #mur-cgroup-sweep-refusals }

Each exits non-zero and removes nothing.

| Code | Refused when | Message |
|---|---|---|
| [`E-IO-001`](diagnostics.md#index) | The parent does not exist or is not a directory | `<path> does not exist or is not a directory` |
| [`E-IO-002`](diagnostics.md#index) | The parent is owned by another uid | `<path> is not owned by this uid (owner <uid>)` |
| [`E-IO-003`](diagnostics.md#index) | No `--parent` was given and `mur`'s cgroup has no parent; or the host is not Linux | `this process's cgroup has no parent to sweep: <reason>`; `cgroups exist only on Linux` |

---

## `mur pins`

Show what would change in the project's artifact pins, and change nothing. `mur pins` reads `murmur.yaml` and `murmur.lock` in the [project root](installing-artifacts.md#local-artifact-cache) and the project store (`.murmur/artifacts/`), writes nothing, and never reaches the network.

```bash
mur pins
mur pins --json
```

It prints one row for every artifact `murmur.yaml` declares, in manifest order: the name, the declared version, the version `murmur.lock` pins (`-` when it pins none), and a status.

| Status | Means |
|---|---|
| `ok` | The lock pins the declared version, the project store holds it, and it fits this `mur` |
| `not pinned` | The lock has no entry for the artifact |
| `lock differs` | The lock pins another version than the one declared. The pinned version is not checked for fit |
| `does not fit` | The pinned version cannot run on this `mur`, and the row says why (below) |
| `not installed` | The lock pins the declared version but the project store does not hold it, so its fit is not known |

Whether a pinned version fits is decided by the rule `mur install` and `mur run` use: the `requires.mur` and the `murmur:*` interfaces of the stored version, read from its sidecar and payload. `requires.nexus` is ignored. A `does not fit` row names either the `mur` release the artifact requires and the one running, or each interface this `mur` does not serve: its package, the version the artifact has and the version this `mur` serves.

A project with no `murmur.lock` pins nothing: every row reads `not pinned`.

| Exit | Meaning |
|---|---|
| `0` | Every row is `ok` |
| `1` | At least one row is not `ok` |
| `2` | `murmur.yaml` or `murmur.lock` exists but cannot be read, or there is no project root. Standard error names the file; standard output is empty |

Example output:

```text
NAME           DECLARED  PINNED  STATUS
local/counter  0.1.0     0.1.0   ok
local/alpha    0.1.0     -       not pinned
local/beta     0.3.0     0.1.0   lock differs: murmur.lock pins 0.1.0, murmur.yaml declares 0.3.0
local/later    0.1.0     0.1.0   does not fit: requires mur 999.0.0, this mur is 0.19.0
local/stale    0.1.0     0.1.0   does not fit: exports murmur:tool (found version 0.0.7); this mur serves murmur:tool@0.2.0
local/ghost    0.1.0     0.1.0   not installed: the project store does not hold it
```

### `mur pins --json` { #mur-pins-json }

Print the same rows as one pretty-printed JSON object, with the same exit codes. The object has these keys, in this order:

| Key | Type | Holds |
|---|---|---|
| `mur_version` | string | The release of the running `mur`, without a pre-release |
| `exit_code` | number | `0` or `1`, as the command exits |
| `artifacts` | array | One row per declared artifact, in manifest order |

Every row carries all eight keys, in this order:

| Key | Type | Holds |
|---|---|---|
| `name` | string | The full `<scope>/<name>` |
| `declared_version` | string | The `version:` of the `murmur.yaml` entry |
| `pinned_version` | string or `null` | The `resolved_version` of the lock entry. `null` when the lock has none |
| `status` | string | `ok`, `not pinned`, `lock differs`, `does not fit` or `not installed` |
| `reason` | string or `null` | The sentence the table prints after the status. `null` for `ok` and `not pinned` |
| `unserved` | array | For `does not fit` on interfaces: one object per interface, with `interface`, `direction` (`exports` or `imports`), `package`, `version_found` (string or `null`) and `version_served` (string, or `null` when this `mur` serves no version of the package). Empty otherwise |
| `required_mur` | string or `null` | For `does not fit` on `requires.mur`: the release the artifact requires. `null` otherwise |
| `running_mur` | string or `null` | For the same row: the release of the running `mur`. `null` otherwise |

### `mur pins set` { #mur-pins-set }

Pick an exact version of one artifact `murmur.yaml` already declares.

```bash
mur pins set <scope>/<name>@<version>
mur pins set local/counter@0.2.0
```

The version is required and exact, like `0.2.0`: no range, no `latest`. It does these in order and stops at the first that fails:

1. Finds that version in the project store, then the global store, then the index of the artifact's scope source, as [`mur install`](#mur-install) does.
2. Decides whether it fits this `mur` by the rule `mur pins` and `mur install` use; `requires.nexus` is ignored. When it does not fit, the refusal names the interface this `mur` does not serve, or the `mur` release the artifact requires and the one running.
3. Fetches it into the project store when it is not there, and checks its bytes against the index's sha256.
4. Writes the version into `murmur.yaml` and the resolved version, sha256 and origin into `murmur.lock`.

Only the one `version:` value of `murmur.yaml` changes; its comments, key order and layout stay. The two files change together or not at all: each is written through a temporary file and a rename, and when the second write fails the first file is put back. After a `set`, `mur pins` reports the artifact as `ok`.

| Exit | Meaning |
|---|---|
| `0` | The version is set. When `murmur.yaml` and `murmur.lock` already held it, the line says `nothing changed` |
| `2` | Any refusal or failure: the artifact is not declared, the version is not exact, no store or source holds it, it does not fit, its bytes do not match the index, or a file cannot be written. Both files are as they were |

### `mur pins apply` { #mur-pins-apply }

Fix the pins that do not fit, in one run.

```bash
mur pins apply
```

For each artifact `mur pins` shows as `does not fit`, `lock differs` or `not pinned`, it moves the pin to a version that fits this `mur`, taken from the project store, the global store and the index of the artifact's scope source. For `lock differs` and `not pinned` that is the version `murmur.yaml` declares, when it fits; otherwise the newest version that fits. For `does not fit` it is the newest version that fits. A pin that is `ok` is never touched, and neither is one that is `not installed`. Fit is the rule `mur pins` and `mur install` use; `requires.nexus` is ignored. The newest version is chosen as `mur install` chooses one when none is given.

It prints each change as `name old -> new` (`not pinned` stands for the old version of an artifact the lock does not pin), then each pin it left behind with the reason: the interface this `mur` does not serve, or the `mur` release the version requires and the one running. A pin with no fitting version stays as it is, and the others are still changed. `apply` takes no `--json`.

`murmur.yaml` changes only where a declared version moves, keeping its comments and layout. The two files change together or not at all, as in [`mur pins set`](#mur-pins-set).

| Exit | Meaning |
|---|---|
| `0` | Everything that needed a change was changed and nothing was left behind |
| `1` | At least one pin has no version that fits and was left as it is; the other pins were changed |
| `2` | A real error: an index that does not answer, a failed fetch or sha256 check, or a file that cannot be written. Nothing is written |

## `mur list`

List installed artifacts by full name, `<scope>/<name>`, sorted by name. Which store is listed follows where you run the command.

```bash
# Inside a project directory — show the project store
mur list

# Show the global store (~/.murmur/artifacts/)
mur list -g

# Show both stores with a STORE column (project / global)
mur list --all

# Show only artifacts declaring a WIT interface under murmur:hook
mur list -g --contract murmur:hook
```

| Flag | Shows |
|---|---|
| _(none)_ | Project store (`.murmur/artifacts/` next to `murmur.yaml`) when inside a project directory |
| `-g` | Global store (`~/.murmur/artifacts/`) |
| `--all` | Both stores; output leads with a `STORE` column (`project` or `global`) |
| `--contract <PREFIX>` | Only artifacts whose recorded [WIT contracts](installing-artifacts.md#local-artifact-cache) include an interface name starting with `PREFIX`; output includes a `CONTRACTS` column naming the matches. Combines with `-g` and `--all` |
| `--json` | One JSON object instead of the table, adding the artifacts the project's `murmur.yaml` declares and whether each is installed. Combines with `-g`, `--all` and `--contract`. See [`mur list --json`](#mur-list-json) |

`--contract` matches the imports and the exports alike: a package version bump renames the
interface for an artifact that imports it as much as for one that exports it.

Example output (`mur list`):

```text
NAME                     VERSION  RUNTIME
murmur/driver-anthropic  {{ v.murmur_driver_anthropic }}   driver
murmur/tool-git          {{ v.murmur_tool_git }}    tool
```

Example output (`mur list --all`):

```text
STORE    NAME                     VERSION  RUNTIME
project  murmur/driver-anthropic  {{ v.murmur_driver_anthropic }}   driver
global   murmur/tool-git          {{ v.murmur_tool_git }}    tool
```

Example output (`mur list -g --contract murmur:tool`):

```text
NAME                     VERSION  RUNTIME  CONTRACTS
murmur/driver-anthropic  {{ v.murmur_driver_anthropic }}   driver   murmur:tool-registry/invoke@0.2.0
murmur/tool-git          {{ v.murmur_tool_git }}    tool     murmur:tool/run@0.2.0
```

### `mur list --json` { #mur-list-json }

Print what the project runs with and what is only installed, as one pretty-printed JSON object. The rows are the ones the table prints for the same flags, then one row for each `artifacts:` entry of the project's `murmur.yaml` that no listed row matches. A formation directory with no `murmur.yaml` declares no entries.

```bash
mur list --all --json
```

```json
{
  "artifacts": [
    {
      "name": "murmur/tool-git",
      "version": "{{ v.murmur_tool_git }}",
      "runtime": "tool",
      "store": "project",
      "installed": true,
      "declared": true,
      "source": null,
      "description": "Structured git interface for Murmur capsules. Returns typed JSON for all\noperations. The capsule must list `git` in `capabilities.shell.allow`. Use `bash`\nfor anything not listed below.",
      "declared_capabilities": {
        "shell": {
          "allow": [
            "git"
          ]
        }
      }
    },
    {
      "name": "murmur/driver-anthropic",
      "version": "{{ v.murmur_driver_anthropic }}",
      "runtime": "driver",
      "store": "global",
      "installed": true,
      "declared": false,
      "source": null,
      "description": null,
      "declared_capabilities": null
    },
    {
      "name": "notes",
      "version": "local",
      "runtime": "skill",
      "store": null,
      "installed": false,
      "declared": true,
      "source": "skills/notes",
      "description": null,
      "declared_capabilities": null
    }
  ]
}
```

Every row carries all nine keys, in this order:

| Key | Type | Holds |
|---|---|---|
| `name` | string | The full `<scope>/<name>`. An entry with `source:` has its bare name |
| `version` | string | An installed row: the stored version. A row that is not installed: the version the project resolves the entry to, the `murmur.lock` pin when the lock pins the name, else the entry's `version:`. An entry with `source:` reads `local` |
| `runtime` | string | The role: `tool`, `driver`, `hook` or `skill`. The table's `RUNTIME` value for an installed row, the entry's `runtime:` for one that is not |
| `store` | `"project"`, `"global"` or `null` | The store holding the row. `null` when no listed store holds it |
| `installed` | boolean | A store this command lists holds this `name@version` |
| `declared` | boolean | The project's `artifacts:` names this artifact and resolves it to this version. `false` on every row outside a project |
| `source` | string or `null` | The entry's local `source:` path as written. `null` on every other row |
| `description` | string or `null` | The `description:` of the artifact's own `murmur.yaml`; for a skill, the one `mur build` takes from `SKILL.md`. `null` when the row is not installed, the artifact declares none, or its manifest cannot be read |
| `declared_capabilities` | object or `null` | The top-level `capabilities:` block of the artifact's own `murmur.yaml`, as written. `null` on the same terms as `description` |

`declared_capabilities` is what the artifact says it needs. What a capsule grants it comes from the capsule's own `murmur.yaml`; [`mur run --explain-scope`](#mur-run) reports those grants.

An entry with `source:` runs from that path and is held by no store, so it reads `installed: false`.

Inside a project, `mur list --json` reads the project store only, so a declared artifact that only the global store holds reads `installed: false`. Use `mur list --all --json` for what the project resolves across both stores.

| Flag | Rows |
|---|---|
| `-g` | Global store rows, then the project's unmatched entries when run inside a project |
| `--all` | Project store rows, then global store rows, then the unmatched entries. A declared artifact both stores hold is listed twice, `declared: true` each time |
| `--contract <PREFIX>` | Installed rows whose recorded interfaces match only. A row that is not installed has no recorded interfaces and is left out |

An empty listing has an empty `artifacts` array and exits `0`. A `murmur.yaml` that `mur run` refuses, or a `murmur.lock` that exists and cannot be read, exits `1` with that error's code on standard error and prints nothing on standard output. A stored artifact whose own manifest cannot be read is still listed, with `description` and `declared_capabilities` `null`.

---

## `mur doctor`

Check that every artifact declared in the current project's `murmur.yaml` is available to a session — the same project-store-then-global-store resolution `mur run` performs before staging. In a formation directory, or below one, check that its `roster.yaml` is admitted.

```bash
mur doctor [--bind <ADDR>] [--json] [--programs [<NAMES>]]
```

| Flag | Default | Description |
|---|---|---|
| `--bind` | `127.0.0.1` | The address `mur run --bind` would bind the capsule's door on. With an address off loopback and no [`network.authentication`](manifest.md#field-network-authentication), prints [`W-SEC-032`](diagnostics.md#w-sec-032) |
| `--json` | off | Print one JSON document on stdout: the verdict, the exit code, the tally and every finding. The text report goes to stderr. See [`mur doctor --json`](#mur-doctor-json) |
| `--programs [<NAMES>]` | off | Start each named program (comma-separated) inside the sandbox this project's capsule would get on this host and report whether it runs. With no names, the [default list](#doctor-programs) then every `capabilities.shell.allow` entry. See [Programs](#doctor-programs) |

What it checks depends on the current directory:

| Current directory | Checks |
|---|---|
| Holds `roster.yaml` and no `murmur.yaml` | The formation: the [`Roster`](#doctor-roster) block only. It does not walk up |
| Anything else | The project: walks up from the current directory to find `murmur.yaml` (same walk `mur install` uses), loads it, and prints everything below |

When `instructions.md` is the project's [default system prompt](manifest.md#default-system-prompt),
a line ahead of the checklist says so. It is no check: it adds no finding, is not counted and
leaves `--json` unchanged.

```text
  System prompt: instructions.md (default: the manifest sets no system_prompt, system_prompt_file or system_prompt_artifact)
```

In a project, it prints one checklist line per declared artifact:

| Line | Meaning |
|---|---|
| `✓ name@version   installed` | Resolved from the project store or the global store |
| `✓ name@local   local source` | Declared with a `source:` path, resolved from the filesystem at stage time and never checked against a store or a lockfile. A tool's folder packs by the rules `mur run` packs it with; a skill's source is not read |
| `✗ name@local   — error[<code>]: local tool '<name>' (<folder>): <message>` | A tool's `source:` folder that `mur run` refuses, with the code and message the launch gives. See [Local-source artifacts](manifest.md#local-source-skills) |
| `✗ name@version   — missing` | Resolved from neither store |
| `✗ name@version   — error[E-RUN-061]: installed artifact <scope>/<name> declares <field>: native in its murmur.yaml; …` | The installed payload declares a native implementation; `mur run` refuses it before any session starts. See [`E-RUN-061`](diagnostics.md#e-run-061) |
| `✗ name@version   — built against <interface>, this mur serves <package>@<version>` | The artifact names an interface version this `mur` does not serve, and `mur run` refuses it at launch. The line ends `this mur serves no version of <package>` when this `mur` has no such package, and `(+N more)` follows when the artifact names several. See [WIT level](#doctor-interface-versions) |

Every green line means the artifact resolved from the project store (`.murmur/artifacts/`) or the global store (`~/.murmur/artifacts/`), and agrees with `murmur.lock` if one is present (see below).

There is no hardcoded artifact list: the checklist is derived entirely from `murmur.yaml`'s `artifacts:` block. Editing a version pin or adding/removing an artifact changes what `mur doctor` checks, with no code change.

For a `transport: http` capsule whose drivers are installed, a `Model limits:` block follows the checklist, resolved the way `mur run` resolves it at launch — see [Output cap](manifest.md#inference-max-tokens):

| Line | Meaning |
|---|---|
| `✓ <choice> (<driver>@<version>, model <model>): output cap <n> (<source>), context window <n \| none> (<source>), input ceiling <n \| none> (<source>), input budget <n \| none> (<basis>)` | One per driver choice, `primary` first. Each source is `manifest`, `driver` or, for a window or a ceiling, `none`. The basis is `max_input_tokens`, `context_window_less_output_cap` or, with no window, `none` — see [input budget](manifest.md#inference-max-tokens) |
| `[mur doctor] warning[W-RUN-009]: …` on stderr | The text [`W-RUN-009`](diagnostics.md#w-run-009) prints at launch. Counted as a warning with a `Fix:` line naming `context.max_tokens`; the exit code stays `0` |
| `✗ error[E-RUN-052]: …` | A choice with no output cap, or a driver with a malformed `models:` table or `tool_call_limit_secs`. Adds a `Fix:` line and makes `mur doctor` exit `1` |
| `✗ error[E-RUN-055]: …` | A choice, or the compaction call, left no input budget: [`E-RUN-055`](diagnostics.md#e-run-055). Adds a `Fix:` line and makes `mur doctor` exit `1` |
| `✗ error[E-RUN-068]: …` | A choice's model, or `inference.compaction.model`, is one its driver does not serve: [`E-RUN-068`](diagnostics.md#e-run-068). Adds a `Fix:` line naming the field and makes `mur doctor` exit `1` |
| `Model limits: not checked, driver <name> is not installed` | A choice's driver is missing; the checklist already names it |

For a `transport: process` capsule the block appears only when the driver's [`tool_call_limit_secs`](manifest.md#bridged-call-bound) is malformed, with the `E-RUN-052` line. A `Process harness` block follows: whether the harness binary resolves, whether its version is one the process driver was tested against, and whether the driver reads it as logged in. See [Process harness](#doctor-process-harness).

For a capsule whose installed tools declare [needs](containment.md#declared-program-needs) for a program its `capabilities.shell.allow` grants, a `Declared needs:` block follows:

| Line | Meaning |
|---|---|
| `✓ <artifact> (<program>): <n> granted, 0 missing` | Every need of that artifact for that program resolves on this host |
| `⚠ <artifact> (<program>): <n> granted, <m> missing` | Some need does not |
| `warning[W-RUN-011]: <artifact> declares <need> for <program>, and this host has none; install <package> (<distribution>)` | One per missing need, when the need's `packages` names one for this host's os-release `ID` or an `ID_LIKE` word, first match wins. Counted as a warning with a `Fix:` line; see [`W-RUN-011`](diagnostics.md#w-run-011) |
| `warning[W-RUN-011]: …; the artifact names no package for <ID>[, <ID_LIKE>…]` | The same, when it names none for this host |
| `warning[W-RUN-011]: <artifact> declares <need> for <program>, and it is not granted: <reason>` | One per need whose program is not on `PATH`, or that resolves to a location no need may reach. Counted as a warning |
| `✗ error[E-RUN-062]: …` | A tool's `programs:` block is malformed. Adds a `Fix:` line and makes `mur doctor` exit `1` |

For a capsule whose installed tools [pin a download](containment.md#pinned-program-downloads) of a program its `capabilities.shell.allow` grants, a `Pinned programs:` block follows, verifying every stored file. Nothing in it is an error:

| Line | Meaning |
|---|---|
| `✓ <artifact> (<program>): pinned copy present; runs <path> (pinned)` | The store's copy verifies and runs |
| `✓ <artifact> (<program>): pinned copy <present \| missing>; runs <path> (host)` | A program of that name on `PATH` runs instead |
| `⚠ <artifact> (<program>): pinned copy missing; nothing runs` | No copy and no host program. Adds `warning[W-RUN-012]: <artifact> pins <program> for <platform>, and the store holds no copy; run mur install` |
| `⚠ <artifact> (<program>): pinned copy failing its checksum; <runs <path> (host) \| nothing runs>` | A stored file changed since install. Adds `warning[W-RUN-012]: <artifact>'s pinned copy of <program> fails its checksum: <file> changed since install; run mur install to fetch it again`, even when a host program runs |
| `✓ \| ⚠ <artifact> (<program>): no pinned download for <platform>; <runs <path> (host) \| nothing runs>` | The tool pins no download for this platform. With no host program, adds `warning[W-RUN-012]: <artifact> pins no download of <program> for <platform>, and this host has no <program>` |

Each `W-RUN-012` is counted as a warning with a `Fix:` line; see [`W-RUN-012`](diagnostics.md#w-run-012).

Ahead of the checklist it prints these blocks. A block changes the exit code only through a
[refusal `mur run` will make](#doctor-refusals).

| Block | What it reports |
|---|---|
| `AppArmor / user namespaces` | The running binary's resolved path and the profile confining it. AppArmor attaches profiles by executable path, so a `mur` run from a build output or any other unusual location is told that no profile attaches to it, and which paths the shipped profile does attach to. Then the `userns grant:` line, and a `network namespace:` line with the answer of the probe `mur run` uses for [`E-CAP-005`](diagnostics.md#e-cap-005): `created`, or `refused — <failed call> failed with <ERRNO>`. See [Where the user namespace comes from](containment.md#userns-grant) |
| `Landlock` | The kernel's Landlock ABI and the ABI a capsule's ruleset is built at (the kernel's, capped at 3). Below ABI 2 it adds that moving or hard-linking a file between folders inside the workdir fails with `EXDEV` on this host; below ABI 3, that `truncate(2)` on a file outside the workdir is not refused. See [Which Landlock ABI the ruleset is built at](containment.md#landlock-abi) |
| `mur on PATH` | Every `mur` on `PATH` with its version, and the running binary. Printed only when `PATH` holds more than one `mur`, or when [`W-RUN-023`](diagnostics.md#w-run-023) fires. See [mur on PATH](#doctor-mur-on-path) |
| `Filesystem preopens` | One line per `runtime: tool`, `runtime: driver` and `runtime: hook` entry, naming the directory that artifact works out of — see [The filesystem default](../concepts/access-control.md#filesystem-default). An entry whose `capabilities.filesystem.scope` `mur run` would refuse prints `<unresolved>`, with an [`E-CAP-002`](diagnostics.md#e-cap-002) error on stderr naming it |
| `Routes` | The `Routes` block `mur run --explain-scope` prints, on the tier the project's declared floor installs here: every route the capsule runs code on and what holds it — see [Routes and what holds each](containment.md#routes). A `scoped` or `sealed` floor with a route outside the class also prints [`W-SEC-034`](diagnostics.md#w-sec-034) to stderr |
| `Process harness` | On a `transport: process` capsule only, after `Routes`: the driver, the harness binary and its `#!` interpreter, and each path, host and environment need with its status (`granted` / `missing` / `refused` for a path, `allowed` / `refused` for a host and environment variable) and the manifest entry that allows it. A need the manifest does not allow reads `refused` with its reason; `--explain-scope` still exits `0`. See [The process harness](containment.md#process-harness) |
| `Read-only paths` | The subtrees [`capabilities.filesystem.read_only`](manifest.md#read-only-paths) protects, and whether that protection is enforced for every call the runtime can read as a write or advisory against a named interpreter |
| `Install grant` | The `install skill` and `install tool` entries of [`capabilities.install`](manifest.md#field-install) |
| `Memory bound` | [`capabilities.resources.cgroup_memory_bytes`](manifest.md#field-capabilities) and the two cgroup files a launch writes from it — see [Memory bound](#doctor-memory-bound) |
| `WIT level` | The WIT level this `mur` serves and its packages, then every installed artifact with its built-at level and whether it fits. Always printed. See [WIT level](#doctor-interface-versions) |
| `Artifact stores` | Each directory of the project or global store in the flat `<name>/<version>/` layout, which nothing reads, as `  global store: <path>: old layout, nothing reads it, safe to delete`. Printed only when there is one. See [Store layout](installing-artifacts.md#local-artifact-cache) |

`Read-only paths` and `Install grant` print the same lines, in the same words, as [`mur run --explain-scope`](#mur-run).

For a capsule declaring [`capabilities.spawn.allow`](manifest.md#field-capabilities), `mur doctor` also checks the `mur-roost` daemon that capsule registers with at launch, as the launch does: through `MURMUR_ROOST_URL` alone. It prints [`E-RUN-019`](diagnostics.md#e-run-019) as an error in two states:

| State | Error says |
|---|---|
| `MURMUR_ROOST_URL` is unset or blank | `… MURMUR_ROOST_URL … is not set.` |
| Nothing answers `GET <url>/health` at the URL it names | `… no daemon answered at <url>: <reason>` |

When `mur-roost` is not on `PATH` either, the error adds `mur-roost was not found on PATH` and the install command, `curl -fsSL https://install.murmur.rs | sh`. A URL that answers prints nothing, whether or not `mur-roost` is on this machine's `PATH`, and a capsule declaring no `spawn.allow` gets no such line.

For the same capsule, `mur doctor` also prints an `Environment requirements` block: what the capsule's spawn closure — that capsule plus the transitive closure of its `capabilities.spawn.allow` — needs from the environment before its first token is spent. It resolves each named capsule to an exact version: `murmur.lock` pins it if the lockfile holds an entry for the name, otherwise the project store (`.murmur/artifacts/`) decides alone if it holds the name at all, otherwise the global store (`~/.murmur/artifacts/`). No version is guessed — a name that no single source settles is listed as one the walk could not inspect. Nothing is launched and no daemon is contacted.

The block also reports every variable the project manifest itself references as `${VAR}` and neither this shell nor the workspace `.env` sets. [`gateway.api_key`](manifest.md#gateway-api-key) on an artifact entry is the manifest field that takes such a reference, and a name the global config holds under [`credentials:`](config.md#credentials) or [`oauth:`](config.md#oauth) is not reported. A capsule declaring no `spawn.allow` has nothing to walk, so it gets a block only when it has such a reference to report.

`mur doctor` always prints one `door:` line saying who may call the capsule's A2A door:

| Line | Manifest |
|---|---|
| `door: public (no network.authentication)` | No `network.authentication` |
| `door: bearer — operator, <name> (<scopes>), …` | `network.authentication`, naming each declared credential and its scopes |

When `--bind` is off loopback and the door is public, it also prints the [`W-SEC-032`](diagnostics.md#w-sec-032)
line, byte for byte the line `mur run --bind` prints for the same manifest. Loopback is an IPv4
address in `127.0.0.0/8`, `::1` or `localhost`.

`mur doctor` parses the project manifest without resolving what it references, so a reference this shell cannot satisfy is a line in this block rather than a refusal ahead of it. `mur run` needs the value, and refuses the same manifest with [`E-MAN-003`](diagnostics.md#index).

Five findings, of which two change the exit code:

| Finding | Line | Exit code |
|---|---|---|
| A name that neither this shell nor the workspace `.env` sets: an entry in the closure's `capabilities.env.allow`, or a variable the project manifest references | `✗ NAME   unset   — <capsule>` | non-zero, [`E-CAP-014`](diagnostics.md#e-cap-014) on stderr |
| The same, for a name whose every reference is a project-manifest `gateway.api_key` on an entry writing [`gateway.required: false`](manifest.md#gateway-required) | `✗ NAME   unset (optional)   — <capsule> (artifacts.<name>.gateway.api_key)` | `0`, [`W-RUN-024`](diagnostics.md#w-run-024) on stderr |
| A capsule declaring a `capabilities.env.allow` entry the capsule that spawns it does not hold — the spawn `mur-roost` refuses | `declarations mur-roost will refuse:` | non-zero, [`E-CAP-015`](diagnostics.md#e-cap-015) on stderr |
| A capsule the walk could not read: not installed, more than one version installed with nothing pinning which, or an unreadable archive | `could not inspect N of M capsules in the spawn closure:` | `0`, [`W-REG-002`](diagnostics.md#w-reg-002) on stderr |
| A `spawn.allow` edge pointing back at a capsule already on the walk | `spawn.allow cycle: a@1 → b@2` | `0` |

Only names are printed. No variable's value is read into the report or written anywhere, and set/unset is decided by presence alone, so a name set to the empty string counts as set. The workspace `.env` counts because `mur run` loads it; a `.env` that cannot be parsed is reported by file and line, adds a `Fix:` entry, and leaves the variable list computed from this shell's environment alone.

A variable line names every capsule that needs the name. A name a capsule declares in `capabilities.env.allow` is attributed to that capsule alone; a name reached through any other manifest field carries that field in brackets, as `solo@0.0.1 (artifacts.murmur/driver-anthropic.gateway.api_key)`.

**Output — a spawn closure with one unset variable:**

```text
Environment requirements
  capsules: root-capsule@0.0.1, worker@0.1.0, deep-worker@0.2.0
  variables:
    ✓  ANTHROPIC_API_KEY   set     — root-capsule@0.0.1, worker@0.1.0
    ✗  WORKER_TOKEN        unset   — worker@0.1.0
```

**Output — a capsule that delegates to nobody, with one unset reference:**

```text
Environment requirements
  capsules: solo@0.0.1
  variables:
    ✗  SOLO_PROVIDER_KEY   unset   — solo@0.0.1 (artifacts.murmur/driver-anthropic.gateway.api_key)
```

**Output — happy path:**

```text
Filesystem preopens
  - murmur/driver-anthropic (driver): the whole accessible workdir — no capabilities.filesystem.scope declared
  - murmur/tool-git (tool): one subtree of the accessible workdir — capabilities.filesystem.scope: repo

Read-only paths
  read_only:
    - tests
    - bench/fixtures
  read_only enforcement: enforced for every tool call and every shell command the dispatch check can read

Checking /path/to/murmur.yaml...
  ✓  murmur/driver-anthropic@{{ v.murmur_driver_anthropic }}   installed
  ✓  murmur/tool-git@{{ v.murmur_tool_git }}            installed

All checks passed.
```

**Output — one or more artifacts missing:**

```text
Checking /path/to/murmur.yaml...
  ✗  murmur/tool-git@{{ v.murmur_tool_git }}   — missing

0 checks passed, 1 error found.
First refusal: murmur/tool-git@{{ v.murmur_tool_git }} — missing

Fix: mur install murmur/tool-git@{{ v.murmur_tool_git }}
```

### Refusals and the exit code { #doctor-refusals }

`mur doctor` exits `1` when any finding predicts that `mur run`, with no flags, refuses this
project's capsule on this host. Each such finding is an error: it is counted in the tally and adds
a `Fix:` line. A refusal never stops the check; every block still prints, and the tally prints
last.

These findings print on stderr as `[mur doctor] error[<CODE>]: <message>`, followed by a line
saying that `mur run` will refuse the capsule:

| Code | Finding | `Fix:` |
|---|---|---|
| [`E-CAP-016`](diagnostics.md#e-cap-016) | A `capabilities.env.allow` entry the credential backstop strips | Remove the named entries from `capabilities.env.allow` |
| [`E-CAP-023`](diagnostics.md#e-cap-023) | A `capabilities.shell.allow` entry of an `inference.transport: http` capsule that a provider refuses as a tool name | Remove the named entries from `capabilities.shell.allow`, declare a `code_mode.repl` tool with `code_mode.tools_visible: false`, or run the capsule under `inference.transport: process` |
| [`E-RUN-059`](diagnostics.md#e-run-059) | `containment: unconfined` in `~/.murmur/config.yaml` with a declared containment floor | Remove the declared floor to run unconfined, or pass `--containment <class>` to run contained |
| [`E-RUN-063`](diagnostics.md#e-run-063) | `containment: unconfined` in `~/.murmur/config.yaml` while `mur doctor` runs as root | Run `mur` as a normal user, or pass `--containment <class>` to run contained |
| [`E-CAP-004`](diagnostics.md#e-cap-004) | `capabilities.shell.staged_runtime` without an effective `sealed` floor | Set `capabilities.containment: sealed`, set `containment: sealed` in `.murmur/config.yaml`, or pass `--containment sealed` |
| [`E-CAP-006`](diagnostics.md#e-cap-006) | A `sealed` capsule's interpreted `shell.allow` entry whose interpreter is not in the composed root | Declare `capabilities.shell.interpreter_runtime` or `staged_runtime` for the interpreter, or lower `capabilities.containment` |
| [`E-CAP-005`](diagnostics.md#e-cap-005) | A capsule that can run a subprocess, on a host that cannot create its network namespace | Make this host able to create the namespace |
| [`E-RUN-019`](diagnostics.md#e-run-019) | A `capabilities.spawn.allow` capsule whose `MURMUR_ROOST_URL` is unset or does not answer | Set `MURMUR_ROOST_URL` to a running daemon, started with `mur-roost --port 7700 --registry-path <store>`, plus the install command when `mur-roost` is not on `PATH` |
| [`E-CAP-002`](diagnostics.md#e-cap-002) | A `capabilities.filesystem.scope` outside the workdir | Give the named entry a `capabilities.filesystem.scope` inside the workdir |
| [`E-CFG-004`](diagnostics.md#e-cfg-004) | A [`host_paths`](#doctor-host-paths) entry `mur run` cannot use | Fix or remove that `host_paths` entry in `~/.murmur/config.yaml` |

The other errors are the `✗` checklist and lock lines, an [`E-RUN-061`](diagnostics.md#e-run-061)
or [`E-RUN-043`](diagnostics.md#e-run-043) pin, a `Model limits` refusal, a malformed tool
`programs:` block in `Declared needs` ([`E-RUN-062`](diagnostics.md#e-run-062)), the `Environment
requirements` errors ([`E-CAP-014`](diagnostics.md#e-cap-014),
[`E-CAP-015`](diagnostics.md#e-cap-015)), a refused [roster](#doctor-roster), a refused
[cgroup scope](#doctor-cgroup-scope), a `HOME` that cannot hold `~/.murmur`, and the
[`Process harness`](#doctor-process-harness) errors.

With an error, the line after the tally is `First refusal: <headline>`, naming the first error in
the order `mur doctor` printed them:

| Error | Headline |
|---|---|
| Carries a code | `error[<CODE>]: <first line of its message>` |
| A `✗` checklist or lock line | `<name>@<version> — <the line's reason>` |

Then a blank line, one `Fix:` line per error, and one per warning.

**Output — a host that cannot create the network namespace:**

```text
0 checks passed, 2 errors found.
First refusal: error[E-CAP-005]: this host cannot give the capsule's subprocess tree its own network namespace, so capabilities.network.allow cannot be enforced for it: unshare(CLONE_NEWUSER | CLONE_NEWNET) failed with ENOSPC (No space left on device). Likely cause: …

Fix: make this host able to create the capsule's network namespace — see https://docs.murmur.nexus/reference/diagnostics/#e-cap-005
Fix: `mur` needs a cgroup delegated to its uid with memory, pids, cpu and io: …
```

### `mur doctor --json` { #mur-doctor-json }

```bash
mur doctor --json
```

Standard output holds one JSON document and nothing else. Every line the text form prints, the
tally and `First refusal:` included, goes to stderr unchanged. The process exits with the
document's `exit_code`.

```json
{
  "verdict": "refused",
  "exit_code": 1,
  "checks_passed": 1,
  "errors": 1,
  "warnings": 1,
  "findings": [
    {
      "severity": "error",
      "code": "E-RUN-008",
      "block": "artifacts",
      "subject": "murmur/tool-git@1.0.0",
      "message": "murmur/tool-git@1.0.0 — missing",
      "fix": "mur install murmur/tool-git@1.0.0"
    },
    {
      "severity": "warning",
      "code": "W-REG-004",
      "block": "artifacts",
      "subject": "murmur/skill-review@1.0.0",
      "message": "murmur/skill-review@1.0.0 — pulled at runtime by session ses_0190a1b2c3d4",
      "fix": "mur install murmur/skill-review@1.0.0"
    }
  ]
}
```

| Key | Type | Meaning |
|---|---|---|
| `verdict` | string | `ready` when no error was found (warnings allowed), `refused` otherwise |
| `exit_code` | integer | `0` for `ready`, `1` for `refused`: what the process exits with |
| `checks_passed` | integer | The tally line's passed checks |
| `errors` | integer | The tally line's errors: the number of `findings` with `severity: error` |
| `warnings` | integer | The tally line's warnings: the number of `findings` with `severity: warning` |
| `findings[].severity` | string | `error` or `warning` |
| `findings[].code` | string | The `E-`/`W-` code; see [Diagnostics](diagnostics.md). Every finding has one |
| `findings[].block` | string | The block the finding came from; see the table below |
| `findings[].subject` | string or `null` | The artifact (`name@version`), member, capsule, variable, path, binary or manifest field the finding concerns; `null` for a host-wide finding |
| `findings[].message` | string | The finding's one-line headline, without an `error[<CODE>]: ` prefix |
| `findings[].fix` | string | Its `Fix:` line's text, verbatim |

`findings` are the findings the tally counts, in the order the text form prints their `Fix:`
lines: errors in print order, then warnings in print order. When `verdict` is `refused`,
`findings[0]` is the first refusal. The stderr posture lines that are not counted, such as the
`W-SEC-*` warnings, are not findings.

| `block` | Findings from |
|---|---|
| `project` | Finding the project and reading `murmur.yaml` |
| `capabilities` | The manifest's `capabilities`: [`E-CAP-016`](diagnostics.md#e-cap-016), [`E-CAP-023`](diagnostics.md#e-cap-023), [`E-CAP-004`](diagnostics.md#e-cap-004), [`E-CAP-006`](diagnostics.md#e-cap-006) |
| `containment` | The containment stance: [`E-RUN-059`](diagnostics.md#e-run-059) |
| `host` | The host's network namespace: [`E-CAP-005`](diagnostics.md#e-cap-005). The [`mur on PATH`](#doctor-mur-on-path) block: [`W-RUN-023`](diagnostics.md#w-run-023) |
| `roost` | The `mur-roost` daemon: [`E-RUN-019`](diagnostics.md#e-run-019) |
| `environment` | `Environment requirements`: [`E-CAP-014`](diagnostics.md#e-cap-014), [`E-CAP-015`](diagnostics.md#e-cap-015), [`W-REG-002`](diagnostics.md#w-reg-002), [`W-RUN-024`](diagnostics.md#w-run-024), and an unreadable `.env` as `E-IO-003` |
| `roster` | [`Roster`](#doctor-roster): its `E-ROS-*` refusal and [`W-ROS-001`](diagnostics.md#w-ros-001) |
| `preopens` | `Filesystem preopens`: [`E-CAP-002`](diagnostics.md#e-cap-002) |
| `artifacts` | The checklist (`E-RUN-008`, `E-RUN-003`, [`E-REG-002`](diagnostics.md#e-reg-002), [`E-RUN-043`](diagnostics.md#e-run-043), [`E-RUN-061`](diagnostics.md#e-run-061), [`E-WIT-LEVEL-001`](diagnostics.md#e-wit-level-001), [`W-REG-004`](diagnostics.md#w-reg-004), [`W-REG-007`](diagnostics.md#w-reg-007)), `Declared needs` ([`E-RUN-062`](diagnostics.md#e-run-062), [`W-RUN-011`](diagnostics.md#w-run-011)) and `Pinned programs` ([`W-RUN-012`](diagnostics.md#w-run-012)) |
| `model-limits` | `Model limits`: [`E-RUN-052`](diagnostics.md#e-run-052), [`E-RUN-054`](diagnostics.md#e-run-054), [`E-RUN-055`](diagnostics.md#e-run-055), [`E-RUN-068`](diagnostics.md#e-run-068), [`W-RUN-009`](diagnostics.md#w-run-009) |
| `harness` | [`Process harness`](#doctor-process-harness) |
| `resources` | [`W-RUN-010`](diagnostics.md#w-run-010) |
| `wit-level` | [`WIT level`](#doctor-interface-versions): [`W-REG-003`](diagnostics.md#w-reg-003) |
| `cgroup-scope` | [`Cgroup scope`](#doctor-cgroup-scope): `E-RUN-012`, [`W-RUN-016`](diagnostics.md#w-run-016), [`W-RUN-018`](diagnostics.md#w-run-018), [`W-RUN-020`](diagnostics.md#w-run-020) |
| `runtime-directory` | [`Runtime directory`](#doctor-runtime-directory): [`E-IO-004`](diagnostics.md#e-io-004) |
| `host-paths` | [`Host paths`](#doctor-host-paths): [`E-CFG-004`](diagnostics.md#e-cfg-004) |
| `programs` | [`Programs`](#doctor-programs): [`W-RUN-015`](diagnostics.md#w-run-015) |

An error that stops `mur doctor` before its tally (no project, an unreadable `murmur.yaml`, a `HOME`
that cannot hold `~/.murmur`) is printed on stderr as the text form prints it, and the document is
`refused`, `exit_code: 1`, with that error as its one finding: its code, block `project` (`roster`
in a formation directory), `subject: null`, the error's message, and its hint as `fix` (`""` when
it has none).

```bash
mur doctor --json 2>/dev/null | jq -r .verdict
```

With `--programs`, a `programs` object follows `findings`; without it there is no `programs` key.

```json
  "programs": {
    "containment": "scoped",
    "mechanism": "landlock+seccomp",
    "path": "/usr/local/bin:/usr/bin:/bin",
    "probed": [
      {
        "program": "unshare",
        "status": "refused",
        "in_shell_allow": true,
        "resolved": "/usr/bin/unshare",
        "probe": ["unshare", "--user", "--map-root-user", "true"],
        "exit_code": 1,
        "cause": "namespaces-refused",
        "reason": "the capsule's seccomp filter refuses unshare, setns, mount, pivot_root and chroot at every contained floor; unshare exited 1",
        "grant": "no manifest grant lifts this; only an unconfined launch does (mur run --unconfined, or containment: unconfined in ~/.murmur/config.yaml)",
        "note": null,
        "detail": "unshare: unshare failed: Operation not permitted"
      }
    ]
  }
```

| Key | Type | Meaning |
|---|---|---|
| `programs.containment` | string | The class the probes ran under: `unconfined`, `advisory`, `scoped` or `sealed` |
| `programs.mechanism` | string | The tier's mechanism: `mountns+pivot_root+landlock+seccomp`, `landlock+seccomp`, `seccomp-only`, `none` or `unconfined` |
| `programs.path` | string | The `PATH` every probe resolved its program on: a `mur run` shell command's |
| `programs.probed[].program` | string | The program's name |
| `programs.probed[].status` | string | `runs` or `refused` |
| `programs.probed[].in_shell_allow` | boolean | Whether `capabilities.shell.allow` names it |
| `programs.probed[].resolved` | string or `null` | The first match on `path`, as found there (a link is not followed); `null` when there is none |
| `programs.probed[].probe` | array of strings | The deciding step's argv |
| `programs.probed[].exit_code` | integer or `null` | The deciding step's exit code; `null` when it was not started, did not start, or was killed |
| `programs.probed[].cause` | string or `null` | One of the [causes](#doctor-programs-causes); `null` when `runs` |
| `programs.probed[].reason` | string or `null` | Why it cannot run; `null` when `runs` |
| `programs.probed[].grant` | string or `null` | What lifts the refusal; `null` when `runs`, `failed` or `timed-out` |
| `programs.probed[].note` | string or `null` | A fact that is not a refusal, such as the hosts `curl` can reach |
| `programs.probed[].detail` | string | The deciding step's last three stderr lines, trimmed and joined by newlines; `""` when it printed none |

```bash
mur doctor --json --programs 2>/dev/null \
  | jq '.programs.probed[] | select(.status=="refused") | {program, cause, grant}'
```

A project's doctor that reaches its tally adds a `cgroup_host` object after `programs`: the
[`Cgroup scope`](#doctor-cgroup-scope) block's host lines. A formation directory and an early
refused document have no `cgroup_host` key.

```json
  "cgroup_host": {
    "setup": "login-session",
    "cgroup": "/user.slice/user-1000.slice/session-3.scope",
    "unit": "session-3.scope",
    "euid": 1000,
    "scope_source": "user-manager",
    "ready": false,
    "burst_route": null,
    "delegated_parent": {
      "path": "/sys/fs/cgroup/user.slice/user-1000.slice",
      "owner": 0,
      "subtree_control": ["memory", "pids"],
      "adopts": false,
      "reason": "parent not owned by this uid",
      "systemd_answer": null,
      "stale_cgroups": []
    },
    "delegated_scope": {
      "path": "/sys/fs/cgroup/user.slice/user-1000.slice/session-3.scope",
      "owner": 1000,
      "adopts": false,
      "reason": "mur's cgroup is not in this user's systemd user manager",
      "hint": null,
      "systemd_answer": null
    },
    "user_scope": {
      "unit": null,
      "cgroup": null,
      "leaf": null,
      "adopts": false,
      "reason": null,
      "systemd_answer": null,
      "setup": null,
      "remove": null
    },
    "own_controllers": ["memory", "pids"],
    "session_bus": true,
    "user_manager": {
      "cgroup": "/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service",
      "controllers": ["memory", "pids"]
    },
    "missing": ["cpu"],
    "cause": "this host's systemd user manager (user@1000.service) delegates only memory, pids to the scopes it creates, and a launch needs memory, pids, cpu",
    "fix": "give the systemd user manager memory, pids, cpu and io to delegate (see https://docs.murmur.nexus/reference/resource-limits/#platform-behavior), then restart it — …",
    "open_files": { "soft": 1024, "hard": 1048576 }
  }
```

| Key | Type | Meaning |
|---|---|---|
| `cgroup_host.setup` | string | `user-manager`, `login-session`, `system-unit`, `other`, `no-cgroup-v2` or `not-linux` — the `host setup:` line's setup |
| `cgroup_host.cgroup` | string or `null` | `mur`'s cgroup path from `/proc/self/cgroup`; `null` with no cgroup v2 hierarchy and off Linux |
| `cgroup_host.unit` | string or `null` | The unit the setup names: `user@<n>.service`, `session-<x>.scope` or the system unit; `null` for `other`, `no-cgroup-v2` and `not-linux` |
| `cgroup_host.euid` | integer or `null` | `mur`'s effective uid; `null` off Linux |
| `cgroup_host.scope_source` | string | `delegated-parent`, `delegated-scope`, `user-scope`, `user-manager`, `own-cgroup` or `none` — the `host setup:` line's `<how>` |
| `cgroup_host.ready` | boolean | Whether a launch gets its scope from `scope_source`. `true` off Linux |
| `cgroup_host.burst_route` | string or `null` | `delegated-parent`, `per-launch-scope`, `user-scope` or `user-manager` — the [`bursts:`](#doctor-cgroup-scope) line's route; `null` when a launch here gets no scope, for `own-cgroup`, and off Linux |
| `cgroup_host.delegated_parent` | object or `null` | The delegated parent check; `null` off Linux |
| `cgroup_host.delegated_parent.path` | string or `null` | The parent cgroup's path under the cgroup2 mount; `null` when `mur`'s cgroup has no parent |
| `cgroup_host.delegated_parent.owner` | integer or `null` | The uid owning the parent; `null` when there is no parent or it cannot be read |
| `cgroup_host.delegated_parent.subtree_control` | array of strings | The parent's `cgroup.subtree_control` |
| `cgroup_host.delegated_parent.adopts` | boolean | Whether a launch adopts the parent |
| `cgroup_host.delegated_parent.reason` | string or `null` | Why not: the `delegated parent: not adopted` reason; `null` when `adopts` |
| `cgroup_host.delegated_parent.systemd_answer` | object or `null` | What the systemd user manager answered about the parent, as below; `null` when it was not asked: the owner passed check 6, an earlier check failed, or the parent is not strictly below `user@<uid>.service` or is named `murmur-*` |
| `cgroup_host.delegated_parent.stale_cgroups` | array of strings | Every `murmur-<pid>-p` directly under the parent whose process is gone, as absolute paths, sorted: what [`mur cgroup sweep`](#mur-cgroup-sweep) removes. `[]` when there are none or the parent cannot be read |
| `cgroup_host.delegated_scope` | object or `null` | The [delegated scope](resource-limits.md#delegated-scope) check of `mur`'s own cgroup; `null` off Linux, with no cgroup v2 hierarchy, and when the parent is adopted |
| `cgroup_host.delegated_scope.path` | string or `null` | `mur`'s cgroup path under the cgroup2 mount |
| `cgroup_host.delegated_scope.owner` | integer or `null` | The uid owning it; `null` when it cannot be read |
| `cgroup_host.delegated_scope.adopts` | boolean | Whether a launch adopts it |
| `cgroup_host.delegated_scope.reason` | string or `null` | Why not: the first check S1–S6 that fails; `null` when `adopts` |
| `cgroup_host.delegated_scope.hint` | string or `null` | The `systemd-run` hint when [it applies](resource-limits.md#delegated-scope-hint); `null` otherwise |
| `cgroup_host.delegated_scope.systemd_answer` | object or `null` | What the systemd user manager answered about `mur`'s cgroup, as below; `null` when it was not asked: S1, S2 or S3 failed |
| `….systemd_answer.unit` | string or `null` | The unit of the cgroup's name the user manager has loaded; `null` when it has none or did not answer |
| `….systemd_answer.delegate` | boolean or `null` | The unit's `Delegate`; `null` when there is no unit or it cannot be read |
| `….systemd_answer.delegate_controllers` | array of strings | The unit's `DelegateControllers`; `[]` when there is no unit or it cannot be read |
| `….systemd_answer.confirms` | boolean | Whether the answer confirms a unit of this uid's user manager with `Delegate=yes` and every controller the capsule needs |
| `….systemd_answer.failed` | string or `null` | The [question](resource-limits.md#delegated-scope-questions) the answer fails; `null` when `confirms` |
| `cgroup_host.user_scope` | object or `null` | The [persistent user scope](resource-limits.md#persistent-user-scope) check of the unit `cgroup.user_scope` names; `null` off Linux and with no cgroup v2 hierarchy |
| `cgroup_host.user_scope.unit` | string or `null` | The configured unit; `null` when `cgroup.user_scope` is not set, and then every key below is `null` or `false` |
| `cgroup_host.user_scope.cgroup` | string or `null` | The unit's cgroup under the cgroup2 mount; `null` when the user manager named none |
| `cgroup_host.user_scope.leaf` | string or `null` | `<cgroup>/launches`, the leaf a launch is attached to; `null` when `cgroup` is |
| `cgroup_host.user_scope.adopts` | boolean | Whether a launch is attached to the unit |
| `cgroup_host.user_scope.reason` | string or `null` | Why not: the first check U1–U12 that fails, or `not needed: a launch adopts the delegated parent` / `not needed: a launch adopts mur's own delegated scope`; `null` when `adopts` or not configured |
| `cgroup_host.user_scope.systemd_answer` | object or `null` | What the systemd user manager answered about the unit, with the keys above; `null` when it was not asked: U1 or U2 failed, or the delegated parent passed check 6 by its owner |
| `cgroup_host.user_scope.setup` | string or `null` | The commands that install the unit once, one per line; `null` when not configured, when U1 or U2 fails, and when `adopts` |
| `cgroup_host.user_scope.remove` | string or `null` | The command that removes it; `null` when not configured and when U1 or U2 fails |
| `cgroup_host.own_controllers` | array of strings | `mur`'s own `cgroup.controllers` |
| `cgroup_host.session_bus` | boolean | Whether a session bus is reachable, by the check in the `<how>` table of [Cgroup scope](#doctor-cgroup-scope) |
| `cgroup_host.user_manager` | object or `null` | The systemd user manager's cgroup; `null` when it does not exist |
| `cgroup_host.user_manager.cgroup` | string | Its path under the cgroup2 mount |
| `cgroup_host.user_manager.controllers` | array of strings | Its `cgroup.controllers`: what it can delegate to the scopes it creates |
| `cgroup_host.missing` | array of strings | The controllers `cause` names as missing, in the order memory, pids, cpu, io; empty when `ready` |
| `cgroup_host.cause` | string or `null` | The `cause:` line; `null` when `ready` |
| `cgroup_host.fix` | string or `null` | The `fix:` text, its command lines after newlines, each indented four spaces; `null` when `ready` |
| `cgroup_host.open_files.soft`, `.hard` | integer or `null` | The open-file limit; `null` for unlimited or unreadable |

```bash
mur doctor --json 2>/dev/null | jq -r '.cgroup_host.fix // "ready"'
```

A doctor run that prints the [`mur on PATH`](#doctor-mur-on-path) block, in a project or a
formation directory, adds a `mur_on_path` array last. Without the block, and in an early refused
document, there is no `mur_on_path` key.

```json
  "mur_on_path": [
    {
      "path": "/home/dev/.local/bin/mur",
      "version": "0.14.0",
      "first_on_path": true,
      "this_binary": false,
      "on_path": true
    },
    {
      "path": "/home/dev/.cargo/bin/mur",
      "version": "0.15.0",
      "first_on_path": false,
      "this_binary": true,
      "on_path": true
    }
  ]
```

| Key | Type | Meaning |
|---|---|---|
| `mur_on_path[].path` | string | The path as found on `PATH`; for the running binary when `PATH` does not hold it, its resolved path |
| `mur_on_path[].version` | string or `null` | The version its `--version` printed; `null` when it could not be read |
| `mur_on_path[].first_on_path` | boolean | Whether this is the `mur` typing `mur` runs |
| `mur_on_path[].this_binary` | boolean | Whether this is the binary running `mur doctor` |
| `mur_on_path[].on_path` | boolean | Whether `PATH` holds it. Only the running binary can be `false` |

### mur on PATH { #doctor-mur-on-path }

`mur doctor` looks for an executable file named `mur` in every `PATH` directory, in `PATH` order.
Two directories that resolve to one file list it once, at the first. It runs each file other than
itself with `--version`, stdin and stderr closed, and reads the version from the last word of the
first line printed. A `--version` that runs longer than 5 seconds is killed, with its process
group, and its version is unknown.

The block is printed after `Landlock`, and in a formation directory before `Roster`, when `PATH`
holds two or more `mur` files, or when the warning below fires:

```text
mur on PATH
  /home/dev/.local/bin/mur  0.14.0  (first on PATH: what `mur` runs)
  /home/dev/.cargo/bin/mur  0.15.0  (this binary)
```

| Mark | Meaning |
|---|---|
| ``first on PATH: what `mur` runs`` | The first `mur` on `PATH` |
| `this binary` | The binary running `mur doctor` |
| `not on PATH` | The running binary, listed last when `PATH` does not hold it |

An entry whose version could not be read shows `version unknown (<reason>)` in place of the
version.

| First `mur` on `PATH` | Result |
|---|---|
| Older, by semver precedence, than another `mur` listed | [`W-RUN-023`](diagnostics.md#w-run-023), naming the newest one listed |
| Not the running binary, and its version could not be read | `W-RUN-023`, naming the running binary |
| The same version as the newest, or newer | No warning |

A different file of the same version, such as a `cargo install`ed `mur` beside a build output's,
is listed and not warned about. With one `mur` on `PATH` that is the running binary, nothing is
printed. Outside a project and a formation directory doctor stops before its checks and prints no
block.

### Process harness { #doctor-process-harness }

For a capsule with `inference.transport: process`, `mur doctor` prints a `Process harness` block
after the model limits. It asks the same process driver, resolves the same binary and runs the same
probes, with the same environment, that `mur run` uses:

```text
Process harness (murmur/driver-claude-code@1.0.0, harness claude-code):
  ✓  binary   /home/me/.local/bin/claude (named by the process driver's describe())
  ✓  version  2.1.319 (Claude Code), tested
  ✓  login    logged in
```

| Line | Severity | Meaning |
|---|---|---|
| `✓  binary   <path> (named by <source>)` | — | The harness binary resolved, from `inference.command` or the driver's `describe()` |
| `✗  error[E-RUN-006]: …` | error | The binary does not resolve: [`E-RUN-006`](diagnostics.md#e-run-006). No version or login line follows |
| `✗  error[E-RUN-032]: …` | error | The driver cannot be loaded or describes itself unusably: [`E-RUN-032`](diagnostics.md#e-run-032). Printed under the heading `Process harness (<driver>@<version>):` |
| `✗  error[E-CAP-019]: …` | error | A variable the driver requires is not in `capabilities.env.allow`: [`E-CAP-019`](diagnostics.md#e-cap-019) |
| `✗  error[E-CAP-021]: …` | error | The harness needs a path or host the manifest does not allow: [`E-CAP-021`](diagnostics.md#e-cap-021), naming every such need and the key that would allow it |
| `✓  version  <line>, tested` | — | The harness printed a version the driver was tested against |
| `⚠  warning[W-RUN-002]: …` | warning | The version is untested or could not be read, in the words `mur run` prints: [`W-RUN-002`](diagnostics.md#w-run-002) |
| `✓  login    logged in` | — | The driver reads the harness's login answer as logged in |
| `✗  error[E-RUN-064]: <harness> is not logged in for this user: <reason>` | error | The driver reads it as logged out: [`E-RUN-064`](diagnostics.md#e-run-064) |
| `⚠  warning[W-RUN-013]: login not checked — <reason>` | warning | The driver has no way to ask without a turn, the login command did not answer, or the driver could not read its answer: [`W-RUN-013`](diagnostics.md#w-run-013) |

The `<reason>` is the process driver's own, cut to its first line and 200 characters. What the
harness's login command printed is never shown: it can carry account details.

The login command is the driver's [`login-check`](wit-interfaces.md#process-login), run as the
version check is run: the resolved binary, the host values of the `capabilities.env.allow` names
plus the host's `USER` and `LOGNAME`, empty stdin, and a 10-second bound.

When `mur doctor` has no installed driver it can load, the block is one line and adds no finding:

| Line | When |
|---|---|
| `Process harness: not checked, driver <name> did not pass the checklist` | The driver is missing, its `murmur.lock` entry does not match, or it is built against a `murmur:driver` version this `mur` does not serve. The checklist line above it is the counted error |

### Memory bound { #doctor-memory-bound }

The `Memory bound` block shows `capabilities.resources.cgroup_memory_bytes`, the aggregate memory
bound on the capsule's subprocess tree, as the cgroup scope files a launch on this host
writes:

```text
Memory bound
  cgroup_memory_bytes: 268435456
  memory.max 268435456
  memory.swap.max 0
```

| Line | Meaning |
|---|---|
| `cgroup_memory_bytes: <bytes>` | The declared value, or the default `4294967296` |
| `memory.max <bytes>` | The scope's memory ceiling: the same value |
| `memory.swap.max 0` | The scope's swap ceiling. Swap is bounded at zero, so a tree over `memory.max` is OOM-killed rather than pushed out to swap |
| `memory.swap.max: swap is not bounded on this host — …` | This kernel exposes no `memory.swap.max` — swap support compiled out, or swap accounting off at boot — so `memory.max` bounds resident memory only. The line ends saying whether `/proc/swaps` lists an active swap area |
| `memory.swap.max 0 where this kernel exposes it — …` | No cgroup this process can see has the memory controller, so whether the kernel exposes the file is unknown. The line ends saying whether swap is active |
| `not applied on this host: cgroup bounds are Linux-only, …` | Off Linux, in place of the `memory.max` and `memory.swap.max` lines |

A scope is created only for a capsule that can start a subprocess.

### Lock integrity

Each artifact resolved from a store is also checked against `murmur.lock` when one is present — see
[Lock integrity](../concepts/registry.md#lock-integrity). A disagreement produces one of three
failure lines:

- `✗ name@version   — murmur.lock missing artifact entry for 'name'` — the lock exists but has no entry for this artifact
- `✗ name@version   — murmur.lock version mismatch for 'name': manifest requested X, lock pinned Y` — the lock pins a different version than `murmur.yaml` declares; `mur install` moves the entry to the declared version
- `✗ name@version   — artifact integrity check failed for name@version` (with `expected sha256 (murmur.lock):` / `actual sha256 (on disk):` detail lines) — the installed bytes don't hash to the lock's recorded sha256

A pin a capsule wrote through `manage.pull()` ([`origin: runtime`](workdir.md#lock-origin)) adds
one of three lines:

| Line | Meaning | Effect |
|---|---|---|
| `⚠ name@version   — pulled at runtime by session <session>` | A declared tool or skill whose pin a capsule pulled. `mur run` stages it, [marked untrusted](../concepts/access-control.md#artifact-origin) | Warning [`W-REG-004`](diagnostics.md#w-reg-004): `Fix: mur install name@version`. Exit code unchanged |
| `✗ name@version   — murmur.lock pins 'name' from a runtime pull by session <session>; murmur.yaml declares it with <declared>` | `<declared>` is `runtime: hook`, `runtime: driver`, `gateway:` or `inference.system_prompt_artifact`. `mur run` refuses it with [`E-RUN-043`](diagnostics.md#e-run-043) | Failure: `Fix: mur install name@version`. Exit `1` |
| `· name@version   pulled at runtime by session <session> — not declared in murmur.yaml, so mur run does not stage it` | A pulled entry `murmur.yaml` does not declare, printed after the checklist | None |

An installed artifact that is neither `local/` nor a `source:` path shows its
[attestation](installing-artifacts.md#attestation) state after `installed`, verified offline from
the bundle the store keeps beside it. None changes the exit code:

| Line | Finding |
|---|---|
| `✓ name@version   installed · attested by <signer>` | None |
| `⚠ name@version   installed · attested by <signer>; murmur.lock recorded <other>` | Warning [`W-REG-006`](diagnostics.md#w-reg-006): `Fix: mur install name@version` |
| `⚠ name@version   installed · no attestation` | Warning [`W-REG-005`](diagnostics.md#w-reg-005) |
| `⚠ name@version   installed · attestation does not verify: <reason>` | Warning [`W-REG-005`](diagnostics.md#w-reg-005): `Fix: mur install name@version` |

A further line follows when the artifact's scope is outside
[`registry.scopes.allow`](config.md#allowed-scopes). It does not change the exit code either:

| Line | Finding |
|---|---|
| `⚠ name@version   scope '<scope>' is not in registry.scopes.allow: it launches from the store, and mur install refuses to fetch it` | Warning [`W-REG-007`](diagnostics.md#w-reg-007) |

When `MUR_SIGSTORE_TRUSTED_ROOT` replaces the built-in trusted root, the checklist names the file
it reads.

**Output — runtime-pulled pins:**

```text
Checking /path/to/murmur.yaml for linux-x86_64...
  ⚠  ana/demo-skill@0.1.0   — pulled at runtime by session ses_0190a1b2c3d4
  ✗  ana/demo-tool@0.1.0    — murmur.lock pins 'ana/demo-tool' from a runtime pull by session ses_0190a1b2c3d4; murmur.yaml declares it with gateway:
  ·  ana/other-tool@2.0.0   pulled at runtime by session ses_0190a1b2c3d4 — not declared in murmur.yaml, so mur run does not stage it

1 check passed, 1 error found, 1 warning.
First refusal: ana/demo-tool@0.1.0 — murmur.lock pins 'ana/demo-tool' from a runtime pull by session ses_0190a1b2c3d4; murmur.yaml declares it with gateway:

Fix: mur install ana/demo-tool@0.1.0
Fix: mur install ana/demo-skill@0.1.0
```

**Output — lock hash mismatch:**

```text
Checking /path/to/murmur.yaml for darwin-aarch64...
  ✗  ana/demo-skill@0.1.0   darwin-aarch64   — artifact integrity check failed for ana/demo-skill@0.1.0
        expected sha256 (murmur.lock): deadbeef
        actual sha256 (on disk):       0e29c7e8c291a2800a266a01c28300e24f2a640d4a21a085e4fd9aee01adfaef

0 checks passed, 1 error found.
First refusal: ana/demo-skill@0.1.0 — artifact integrity check failed for ana/demo-skill@0.1.0

Fix: ana/demo-skill: artifact on disk does not match murmur.lock — re-publish or delete the lock
```

### Cgroup scope { #doctor-cgroup-scope }

After the checklist, `mur doctor` prints a `Cgroup scope` block for every project: the
`cgroup scope:` line `mur run --explain-scope` prints, from creating and removing a child cgroup
the way a launch does — see [Whether the launch gets its cgroup scope](containment.md#cgroup-scope).

| Capsule | `cgroup scope:` reads `unavailable` | Otherwise |
|---|---|---|
| Declares `capabilities.shell.allow` or `capabilities.spawn.allow`, or has a WASM tool, driver or hook ([guest worker](../concepts/guest-workers.md)) | `refused:` line naming `E-RUN-012`, a `Fix:` line, no `All checks passed.`, exit status `1` | the line alone |
| Runs no subprocess | the line, then `this capsule runs no subprocess, so a launch creates no scope for it`; the exit code is unchanged | the same |

Between the `cgroup scope:` line and the `refused:` or `runs no subprocess` line, the block names
the host setup `mur` runs in and how a launch there gets its scope. These lines are read from
`/proc/self/cgroup`, the cgroup directories, the environment, the open-file limit and, for a
cgroup below `user@<uid>.service`, the systemd user manager's answers over the session bus:
read-only [questions](resource-limits.md#delegated-scope-questions) bounded at 2 s. Nothing is
written.

```text
Cgroup scope
  cgroup scope: unavailable — …
  host setup: cgroup /launcher — no delegated cgroup is reachable
  delegated parent: not adopted — parent does not enable memory,pids,cpu
  open files: 1024 (hard 1048576) — below 65536, too few to launch many capsules at once
  cause: the cgroup above mur's (/sys/fs/cgroup) is delegated to uid 0 but does not enable memory, pids, cpu for its children
  fix: enable the controllers for the children of /sys/fs/cgroup, with no process left directly in it (see https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):
      echo "+memory +pids +cpu +io" > /sys/fs/cgroup/cgroup.subtree_control
  refused: `mur run` refuses this capsule here with E-RUN-012, …
```

| Line | Printed | Reads |
|---|---|---|
| `host setup:` | always | `<setup> — <how>`, from the tables below |
| `delegated parent:` | always | `would be adopted — <parent path>`, followed by ` (the systemd user manager confirms <unit> has Delegate=yes)` when check 6 passed through its answer; or `not adopted — <reason>`: the first check of [Delegated parent](resource-limits.md#delegated-parent) that fails |
| `stale cgroups:` | when the parent holds a `murmur-<pid>-p` whose process is gone | `<n> under <parent path> left by launches that are gone (<names>) — mur cgroup sweep removes them`. `<names>` are the first five names, comma-separated, then ` and <m> more` when there are more. See [`mur cgroup sweep`](#mur-cgroup-sweep) |
| `delegated scope:` | when the parent is not adopted, and `mur`'s cgroup is below `user@<uid>.service` or [the hint](resource-limits.md#delegated-scope-hint) applies | `would be adopted — <path> (the systemd user manager confirms <unit> has Delegate=yes)`, or `not adopted — <reason>`: the first check of [Delegated scope](resource-limits.md#delegated-scope) that fails, followed by `; start mur with systemd-run --user --scope -p Delegate=yes <mur command> to have its scope adopted` when the hint applies |
| `user scope:` | when `cgroup.user_scope` is set, and on the systemd user manager route when it is not | One of the forms in the `user scope:` table below |
| `bursts:` | when a launch here gets its scope from a delegated parent, the persistent user scope, `mur`'s own delegated scope or the systemd user manager | Whether that route suits a burst of launches, from the `bursts:` table below; for the two that do not, the `systemd-run` line that starts a launcher in one delegated user scope follows, indented four spaces. See [Routes for a user without root](../how-to/prepare-a-server-for-many-capsules.md#burst-routes) |
| `open files:` | always | `<soft> (hard <hard>)` of the open-file limit; `unlimited` for no limit. A finite soft limit below 65,536 adds ` — below 65536, too few to launch many capsules at once` and the warning [`W-RUN-016`](diagnostics.md#w-run-016) |
| `cause:` | when a launch here gets no scope | Why, as found on this host; the same text `E-RUN-012` prints after `this host:` |
| `fix:` | when a launch here gets no scope | The fix for that cause: a sentence, then each command on its own line. `mur doctor` prints it and runs nothing |

| `<how>` starts with | `bursts:` line |
|---|---|
| `a launch adopts the delegated parent` | `bursts: suited — every launch started here builds under the delegated parent, with no request to the systemd user manager` |
| `a launch adopts mur's own delegated scope` | `bursts: not suited — this mur runs alone in a delegated user scope, one scope per launch, and a burst of such scopes fails in systemd-run itself; for bursts, start the launcher once in one delegated user scope:`, then the command line, and the warning [`W-RUN-018`](diagnostics.md#w-run-018) |
| `a launch is attached to the persistent user scope` | `bursts: suited — every launch is attached to <unit> by one request to the systemd user manager, with no scope of its own` |
| `a launch asks the systemd user manager for a scope` | `bursts: slower — every launch asks the systemd user manager for a scope of its own; for bursts, start the launcher once in one delegated user scope, so every launch adopts it as its delegated parent:`, then the command line |

| `cgroup.user_scope` | `user scope:` lines |
|---|---|
| Not set, `<how>` the systemd user manager | `user scope: not configured — set cgroup.user_scope in ~/.murmur/config.yaml to a unit installed once, and every launch is attached to it instead of asking for a scope of its own — see …` |
| Not set, any other `<how>` | No line |
| Set, and a launch is attached to it | `user scope: <unit> is used — a launch is attached to <leaf> (the systemd user manager confirms <unit> has Delegate=yes)`, then `    remove it with: <command>` |
| Set, and the delegated parent or `mur`'s own delegated scope is adopted first | `user scope: <unit> is not needed — a launch adopts the delegated parent` (or `mur's own delegated scope`) |
| Set, and a check fails | `user scope: <unit> is not used — <reason>; a launch asks the systemd user manager for a scope of its own`, then `    install it once with:` and the setup commands indented eight spaces, then `    remove it with: <command>`, and the warning [`W-RUN-020`](diagnostics.md#w-run-020). A name that fails U1 or U2 prints neither command |

`<reason>` is the first check of [Persistent user scope](resource-limits.md#persistent-user-scope)
that fails. The setup and removal follow the unit's type, with `<controllers>` as below:

| Unit | Setup | Removal |
|---|---|---|
| `<name>.service` | A user unit file written to `~/.config/systemd/user/<name>.service` with `Delegate=yes`, `TasksMax=infinity` and an `ExecStart` that moves its `sleep` into `holder`, creates `launches` and enables `<controllers>`, then `systemctl --user daemon-reload && systemctl --user enable --now <name>.service`. It comes back after a reboot | `systemctl --user disable --now <name>.service`, the unit file removed, `systemctl --user daemon-reload` |
| `<name>.scope` | One `systemd-run --user --scope --unit=<name>.scope -p Delegate=yes -p TasksMax=infinity sh -c '…' > /dev/null 2>&1 &` line doing the same. It lasts until the reboot | `systemctl --user stop <name>.scope` |

The command line:

```text
systemd-run --user --scope -p Delegate=yes sh -c 'U=<mount>$(cut -d: -f3 /proc/self/cgroup); mkdir -p "$U/launcher" && echo $$ > "$U/launcher/cgroup.procs" && echo "<controllers>" > "$U/cgroup.subtree_control" && exec "$@"' sh <launcher command>
```

| Placeholder | Printed as |
|---|---|
| `<mount>` | The cgroup2 mount, `/sys/fs/cgroup` on a stock host |
| `<controllers>` | Each of memory, pids, cpu and io that the systemd user manager's `cgroup.controllers` lists (`mur`'s own cgroup's when the user manager's cgroup is not found), with a `+`, in that order: `+memory +pids +cpu +io` when the user manager delegates io, `+memory +pids +cpu` when it does not, as Ubuntu 24.04's stock `user@.service` (`Delegate=pids memory cpu`) does. A `cgroup.subtree_control` write that names a controller the scope lacks enables none |
| `<launcher command>` | As is, for you to fill in |

| `<setup>` | `mur`'s cgroup |
|---|---|
| `systemd user manager (user@<n>.service)` | Has a `user@<n>.service` component |
| `login session (session-<x>.scope)` | `/user.slice/user-<n>.slice/session-<x>.scope` or below |
| `system unit (<name>)` | `/system.slice/<name>` or below |
| `cgroup <path>` | Any other path |
| `no cgroup v2 unified hierarchy` | `/proc/self/cgroup` has no `0::` line |

`<how>` is where a launch takes its scope from, the first that applies:

| `<how>` | When |
|---|---|
| `a launch adopts the delegated parent <path>` | The [delegated parent](resource-limits.md#delegated-parent) passes every check |
| `a launch adopts mur's own delegated scope <path>` | `mur`'s own cgroup passes every check of [Delegated scope](resource-limits.md#delegated-scope) |
| `a launch is attached to the persistent user scope <unit> (<leaf>)` | `cgroup.user_scope` names a unit that passes every check of [Persistent user scope](resource-limits.md#persistent-user-scope) |
| `a launch asks the systemd user manager for a scope; it delegates <controllers>` | A session bus is reachable, by the session bus table below, and the user manager's cgroup exists. A launch gets its scope when `<controllers>` include memory, pids and cpu |
| `a launch builds under mur's own cgroup, delegated to uid <uid>` | `mur`'s own cgroup is owned by its uid and lists memory, pids and cpu |
| `no delegated cgroup is reachable` | None of the above |

The session bus is reachable when, checked without connecting:

| `DBUS_SESSION_BUS_ADDRESS` | Reachable when |
|---|---|
| Set, not empty | One of its `;`-separated entries is a `unix:path=` whose socket exists, or uses any other transport (`unix:abstract=`, `tcp:` and the rest) |
| Set, empty | Never |
| Unset | `$XDG_RUNTIME_DIR/bus` exists; `/run/user/<uid>/bus` when `XDG_RUNTIME_DIR` is unset |

On a host where a launch gets its scope there is no `cause:` or `fix:` line. When the capsule needs
a scope and `cgroup scope:` reads `unavailable`, the `E-RUN-012` finding's `Fix:` is the fix the
`E-RUN-012` refusal carries as its `hint:`: the `fix:` text when the host lines show a cause, else
the fix for the setup:

| `<setup>` | `Fix:` when the host lines show no cause |
|---|---|
| `system unit (<name>)` | `Delegate=yes` on that unit: a drop-in for a named `.service` unit, a new `systemd-run -p Delegate=yes` unit for a transient `run-*` unit, with every `$` in its `sh -c` body doubled because `systemd-run` turns `$$` into `$` |
| `systemd user manager (user@<n>.service)` | ``the systemd user unit `mur` runs under needs `Delegate=yes` for memory, pids, cpu and io — see …`` |
| Any other | `` `mur` needs a cgroup delegated to its uid with memory, pids, cpu and io: `Delegate=yes` on the systemd unit it runs in, or a session bus to a systemd user manager that delegates them — see … `` |

Off Linux the block prints `host setup: not Linux — no cgroup scope is needed` in place of the
three lines.

### Runtime directory { #doctor-runtime-directory }

After the checklist, `mur doctor` prints the `Runtime directory`, `Records directory` and
`Temporary folder` blocks `mur run --explain-scope` prints, for the project's declared containment
and `<manifest-dir>/workdir` — see [Runtime directory](workdir.md#runtime-directory),
[Records directory](workdir.md#records-directory) and
[The session's temporary folder](containment.md#temp-folder-reporting). When `~/.murmur/sessions` lies inside that
workdir it also prints [`W-SEC-033`](diagnostics.md#w-sec-033) to stderr. Neither changes the exit
code.

### Host paths { #doctor-host-paths }

A `Host paths` block follows: each [`host_paths:`](config.md#host-paths) entry in
`~/.murmur/config.yaml`, the folder it resolves to, its access, and what this host's tier does with
it for the project's declared containment, or `<none>`. An entry reaching a credential location
prints [`W-SEC-034`](diagnostics.md#w-sec-034) to stderr. An entry `mur run` would refuse prints
`error[E-CFG-004]` naming it on stderr, and `mur doctor` exits `1` — see
[Refusals and the exit code](#doctor-refusals).

### Programs { #doctor-programs }

With `--programs`, a `Programs` section closes the report: each program started inside the
sandbox a `mur run` shell command of this project would get on this host — the same containment
class, tier, Landlock grants, seccomp filter, network namespace, cgroup scope, environment, `PATH`,
home and temporary folders — in a scratch work folder under `~/.murmur/probes/`. Each probe runs
with the program added to `capabilities.shell.allow`, so the grant it reports is complete. The
section only reports: nothing is granted, and the project, its `workdir/` and `murmur.yaml` are not
written. The scratch folder, its runtime directory and cgroup scope are removed when probing ends.
In a formation directory it prints `Programs: not probed — run mur doctor --programs in a member's
project`.

| Program | Probe | Timeout |
|---|---|---|
| `sh` | `sh -c :` | 30 s |
| `bash`, `git`, `curl`, `wget`, `npm`, `make`, `rustc`, `jq`, `rg` | `<program> --version` | 30 s |
| `python3` | `python3 -c pass` | 30 s |
| `node` | `node -e 0` | 30 s |
| `cc` | `cc hello.c -o hello` on a generated `hello.c` | 120 s |
| `cargo` | `cargo --version`, then `cargo build --offline --quiet` of a generated dependency-free crate, its target in the scratch folder | 30 s, 180 s |
| `go` | `go version` | 30 s |
| `unshare` | `unshare --user --map-root-user true` | 30 s |
| `sudo` | `sudo -n true` | 30 s |
| Any other name | `<name> --version` | 30 s |

With no names the default list is the table's programs in this order: `sh`, `bash`, `git`, `curl`,
`wget`, `python3`, `node`, `npm`, `make`, `cc`, `cargo`, `rustc`, `go`, `jq`, `rg`, `unshare`,
`sudo`, then each `capabilities.shell.allow` entry not already listed. Each program is probed once.
A program whose step exits 0 runs; the first step that does not exit 0 decides.

```text
Programs (probed inside the sandbox: scoped, landlock+seccomp)
  PATH: /usr/local/bin:/usr/bin:/bin:/home/u/.cargo/bin
  ✓  bash      runs · /usr/bin/bash
  ✗  curl      refused (not-in-shell-allow) · /usr/bin/curl
        Probe: curl --version → exit 0
        Reason: curl runs only once capabilities.shell.allow names it
        Grant: add curl to capabilities.shell.allow
        Note: reaches only hosts in capabilities.network.allow (none declared)
```

| Line | Meaning |
|---|---|
| `Programs (probed inside the sandbox: <class>, <mechanism>)` | The class and tier the probes ran under. Under the unconfined stance it reads `Programs (ran unconfined: no Landlock, seccomp or namespaces restricted them)`; on a host with no kernel containment, `Programs (probed with POSIX resource limits only: no sandbox on this host restricts which programs start)` |
| `PATH: …` | The `PATH` every probe resolved its program on |
| `✓  <program>   runs · <path>` | It runs as the manifest stands, from `<path>` |
| `✗  <program>   refused (<cause>) · <path>` | It cannot run; `<cause>` is one of the [causes](#doctor-programs-causes). `not on PATH` replaces `<path>` when nothing matched |
| `Probe: <argv> → exit <n>` | The deciding step and its exit code (`no exit code` when it did not start or was killed) |
| `Reason:`, `Grant:` | Why it cannot run, and what lifts it. No `Grant:` for `failed` and `timed-out` |
| `Output:` | The deciding step's last stderr lines, up to three |
| `Note:` | A fact that is not a refusal: for `curl`, `wget` and `git`, the hosts `capabilities.network.allow` lets them reach |

A refused program the manifest grants in `capabilities.shell.allow` prints
`[mur doctor] warning[W-RUN-015]: …` on stderr and is a counted warning,
[`W-RUN-015`](diagnostics.md#w-run-015), with the grant as its `Fix:` line. No probe changes the
passed-check count or the exit code.

#### Causes { #doctor-programs-causes }

| `cause` | Means | Grant |
|---|---|---|
| `not-installed` | Not found on the capsule's `PATH`; nothing was started | Install it so it is on `mur run`'s `PATH` |
| `not-in-shell-allow` | It runs once added to `capabilities.shell.allow` | Add it to `capabilities.shell.allow` |
| `snap-wrapper` | It resolves to the snap launcher (`/snap/bin/<p>` → `/usr/bin/snap`), which cannot start a snap inside the capsule | Put the folder of the first non-snap copy later on `PATH` ahead of `/snap/bin`, or install the distribution's package |
| `namespaces-refused` | It needs `unshare`, `setns`, `mount`, `pivot_root` or `chroot`, which the capsule's seccomp filter refuses at every contained floor | None in the manifest; only an unconfined launch (`mur run --unconfined`, or `containment: unconfined` in `~/.murmur/config.yaml`) |
| `no-new-privileges` | It gains privilege through a setuid bit (`sudo`, `su`), which `no_new_privs` refuses | None in the manifest; only an unconfined launch |
| `host-path-needed` | A rustup proxy (`cargo`, `rustc` under `~/.cargo/bin`) whose `RUSTUP_HOME` or `CARGO_HOME` no [`host_paths`](config.md#host-paths) entry lends | The `host_paths` entries (`{path: <dir>, access: read}`), and `mur run` started with both variables set |
| `interpreter-runtime-needed` | A file it or a program it runs needs lies outside every grant: a rustup toolchain under a lent `RUSTUP_HOME` (a host path is never executable), a library (`error while loading shared libraries: <lib>`), or a host file a compile step names by path (gcc's `cannot execute '/usr/libexec/gcc/…/cc1'`, `/usr/include/stdc-predef.h: Permission denied`) | [`capabilities.shell.interpreter_runtime`](manifest.md#field-capabilities) naming the folder that holds it |
| `interpreter-not-allowed` | A `#!` script whose interpreter chain (`env` → `node`) is not all in `capabilities.shell.allow` | Add the missing interpreters to `capabilities.shell.allow` |
| `helper-not-allowed` | A compile or link step could not run a helper on `PATH` that `capabilities.shell.allow` does not name (``linker `cc` not found``, `cannot execute 'as'`, `ld` behind `collect2`) | Add the helper to `capabilities.shell.allow`; on `sealed`, the [`W-SEC-012`](diagnostics.md#w-sec-012) path |
| `no-sandbox` | The sandbox could not be prepared (`E-CAP-005`, `E-RUN-012`, a failed enforcement setup); nothing was started, and every program reports it | The refusal's hint |
| `timed-out` | A step outran its timeout and was killed | — |
| `failed` | Anything else; `Reason:` is `exited <n>` | — |

Each grant that edits the manifest also says to add the program to `capabilities.shell.allow`
when the manifest does not name it, and no grant names a program the manifest already grants.
Follow a grant and probe again to get the next missing piece: a C compiler or a cargo build
typically needs several in turn. Under the unconfined stance no cause puts a failure down to a
sandbox: a failure there is `failed`. [What a contained capsule cannot do](capsule-limits.md#doctor-causes)
maps each cause to the limit behind it.

### Murmur home { #doctor-murmur-home }

Once the manifest loads, `mur doctor` prints a `Murmur home` block: the mode of `~/.murmur` and of
each entry in it, whatever the project declares. The known entries are always listed, present or not, followed by any other name in
the directory.

```text
Murmur home (/home/alice/.murmur)
  .: 0755  the murmur home, expected owner-only
  config.yaml: 0644  provider credentials, expected owner-only
  deploy_keys: 0700  SSH private keys, expected owner-only
    wider than 0600: deploy_keys/dep_x/id_ed25519 is 0644
  deploy_staging: absent  deployment staging copies, expected owner-only
  deployments.json: 0600  deployment records, expected owner-only
  spend: 0700  the machine spend ledger, expected owner-only
  conversations: 0700  conversation records, expected owner-only
  running: absent  running-capsule records, expected owner-only
  state: 0700  capsule state stores, expected owner-only
  artifacts: 0755  installed artifacts
  compiled: 0700  compiled WASM cache, safe to delete, expected owner-only
  host_facts: 0700  facts about allowlisted host binaries, safe to delete, expected owner-only
  bin: absent  cached mur binaries
  formations: 0700  formation members' working directories, each kept until its formation has ended and the entry member's trace.retain expires it, expected owner-only
  records: 0700  every session's trace, logs, eval scores and delegation outcome, each kept after its session ends, until its capsule's trace.retain expires it, expected owner-only
    empty directories: 3 hold no session and no file — mur trace sweep removes them
  build-cache: 0700  imported Cargo build caches, expected owner-only
  nexus-config.json: 0644  something not recognised by this build
```

| Line | Meaning |
|---|---|
| `<name>: <mode>` | The entry's permission bits. `.` is `~/.murmur` itself |
| `<name>: absent` | Nothing exists at that name |
| `<name>: unreadable (<error>)` | The entry exists and its metadata could not be read |
| `each kept until …`, `each kept after …` | How long `mur` keeps what the entry holds. Only `formations` and `records` have one: see [Removing formation directories](roster.md#formation-retention) and [Retention](manifest.md#retention) |
| `safe to delete` | Deleting the entry loses nothing, because `mur` writes it again when it needs it. Only `compiled` and `host_facts` are |
| `expected owner-only` | The entry is held at the mode in [`~/.murmur` modes](config.md#murmur-home-permissions), and so is everything beneath it. Under `formations`, only the `<frm_id>/` and `<member>/` levels are held: what a member's sessions write inside its owner-only member directory is not reported |
| `wider than <mode>: <path> is <mode>` | A directory beneath an owner-only entry wider than `0700`, or a file wider than `0600`. At most 20 are listed per entry, then `and N more wider than expected` |
| `empty directories: <n> hold no session and no file — mur trace sweep removes them` | Under `records`, when it holds any: the number of directories [`mur trace sweep`](#mur-trace-sweep) would remove. Not printed when there are none |

Each owner-only entry wider than expected, and each path listed beneath one, also prints
[`W-SEC-028`](diagnostics.md#w-sec-028) on stderr. The block changes no mode and does not affect the
exit code. When `HOME` cannot be resolved,
the block is one `not reported` line.

### Roster { #doctor-roster }

When a [`roster.yaml`](roster.md) sits beside the project's `murmur.yaml`, `mur doctor` admits it
and prints a `Roster` block ahead of the checklist. It resolves every installed member from the
project store and then the global store, checking each one against `murmur.lock`, and reads every
[source member](roster.md#source-members)'s folder, as described in
[Admission order](roster.md#admission). Nothing is launched and no file is written. Without a
`roster.yaml` there is no block.

When the [project root](installing-artifacts.md#local-artifact-cache) is a formation directory,
one holding `roster.yaml` and no `murmur.yaml`, the `Roster` block is the whole check of that
directory, from inside it or from any directory below it. It admits the roster exactly as `mur run --roster <dir>` does, from the
directory's own `.murmur/artifacts` store, then the global store, and against the directory's
`murmur.lock`:

1. One line, `No murmur.yaml in <dir>: checking its roster.yaml. Run mur doctor in a member's source directory to check that member's artifacts.`, then a blank line.
2. The [`mur on PATH`](#doctor-mur-on-path) block, when it applies.
3. The `Roster` block.
4. The tally:

    | Roster | Tally | Exit code |
    |---|---|---:|
    | Admitted, no warning | `All checks passed.` | `0` |
    | Admitted, with warnings | `0 checks passed, 0 errors found, N warning(s).`, a blank line, and one `Fix: <remedy>` per warning | `0` |
    | Refused | `0 checks passed, 1 error found.`, `First refusal: error[<CODE>]: <message>`, a blank line, and `Fix: <hint>` | `1` |

No member's artifacts, environment requirements, door or host checks are reported, and `--bind`
changes nothing.

| Line | Meaning |
|---|---|
| `file: <path>` | The roster admitted |
| `<name>   <capsule>@<version>   [entry]   <serves peers\|refuses peers>   <authenticated door\|public door>` | One line per member, in roster order. A source member's `<capsule>@<version>` is followed by `from <source>`. `entry` marks the entry member. The last two columns read the member's [`exports.peer_tasks.accept`](manifest.md#field-exports-peer-tasks) and [`network.authentication`](manifest.md#field-network-authentication) |
| `runs: model <m> (<source>), effort <e> (<source>), thinking <t> (<source>)` | Under a member whose roster entry sets `model`, `effort` or `thinking`: what it will run, each value marked `(roster)` or `(manifest)`, `unset` for a value neither writes, and `harness default` for a `transport: process` member with no model. See [A member's model, effort and thinking](roster.md#member-inference) |
| `reachability: none` | No member may call another |
| `reachability: a → b, …` | The edges the rules declare, ordered by the members' order in the roster |
| `reachability (all): a → b, …` | The edges `reachability: all` expands to |
| `warning[W-ROS-001]: …` | More members may call this member than its `lifecycle` holds at once. One line per such member, in roster order, each counted as a warning with a `Fix:` entry. See [`W-ROS-001`](diagnostics.md#w-ros-001) |
| `✗  <message>` | The roster is refused. The member lines are not printed |

A refused roster is an error: its code goes to stderr with a hint, the hint is added as a `Fix:`
entry, and the exit code is `1`. The codes are [`E-ROS-001`](diagnostics.md#e-ros-001) to
[`E-ROS-009`](diagnostics.md#e-ros-009), and [`E-REG-005`](diagnostics.md#index) for a member
`murmur.lock` pins at another version or hash.

**Output — an admitted roster:**

```text
Roster
  file: /path/to/roster.yaml
  planner    local/planner@0.3.0    entry   serves peers    authenticated door
  coder      local/coder@1.2.0              serves peers    authenticated door
  reviewer   local/reviewer@0.9.0           serves peers    authenticated door
  reachability: planner → coder, planner → reviewer, reviewer → coder
  warning[W-ROS-001]: roster.yaml lets 2 members call 'coder' (planner, reviewer), but it holds 1 task at once — lifecycle.task_acceptance: single — so a call that arrives while it is busy waits and is offered again, and is rejected only if it stays busy until the call's deadline; lifecycle.task_acceptance: queue with lifecycle.queue_depth: 1 would hold them all (https://docs.murmur.nexus/reference/diagnostics/#w-ros-001)
```

**Output — a refused roster:**

```text
Roster
  file: /path/to/roster.yaml
  ✗  roster.yaml: member 'coder' declares no `network.authentication`, and this roster declares peer traffic, so every member's door must require authentication

Checking /path/to/murmur.yaml for linux-x86_64...

0 checks passed, 1 error found.
First refusal: error[E-ROS-006]: roster.yaml: member 'coder' declares no `network.authentication`, and this roster declares peer traffic, so every member's door must require authentication

Fix: declare `network.authentication` in the murmur.yaml of the capsule 'coder' runs and rebuild it, or remove the peer traffic from roster.yaml. A capsule that declares network.authentication cannot also declare capabilities.spawn.allow (E-MAN-003)
```

### WIT level { #doctor-interface-versions }

Just before the checklist, `mur doctor` prints the [WIT level](wit-levels.md) this `mur` serves
and its package table, then every artifact installed in the project store
(`.murmur/artifacts/`) and the global store (`~/.murmur/artifacts/`), declared or not, with its
built-at level and whether it fits the served level. The block is always printed.

An artifact fits when every `murmur:` interface it names, exported or imported, is at exactly the
version the served level lists for its package. `wasi:` interfaces and other namespaces are not
compared. `mur run` refuses a driver that does not fit at launch, and a tool or hook that does not
fit fails when it is first called.

The interfaces come from the store's record of the artifact, written from its own bytes every time
it is installed or published; when the record carries none, they are read from the installed
payload. The check never writes to either store.

**Output:**

```text
WIT level
  this mur serves WIT level 5:
    PACKAGE                  VERSION
    murmur:artifact-manager  0.1.0
    murmur:capsule           0.1.0
    ...
    murmur:tool-registry     0.2.0

  installed:
    local/built-tool@0.1.0   global    built at 5                fits level 5
    local/notes@0.1.0        global    built at 3 (derived)      fits level 5
    local/stale-hook@0.3.0   global    built at none (derived)   does not fit level 5
  ⚠  local/stale-hook@0.3.0   global    exports murmur:hook/lifecycle@0.8.0 — this mur serves murmur:hook@0.9.0
  ⚠  local/stale-hook@0.3.0   global    imports murmur:runtime/inference@0.3.0 — this mur serves murmur:runtime@0.4.0
  mur run refuses these at launch (warning[W-REG-003], https://docs.murmur.nexus/reference/diagnostics/#w-reg-003)

Checking /path/to/murmur.yaml for linux-x86_64...

0 checks passed, 0 errors found, 1 warning.

Fix: mur install -g local/stale-hook@<a release built against murmur:hook@0.9.0, murmur:runtime@0.4.0>
```

| Line | Meaning |
|---|---|
| `name@version   <project\|global>   built at <label>   fits level <N>` | The artifact fits the served level |
| `…   does not fit level <N>` | It does not; one `⚠` line per interface follows the list |
| `⚠ name@version   <project\|global>   <exports\|imports> <interface> — this mur serves <package>@<version>` | The artifact in that store names `<interface>`; this `mur` serves `<package>` only at `<version>` |
| `… — this mur serves no version of <package>` | The served level has no package of that name |
| `… <interface> (unversioned) — …` | The interface name carries no version |
| `none installed` | Neither store holds an artifact |
| `not checked (<project\|global> store): <error>` | The store's index could not be read, so nothing in it was checked. The exit code is unchanged |

| Built-at label | Means |
|---|---|
| `<N>` | The level `mur build` recorded in the artifact's `murmur-build.json` |
| `<N> (derived)` | The artifact records no level; `<N>` is the newest level this `mur` knows that its interfaces fit |
| `none (derived)` | The artifact records no level, and its interfaces fit no level this `mur` knows |
| `<N> (newer than this mur knows)` | The recorded level is above the served level: a newer `mur` built it |

Which tier a stale artifact lands in depends on whether the next `mur run` of this project
launches it:

| Artifact | Finding | Exit code |
|---|---|---|
| Not declared in `murmur.yaml` at that version | Warning: [`W-REG-003`](diagnostics.md#w-reg-003) and `Fix: mur install [-g] name@<a release built …>` | Unchanged |
| Declared in `murmur.yaml` at that version | `✗` checklist line and `Fix: name: pin a release built against … in murmur.yaml, then run mur install` | `1` |

The global store holds artifacts for every project on the machine, so an artifact nothing here
launches is a warning. A declared one is an error because the next `mur run` refuses it. A
declared artifact that already fails the [lock checks](#lock-integrity) shows only that failure,
and an artifact declared with `source:` is not checked.

The fix is always a release that fits the served level. Reinstalling the same version fetches the
same build.

### Warnings

A stale artifact this project does not declare, from the
[WIT level](#doctor-interface-versions) block, adds a `Fix:` line in the same block as the errors.
The summary line counts warnings separately and the exit code ignores them, so a store that
resolves everything it is asked for still exits `0`.

**Exit codes:**

- `0` — no error: nothing predicts that `mur run` with no flags refuses this capsule on this host. Warnings do not change this
- `1` — one or more errors, listed in [Refusals and the exit code](#doctor-refusals), with every block and the tally printed first; or a setup failure (no checklist printed; error goes to stderr)

**Error codes:**

| Code | Meaning |
|---|---|
| `E-IO-001` | No `murmur.yaml` found in the current directory or any parent, and the current directory holds no `roster.yaml` |
| `E-MAN-001` / `E-MAN-002` / `E-MAN-003` | Manifest failed to load — missing field, YAML syntax error, or invalid field, respectively |
| `E-RUN-003` | `murmur.lock` exists but failed to parse or validate — including a `lock_version` other than 3, which is refused rather than migrated |
| `E-RUN-061` | A declared artifact's installed `murmur.yaml` declares `implementation: native` or `execution: native` — reported on the checklist line; `mur run` refuses the same artifact before any session starts |
| `E-RUN-043` | A declared artifact's pin was written by `manage.pull()` and `murmur.yaml` declares it as a hook, a driver, or with `gateway:` — reported on the checklist line; `mur run` refuses the same artifact at staging |
| `E-CAP-014` | A variable the spawn closure's `capabilities.env.allow` declares is unset in this environment |
| `E-CAP-015` | A capsule in the spawn closure declares a `capabilities.env.allow` entry the capsule that spawns it does not hold |
| `E-CAP-002`, `E-CAP-004`, `E-CAP-005`, `E-CAP-006`, `E-CAP-016`, `E-CAP-023`, `E-CFG-004`, `E-RUN-019`, `E-RUN-059` | A refusal `mur run` will make of this capsule — see [Refusals and the exit code](#doctor-refusals) |
| `W-REG-002` | A capsule in the spawn closure could not be inspected, so what it declares is missing from the report — a warning; the exit code is unchanged |
| `W-REG-003` | An installed artifact this project does not declare speaks an interface version this `mur` does not serve — a warning; the exit code is unchanged |

A setup failure (no project or formation directory found, the manifest fails to load, or the lockfile fails to parse) is reported on stderr before any checklist is printed — `mur doctor` never reports "all checks passed" against zero artifacts because the manifest or lockfile couldn't be read.

---

## `mur run`

Run capsule component and resolve declared artifacts.

```bash
mur run [--manifest <path>] [--task <path-or-text>] [--output <file>] [--json]
mur run --roster [<path>] [--task <path-or-text>] [--json]
```

| Flag | Default | Description |
|---|---|---|
| `--manifest` | `./murmur.yaml` | Path to the capsule manifest |
| `--roster` | `./roster.yaml` when the flag is given with no value | Launch the formation a [roster](roster.md) declares: for one task with `--task`, else until it is stopped. Takes the project directory or the `roster.yaml` inside it; any other file name refuses with [`E-ROS-001`](diagnostics.md#e-ros-001). Passes `--task`, `--json`, `--verbose`, `--no-env-file`, `--containment`, `--unconfined` and `--deadline` through to its members, and `--workdir` and `--context` to the entry member only. See [Launching a formation](#mur-run-roster) |
| `--capsule` | — | Run an installed artifact by its full name, `<scope>/<name>`, instead of a project directory; a bare name is refused with [`E-REG-007`](diagnostics.md#e-reg-007). Requires `--capsule-version`, and cannot be combined with an explicitly given `--manifest`. The capsule is resolved from the project store `<dir>/.murmur/artifacts`, where `<dir>` is `--workdir` when it is given and the current directory otherwise, then from the global store `~/.murmur/artifacts`. It is staged from the artifact bytes in memory: no `murmur.yaml` is read from disk, no `murmur.lock` is read or written, and the relative paths its manifest names are read from inside the package — see [Paths a manifest names](manifest.md#manifest-relative-paths). This is the form a parent capsule's runtime launches a delegated child on |
| `--capsule-version` | — | Version of the `--capsule` artifact. Required with `--capsule` |
| `--spawn-grant-stdin` | off | Read one line from standard input as this launch's spawn approval, and present it when the session registers with `mur-roost`. Set by a parent capsule's runtime when it launches a delegated child. Standard input rather than an argument or an environment variable, both of which any process running as the same user can read out of `/proc` |
| `--task` | — | Written as `task.md` in the session's [runtime directory](workdir.md#runtime-directory) before launch; the workdir is left alone. An existing file path is copied; any other value is written verbatim as UTF-8 text |
| `--output` | — | File the task's answer is written to. Written only when the run ends `status: ok`: the exact bytes of the session's `out/result.txt`, with nothing trimmed or added, renamed into place in one step. A regular file already at the path is removed before anything else, so every other status and every refusal leaves no file there. A relative path is resolved against the current directory. Requires `--task`, and cannot be combined with `--roster` or `--explain-scope`. Refused with `E-IO-003` before anything is staged when the capsule declares or is given `lifecycle.task_acceptance: queue` or `lifecycle.after_task: sleep`, and when the path is a directory, a symbolic link or not a regular file, its parent directory is missing, or it is the file `--task` names. A script capsule's answer is the `out/result.txt` it writes in its work folder. A task that completed but whose answer cannot be written ends `status: failed` with `E-IO-003`, naming the records file that still holds the answer. Under [`trace.records: on_failure`](manifest.md#trace-records-on-failure) a run that ends `status: ok` then removes the session's record, so this file is the only thing it leaves |
| `--context` | a fresh `ctx_…` per task | Context id this run's task runs under. Two runs given the same id continue one [conversation record](workdir.md#the-conversation-record), whichever session directory each got. One path segment: no `/`, no `.` or `..`, not absolute, not starting with a dot — anything else refuses the launch with [`E-CAP-011`](diagnostics.md#e-cap-011). With `--roster`, the entry member's context id; see [Launching a formation](#mur-run-roster) |
| `--resume` | `@1` when the flag is given with no value | Session whose conversation this run continues, as a [session address](#session-addresses). The session continued is the one the trace's own `session_start` line names, so a `trace.jsonl` copied into a folder of any name resumes as the session it records; a trace with no `session_start` resumes under its directory's name. Resolves that session's context id and runs under it, so it is `--context` with the id looked up for you. Loads the [conversation record](workdir.md#the-conversation-record) — or, under [`transport: process`](manifest.md#transport-process), hands the harness the session id that context's [harness session map](workdir.md#harness-session-map) holds — even when the capsule declares `lifecycle.conversation: stateless`. A capsule that declares `stateless` keeps a record to resume only with [`context.record: on`](manifest.md#context-record) or a hook granted `capabilities.conversation.read` — see [What a stateless capsule leaves on disk](workdir.md#stateless-on-disk). A context with nothing to continue refuses the launch with [`E-RUN-017`](diagnostics.md#e-run-017). Passing it together with `--context` refuses the launch with [`E-RUN-015`](diagnostics.md#e-run-015). Reads the named session's `trace.jsonl` only as far as its first task, so a session whose process was killed — leaving the file ending mid-record — still resumes. [`mur trace show`](#mur-trace-show) over that same file skips the torn last line and says so |
| `--resume-mode` | `full` | How `--resume` puts the loaded conversation in front of the model. `full` loads the record verbatim; `compact` runs the capsule's `on-compaction` hook over it first and continues from the summary, which is the answer when the conversation would not fit the context window at all. `full` is often the cheaper of the two: a verbatim reload can hit the provider's prompt cache, while compaction changes the prefix from the first altered token, guarantees a cache miss, and costs an extra inference call to produce the summary. `compact` with no hook bound to `on-compaction` refuses the launch with [`E-RUN-018`](diagnostics.md#e-run-018), and `compact` under [`transport: process`](manifest.md#transport-process) — where the harness holds the history and murmur has none to summarize — with [`E-RUN-037`](diagnostics.md#e-run-037) |
| <span id="run-forget-session">`--forget-session`</span> | off | Drop the harness session `--context` names, then run this launch's first task as a new conversation under the same context id. The answer to [`E-RUN-036`](diagnostics.md#e-run-036), where the harness no longer holds the conversation a context names and every later task in it fails the same way. The entry is deleted from the [harness session map](workdir.md#harness-session-map) and the run's trace records a `harness_session_forgotten` event naming the context, the id that was dropped and `requested_by: "cli"`; asked for a context with no entry, it drops nothing and records nothing. Applies to the launch's first task and to no later one. Requires `--context`, and cannot be combined with `--resume`, which asks for the opposite. Only [`transport: process`](manifest.md#transport-process) has a harness session, so every other transport refuses the launch with [`E-RUN-039`](diagnostics.md#e-run-039) |
| `--workdir` | `<manifest-dir>/workdir/<session-id>` | The capsule's [work folder](workdir.md#work-folder). The runtime creates nothing in it, and the session's records are kept under `~/.murmur/records/<this directory>/`. See [Session directories](workdir.md). With `--roster`, the entry member's work folder; see [Launching a formation](#mur-run-roster) |
| `--bind` | `127.0.0.1` | Address the capsule's HTTP server binds. Use `0.0.0.0` to accept connections from other machines. An address off loopback on a capsule declaring no [`network.authentication`](manifest.md#field-network-authentication) prints [`W-SEC-032`](diagnostics.md#w-sec-032) on stderr |
| `--port` | the manifest's [`network.internal_port`](manifest.md#field-network), else one the OS assigns | Port the door binds on, 1–65535, overriding `network.internal_port`. A port already bound fails the launch with `E-RUN-010`. Refused with `--roster` |
| `--door-key-file` | — | File the door key is read from, so every launch with it mints the same door tokens. When nothing is at the path, `mur run` creates the file, mode `600`, holding 32 bytes from the OS random source; its directory is not created. An existing file must be a regular file of exactly 32 bytes, owned by the user `mur` runs as, with no group or other permission bit; anything else fails the launch with `E-IO-003`, naming the path and the fix (`chmod 600 <path>`, or remove the file to mint a new key, which changes every token). Ignored, and no file created, for a capsule that declares no [`network.authentication`](manifest.md#field-network-authentication). [`mur deploy run`](#deploy-state-dir) passes it |
| `--json` | off | Emit launch info as a single JSON line instead of human-readable output. Takes precedence over `--verbose` |
| `--verbose`, `-v` | off | Add `workdir:`, `records:`, `manifest:`, `driver:` and `skills:` to the startup lines, and `formation:` for a [formation member](#mur-run-formation) |
| `--lifecycle-task-acceptance` | — | Override `lifecycle.task_acceptance` (`none`\|`single`\|`queue`) |
| `--lifecycle-after-task` | — | Override `lifecycle.after_task` (`exit`\|`sleep`). The resolved value is the one [`W-SEC-024`](diagnostics.md#w-sec-024) reports, so `--explain-scope` previews the warning this override produces; a value outside the two is refused there as on a real run |
| `--no-env-file` | off | Skip auto-loading the workspace-root `.env` file for this invocation. Recommended default for CI/CD pipelines |
| `--containment` | — | Require at least this containment class (`advisory`\|`scoped`\|`sealed`). Combines with the manifest's `capabilities.containment` and the workspace `containment` config by taking the strongest of the three — this flag can only raise the effective floor, never lower one another source already set. See [Containment class](containment.md#field-containment) |
| `--unconfined` | off | Run the capsule on the host as you: its shell commands, plan shell steps and process harness get your `HOME`, your whole environment, the host filesystem and network, and no `no_new_privs`, so `sudo` works wherever your sudoers allows it. Cannot be combined with `--containment` (a usage error). Refused with [`E-RUN-063`](diagnostics.md#e-run-063) when `mur` runs as root, whatever else is declared. Refused with [`E-RUN-059`](diagnostics.md#e-run-059) when the manifest or a config file declares a containment floor. Prints one [`W-SEC-036`](diagnostics.md#w-sec-036) line. With `--roster`, passed to every member. Capsules the runtime launches for you — delegated children, plan `capsule` steps, deployed capsules — run contained. See [Running unconfined](containment.md#unconfined) |
| `--explain-scope` | off | Print the effective grant set and the declared/achieved containment classes, then exit `0` without staging or launching anything — no artifact pull, no component compile, no workdir. Reports even when the declared floor is not met. The `Resource plane` block, and `io_max` under `--json`, report whether the declared [`cgroup_io_bytes_per_sec`](resource-limits.md#io-max-report) ceiling applies on this host. Also lists every path the runtime writes into the work folder in a `Runtime writes` block — the line `paths are relative to the work folder`, then `- peer-in (directory, peer-fetch)` and `- out (directory, script-session)` — and as `runtime_writes` under `--json`; see [What the capsule changed](workdir.md#what-the-capsule-changed). A `Runtime directory` block after `Containment` gives the session's [runtime directory](workdir.md#runtime-directory) and whether the capsule's commands can change it, a `Records directory` block after it does the same for the [records directory](workdir.md#records-directory), and a `Temporary folder` block after that gives the [session's temporary folder](containment.md#temp-folder), the value of `TMPDIR`, and whether a literal `/tmp` reaches the folder; `--json` carries them as `runtime_dir`, `records_dir` and `temp_dir`. After `Effective grants`, a `Resources` block prints one `<field>: <value> (declared)` or `(default)` line per [`capabilities.resources`](resource-limits.md#host-resource-limits) field, `<none>` for an unset `cpu_seconds` or `cgroup_cpu_percent`, each followed by an indented `bounds:` line naming the processes that field bounds on this host — the session cgroup and the guest-worker cgroup for the `cgroup_*` fields, `cgroup_io_bytes_per_sec` the session cgroup only, `nothing: cgroups do not exist on this host` off Linux, `nothing: …` under the four `cgroup_*` fields of a capsule that gets no cgroup scope, and on an unconfined session `nothing: …` for a field it does not declare (see [What the cgroup limits bound](resource-limits.md#cgroup-placement)) — and a `Shell environment` block prints the names, never the values, of the environment a contained session's shell commands start with, on four lines — `baseline:`, `always removed:`, `strip env:` and `session's own:` (see [Process environment](manifest.md#process-environment)); `--json` carries them as `resources` (each field `{value, declared}`) and `shell_env` (`baseline`, `always_removed`, `strip_env`, `session_set`). Refused with [`E-IO-004`](diagnostics.md#e-io-004) when `HOME` cannot hold `~/.murmur`, as the launch would be. A `Routes` block after `Containment` names every route the capsule runs code on and what holds each, as `routes` under `--json` — see [Routes and what holds each](containment.md#routes). The `cgroup scope:` line ends `Containment` and says whether a launch here gets its cgroup scope, as `cgroup_scope` under `--json`; when it reads `unavailable` the report ends with a line saying `mur run` would refuse to launch with [`E-RUN-012`](resource-limits.md#platform-behavior) — see [Whether the launch gets its cgroup scope](containment.md#cgroup-scope). Unless the session composes a sealed root, a `Not protected here` block prints under `Containment`, naming what its filesystem mechanism leaves unrestricted and why a `~`-based probe is not evidence of containment — see [Testing containment honestly](containment.md#testing-containment); `--json` carries the same statements as `filesystem_boundary`. An `Images` block reports the [`context.images`](manifest.md#context-images) limits, as `images` under `--json` — see [The Images block](#explain-scope-images). `--json` carries the primary driver choice's `model`, `effort` and `thinking` as the manifest writes them as `inference` (`{model, effort, thinking}`, each `null` when unset, `model` `null` when empty; `inference` `null` with no `inference` block), read from the manifest without consulting a driver. When the manifest names a file by path, a `Manifest files` block after `Runtime writes` prints one `<key>: <declared> -> <resolved>` line per path, and `--json` carries the same rows as `manifest_files` (`[]` when it names none); when `instructions.md` is the [default system prompt](manifest.md#default-system-prompt) its row is `default_system_prompt: instructions.md -> <resolved>`, in the slot of `inference.system_prompt_file` — see [Paths a manifest names](manifest.md#manifest-relative-paths). When an artifact entry's `gateway:` has an `api_key`, a `Gateway credentials` block after it prints one `<artifact>: <credential> (required|optional) -> <source>` line per entry, an `unresolved` row adding what the launch does about it, and `--json` carries the rows as `gateway_credentials` (`artifact`, `credential`, `required`, `source`; `[]` with none) — see [Gateway credentials an artifact holds](containment.md#gateway-credentials). After `trust store` under `Effective grants`, `declared needs:` prints one `- <artifact> (<program>): <need> -> <path>[, <path>…]` line per granted need and one `- <artifact> (<program>): <need> -> missing (<reason>)` line per missing one, read from the installed tools and `murmur.lock` without pulling anything; `--json` carries them as `declared_needs`, one object per artifact and program with `granted` (`need`, `paths`) and `missing` (`need`, `reason`), `[]` with none. A malformed `programs:` block refuses with [`E-RUN-062`](diagnostics.md#e-run-062) — see [Declared program needs](containment.md#declared-program-needs). After `declared needs:`, `pinned programs:` prints one line per program a tool [pins a download](containment.md#pinned-program-downloads) of: `- <artifact> (<program>): pinned <path> (sha256 <sha256>, from <url>)`, `- <artifact> (<program>): host <path>` or `- <artifact> (<program>): missing (<reason>)`, `<none>` with none; `--json` carries them as `pinned_programs` (`artifact`, `program`, `platform`, `source`, and `path`, `url`, `sha256` or `reason` as the source has them) |
| `--deadline` | — | End the session this many seconds after `mur run` started, staging included, whatever it is doing. A whole number from `1` to `315360000` (ten years). The runtime ends the session as a first [`SIGTERM`](#mur-run-sigterm) does, records `deadline_reached`, and exits with [`E-RUN-053`](diagnostics.md#e-run-053); see [The deadline](#mur-run-deadline). Requires an agent capsule: on a manifest with no `inference:` block the run fails with `error[E-IO-003]` before anything is staged. Under `--capsule` the manifest checked is the one inside the artifact, so an installed capsule with no `inference:` block fails the same way. With `--roster`, the formation's one deadline, counted from the launcher's start |
| `--parent-pid` | — | End the session when the process with this pid ends — normally the app that launched `mur run`, though any process may be named. A whole number from `1`. The session ends as a first [`SIGTERM`](#mur-run-sigterm) ends it; a script capsule exits with status 143. A pid no running process holds is refused with [`E-RUN-073`](diagnostics.md#e-run-073) before anything is staged. Cannot be combined with `--roster`. See [Ending with the launcher](#mur-run-parent-pid) |
| `--system-prompt` | — | Replace the manifest's system prompt for this invocation only. Overrides `inference.system_prompt`, `inference.system_prompt_file` and `inference.system_prompt_artifact` alike, whichever the manifest used — and applies just as well when it declared none. The files [`inference.instruction_files`](manifest.md#inference-instruction-files) lists are still appended after it. The value is trimmed; an empty or whitespace-only value clears the prompt rather than setting one. `murmur.yaml` is not modified. Requires an agent capsule: on a manifest with no `inference:` block the run fails with `error[E-IO-003]` before anything is staged. Under `--explain-scope` it removes the `inference.system_prompt_file` or `default_system_prompt` row from `Manifest files` and changes nothing else. See [Override the prompt for a single run](../how-to/capsule-system-prompt.md#step-8-override-the-prompt-for-a-single-run) |

For the output modes, the read-only pre-flight checks and driving a capsule over HTTP, see
[Run a capsule from the CLI or from another program](../how-to/different-ways-to-run-murmur.md).

- Auto-loads `.env` from nearest workspace containing `murmur.yaml`, unless `--no-env-file` is passed
- Creates/uses `murmur.lock` in manifest directory, except under `--capsule`, which has no project directory to hold one
- Refuses with [`E-IO-004`](diagnostics.md#e-io-004), before any artifact store, lockfile or registry is read, when `HOME` is unset, relative, or names a directory in which `~/.murmur` cannot be created

<span id="mur-run-json"></span>**Readiness line.** Under `--json`, standard output carries one JSON
object the moment the capsule is addressable:

| Key | Present | Value |
|---|---|---|
| `url` | always | `host:port` of the door, empty for a script capsule |
| `pid` | always | The `mur run` process id |
| `session_id` | always | The session id |
| `name`, `version` | always | The capsule's name and version |
| `workdir` | always | The session's [work folder](workdir.md#work-folder) |
| `records_dir` | always | The session's [records directory](workdir.md#records-directory), where its trace is |
| `formation_id` | a [formation member](#mur-run-formation) | The formation id |
| `auth` | an authenticated door | `"bearer"` |

**Door tokens.** `mur run` prints no door token. A capsule declaring
[`network.authentication`](manifest.md#field-network-authentication) says its door is authenticated
instead, once the door is up:

| Mode | Output |
|---|---|
| Human | `murmur: auth bearer (mur token <session_id>)`, right after `murmur: url` |
| `--json` | The readiness line gains `"auth": "bearer"`. A capsule declaring no `network.authentication` prints the line without the key |

```text
murmur: url localhost:41873
murmur: auth bearer (mur token ses_019f01a940ce7761854e768ecbe3d399)
session: ses_019f01a940ce7761854e768ecbe3d399
```

Every token is in the session's [running-capsule record](#running-capsule-records); read one with
[`mur token`](#mur-token). A token is valid until the session ends, and, for a session started with
`--door-key-file`, at every later launch that reads the same file. What each token reaches is in
[Agent Card: Security](agent-card.md#tokens).

<span id="mur-run-formation"></span>**Formation membership.** A session launched with
[`MURMUR_FORMATION_ID`](roost-api.md#environment-variables) set to a formation id is a member of
that formation, and every child it delegates to joins the same one. A formation id is `frm_`
followed by 32 lowercase hex digits; [`mur run --roster`](#mur-run-roster) mints one and hands it
to every member it starts. A session launched without it belongs to no formation and prints neither
of these:

| Mode | Output |
|---|---|
| Human | `--verbose` adds `formation: <formation-id>` after the other startup lines |
| `--json` | The readiness line gains `"formation_id": "<formation-id>"` |

```json
{"formation_id":"frm_019f01a93ff27c1e9a3b5d0c4e8f2a61","name":"researcher","pid":48213,"session_id":"ses_019f01a940ce7761854e768ecbe3d399","records_dir":"/home/me/.murmur/records/home/me/project/workdir/ses_019f01a940ce7761854e768ecbe3d399","url":"localhost:41873","version":"0.1.0","workdir":"/home/me/project/workdir/ses_019f01a940ce7761854e768ecbe3d399"}
```

The variable is read before the workspace `.env` is loaded, so a `.env` line naming it has no
effect. A value that is not a formation id refuses the launch with
[`E-RUN-044`](diagnostics.md#e-run-044). `mur run --resume` joins a formation only when its own
environment names one.

[`MURMUR_FORMATION_LIFELINE`](roost-api.md#environment-variables) is set beside it by
`mur run --roster` and is not for operators. A member launched by hand without it prints
[`W-RUN-007`](diagnostics.md#w-run-007) — see
[A member started by hand](roster.md#launch-stop).

**Registration.** A capsule whose manifest declares `capabilities.spawn.allow`, and any capsule
launched with `--spawn-grant-stdin`, registers with the daemon named by `MURMUR_ROOST_URL` at
launch and is retired from it when the session ends. A registration that cannot be completed
refuses the launch with [`E-RUN-019`](diagnostics.md#e-run-019). Every other capsule opens no
connection at all and needs no daemon running. See
[the mur-roost HTTP API](roost-api.md#post-register).

**Artifact pre-check:** Before staging, `mur run` verifies that all artifacts declared in the manifest are installed locally. If any are missing it exits immediately with `error[E-RUN-008]`. The hint names, for each missing artifact, the installed artifacts with a close name and the full `<scope>/<name>` to write; for a missing artifact with none, it is a `mur install` hint. Run `mur install` first to fetch missing artifacts.

Current runtime constraints:

- `mur run` accepts all four artifact runtimes: `tool`, `driver`, `hook`, and `skill`
- `tool` artifacts are exposed as model-callable tools; `driver`, `hook`, and `skill` artifacts are staged for runtime use but are hidden from the model's tool inventory
- `tool` artifacts are offered to the model under their bare name, the part after the `/`: `murmur/tool-git` is the tool `tool-git`. Two declared artifacts with one bare name are refused with [`E-CAP-020`](diagnostics.md#e-cap-020)
- `skill` artifacts install `SKILL.md` to `tools/<name>/SKILL.md` in the session's [runtime directory](workdir.md#runtime-directory), `<name>` being the bare name, beside their supporting files and `murmur.yaml`; the agent receives the body of `SKILL.md` by calling the skill, or reads the file at `$MURMUR_RUNTIME_DIR/tools/<name>/SKILL.md`
- Capsule component discovery:
  - prefers `capsule.wasm`
  - otherwise requires exactly one root `*.wasm`
  - under `--capsule`, the root component of the artifact archive, with no project directory searched
- Agent capsules require `inference.driver.artifact` in `murmur.yaml` on both transports: an [http driver](manifest.md#transport-http) under `transport: http`, a [process driver](manifest.md#process-driver) under `transport: process`. A missing driver exits with `error[E-RUN-005]`; a `transport: process` harness binary that cannot be resolved exits with `error[E-RUN-006]`

### The Images block { #explain-scope-images }

`mur run --explain-scope` prints the [`context.images`](manifest.md#context-images) limits the
session applies:

```text
Images
  max_bytes:     5242880
  keep:          5
  max_per_turn:  5
```

Under `transport: process` the harness holds the conversation, so `keep` does nothing there, and
`max_per_turn` counts the images of one tool call. The block says so:

```text
Images
  max_bytes:     5242880
  keep:          5 (does nothing here: the harness holds the conversation)
  max_per_turn:  5 (counts the images of one tool call here)
```

`--json` carries the same facts as `images`: `{"keep", "max_bytes", "max_per_turn", "keep_applies"}`,
with `keep_applies` `false` under `transport: process`. The launch writes the same object into
`session_start.effective_grants`.

### Status and exit code { #mur-run-status }

When the session ends, `mur run` prints one `status:` line and exits:

| `status:` | Exit code | The launch |
|---|---:|---|
| `ok` | 0 | Ran, and every task that decides its outcome completed. A turn cut off at `inference.max_tokens` still completes its task: it is marked, and warned about with [`W-RUN-001`](diagnostics.md#w-run-001) |
| `failed` | 1 | Ran a task that failed — a failed driver call, a response it could not act on, a compaction hook error, a `request-input` wait past `lifecycle.input_timeout_secs` — and prints [`E-RUN-040`](diagnostics.md#e-run-040) with the reason. Also the status of a launch that could not run at all, with that error's own code |
| `max_turns_reached` | 1 | Ran a task that used every turn `inference.max_turns` allows, and prints `E-RUN-040` |
| `spend_ceiling_reached` | 1 | Ran a task a [spend ceiling](manifest.md#inference-max-session-tokens) stopped, and prints `E-RUN-040` |
| `canceled` | 1 | Ran a task that was canceled — by `CancelTask`, [`murmur.StopSession`](agent-card.md#stop-session), [`mur stop`](#mur-stop), `SIGTERM`, the end of the process [`--parent-pid`](#mur-run-parent-pid) names, or the end of the session that [delegated](roost-api.md#spawner-lifeline) it — and prints `E-RUN-040` |
| `deadline_reached` | 1 | Reached its [`--deadline`](#mur-run-deadline), and prints [`E-RUN-053`](diagnostics.md#e-run-053). The task it was running ends `canceled` |
| `formation_ended` | 0 | Was a formation member running a task when its formation ended, and the [wind-down](roster.md#launch-stop) canceled that task. Prints no error. The task itself still ends `canceled` |
| `trapped` | 1 | Ran a script capsule that stopped with an error |

The tasks that decide the outcome:

- the task `--task` or `task.md` gives the launch, under every lifecycle;
- an A2A task, when the capsule ends after it (`lifecycle.after_task: exit`, or `task_acceptance: single`), or while the session is closing out.

A peer's task on a capsule that sleeps between tasks reports through `GetTask` and its stream,
and leaves the launch's status alone. The first deciding task that did not complete sets the
status, and no later run replaces it. The trace's `session_end.exit_status` carries the same value.

`--json` prints no `status:` line; the exit code and error are the same.

With [`--output`](#mur-run), the file exists after the run only for `status: ok`; after every
other status it is absent. The session's own `out/result.txt` still holds `error: …` or
`canceled: …` for a person reading the records.

### A closed stream { #mur-run-closed-stream }

Under `--json`, standard output carries one line: the readiness line, written the moment the
capsule is addressable. A supervisor that launches `mur run --json`, reads that line and closes
the pipe leaves the session running to its own end, with the exit status it would have had.
Closing standard error has the same effect.

A line the runtime could not hand to a closed stream is kept where the session keeps its other
diagnostics.

| The line was headed for | Where it lands instead |
|---|---|
| Either stream, once the records directory exists | [`logs/bootstrap.log`](workdir.md#records-directory) in the session's records directory |
| Either stream, before the records directory exists | Nowhere: a warning raised while the manifest and its grants are still being read has no file to fall back to |

The fallback writes to that file alone, so `--json` standard output holds the readiness line and
nothing else.

This applies to every member of a [`--roster`](#mur-run-roster) formation. Every other command
ends its output instead, as [Piped output](#piped-output) describes.

### `SIGTERM` { #mur-run-sigterm }

An agent capsule started with `mur run` that receives `SIGTERM` — from [`mur stop`](#mur-stop),
`kill`, or a service manager — ends its session the way a clean exit does:

1. Every live task is cancelled, as [`murmur.StopSession`](agent-card.md#stop-session) cancels them, and no new task is started.
2. Each cancelled task's `task_end` is written, after its `on-task-end` hooks.
3. The session teardown runs: `on-session-end`, waiting for asynchronous hooks to finish, `shell_abandoned` records for detached commands, `session_end`, and removal of the [running-capsule record](#running-capsule-records).

[`murmur.StopSession`](agent-card.md#stop-session) with `"exit": true` begins the same termination
once its answer is written, with the same bounds and exit status. It does not count toward the
second `SIGTERM`: a `SIGTERM` after it is a first `SIGTERM`.

| Bound | Effect |
|---|---|
| A second `SIGTERM` | The process exits at once, with status 143 |
| 20 seconds after the first `SIGTERM` | The process exits with status 143, wherever the teardown is |

A session that was running a task when the first `SIGTERM` arrived, and whose teardown finishes,
ends `status:  canceled` and exits `1`; one that was waiting for a task ends `status:  ok`. See
[Status and exit code](#mur-run-status).

A teardown cut short by either bound, or by `SIGKILL`, leaves the rest undone. A script capsule,
and every session that `mur eval run` or `mur new` runs, has no `SIGTERM` handling: the process
ends at once.

### The deadline { #mur-run-deadline }

`--deadline <SECONDS>` is a hard limit on the whole `mur run`, counted from the moment the command
started.

| Aspect | Behaviour |
|---|---|
| Reached | The session ends as a first [`SIGTERM`](#mur-run-sigterm) ends it, under the same 20-second bound: every live task is cancelled and ends `canceled`, and the teardown runs. A task [kept working](../concepts/session-loop.md#keep-working) by `lifecycle.keep_working` ends `completed` with its last turn end's answer instead, and so does a task whose [done check](../concepts/session-loop.md#done-check) is running or has reopened it. Every task the deadline ended writes [`task_end.exit_status`](observability-schemas.md#task-end) `deadline_reached` |
| A foreground shell command running, on `transport: http` | Stops being waited for at once: it is moved to the background, the task ends `canceled` with `task_canceled.phase` `"shell"`, and the session's end kills the command |
| Trace | `deadline_reached` before the wind-down's records, then `session_end` with `exit_status: "deadline_reached"`; `session_start.deadline` names it from the start. See [`trace.jsonl`](observability-schemas.md#deadline-reached) |
| Exit | `status:  deadline_reached`, exit code `1`, [`E-RUN-053`](diagnostics.md#e-run-053) — unless an earlier task already failed, which keeps its own status |
| Already past at launch | The session ends before any task runs |
| A formation's deadline before its entry member started | The launcher stops every member it started and exits `1` with [`E-RUN-053`](diagnostics.md#e-run-053), naming each stopped member |
| The agent | Is told once, on a tool result, when [`lifecycle.deadline_notice_secs`](manifest.md#field-lifecycle) are left, and, when the manifest grants [`capabilities.session_status.read`](manifest.md#capabilities-session-status), its [`session-status`](runtime-provided-tools.md#session-status) tool reports the time left — see [The deadline notice](runtime-provided-tools.md#deadline-notice) |

A session runs under the earliest deadline placed on it. The others are not recorded.

| Deadline | Applies to | Counted from |
|---|---|---|
| Its own `--deadline` | The session | Its own `mur run`'s start |
| The formation's `--deadline` | Every member of a [formation](#mur-run-roster) | The launcher's start, as one moment shared by every member |
| Its parent's deadline | A child launched by `delegate-task` or a plan `capsule` step, and every child below it | The parent's own deadline: the child runs no longer than its parent |

`session_start.deadline.source` and `deadline_reached.source` say which one it was: `own` or
`inherited`. A script capsule launched as a child takes no deadline from its parent; it ends when
its parent does, through its [spawner lifeline](roost-api.md#spawner-lifeline).
[`lifecycle.delegation_deadline_secs`](manifest.md#lifecycle-delegation-deadline-secs)
bounds the parent's wait for a child separately, and whichever falls first ends the child.

### Ending with the launcher { #mur-run-parent-pid }

`--parent-pid <PID>` ties the session to one process, named by its pid and its start time. `mur
run` reads the start time once, before staging, and checks the process every 500 ms from then
on. A pid the system later hands to another process reads as the launcher
having ended, because that process started at another time.

| Platform | Start time read from |
|---|---|
| Linux | Field 22 of `/proc/<pid>/stat` |
| macOS | `proc_pidinfo(PROC_PIDTBSDINFO)`: `pbi_start_tvsec.pbi_start_tvusec` |

| The process | Read as |
|---|---|
| Running, with the start time read at launch | Running |
| Holding the pid, with a start time that cannot be read | Running |
| Gone, a zombie, or another process holding the pid | Ended |

| Capsule | When the process ends |
|---|---|
| Still starting up | The process exits at once, with status 143, as `SIGTERM` ends it at that point. No door opens |
| Agent capsule | The session ends within about a second, as a first [`SIGTERM`](#mur-run-sigterm) ends it: every live task is cancelled and ends `canceled`, the teardown runs, `session_end` is written and the [running-capsule record](#running-capsule-records) is removed. A session that was running a task ends `status:  canceled` and exits `1`; one that was waiting for a task ends `status:  ok` and exits `0`. No trace record names the cause, and the end never counts toward the second `SIGTERM` that exits at once |
| Script capsule | The process exits at once, with status 143 |

A pid that names no process that can be watched — nothing holds it, it is a zombie, or its start
time cannot be read — is refused with [`E-RUN-073`](diagnostics.md#e-run-073) before anything is
staged. `--roster` cannot be combined with `--parent-pid`; together they are a usage error, exit
status 2.

A session started with `--parent-pid` records [`outlives_launcher`](#outlives-launcher) `false`.

### Async worker threads { #mur-run-worker-threads }

The process that runs a capsule serves its tool calls, its door and its children on a pool of async
worker threads. How many it starts depends on what the run does at once:

| Run | Async worker threads |
|---|---|
| A one-shot run: none of the rows below applies | 2, or 1 on a 1-CPU host |
| An agent capsule whose lifecycle, after `--lifecycle-task-acceptance` and `--lifecycle-after-task`, is [`task_acceptance: queue`](manifest.md#lifecycle-task-acceptance) with [`after_task: sleep`](manifest.md#lifecycle-after-task), the one lifecycle that [serves more than one task](manifest.md#queued-tasks-at-session-end) | The CPU count |
| An agent capsule that is a [formation](#mur-run-roster) member, or runs in a formation | The CPU count |
| A capsule that declares [`capabilities.spawn.allow`](manifest.md#field-capabilities), script capsules included | The CPU count |
| An agent capsule that declares [`code_mode`](manifest.md#code-mode) | The CPU count |
| An agent capsule on [`transport: process`](manifest.md#transport-process) | The CPU count |
| An agent capsule that declares [`lifecycle.shell_grace_secs`](manifest.md#lifecycle-shell-grace-secs) | The CPU count |

The CPU count is the number of CPUs available to `mur`, or 1 when it cannot be read. A delegated
child is classified by the same rows as any other run.

`MURMUR_SUPERVISOR_WORKERS` sets the count for any run:

| `MURMUR_SUPERVISOR_WORKERS` | Async worker threads |
|---|---|
| Unset, or empty | The count in the table above |
| A positive whole number; surrounding whitespace is ignored | That number, above or below the default, and above the CPU count too |
| Anything else, such as `0`, `-1`, `two` or `2.5` | The count in the table above, and one [`W-RUN-019`](diagnostics.md#w-run-019) warning on stderr |

The variable is read once per launch from the environment `mur run` starts with. A child launched
by `delegate-task` or a plan `capsule` step is handed the same value, and a formation member
inherits it from the launcher. It is not recorded in `trace.jsonl`.

A capsule that runs many model streams at once without matching any row of the first table should
set `MURMUR_SUPERVISOR_WORKERS` to the CPU count.

### Launching a formation (`--roster`) { #mur-run-roster }

`mur run --roster` launches every member of the formation a project's
[`roster.yaml`](roster.md) declares. Each member is a `mur run` process of its own: `--capsule <capsule>
--capsule-version <version>` for an installed member, `--manifest <folder>/murmur.yaml` for a
[source member](roster.md#source-members). The launcher runs no session itself. The order and the rules are in
[Launching a formation](roster.md#launch).

What the entry member does, and when the formation ends, depends on `--task`:

| Launch | The entry member | The formation ends |
|---|---|---|
| `--task "…"` | Runs that one task, then exits | When the entry member exits after its task |
| No `--task` | Takes tasks at its door one after another, with no [idle timeout](manifest.md#idle-timeout). A client such as `nexus` drives the formation through that door, with the entry member's [operator token](#mur-token) | On [`mur stop <formation-id>`](#mur-stop-formation), a signal to the launcher, or `--deadline` |

The launch sets the entry member's [lifecycle](roster.md#launch) either way, in place of the one
its manifest declares. Either way the entry member's task is a task on its door from the moment
the door is announced: [`ListTasks`](agent-card.md#list-tasks) lists it, `SubscribeToTask`
follows it and `CancelTask` reaches it. No peer ever calls the entry member.

| Flag | Passed to |
|---|---|
| `--task` | The entry member |
| `--workdir` | The entry member, made absolute against the launcher's current directory. The entry member works in this folder, and its sessions' records and [retention](manifest.md#trace-retain) are this folder's [records group](workdir.md#records-directory); it still resolves its artifact, `murmur.lock` and `.env` from the roster's project directory. Without it, the entry member works in the project directory. A path that does not exist or is not a directory refuses with `E-IO-003` before anything starts |
| `--context` | The entry member. Its `--task` task runs under this context id (a task sent to its door carries its own), so an entry member declaring [`lifecycle.conversation: threaded`](manifest.md#lifecycle-conversation) continues the [conversation](workdir.md#the-conversation-record) that id names inside the new formation, with its callees and [`call-member`](runtime-provided-tools.md#call-member). Peers start a fresh context per task. An id that is not one path segment refuses with [`E-CAP-011`](diagnostics.md#e-cap-011) before anything starts |
| `--json` | The entry member. Peers always run with `--json` |
| `--verbose` | The entry member |
| `--no-env-file` | Every member. The launcher itself never loads `.env` |
| `--containment` | Every member |
| `--unconfined` | Every member, when the roster's own stance is unconfined: given `--unconfined`, or `containment: unconfined` in `~/.murmur/config.yaml` with no `--containment`. As root, the roster refuses with `E-RUN-063` before any member starts. Each member resolves it against its own manifest, so a member declaring a floor refuses with `E-RUN-059` and the launch fails. A contained roster's members run contained whatever the global config says |
| `--deadline` | Every member, as the formation's one deadline, counted from the launcher's start. See [The deadline](#mur-run-deadline) |

`--roster` takes either a project root holding `roster.yaml`, or, with `--roster-version`, the full name of a [published roster](roster.md#roster-run-by-name) installed in the current directory's project store or the global store:

```bash
mur run --roster ana/roster-review --roster-version 0.1.0 --task "Review the change"
```

| Flag | Description |
|---|---|
| `--roster-version <version>` | The exact version of the installed roster `--roster` names. Without `--roster` it exits with status 2. A bare name is refused with [`E-REG-007`](diagnostics.md#e-reg-007), a roster not installed with `E-RUN-008`, an artifact that is not a roster with [`E-ROS-001`](diagnostics.md#e-ros-001) |

`--roster` cannot be combined with `--manifest`, `--capsule`, `--capsule-version`,
`--spawn-grant-stdin`, `--system-prompt`, `--resume`, `--resume-mode`, `--forget-session`,
`--output`, `--lifecycle-task-acceptance`, `--lifecycle-after-task`, `--bind`, `--port`,
`--parent-pid` or `--explain-scope`: each exits with status 2. `--door-key-file` has no effect on a
formation.

Standard output under `--json` carries exactly two lines:

1. The **formation line**, printed once every peer's door answers and before the entry member
   starts.
2. The entry member's own [readiness line](#mur-run-formation), unchanged, from the entry member's
   output.

```json
{"deadline":null,"entry":"lead","formation_id":"frm_01a106501a1d78328710ed56d19a10a6","peers":[{"name":"worker","pid":1979177,"session_id":"ses_01a1065027fe7a5295b53597e7671a53","url":"http://localhost:36061","workdir":"/home/me/.murmur/formations/frm_01a106501a1d78328710ed56d19a10a6/worker","lead_folder":null}]}
```

| Formation line key | Value |
|---|---|
| `deadline` | `{"at", "secs"}` under `--deadline`: `at`, the RFC 3339 UTC moment every member ends, and `secs`, the `--deadline` value. `null` without one |
| `entry` | The entry member's roster name |
| `formation_id` | The id every member was launched with, `frm_` followed by 32 lowercase hex digits |
| `peers` | One object per non-entry member, in roster order: `name`, `pid`, `session_id`, `url` as `http://host:port`, `workdir`, the peer's own [directory](roster.md#member-directories) `~/.murmur/formations/<frm_id>/<member>`, and `lead_folder`, the entry member's work folder, resolved, for a member with [`reads_lead: true`](roster.md#reads-lead), `null` for any other |

Before anything starts, the launcher writes one [`W-ROS-001`](diagnostics.md#w-ros-001) line to
stderr, behind `[mur run] `, for each member more members may call than its `lifecycle` holds at
once, with or without `--json`. The formation launches all the same.

Neither the formation line nor any member's output carries a door token. Without `--json`, the launcher writes the same
information to stderr as a `formation:` block, and the entry member writes its usual startup lines
to stdout. Under `--deadline` the block's second line is
`deadline <at>  (<secs>s after mur run started)`. A peer with
[`reads_lead: true`](roster.md#reads-lead) has `reads lead folder (read-only)` at the end of its
line.

Every line a peer writes to stderr, and every stdout line after its readiness line, goes to the
launcher's stderr behind a `[<member>] ` prefix:

```text
[coder] [capsule-runtime] formation lifeline closed — the formation has ended; cancelling live tasks and ending the session
```

The entry member writes to the launcher's own stdout and stderr, unprefixed, and stays in the
launcher's process group, so `^C` at a terminal reaches it as it reaches a hand-run `mur run`.

A warning about the host rather than a member, [`W-SEC-013`](diagnostics.md#w-sec-013), is printed
once by the launcher, unprefixed, after the roster is admitted and before any member starts. No
member repeats it.

| The launcher | Exits with |
|---|---|
| The entry member's process ended | The entry member's exit code, or 128 plus the signal that ended it |
| [`mur stop <formation-id>`](#mur-stop-formation) ended it | 143: the stop is a `SIGTERM` to the launcher |
| A refusal before the entry member started — admission ([`E-ROS-*`](diagnostics.md#e-ros-001), `E-REG-005`), [`E-RUN-045`](diagnostics.md#e-run-045), [`E-RUN-046`](diagnostics.md#e-run-046) | 1 |
| The launcher received `SIGINT`, `SIGTERM` or `SIGHUP` | 130, 143 or 129 |

By the time the launcher exits, every member it started has been stopped and reaped. A launcher
killed with `SIGKILL`, or by the OOM killer, stops none itself; each member then winds down on its
own lifeline. See [How a formation ends](roster.md#launch-stop).

Once every member is reaped, and when the entry member declares
[`trace.retain`](manifest.md#trace-retain), the launcher removes the project's ended formation
directories that policy expires, and names each on stderr, newest first. The exit code is
unchanged. See [Removing formation directories](roster.md#formation-retention).

```text
[mur run] retention: removed formation frm_01a106501a1d78328710ed56d19a10a6 (max_sessions)
```

---

## `mur ps`

List the capsules running on this machine, with the address each agent session answers on.

```bash
mur ps [--verbose | --json]
```

| Flag | Default | Description |
|---|---|---|
| `--verbose` | off | Name every record the listing removes, one line each, and add a summary line for every formation known only from removed records |
| `--json` | off | Print one JSON object, the [stable interface](#mur-ps-json), instead of the table. Removes nothing. Given with `--verbose`, it is a usage error, exit 2 |

`mur ps` is host-scoped, exactly like `docker ps`: a capsule deployed onto another machine writes
its [record](#running-capsule-records) on *that* machine, so it is that machine's `mur ps` that
lists it.

| Column | Width | Carries |
|---|---|---|
| `SESSION` | 36 | The full session id, never abbreviated, so it can be copied into the next command |
| `CAPSULE` | 24 | `name@version` from the manifest the session was launched from |
| `STATUS` | 12 | `running` or `unreachable` |
| `DETACHED` | 8 | `yes` when the capsule outlives the window that launched it, `no` when it dies with it |
| `UPTIME` | 9 | `HH:MM:SS` since the session started, prefixed `Nd ` past a day |
| `FORMATION` | 36 | The full formation id of a [member](#mur-run-formation), `-` for a session in no formation. Present only when [a record that keys the listing names a formation](#mur-ps-formations) |
| `URL` | — | The `host:port` the capsule's A2A door is bound to; `-` for a script capsule, which binds no door |

```text
SESSION                               CAPSULE                   STATUS        DETACHED  UPTIME     URL
ses_019f01a940ce7761854e768ecbe3d399  my-worker@0.1.0           running       yes       00:14:02   localhost:41235
ses_019f0193c7d871a5b2e30ff41a7c0ce2  my-agent@0.2.0            unreachable   no        01:03:55   localhost:41102
```

A machine running nothing prints one line and exits 0:

```text
no running capsules
```

An absent `~/.murmur/running/` and an empty one are the same fact about the machine, and read the
same way. A `~/.murmur/running/` that cannot be read — a file where the directory belongs, or a
directory this user may not list — is neither: `mur ps` prints nothing on stdout and fails with
[`E-RUN-028`](diagnostics.md#e-run-028).

Listing also prunes the directory: `mur ps` removes the record of every capsule whose process is
gone, and every file in the directory that is neither a readable record nor
[a record an older `mur` wrote](#running-capsule-records). What it removed is printed on stderr,
before the table. A read that removes nothing prints nothing on stderr.

A record an older `mur` wrote is left in place, counted in no summary, and named on stderr ahead of
any `pruned` line, with or without `--verbose`. Stop that capsule with the `mur` that started it,
then delete the file once that capsule is gone; `mur ps` never deletes it:

```text
skipped: /home/me/.murmur/running/ses_019f0193c7d871a5b2e30ff41a7c0ce1.json — a record an older mur wrote, which this mur cannot read; it is left in place, so stop that capsule with the mur that started it, then delete this file once that capsule is gone
```

| Mode | Stderr |
|---|---|
| Default | One line counting every removal |
| `--verbose` | One `pruned:` line per removal |

```text
pruned 302 stale records; mur ps --verbose names each
```

With `--verbose`, a removed record names its session and the [reason](#mur-ps-verification), a
formation member's line ends with its formation, and an unreadable file is named by its path:

```text
pruned: ses_019f0193c7d871a5b2e30ff41a7c0ce2 — no process holds pid 48213
pruned: ses_019f0193c7d871a5b2e30ff41a7c0ce3 — no process holds pid 48214 (formation frm_019f01a93ff27c1e9a3b5d0c4e8f2a61)
pruned: /home/me/.murmur/running/ses_019f0193c7d871a5b2e30ff41a7c0ce4.json — not a readable record
```

Exit codes:

- `0` — the records were read, whether or not any row was printed
- `1` — `~/.murmur/running/` could not be read ([`E-RUN-028`](diagnostics.md#e-run-028))

### What each row was verified against { #mur-ps-verification }

Every record is put through all three layers described under
[A record is a hint](#running-record-is-a-hint) before its row is printed, and what the layers say
decides both the `STATUS` column and whether the record survives the read.

| Layers | `STATUS` | The record | Reason on the `pruned:` line |
|---|---|---|---|
| All three pass | `running` | Kept | — |
| A script capsule's record: the process is the one that wrote it | `running` | Kept | — |
| The process is the one that wrote the record; the door did not answer | `unreachable` | Kept | — |
| A process holds the process id and its start time could not be read | `unreachable` | Kept | — |
| No process holds the process id | No row | Unlinked | `no process holds pid N` |
| The process holding the process id started at another time | No row | Unlinked | `pid N is held by a process that started at another time` |

Neither a quiet door nor a start time that could not be read is evidence that the process is gone,
and unlinking the record would throw away the only handle anyone has on something still running. A
capsule's door is served apart from its turns, so a capsule busy with a turn still reads `running`.
A capsule whose process is alive reads `unreachable` when:

- the process is suspended, for example by `SIGSTOP` or a debugger
- the host is too loaded to schedule the capsule within the probe's deadline
- the capsule's runtime has every thread it serves requests on occupied

Rows are sorted by session id descending — the same order [`@N` counts in](#session-addresses) —
so the first row is what `@1` names. When a formation is listed, its members are kept together, so
past the first row count `@N` by session id, not by row.

### `mur ps --json` { #mur-ps-json }

List the same capsules as the table, as one pretty-printed JSON object, and remove nothing.

```bash
mur ps --json
```

```json
{
  "capsules": [
    {
      "session_id": "ses_019f01a9c3e47d1a9b2c3d4e5f6a7b8c",
      "status": "running",
      "url": "localhost:41235",
      "pid": 48213,
      "process_start": "9123456",
      "capsule_name": "planner",
      "capsule_version": "0.1.0",
      "workdir": "/home/me/proj",
      "records_dir": "/home/me/.murmur/records/home/me/proj/ses_019f01a9c3e47d1a9b2c3d4e5f6a7b8c",
      "outlives_launcher": true,
      "started_at": "2026-10-20T09:12:44Z",
      "formation_id": "frm_019f01a93ff27c1e9a3b5d0c4e8f2a61",
      "formation_member": "planner",
      "formation_entry": true
    }
  ],
  "formations": [
    {
      "formation_id": "frm_019f01a93ff27c1e9a3b5d0c4e8f2a61",
      "entry_member": "planner",
      "listed": 1,
      "ended": 1,
      "gone_without_ending": 1,
      "not_listed": [
        {
          "session_id": "ses_019f01a9b1d27c3e8f0a4b5c6d7e8f90",
          "formation_member": "worker",
          "reason": "gone_without_ending",
          "record_kept": true
        },
        {
          "session_id": "ses_019f01a940ce7761854e768ecbe3d399",
          "formation_member": "reviewer",
          "reason": "ended",
          "record_kept": false
        }
      ],
      "searched_roots": 3,
      "unreadable_roots": 0
    }
  ]
}
```

| Key | Type | Meaning |
|---|---|---|
| `capsules` | array | One entry for each record `mur ps` would print a row for, sorted by session id descending. Empty when nothing runs, and when `~/.murmur/running/` is absent or empty |
| `capsules[].session_id` | string | The session this record is for |
| `capsules[].status` | string | `running` or `unreachable`: the `STATUS` column `mur ps` prints for this record, from the [same three layers](#mur-ps-verification), door probe included for an agent session |
| `capsules[].url` | string or `null` | The `host:port` the A2A door is bound to, with no scheme. `null` for a script capsule, which binds no door |
| `capsules[].pid` | integer | The process running the session |
| `capsules[].process_start` | string | That process's start time, an opaque token local to this machine |
| `capsules[].capsule_name` | string | `name:` from the manifest the session was launched from |
| `capsules[].capsule_version` | string | `version:` from that manifest |
| `capsules[].workdir` | string | The session's [work folder](workdir.md#work-folder), as the record holds it |
| `capsules[].records_dir` | string | The session's [records directory](workdir.md#records-directory) |
| `capsules[].outlives_launcher` | boolean | Whether the capsule [survives the window that launched it](#outlives-launcher) |
| `capsules[].started_at` | string | When the session started, RFC 3339 UTC, as the record holds it |
| `capsules[].formation_id` | string or `null` | The formation this session is a member of. `null` for a session in no formation |
| `capsules[].formation_member` | string or `null` | The member's roster name, set only for a member [`mur run --roster`](#mur-run-formation) launched. `null` otherwise |
| `capsules[].formation_entry` | boolean | `true` for the [entry member](roster.md#entry-member) of a formation, `false` for every other session |
| `formations` | array | One entry for each formation an entry of `capsules` names, in the order of that formation's first entry in `capsules`. Empty when no entry of `capsules` names a formation. A formation known only from records whose process is gone has no entry |
| `formations[].formation_id` | string | The `frm_` id |
| `formations[].entry_member` | string or `null` | The entry member's roster name, from the record in this read that says it is the entry member: an entry of `capsules`, else a record of the formation whose process is gone. `null` when no record in this read says so |
| `formations[].listed` | integer | How many entries of `capsules` carry this `formation_id` |
| `formations[].ended` | integer | How many entries of `not_listed` have `reason: "ended"` |
| `formations[].gone_without_ending` | integer | How many entries of `not_listed` have `reason: "gone_without_ending"` |
| `formations[].not_listed` | array | Every member of this formation this read found that has no entry in `capsules`, sorted by session id descending: each record of the formation whose process is gone, and each session in the [session roots](#mur-ps-session-roots) whose trace's `session_start` names the formation and that has no record |
| `formations[].not_listed[].session_id` | string | The member's session |
| `formations[].not_listed[].formation_member` | string or `null` | The roster name: the record's `formation_member` when the record is kept and names one, else the trace's `session_start.formation_member`. `null` when neither names one, as for a member's delegated child |
| `formations[].not_listed[].reason` | string | `ended`: the member's trace holds a `session_end`. `gone_without_ending`: no `session_end` was found — the member was killed outright, its trace could not be read, or it never recorded one |
| `formations[].not_listed[].record_kept` | boolean | `true` when the member's record is on disk and its process is gone: the record plain `mur ps` removes and counts as `pruned now` |
| `formations[].searched_roots` | integer | [Session roots](#mur-ps-session-roots) that were listed |
| `formations[].unreadable_roots` | integer | Session roots that exist and could not be listed |

A `formations` entry counts what this read found and never says a formation is complete. There
is no key for a formation's total member count: this read does not consult the roster, so a member
that left neither a record nor a trace in a searched session root is counted nowhere.

A record's door token and credentials are never printed.

| Record | `mur ps --json` | Plain `mur ps` |
|---|---|---|
| All three layers pass | Listed, `running` | Listed, `running` |
| Process alive, door quiet or start time unreadable | Listed, `unreachable` | Listed, `unreachable` |
| Process gone | Left out, record kept; a formation member is counted in its formation's `not_listed` with `record_kept: true` | Left out, record removed; a formation member is counted as `pruned now` |
| File that is not a readable record | Kept | Removed |
| A record an older `mur` wrote | Kept, named on stderr as a `skipped:` line | Kept, named on stderr as a `skipped:` line |

A missing `~/.murmur/running/` is not created. Stderr carries only the `skipped:` lines.

These keys are a stable interface. Each keeps its name, type and meaning. New keys may be added, and
a consumer ignores keys it does not know.

| Exit | When |
|---|---|
| `0` | The records were read, whether or not any capsule is listed |
| `1` | [`E-RUN-028`](diagnostics.md#e-run-028): `~/.murmur/running/` exists and cannot be listed, or `HOME` cannot locate it |
| `2` | `--json` and `--verbose` were given together |

A failure prints nothing on stdout.

### Formations { #mur-ps-formations }

When a record that keys the listing carries a formation id, the listing changes in three ways.
When none does, the output is the plain listing above.

| Mode | Records that key the listing |
|---|---|
| Default | Every listed record |
| `--verbose` | Every listed record, and every record this read pruned |

1. The `FORMATION` column appears between `UPTIME` and `URL`.
2. Rows are grouped. A formation's listed members form one group, and a session in no formation
   is a group of one. Groups are ordered by their newest session, newest first, and rows within a
   group by session id descending. The first row is still the newest session.
3. After the table — or after `no running capsules` — come a blank line and one summary line per
   formation: listed formations in row order, then, with `--verbose`, formations known only from
   records pruned in this read.

```text
SESSION                               CAPSULE                   STATUS        DETACHED  UPTIME     FORMATION                             URL
ses_019f01a9b1d27c3e8f0a4b5c6d7e8f90  researcher@0.1.0          running       yes       00:02:11   frm_019f01a93ff27c1e9a3b5d0c4e8f2a61  localhost:41873
ses_019f01a940ce7761854e768ecbe3d399  writer@0.1.0              unreachable   yes       00:02:14   frm_019f01a93ff27c1e9a3b5d0c4e8f2a61  localhost:41235
ses_019f01a95a0b7e21a3c4d5e6f7a8b9c0  my-agent@0.2.0            running       no        00:02:13   -                                     localhost:41102

formation frm_019f01a93ff27c1e9a3b5d0c4e8f2a61: 2 listed (1 running, 1 unreachable), 1 pruned now; not listed: 1 ended
```

A summary line counts what it found and never reports a formation as complete. It reads:

```text
formation <id>: <L> listed (<statuses>)[, <P> pruned now][; <not-listed>][; <U> session root(s) could not be read]
```

| Part | Says |
|---|---|
| `<L> listed (<statuses>)` | How many of the formation's members have a row, as `<n> running` and `<n> unreachable`, each only when non-zero. With no row, `0 listed` and no parentheses |
| `, <P> pruned now` | Member records this read removed. Only when non-zero |
| `; not listed: <n> ended, <n> with no record` | Members found in the [session roots](#mur-ps-session-roots) that had no record in this read. `ended` traces hold a `session_end`; `with no record` traces do not — a member killed outright, or one whose record was never written. Each count appears only when non-zero |
| `; no other member found in <k> session root(s)` | Replaces `not listed` when the session roots hold no member beyond the ones with a record |
| `; <U> session root(s) could not be read` | Session roots that exist and could not be listed. Only when non-zero |

The same counts are in [`mur ps --json`](#mur-ps-json)'s `formations` entry. For the same records,
read with `--json` first, since it removes nothing, and plain `mur ps` second:

| Summary line part | `formations[]` in `mur ps --json` |
|---|---|
| `<L> listed` | `listed` |
| `, <P> pruned now` | Entries of `not_listed` with `record_kept: true` |
| `not listed: <n> ended` | Entries of `not_listed` with `reason: "ended"` and `record_kept: false` |
| `not listed: … <n> with no record` | Entries of `not_listed` with `reason: "gone_without_ending"` and `record_kept: false` |
| `no other member found in <k> session root(s)` | `searched_roots`, printed when both counts above are zero |
| `<U> session root(s) could not be read` | `unreadable_roots` |

<span id="mur-ps-session-roots"></span>The session roots searched are:

- each records group holding the `records_dir` of a listed member, or of a member whose process
  is gone — the record plain `mur ps` prunes and `--json` keeps;
- each peer's records group, the one its directory under `~/.murmur/formations/<formation-id>/`
  names, whether or not a record of that peer remains — see
  [Member directories](roster.md#member-directories).

A member that ran under another root and has no record is not counted.
[`mur trace show <formation-id>`](#mur-trace-show-formation) lists the members by name.

---

## `mur stop`

End one running capsule, or every member of a formation, and report what was left behind.

```bash
mur stop <SESSION> [--timeout <SECONDS>]
mur stop <FORMATION-ID> [--timeout <SECONDS>]
```

| Argument | Default | Description |
|---|---|---|
| `SESSION` | — | A [session address](#session-addresses) naming a running capsule, or a formation id (`frm_…`) to stop every member — see [Stopping a formation](#mur-stop-formation) |
| `--timeout` | `10` | Seconds to wait after `SIGTERM` before escalating to `SIGKILL`. `0` escalates immediately, with no grace period |

Three steps, in this order:

| Step | What it does |
|---|---|
| 1. [`murmur.StopSession`](agent-card.md#stop-session) through the A2A door | Cancels every task the session still holds and reads what it leaves running, then waits up to 5 seconds for the trace to record how each cancelled task ended |
| 2. `SIGTERM` to the recorded process | Ends the capsule. An agent capsule records its remaining endings and runs its teardown first — see [`SIGTERM`](#mur-run-sigterm) |
| 3. `SIGKILL` after `--timeout` seconds | Only if the process is still there |

A cancelled task's ending is its `task_end` record, or, for a task cancelled before it started,
its `task_canceled` record with `phase: "queued"`.

A [script capsule](../concepts/capsules.md#script-capsules) has no door, so step 1 is skipped and
no `residue:` line is printed: `mur stop` begins with `SIGTERM`, which ends a script capsule at
once, with no `session_end` in its trace.

The door step is the only moment anything can ask the capsule what it was running. The record of a
detached shell command dies with the process, so the question is asked while the capsule is still
answering; the session's end in step 2 then kills the command with every other process the session
started. A delegated sub-capsule — one started by
`delegate-task` or by a [plan's `capsule` step](plans.md#when-the-task-is-cancelled) — is ended by
the cancelled task that started it, and is named too.

```text
stopped: ses_019f01a940ce7761854e768ecbe3d399
capsule: my-worker@0.1.0
signal:  SIGTERM
canceled: tsk_019ed5211c827f63a8fe4be623277c55
running: wrk_9f2a1c  detached shell  sleep 30
ended:   dlg_7b31de  delegation  worker@0.1.0
```

The `running:` and `ended:` lines are the ones [`mur cancel`](#mur-cancel) prints for the same
items.

### The three answers about what it left behind { #mur-stop-residue }

| Line | Means |
|---|---|
| `running: …` or `ended: …`, one per item | The capsule answered and named these: `running:` for a detached shell command, running when it was named and killed when the session ended; `ended:` for a delegation, whose sub-capsule the cancelled task ended |
| `residue: nothing else was left running` | The capsule answered and had nothing to name |
| `residue: unknown — the capsule could not be asked: …` | The door did not answer, and the reason says why |

A capsule that answered with nothing and a capsule that could not be asked are different facts
about the machine, so they are different lines. Both exit 0: the session was ended either way, and
only the accounting is incomplete.

One more line appears only when an ending could not be recorded — the capsule was still busy when
the wait and `--timeout` ran out, and `SIGKILL` ended it. It prints after the `canceled:` lines,
one per task:

| Line | Means |
|---|---|
| `unended: <task_id>  the trace does not record how this task ended` | The task was cancelled, but `trace.jsonl` has no ending for it |

A stop whose capsule recorded every ending prints no `unended:` line.

### There is no `--url` { #mur-stop-no-url }

Two of the three steps signal a local process id, so a URL-addressed stop could only ever perform
the first one. `mur stop --url` is refused by the argument parser rather than silently doing a
third of the job. A capsule on another machine records on *that* machine, so it is that machine's
`mur stop` that ends it.

Exit codes:

- `0` — the session was ended, whether or not its door answered
- `1` — the address named no running session ([`E-RUN-022`](diagnostics.md#e-run-022)), the
  session could not be ended and is still running ([`E-RUN-024`](diagnostics.md#e-run-024)), or
  the running-capsule records could not be read ([`E-RUN-028`](diagnostics.md#e-run-028))

`mur stop` refuses to signal a process id it cannot confirm, and no signal of any kind is sent.

| The recorded process | Refusal | The record |
|---|---|---|
| Started at another time than the host reports — the number was inherited | `E-RUN-022` | Unlinked |
| Start time could not be read | `E-RUN-024` | Kept |

### Stopping a formation { #mur-stop-formation }

An argument starting `frm_` is a formation id, the full id in the `FORMATION` column of
[`mur ps`](#mur-ps). `mur stop` ends the formation the way it ends itself: it sends `SIGTERM` to the
formation's launcher, the [`mur run --roster`](#mur-run-formation) process, which closes every
member's lifeline. Every member, the entry member included, records `formation_ended` and winds
down. No member holding a lifeline is sent a signal or called through its door.

The launcher writes no record. `mur stop` finds it through the `formation_launcher` key of its
members' [records](#running-capsule-records), and verifies its process id and start time
immediately before each signal, as for a session.

Each running member is one of three kinds:

| Member | Its record | `mur stop` |
|---|---|---|
| Started by the launcher | `formation_lifeline: true` | Signals nothing; the launcher's teardown ends it |
| Delegated sub-capsule | `spawned_by` | Signals nothing; it ends with the session that delegated to it |
| Started by hand with `MURMUR_FORMATION_ID` (warned [`W-RUN-007`](diagnostics.md#w-run-007)) | Neither key | Stops it as `mur stop <session>` would: door, `SIGTERM`, `SIGKILL` after `--timeout` |

The steps, in order:

| Step | What it does |
|---|---|
| 1. Read the records | Every record with this `formation_id` whose process is running is a member. A record whose process is gone is removed and not listed |
| 2. Signal the launcher | `SIGTERM` to the one launcher the members record, then `SIGKILL` to its process id alone after `--timeout` seconds |
| 3. Stop each member started by hand | One at a time, newest first |
| 4. Wait | Up to 25 seconds, the grace the launcher gives its own members, for every member's process to be gone. Each record is removed as its process goes |

The report, on stdout:

```text
stopped:  frm_019f01a93ff27c1e9a3b5d0c4e8f2a61
launcher: pid 48190, SIGTERM
member:   ses_019f01a95a2c7d10b3e4f5a6b7c8d9e0  coder@0.1.0  started by hand — stopped as one session below
member:   ses_019f01a940ce7761854e768ecbe3d399  planner@0.1.0  formation_ended
member:   ses_019f01a93ff27c1e9a3b5d0c4e8f2a62  reviewer@0.1.0  formation_ended

stopped: ses_019f01a95a2c7d10b3e4f5a6b7c8d9e0
capsule: coder@0.1.0
signal:  SIGTERM
residue: nothing else was left running
```

One `member:` line per member, newest session first. Each member started by hand then gets the
block `mur stop <session>` prints, after a blank line, or `error: <message>` when it could not be
ended.

| `launcher:` line | Means |
|---|---|
| `pid <pid>, SIGTERM` | The launcher exited within `--timeout` seconds of `SIGTERM` |
| `pid <pid>, SIGKILL after <timeout>s` | The launcher was still running after `--timeout` seconds and was sent `SIGKILL` |
| `none — pid <pid> had already exited, so every lifeline was already closed` | The recorded launcher had exited; nothing was signalled |
| `none — no running member records one` | No running member names a launcher: every member was started by hand or delegated |

A member's ending is the first row that applies:

| Ending | Means |
|---|---|
| `started by hand — stopped as one session below` | A member started by hand; its block follows |
| `still running` | Its process was still running when the wait ran out |
| `formation_ended` | Its trace records `formation_ended` |
| `spawner_ended` | Its trace records `spawner_ended` |
| `session_end <exit_status>` | Its trace records `session_end`, with that exit status, and neither of the above |
| `no session_end` | Its trace records no ending |

`--timeout` is the grace between `SIGTERM` and `SIGKILL` for each process `mur stop` signals
itself: the launcher, and each member started by hand. It never applies to a member holding a
lifeline. `--timeout 0` sends the launcher `SIGKILL` at once; the kernel then closes every lifeline
it held, and every member still records `formation_ended`.

Exit codes:

- `0` — every member's process is gone
- `1` — one of these:

| Code | Message | Signalled |
|---|---|---|
| [`E-RUN-022`](diagnostics.md#e-run-022) | `'<arg>' is not a formation id: …` | Nothing |
| `E-RUN-022` | `no member of formation <id> is running on this machine`, or `formation <id> is not running: <n> member record(s) named processes that are gone, and were removed` | Nothing |
| [`E-RUN-024`](diagnostics.md#e-run-024) | `formation <id> could not be ended: its members record <n> different launchers (pid <a>, pid <b>)` | Nothing |
| `E-RUN-024` | `formation <id> could not be ended: SIGTERM to its launcher, pid <pid>, was refused: …` | Nothing |
| `E-RUN-024` | `formation <id> could not be ended: its launcher, pid <pid>, was still running 5 seconds after SIGKILL`, or `… SIGKILL to its launcher, pid <pid>, was refused: …` | The launcher |
| `E-RUN-024` | `formation <id> could not be ended: <n> of its members were still running 25 seconds later: <session>, …` | The launcher and each member started by hand; the records of the members still running are kept |
| [`E-RUN-028`](diagnostics.md#e-run-028) | The running-capsule records could not be read | Nothing |

An error that follows the launcher's signal is printed after the report.

A formation id is matched in full; a part of one names nothing.

---

## `mur token` { #mur-token }

Print one door token of a running capsule that declares
[`network.authentication`](manifest.md#field-network-authentication).

```bash
mur token [<SESSION>] [--credential <NAME>]
```

| Argument | Default | Description |
|---|---|---|
| `SESSION` | `@1` | A [session address](#session-addresses) naming a running capsule |
| `--credential` | `operator` | The credential whose token to print: `operator`, or a name `network.authentication.credentials` declares |

The token is read from the session's [running-capsule record](#running-capsule-records); the door is
not asked anything, so a capsule slow to answer still has its token printed. Standard output is the
token and a newline, nothing else, so a shell substitution holds exactly the token:

```bash
MURMUR_DOOR_TOKEN=$(mur token) mur watch --url localhost:41873
```

| Code | Cause |
|---|---|
| [`E-RUN-022`](diagnostics.md#e-run-022) | The address names no running session |
| [`E-RUN-048`](diagnostics.md#e-run-048) | The session's door is public: its capsule declares no `network.authentication` |
| [`E-RUN-049`](diagnostics.md#e-run-049) | The session minted no credential by that name. The message lists the names it did mint, `operator` first |

---

## `mur auth` { #mur-auth }

Write an OAuth credential's [`oauth.NAME`](config.md#oauth) entry in `~/.murmur/config.yaml`,
sign in to it, show whether it is signed in, and sign out. A sign in is the
[state file](config.md#oauth-state-file) `~/.murmur/oauth/NAME.json`, from which a gateway keyed
`${NAME}` mints access tokens with no further step.

```bash
mur auth configure <NAME> --token-url <URL> --client-id <ID>
                          [--client-secret-ref <CREDENTIAL>] [--scope <SCOPE>]...
                          [--authorize-url <URL>] [--authorize-param <KEY>=<VALUE>]...
                          [--force] [--json]
mur auth configure <NAME> --stdin [--force] [--json]
mur auth import <NAME>
mur auth login <NAME> [--no-browser] [--port <n>] [--timeout <seconds>]
mur auth status [<NAME>] [--json]
mur auth logout <NAME>
```

Every subcommand refuses a `NAME` that is not a credential name (`[A-Z][A-Z0-9_]*`) with
[`E-AUTH-001`](diagnostics.md#e-auth-001), and refuses a malformed `oauth:` section with
[`E-CFG-007`](diagnostics.md#e-cfg-007), as `mur run` does; `configure --force` may replace the
malformed entry itself. `import` and `login` replace the whole
state file, and `logout` deletes it, while holding `~/.murmur/oauth/NAME.lock`, waiting up to 45
seconds for a refresh a running `mur` has in progress. A refused `import` or `login` leaves the
state file as it was.

No token, authorization code, PKCE verifier or `state` value is printed, put in an error or written
to any file but the state file. The one exception is the authorize URL `mur auth login` prints:
the browser must carry its `state`, which is single use and ends with the login. `mur auth` writes
no trace. The token and secret values it reads or receives are added to the [masked values](credential-masking.md#known-values).

### `mur auth configure` { #mur-auth-configure }

Writes a whole `oauth.NAME` entry in one write: the new file replaces the old one by rename, so
`mur run`, `mur doctor`, `mur auth status` and a running gateway read either the file before or
the file with the whole entry, never an entry that is half written. The entry comes from the
flags or, with `--stdin`, from one JSON object on standard input.

```bash
mur auth configure GOOGLE_CALENDAR_TOKEN \
  --token-url https://oauth2.googleapis.com/token \
  --client-id 1234567890-abc.apps.googleusercontent.com \
  --client-secret-ref GOOGLE_CLIENT_SECRET \
  --scope https://www.googleapis.com/auth/calendar.readonly \
  --authorize-url https://accounts.google.com/o/oauth2/v2/auth \
  --authorize-param access_type=offline \
  --authorize-param prompt=consent
# Wrote oauth.GOOGLE_CALENDAR_TOKEN to ~/.murmur/config.yaml
```

| Argument | Default | Description |
|---|---|---|
| `NAME` | — | The entry's name: `[A-Z][A-Z0-9_]*` |
| `--token-url` | — | Required. Written as `token_url` |
| `--client-id` | — | Required. Written as `client_id` |
| `--client-secret-ref` | none | The credential that holds the client secret, as `NAME` or `${NAME}`. Written as `client_secret: ${NAME}`; the secret itself stays under `credentials.NAME` or in the environment variable `NAME` |
| `--scope` | none | One item of `scopes`. Repeat it for each scope |
| `--authorize-url` | none | Written as `authorize_url` |
| `--authorize-param` | none | One `KEY=VALUE` pair of `authorize_params`, split at the first `=`. Repeat it for each key |
| `--stdin` | off | Read the entry from standard input instead of the flags above, which it cannot be combined with |
| `--force` | off | Replace an existing `oauth.NAME` whole: a field not given is removed, not kept |
| `--json` | off | Print one JSON object instead of the text line |

Each value must pass the [`oauth:` rules](config.md#oauth) `mur run` applies. With `--stdin`, the
object's keys are the entry's own: `token_url` and `client_id` (required), `client_secret` (a
`"${NAME}"` string), `scopes` (an array of strings), `authorize_url` and `authorize_params` (an
object of strings). Standard input is read to its end, at most 64 KiB. Giving the client id on
standard input keeps it out of the process list.

```bash
printf '%s' '{"token_url":"https://oauth2.googleapis.com/token","client_id":"1234567890-abc.apps.googleusercontent.com","client_secret":"${GOOGLE_CLIENT_SECRET}"}' \
  | mur auth configure GOOGLE_CALENDAR_TOKEN --stdin
```

| Case | Result |
|---|---|
| A missing `token_url` or `client_id`, a value the `oauth:` rules refuse, a client secret that is not a credential name, an `--authorize-param` without `=` or a key given twice, or standard input that is not one JSON object of at most 64 KiB | [`E-AUTH-007`](diagnostics.md#e-auth-007), naming the field and never the value |
| `oauth.NAME` exists, well formed or not, and no `--force` | [`E-AUTH-008`](diagnostics.md#e-auth-008) |
| Another `oauth:` entry is malformed, or `oauth:` is not a map | [`E-CFG-007`](diagnostics.md#e-cfg-007) |
| The config file cannot be read or parsed | `E-IO-003` |
| `--stdin` with a field flag | A usage error, exit status `2` |

A refused run leaves the config file as it was, or absent when there was none.

| Output | Standard output |
|---|---|
| Text | `Wrote oauth.NAME to ~/.murmur/config.yaml`, or `Replaced oauth.NAME in ~/.murmur/config.yaml` with `--force` over an existing entry |
| `--json` | `{"name": "NAME", "replaced": false, "config": "<absolute path of ~/.murmur/config.yaml>"}`; `replaced` is `true` when an existing entry was replaced |

Neither form prints a value. Exit status `0` when the entry is written; `1` when it is refused,
with the error on standard error and nothing on standard output.

The file is written whole, as by every command that changes it: comments in it are not kept. Two
commands that change `~/.murmur/config.yaml` at the same moment (`mur auth configure`,
`mur config set`, `mur beta enable`, `mur auth login --artifact`) are not serialized: each write
is whole, and the later one wins.

### `mur auth import` { #mur-auth-import }

Stores one refresh token read from standard input. The state file then holds `refresh_token`
only, so the runtime mints an access token on first use. `oauth.NAME` must exist, since the
runtime refreshes with its `token_url` and `client_id`.

```bash
printf '%s\n' "$REFRESH_TOKEN" | mur auth import GOOGLE_CALENDAR_TOKEN
# Stored a refresh token for GOOGLE_CALENDAR_TOKEN in ~/.murmur/oauth/GOOGLE_CALENDAR_TOKEN.json; mur mints an access token from it on first use
```

| Input | Result |
|---|---|
| A pipe or file | Read to its end |
| A terminal | A prompt on standard error, and the token read with echo off |
| One trailing `\n` or `\r\n` | Removed |
| Empty, not UTF-8, longer than 16 KiB, or holding whitespace or a control character | Refused with [`E-AUTH-005`](diagnostics.md#e-auth-005), quoting nothing of the input |

Exit status `0` when the token is stored; `1` otherwise. `auth import` is a
[machine command](#machine-interface): a program pipes the token in and reads the exit status.

### `mur auth login` { #mur-auth-login }

Signs in through a browser with the authorization code grant and PKCE (`S256`), receiving the
redirect on a loopback port of `127.0.0.1`.

| Argument | Default | Description |
|---|---|---|
| `NAME` | — | An `oauth.NAME` entry with an `authorize_url` |
| `--no-browser` | off | Print the URL without opening a browser |
| `--port` | `0`, any free port | The port on `127.0.0.1` the redirect comes back to. The redirect URI is `http://127.0.0.1:<port>/callback` |
| `--timeout` | `300` | Seconds to wait for the redirect. Must be at least `1` |
| `--artifact` | — | `<scope>/<name>[@<version>]`: an installed artifact whose [`auth:` block](manifest.md#artifact-auth) declares this credential on an `oauth2` method with `supplied_by: gateway`. Looked up in the current directory's project store, then the global store; without `@<version>`, the highest version installed |
| `--client-id` | — | The client id the provider gave when you registered an app with it. Needs `--artifact`; required with it when there is no `oauth.NAME` entry |

With `--artifact`, before step 1:

1. The artifact's packed `murmur.yaml` is read, and its first `oauth2` method with
   `credential: NAME` and `supplied_by: gateway` is the declaration. None is
   [`E-AUTH-006`](diagnostics.md#e-auth-006).
2. When `oauth.NAME` exists, it is used as it is and never changed. A `--client-id` that differs
   from its `client_id` is `E-AUTH-001`. One line on standard error says the existing entry is
   used.
3. When it does not, `--client-id` is required (`E-AUTH-001`), and `oauth.NAME` is written from
   the declaration: `token_url`, `authorize_url`, `authorize_params` and `scopes` when declared,
   and `client_id` from the flag. No `client_secret`; add one with
   `mur config set -g oauth.NAME.client_secret '${REF}'` when the provider needs it. The entry is
   checked by the [`oauth:`](config.md#oauth) rules before it is written, and standard error lists
   each key written with its value. A declared value the rules refuse, such as a scope holding a
   space, is `E-AUTH-006`. The file is rewritten as `mur config set -g` rewrites it: every setting
   `mur` reads is kept, and comments are not.

The entry stays when the sign in that follows fails. Without `--artifact`, login reads the entry
as it is.

1. The entry, its `authorize_url`, and the secret its `client_secret: ${REF}` names
   (`credentials.REF` in `~/.murmur/config.yaml`, then the environment variable `REF`) are looked
   up. A missing one is `E-AUTH-001`, and the hint gives the `mur config set -g` line that adds it.
2. `mur` listens on `127.0.0.1:<port>` and prints the authorize URL on standard error:
   `authorize_url` with `response_type=code`, `client_id`, `redirect_uri`, `scope` (the configured
   scopes joined by spaces; absent when there are none), `state`, `code_challenge`,
   `code_challenge_method=S256`, then every [`authorize_params`](config.md#oauth) pair.
3. Without `--no-browser`, on macOS, or on Linux with `DISPLAY` or `WAYLAND_DISPLAY` set, `open` or
   `xdg-open` is started with the URL. The URL is printed either way, so it can be opened on
   another machine that reaches the port, for example through `ssh -L <port>:127.0.0.1:<port>`.
4. The first connection to send a whole request decides the login, and the listener closes at
   once. A connection that sends no whole request head within 10 seconds, or a head over 8 KiB, is
   dropped and does not count.
5. The request must be `GET /callback` carrying exactly one `state`, the one sent. Then an `error`
   parameter, or no `code` or more than one, ends the login.
6. The code is exchanged at `token_url` by a form `POST` of `grant_type=authorization_code`,
   `code`, `redirect_uri`, `client_id`, `code_verifier` and, when the entry names one,
   `client_secret`. Deadlines are 10 seconds to connect and 30 seconds for the whole request; no
   redirect is followed and at most 64 KiB of the answer is read. An `http` `token_url` is reached
   directly, whatever `HTTP_PROXY` and `HTTPS_PROXY` say. A `2xx` answer must carry
   `access_token` and `refresh_token`.
7. The state file is written, then the browser gets its answer.

| Browser answer | When |
|---|---|
| `200`, a page saying the sign in for `NAME` finished | The state file was written |
| `400`, a page saying the sign in for `NAME` failed, and why | Any refusal after the request was read |

Both carry `Content-Type: text/html; charset=utf-8`, `Cache-Control: no-store`,
`Referrer-Policy: no-referrer` and `Connection: close`, and no `Access-Control-*` header.

Standard output is one line:

```text
Signed in to GOOGLE_CALENDAR_TOKEN. Scopes granted: https://www.googleapis.com/auth/calendar.readonly
```

The scopes are the answer's `scope`. A provider that sends none granted the scopes requested, and
the line lists those followed by `(as requested)`.

The state file holds:

| Key | Value |
|---|---|
| `refresh_token`, `access_token` | The tokens the provider sent |
| `expires_at` | Now plus the answer's `expires_in`. Absent when the answer has none |
| `refreshed_at` | Now |
| `scopes` | The scopes granted, as printed |

| Code | Cause |
|---|---|
| [`E-AUTH-001`](diagnostics.md#e-auth-001) | No `oauth.NAME`, no `authorize_url`, or a `client_secret` reference set nowhere. With `--artifact`: no entry and no `--client-id`, a `--client-id` the `client_id` rule refuses, or one that differs from the existing entry's |
| [`E-AUTH-002`](diagnostics.md#e-auth-002) | The request was not `GET /callback`, or its `state` was missing, repeated or not the one sent |
| [`E-AUTH-003`](diagnostics.md#e-auth-003) | No request arrived within `--timeout` |
| [`E-AUTH-004`](diagnostics.md#e-auth-004) | The provider refused or did not complete the sign in |
| [`E-AUTH-006`](diagnostics.md#e-auth-006) | `--artifact` cannot supply the entry: not installed, no readable `auth:` block, no `oauth2` method with `credential: NAME` and `supplied_by: gateway`, or a declared value an `oauth:` entry does not accept |
| `E-IO-003` | The port could not be listened on, or the state file could not be written |

### `mur auth status` { #mur-auth-status }

Prints one block per credential: every `oauth:` entry in the order the file lists them, or the one
`NAME` names. Exit status `0` whenever it could report; a `NAME` with no entry is `E-AUTH-001`.

```text
GOOGLE_CALENDAR_TOKEN  signed in
  scopes        https://www.googleapis.com/auth/calendar.readonly
  access token  fresh, expires 2026-12-12 10:04 UTC (in 58 min)
  refreshed     2026-12-12 09:04 UTC
```

| State file | First line | `access token` line |
|---|---|---|
| None | `not signed in`, then the commands that sign in | — |
| One the runtime does not use: not owner-only, a symlink, not a JSON object, or without `refresh_token` | `not usable:` and the reason | — |
| Marked `needs_sign_in` | `needs sign in: the provider refused the refresh token` | — |
| No `access_token` | `signed in` | `none yet; minted on first use` |
| An `access_token` expiring more than 60 seconds from now | `signed in` | `fresh, expires …` |
| An `access_token` expiring within 60 seconds, or expired | `signed in` | `expired or expiring; refreshed on next use` |
| An `access_token` with no `expires_at` | `signed in` | `expiry unknown; used until the provider refuses it` |

`scopes` shows the state file's `scopes`, else the configured scopes followed by `(configured)`.
`refreshed` is shown when the file holds `refreshed_at`. With no `oauth:` entry, one line says so.

#### `--json` { #mur-auth-status-json }

`mur auth status [<NAME>] --json` prints one JSON object on standard output, with one object under
`credentials` per credential, in the same order as the text form. With no `oauth:` entry it is
`{"credentials": []}`. A refusal prints nothing on standard output, with the error code on standard
error and exit status `1`, as the text form does.

```json
{
  "credentials": [
    {
      "name": "GOOGLE_CALENDAR_TOKEN",
      "state": "signed_in",
      "reason": null,
      "access": "fresh",
      "fresh": true,
      "expires_at": 1797069840,
      "refreshed_at": 1797066240,
      "scopes": [
        "https://www.googleapis.com/auth/calendar.readonly"
      ]
    }
  ]
}
```

Every credential object has all eight keys:

| Key | Type | Holds |
|---|---|---|
| `name` | string | The `oauth.NAME` entry's name |
| `state` | string | `not_signed_in` (no state file), `not_usable` (a state file the runtime does not use), `needs_sign_in` (marked `needs_sign_in`) or `signed_in` (any other state file) |
| `reason` | string or `null` | For `not_usable`, why the state file is not used, in the words the text form prints. Written for people, not for parsing. `null` for every other state |
| `access` | string or `null` | For `signed_in`: `none` (no access token yet), `fresh`, `expiring` (expired, or expiring within 60 seconds) or `expiry_unknown`. `null` for every other state |
| `fresh` | boolean | `true` only when an access token is held whose `expires_at` is more than 60 seconds from now |
| `expires_at` | integer or `null` | The access token's expiry, in Unix seconds, from the state file. `null` when the file holds none or the state is not `signed_in` |
| `refreshed_at` | integer or `null` | When the access token was last minted, in Unix seconds. `null` when the file holds none or the state is not `signed_in` |
| `scopes` | array of strings or `null` | The scopes the state file records as granted, as it lists them: `[]` for an empty list. `null` when the file holds no list of strings under `scopes` or the state is not `signed_in`. The configured scopes are not filled in |

Treat a `state` or `access` value you do not know as not usable.

### `mur auth logout` { #mur-auth-logout }

Deletes `~/.murmur/oauth/NAME.json`, also for a `NAME` no longer under `oauth:`. The config and the
lock file are left as they are, and the grant is not revoked at the provider: revoke it in your
account there to end it.

| State file | Standard output | Exit status |
|---|---|---|
| Present | `Signed out of NAME: removed ~/.murmur/oauth/NAME.json`, and that the provider's grant is not revoked | `0` |
| Absent | `NAME was not signed in: no ~/.murmur/oauth/NAME.json` | `0` |
| Cannot be examined, locked or removed | `E-IO-003` on standard error | `1` |

---

## `mur watch`

Stream live SSE events from a running capsule's output to stdout. The command opens a
[`murmur.WatchSession`](agent-card.md#watch-session) connection to the capsule and prints each event in a human-readable
format until the capsule closes or Ctrl+C is pressed.

```bash
mur watch [SESSION]
mur watch --url <host:port>
```

| Argument | Default | Description |
|---|---|---|
| `SESSION` | `@1` | A [session address](#session-addresses) naming a running capsule |
| `--url` | — | A capsule's address, reached without resolving anything. Conflicts with `SESSION` |

On a capsule declaring [`network.authentication`](manifest.md#field-network-authentication), a
session address presents the operator token from the [running-capsule record](#running-capsule-records),
and `--url` presents `MURMUR_DOOR_TOKEN` when it is set. A door that answers `401` or `403` fails
the command with `E-IO-003`, naming the status and `MURMUR_DOOR_TOKEN`.

The session is resolved against the [running-capsule record](#running-capsule-records) and verified
before the connection is opened.

**Ctrl-C ends the watch, not the capsule.** The capsule keeps running and keeps answering; only
this connection to it closes. On connect, `mur watch` prints one line to stderr naming the session
it is watching and saying so, which keeps stdout to SSE events alone for piping. To end the capsule
itself, use [`mur stop`](#mur-stop).

When the program reading stdout goes away, the watch ends with exit 0 at the next event it would
have printed, and the capsule keeps running. See [Piped output](#piped-output).

Output format, for a task that asks a question in `TASK_STATE_INPUT_REQUIRED` before it completes:

```text
[prompt] from: event, operator | Print hello from a script,
  then ask which branch to use.
[working]  inference turn 1
[artifact] tool: bash [ok, exit 0, 12ms] | <untrusted-content source=tool:bash>
  Exit code: 0
  Stdout:
  hello

  </untrusted-content>
[working]  inference turn 2
[input-required]  Which branch?
[answer] from: event, credential alice | main
[working]  resumed
[working]  inference turn 3
[completed]
  Done on main.
```

A status line is `[<state>]  <message>`; a task's terminal status is `[<state>]` alone, and a
completed task's answer follows it, wrapped and indented. `<state>` is murmur's word for the
[`TASK_STATE_*` name](agent-card.md#task-states) the door writes, so `TASK_STATE_INPUT_REQUIRED`
prints as `[input-required]`. Streamed model text is printed as it arrives, with nothing between
two pieces; a status, artifact or prompt line after text that did not end its line starts on a new
line. On a capsule declaring `lifecycle.conversation: threaded`, the
bracket is `[<context id> / turn <n> / <state>]`. The context id is shortened to `ctx_` and its
next 8 characters, then `...`; an id without the `ctx_` prefix shows its first 12 characters, then
`...`. Control characters in it are printed escaped.

A `[prompt]` line is the message that started a task, and an `[answer]` line the reply to a task
waiting for input, whoever sent it, read from the
[`task-prompt` frame](streaming-protocol.md#event-task-prompt). The line is
`[prompt] from: <sender> | <text>`, with later lines of the text indented by two spaces:

| Part | Printed as |
|---|---|
| `<sender>` | The message's `origin`, then `, <caller>`, then the caller's name when it has one: `event, public`, `event, credential alice`, `peer, member planner`. The launch's own task is `user` |
| Image count | ` [1 image]` or ` [<n> images]` after the sender, when the message carried images |
| No text | The line ends after the sender |
| Control characters other than newline and tab | Escaped, such as `\u{1b}` |
| Bracket under `lifecycle.conversation: threaded` | `[<context id> / prompt]` or `[<context id> / answer]`, with no turn number: a queued message belongs to a later turn than the one running |

The bracket after a tool name is the call's outcome, read from the
[`artifact` frame](streaming-protocol.md#event-artifact):

| Segment | Shown when |
|---|---|
| `ok` or `error` | Always — `error` when `isError` is true |
| `exit <n>` | The call ran a subprocess to completion |
| `<n>ms` | The frame reports a duration |
| `truncated` | The tool marked its result truncated |

A capsule whose runtime reports no outcome prints no bracket.

### Heartbeat

`mur watch` reads the capsule's [heartbeat](streaming-protocol.md#heartbeat) and discards it; no
heartbeat appears in its output, and `mur watch` keeps waiting on a quiet connection for as long as
it stays open. A pause in the output means the capsule wrote no frame: a turn waiting on an
inference call, a tool call or a shell command writes none until the call returns. What a pause in
the heartbeat itself means is under [Heartbeat](streaming-protocol.md#heartbeat) on the protocol
page.

`mur watch` does not reconnect. When the connection ends without a
[`capsule-closed`](streaming-protocol.md#event-capsule-closed) frame, it names the last
[event id](streaming-protocol.md#event-ids) it received and exits. A capsule that exits, including
one ended with [`mur stop`](#mur-stop), closes the connection without that frame:

```text
error[E-IO-003]: connection to ses_019ed2af53da75c2aefee84ee10c34af lost after event id 4 — the capsule may still be running; run mur watch again to reattach
```

Exit codes:

- `0` — the capsule closed the stream with a `capsule-closed` frame
- `1` — the session address named nothing running (`E-RUN-022`) or a script capsule
  (`E-RUN-056`), the capsule did not answer (`E-RUN-023`), the connection failed, or the
  connection was lost before the capsule closed the stream (`E-IO-003`)

---

## `mur cancel`

Stop one running task on a capsule. The capsule's session, its conversation and its queue are
untouched: queued tasks proceed, and the capsule keeps answering.

```bash
mur cancel <SESSION> <TASK_ID>
mur cancel --url <host:port> <TASK_ID>
```

| Argument | Default | Description |
|---|---|---|
| `SESSION` | — | A [session address](#session-addresses) naming a running capsule |
| `TASK_ID` | — | The `tsk_` id `SendMessage` returned, or the one `GetTask` reports |
| `--url` | — | A capsule's address, reached without resolving anything. Takes the place of `SESSION` |

| Environment variable | Read by | Holds |
|---|---|---|
| `MURMUR_DOOR_TOKEN` | `mur cancel --url`, `mur watch --url` | A door token [`mur token`](#mur-token) printed, presented as `Authorization: Bearer` to a capsule declaring [`network.authentication`](manifest.md#field-network-authentication). A session address reads the operator token from the [running-capsule record](#running-capsule-records) instead |

A door that answers `401` or `403` fails the command with `E-IO-003`, naming the status and
`MURMUR_DOOR_TOKEN`.

The in-flight inference call is dropped rather than waited out, and the task reaches the terminal
state `canceled`. What the task had in flight is named in the output, one line each:

| Line | Item | What the cancel did to it |
|---|---|---|
| `running:` | A detached shell command | Nothing: it runs until it finishes or its session ends, which kills it |
| `ended:` | A sub-capsule the task delegated to, through `delegate-task` or a [plan's `capsule` step](plans.md#when-the-task-is-cancelled) | Ended it, with the task. A plan stops with it, and runs none of its remaining steps |

```text
task:    tsk_0199c4e2f1b7712a9d3e4f5061728394
state:   canceled
running: wrk_9f2a1c  detached shell  sleep 30
ended:   dlg_7b31de  delegation  worker@0.1.0
```

The `state:` line is the task's state in murmur's word, mapped from the
[`TASK_STATE_*` name](agent-card.md#task-states) the door answers; a value that is no A2A v1.0
state is printed as sent.

Cancelling a task that has already reached `completed`, `failed`, `rejected` or `canceled` changes
nothing. The door answers [`-32002`](agent-card.md#errors), and the command prints the state the
task ended in, names no residue, and exits `0`:

```text
task:    tsk_0199c4e2f1b7712a9d3e4f5061728394
state:   completed
nothing to cancel: the task had already ended
```

A task id the capsule never held fails the command with `E-IO-003`:
`cancel of <id> failed: Task not found`.

Exit codes:

- `0` — the capsule holds this task; the line printed says what state it is in
- `1` — the capsule does not hold this task id, the session address named nothing running
  (`E-RUN-022`) or a script capsule (`E-RUN-056`), or the capsule did not answer (`E-RUN-023`)

---

## `mur control`

Show or change what a running capsule's [`control:`](manifest.md#field-control) block lets a
controller change, over its [control surface](control-surface.md).

```bash
mur control show [SESSION] [--json]
mur control set <SETTING> <VALUE> [SESSION]
mur control secret <NAME> [SESSION]
mur control forget <NAME> [SESSION]
```

| Subcommand | Does |
|---|---|
| `show` | Lists the declared settings with their current values, and the declared secrets with whether each is set |
| `set` | Changes a declared setting from the capsule's next inference call |
| `secret` | Supplies a declared secret's value, read from standard input |
| `forget` | Drops a declared secret's value, so its gateway's keyed requests are refused again |

| Argument | Default | Description |
|---|---|---|
| `SESSION` | `@1` | A [session address](#session-addresses) naming a running capsule |
| `SETTING` | — | A setting `control.settings` declares, e.g. `inference.max_tokens` |
| `VALUE` | — | The new value. Sent as JSON when it parses as JSON, as a string otherwise; the capsule decides what the setting takes |
| `NAME` | — | A secret `control.secrets` declares |
| `--json` | off | `show` only: print the control surface's JSON as it answered |

Each subcommand resolves `SESSION` through its running record, reads the control token beside it,
and makes one request to the capsule. There is no `--url`: the token is found only through the
record.

`mur control secret` reads the value from standard input and strips exactly one trailing `\n` or
`\r\n`. On a terminal it prompts `value for NAME: ` on stderr and turns echo off for the read,
restoring it on return, `SIGINT`, `SIGTERM` or `SIGHUP`. The value is sent only when the capsule is
reached over loopback; the control surface refuses it otherwise.

Output:

```text
$ mur control show
session:  ses_0199c4e2f1b7712a9d3e4f5061728394
settings:
  inference.max_tokens   4096
secrets:
  CARD_TOKEN             not set

$ mur control set inference.max_tokens 2048
setting:  inference.max_tokens
previous: 4096
value:    2048
applies:  next inference call

$ printf '%s\n' "$CARD_TOKEN_VALUE" | mur control secret CARD_TOKEN
secret: CARD_TOKEN
set:    yes (new)

$ mur control forget CARD_TOKEN
secret: CARD_TOKEN
set:    no
```

`set:` reads `yes (replaced)` when a value was already held. Neither the token nor a secret value
appears in any output or error.

Exit codes:

- `0` — the control surface accepted the request
- `1` — the session has no control surface or the surface refused the request (`E-RUN-042`, which
  states the HTTP status and the surface's reason), the session address named nothing running
  (`E-RUN-022`) or a script capsule (`E-RUN-056`), or the capsule did not answer (`E-RUN-023`)

---

## `mur deploy run`

Upload the `mur` binary and capsule files to an existing VM via SSH, start the capsule, and print the public A2A endpoint. The VM must already exist and be reachable via SSH — `mur deploy run` never provisions or terminates VMs on your behalf.

```bash
mur deploy run --host <ip> [--ssh-user <user>] [--ssh-key <path>]
               [--manifest <path>] [--workdir <path>] [--mur-binary <path>]
               [--roost-binary <path>] [--env KEY=VALUE] [--env-file <path>] [--deploy-platform <platform>]
               [--no-precompile] [--port <n>] [--json] [--replace] [--allow-exit]
               [--reach-check <command>] [--accept-host-key <SHA256:fingerprint>]
```

| Flag | Default | Description |
|---|---|---|
| `--host` | — | IP address, DNS name or SSH config alias of the target VM (required). Every `ssh` and `scp` logs in to it as given; the capsule's URL names the address your ssh config gives it, see [The capsule's URL](#deploy-url) |
| `--ssh-user` | `root` | SSH login user on the VM: `root`, or a user with passwordless `sudo`. AWS, GCP and Azure Ubuntu images log in as `ubuntu` |
| `--ssh-key` | — | Path to SSH private key; uses SSH agent if omitted |
| `--manifest` | `./murmur.yaml` | Path to the capsule manifest to deploy |
| `--workdir` | — | Local directory to upload as the capsule's working directory |
| `--mur-binary` | — | Path to a `mur` binary for `--deploy-platform` to upload. When omitted, the release named by [`deploy.mur_version`](manifest.md#field-deploy) in the manifest (or the running `mur` version) is downloaded from GitHub and cached at `~/.murmur/bin/mur-{version}-{platform}` |
| `--roost-binary` | `mur-roost` beside `--mur-binary`; without `--mur-binary`, the same release's `mur-roost`, cached at `~/.murmur/bin/mur-roost-{version}-{platform}` | Path to a `mur-roost` binary for `--deploy-platform`, uploaded only for a capsule that declares [`capabilities.spawn.allow`](manifest.md#field-capabilities); ignored for any other capsule. See [A capsule that spawns](#deploy-spawn) |
| `--env` | — | Environment variable in `KEY=VALUE` format; repeat for multiple vars |
| `--env-file` | — | Path to a `.env` file of `KEY=VALUE` lines, `#` comments ignored. Takes precedence over the `.env` beside the manifest, which is loaded when neither `--env` nor `--env-file` is given |
| `--deploy-platform` | `linux-x86_64` | Platform of the VM; picks the `mur` binary uploaded to it |
| `--no-precompile` | off | Skip compiling the uploaded WASM artifacts on the target; they compile on the capsule's first launch instead |
| `--port` | the manifest's [`network.internal_port`](manifest.md#field-network), else one the OS assigns | Port the capsule is published on, 1–65535, passed to the target's `mur run` as `--port`. Set it to open the cloud firewall before deploying. The port is printed either way |
| `--json` | off | Print one JSON object on stdout and draw no progress |
| `--replace` | off | Take over every deployment the host holds, and every one `~/.murmur/deployments.json` holds for `--host`, whatever `--host` either deploy used. They keep running through the uploads and are stopped just before step 7 installs this deploy. Only once this deployment is recorded are they torn down, as [`mur destroy`](#mur-destroy) does (records copied to this machine first), logging in with this deploy's `--ssh-user` and `--ssh-key`, keeping `/usr/local/bin/mur`, `/root/.murmur/`, `route_localnet`, and the port forwarding and `ufw` rule of a port this deployment now uses. This machine's record of each is then removed, under whatever host name it was made. A deploy that fails after stopping them starts them again on the `mur` they ran; see [A failed or interrupted deploy](#deploy-failure). Without it, a deploy to a host that holds a deployment is refused with `E-DEPLOY-012` (step 1 or step 5) |
| `--allow-exit` | off | The capsule is meant to end on its own: skip the [`W-DEPLOY-003`](diagnostics.md#w-deploy-003) lifecycle warning |
| `--reach-check` | — | A command run once with `sh -c` on this machine in place of deploy's own probe of the URL from here, for a capsule served on a network this machine is not on. It gets `MUR_DEPLOY_URL` (the [capsule's URL](#deploy-url)), `MUR_DEPLOY_HOST` (the URL's host) and `MUR_DEPLOY_PORT`. Exit `0` means the capsule is reachable; any other exit, or none within 60 s, fails the deploy with `E-DEPLOY-015`. It gets no input, so it cannot prompt. Its stdout is discarded; up to its last 20 stderr lines are quoted in the error, `error[` lines first, each line whole. Must not be empty |
| `--accept-host-key` | — | Trust the SSH host key the host presents in place of the one pinned for it, when its fingerprint is this one: `SHA256:` followed by 43 characters, as `ssh-keygen -lf` prints it. A host that presents another key is refused with `E-DEPLOY-016`. See [The host's SSH key](#deploy-host-key) |

**Output.** On success, standard output says where the capsule is, in one of three forms. On
failure it carries nothing; the `error[…]` line goes to stderr. Warnings, `W-SEC-032` among them,
always go to stderr.
{: #mur-deploy-run-output }

| Standard output | Form | `door:` line |
|---|---|---|
| `--json` | One line, a JSON object; no progress is drawn | stderr |
| Not a terminal: a pipe, a file, CI | Three plain lines: `url:`, `port:`, `deployment:` | stdout, after the three lines |
| A terminal | The summary box, after the progress steps | stdout, after the box |

The `--json` object, keys in this order:

| Key | Type | Value |
|---|---|---|
| `deployment_id` | string | The full deployment ID, `dep_` + UUID v7, as `~/.murmur/deployments.json` stores it |
| `host` | string | `--host` as given |
| `port` | number | The published port |
| `url` | string | The public A2A endpoint, the [capsule's URL](#deploy-url) |

```json
{"deployment_id":"dep_01954a3b7c2d7e8f9a0b1c2d3e4f5a6b","host":"1.2.3.4","port":9000,"url":"http://1.2.3.4:9000"}
```

The plain lines:

```
url:        http://1.2.3.4:9000
port:       9000
deployment: dep_01954a3b7c2d7e8f9a0b1c2d3e4f5a6b
```

The box:

```
  ┌──────────────────────────────────────────────────────┐
  │  ∞  my-agent                                         │
  │                                                      │
  │  url         http://1.2.3.4:9000                     │
  │  port        9000                                    │
  │  deployment  dep_01954a3b7c2d7e8f9a0b1c2d3e4f5a6b    │
  │  time        42s                                     │
  └──────────────────────────────────────────────────────┘
```

| Row | Description |
|---|---|
| `url` | Public A2A endpoint, the [capsule's URL](#deploy-url). Use for `SendMessage`, `GetTask`, and `/.well-known/agent-card.json` |
| `port` | The published port |
| `deployment` | The full deployment ID, as [`mur deploy ls`](#mur-deploy-ls) lists it; `mur destroy` accepts any unambiguous prefix |
| `time` | Elapsed wall-clock seconds |

To script against a deploy, use `--json`: its object is the stable interface, registered as
`deploy run --json` in [`mur version --json`](#machine-interface). The box and the plain lines are
for people.

**Deployment flow:**

1. Validate `--manifest`, `--workdir`, `--mur-binary` and every `--env` entry (no network calls). Refuse with `E-DEPLOY-012` when `~/.murmur/deployments.json` already holds a deployment whose `ip` is exactly `--host`, naming each one's ID and URL, unless `--replace` is given; nothing is sent to the host. This match is on the literal `--host` string and is a first check only: step 5 asks the host itself, whatever name reaches it. Then check the manifest's [`lifecycle`](manifest.md#idle-timeout): when it ends the capsule on its own — every combination but `task_acceptance: queue` with `after_task: sleep` — print [`W-DEPLOY-003`](diagnostics.md#w-deploy-003) on stderr, unless `--allow-exit` is given; the deploy continues
2. Resolve every declared artifact, and the `mur` binary for `--deploy-platform`. For a capsule that declares `capabilities.spawn.allow`, also resolve what [A capsule that spawns](#deploy-spawn) adds, from the global store, and the `mur-roost` binary; a missing piece is refused before anything is sent. Then resolve each driver choice's output cap, context window and input budget as `mur run` does when it stages the capsule, from each driver's bundled `murmur.yaml` in the local store. A refusal has `mur run`'s own code ([`E-RUN-052`](diagnostics.md#e-run-052), `E-RUN-054`, `E-RUN-055` or [`E-RUN-068`](diagnostics.md#e-run-068)) and ends with `nothing was sent to <host>`
3. Open the deploy's one [SSH connection](#deploy-ssh-connection), which carries every later step, and check the host's SSH key on it before any command, as [The host's SSH key](#deploy-host-key) describes: a host that presents a key other than the one this machine trusts for it is refused with `E-DEPLOY-016`, and nothing is sent to it. Then wait up to 30s for the login to work. A host that does not answer fails with `E-DEPLOY-003` beginning `host unreachable`. A login the server refuses fails with `E-DEPLOY-003` beginning `login refused`, quoting what the server said and naming the `--ssh-user` to try; a login that accepts the key but does not run deploy's command fails at once. Deploy authenticates with a key (`--ssh-key` or the ssh agent) and never prompts for a password
4. Check that the login user is `root` or can run `sudo -n` without a password. Any other user is refused with `E-DEPLOY-009` before anything is uploaded. For a user that is not root, every later command that needs root runs through `sudo`
5. Check that the VM runs a systemd system manager: `/run/systemd/system` exists and `systemctl` is on its `PATH`. A VM without one is refused with `E-DEPLOY-008` before anything is uploaded. Then list, with one read-only command as root, the deployments the VM holds, whatever `--host` and whatever machine deployed them:

    | Found on the VM | Means | Port `--replace` removes the rules of |
    |---|---|---|
    | A [host ledger](#deploy-host-ledger) entry `/root/.murmur-deploy/<deployment ID>/` with `deployment.json` | A deploy that succeeded | The one `deployment.json` names |
    | A ledger entry without `deployment.json` | A deploy that did not finish: killed after step 7, or whose cleanup could not remove everything | The entry's `ufw-port`, else unknown |
    | A unit file `/etc/systemd/system/mur-dep_*.service`, or a loaded `mur-dep_*.service` unit, working in a `/root/mur-*` directory, with no ledger entry | A deployment by a `mur` older than the host ledger | This machine's record, else unknown |
    | Only `mur-<deployment ID>-roost.service` | What is left of a spawning deployment's `mur-roost` | As above |

    A deployment counts whether or not its capsule runs: stopped, `failed` and ended on purpose count as much as running. Then:

    - Without `--replace`, a VM that holds any deployment is refused with `E-DEPLOY-012`, naming each one's ID, whether it runs, its port and the `--host` it was deployed as when known, whether this machine has a record of it and under which host name, and whether its deploy did not finish. Nothing on the VM was changed
    - An answer that cannot be read is refused with `E-DEPLOY-003`; nothing on the VM was changed
    - With `--replace`, each, with this machine's records for `--host`, is taken over: nothing of it changes yet, and it keeps running through step 6. One recorded here under a provider other than `manual` is refused with `E-DEPLOY-013`
6. Upload the `mur` binary, `mur-roost` for a capsule that spawns, the manifest, the files it references, the optional workdir and every artifact into a fresh directory `~/.mur-deploy-<random>` in the login user's home. The directory is removed when the deploy ends, and one left by a deploy that was killed more than a day ago is removed by the next. A declared `local/` artifact missing from the local stores is refused without asking a source. The binary is uploaded only when `/usr/local/bin/mur` on the VM is not already the same file. It counts as the same file when it is:

    - a regular file, not a symlink
    - owned by root, mode `755`
    - of the same SHA-256 as the binary this deploy uses: `--mur-binary`, or the [downloaded release](#deploy-mur-binary)

    A deploy that keeps it says so: on a terminal its progress line reads `mur binary  unchanged, not uploaded`; otherwise one stderr line names the host, `/usr/local/bin/mur` and the first 12 hex characters of the SHA-256. A VM without `sha256sum`, or a check that fails, gets the upload. To force an upload, change or remove `/usr/local/bin/mur` on the VM
7. With `--replace`, first stop the deployments step 5 took over: `systemctl stop` of each one's `mur-<deployment ID>.service`, then its `mur-<deployment ID>-roost.service`, those that run. Their unit files, enablement, files, rules, ledger entries and records stay as they are. When this deploy installs the binary, `/usr/local/bin/mur` is first copied to `/root/.murmur-deploy/mur.kept.<id>`. Each artifact file of the upload that the VM's store already holds with other bytes, such as an artifact rebuilt under the same version, is first copied from the store to `/root/.murmur-deploy/store.kept.<id>/`, laid out as the store is. A unit that cannot be stopped, or a copy that fails, stops the deploy with `E-DEPLOY-013` before anything is installed, and every unit it stopped is started again. Then install the upload as root: the binary at `/usr/local/bin/mur` when it was uploaded, the capsule's files in `/root/mur-<id>/` (`<id>` being the last six hex characters of the deployment ID), and the artifacts in the VM's global store, `/root/.murmur/artifacts/<scope>/<name>/<version>/`. Create the deployment's [state directory](#deploy-state-dir) `/root/mur-<id>-state/`, mode `700`, and place `mur-roost` in it, mode `755`, for a capsule that spawns. First, before anything is created, deploy notes in the [host ledger](#deploy-host-ledger) what it is about to create. A kept binary is then checked against its SHA-256 once more; when it changed since step 6, the deploy fails with `E-DEPLOY-003` and nothing is placed
8. Write the environment variables to `/root/mur-<id>/.env`, mode `600`, when there are any; they travel as a file, never on a command line
9. Run [`mur precompile --json --workdir /root/mur-<id>`](#mur-precompile) on the VM over every uploaded artifact but the capsules of a [capsule that spawns](#deploy-spawn), with the `.env` exported; skipped under `--no-precompile` or when the capsule declares no artifacts
10. Ask the VM's `mur` whether `mur run` takes the flags the capsule's service needs (`mur run <flag> --help`), then write the service's first unit file and start it, as [The capsule's service](#deploy-service) describes. For a capsule that spawns, its `mur-roost` service is started first and must answer, as [A capsule that spawns](#deploy-spawn) describes:

    | Flag | Asked when | A `mur` that does not take it |
    |---|---|---|
    | `--port 1` | `--port` is given | Refused with `E-DEPLOY-011` before anything starts |
    | `--port 1` | No `--port` and no `network.internal_port`: the OS assigns the port | [`W-DEPLOY-005`](diagnostics.md#w-deploy-005); the port is not pinned in step 13 |
    | `--door-key-file /root/mur-<id>-state/door.key` | The manifest declares [`network.authentication`](manifest.md#field-network-authentication) | [`W-DEPLOY-005`](diagnostics.md#w-deploy-005); the unit runs without it, and a restart mints new tokens |
11. Wait for the capsule to come up, within these bounds; a capsule that does not is stopped, see [The capsule's service](#deploy-service):

    | Check | Bound |
    |---|---|
    | The first line of `/root/mur-<id>/capsule.stdout`, the `--json` startup line; the wait ends early when the unit stops | 120 s |
    | The unit stays active after that line | 5 s |
    | The door answers an HTTP request on `127.0.0.1:<port>` on the VM; any status line counts | 5 s |

12. Parse the port from the startup line and open it with three steps, each reporting one status line. A step that fails stops the deploy, as in [A failed or interrupted deploy](#deploy-failure), unless it is `ufw`:

    | Step | Command on the VM | When it fails |
    |---|---|---|
    | `route_localnet` | `sysctl -w net.ipv4.conf.all.route_localnet=1`; an earlier value other than `1` is noted in the host ledger first | `E-DEPLOY-010`; no later step runs |
    | `iptables` | `iptables -t nat -A PREROUTING -p tcp --dport <port> -j DNAT --to-destination 127.0.0.1:<port>`, only when `iptables -t nat -C` finds no identical rule, so a redeploy on one port adds none | `E-DEPLOY-010`; no later step runs |
    | `ufw` | `ufw allow <port>/tcp`, only when `ufw status` says `Status: active`; a rule ufw reports as existing is left as it is. Skipped without a word when `ufw` is not installed or not active. A rule this deploy added is noted in the host ledger | [`W-DEPLOY-004`](diagnostics.md#w-deploy-004); the deploy continues |

    `E-DEPLOY-010` names the step, quotes its error, and gives the command to run on the VM to see why
13. Rewrite the unit file into its final form (for a capsule that spawns, the `mur-roost` unit file first), reload the system manager and `systemctl enable` the unit, so the capsule is restarted after a crash and started at boot. When the OS assigned the port, the final `ExecStart` passes it as `--port <port>`, so every later start binds the same one. The running capsule is not restarted. A command that fails stops the deploy with `E-DEPLOY-003`, as in [A failed or interrupted deploy](#deploy-failure)
14. Check that the capsule answers at the [capsule's URL](#deploy-url), the URL the deploy prints, from outside the VM:

    | Check | Passes when |
    |---|---|
    | Without `--reach-check`: probe the URL from this machine, `GET /.well-known/agent-card.json`, retried for up to 15 s | Any HTTP status line comes back |
    | With `--reach-check`: run the command on this machine | It exits `0` within 60 s |

    When it fails, deploy fails with `E-DEPLOY-015`, naming the URL and the port and what the check saw, and cleans up as in [A failed or interrupted deploy](#deploy-failure): the unit is stopped and its unit file removed, the port's rules, `/root/mur-<id>/` and the [state directory](#deploy-state-dir) are removed, and nothing is recorded. For `--reach-check` it quotes how the command ended and its stderr. For the probe from this machine it names what the last probe found, with the fix for it:

    | The last probe found | Fix the error gives |
    |---|---|
    | The URL's host does not resolve on this machine | Deploy with `--host` set to an address or a DNS name that resolves here; for an SSH config alias, give it a `HostName` that does |
    | The connection was refused or reset: a firewall on the VM or between rejects it, or the port forwarding is not in place | Allow TCP `<port>` in any firewall on the VM or between, or deploy with `--port` to a port that is open |
    | No connection in time: the port is most likely dropped by a cloud firewall or security group | Open TCP `<port>` to this machine in the cloud firewall or security group, or deploy with `--port` to a port that is open |
    | No route to the address: a private address, or a network this machine is not on | Check reachability with `--reach-check` from a machine on that network, or deploy with `--host` set to an address this machine reaches |
    | A connection, but no HTTP answer: another service on the port, or a proxy between | Check what answers on `<address>:<port>`, or deploy with `--port` to a free port |

    When `--host` is an SSH config alias, the error also says so and names the `HostName` the URL uses
15. Write `/root/.murmur-deploy/<deployment ID>/deployment.json`, mode `600`, holding `deployment_id`, `host` (this deploy's `--host`), `port` and `url`: the last command on the VM, which marks the deployment as complete for the next deploy's step 5. A failure fails the deploy with `E-DEPLOY-003`, as in [A failed or interrupted deploy](#deploy-failure)
16. Say who may call the published door:

    | Manifest | Output |
    |---|---|
    | No [`network.authentication`](manifest.md#field-network-authentication) | [`W-SEC-032`](diagnostics.md#w-sec-032) on stderr, naming the public URL |
    | `network.authentication` | `door: bearer — read a token on the target: ssh <user>@<host> /usr/local/bin/mur token` on stdout; for a login that is not root the command is `ssh <user>@<host> sudo -H /usr/local/bin/mur token`. It prints the newest running session's operator token, which every restart of the capsule keeps. No token leaves the VM |

17. Persist to `~/.murmur/deployments.json` with status `running`. With `--replace`, then tear down each deployment step 5 took over, as [`mur destroy`](#mur-destroy) does without its shared step, through this deploy's login, printing the same lines before the output (on stderr under `--json`), and remove `/root/.murmur-deploy/mur.kept.<id>` and `/root/.murmur-deploy/store.kept.<id>/`. Its records are copied to `~/.murmur/records/deployments/<deployment ID>/`, also for a deployment this machine has no record of. When its port is this deployment's, its port forwarding stays, and its `ufw` rule stays and becomes this deployment's in the [host ledger](#deploy-host-ledger). One whose port is unknown keeps its port forwarding and `ufw` rule, and a line says so. A step that fails, a records copy included, ends the deploy with `E-DEPLOY-013`: this deployment runs and is recorded, and the message names what is left of the old one and how to remove it (`mur destroy <deployment ID>`, whose record is kept, or the `ssh` commands for one this machine has no record of, which also delete its port forwarding and `ufw` rule when its port is known and is not this deployment's)
18. Print the [output](#mur-deploy-run-output)

Artifacts are pre-staged in step 7, so the remote `mur run` finds them installed and starts without fetching anything. Step 9 compiles them with the VM's own `mur`, so the capsule's first launch loads compiled forms instead of compiling; see [Precompile on the target](#deploy-precompile).

| Measured: release `mur`, a driver and a WASM tool, 8 logical CPUs | Median of 5 deploys |
|---|---|
| Time step 9 adds | 0.52 s |
| First launch to first inference request, with step 9 | 0.20 s |
| First launch to first inference request, `--no-precompile` | 0.63 s |
| Later launches, either way | 0.20 s |

The compile moves out of the capsule's start rather than adding to it, so a deploy's total time barely changes.

The flow depends on `mur run --json` — see [`mur run`](#mur-run) for the `--json` output shape.

### The capsule's service { #deploy-service }

The capsule runs as the service `mur-<deployment ID>.service` of the VM's systemd system manager, from the unit file `/etc/systemd/system/mur-<deployment ID>.service`. It belongs to no login session, keeps running after every SSH connection to the VM ends, and runs until [`mur destroy`](#mur-destroy) removes it.

The first unit file, which step 10 starts, holds the execution properties alone:

| Property | Value |
|---|---|
| `Type` | `exec`; `mur` is the unit's only process and its main PID |
| `Delegate` | `yes`: `mur` adopts the unit's cgroup as its [delegated scope](resource-limits.md#delegated-scope) and builds the capsule's cgroups below it |
| `LimitNOFILE` | `65536` |
| `WorkingDirectory`, `Environment=HOME` | `/root/mur-<id>`, `/root` |
| `StandardOutput`, `StandardError` | `append:/root/mur-<id>/capsule.stdout`, `append:/root/mur-<id>/capsule.stderr`; every start appends |
| `ExecStart` | `/bin/sh -c '<.env export> exec /usr/local/bin/mur run --manifest <path> --workdir /root/mur-<id> --json [--contained-launch] [--door-key-file /root/mur-<id>-state/door.key] [--port <n>]'` |

It has no restart property, so the checks of step 11 see exactly one start. Step 13 rewrites it with these added:

| Section | Setting | Effect |
|---|---|---|
| `[Unit]` | `After=network-online.target`, `Wants=network-online.target` | Started after the network at boot |
| `[Unit]` | `StartLimitIntervalSec=300`, `StartLimitBurst=5` | At most 5 starts in 300 s; then the unit stays `failed` |
| `[Unit]` | `ConditionPathExists=!/root/mur-<id>-state/ended` | A capsule that ended on purpose is not started again, not at boot either |
| `[Service]` | `Restart=on-failure`, `RestartSec=2` | A capsule that crashes is started again 2 s later |
| `[Service]` | `ExecStartPre=-/bin/rm -f /root/mur-<id>-state/stop-requested` | Before every start: removes a `stop-requested` marker left by a power cut |
| `[Service]` | `ExecStartPre=-/bin/sh -c '…'` | Before every start: `sysctl -w net.ipv4.conf.all.route_localnet=1`, and the DNAT rule of step 12 unless `iptables -t nat -C` finds it, so the port is forwarded again after a reboot. A failure does not keep the capsule down; `systemctl status` shows it |
| `[Service]` | `ExecStop=`, `ExecStopPost=` | Write the `stop-requested` and `ended` markers below |
| `[Service]` | `ExecStart` | Also `--port <port>` when the OS assigned the port at the first start |
| `[Install]` | `WantedBy=multi-user.target` | Started at boot |

The unit file names paths only, never a token, a key or a `.env` value. `systemctl status mur-<deployment ID>.service` on the VM shows the deployment whether it runs, crash-looped to a stop or ended; `systemctl stop` ends every capsule process.

**What happens when the capsule ends:**
{: #deploy-restart }

| How the capsule ended | Restarted | At the next boot |
|---|---|---|
| Killed by `SIGKILL` (`kill -9`), a crash, an OOM kill, or a non-zero exit | Yes, 2 s later, at most 5 starts in 300 s | Started |
| Exit `0` systemd did not ask for: its [`lifecycle`](manifest.md#idle-timeout) ended it (`after_task: exit`, the idle window), or `kill` (`SIGTERM`) or [`mur stop`](#mur-stop) on the VM while it was idle | No; `ended` is written | Not started: `systemctl status` says the condition was not met |
| A stop systemd asked for: `systemctl stop`, a shutdown or reboot | No | Started |
| A `SIGTERM` or `mur stop` while a task runs: the session ends `canceled`, exit `1` | Yes, as a non-zero exit | Started |

A crashed capsule is back once `RestartSec` and its own startup have passed. After the fifth start in 300 s the unit stays `failed` until a person runs `systemctl reset-failed` and `systemctl start`, or redeploys with `--replace`; [`mur deploy ls`](#mur-deploy-ls) lists it as `not answering`, and a capsule that ended on purpose as `ended`. To simulate a crash, send `kill -9` to the unit's main process (`systemctl show -p MainPID --value mur-<deployment ID>.service`); a plain `kill` is a clean end. To start an ended capsule again, remove `/root/mur-<id>-state/ended` and run `systemctl start mur-<deployment ID>.service`, or redeploy with `--replace`.

**The state directory** `/root/mur-<id>-state/`, mode `700`, owned by root, lies outside the capsule's work folder `/root/mur-<id>/`, so the commands of a capsule contained as [`scoped` or `sealed`](containment.md) cannot read or change what it holds:
{: #deploy-state-dir }

| File | Written by | Holds |
|---|---|---|
| `door.key` | The capsule's `mur run --door-key-file`, on its first start; mode `600` | The 32-byte key every door token is sealed with. Every start reads it, so the operator token and each declared credential's token stay the same across restarts and reboots. It never leaves the VM: deploy never reads, downloads or prints it |
| `ended` | `ExecStopPost=`, after an exit `0` without `stop-requested` | Nothing; while it exists the unit is not started |
| `stop-requested` | `ExecStop=`, when systemd stops the running capsule | Nothing; `ExecStopPost=` reads and removes it, and the next start removes one that a power cut left |

A capsule that is not up fails the deploy. Deploy stops the unit, quotes up to the last 20 lines of `capsule.stderr`, `error[` lines first and each line whole, then cleans up as in [A failed or interrupted deploy](#deploy-failure); the rest of the file is removed with its directory:

| What happened | Code |
|---|---|
| The capsule exited before printing its startup line; a `--port` already bound on the VM is this, quoting the capsule's `E-RUN-010` | `E-DEPLOY-007` |
| The capsule exited within the 5 s settle time | `E-DEPLOY-007` |
| The capsule runs, but its door did not answer within 5 s | `E-DEPLOY-007` |
| The capsule runs, but printed no startup line within 120 s, or an unusable one | `E-DEPLOY-004` |
| The command that starts the unit failed, which it can for a capsule that exits at once | `E-DEPLOY-003` |

### A capsule that spawns { #deploy-spawn }

A capsule that declares [`capabilities.spawn.allow`](manifest.md#field-capabilities) registers with a `mur-roost` daemon, which resolves the capsule and every capsule it delegates to from the VM's global store. Such a deployment gets three things more; a capsule that spawns nothing gets none of them.

**In the VM's store.** With the declared artifacts, deploy uploads these, read from this machine's global store `~/.murmur/artifacts`:

| Artifact | Missing |
|---|---|
| The capsule itself, `local/<name>@<version>` from the manifest | `E-REG-001`: build it with `mur build`, then `mur install -g <zip>`. A capsule with no `.wasm` file of its own declares `runtime: capsule` and `execution: static` to be built |
| Every capsule named in its `spawn.allow`, then in each one's own `spawn.allow`, at every installed version | `E-REG-001`, naming the capsule and the one whose `spawn.allow` names it |
| The `artifacts:` of each of those capsules | `E-REG-001` |

**`mur-roost`, a service of its own**, `mur-<deployment ID>-roost.service`, from `/etc/systemd/system/mur-<deployment ID>-roost.service`. Before step 10 starts the capsule, deploy picks a port of `7700`–`7799` at random among those that refuse a connection on `127.0.0.1` (none free: `E-DEPLOY-003`), starts the service, and waits up to 15 s for `GET /health` to answer `200` while the service is running. A daemon that exits or does not answer fails the deploy with `E-DEPLOY-007`, quoting up to the last 20 lines of `/root/mur-<id>/roost.stderr`, `error[` lines first and each line whole, and the capsule is not started.

| Property | Value |
|---|---|
| `Type`, `WorkingDirectory`, `Environment=HOME` | `exec`, `/root/mur-<id>`, `/root` |
| `StandardOutput`, `StandardError` | `append:/root/mur-<id>/roost.stdout`, `append:/root/mur-<id>/roost.stderr` |
| `ExecStart` | `/root/mur-<id>-state/mur-roost --port <n> --registry-path /root/.murmur/artifacts --spawn-allow local/<name>` |

Step 13 adds the boot, start-limit and restart settings of the capsule's final unit file, without the markers, and `Wants=` naming the capsule's service. The port stays the same in both unit files.

**The capsule's unit** gains `BindsTo=` and `After=` naming the `mur-roost` service, so the capsule starts after it, at boot too, and stops whenever it stops: a restarted daemon has revoked every credential it issued. When systemd restarts a crashed `mur-roost`, the capsule is started again with it, as a new session. Its `ExecStart` sets `MURMUR_ROOST_URL=http://127.0.0.1:<n>` after the `.env` is exported, so no `.env` entry can change it.

On a terminal, the progress gains `↑ mur-roost` and `→ mur-roost  started · 127.0.0.1:<n>`.

### A failed or interrupted deploy { #deploy-failure }

From step 6 on, a deploy that fails, or is interrupted by `SIGINT` (Ctrl-C), `SIGTERM` or `SIGHUP`, removes what it put on the VM before it exits, and writes no record. The error keeps the failure's own code, or is `E-DEPLOY-014` for an interrupt, and ends with one line per thing removed or left:

| Failed or interrupted | Removed from the VM |
|---|---|
| Steps 6 and 7, before the install | `~/.mur-deploy-<random>`, which holds a copy of the `.env` |
| From step 7 on | Everything the [`mur destroy`](#mur-destroy) steps remove: `/root/mur-<id>/` with its `.env`, the [state directory](#deploy-state-dir) `/root/mur-<id>-state/`, the deployment's ledger entry, and, when no other deployment is on the VM, what the ledger says deploy created there; the unit, stopped, and its unit file, once step 10 started it |
| From step 10 on | Also the capsule's session records, copied first to `~/.murmur/records/deployments/<deployment ID>/` on this machine |
| From step 12's `iptables` step on | Also the port forwarding rule and the `ufw` rule this deploy added, as `mur destroy` removes them |

With `--replace`, the deployments step 5 took over are put back once the cleanup above has run. The cleanup never removes the port forwarding or `ufw` rule of their ports. The error ends with one line per deployment:

| Failed or interrupted | What happens to each deployment taken over | Its line |
|---|---|---|
| Before step 7 stopped it | Nothing; it ran throughout | `<deployment ID> on <host> was not touched and is still running` |
| From step 7 on, it was running | `/usr/local/bin/mur` is put back from `/root/.murmur-deploy/mur.kept.<id>` and the store files from `/root/.murmur-deploy/store.kept.<id>/`, then its `mur-roost` unit and its capsule unit are started again, and must stay active for 5 s and answer on their port within 60 s | `<deployment ID> is running again on <host>, port <port>, at <URL>` |
| Step 7 failed before stopping it (a stop or a copy failed) | Its capsule unit is started, which leaves a running unit as it is, and must stay active for 5 s and answer on its port within 60 s | `<deployment ID> was not stopped and is still running on <host>, port <port>, at <URL>` |
| From step 7 on, it was not running | Nothing | `left <deployment ID> on <host> as it was: it was not running before this deploy` |
| It cannot be started again | Its units are as the start left them | `could not start <deployment ID> on <host> again: <reason>`, then the `ssh <user>@<host> [sudo ]systemctl start mur-<deployment ID>.service` that starts it |

A binary or store files that cannot be put back are named with the command that does it. `~/.murmur/deployments.json`, the deployment's files, state directory with its door key (so its tokens), unit files, enablement, ledger entry and rules are what they were.

When the VM cannot be reached for the cleanup, each line names what is left there and the command that removes it, such as `ssh <user>@<host> sudo rm -rf /root/mur-<id> /root/mur-<id>-state` or `ssh <user>@<host> sudo systemctl stop mur-<deployment ID>.service` (no `sudo` for a root login).

An interrupt is acted on when the command in flight on the VM ends:

| Interrupt | The command in flight |
|---|---|
| Ctrl-C in a terminal | Ends at once, unless it installs the files (step 7), starts the capsule (step 10), opens the port (step 12) or enables the unit (step 13): deploy lets those finish, then cleans up |
| `SIGTERM` sent to `mur` alone | Runs to its end, at most the 120 s startup wait |

What the cleanup cannot cover:

| Event | Left on the VM |
|---|---|
| Ctrl-C before step 6 | Nothing of this deploy; `mur` ends at once |
| `SIGKILL`, power loss, or a connection lost for good, during steps 6 and 7 | `~/.mur-deploy-<random>`, mode `700`, with a copy of the `.env`; the next deploy by that login removes it once it is a day old |
| The same, from step 7 on | `/root/mur-<id>/` with its `.env`, `/root/mur-<id>-state/`, and the unit with its unit file if it was started; remove them with the commands above, and the unit file after `systemctl disable` |
| A second Ctrl-C during the cleanup | What the cleanup had not yet removed, named in the error |

### Precompile on the target { #deploy-precompile }

Steps 9 and 10 start from the same `.env`, so the compile and the capsule share one `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES` value, the VM's: set it with `--env`, or it is the default. This machine's value does not reach the VM. When the two differ, deploy prints [`W-DEPLOY-002`](diagnostics.md#w-deploy-002); the capsule still starts warm.

Step 9 never fails a deploy:

| What happened on the VM | Deploy prints | The capsule |
|---|---|---|
| Every artifact compiled, was already stored, or is not WASM | nothing | Loads every compiled form on its first launch |
| Some artifacts `failed` | [`W-DEPLOY-001`](diagnostics.md#w-deploy-001), naming each | Compiles those on its first launch |
| No report: the VM's `mur` predates `mur precompile`, or the SSH command failed | [`W-DEPLOY-001`](diagnostics.md#w-deploy-001), quoting the first error line | Compiles every artifact on its first launch |

**Example:**

```bash
mur deploy run \
  --host 1.2.3.4 \
  --manifest ./my-agent/murmur.yaml \
  --mur-binary ./target/x86_64-unknown-linux-musl/release/mur \
  --env ANTHROPIC_API_KEY=sk-ant-...
  --port 9000 | cat
# url:        http://1.2.3.4:9000
# port:       9000
# deployment: dep_01954a3b7c2d7e8f9a0b1c2d3e4f5a6b
```

**Error codes:**

| Code | Meaning |
|---|---|
| `E-IO-001` | `--manifest`, `--workdir`, `--mur-binary` or `--roost-binary` path not found |
| `E-DEPLOY-001` | No `--host` given, or an `--env` value is not `KEY=VALUE` |
| `E-DEPLOY-003` | SSH connection or remote command failed |
| `E-DEPLOY-004` | The capsule printed no usable startup line within 120 s; its unit was stopped and its files removed |
| `E-DEPLOY-006` | There is no `mur` or `mur-roost` binary to upload: it could not be downloaded from GitHub, or no `mur-roost` lies beside `--mur-binary`. See [Getting the `mur` binary](#deploy-mur-binary) |
| `E-DEPLOY-007` | The capsule was not up after its start: it exited before its startup line, exited during the 5 s settle time, or its door did not answer; or the `mur-roost` of a capsule that spawns did not answer within 15 s. Its units were stopped and its files removed |
| `E-REG-001` | An artifact is in no store; for a capsule that spawns, also the capsule itself, or a capsule its `spawn.allow` names, missing from the global store. Nothing was sent |
| `E-DEPLOY-008` | The VM has no systemd system manager; nothing was uploaded |
| `E-DEPLOY-009` | The login user is neither root nor allowed passwordless `sudo`; nothing was uploaded |
| `E-DEPLOY-010` | Opening the port failed at `route_localnet` or `iptables`; its unit was stopped, its files removed and nothing was recorded |
| `E-DEPLOY-011` | `--port` was given, but the VM's `mur` does not accept `mur run --port`; nothing was started |
| `E-DEPLOY-012` | `--replace` was not given, and `~/.murmur/deployments.json` holds a deployment on the literal `--host` (nothing was sent to the host), or the VM holds a deployment, whatever name reached it, from whatever machine, running or not, finished or not (step 5; nothing on the VM was changed) |
| `E-DEPLOY-013` | `--replace` takes over a deployment recorded under a provider other than `manual` (nothing was changed); or, before step 7 installed anything, a deployment it takes over could not be stopped, or the binary or artifact files it runs could not be copied aside (what was stopped was started again); or, once this deployment ran and was recorded, a deployment it took over could not be torn down entirely (step 17; the message names what is left) |
| `E-DEPLOY-014` | The deploy was interrupted by `SIGINT`, `SIGTERM` or `SIGHUP` after it began writing to the VM; see [A failed or interrupted deploy](#deploy-failure) |
| `E-DEPLOY-015` | The capsule runs on the VM, but did not answer at the URL from this machine within 15 s, or `--reach-check` did not exit `0` within 60 s (step 14); its unit was stopped, its port's rules and files removed and nothing was recorded |

**Warnings** (the deploy continues and exits `0`):

| Code | Meaning |
|---|---|
| [`W-DEPLOY-001`](diagnostics.md#w-deploy-001) | The VM compiled none, or not all, of the uploaded artifacts |
| [`W-DEPLOY-002`](diagnostics.md#w-deploy-002) | The VM's `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES` differs from this machine's |
| [`W-DEPLOY-004`](diagnostics.md#w-deploy-004) | `ufw status` or `ufw allow <port>/tcp` failed on the VM |
| [`W-DEPLOY-005`](diagnostics.md#w-deploy-005) | The VM's `mur run` takes no `--port` (for a port the OS assigns) or no `--door-key-file` (for an authenticated capsule), so a restart may move the port or change the door tokens |

### The capsule's URL { #deploy-url }

The URL a deploy prints, records and checks is `http://<URL host>:<port>`. Before its first login,
deploy runs `ssh -G` on this machine with the options and `<user>@<host>` login every later `ssh`
uses. `ssh -G` prints the configuration your ssh config gives that login, after its `Host` and
`Match` blocks, and connects to nothing. The URL host comes from its `hostname` line:

| `ssh -G` prints | URL host |
|---|---|
| A `hostname` other than `--host`, ignoring case: `--host` is an alias with its own `HostName` | That `hostname` |
| `--host` itself as the `hostname`: an IP address, a DNS name, a name no `Host` entry rewrites | `--host` as given |
| No `hostname` line, or `ssh -G` fails | `--host` as given |

So SSH and the URL name the same machine, and the URL resolves on machines without your ssh config.
An IPv6 address is written in brackets: `http://[2001:db8::7]:8080`.

| Where | Name |
|---|---|
| Every `ssh` and `scp`, and `mur destroy`'s login | `--host` as given |
| The `door:` line | `--host` as given |
| `ip` in `~/.murmur/deployments.json`; `host` in the `--json` object and the host marker | `--host` as given |
| `url` in `~/.murmur/deployments.json`, the `--json` object and the host marker; the `url:` line and the summary box; `W-SEC-032` | The URL |
| `--reach-check`'s `MUR_DEPLOY_URL` and `MUR_DEPLOY_HOST` | The URL and the URL host |

[`mur deploy ls`](#mur-deploy-ls) probes the recorded `url`.

### The host's SSH key { #deploy-host-key }

`mur deploy run` and `mur destroy` check the host's SSH key before they send it anything, and
every `ssh` and `scp` they run refuses a host whose key does not match. A key is trusted from these
known-hosts files:

| File | Read | Written |
|---|---|---|
| `~/.murmur/known_hosts` | Yes | By `mur` only: the key of a host on first contact, or an accepted key. OpenSSH format, unhashed, mode `0600` |
| `~/.ssh/known_hosts` | Yes | Never |
| `~/.ssh/known_hosts2` | Yes | Never |
| `/etc/ssh/ssh_known_hosts` and `ssh_known_hosts2`, or your ssh config's `GlobalKnownHostsFile` | Yes | Never |

`ssh` applies your ssh config to `--host`, so an alias with its own `HostName`, `Port`, `User` or
`IdentityFile` works, and it chooses the name the key is pinned under (`host`, or `[host]:port` for
a port other than 22).

| The host presents | Outcome |
|---|---|
| A key one of the files holds for it | The deploy or destroy goes on |
| A key none of the files names it with (first contact) | The key is pinned in `~/.murmur/known_hosts`, and one stderr line names the host, the fingerprint and the file. The deploy or destroy goes on |
| Another key than the one a file holds for it, or than the deployment record's `host_key_fingerprint` | `E-DEPLOY-016`; nothing is sent to the host and no local file changes |

`--replace` also takes down deployments this machine recorded under another `--host` name. When such
a record holds another key than the host presents, the deploy fails with `E-DEPLOY-016` after
logging in, before it uploads or changes anything on the host.

The `E-DEPLOY-016` message names the trusted fingerprint and where it is pinned (a file and line,
or a deployment record), the fingerprint the host presented, and the command that accepts it. A
changed key means someone may be intercepting the connection, or the host was rebuilt at the same
address. To accept a rebuilt host's key:

1. On the host itself, for example from the cloud provider's console, run the `ssh-keygen -lf`
   command the message gives. It prints the fingerprint of the host's key of the presented type, for
   example `ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`.
2. When it matches the presented fingerprint, run the command the message gives:
   `mur deploy run --host <host> … --accept-host-key SHA256:<fingerprint>` or
   `mur destroy <deployment ID> --accept-host-key SHA256:<fingerprint>`.

Accepting replaces every line for the host's name in `~/.murmur/known_hosts` with the new key,
prints one stderr line with the new fingerprint and the old one, and records the new fingerprint.
A fingerprint of no key the host holds is refused with `E-DEPLOY-016`, changing nothing, and
accepting the key already pinned changes nothing. When
the old key is pinned in `~/.ssh/known_hosts`, your own `ssh` keeps refusing the host until
`ssh-keygen -R <name> -f ~/.ssh/known_hosts` removes it; the message gives that command.

`mur destroy --forget` of a deployment whose host presents another key removes the record and
sends nothing to the host.

### The SSH connection { #deploy-ssh-connection }

`mur deploy run`, `mur deploy run --replace` and `mur destroy` each open one SSH connection to the
host and send every command and every upload through it. The host's key is checked on that
connection before anything is sent, as [The host's SSH key](#deploy-host-key) describes; an
`--accept-host-key` run first checks the key over a separate connection that never logs in, and
when the host presents another key than the one named, over one more per key type (Ed25519, ECDSA,
RSA).

| | |
|---|---|
| Connection | An OpenSSH control master (`ControlMaster`), with your ssh config applied to `--host` |
| Control socket | In a directory of its own (mode `0700`, named `mur-ssh-*`) under `$TMPDIR`. Under `/tmp` instead when `$TMPDIR` is longer than 69 bytes, or holds a space, a quote, a backslash, `%` or `$`, which `ssh` cannot use for a socket |
| Closed | When the command ends: on success, on failure and on `Ctrl-C`. The directory is removed with it |
| A connection that hangs | The master asks the host every 15 s (`ServerAliveInterval=15`) and ends a connection the host stopped answering, and every command on it with it |

A `mur` killed with `SIGKILL` cannot close its connection; the master then ends itself after
120 s without a command.

### Getting the `mur` binary { #deploy-mur-binary }

Without `--mur-binary` and without a cached copy, `E-DEPLOY-006` says which of these happened. A capsule that spawns also needs `mur-roost`, from `--roost-binary`, else beside `--mur-binary`, else as the release asset `mur-roost-{version}-{platform}` of the same release, cached at `~/.murmur/bin/mur-roost-{version}-{platform}`. Getting it fails with `E-DEPLOY-006` for the same causes, and when `--mur-binary` is given with no `mur-roost` beside it; each fix then names `--roost-binary` in place of `--mur-binary`. `cargo build -p mur-roost` puts a dev build beside a dev `mur`.

| Cause | Fix |
|---|---|
| The version ends in `-dev`. Nothing is asked of GitHub | `--mur-binary`, or set `deploy.mur_version` to a released version |
| GitHub has no release for the version (HTTP 404) | The same |
| GitHub rate-limited the request, sent without a token | Export `GITHUB_TOKEN` or `GH_TOKEN` and retry, or `--mur-binary` |
| GitHub rate-limited the request, sent with a token | Wait for the reset, or `--mur-binary` |
| Any other failure: another HTTP status, no connection, no asset for the platform, an empty download | `--mur-binary`, or set `deploy.mur_version` to a released version |

---

## `mur deploy ls`

List every deployment in `~/.murmur/deployments.json`, and whether its capsule answers now.

```bash
mur deploy ls [--no-check]
```

| Flag | Default | Description |
|---|---|---|
| `--no-check` | off | Probe nothing; print each deployment's stored status followed by `(last known)` |

Without `--no-check`:

1. Every deployment's door is probed from this machine at once, each probe bounded by 3 s: one `GET /.well-known/agent-card.json` to the host and port of its `URL`.
2. For each door that does not answer, its host is asked whether the capsule ended on purpose: whether `/root/mur-<id>-state/ended` exists. The question goes over SSH with the deployment's own address, login and key, as root (through `sudo -n` for a login other than `root`), with `BatchMode` and the host key checked against the keys [`mur deploy run`](#mur-deploy-run) pinned. All hosts are asked at once, bounded by 10 s together.

The listing writes nothing, on this machine or on a host: not `~/.murmur/deployments.json`, and no host key. A host that cannot be asked, for any reason, prints nothing; its row stays `not answering`.

| `STATUS` | What was found |
|---|---|
| `running` | The door answered with an HTTP status line, of any status: an authenticated door's `401` is `running` |
| `ended` | The door does not answer, and the host holds the `ended` mark: the capsule exited `0` without being asked to stop, as `lifecycle.after_task: exit` does |
| `not answering` | The host refused the connection, or accepted it and sent no status line within the bound, and did not report an end: the capsule crashed, was stopped, keeps failing (`failed`), or the host could not be asked |
| `unknown (unreachable)` | No connection within the bound: a timeout, no route, a name that does not resolve, or a `URL` with no host and port |

Output columns:

| Column | Description |
|---|---|
| `DEPLOYMENT_ID` | Id assigned at deploy time (`dep_` + UUID v7) |
| `PROVIDER` | `manual` for every record `mur deploy run` writes: the VM is one you created |
| `REGION` | Empty for every record `mur deploy run` writes; the VM is one you created, and its region is never queried |
| `STATUS` | What was found, as above; with `--no-check`, the stored status and `(last known)` |
| `URL` | Public A2A endpoint, the recorded [`url`](#deploy-url) |

Prints `no deployments` when `~/.murmur/deployments.json` is absent or empty.

**Example:**

```text
DEPLOYMENT_ID                           PROVIDER      REGION        STATUS                 URL
---------------------------------------------------------------------------------------------------------------
dep_01954a3b5c7d8e9f0a1b2c3d4e5f6a7b    manual                      running                http://1.2.3.4:9000
dep_01954a3c0d1e2f3a4b5c6d7e8f9a0b1c    manual                      not answering          http://5.6.7.8:9000
dep_01954a3d1e2f3a4b5c6d7e8f9a0b1c2d    manual                      ended                  http://9.10.11.12:9000
```

---

## `mur destroy`

Take a deployment down on its host, then remove its record from `~/.murmur/deployments.json`.

```bash
mur destroy <deployment_id> [--ssh-user <user>] [--ssh-key <path>] [--forget] [--discard-records]
            [--accept-host-key <SHA256:fingerprint>]
```

| Argument or flag | Default | Description |
|---|---|---|
| `deployment_id` | — | The ID `mur deploy run` printed, as `mur deploy ls` lists it; a unique prefix is enough (required). An unknown or ambiguous ID fails with `E-IO-003` before anything is sent |
| `--ssh-user` | the record's `ssh_user`, else `root` | SSH login user on the host. A user other than `root` runs the teardown through `sudo -n` |
| `--ssh-key` | the record's `ssh_key`, else the SSH agent and default keys | Path to the SSH private key |
| `--forget` | off | Remove the record and the local key and staging directories even when something on the host could not be changed, or the VM was not terminated |
| `--discard-records` | off | Remove the deployment's session records from the host without copying them to this machine |
| `--accept-host-key` | — | Trust the SSH host key the host presents in place of the one pinned for it, when its fingerprint is this one, and record it. See [The host's SSH key](#deploy-host-key) |

**A manual deployment** (every one `mur deploy run` records) is taken down in three SSH commands,
as root, through one [SSH connection](#deploy-ssh-connection): stop, copy, remove. Nothing is
deleted before the copy has landed. Before them, destroy
checks the host's SSH key as [The host's SSH key](#deploy-host-key) describes; a record without a
`host_key_fingerprint` gets the one the host presents.

| Step | Command | On the host |
|---|---|---|
| Service | stop | Stop `mur-<deployment ID>.service` when it is running, which ends every capsule process; then, when `/etc/systemd/system/mur-<deployment ID>.service` exists, `systemctl disable` it, remove the file and reload the system manager, so nothing starts it at the next boot. When this step fails, the copy is skipped and the sessions, records and shared steps change nothing |
| `mur-roost` | stop | The same for `mur-<deployment ID>-roost.service`, the [`mur-roost`](#deploy-spawn) of a capsule that spawns, and its unit file. A deployment without one finds nothing here and prints nothing. Its binary and logs go with the files step |
| Copy | copy | Copy the deployment's session records group, `/root/.murmur/records/root/mur-<id>/`, without each session's `home/` and `tmp/`, and the host's `record-seal.pub` to `~/.murmur/records/deployments/<deployment ID>/` on this machine. Skipped with `--discard-records`. The state directory and its door key are never copied |
| Port forwarding | remove | Delete every copy of the DNAT rule deploy added for the port in `URL` (at most 16). Kept when another deployment's ledger entry names that port in its `deployment.json`: a `--replace` deploy on the same port took it over |
| `ufw` | remove | `ufw delete allow <port>/tcp`, when the ledger says this deployment added the rule. A deployment with no ledger entry (deployed by an older `mur`) has the rule deleted whenever `ufw` is installed. When another deployment uses the port, as above, the rule is kept and its `ufw-port` note moves to that deployment's ledger entry |
| Files | remove | Remove `/root/mur-<id>/` (`<id>` being the last six hex characters of the deployment ID), which holds the capsule's files and its `.env`, and the [state directory](#deploy-state-dir) `/root/mur-<id>-state/`, which holds its door key. The deployment's [ledger](#deploy-host-ledger) entry goes too, once every step has succeeded |
| Sessions | remove | Remove the running-session records, control tokens and runtime folders under `/root/.murmur/` that the deployment's sessions left, as a killed capsule leaves them |
| Records | remove | Remove the records group, only once the copy landed, found nothing, or `--discard-records` was given |
| Shared | remove | When another deployment is on the host (a `/root/mur-<six hex>` directory or a ledger entry), keep everything and say so. Otherwise remove what the ledger says deploy created: `/usr/local/bin/mur`, `/root/.murmur/`, the earlier `route_localnet` value, then the ledger. Held back while an earlier step failed |

The local copy is readable as any session is: [`mur trace show <session ID>`](#mur-trace) finds it
from any directory, and `mur trace verify <session ID> --public-key ~/.murmur/records/deployments/<deployment
ID>/record-seal.pub` checks its seals. It holds no `.env`, private key, running-session record or
control token; folders are `0700` and files `0600`, and anything but a file or a folder is dropped.

Destroy prints one line per thing it changed and one per thing that was already gone; a step with
nothing to do, such as an inactive `ufw`, prints nothing. The service line is one of:

| Line | The service |
|---|---|
| `stopped mur-<deployment ID>.service on <host>` | Was running; stopped, and its unit file removed |
| `removed the stopped service mur-<deployment ID>.service on <host>` | Was not running (it ended, or crash-looped to a stop); its unit file removed |
| `mur-<deployment ID>.service was not running on <host>` | Neither ran nor had a unit file |

For a capsule that spawns, the `mur-roost` line follows it: `stopped mur-<deployment ID>-roost.service on <host> (the deployment's mur-roost)`, or `removed the stopped service mur-<deployment ID>-roost.service on <host> (the deployment's mur-roost)`. A deployment with no `mur-roost` prints none.

When every step changed its thing or found it gone, it removes the record, then the deployment's
key and staging directories under `~/.murmur/`, and exits `0`. When a step could not check or
change its thing, the records could not be copied, or the host could not be reached, it fails with
`E-DEPLOY-013`, naming each such step with the reason, and keeps the record so a second
`mur destroy` can finish the job. With `--forget` it removes the record anyway, says the host was
not fully cleaned, and exits `0`. While the host still holds that deployment,
[`mur deploy run`](#mur-deploy-run) to it is refused with `E-DEPLOY-012` unless given `--replace`.

**A provider deployment** (a record whose `provider` is not `manual`): `mur` has no client for any
provider, so destroy sends nothing and does not terminate the VM. It fails with `E-DEPLOY-013`,
naming the provider and `provider_vm_id` to delete in the provider's console, and keeps the record;
`--forget` removes it.

**Example:**

```text
$ mur destroy dep_01954a3b
stopped mur-dep_01954a3b5c7d8e9f0a1b2c3d4e5f6a7b.service on 1.2.3.4
copied the records of 1 session to /home/me/.murmur/records/deployments/dep_01954a3b5c7d8e9f0a1b2c3d4e5f6a7b
removed 1 port forwarding rule for port 9000
removed the ufw rule allowing 9000/tcp
removed /root/mur-5f6a7b and /root/mur-5f6a7b-state on 1.2.3.4 (the deployment's files, .env and door key)
removed /root/.murmur/records/root/mur-5f6a7b on 1.2.3.4 (the deployment's session records)
removed /usr/local/bin/mur on 1.2.3.4
removed /root/.murmur on 1.2.3.4 (installed artifacts, compiled forms, the record-seal key)
set net.ipv4.conf.all.route_localnet back to 0 on 1.2.3.4
removed /root/.murmur-deploy on 1.2.3.4 (deploy's notes on what it created)
removed record dep_01954a3b5c7d8e9f0a1b2c3d4e5f6a7b
```

**Error codes:**

| Code | Meaning |
|---|---|
| `E-IO-003` | No record matches the ID, or a prefix matches more than one |
| `E-DEPLOY-013` | A step could not change its thing on the host, the host could not be reached, the deployment's records could not be copied to this machine, or the deployment's provider has no client in this build; the record was kept |
| `E-DEPLOY-016` | The host presented another SSH host key than the one pinned for it; nothing was sent and the record was kept |

### The host ledger { #deploy-host-ledger }

Deploy notes on the host what it created, in `/root/.murmur-deploy/` (mode `0700`), so destroy
removes that and nothing that was there before:

| Path | Written | Means |
|---|---|---|
| `<deployment ID>/` | By step 7 of every deploy | The deployment is on the host. It stays until a destroy of it succeeds at every step |
| `<deployment ID>/ufw-port` | When the deploy added `ufw allow <port>/tcp`, or a `--replace` deploy on the same port took the rule over (step 17) | The `ufw` rule is this deployment's |
| `<deployment ID>/deployment.json` | Last, by a deploy that succeeded (step 15) | The deployment's `deployment_id`, `host`, `port` and `url`. An entry without it is a deploy that did not finish, which refuses the next deploy until one with `--replace` |
| `host/mur` | When `/usr/local/bin/mur` was absent | The last deployment out removes it |
| `host/murmur-home` | When `/root/.murmur/` was absent | The last deployment out removes it |
| `host/route_localnet` | When `route_localnet` was not `1` | The value it is set back to |
| `mur.kept.<id>` | By step 7 of a `--replace` deploy that installs the binary, while another deployment is on the host | The `/usr/local/bin/mur` the deployments it replaces ran; put back when the deploy fails, removed once it succeeds |
| `store.kept.<id>/` | By step 7 of a `--replace` deploy whose upload holds an artifact file the store already holds with other bytes, while another deployment is on the host | Those store files as the deployments it replaces ran them, laid out as the store; put back when the deploy fails, removed once it succeeds |

Each `host/` marker is written once, by the first deploy that finds its thing absent. What stays on
the host after the last destroy:

| Host | Stays |
|---|---|
| First deployed by a `mur` without the ledger | `/usr/local/bin/mur`, `/root/.murmur/` and `route_localnet` |
| With a `/root/.murmur/` from before the first deploy | `/root/.murmur/`, with what deploy added to it |
| With a `ufw` rule for the port from before the deploy | That rule |

---

## `deployments.json`

Location: `~/.murmur/deployments.json`

A JSON array that tracks all active deployments. Written on `mur deploy run`; entries removed by `mur destroy` once the deployment is taken down. Schema per entry:

```json
{
  "deployment_id":  "dep_01954a3b...",
  "provider":       "manual",
  "provider_vm_id": "",
  "provider_key_id": "",
  "region":         "",
  "ip":             "1.2.3.4",
  "url":            "http://1.2.3.4:9000",
  "manifest_path":  "/Users/you/my-agent/murmur.yaml",
  "started_at":     "2026-06-03T12:00:00+00:00",
  "status":         "running",
  "ssh_user":       "root",
  "ssh_key":        "/Users/you/.ssh/id_ed25519",
  "host_key_fingerprint": "SHA256:kzr/y9EcuycCNU29fZzIaBMOyFCYpURfcG/V8p92o8k"
}
```

| Field | Description |
|---|---|
| `deployment_id` | `dep_` + UUID v7 — the deployment's identity across all commands |
| `provider` | `"manual"` for every record `mur deploy run` writes — VMs are created by the user outside of `mur` |
| `provider_vm_id` | Empty for every record `mur deploy run` writes |
| `provider_key_id` | Empty for every record `mur deploy run` writes |
| `region` | Empty for every record `mur deploy run` writes |
| `ip` | `--host` as given: the VM's address, DNS name or SSH config alias. `mur destroy` logs in to it |
| `url` | The public A2A endpoint, the [capsule's URL](#deploy-url) |
| `manifest_path` | Absolute local path to the manifest used at deploy time |
| `started_at` | RFC 3339 timestamp of when the deployment was created |
| `status` | Always `"running"`, the status at deploy time; [`mur deploy ls`](#mur-deploy-ls) probes the current one, and never updates this |
| `ssh_user` | The SSH login user the deploy used; `mur destroy` logs in as it. A record without it reads as `root` |
| `ssh_key` | The absolute path of the `--ssh-key` the deploy used; `null` (or absent) when it used the SSH agent or default keys |
| `host_key_fingerprint` | The fingerprint of the SSH host key the host presented at the deploy, or at a `mur destroy` that pinned or accepted it. Absent on a record without one; the next contact pins it. A host that presents another key is refused with `E-DEPLOY-016` (see [The host's SSH key](#deploy-host-key)) |

---

## `mur conversation`

Inspect and prune the [durable conversation records](workdir.md#the-conversation-record) under
`~/.murmur/conversations/`. These commands read and write that store directly; they do not stage
or launch a capsule. `ls` and `show` read no manifest.

A context id is unique inside one record store and nowhere else. When one appears under more than
one store, `show`, and `rm` and `truncate` outside a capsule folder, refuse with
[`E-CNV-002`](diagnostics.md#e-cnv-002) rather than guess, and `--record <NAME>` says which store to
act on.

#### Which capsule `rm` and `truncate` act for { #conversation-capsule-scope }

`rm` and `truncate` decide the capsule and its one record store before anything under
`~/.murmur/conversations/` is read. A capsule folder is the current directory when it holds a
`murmur.yaml`; parent directories are not searched.

| Given | Capsule | Record store |
|---|---|---|
| `--manifest <PATH>` | its `name:` | `--record` when given, else its [`context.record_store`](manifest.md#field-context), else its `name:` |
| no `--manifest`, `./murmur.yaml` exists | its `name:` | as above |
| neither, `--record <NAME>` | none: the store's name stands in as its owner | `<NAME>` |
| neither, no `--record` | none | none: `rm <id>` and `truncate <id>` search every store; `rm --all` is refused with [`E-CNV-005`](diagnostics.md#e-cnv-005) |

- [`context.record: off`](manifest.md#context-record) does not change the store: a capsule that
  stopped keeping records still owns the store it kept them in.
- The manifest's `${VAR}` references are not resolved, so an unset provider key does not block
  pruning. A manifest that cannot be read or parsed is refused with the error
  [`mur run`](#mur-run) gives for it, and nothing is removed. `--manifest` with no file at the path
  is `E-IO-001`.
- A store name that is not one path segment is refused with
  [`E-CAP-011`](diagnostics.md#e-cap-011).

With a store decided, `rm <id>` and `truncate <id>` look for the context in that store only: an id
another store also holds is not ambiguous, and one only another store holds is
[`E-CNV-001`](diagnostics.md#e-cnv-001).

### `mur conversation ls`

```bash
mur conversation ls [--record <NAME>] [--message <MSG-ID>] [--json]
```

| Flag | Default | Description |
|---|---|---|
| `--record` | every store | Limit to one directory under `~/.murmur/conversations/` |
| `--message` | — | Report where one `msg_` id stands instead of listing records |
| `--json` | off | Print the same values as JSON |

Without `--message`, one row per context:

```
RECORD                   CONTEXT                      MESSAGES       SIZE  LAST TOUCHED         TRUNCATED
shey                     ctx_0199f2a1                       48   12.4 KiB  2026-08-29 09:14:02  500 dropped
```

| Column | Contents |
|---|---|
| `RECORD` | The record store: the directory under `~/.murmur/conversations/` |
| `CONTEXT` | The context id: the directory under the record store |
| `MESSAGES` | Message lines. The [header line](workdir.md#record-header) is not a message and is not counted |
| `SIZE` | Bytes of `conversation.jsonl` |
| `LAST TOUCHED` | Last write to `conversation.jsonl`, in UTC |
| `TRUNCATED` | Messages this record has dropped over its life, or `-` |

`--json` prints an array whose objects carry `record`, `context_id`, `path`, `messages`, `bytes`,
`last_touched_ms`, `capsule` (`null` for a record no capsule owns) and `truncated` (`null`, or an
object with `dropped`, `oldest_surviving_id`, `last_dropped_id` and `at_ms`).

#### `mur conversation ls --message` { #mur-conversation-ls-message }

Answers one of three things about a `msg_` id, which is what an artifact that stored a
`source_id` and now finds nothing needs to know:

| Answer | When | Reported |
|---|---|---|
| `present` | The id is a line in a record | The record, the context, and its position |
| `truncated` | The id is not a line, the record's header carries a truncation marker, and the id's own uuid-v7 timestamp is at or before the `last_dropped_id`'s | The record, the context, how many were dropped, and the oldest surviving id |
| `unknown` | Anything else | Nothing further |

### `mur conversation show` { #mur-conversation-show }

Print one context: its [record header](workdir.md#record-header), every message of its
[`conversation.jsonl`](workdir.md#the-conversation-record), and its
[harness session](workdir.md#harness-session-map).

```bash
mur conversation show <CONTEXT-ID> [--record <NAME>] [--json]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<CONTEXT-ID>` | — | The context id: the directory under a record store. `mur trace list --json` prints it as `context_id` |
| `--record` | every store | The record store to read, when the context id appears under more than one |
| `--json` | off | Print one JSON object, the stable interface below, instead of the summary |

The context is found by its id alone, in every record store under `~/.murmur/conversations/`. A
context exists for `show` when its directory holds `conversation.jsonl`, `harness-session.json`, or
both, so a context on [`inference.transport: process`](manifest.md#transport-process), which has only the second, is
found too. The command reads only.

With `--json`, it prints one pretty-printed JSON object:

```json
{
  "record": "my-agent",
  "context_id": "ctx_019f0193c7e07c3a9d5e1b2f4a6c8e01",
  "dir": "/home/me/.murmur/conversations/my-agent/ctx_019f0193c7e07c3a9d5e1b2f4a6c8e01",
  "header": {
    "capsule": "my-agent",
    "created_ms": 1760951564123,
    "truncated": null
  },
  "messages": [
    {"role": "user", "content": "Summarise the open issues.", "id": "msg_019f0193c7e1712a8b3c4d5e6f7a8b90"},
    {"role": "assistant", "content": [{"type": "text", "text": "There are three."}], "id": "msg_019f0193c9a27b3c9d4e5f6a7b8c9d01"}
  ],
  "harness_session": null
}
```

| Key | Type | Meaning |
|---|---|---|
| `record` | string | The record store the context was found in: the directory under `~/.murmur/conversations/` |
| `context_id` | string | The context id: the directory under that store |
| `dir` | string | The context directory, absolute |
| `header` | object or `null` | The [header line](workdir.md#record-header), when the first line of `conversation.jsonl` is one: `capsule` (string), `created_ms` (integer) and `truncated` (`null`, or an object with `dropped`, `oldest_surviving_id`, `last_dropped_id` and `at_ms`). `null` when there is no `conversation.jsonl`, or its first line is not a header, as in a record no capsule owns |
| `messages` | array | Every message line of `conversation.jsonl`, oldest first, each the line's JSON object as recorded with every key, `id` included. A line that is not a JSON object with a string `role` is skipped, as the runtime skips it: the header, a torn final line, a line being written. Empty when there is no `conversation.jsonl` |
| `harness_session` | object or `null` | The context's [harness session](workdir.md#harness-session-map): `session_id`, `harness`, `driver`, `created_ms` and `updated_ms`. `null` when the file is absent, does not parse, carries another `type`, or names no session: the cases in which the runtime starts a new conversation |

These keys are a stable interface. Each keeps its name, type and meaning. New keys may be added, and
a consumer ignores keys it does not know.

Without `--json`, it prints a summary, then one line per message with its position, its role and the
first line of its text:

```text
record:   my-agent
context:  ctx_019f0193c7e07c3a9d5e1b2f4a6c8e01
messages: 2
   1  user       Summarise the open issues.
   2  assistant  There are three.
```

A context with a harness session also prints `harness session: <session_id> (<harness>, <driver>)`
after `messages:`. The summary's layout may change; `--json` is the interface to parse.

| Exit | When |
|---|---|
| `0` | The context was found and read |
| `1` | [`E-CNV-001`](diagnostics.md#e-cnv-001): no record store holds the context, or its directory holds neither file |
| `1` | [`E-CNV-002`](diagnostics.md#e-cnv-002): more than one store holds it and `--record` was not given |
| `1` | `E-IO-003`: `conversation.jsonl` exists and cannot be read, or `HOME` cannot locate `~/.murmur/conversations` |

A failure prints nothing on stdout.

### `mur conversation rm` { #mur-conversation-rm }

```bash
mur conversation rm <CONTEXT-ID> [--record <NAME>] [--manifest <PATH>]
mur conversation rm --all [--yes] [--record <NAME>] [--manifest <PATH>]
```

| Flag | Default | Description |
|---|---|---|
| `--all` | off | Remove every conversation of the capsule [this folder, `--manifest` or `--record` names](#conversation-capsule-scope), from its one record store. Cannot be combined with `<CONTEXT-ID>` |
| `--yes` | off | Remove without asking. Requires `--all` |
| `--record` | the capsule's store | The record store to act on |
| `--manifest` | `./murmur.yaml` | The capsule's `murmur.yaml`, or a folder holding one |

With `<CONTEXT-ID>`, removes that context directory whole and reports the path and the message
count it held. This is how to reclaim a record whose capsule no longer runs: the
[age sweep](manifest.md#retention-never) skips a record whose header line names no capsule.

#### `mur conversation rm --all` { #mur-conversation-rm-all }

1. Decide the capsule and store as in [the table above](#conversation-capsule-scope). No capsule
   named is [`E-CNV-005`](diagnostics.md#e-cnv-005).
2. Refuse with [`E-CNV-006`](diagnostics.md#e-cnv-006) while a session listed under
   `~/.murmur/running/` is running with a capsule name equal to the capsule's or to the store's.
3. Plan. Every directory directly under the store holding `conversation.jsonl`,
   `harness-session.json` or both is a conversation:

    | Conversation | Outcome |
    |---|---|
    | [Header](workdir.md#record-header) naming the capsule | removed |
    | No header, or no `conversation.jsonl` | removed |
    | Header naming another capsule | kept |

    A record has a [header](workdir.md#record-header) only when its capsule declares
    [`context.retain`](manifest.md#retention) or it has been truncated. In a shared
    [`context.record_store`](manifest.md#field-context), the other capsule's records without one
    are removed too, and a running session of that capsule does not block the command.

4. Print the plan. Without `--yes`, ask `remove <n> conversations? [y/N] ` on stderr and read one
   line of stdin, terminal or not. `y` or `yes`, in any case, confirms; anything else, an empty
   line and end of input are [`E-CNV-007`](diagnostics.md#e-cnv-007). After a yes, the check in
   step 2 runs again.
5. Remove each planned conversation directory whole; a directory that is a link is removed as the
   link. Then remove the store directory when it is left empty; a store still holding anything
   stays.

Output names counts, sizes, store names and capsule names, never a message:

```text
record store 'cap-a' (/home/me/.murmur/conversations/cap-a): 4 conversations, 2.1 KiB
keeping 1 conversations owned by another capsule: cap-c
removed 4 conversations (2.1 KiB) from record store 'cap-a'
kept 1 conversations owned by another capsule
```

| Line | Printed |
|---|---|
| `record store '<store>' (<path>): <n> conversations, <size>` | when there is something to remove; size is what the files under those directories hold, no link followed |
| `keeping <k> conversations owned by another capsule: <name>, …` | when any are kept |
| `removed <n> conversations (<size>) from record store '<store>'` | after removing |
| `kept <k> conversations owned by another capsule` | after removing, when any were kept |
| `no conversations to remove in record store '<store>'` | instead of the plan when there is nothing to remove; exits 0 without asking |

A conversation directory that cannot be removed is `E-IO-003` naming
it, printed after the line reporting the ones already removed. `E-CNV-005` and an `E-CNV-006`
from step 2 print nothing on stdout; `E-CNV-007`, and `E-CNV-006` after the answer, follow the
plan.

### `mur conversation truncate` { #mur-conversation-truncate }

```bash
mur conversation truncate <CONTEXT-ID> --keep <N> [--record <NAME>] [--manifest <PATH>]
```

`--record` and `--manifest` decide the store as for [`rm`](#conversation-capsule-scope).

Drops everything before the newest `N` messages and reports what went. `N` must be at least 1;
`--keep 0` is refused with [`E-CNV-003`](diagnostics.md#e-cnv-003), because truncating a record to
nothing is `mur conversation rm`.

The rewrite is atomic: the kept tail plus a [header line](workdir.md#record-header) recording the
drop is staged beside the record and renamed over it, so an interrupted truncation leaves the
original whole. Every surviving message keeps the exact `id` it carried. Once the rewrite is in
place, every image blob in the record's `blobs/` that no kept message names is removed.

A record with no header line is adopted by the header the truncation writes. Its `capsule` is the
capsule's `name:` when a manifest is in effect, as the runtime writes it, and otherwise the store
name.

```text
dropped 2 messages from /home/me/.murmur/conversations/shey/ctx-1/conversation.jsonl (2 kept; oldest surviving is msg_0199f2a1c3…)
removed 1 image blobs no kept message names
```

The second line is printed only when a blob was removed. A record already at or under `N` prints
`<path> already holds <n> messages; nothing dropped`.

The kept messages pass the [record check](observability-schemas.md#record-check-failed) before
anything is written. A `--keep` whose kept messages fail it — most often a cut that keeps a tool
result and drops the tool call it answers — is refused with
[`E-CNV-004`](diagnostics.md#e-cnv-004) and the file is left exactly as it was.

---

## `mur trace`

Read, analyze and [verify](#mur-trace-verify) `trace.jsonl` files produced by `mur run`,
[attach](#mur-trace-attach) judgments to them, [export](#mur-trace-export) them as bundles, and
remove ended sessions. Every command but [`mur trace rm`](#mur-trace-rm),
[`mur trace sweep`](#mur-trace-sweep), [`mur trace attach`](#mur-trace-attach) and
[`mur trace export`](#mur-trace-export) is read-only:
it modifies no file and launches no capsule. `mur trace export` writes only the bundle.

See [Session trace (`trace.jsonl`)](observability-schemas.md#session-trace-tracejsonl) for the file format.

### `mur trace show`

Print a human-readable summary of a single session, the recorded body behind one of its
content hashes, or the members of a formation.

```bash
mur trace show [<session>] [--workdir <dir>] [--body <selector> --turn <n>]
mur trace show <formation-id> [--workdir <dir>]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<session>` | `@1`, the most recent session in the workdir | A [session address](#session-addresses), or a formation id (`frm_…`), which prints only the [Formation section](#mur-trace-show-formation) |
| `--workdir` | `./workdir` | The workdir root whose sessions are read: the directory a run was given as `--workdir`, or `<manifest-dir>/workdir`. Its sessions' [records directories](workdir.md#records-directory) are read from `~/.murmur/records`. With a formation id, the first group searched — see [Listing a formation](#mur-trace-show-formation) |
| `--body` | — | Print the body behind one hash and nothing else. Selectors below |
| `--turn` | — | The turn whose hashes `--body system`, `tools`, `response` and `message:<i>` name, as the Wire section numbers it. Must name exactly one turn. Required with those four, invalid without `--body` |

A trace no `session_end` closed — a session killed outright, or one still running — is shown from
the lines it has, and the command exits `0`:

| Line | Reads |
|---|---|
| `status:` | `ended without a session_end (last event: <event type> at <RFC 3339 UTC time>)` |
| `duration:` | From the first line's timestamp to the last line's, followed by `(first to last event)` |
| `totals:` | `counted from the events recorded; no session_end recorded the session's own`. The turn, token, tool-call and shell-call totals below are counted from the trace's `inference`, `tool_call`, `shell` and `shell_detached` lines |

`mur trace show` checks the session's records as [`mur trace verify`](#mur-trace-verify) does,
with this host's public key, and prints a `record:` line after its summary, before the Tasks
section, for every verdict but `verified`:

| Verdict | `record:` line |
|---|---|
| `changed` | `record:        changed: trace.jsonl line 3: line 3 changed, or line 4's prev_hash did: …` |
| `unsealed` | `record:        unsealed: trace.jsonl: the session ended without a seal; no seal; the chain is intact through line 41`, or `…; the session is still running` |
| `unverifiable` | `record:        unverifiable: trace.jsonl: written before records were sealed: line 1 carries no prev_hash`, or the key that sealed it and the key it was checked with |

A final line that is not valid JSON — what a process killed mid-write leaves — is skipped, and the
`status:` line ends with `line <n>, the last, is not valid JSON and was skipped`. A malformed line
anywhere else, or a trace with no `session_start`, fails with [`E-TRC-001`](diagnostics.md) naming
the file. [`mur trace diff`](#mur-trace-diff) and [`mur trace report`](#mur-trace-report) compare
recorded totals, so they refuse a trace with no `session_end` or a torn line.

Output sections, in the order they are printed:

| Section | Printed | Contents |
|---|---|---|
| Session | always | `session_id`, capsule name+version, model, exit status, duration, granted capability categories, declared tools, `containment: <declared> → <achieved>`, `workdir exec`, `userns`, the system prompt's source and hash, and — when the manifest's [`context.capsule_block.omit`](manifest.md#context-capsule-block) left parts out of the `[Capsule]` block — `capsule:    trimmed, omitted: <part names>` after the `prompt:` line. For a capsule another capsule launched, a `Spawned by <session> (delegation <id>)` line follows `session`. For a [formation member](#mur-run-formation), a `formation:  <formation-id>` line follows those. For a session that staged a [runtime pin](workdir.md#lock-origin), a `runtime pins: <name>@<version> (pulled by <session>), …` line follows `tools`. For a session under [`trace.records: light`](manifest.md#trace-records), a `records:     light (grant set kept as sha256 <first 12 hex>…)` line follows `containment`, and under [`trace.records: on_failure`](manifest.md#trace-records-on-failure) a `records:    on_failure` line |
| Harness | one or more `harness_warning`, `harness_failed`, `harness_interrupt` or [`harness_quota`](observability-schemas.md#harness-quota) records | One line per warning (`warning <code>: <message>`), failed turn (`harness failed (<kind>): <message>`) and interrupt (`interrupt <method>: …`), in file order. Then one line per subscription window name, with the latest values reported under it, in the order the names were first reported: `quota <name>: used <fraction>, resets <RFC 3339 UTC>, <n> min window, <state>`. A value the harness did not report is left off the line: `quota five-hour: used 0.5, warning` |
| Hook failures | one or more `hook_dispatch_error` records | One `✗ <hook> <lifecycle event> <arm>` row per fault |
| Retention | one or more [`retention`](observability-schemas.md#retention) records | One `<store>  <reason>  removed <n>` row per pair, followed by the names of what went |
| Record check | one or more [`record_check_failed`](observability-schemas.md#record-check-failed) records | One `record_check_failed  <rewrite>  <n> faults  first: <check> at <index>` row per refused rewrite, in file order |
| Context | one or more `context_seed` records | Per seeding hook: outcome, tokens committed, tokens proposed, the budget, the rejection reason, and the ids of the messages seeded |
| Turns | always | Turn count and configured max. When the task continued with the outcomes of work it handed off, a `continued:  <N>  (<A> member answer(s), <D> delegation outcome(s))` line follows, counting its [`task_continued`](observability-schemas.md#task-continued) records. When any turn stopped at the [output cap](manifest.md#inference-max-tokens-reached), a `capped:     <N> turn(s) stopped at the inference.max_tokens output cap` line follows |
| Tokens | always | Input tokens, output tokens, total, per-turn averages, and a `provider:` line summing each reported count — `in`, `out`, `cached`, `cache write`, `thinking` — over the turns that reported it. A count no turn reported is left off the line. Under [`transport: process`](manifest.md#transport-process) the harness's input and output counts are the totals above, so only the cache and thinking counts appear here |
| Wire | one or more turns carrying content hashes, or one or more [`tools_refreshed`](observability-schemas.md#tools-refreshed) records | Per turn: the abbreviated `system`, `tools` and `response` hashes and how many messages the request carried. Then one `refreshed:  turn <n>  <trigger>  +<added>  -<removed>` row per turn whose tool list changed, and the `--body` command that prints one of the hashes |
| Tool calls | always | Count, ok/error breakdown, success rate, average latency, plus a per-turn breakdown of every call. The calls a [code mode program](wit-interfaces.md#bus) made are nested under the code mode call they ran in — see [Code mode calls](#trace-show-code-mode) |
| Redundant calls | always | Calls that re-read a resource nothing had changed since. Agent turns and plan steps are scored against one shared history, so either can be named as the call or as the earlier read it duplicates |
| Skill calls | always | Count, ok/error breakdown, success rate, average latency, plus a per-turn breakdown of every call. The call of a skill whose `skill_call.trust` is `untrusted` ends in ` runtime/untrusted`: `turn 1  pulled-style 2ms ✓ runtime/untrusted` |
| Pulled at runtime | one or more [`artifact_pulled`](observability-schemas.md#session-trace-tracejsonl) records | One `<name>@<version>  <runtime>  <origin>/<trust>` row per pull, in file order |
| Shell calls | always | Count, exit code distribution, average latency |
| Compaction | always | Whether it fired, with turn number and before/after token counts, followed by one `declined:` row per turn that crossed the compaction threshold and was left uncompacted, naming its turn, the context occupancy and the reason |
| Call settings | one or more `inference` records carrying [`max_output_tokens`](observability-schemas.md#inference-call-settings) | One row per distinct caller, output cap and driver config, in order of first appearance, counting failed calls: `<caller>  max_tokens <n>  driver_config <JSON \| none>  <k> call(s)  turn(s) <list>`. The caller is `agent` for an agent-loop turn and the record's `origin` for a hook's `run-inference`, such as `hook:compactor`; `none` is a driver handed no config |
| Cancelled | one or more [`task_canceled`](observability-schemas.md#task-canceled) records | One `task_canceled  at <phase>` row per cancel, naming the detached shell commands still running and the delegations in flight |
| Rejected | one or more [`task_rejected`](observability-schemas.md#task-rejected) records | One `task_rejected  <task id>  <cause>  source <source>` row per refused task, in file order |
| Failed | one or more [`task_failed`](observability-schemas.md#task-failed) records | One `task_failed  <cause>  <task id>  at turn <n>` row per failed attempt, followed by its `reason:` |
| Reopens | one or more `task_reopened` records | Per reopen: its ordinal, the hook that asked, whether the next attempt `continued` the task's conversation or `restarted` it, the turns it had left, and the hook's feedback — `reopen 1  by gatekeeper  continued, 7 turns left  “…”` |
| Resource plane | one or more `resource_list`/`resource_read` records | Counts by outcome |
| Peer files | one or more `peer_handle_mint`/`peer_handle_redeem`/`peer_file_fetch` records | Counts by outcome |
| Delegations | one or more [`delegation_start`](observability-schemas.md#delegation-lineage)/`delegation` records | One row per delegation: its `dlg_` id, `capsule@version`, the child session, and the outcome — `in flight` for a delegation this trace never saw end. The reason follows on any outcome that recorded one, and the path to the child's own trace, in the records directory the child reported, follows on any delegation that launched one |
| Plan | one or more [`plan_start`](observability-schemas.md#plan-events)/`plan_step`/`plan_end` records | Per plan run: its id, outcome, duration and step totals by status, the step that ended it, and one row per step in the order the plan declared them — kind, status, duration, attempt count when it retried more than once, what it waited on, and its error. A step the run never reached reads `not run` |
| A2A | one or more `a2a_task_received`/`a2a_send` records | Tasks received, counted by who the door let each in as, most first — `received:   3 tasks — member 2, operator 1`, the kinds being `operator`, `member`, `credential`, `public` and `unknown caller` for a line that names none — then messages sent, and the peer URLs they went to |
| Tasks | more than one task in the session | Per-task breakdown: turns, tokens, exit status and duration, then the task's reopens and `capped: <n>`, its turns stopped at the output cap, when either is non-zero |
| Member calls | one or more [`member_call_busy`](observability-schemas.md#member-call-busy)/[`member_call_start`](observability-schemas.md#member-call-start)/[`member_call`](observability-schemas.md#member-call) records | One row per [`call-member`](runtime-provided-tools.md#call-member) call: its `mcl_` id, the member, the member's task id — `(not started)` for a call the member never held — and how it ended with its duration, `outstanding` for a call this trace never saw end, `not delivered` for an answer the task never received. `busy ×<n>` follows when the member turned `<n>` offers of the task away busy, and `no answer below: <member> (<status>), …` when the call's [`member_call.no_answer_below`](observability-schemas.md#member-call) names members further down that gave it no answer |
| Formation | the session is a [formation member](#mur-run-formation) | The [Formation section](#mur-trace-show-formation) for the session root this session is in and the formation's peer directories: every member by roster name, every `call-member` call and every [member request](observability-schemas.md#member-request) between them, and every task a member received that no member sent |

#### Listing a formation { #mur-trace-show-formation }

`mur trace show <formation-id>` lists every session whose trace names that formation, by session
id, with its roster name and how it ended, then every [`call-member`](runtime-provided-tools.md#call-member)
call between the members, every request a member's component sent to another member's
[virtual address](roster.md#formation-peers), and every task a member's door let in that no member sent: the
operator's, a declared credential's, or a public-door caller's. It searches these [records groups](workdir.md#records-directory), in
order:

| `--workdir` | Groups searched |
|---|---|
| Not given | The group of `./workdir`, then the group of `.`, then each peer's group |
| Given | That directory's group, then each peer's group |

The entry member's `--workdir` is the roster's directory, or the folder `mur run --roster --workdir`
named, so run the command from that directory, or pass it as `--workdir`. Each peer's group is the records group of
`~/.murmur/formations/<formation-id>/<member>` — see
[Member directories](roster.md#member-directories). A member's own `mur trace show` prints the same
section, searching the group it is in and then each peer's group.

Run from the roster's directory `/home/me/project`:

```text
── Formation ────────────────────────────────────
formation:  frm_019f01a93ff27c1e9a3b5d0c4e8f2a61
searched:   /home/me/.murmur/records/home/me/project/workdir
searched:   /home/me/.murmur/records/home/me/project
searched:   /home/me/.murmur/records/home/me/.murmur/formations/frm_019f01a93ff27c1e9a3b5d0c4e8f2a61/lead-a
searched:   /home/me/.murmur/records/home/me/.murmur/formations/frm_019f01a93ff27c1e9a3b5d0c4e8f2a61/lead-b
searched:   /home/me/.murmur/records/home/me/.murmur/formations/frm_019f01a93ff27c1e9a3b5d0c4e8f2a61/worker-a1
searched:   /home/me/.murmur/records/home/me/.murmur/formations/frm_019f01a93ff27c1e9a3b5d0c4e8f2a61/worker-a2
searched:   /home/me/.murmur/records/home/me/.murmur/formations/frm_019f01a93ff27c1e9a3b5d0c4e8f2a61/worker-b1
searched:   /home/me/.murmur/records/home/me/.murmur/formations/frm_019f01a93ff27c1e9a3b5d0c4e8f2a61/worker-b2
ses_019f01a940ce7761854e768ecbe3d399  chief      chief@0.1.0      ok  may call lead-a, lead-b
ses_019f01a944a17b2c9d0e1f2a3b4c5d6e  lead-a     team-lead@0.1.0  ok  may call worker-a1, worker-a2
ses_019f01a945b27c3d0e1f2a3b4c5d6e7f  lead-b     team-lead@0.1.0  ok  may call worker-b1, worker-b2
ses_019f01a946c37d4e1f2a3b4c5d6e7f80  worker-a1  worker@0.1.0     ok
ses_019f01a947d47e5f2a3b4c5d6e7f8091  worker-a2  worker@0.1.0     ok
ses_019f01a948e57f603b4c5d6e7f8091a2  worker-b1  worker@0.1.0     ok
ses_019f01a949f6807a4c5d6e7f8091a2b3  worker-b2  worker@0.1.0     no session_end
ses_019f01a9b1d27c3e8f0a4b5c6d7e8f90  -          checker@0.1.0    ok  spawned by ses_019f01a944a17b2c9d0e1f2a3b4c5d6e
calls:      6
tasks:      2 not from a member — operator 2
tsk_019f01a9502b7a1c8d9e0f1a2b3c4d5e      operator → chief      ok         52.3s             message: mur trace show /home/me/.murmur/records/home/me/project/ses_019f01a940ce7761854e768ecbe3d399/trace.jsonl --body 3f2a9c1e0b7d
  mcl_019f01a9512a7b3c8d9e0f1a2b3c4d5e    chief → lead-a        completed  48.2s  delivered
    mcl_019f01a9563b7c4d9e0f1a2b3c4d5e6f  lead-a → worker-a1    completed  21.7s  delivered
    mcl_019f01a9564c7d5e0f1a2b3c4d5e6f70  lead-a → worker-a2    completed  19.4s  delivered
  mcl_019f01a9513d7e6f1a2b3c4d5e6f7081    chief → lead-b        completed  51.0s  delivered
    mcl_019f01a9575e7f702b3c4d5e6f708192  lead-b → worker-b1    completed  24.9s  delivered
    mcl_019f01a9576f80813c4d5e6f708192a3  lead-b → worker-b2    completed  38.6s  delivered  busy ×3
tsk_019f01a9c18e7a2b3c4d5e6f708192a3      operator → worker-b2  ok         12.0s             message not captured
```

| Row | Carries |
|---|---|
| `formation:` | The formation id |
| `searched:` | One line per session root searched, in the order searched, whether or not it exists. A root after the first that could not be listed ends `could not be read: <why>`, and fails nothing |
| One per member | Session id, the roster name from [`session_start.formation_member`](observability-schemas.md#session-trace-tracejsonl) — `-` for a member's delegated child, which has none — `name@version`, and the `session_end` exit status — `no session_end` for a member that was killed or is still running. `spawned by <session>` follows for a member another member delegated to, and `may call <member>, …` for a member the roster lets call others, its callees in roster order |
| `delegated children not under these roots` | Members' delegated children whose traces are in another records group. Only when there are any. The member's own `mur trace show` prints each `child trace:` path in its Delegations section |
| `calls:` | How many call rows follow. Only when the members' traces record at least one call |
| `tasks:` | `<n> not from a member — operator <a>, credential <b>, public <c>, unknown caller <d>`: how many task rows follow, and how many of them each kind of sender sent, in that order, a kind with none left out. Only when there is at least one task row |
| One per call | `<call id>  <caller> → <callee>  <status>  <duration>  <delivery>`, then, for a member request, `via <role> <component>` and its `reason` when it has one, then the note for a missing side when there is one, `busy ×<n>` when the callee turned `<n>` offers away busy, and `no answer below: <member> (<status>), …` when the call names members further down that gave no answer, joined by `; `. Columns are aligned |
| One per task | `<task id>  <sender> → <member>  <status>  <duration>`, an empty delivery column, then where the task's message is. Aligned with the call rows |

Each call row carries:

| Field | Value |
|---|---|
| Call id | The `mcl_` id the caller's model was given, or a member request's `mrq_` id. `(no call id)` for a task received with neither a message id that names one nor a `member_request_id` |
| `<caller> → <callee>` | Roster names: the caller is the calling session's `formation_member`, or its session id when it has none; the callee is the call's [`member_call.member`](observability-schemas.md#member-call). A call only the callee recorded takes its caller from [`a2a_task_received.caller_member`](observability-schemas.md#session-trace-tracejsonl) |
| Status | The [`member_call.status`](observability-schemas.md#member-call) — `completed`, `failed`, `canceled`, `rejected`, `timed_out`, `unreachable`, `abandoned` or `no_answer`. `outstanding` for a call with a `member_call_start` or `member_call_busy` and no `member_call`; `unknown` for a call only the callee recorded. A member request's row is in the table below |
| Duration | From the tool call to the outcome. `-` for `outstanding` and `unknown` |
| Delivery | `delivered`, or `not delivered` for an answer the calling task never received. Empty for `outstanding`, `unknown` and every member request |

A member request's row comes from the sender's [`member_request`](observability-schemas.md#member-request)
line, joined to the callee's task whose `a2a_task_received.member_request_id` is its `call_id`. The
caller is the sender's roster name; the callee is the line's `member`, `-` when it names none:

| The `member_request` line | Status | Duration | Note |
|---|---|---|---|
| A callee task recorded its id | The callee task's `task_end.exit_status`; `outstanding` without one | The callee task's `task_end.duration_ms`; `-` while `outstanding` | `via <role> <component>` |
| `outcome: "refused"` | `refused` | `-` | `via <role> <component>; <reason>` |
| `outcome: "failed"` | `failed` | The request's `duration_ms` | `via <role> <component>; <reason>` |
| `outcome: "sent"` with a `member_task_id`, and no searched root holds the callee | `unknown` | `-` | `via <role> <component>; <callee>'s trace not found` |
| Any other `outcome: "sent"` — an agent card fetch, a `GetTask` poll | No row | | |

A task a member request started whose sender's trace was not found keeps the `unknown` row with
`<caller>'s trace not found`, under the `mrq_` id. A request sent for no task, such as a hook's, has
nothing above it.

```text
mrq_019f01a9612a7b3c8d9e0f1a2b3c4d5e    planner → coder     ok       4.1s    via tool formation-probe
  mrq_019f01a9633b7c4d9e0f1a2b3c4d5e6f  coder → reviewer    ok       1.2s    via tool formation-probe
  mrq_019f01a9644c7d5e0f1a2b3c4d5e6f70  coder → planner     refused  -       via tool formation-probe; not_a_callee
mrq_019f01a9625d7e6f1a2b3c4d5e6f7081    planner → reviewer  refused  -       via tool formation-probe; not_a_callee
```

Each task row carries one task a member's door let in, from its
[`a2a_task_received`](observability-schemas.md#a2a-task-received) and `task_end`:

| Field | Value |
|---|---|
| Task id | The receiving member's `tsk_` id for the task |
| `<sender> → <member>` | The member is the receiving session's roster name. The sender is one of the labels below |
| Status | The task's `task_end.exit_status`, verbatim. `outstanding` for a task with no `task_end` |
| Duration | The task's `task_end.duration_ms`. `-` for `outstanding` |
| Message | `message: mur trace show <session dir>/trace.jsonl --body <first 12 hex digits>` when the message text is stored behind its `message_sha256`, which it is under [`trace.capture: content`](manifest.md#field-trace). That command prints the text from any directory. `message not captured` otherwise |

| Sender | `a2a_task_received` |
|---|---|
| `operator` | `caller: "operator"`: the session's [operator token](#mur-token), as `nexus` presents it |
| `credential <name>` | `caller: "credential"` and `caller_credential: "<name>"`: a declared credential's token |
| `public` | `caller: "public"`: a door with no `network.authentication` |
| `unknown caller` | No `caller` and no `caller_member`, as a trace older than `caller` records a task no member sent; a `caller` with another value; or a `caller` whose name field is missing |

A task a member sent is a call, never a task row: its `a2a_task_received` has `caller: "member"`,
or, in a trace older than `caller`, a `caller_member`.

A call whose other side was not found still has its row, with one of these notes:

| Note | The row is |
|---|---|
| `never held by <callee>` | A call that ended without the callee's door holding it: `rejected` because the callee stayed busy for the whole deadline or its session was closing, `abandoned` while the callee was still busy, or failed to start |
| `<callee>'s trace not found` | A call whose callee task no searched root records |
| `<callee>'s task ended <exit status>` | An `outstanding` call: how the callee's task ended, from its `task_end` |
| `<callee>'s task has no task_end` | An `outstanding` call whose callee task has not ended, or was killed |
| `<caller>'s trace not found; <callee>'s task ended <exit status>` | A task the callee received from a member no searched root records. `…; <callee>'s task has no task_end` when that task has not ended |

Calls are nested and ordered by these rules:

1. A call made inside a task that another call handed over is nested directly under that call,
   indented two spaces per level: in a two-tier formation, each lead's calls to its workers sit
   under the entry member's call to that lead.
2. A call made inside a task that has a task row is nested directly under that row: a lead the
   operator steered sits its calls under the `operator → lead` row.
3. Rows with nothing above them come first, by start time — a task row's is when the task was
   received — each followed by the calls under it. A call made inside the launch's own `--task`
   has nothing above it.
4. The calls under one row are ordered by start time.

These have no task row:

- the launch's own `--task`
- a message that continues a task in `TASK_STATE_INPUT_REQUIRED`
- a message the door refused busy

A member that ran from another project, or with another `--workdir`, is listed by running the
command against that root.

| Situation | Exit |
|---|---|
| `<formation-id>` is not `frm_` followed by 32 lowercase hex digits | [`E-TRC-002`](diagnostics.md) `'<arg>' is not a formation id` |
| No session under any searched root names the formation | [`E-TRC-002`](diagnostics.md) `no session under <root>, <root>… belongs to formation <formation-id>` |
| `--body` or `--turn` with a formation id | [`E-TRC-001`](diagnostics.md) |

A member killed before it wrote `session_end` is shown from the lines it has, like any trace
with no ending. Its Session section still carries its `formation:` line and the Formation section
follows:

```text
session:    ses_019f01a95a0b7e21a3c4d5e6f7a8b9c0
formation:  frm_019f01a93ff27c1e9a3b5d0c4e8f2a61
capsule:    writer v0.1.0
model:      claude-sonnet-4-5
status:     ended without a session_end (last event: inference at 2026-10-07T09:14:03.512Z)
duration:   41.2s  (first to last event)
totals:     counted from the events recorded; no session_end recorded the session's own
```

#### Printing one recorded body { #mur-trace-show-body }

`--body` prints the bytes behind one hash to stdout — no headers, no added trailing newline — so
the output pipes into `sha256sum` and matches the blob's own name. The bodies live in
[`<session>/blobs/`](observability-schemas.md#trace-blobs) and are stored only under
[`trace.capture: content`](manifest.md#field-trace).

| Selector | Resolves to |
|---|---|
| `system` | the named turn's `system_sha` |
| `tools` | the named turn's `tools_sha` |
| `response` | the named turn's `response_sha` |
| `message:<i>` | entry `i` (0-based) of the named turn's `message_shas` |
| `<sha256>` | that hash — a full 64-character lowercase hex string, or a prefix of 8 or more characters naming exactly one hash anywhere in the trace, `session_start.system_prompt_sha256` included. Needs no `--turn` |

```bash
mur trace show --body system --turn 1 | sha256sum
```

Every `--body` failure exits non-zero with [`E-TRC-001`](diagnostics.md):

| Situation | Message |
|---|---|
| A named selector with no `--turn` | `--turn is required with --body <selector>; this trace has turns 1, 2, 3` |
| `--turn` names no `inference` record | `turn 7 has no inference record in this trace` |
| `--turn` names several turns: one per task in a session that ran several tasks, or a trace written by a runtime that restarted the count when a task continued | `--turn 0 names 2 turns in this trace: …`, then each turn's task id, full `system` hash and full `response` hash. Pass one hash to `--body` instead |
| The turn recorded no hashes | `turn 3 recorded no content hashes — the session ran under trace.capture: none` |
| `message:<i>` past the end of the list | `turn 2 recorded 4 messages; there is no message 7` |
| The hash is recorded and the body is not | `turn 1 system prompt <sha>: recorded under capture: meta; no body was stored` |
| A hash nothing in the trace names | `no hash in this trace matches <arg>` |
| A prefix matching several hashes | The refusal lists every hash it matched |
| `--turn` without `--body` | `--turn has no meaning without --body` |

The **Tasks** section appears only for sessions that ran more than one task.

The **Turns** section lists every [failed model call](observability-schemas.md#inference-failed) under `count:`, in trace order. Each gets two lines: `failed:` with the turn, the hook that made the call (for a hook's `run-inference`), the [`error_code`](observability-schemas.md#inference-error-code) and the provider's HTTP status when there was one; then the call's `error`, cut to 200 characters with a trailing `…`. Whether a failed call adds to `count:` follows the [failed-call table](observability-schemas.md#inference-failed). For a capsule whose provider rejected its key:

```text
── Turns ────────────────────────────────────────
count:      0  (max: no cap)
failed:     turn 0  credential_rejected  HTTP 401
            the provider rejected the inference credential credentials.OPENAI_API_KEY in /home/me/.murmur/config.yaml (HTTP 401)
```

A model call that failed transiently and was made again under
[`inference.retry`](manifest.md#inference-retry) adds one `retry:` line per retry, ahead of the
`failed:` lines. Each names:

1. the turn;
2. the attempt that failed, out of the most the call may make (`max_retries` + 1);
3. the provider's HTTP status, or, when there was none, the reason: `connection` or `driver`;
4. the wait before the next attempt;
5. the hook's origin, for a hook's `run-inference`.

A failed call that took more than one attempt ends its `failed:` line with `attempts N`, and with
`retry stopped: <reason>` when its last failure was transient but was not retried. The reason is
the `inference` record's [`retry_stopped`](observability-schemas.md#inference).

```text
── Turns ────────────────────────────────────────
count:      0  (max: no cap)
retry:      turn 0  inference_retry  attempt 1 of 3  HTTP 503  wait 5ms
retry:      turn 0  inference_retry  attempt 2 of 3  HTTP 503  wait 10ms
failed:     turn 0  driver_error  HTTP 503  attempts 3  retry stopped: max_retries
            HTTP 503: {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}
```

Below the **Tool calls** summary line, each turn that made at least one tool call gets its own row: tool name, duration, a `✓`/`✗` status icon, and — when the call carried an `input` — its compact-JSON input, truncated to 120 characters with a trailing `…` if longer. A call with no recorded input shows no input segment at all.

Example (single-task session — no Tasks section):

```text
── Session ──────────────────────────────────────
session:    ses_aaaaaaaaaaaa4aaa8aaa000000000001
capsule:    my-agent v0.1.0
model:      claude-3-5-sonnet
status:     ok
duration:   500ms
capabilities: shell
tools:      bash
containment: sealed → scoped
workdir exec: no
userns:     profile_confining
prompt:     manifest  cf07194ee232…

── Turns ────────────────────────────────────────
count:      2  (max: 10)

── Tokens ───────────────────────────────────────
input:      2,200  (avg 1100/turn)
output:     350  (avg 175/turn)
total:      2,550
provider:   in 2,090, out 320, cached 1,840, cache write 210

── Wire ─────────────────────────────────────────
turn 1  system bbc5e661e106…  tools f9d35d43770d…  response afb8c1747105…  3 messages
turn 2  system bbc5e661e106…  tools f9d35d43770d…  response 4ed87cafe960…  5 messages
bodies:     mur trace show --body system --turn 1

── Tool calls ───────────────────────────────────
count:      1  (1 ok, 0 error)  success 100.0%
latency:    avg 100ms
  turn 1  bash 100ms ✓  {"command":"cargo test --workspace"}
  turn 2  end_turn

── Redundant calls ──────────────────────────────
count:      0

── Skill calls ──────────────────────────────────
count:      0

── Shell calls ──────────────────────────────────
count:      1
exit codes: 1 ok
latency:    avg 50ms

── Compaction ───────────────────────────────────
fired:      no
```

Example (multi-task session — Tasks section added):

```text
── Session ──────────────────────────────────────
...

── Compaction ───────────────────────────────────
fired:      no
── Tasks ───────────────────────────────────────
task 1  08ecee82  turns: 1  in: 39  out: 20  ok  178ms
task 2  d014bbd7  turns: 1  in: 39  out: 20  ok  2ms
```

Each task row shows the first 8 characters of the `task_id`, per-task turns, input tokens, output tokens, exit status, and duration.

A `── Denied calls ──` section is printed when a [policy hook](../concepts/hooks.md#policy-hooks)
refused a shell command or tool call, one line per refusal:

```text
── Denied calls ─────────────────────────────────
turn 0  on-shell  /usr/bin/bash  by branch-policy  “protected branch”
```

#### Code mode calls { #trace-show-code-mode }

A `tool_call` with `origin: "code_mode"`, a call a code mode program made through
[`murmur:bus`](wit-interfaces.md#bus), leaves the turn line. It is printed directly below it, four
spaces deeper than `turn`, under the model's code mode call whose `tool_call_id` equals its
`repl_call_id` in the same turn:

| Part | Printed |
|---|---|
| Row | `↳ <tool> <duration> <status>  <input>`: `<status>` is `✓` or `✗`, and the input is printed as on a turn line |
| Refused call | `  refused: <refusal>` appended |
| Order | Grouped by code mode call, in turn-line order; in file order within a group |
| `repl_call_id` `null`, or naming no call of the turn | After the turn's other nested rows, as `↳ (code mode, call not in trace) <tool> …` |
| `count:` line | Counts every `tool_call` and ends with `  code mode: <N>`, the number of code mode calls among them. With none, it prints `session_end.total_tool_calls` and no suffix |

```text
── Tool calls ───────────────────────────────────
count:      4  (3 ok, 1 error)  success 75.0%  code mode: 3
latency:    avg 811ms
  turn 1  bus-repl 3.2s ✓  {"op":"batch"}
      ↳ nope 0ms ✗  {}  refused: not-listed
      ↳ bus-echo 12ms ✓  {"tag":"b"}
      ↳ bus-echo 35ms ✓  {"tag":"a"}
  turn 2  end_turn
```

### `mur trace steps`

Print what the agent did, turn by turn.

```bash
mur trace steps [<session>] [--verbose] [--workdir <dir>]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<session>` | `@1`, the most recent session in the workdir | A [session address](#session-addresses). A formation id (`frm_…`) is refused with [`E-TRC-001`](diagnostics.md): use [`mur trace show <formation-id>`](#mur-trace-show-formation) for a formation's members and calls |
| `--verbose` | off | Append a truncated summary of each tool call's input |
| `--workdir` | `./workdir` | The workdir root whose sessions are read: the directory a run was given as `--workdir`, or `<manifest-dir>/workdir`. Its sessions' [records directories](workdir.md#records-directory) are read from `~/.murmur/records` |

A trace whose lines carry [`event_id`](observability-schemas.md#session-trace-tracejsonl) renders as
the session → task → turn tree that its `parent_id` chain describes: each turn's tool, shell and
skill calls under their turn, each turn under its task, and each task under the session. A
turn-level line whose `parent_id` names no line in the file is attributed by its `task_id`.

```text
Session ses_019f01a940ce7761854e768ecbe3d399  (1 task, 2 turns)

task tsk_11112222…  ctx_11112222…  (a2a)
  context_seed memory-hook  trimmed  1,204 tokens
  turn 1  tool_call  bash
    tool_call  bash  120ms  ✓
    shell      /usr/bin/bash  exit 0  50ms
  turn 2  end_turn
```

A call to a skill whose [`murmur.lock` pin](workdir.md#lock-origin) a running capsule pulled ends
in its origin and trust class, and a successful `manage.pull()` renders as an `artifact_pulled`
row:

```text
    skill_call pulled-style  2ms  ✓ (runtime/untrusted)
artifact_pulled pulled-style@0.1.0 (runtime/untrusted)
```

A call a policy hook refused renders as a `call_denied` row under its turn:

```text
  turn 0  tool_call  bash
    call_denied on-shell  /usr/bin/bash  denied by branch-policy
```

What sits beside that row depends on the transport:

| Transport | Rows for a refused call |
|---|---|
| [`transport: http`](manifest.md#transport-http) | The `call_denied` row alone. Nothing ran, so there is no `tool_call` or `shell` row |
| [`transport: process`](manifest.md#transport-process) | The `call_denied` row, and a `tool_call` row marked `✗`. The tool still did not run; the harness reports the refusal it was handed as its own failed call, and that report is recorded |

A call refused because its input lacked a field the tool's
[`input_schema`](manifest.md#input-schema) requires renders as a `tool_input_refused` row naming
every missing field, followed by a `tool_call` row marked `✗` on both transports:

```text
  turn 0  tool_call  tool-write
    tool_input_refused tool-write  missing content
    tool_call  tool-write  0ms  ✗
```

| Transport | Where the `tool_call` row comes from |
|---|---|
| [`transport: http`](manifest.md#transport-http) | The runtime records the refused call as a failed tool call |
| [`transport: process`](manifest.md#transport-process) | The harness reports the refusal it was handed as its own failed call |

No `call_denied` row sits beside it: the policy hook is not asked about a call missing a field.

A tool call that started and recorded no outcome — its runtime was killed while the call ran —
renders as an `effect_started` row under its turn; `--verbose` appends the command or the input
summary. A call that recorded its outcome renders no `effect_started` row. A session launched with
`--resume` renders the calls it found unfinished in the session it resumed as one
`effects_unfinished` row, naming that session and each call's effect id. See
[`effect_started`](observability-schemas.md#effect-started) and
[`effects_unfinished`](observability-schemas.md#effects-unfinished).

```text
  turn 1  tool_call  bash
    effect_started bash  eff_019a2b3c…  no outcome
effects_unfinished 1 from ses_019f01a9…  no outcome: eff_019a2b3c…
```

A failed attempt renders as a `task_failed` row under its task, naming the
[cause](observability-schemas.md#task-failed) and the first 120 characters of the reason:

```text
task tsk_11112222…  ctx_11112222…  (task_md, user/trusted, lane user)
  task_failed driver_error  {"error":"driver: failed to parse Anthropic response JSON: EOF while parsing a string at line 1 column 38","stop_reason"
```

A [failed model call](observability-schemas.md#inference-failed) renders on its turn row as
`error`, its [`error_code`](observability-schemas.md#inference-error-code) and the provider's HTTP
status when there was one; a hook's failed `run-inference` adds the same to its `inference` row.
The header's turn count leaves out every failed call outside a hook, so for a `process` turn that
failed while open it reads one lower than `mur trace show`'s `count:`:

```text
Session ses_019f01a940ce7761854e768ecbe3d399  (1 task, 0 turns)

task tsk_11112222…  ctx_11112222…  (task_md, user/trusted, lane user)
  turn 0  error  credential_rejected  HTTP 401
  task_failed credential_rejected  the provider rejected the inference credential credentials.OPENAI_API_KEY in /home/me/.murmur/config.yaml…
```

A task the session refused when it stopped taking work renders as a `task_rejected` row under the
session, naming the [cause](observability-schemas.md#task-rejected) and the task. It has no task
row of its own, because it never started:

```text
Session ses_019f01a940ce7761854e768ecbe3d399  (1 task, 1 turn)

task tsk_11112222…  ctx_11112222…  (task_md, user/trusted, lane user)
  turn 0  end_turn
task_rejected session_ended  tsk_33334444…
```

A task that continued with the outcomes of its [`call-member`](runtime-provided-tools.md#call-member-answer)
calls and [`delegate-task`](roost-api.md#how-the-outcome-arrives) delegations renders a
`task_continued` row under its task, naming the continuation, how many answers and outcomes it
delivered, and how long the task waited for them:

```text
  task_continued continuation 1  3 member answer(s)  1 delegation outcome(s)  waited 12.3s
```

A [plan run](observability-schemas.md#plan-events) renders as its own subtree: a `plan_start` row
naming the plan and its step count, then a `plan_step_start` row as each step is handed to a
worker and a `plan_step` row when it settles, then `plan_end` with the outcome. A step that was
never dispatched has only the `plan_step` row.

```text
plan_start release  3 steps
  plan_step_start build  tool
  plan_step  build  tool  success  300ms
  plan_step_start ship  capsule  after build
  plan_step  ship  capsule  failed  900ms
  plan_end   failed  failed at ship
```

A model call made again under [`inference.retry`](manifest.md#inference-retry) renders one
`inference_retry` row per retry, ahead of the call's own row, which ends with `attempts N`:

```text
task tsk_01a16d19…  ctx_01a16d19…  (task_md, user/trusted, lane user)
  inference_retry  attempt 1 of 4  HTTP 429  wait 1.0s
  turn 0  end_turn  attempts 2
```

A trace whose lines carry no `event_id` renders one row per turn: turn number, decision, tool
name, duration.

```text
Session ses_aaaaaaaaaaaa4aaa8aaa000000000001  (2 turns)

  1  tool_call    bash        100ms
  2  end_turn     —           —
```

### `mur trace diff`

Compare two sessions side by side, with a delta and directional indicator per metric.

```bash
mur trace diff [<before> <after>] [--workdir <dir>]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<before>` | `@2` | The run in the Run A column, as a [session address](#session-addresses) |
| `<after>` | `@1` | The run in the Run B column, as a [session address](#session-addresses) |
| `--workdir` | `./workdir` | The workdir root whose sessions are read: the directory a run was given as `--workdir`, or `<manifest-dir>/workdir`. Its sessions' [records directories](workdir.md#records-directory) are read from `~/.murmur/records` |

Both addresses or neither: one argument is refused with
[`E-TRC-002`](diagnostics.md).

Example (A = 2 turns, ok; B = 5 turns, max_turns_reached):

```text
Metric                 Run A            Run B            Delta
────────────────────── ──────────────── ──────────────── ──────────────────────────
turns                  2                5                +3 (A better)
duration               500ms            1.7s             +1.2s (A better)
input tokens           2,200            9,700            +7500 (A better)
output tokens          350              1,090            +740 (A better)
input/turn (avg)       1100             1940             +840.0 (A better)
output/turn (avg)      175              218              +43.0 (A better)
tool calls             1                5                +4 (A better)
tool success rate      100.0%           80.0%            -20.0 (A better)
avg tool latency       100ms            188ms            +88ms (A better)
shell calls            1                5                +4 (A better)
avg shell latency      50ms             36ms             -14ms (B better)
compaction             none             turn 3           —
exit status            ok               max_turns_reached —
```

- Numeric metrics that are lower-is-better (turns, tokens, latency) flag the lower run as `(X better)`.
- `tool success rate` is higher-is-better.
- Non-numeric or non-comparable fields (`compaction`, `exit status`) show `—` in the Delta column.

#### Prefix divergence { #mur-trace-diff-divergence }

Below the table, a **Prefix divergence** section reports where the two runs' requests stopped
agreeing — the answer to why a provider-side prompt cache missed. It reads the
[content hashes](observability-schemas.md#wire-hashes) each run's `inference` lines recorded, so
both runs need [`trace.capture`](manifest.md#field-trace) `meta` or `content`.

```text
── Prefix divergence ────────────────────────────
system prompt: differs    A d27e9be1c0de…  B aaaaaaaaaaaa…
tool schemas:  identical  143f541e445d…
turn 1:  diverges at message 1  A 4d3fd85ffaa2…  B ffffffffffff…
turn 2:  identical  (2 messages)
```

| Line | Reports |
|---|---|
| `system prompt:` | The `system_sha` each run's first agent-loop turn recorded. A run that changes its system prompt mid-session gets a `note:` line naming the turn |
| `tool schemas:` | The `tools_sha` each run's first agent-loop turn recorded |
| `turn <n>:` | The two runs' `message_shas` for that turn, compared element-wise: the index of the first entry that differs, `identical (<n> messages)` when every entry agrees, or `only in run A` when the other run has no such turn. When one array is a prefix of the other, the divergence index is the shorter array's length and the line reports both lengths |

Divergence has no polarity, so no `(A better)`/`(B better)` marker appears in this section. When a
run recorded no hashes at all, one line names it and says it ran under `trace.capture: none`, and
nothing is compared.

### `mur trace report`

Aggregate statistics across a set of sessions. Useful for repeated-run experiments.

```bash
mur trace report [<session>...] [--last <n>] [--since <duration>] [--workdir <dir>]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<session>...` | every session in the workdir | One or more [session addresses](#session-addresses). Cannot be combined with `--last` or `--since` |
| `--last` | — | Limit to the `n` most recently created sessions. Must be at least 1 |
| `--since` | — | Limit to sessions created within a duration, written `<n>m`, `<n>h` or `<n>d` |
| `--workdir` | `./workdir` | The workdir root whose sessions are read: the directory a run was given as `--workdir`, or `<manifest-dir>/workdir`. Its sessions' [records directories](workdir.md#records-directory) are read from `~/.murmur/records` |

Output: a short block per session, then mean, population stddev, min, and max for each numeric metric, followed by exit status distribution. If any sessions contain more than one task, a **Per-task averages** section is appended showing per-task metrics across all multi-task sessions.

The aggregate section, for 3 sessions with no multi-task session:

```text
Sessions: 3  (./workdir)

Metric                 Mean           StdDev         Min            Max
────────────────────── ────────────── ────────────── ────────────── ──────────────
turns                  2.7            1.7            1.0            5.0
duration (ms)          800            648            200            1,700
input tokens           4,133          3,996          500            9,700
output tokens          513            420            100            1,090
tool calls             2.0            2.2            0.0            5.0
tool success (%)       90.0           10.0           80.0           100.0
shell calls            2.0            2.2            0.0            5.0
redundant calls        0.0            0.0            0.0            0.0

Exit status:
  max_turns_reached        1  (33.3%)
  ok                       2  (66.7%)
```

Example (the set includes multi-task sessions):

```text
Sessions: 2  (./workdir)

Metric                 Mean           StdDev         Min            Max
...

── Per-task averages (multi-task sessions only) ──────────────
Metric                 Mean           StdDev         Min            Max
────────────────────── ────────────── ────────────── ────────────── ──────────────
task turns             2.0            1.0            1.0            3.0
task input tokens      1,000          500            500            1,500
task output tokens     200            100            100            300
task duration (ms)     400            200            200            600
Tasks: 6
```

Notes:

- Sessions whose `trace.jsonl` holds no events are skipped, and a `note: skipped <n> incomplete session(s)` line on stderr says how many.
- Sessions with no tool calls are excluded from the `tool success (%)` row rather than counted as 0%.
- A single session produces stddev = 0.
- The Per-task averages section appears when at least one session ran more than one task. Traces carrying no task events are excluded from per-task aggregation.
- Exits non-zero if the workdir does not exist or holds no sessions.

### `mur trace list` { #mur-trace-list }

List the sessions of one workdir root, most recent first, with each one's records directory.

```bash
mur trace list [--workdir <dir>] [--json]
```

| Flag | Default | Description |
|---|---|---|
| `--workdir` | `./workdir` | The workdir root whose sessions are listed: the directory a run was given as `--workdir`, or `<manifest-dir>/workdir`. Its sessions' [records directories](workdir.md#records-directory) are read from `~/.murmur/records` |
| `--json` | off | Print one JSON object, the stable interface below, instead of the table |

A workdir root that no longer exists still lists its sessions: their records outlive it.

The listing changes nothing. It creates no directory, and it removes and signals no
[running-capsule record](#running-capsule-records).

With `--json`, it prints one pretty-printed JSON object:

```json
{
  "workdir_root": "/home/me/proj/workdir",
  "records_group": "/home/me/.murmur/records/home/me/proj/workdir",
  "sessions": [
    {
      "session_id": "ses_019f0193c7d871a5b2e30ff41a7c0ce1",
      "records_dir": "/home/me/.murmur/records/home/me/proj/workdir/ses_019f0193c7d871a5b2e30ff41a7c0ce1",
      "started_at": "2026-10-17T09:12:44.123Z",
      "context_id": "ctx_019f0193c7e07c3a9d5e1b2f4a6c8e01",
      "running": false
    }
  ]
}
```

| Key | Type | Meaning |
|---|---|---|
| `workdir_root` | string | The workdir root that was read: `--workdir` made absolute against the current directory, or `./workdir` |
| `records_group` | string | `~/.murmur/records/<workdir root>`, the group `mur run` keeps that root's sessions in. It may not exist |
| `sessions` | array | One entry per session directory in the group, most recent first: entry `i` is the session [`@(i+1)`](#session-addresses) names. Empty when the group holds none or does not exist |
| `sessions[].session_id` | string | The session id, `ses_` followed by 32 hex characters |
| `sessions[].records_dir` | string | The session's records directory, `<records_group>/<session_id>`, absolute. [`mur run --resume`](#mur-run) takes it as an address |
| `sessions[].started_at` | string or `null` | When the session was staged, read from its session id: RFC 3339 UTC to the millisecond. `null` only for a `ses_` directory whose name carries no time, which `mur` never creates |
| `sessions[].context_id` | string or `null` | The conversation the session's first task ran under: the `context_id` of the first `task_start` in its `trace.jsonl`, as `mur run --resume` reads it. `null` when the session ran no task, has no `trace.jsonl`, or its trace has a line that is not valid JSON before the first task |
| `sessions[].running` | boolean | `true` when a [running-capsule record](#running-capsule-records) names this session and the process it names is alive, or alive with a start time that could not be read. The capsule's A2A door is not asked |

These keys are a stable interface. Each keeps its name, type and meaning. New keys may be added, and
a consumer ignores keys it does not know.

Without `--json`, it prints a table and the group it read:

```text
SESSION                               STARTED                   STATUS   CONTEXT
ses_019f0193c9a871a5b2e30ff41a7c0ce2  2026-10-17T09:14:02.210Z  running  ctx_019f0193c9b27a4e8c1d3f5b7a9e0c12
ses_019f0193c7d871a5b2e30ff41a7c0ce1  2026-10-17T09:12:44.123Z  ended    ctx_019f0193c7e07c3a9d5e1b2f4a6c8e01
records: /home/me/.murmur/records/home/me/proj/workdir
```

`STATUS` is `running` or `ended`, and `-` stands for a `null` start time or context. A group that
holds no session prints one line:

```text
no sessions in workdir at /home/me/proj/workdir (records in /home/me/.murmur/records/home/me/proj/workdir)
```

| Exit | When |
|---|---|
| `0` | The group was read, including when it holds no session or does not exist |
| `1` | [`E-IO-004`](diagnostics.md#e-io-004): `HOME` cannot hold `~/.murmur` |
| `1` | `E-IO-003`: the group, or a session's `trace.jsonl`, exists and cannot be read |
| `1` | [`E-RUN-028`](diagnostics.md#e-run-028): `~/.murmur/running/` exists and cannot be listed |

A failure prints nothing on stdout, with or without `--json`.

### `mur trace rm` { #mur-trace-rm }

Remove everything `mur` keeps for one ended session of one workdir root.

```bash
mur trace rm <session> [--workdir <dir>] [--json]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<session>` | — | `@N`, a full `ses_` id, or a suffix of 4 or more characters of one, as under [session addresses](#session-addresses). A literal path is refused |
| `--workdir` | `./workdir` | The workdir root the session belongs to: the directory a run was given as `--workdir`, or `<manifest-dir>/workdir`. Its sessions' [records directories](workdir.md#records-directory) are read from `~/.murmur/records` |
| `--json` | off | Print one JSON object, the stable interface below, instead of one line per removal |

`@N` and a suffix name a session in the root's records group, as [`mur trace list`](#mur-trace-list)
lists it. A full `ses_` id is looked up in that group only, never in other records groups, because
the command also removes `<workdir root>/<session_id>`. It is also accepted while only the
session's work folder is left, so a session an earlier removal only half removed can be removed
again.

What is removed, in this order:

| What | Where | Removed when |
|---|---|---|
| Work folder | `./workdir/<session_id>`, the folder the runtime created for a run without `--workdir` | `--workdir` is not passed, and the folder exists |
| Records directory | `<records group>/<session_id>`, as `mur trace list` names it | It exists |
| Stale running record | `~/.murmur/running/<session_id>.json` and its `.control` file | A [record](#running-capsule-records) names the session and its process is gone |

With `--workdir`, only the records directory goes, with its `out/`, `home/`, `tmp/` and `children/`,
and nothing in the operator's folder is touched.

Both directories are removed without following a link. A link, or a file where a directory belongs,
anywhere on the way is refused with [`E-RUN-050`](diagnostics.md#e-run-050), and nothing the link
points at is touched. A removal that fails part way leaves the session listed by `mur trace list`,
and running `mur trace rm` again finishes it.

A session is running when a record names it and its process is alive, or alive with a start time
that could not be read: the rule behind `running` in `mur trace list --json`. A running session is
refused with [`E-RUN-024`](diagnostics.md#e-run-024) and nothing is removed. End it with
[`mur stop`](#mur-stop) first.

Nothing else is removed:

- the records group, even when the removal leaves it empty; [`mur trace sweep`](#mur-trace-sweep)
  removes empty groups
- anything in a `--workdir` folder
- the session of any capsule this one delegated to, apart from its work folder in `children/`
- the [conversation record](workdir.md#the-conversation-record). A conversation spans every session
  that resumed it; [`mur conversation rm`](#mur-conversation-rm) removes one

Without `--json`, it prints one line per removal:

```text
removed work folder /home/me/proj/workdir/ses_019f0193c7d871a5b2e30ff41a7c0ce1
removed records /home/me/.murmur/records/home/me/proj/workdir/ses_019f0193c7d871a5b2e30ff41a7c0ce1
removed running record /home/me/.murmur/running/ses_019f0193c7d871a5b2e30ff41a7c0ce1.json
```

With `--json`, it prints one pretty-printed JSON object:

```json
{
  "session_id": "ses_019f0193c7d871a5b2e30ff41a7c0ce1",
  "records_dir": "/home/me/.murmur/records/home/me/proj/workdir/ses_019f0193c7d871a5b2e30ff41a7c0ce1",
  "session_dir": "/home/me/proj/workdir/ses_019f0193c7d871a5b2e30ff41a7c0ce1",
  "running_record": null
}
```

| Key | Type | Meaning |
|---|---|---|
| `session_id` | string | The session that was removed |
| `records_dir` | string or `null` | The records directory removed, absolute. `null` when there was none |
| `session_dir` | string or `null` | The work folder removed, absolute. Always `null` under `--workdir`, and `null` when there was none |
| `running_record` | string or `null` | The stale running record removed. `null` when no record named the session |

These keys are a stable interface. Each keeps its name, type and meaning. New keys may be added, and
a consumer ignores keys it does not know.

| Exit | When |
|---|---|
| `0` | The session was removed |
| `1` | `E-TRC-002`: the argument is a literal path, or the address names no session of this root, including a full id with neither directory left |
| `1` | [`E-IO-004`](diagnostics.md#e-io-004): `HOME` cannot hold `~/.murmur` |
| `1` | [`E-RUN-028`](diagnostics.md#e-run-028): `~/.murmur/running/` exists and cannot be listed |
| `1` | [`E-RUN-024`](diagnostics.md#e-run-024): the session is running |
| `1` | [`E-RUN-050`](diagnostics.md#e-run-050): a link or the wrong kind of file is in the way |
| `1` | `E-IO-003`: a removal failed for another reason, or the root cannot be made absolute |

A failure prints nothing on stdout.

### `mur trace sweep` { #mur-trace-sweep }

Remove every empty directory under `~/.murmur/records`: the records groups and mirrored path
components that hold no session, no file and no link. They are left behind by
[`trace.retain`](manifest.md#trace-retain), by formation pruning, by `mur trace rm` and by a
[`trace.records: on_failure`](manifest.md#trace-records-on-failure) removal that was interrupted.
[`mur doctor`](#doctor-murmur-home) counts them on its `empty directories:` line.

```bash
mur trace sweep
```

It takes no arguments and no flags.

| A directory under `~/.murmur/records` | What the sweep does |
|---|---|
| Holds only directories the sweep removes, or nothing | Removed with `rmdir`, deepest first |
| Named `ses_…` | Kept, and never entered |
| Holds a file or a link, or a directory the sweep keeps | Kept |
| A link | Kept, and never followed: what it points at is untouched |
| `~/.murmur/records` itself | Kept |

The sweep removes with `rmdir` alone, which removes only an empty directory, so it is safe to run
while capsules run: a running session's directory is named `ses_…`, so it and every directory above
it are kept. A directory that gains an entry before its `rmdir` is kept and not reported.

#### Output { #mur-trace-sweep-output }

On stdout:

```text
swept /home/me/.murmur/records
  left     /home/me/.murmur/records/home/me/old: Permission denied (os error 13)
removed 4, left 1
```

| Line | Reads |
|---|---|
| `swept <records root>` | The directory swept |
| `left     <path>: <error>` | An empty directory, or one the sweep could not read, that was not removed, with its error. Sorted by path |
| `removed <n>, left <m>` | The counts |

With no `~/.murmur/records`, it prints `removed 0, left 0` after the `swept` line and creates
nothing.

| Exit | When |
|---|---|
| `0` | The sweep ran, directories left included |
| `1` | [`E-IO-004`](diagnostics.md#e-io-004): `HOME` cannot hold `~/.murmur` |
| `1` | `E-IO-003`: `~/.murmur/records` exists and cannot be opened or listed |

### `mur trace verify` { #mur-trace-verify }

Check that a session's records are unchanged since the host [sealed](observability-schemas.md#sealed-records)
them, with the host's public key and nothing else.

```bash
mur trace verify [<session>] [--workdir <dir>] [--public-key <file>] [--json]
mur trace verify --bundle <path> [--public-key <file>] [--json]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<session>` | `@1`, the most recent session in the workdir | A [session address](#session-addresses), a records directory, or a `trace.jsonl` path. A copied record is checked where it lies |
| `--workdir` | `./workdir` | The workdir root whose sessions are read, as under [`mur trace show`](#mur-trace-show) |
| `--bundle` | — | A [run bundle](run-bundle.md), a directory or a `.zip`, to check instead of a session; see [Bundles](#mur-trace-verify-bundle). Cannot be combined with `<session>` or `--workdir` |
| `--public-key` | `~/.murmur/keys/record-seal.pub` | The record-seal public key to check against: 64 hex characters. Pass the `record-seal.pub` of the host that ran the session to verify its record anywhere |
| `--json` | off | Print one JSON object, the stable interface below, instead of the table |

It checks every stream of the session: `trace.jsonl`, `hooks/eval.jsonl` and `completion.json`
beside it, and the conversation record its `trace.jsonl.seal` names, looked up under this host's
`~/.murmur/conversations`. A stream that is not there reads `absent` and does not count, and so
does a conversation record of that name sealed by another key than the trace: on another host it
is that host's own record, not the one the session appended to. A record copied to another
machine is therefore checked without its conversation record.

Without `--json` it prints one row per stream, then the key it used:

```text
stream                              verdict        lines  detail
trace.jsonl                         changed           14  line 3 changed, or line 4's prev_hash did: line 4 names a hash line 3 no longer has
hooks/eval.jsonl                    verified           1  1 line(s) sealed by key 1508dc0fd94150e8
completion.json                     absent             -  no such stream
conversation:my-capsule/ctx-1       verified           4  4 line(s) sealed by key 1508dc0fd94150e8
record: changed, checked with key 1508dc0fd94150e8 (/home/me/.murmur/keys/record-seal.pub)
error[E-TRC-003]: the record of session ses_01a1… has changed: trace.jsonl line 3: line 3 changed, or line 4's prev_hash did: …
```

With `--json` it prints one pretty-printed JSON object on stdout whatever the verdict, and the exit
status still follows it:

| Key | Type | Meaning |
|---|---|---|
| `schema` | integer | `1` |
| `session_id` | string or `null` | The session line 1 of `trace.jsonl` names |
| `records_dir` | string | The directory checked |
| `public_key` | object | `path` (string or `null`) and `key_id` (string or `null`) of the key used; both `null` when no key was available |
| `verdict` | string | The worst stream verdict: `verified`, `unverifiable`, `unsealed` or `changed`; `absent` when no stream exists |
| `streams` | array | One object per stream, below |
| `attachments` | array | One object per [attachment](#mur-trace-verify-attachments); `[]` when there are none |
| `bundle` | object or `null` | The [bundle checks](#mur-trace-verify-bundle) with `--bundle`; always present, `null` without it |

| Stream key | Type | Meaning |
|---|---|---|
| `stream` | string | `trace.jsonl`, `hooks/eval.jsonl`, `completion.json` or `conversation:<record>/<context-id>` |
| `verdict` | string | `verified`, `unverifiable`, `unsealed`, `changed` or `absent` |
| `lines` | integer | Complete lines the stream holds; `1` for `completion.json` |
| `sealed_lines` | integer or `null` | Lines the seal covers; `null` with no seal |
| `chain_intact_through` | integer or `null` | The last line through which the chain, or the seal's listed hashes, hold |
| `first_bad_line` | integer or `null` | For `changed`: the first line that no longer hashes to what was recorded |
| `key_id` | string or `null` | The `key_id` the seal names |
| `detail` | string | One sentence saying why |
| `notes` | array of strings | Findings that change nothing, such as a torn line the chain still covers |

These keys are a stable interface. Each keeps its name, type and meaning. New keys may be added, and
a consumer ignores keys it does not know.

#### Attachments { #mur-trace-verify-attachments }

After the record, `mur trace verify` lists every attachment [`mur trace attach`](#mur-trace-attach)
or [`mur eval run`](#mur-eval-run) wrote under the records directory's `attachments/`, oldest
first, and says whether each points at the head that verified:

| Status | When |
|---|---|
| `matches` | The record verified and the attachment names the head of `trace.jsonl.seal` |
| `mismatch` | The record verified and the attachment names another head. When that head is an earlier line of this `trace.jsonl`, the detail names the line and the line count the trace now holds |
| `unverified` | The record did not verify, so there is no head to compare with |
| `unreadable` | The file is a link or not a regular file, is larger than 64 MiB, is not JSON, or is not in the `murmur.attachment/1` format. Unreadable entries are listed last |

Only files named `*.json` are read; other entries of `attachments/` are skipped. An attachment is
not signed: `matches` says only which record it points at, not that its value or evaluator is
genuine.

Without `--json`, the rows follow the `record:` line:

```text
record: verified, checked with key 1508dc0fd94150e8 (/home/me/.murmur/keys/record-seal.pub)
attachments:
  att_019a3c5e7b2f7c1e9d4a6b8c0e2f4a6b  ci        matches   0.75                   points at the verified head, trace.jsonl line 14
  att_019a3c5f02d47e8b9c1a3e5f7a9b1c3d  reviewer  mismatch  <212 bytes, see --json>  attached to head sha256:41d0…, which names line 9 of a trace that now holds 14 lines; the record verified at head sha256:9f2c…
```

A value is shown inline when it is one line of at most 120 characters with no control characters,
and otherwise by its size. With no attachments the block is the single line `attachments: none`.

| Attachment key | Type | Meaning |
|---|---|---|
| `file` | string | The file, relative to the records directory: `attachments/<name>.json` |
| `attachment_id` | string or `null` | The attachment's `attachment_id` |
| `evaluator` | string or `null` | Its `evaluator` |
| `value` | string or `null` | Its `value`, exactly as stored |
| `events` | array of strings or `null` | Its `events` |
| `attached_at` | integer or `null` | Its `attached_at`, milliseconds since the epoch |
| `record_head` | string or `null` | The head it names, its `record.head` |
| `status` | string | `matches`, `mismatch`, `unverified` or `unreadable` |
| `detail` | string | One sentence saying why; for `unreadable`, the file and the reason |

Every key but `file`, `status` and `detail` is `null` for an `unreadable` entry.

| Exit | When |
|---|---|
| `0` | Every stream that exists is `verified` |
| `1` | [`E-TRC-003`](diagnostics.md#e-trc-003): a stream is `changed` |
| `1` | [`E-TRC-004`](diagnostics.md#e-trc-004): a stream is `unsealed`, and none is changed |
| `1` | [`E-TRC-005`](diagnostics.md#e-trc-005): a stream is `unverifiable`, and none is changed or unsealed; also a `--public-key` file that cannot be read |
| `1` | `E-TRC-001`: the directory holds no `trace.jsonl`; `E-TRC-002`: the address names no session |

No attachment status changes the exit status.

#### Bundles { #mur-trace-verify-bundle }

`mur trace verify --bundle <path>` checks a [run bundle](run-bundle.md) written by
[`mur trace export`](#mur-trace-export). Its only inputs are the bundle and the public key: it
reads no records directory and no conversation record on this host. A `.zip` is extracted into a
private temporary directory, removed when the command ends.

It checks, in order:

1. Every stream of the bundle, as above, with the conversation record read from the bundle's
   `conversations/`. `records_dir` is the bundle path as given.
2. Every attachment, as above.
3. Every file of the bundle against its name and `bundle.json`.

| Check | Finding (`changed`) or note |
|---|---|
| A file directly under `blobs/` or `conversations/<record>/<context-id>/blobs/` named by 64 lowercase hex characters hashes to its name | Finding: `blobs/<name>: holds bytes whose sha256 is <actual>, not the <name> it is named by` |
| A blob's name appears in `trace.jsonl` or the packed `conversation.jsonl` | Note: `<path> is not named by any sealed line of the record` |
| A file under a `blobs/` has a blob name | Note: `<path> is not a blob name` |
| Every file `bundle.json` lists is held | Finding: `bundle.json lists <path> (<bytes> bytes, sha256 <x>), which the bundle does not hold` |
| Every listed file has the listed size and SHA-256 | Finding: `bundle.json lists sha256 <x> for <path>; the file holds <y>` |
| Every file held is listed | Note: `<path> is not listed in bundle.json` |
| The bundle holds no link or other non-regular file | Finding: `<path> is a symbolic link or not a regular file` |
| `bundle.json`'s `session_id` is the trace's | Finding: `bundle.json names session <a>; trace.jsonl is session <b>` |

A finding makes the bundle `changed`; a note changes nothing. The command's verdict, the
`record:` line and the JSON `verdict` are the worse of the record's and the bundle's. Without
`--json`, a `bundle:` block follows the attachments:

```text
record: changed, checked with key 1508dc0fd94150e8 (/home/me/a.pub)
attachments:
  att_019a3c5e7b2f7c1e9d4a6b8c0e2f4a6b  ci  matches  0.75  points at the verified head, trace.jsonl line 14
bundle: changed, 9 files listed in bundle.json, exported 1763531234567 by mur 1.0.0
  blobs/0a11…f264  changed  blobs/0a11…f264: holds bytes whose sha256 is 4aa0…6ffe, not the 0a11…f264 it is named by
  blobs/0a11…f264  changed  bundle.json lists sha256 0a11…f264 for blobs/0a11…f264; the file holds 4aa0…6ffe
  note: notes.txt is not listed in bundle.json
error[E-TRC-003]: the bundle of session ses_01a1… has changed: blobs/0a11…f264: holds bytes whose sha256 is 4aa0…6ffe, not the 0a11…f264 it is named by
```

| `bundle` key | Type | Meaning |
|---|---|---|
| `path` | string | The bundle path as given, made absolute |
| `format` | string | `bundle.json`'s `format`: `murmur.bundle/1` |
| `session_id` | string or `null` | `bundle.json`'s `session_id` |
| `exported_at` | integer | `bundle.json`'s `exported_at`, milliseconds since the epoch |
| `verdict` | string | `verified`, or `changed` with any finding |
| `files` | integer | The number of entries in `bundle.json`'s `files` |
| `findings` | array | One `{"path", "verdict", "detail"}` per finding; `verdict` is `changed` |
| `notes` | array of strings | One sentence per note |

The exit status follows the command's verdict as in the table above. When only the bundle is
`changed`, the message reads `the bundle of session <id> has changed: <first finding>`.

| Exit | When |
|---|---|
| `1` | [`E-TRC-009`](diagnostics.md#e-trc-009): the path does not exist, a zip entry is refused (a `..` component, a symbolic link, a non-regular file, two entries of one name), or `bundle.json` is absent, not a regular file, not JSON, or not `murmur.bundle/1`. No report is printed |
| `1` | `E-TRC-001`: the bundle holds no `trace.jsonl` and no finding |
| `2` | `--bundle` together with `<session>` or `--workdir` |

### `mur trace attach` { #mur-trace-attach }

Attach an outside party's judgment — a reviewer's, a CI job's, a second model's — to a session's
sealed record. The judgment is written to a new file beside the record; nothing in the record or
its seals changes.

```bash
mur trace attach <session> --evaluator <name> (--value <value> | --value-file <file>)
                 [--event <event-id>]... [--workdir <dir>] [--public-key <file>] [--json]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<session>` | required | A [session address](#session-addresses), a records directory, or a `trace.jsonl` path |
| `--evaluator` | required | Who or what judged the record. Not empty, no control characters |
| `--value` | — | The judgment: a number, a label, JSON, any UTF-8 text. Stored exactly as given and never parsed. Exactly one of `--value` and `--value-file` |
| `--value-file` | — | Read the judgment from a file, or from standard input when the file is `-`. The bytes are stored exactly as read, trailing newline included, and must be UTF-8 |
| `--event` | none | An `event_id` of the session's `trace.jsonl` the judgment points at. Repeat for more |
| `--workdir` | `./workdir` | The workdir root whose sessions are read, as under [`mur trace show`](#mur-trace-show) |
| `--public-key` | `~/.murmur/keys/record-seal.pub` | The key the record is verified with, as under [`mur trace verify`](#mur-trace-verify) |
| `--json` | off | Print one JSON object, the stable interface below |

Before writing, it checks, in order:

| Check | Refused with |
|---|---|
| The address names a session | `E-TRC-002` |
| The evaluator and the value are acceptable: not empty, the value UTF-8 and at most 64 MiB | [`E-TRC-006`](diagnostics.md#e-trc-006) |
| The record verifies exactly as under [`mur trace verify`](#mur-trace-verify) | The code `mur trace verify` exits with: `E-TRC-003`, `E-TRC-004`, `E-TRC-005` or `E-TRC-001` |
| Every `--event` names a line of `trace.jsonl` | [`E-TRC-006`](diagnostics.md#e-trc-006) |

It then writes one file, `attachments/<attachment_id>.json` in the session's
[records directory](workdir.md#records-directory), in the
[`murmur.attachment/1` format](observability-schemas.md#record-attachments). The file names the
head, line count and key id of `trace.jsonl.seal`, the record that verified. The attachment is not
signed. A refused command writes nothing.

Without `--json` it prints the attachment and the file:

```text
attached att_019a3c5e7b2f7c1e9d4a6b8c0e2f4a6b to session ses_019a3c… (trace.jsonl line 14, head sha256:9f2c…)
/home/me/.murmur/records/home/me/project/workdir/ses_019a3c…/attachments/att_019a3c5e7b2f7c1e9d4a6b8c0e2f4a6b.json
```

With `--json` it prints one pretty-printed JSON object: every key of the
[attachment file](observability-schemas.md#record-attachments), then `path`, the file written.
These keys are a stable interface, on the same terms as `mur trace verify --json`.

| Exit | When |
|---|---|
| `0` | The attachment was written |
| `1` | `E-TRC-001` to `E-TRC-005`: the session is not found or its record does not verify. The message starts `cannot attach to session <id>:` and gives the finding `mur trace verify` reports |
| `1` | [`E-TRC-006`](diagnostics.md#e-trc-006): the evaluator, the value or an `--event` is refused |
| `1` | [`E-TRC-007`](diagnostics.md#e-trc-007): the file cannot be written |
| `2` | Neither or both of `--value` and `--value-file`, or no `--evaluator` |

### `mur trace export` { #mur-trace-export }

Pack one ended session's sealed record into a [run bundle](run-bundle.md): a directory, or a
`.zip` holding the same tree. [`mur trace verify --bundle`](#mur-trace-verify-bundle) checks it
on any machine with the host's public key.

```bash
mur trace export <session> [--out <path>] [--workdir <dir>] [--json]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<session>` | required | A [session address](#session-addresses), a records directory, or a `trace.jsonl` path |
| `--out` | `./<session-id>.bundle.zip` | Where to write the bundle. A path ending in `.zip`, in any case, is written as a zip file; any other path as a directory. Must not exist |
| `--workdir` | `./workdir` | The workdir root whose sessions are read, as under [`mur trace show`](#mur-trace-show) |
| `--json` | off | Print one JSON object, the stable interface below |

The bundle holds the record's streams and seals, its `blobs/`, its `attachments/`, and the
conversation record `trace.jsonl.seal` names, with `bundle.json` listing every file;
[Layout](run-bundle.md#layout) lists what is packed and what is not. Directories are created at
`0700`, files and the zip at `0600`. The records directory and the conversation record are only
read.

Before writing, it checks, in order:

| Check | Refused with |
|---|---|
| The address names a session | `E-TRC-002` |
| The session is not running | [`E-RUN-024`](diagnostics.md#e-run-024): `session <id> is still running (pid <pid>); nothing was exported` |
| `--out` does not exist, as a file, a directory or a link | [`E-TRC-008`](diagnostics.md#e-trc-008): `<path> already exists; nothing was exported` |
| The records directory holds a `trace.jsonl` | `E-TRC-001` |
| No stream, seal, or entry of `blobs/` or `attachments/` is a link or a non-regular file | [`E-TRC-008`](diagnostics.md#e-trc-008): `<file> in <dir> is a symbolic link; nothing was exported` |

A bundle that cannot be written fails with [`E-TRC-008`](diagnostics.md#e-trc-008), `the bundle
<path> cannot be written: <reason>`, and everything the command created is removed. A refused or
failed export leaves no file behind.

It then reports the record as this host sees it, checked as [`mur trace verify`](#mur-trace-verify)
checks it with this host's key:

```text
exported session ses_019a3c5e7b2f7c1e9d4a6b8c0e2f4a6b to /home/me/project/ses_019a3c5e7b2f7c1e9d4a6b8c0e2f4a6b.bundle.zip
9 files, 48213 bytes
record: verified
```

The count and size are those of the files `bundle.json` lists. For any verdict but `verified`
the last line adds the finding: `record: changed: trace.jsonl line 3: …`. The export exits 0
whatever the verdict: whoever receives the bundle verifies it.

With `--json` it prints one pretty-printed JSON object and nothing else on stdout. These keys are
a stable interface, on the same terms as `mur trace verify --json`:

| Key | Type | Meaning |
|---|---|---|
| `session_id` | string or `null` | The session exported |
| `path` | string | The bundle written, absolute |
| `form` | string | `directory` or `zip` |
| `files` | integer | The number of files `bundle.json` lists |
| `bytes` | integer | Their total size |
| `verdict` | string | The record's verdict on this host: `verified`, `unverifiable`, `unsealed` or `changed` |

| Exit | When |
|---|---|
| `0` | The bundle was written |
| `1` | `E-TRC-001`, `E-TRC-002`, [`E-RUN-024`](diagnostics.md#e-run-024) or [`E-TRC-008`](diagnostics.md#e-trc-008), as above |

---

## `mur eval`

Read and analyze `eval.jsonl` files produced by `murmur/hook-eval`, drive a capsule against a dataset, or compare a capsule with a variant of it on the same cases. These commands are read-only except for `mur eval run`, which launches real capsule sessions.

See [Structured evaluation (`eval.jsonl`)](observability-schemas.md#structured-evaluation-evaljsonl) for the file format.

### `mur eval show`

Print a human-readable summary of a single session's scored events, or emit a JSON object for programmatic use.

```bash
mur eval show [<session>] [--workdir <dir>] [--json]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<session>` | `@1`, the most recent session in the workdir | A [session address](#session-addresses), resolved to `hooks/eval.jsonl` in that session's [records directory](workdir.md#records-directory) |
| `--workdir` | `./workdir` | The workdir root whose sessions are read: the directory a run was given as `--workdir`, or `<manifest-dir>/workdir`. Its sessions' [records directories](workdir.md#records-directory) are read from `~/.murmur/records` |
| `--json` | off | Emit a single pretty-printed JSON object instead of human-readable text |

Human output sections:

| Section | Contents |
|---|---|
| Scorers | Per-scorer pass count, total count, and pass rate (%) |
| Overall | `pass`, `fail`, or `no_scores` |
| Score summary | Per-scorer float score from the `dataset_run` summary record |
| Worst events | Up to 5 failing event_score records, sorted by scorer then turn |

With `--json`, emits a single pretty-printed JSON object:

```json
{
  "overall": "pass",
  "scorers": {
    "turn_limit": { "pass": 1, "fail": 0, "total": 1, "pass_rate": 1.0 }
  },
  "dataset_run": { "overall": "pass", "scores": { "turn_limit": 1.0 }, ... }
}
```

Exit codes: `0` on success (including empty files and no-scorer sessions), `1` on I/O error or parse error.

### `mur eval diff`

Compare two eval sessions side by side with a delta column.

```bash
mur eval diff [<a> <b>] [--workdir <dir>]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<a>` | `@2` | The run in the Run A column, as a [session address](#session-addresses) |
| `<b>` | `@1` | The run in the Run B column, as a [session address](#session-addresses) |
| `--workdir` | `./workdir` | The workdir root whose sessions are read: the directory a run was given as `--workdir`, or `<manifest-dir>/workdir`. Its sessions' [records directories](workdir.md#records-directory) are read from `~/.murmur/records` |

Both addresses or neither: one argument is refused with
[`E-EVAL-002`](diagnostics.md).

Example output:

```text
Scorer                   Run A          Run B          Delta
──────────────────────── ────────────── ────────────── ──────────────────────────
success_check            0.0%           100.0%         +100.0pp (B better)
token_budget             100.0%         100.0%         =
turn_limit               100.0%         100.0%         =

overall                  fail           pass
```

- Delta is expressed in percentage points (`pp`).
- Scorers present in only one file are shown as `(A only)` or `(B only)`.
- An equal pass rate shows `=`.

#### Comparing the arms of an eval run { #mur-eval-diff-run }

```bash
mur eval diff --run [<run>] [--workdir <dir>] [--json] [--require <REQ>]…
```

With `--run`, `mur eval diff` reads one [eval-run record](observability-schemas.md#eval-run-record)
instead of two sessions and prints how the baseline and the variant of that
[`mur eval run`](#mur-eval-run) compare. It reads nothing but the record, so a session that
[`trace.retain`](manifest.md#trace-retain) has pruned since leaves the comparison unchanged.

| Argument / Flag | Default | Description |
|---|---|---|
| `<run>` | `@1`, the most recent run | `@N` counting back from the newest run, the full `evr_` id, its last 4 or more characters (any case), or a path to the record file: anything containing `/` or ending `.json` |
| `--workdir` | `./workdir` | The baseline's workdir root, `<baseline capsule dir>/workdir`, whose records group holds the run's record |
| `--json` | off | Print the comparison as one JSON object |
| `--require` | none | A threshold the run must meet, in the [requirement grammar](#mur-eval-diff-require). Repeatable, and one value may hold several separated by commas. Only with `--run` |

`--run` and the two session arguments cannot be given together. A run that names nothing, an
ordinal out of range and a group with no run are refused with [`E-EVAL-002`](diagnostics.md).

The output has a header, one block per case and a total block:

```text
── Eval run: evr_01a16d24d4d073c1bed590ba1bf056d3 ─────────────────────────────
  dataset:  /home/dev/proj/eval.jsonl
  repeat:   3
  status:   complete
  baseline: /home/dev/proj/base/murmur.yaml
  variant:  /home/dev/proj/variant/murmur.yaml
  model:    claude-haiku-5-5

── case: fix_parser ────────────────────────
                       baseline                 variant                  delta (variant − baseline)
  check                1/3 pass                 3/3 pass                 +2
  spend per pass       105462                   27043.3                  -78418.7
  spend                35210 (31250–39002)      27120 (25480–28530)      -8090
  turns                4 (3–6)                  3 (3–4)                  -1
  input tokens         21840 (18210–30117)      15022 (14873–16540)      -6818
  cached tokens        9120 (0–11002)           8890 (7310–9020)         -230
  cache write tokens   4102 (3980–4570)         4022 (3870–4190)         -80
  output tokens        812 (640–1210)           590 (512–700)            -222
  time                 21.4s (18.0s–33.9s)      15.2s (14.1s–17.3s)      -6.2s
  mur trace diff /home/dev/.murmur/records/…/ses_01a1…/trace.jsonl /home/dev/.murmur/records/…/ses_01a2…/trace.jsonl
```

| Row | Each column | Delta |
|---|---|---|
| `check` | `k/n pass` over the arm's runs, plus `(j not run)` when a run never reached its check; `—` for a case with no check | Variant passes minus baseline passes |
| `spend per pass` | The arm's spend over its runs of the case divided by its strict passes on the case, as an integer or with one decimal. `no pass` when the arm has no strict pass; `—` for a case with no check, or when a launched run recorded no spend | Variant number minus baseline number, `—` unless both are numbers |
| `spend`, `turns`, `input tokens`, `cached tokens`, `cache write tokens`, `output tokens`, `time` | The median with the min–max spread when the arm has more than one run, the value itself for one, `—` when no run reported it | Variant median minus baseline median |
| `scorers` | `k/n pass` of the runs' `murmur/hook-eval` overall; printed only when some run has one | Variant passes minus baseline passes |

A *strict pass* is a run whose check result is `pass`. `spend` is the tokens the session's spend
meter was charged, the number [`inference.max_session_tokens`](manifest.md#field-inference)
counts, as the run's [`spend_tokens`](observability-schemas.md#eval-run-record) records it. It is
tokens, never money: convert it with your own price. In `spend per pass`, a run that staging
refused or whose start did not match was never launched and adds 0 tokens.

`time` is the agent's own time, the sum of the session's `task_end.duration_ms`. Tokens are the
provider's counts as the trace records them; `cached tokens` and `cache write tokens` are counted
beside `input tokens`, never inside them. Each repeat ends with the `mur trace diff` line pairing
its two sessions. The total block sums every run of each arm, and its delta is the difference of
the sums. Its `spend per pass` is the arm's spend over every run of a case that has a check,
divided by the arm's strict passes over every case. A run with no variant prints one column and
no delta; an interrupted run's header reads `incomplete: k of m runs recorded`.

With `--json`:

```json
{
  "run_id": "evr_01a16d24d4d073c1bed590ba1bf056d3",
  "complete": true,
  "repeat": 3,
  "runs_recorded": 6,
  "runs_expected": 6,
  "arms": [{"name": "baseline", "manifest": "…", "manifest_sha256": "…", "model": "…"}, …],
  "cases": [{
    "case_id": "fix_parser",
    "arms": {
      "baseline": {
        "runs": 3, "check_pass": 1, "check_runs": 3, "check_not_run": 0,
        "spend_tokens": {"median": 35210.0, "min": 31250, "max": 39002},
        "spend_per_pass": 105462,
        "turns": {"median": 4.0, "min": 3, "max": 6},
        "input_tokens": {…}, "cached_tokens": {…}, "cache_write_tokens": {…},
        "output_tokens": {…}, "agent_ms": {…},
        "scores_pass": null, "scores_runs": 0
      },
      "variant": {…}
    },
    "trace_diffs": [["<baseline trace.jsonl>", "<variant trace.jsonl>"], …]
  }],
  "total": {"baseline": {"runs": 3, "check_pass": 1, "check_runs": 3, "check_not_run": 0, "spend_tokens": 105462, "spend_per_pass": 105462, "turns": 13, …}, "variant": {…}}
}
```

| Key | Value |
|---|---|
| `cases[].arms.<arm>.<measure>` | `{median, min, max}` over the runs that reported the measure, or `null` when none did. `median` is a number that may be fractional: the mean of the middle two for an even count |
| `cases[].arms.<arm>.check_pass`, `check_runs`, `check_not_run` | The `check` row's counts. `check_runs` is 0 for a case with no check |
| `cases[].arms.<arm>.spend_per_pass` | The `spend per pass` row's number, or `null` for a case with no check, an arm with no strict pass, or a launched run that recorded no spend |
| `cases[].arms.<arm>.scores_pass` | Runs whose hook-eval overall is `pass`, or `null` when no run has one |
| `total.<arm>` | The same counts, each measure summed over every run of the arm (`null` when no run reported it), and the total block's `spend_per_pass` |
| `requirements` | With `--require` only: one object per requirement, keys below |
| `requirements_met` | With `--require` only: `true` when every requirement is met and the record is complete |

| `requirements[]` key | Value |
|---|---|
| `requirement` | The requirement with its arm named, for example `variant.spend-per-pass<=400000` |
| `arm` | `baseline`, `variant`, or `null` for `pass-lead` |
| `measure` | `passes`, `spend-per-pass` or `pass-lead` |
| `op` | `>=`, `<=`, `>` or `<` |
| `threshold` | The number given |
| `actual` | The run's number, or `null` when there is none to compare |
| `met` | Whether `actual op threshold` holds; `false` when `actual` is `null` |
| `reason` | `no strict pass` or `spend not recorded` when `actual` is `null`, otherwise `null` |

An outer capsule that edits a harness reads `cases[].arms.variant.check_pass` against
`check_runs` to decide whether the change helped, and the measures to weigh what it cost.

##### Requirements { #mur-eval-diff-require }

`--require` states a threshold the run must meet. Murmur ships no threshold: without `--require`,
`mur eval diff --run` exits `0` whatever the checks say. A requirement is
`[baseline.|variant.]<measure><op><number>`, written without spaces:

| Measure | The number it compares | Threshold |
|---|---|---|
| `passes` | The arm's strict passes over every case | A whole number, 0 or more |
| `spend-per-pass` | The arm's total `spend per pass` | A number of tokens, 0 or more, with an optional decimal fraction |
| `pass-lead` | The variant's strict passes minus the baseline's | A whole number, which may be negative. Takes no arm prefix |

The operator is `>=`, `<=`, `>` or `<`; quote the requirement so the shell does not read it as a
redirection: `--require 'variant.passes>=3'`. A `passes` or `spend-per-pass` requirement without a
prefix applies to the variant when the run has one, otherwise to the baseline. A
`spend-per-pass` requirement on an arm with no strict pass, or with a launched run that recorded
no spend, is not met.

The comparison prints as without `--require`, then the requirements block:

```text
── requirements ────────────────────────
  met      pass-lead>=4                 pass lead 6
  not met  variant.spend-per-pass<=999  spend per pass 1000
  not met  run is incomplete: 4 of 6 runs recorded
```

Each line states the requirement with its arm named and the run's number, or why there is none.
The number is the one compared, unrounded: a `spend per pass` of `1000/3` reads `333.3` in the
row and `333.3333333333333` here, and does not meet `spend-per-pass<=333.3`. The last line
appears only for an incomplete record.

| Outcome | Exit | Code |
|---|---|---|
| Every requirement met and the record complete | `0` | — |
| A requirement not met, or the record incomplete. The comparison, human or `--json`, is printed first | `1` | [`E-EVAL-005`](diagnostics.md) |
| `pass-lead` or a `variant.` requirement on a run with no variant. Nothing is printed | `1` | [`E-EVAL-006`](diagnostics.md) |
| A requirement that does not parse | `2` | usage error, `invalid value '<REQ>' for '--require <REQ>'` |

### `mur eval run`

Run a capsule once per case in a dataset, collect `eval.jsonl` from each run, judge each run's work by the case's check, and print a per-case summary and the comparison.

```bash
mur eval run [<capsule-dir>] [--dataset <dataset.jsonl>] [--variant <capsule-dir | manifest>] [--repeat <n>]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<capsule-dir>` | `.` | The baseline capsule: `<capsule-dir>/murmur.yaml` |
| `--dataset` | `./eval.jsonl` | The dataset file |
| `--variant` | none | A second manifest every case also runs against: a capsule directory, read as its `murmur.yaml`, or a manifest file. Its project directory is the manifest's directory |
| `--repeat` | `1` | How many times each case runs on each manifest. `0` is refused |

**Dataset format** — one JSON object per line:

```json
{ "case_id": "case_001", "task_path": "/path/to/task.md" }
{ "case_id": "case_002", "task_path": "tasks/fix.md", "start": "cases/repo", "check": "make test" }
{ "case_id": "case_003", "task_path": "tasks/fix.md", "start": "cases/repo", "check": { "command": "grep -q fixed main.txt", "files": "cases/checks", "timeout_secs": 120 } }
```

| Field | Required | Description |
|---|---|---|
| `case_id` | yes | Identifier passed as `MURMUR_CASE_ID` to hooks; appears in `dataset_run` records |
| `task_path` | yes | File to copy into the session's `task.md` before launch |
| `expected` | no | Any JSON value. `mur eval run` reads nothing from it and passes it to no hook or scorer |
| `start` | no | A directory copied into the session's [work folder](workdir.md#work-folder) before launch |
| `check` | no | A command run in the work folder after the session ends: a string, or an object |
| `check.command` | yes, in the object form | The command, split into a binary and its arguments the way the shell tool splits one: quotes group words, a backslash escapes one character, and nothing is expanded |
| `check.files` | no | A directory copied into the work folder's root just before the check's command runs. An existing file of the same name is overwritten |
| `check.timeout_secs` | no, `600` | How long the command may run before it is killed and the check reads `timed_out` |

Relative paths in `task_path`, `start` and `check.files` are resolved against the current
directory. `start` and `check.files` may hold only directories and regular files.

**Before anything runs**, every case is checked against every manifest. Nothing is staged and no
provider is called when one is refused:

| Refusal | Code |
|---|---|
| A `start` or `check.files` that is missing, is not a directory, or holds a symbolic link or special file; a `check.command` with no words; `check.timeout_secs: 0` | [`E-EVAL-003`](diagnostics.md) |
| A check whose binary is not in a manifest's [`capabilities.shell.allow`](manifest.md); a variant whose `inference.model` differs from the baseline's | [`E-EVAL-004`](diagnostics.md) |

**Order.** Cases run one after another. Within a case, repeat 1 runs the baseline then the
variant, repeat 2 the variant then the baseline, and so on alternately.

**What happens per run:**

1. Stages the session with `case_id` and `dataset_id` injected into the hook environment. Its work folder is `<manifest-dir>/workdir/<session-id>`, fresh and empty.
2. With `start`, copies it into the work folder, keeping every entry's permission bits, and compares the copy's [start digest](observability-schemas.md#start-digest) with the source's. A different digest is recorded as `start_mismatch`, and that run is not launched.
3. Copies `task_path` to `task.md` in the session's [runtime directory](workdir.md#runtime-directory). If the file does not exist, a warning is printed and the session runs without it.
4. Launches the session.
5. With `check`, once the launch has returned and every process the session started is dead: copies `check.files` into the work folder, keeping every entry's permission bits as for `start`, and runs the command there, then writes its output to `logs/check.log` in the session's records directory. See [The check](#mur-eval-run-check). Then writes the result as an [attachment](observability-schemas.md#record-attachments) on the session, as `mur trace attach` would; when the record does not verify or the file cannot be written, a warning is printed and the run goes on.
6. Reads the session's trace for its turns, tokens, spend, agent time and ending, and `hooks/eval.jsonl` from its [records directory](workdir.md#records-directory), where a scoring hook declared [`capabilities.filesystem.records: true`](manifest.md#hook-capabilities) writes it. A run with no such file reports `no_scores` and a warning naming that grant.
7. Prints a result line, `result: pass|fail|no_scores  session: <id>`, then `check: <result>` for a case with a check and `attached: <attachment-id>` when its result was attached. With `--variant` or `--repeat`, each run's lines start with `arm: baseline|variant  repeat: <n>`.
8. Rewrites the [eval-run record](observability-schemas.md#eval-run-record).

After all runs it prints the summary table, then the comparison [`mur eval diff --run`](#mur-eval-diff-run) prints, then the run's id:

```text
── Summary ──────────────────────────────────────
pass: 2/2

  case_001                 pass  success_check=1.00 turn_limit=1.00  (/path/to/workdir/...)
  case_002                 pass  success_check=1.00 turn_limit=1.00  (/path/to/workdir/...)

── Eval run: evr_01a16d24d4d073c1bed590ba1bf056d3 ─────────────────────────────
…

run: evr_01a16d24d4d073c1bed590ba1bf056d3
  hint: mur eval diff --run evr_01a16d24d4d073c1bed590ba1bf056d3
```

The hint adds `--workdir <baseline capsule dir>/workdir` when that is not `./workdir`, the
directory `mur eval diff --run` reads by default. `mur eval run` exits `0` when the run completes,
whatever the checks and scores say.

#### The check { #mur-eval-run-check }

The check runs under the containment the session's own shell commands had, rebuilt from the same
policy, declared floor and host reading:

| Applies to the check | As for the session |
|---|---|
| Its binary | Must be in `capabilities.shell.allow` |
| Landlock, seccomp, the composed root under `sealed` | The session's scope |
| Network | The session's `capabilities.network.allow`, in a network namespace of the check's own |
| Resource limits | The session's rlimits, in a cgroup scope of the check's own |
| `$HOME`, `$TMPDIR` | The session's `home/` and `tmp/` in its records directory. Under [`trace.records: light`](manifest.md#trace-records) both are created again for the check and removed when it exits if empty. |

The check is killed with everything it started at its timeout, and whatever it left running is
killed when it exits. It is not part of the session: its command, its files and its output appear
in no `task.md`, `MURMUR.md`, provider request, session environment or `trace.jsonl` line, and its
files reach the work folder only after the session's last process is dead. A symbolic link the
agent left where a check file goes is not followed: the check reads `error`, naming the path.

| Result | When |
|---|---|
| `pass` | The command exited `0` |
| `fail` | The command exited non-zero, or was killed for a resource limit, which the record names |
| `timed_out` | The command outran `check.timeout_secs` |
| `error` | `check.files` could not be copied, the containment could not be built, or the command could not start |
| `not_run` | The run never reached its check: staging failed or its start did not match |

**Non-obvious behaviour:**

- `mur eval run` reads `murmur.yaml` from `<capsule-dir>/murmur.yaml`. The capsule must declare `murmur/hook-eval` in its `artifacts:` block for a `result:` other than `no_scores` — the CLI does not inject the hook automatically.
- Each manifest reads its own `murmur.lock` and `.env` from its own directory, and resolves artifacts from its own `.murmur/artifacts` before the global store. If the baseline has no lockfile, one is created on its first staged run and reused; a variant's missing lockfile is never written. `.env` values load into one process, so a variable both files set takes the baseline's value.
- A run that fails to stage (e.g. missing artifact) is recorded as `stage_failed` and does not count toward `pass`; the run goes on with the next.
- `MURMUR_DATASET_ID` is taken from `observability.eval.dataset_id` in the manifest, not from the dataset file.

---

## `mur topology`

Query a Grafana Tempo instance for capsule session traces and render them as an interactive DAG in the default browser.

```bash
mur topology --otel-endpoint <URL> [--window <DURATION>] [--output <PATH>] [--port <PORT>]
```

| Flag | Default | Description |
|---|---|---|
| `--otel-endpoint` | required (or `MURMUR_OTEL_ENDPOINT` env) | Grafana Tempo HTTP query API endpoint (e.g. `http://localhost:3200`) — this is the **query port**, not the OTLP ingest port |
| `--window` | `1h` | Time window to query: `30m`, `1h`, `6h`, `24h`, `7d` |
| `--output` | — | Write HTML to this file path instead of opening a browser |
| `--port` | — | Serve the HTML on a local port and open browser at `http://127.0.0.1:<port>` |

**What the page shows:**

- Each **node** is one `capsule.session` span — capsule name, version, exit status, total duration
- Node **color** reflects exit status: green = ok, red = failed, yellow = running, orange = error/unknown
- **Edges** are directed parent → child, derived from W3C TraceContext parent span references across traces
- Edge **weight** encodes call volume (multiple A2A sends from the same parent to the same child)
- **Node tooltip** includes per-span timing: inference ms, tool call ms, shell ms

The graph requires capsules to have `observability.otel_endpoint` configured in their manifests. See [Work with capsule trace spans in Grafana](../how-to/grafana-tempo-spans.md) for the full setup guide.

**Examples:**

```bash
# open in browser from last hour
mur topology --otel-endpoint http://localhost:3200

# write HTML to file (no browser opened)
mur topology --otel-endpoint http://localhost:3200 --output /tmp/topology.html

# query last 6 hours, serve on port 8080
mur topology --otel-endpoint http://localhost:3200 --window 6h --port 8080

# read endpoint from environment
MURMUR_OTEL_ENDPOINT=http://localhost:3200 mur topology
```

**Exit codes:**

- `0` — Tempo reachable; HTML written (even when no traces found — empty graph with message)
- `1` — Tempo unreachable (`E-TOP-001`), HTTP query failed (`E-TOP-002`), parse error (`E-TOP-003`), or I/O error (`E-IO-003`)

When Tempo is reachable but no `capsule.session` spans exist in the time window, the command exits `0` and the HTML shows "No capsule sessions found in the selected time window."

The generated HTML is self-contained: all graph data is embedded as `window.TOPOLOGY_DATA` JSON; [vis.js Network](https://visjs.github.io/vis-network/docs/network/) is loaded from CDN. No server required to view the file.

---

## `mur search`

Search MAP, the public listing of Murmur artifacts at `https://map.murmur.nexus`, or an
[artifact index](artifact-index.md), for artifacts matching a keyword, and show each at the newest
version that fits this `mur`.

```bash
mur search <query> [--index <PATH|URL|local>] [--limit <n>]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<query>` | required | Case-insensitive keyword matched against the artifact's full name `<scope>/<name>`, its description, and its tags. `""` matches every artifact |
| `--index` | `registry.index_url`, else `https://map.murmur.nexus/facts.json` | `local` lists the global store `~/.murmur/artifacts/`; a value starting `http://` or `https://` is fetched; any other value is a file path, relative to the working directory or absolute. `--registry` is refused with exit status 2 and a hint naming `--index` |
| `--limit` | `10` | Maximum number of rows to show |

**Default behaviour (no `--index`):** fetches `registry.index_url`, else
[MAP's index](artifact-index.md#map), `https://map.murmur.nexus/facts.json`, which lists every
artifact MAP has found, in every scope. Override the URL with `registry.index_url` in the
effective (global + project-level, merged) config — see
[Artifact index and custom registry URL](config.md#artifact-index-and-custom-registry-url) and
[Configuration files](config.md#configuration-files).

A file or URL must be a schema 1 [artifact index](artifact-index.md), or it is refused with
[`E-IDX-002`](diagnostics.md#e-idx-002). Every version it lists is a candidate. `mur search` only
lists: `mur install` resolves each scope through
[its own source](installing-artifacts.md#sources-and-scopes), whatever the search read.

**Output format:**

```text
NAME                VERSION  RUNTIME  AUTH  DESCRIPTION
murmur/hook-old     —        hook     —     —
murmur/tool-editor  0.7.0    tool     —     Read, write and patch files in the workdir.
murmur/tool-git     0.2.0    tool     —     Structured git interface.

murmur/hook-old: 1.0.0 needs murmur:hook/lifecycle@0.8.0, this mur serves murmur:hook@0.9.0
murmur/tool-editor: 0.8.0 needs murmur:tool/run@0.3.0, this mur serves murmur:tool@0.2.0
```

| Column | Value |
|---|---|
| `NAME` | The full name, `<scope>/<name>` |
| `VERSION` | The newest version that [fits](artifact-index.md#fit) this `mur` on this host, or `—` when none does |
| `RUNTIME` | The artifact's role |
| `AUTH` | `required`, `optional` or `none`, as the index entry's `auth.requirement` declares. `—` when the entry has no `auth` or its requirement is not one of those words, and always with `--index local`. The credential name and the rest of `auth` are never shown |
| `DESCRIPTION` | The description, or `—` when there is none. A control character in any column prints as a space |

Under the table, each artifact whose newest version does not fit gets one line naming that
version and the reason:

| Line | Reason |
|---|---|
| `<scope>/<name>: <version> needs <interface>, this mur serves <package>@<version>` | The version names an interface at a version this `mur` does not serve. `(+N more)` follows when more than one interface is affected |
| `<scope>/<name>: <version> needs <interface>, this mur serves no version of <package>` | This `mur` serves no version of the interface's package |
| ``<scope>: not in registry.scopes.allow, so `mur install` refuses its artifacts`` | A listed artifact's scope is outside [`registry.scopes.allow`](config.md#allowed-scopes). One line per scope. Not printed with `--index local` |

With `--index local`, rows are the global store's artifacts under their full names. A version's
interfaces are the ones its store record lists, or read from its payload when the record lists
none.

When no artifacts match, prints `No results found.` and exits `0`.

**Examples:**

```bash
# Search every artifact MAP lists for git-related ones
mur search "git"

# Search only locally installed artifacts
mur search "editor" --index local

# Search another source's index
mur search "git" --index https://github.com/ana/murmur-artifacts/releases/latest/download/artifacts-index.json

# Read an index file in the working directory
mur search "git" --index ./artifacts-index.json

# Cap results at 3
mur search "tool" --limit 3
```

**Errors:**

| Code | When |
|---|---|
| `E-IO-003` | The index file is missing or unreadable, the URL cannot be reached, or the server answers with a non-2xx status. The message names the path or URL |
| [`E-IDX-002`](diagnostics.md#e-idx-002) | The document is not a schema 1 index: another `schema`, a `schema_version` key, not JSON, or a field that breaks the [format](artifact-index.md#fields). The message names the path or URL |

---

## `mur index`

Write the [artifact index](artifact-index.md) for one release's `.mur.zip` assets.

```bash
mur index <DIR> --repo <OWNER/REPO> --release <TAG> [--merge <INDEX>] [-o <FILE>]
```

| Argument / Flag | Default | Description |
|---|---|---|
| `<DIR>` | required | Directory holding the release's assets. Every regular file directly in it whose name ends `.mur.zip` is indexed; every other entry is ignored |
| `--repo` | required | The GitHub repository `<owner>/<repo>` the release belongs to. The index's scope is `murmur` for `murmur-nexus/murmur-artifacts`, otherwise the owner lowercased |
| `--release` | required | The release tag holding the assets, recorded on every version in `<DIR>`. Must be non-empty with no whitespace |
| `--merge` | none | An earlier index of the same scope. Every version it lists that `<DIR>` does not hold is kept unchanged. May name the output file |
| `-o`, `--output` | `artifacts-index.json` | File to write. Replaced whole, through a temporary file beside it, so a refusal leaves an existing file as it was |

Each `.mur.zip` must hold a packed `murmur.yaml` whose `name:` and `version:` match its file name,
`<name>-<version>.mur.zip`. A WASM payload must
carry a component `mur index` can read — its `capsule.wasm` or one root `*.wasm` — or it is refused
with [`E-IDX-001`](diagnostics.md#e-idx-001) naming why. A [preset](installing-artifacts.md#presets) carries
none and is indexed as `kind: "preset"`; one holding an entry named from `/` or with a `..`
component, a symlink, two entries naming one path, or more than the decompression ceiling, is
refused with `E-IDX-001` naming the entry, and no index is written. How each field is derived is under
[How `mur index` derives each field](artifact-index.md#derivation).

With `--merge`, a version both indexes hold is written from `<DIR>`. When its digest differs from
the one the earlier index lists, it is counted as replaced.

**Output:**

```text
Indexed 26 artifacts (36 versions) for scope murmur into artifacts-index.json; 10 versions kept from previous.json, 16 replaced
```

The part after `;` is printed only with `--merge`.

**Example:**

```bash
mur index release --repo ana/murmur-artifacts --release v1.1.0 --merge previous/artifacts-index.json -o release/artifacts-index.json
```

**Errors:**

| Code | When |
|---|---|
| [`E-IDX-001`](diagnostics.md#e-idx-001) | A `.mur.zip` in `<DIR>` cannot be indexed, or `<DIR>` holds none |
| [`E-IDX-002`](diagnostics.md#e-idx-002) | The `--merge` index is not a schema 1 index |
| [`E-IDX-003`](diagnostics.md#e-idx-003) | `--repo` or `--release` is unusable, or the `--merge` index has another scope |
| `E-IO-003` | `<DIR>` or the `--merge` file cannot be read, or the output cannot be written |

---

## `mur version` { #mur-version }

Print this `mur`'s version, the commit it was built from, the [WIT level](wit-levels.md) it serves,
that level's package versions, and the machine-readable commands it serves.

```bash
mur version [--json]
```

| Flag | Default | Description |
|---|---|---|
| `--json` | off | Print one JSON object instead of text: `mur_version`, `commit`, `wit_level`, `packages` and `commands` |

**Output:**

```text
mur 1.1.0-dev
commit 0123456789abcdef0123456789abcdef01234567
WIT level 5

PACKAGE                  VERSION
murmur:artifact-manager  0.1.0
murmur:capsule           0.1.0
...
murmur:tool-registry     0.2.0
```

The second line is `commit unknown` when the build had none of these:

- a git checkout of this source
- a `.cargo_vcs_info.json`
- the commit `git archive` writes into the source, which a GitHub source tarball also carries

One row per package of the served level, in ascending order, each column
padded to its widest cell plus two spaces.

**Output (`--json`):** one pretty-printed object and a newline.

```json
{
  "mur_version": "1.1.0-dev",
  "commit": "0123456789abcdef0123456789abcdef01234567",
  "wit_level": 5,
  "packages": [
    {
      "package": "murmur:artifact-manager",
      "version": "0.1.0"
    }
  ],
  "commands": {
    "control show --json": 1,
    "conversation ls --json": 1,
    ...
    "version --json": 1
  }
}
```

| Key | Type | Holds |
|---|---|---|
| `mur_version` | string | This `mur`'s version, as `mur --version` prints it: `X.Y.Z` for a release, `X.Y.Z-dev` for a build from `main`, where `X.Y.Z` is the next release |
| `commit` | string or `null` | The 40-character lowercase hex git commit this `mur` was built from. `null` when the build had none of a git checkout of this source, a `.cargo_vcs_info.json`, or the commit `git archive` writes into the source |
| `wit_level` | integer | The WIT level this `mur` serves |
| `packages` | array | Every package of that level, ascending, each `{"package", "version"}` |
| `commands` | object | One key per machine-readable command, as it is typed after `mur`, in ascending order. Each value is the positive schema number of that command's output. See [Driving mur from another program](#machine-interface) |

The keys print in this order. `mur --version` prints `murmur-cli <version>` only.

---

## `mur beta`

List, enable and disable beta features. A beta feature works once you enable it, in a `mur` that
includes it:

| Your `mur` | Beta features it includes |
|---|---|
| A release after 0.14.0, from the [install script](../getting-started/install.md) or `cargo install --locked murmur-cli`; or a `cargo build` in a checkout | Every one; `mur beta enable <feature>` is all it takes |
| Built with `--no-default-features`, or a release up to 0.14.0 | None |

[`mur beta list`](#mur-beta-list) shows which yours includes.

```bash
mur beta list
mur beta enable  <feature>
mur beta disable <feature>
```

| Feature | Cargo feature | Commands it unlocks |
|---|---|---|
| `mur-new` | `beta-mur-new` | [`mur new "<task description>"`](#mur-new-task) |
| `mur-topology` | `beta-mur-topology` | [`mur topology`](#mur-topology) |

[`mur deploy`](#mur-deploy-run) and [`mur destroy`](#mur-destroy) are in every build and need no
beta feature. `mur beta enable mur-deploy` and `mur beta disable mur-deploy`, which older
instructions name, exit `0`: the first writes nothing, and the second removes `mur-deploy` from
`beta.enabled` when the file holds it.

### Running a beta command { #beta-refusals }

A beta command that cannot run exits `1` and says why. `--help` and `mur help <command>` get the
same answer as the command itself. `mur --help` lists a beta command only once it is enabled.

| Your `mur` | The message says | What to do |
|---|---|---|
| Includes the feature, which is not enabled | `which is not enabled` | `mur beta enable <feature>` |
| Was built without the feature | `which this build of mur does not include` | Install a release after 0.14.0 with the [install script](../getting-started/install.md) or `cargo install --locked murmur-cli`, or rebuild without `--no-default-features`; then enable it |

```bash
mur topology
# error: `mur topology` belongs to the beta feature mur-topology, which is not enabled
#   hint: run `mur beta enable mur-topology` to enable it
```

### `mur beta list`

Lists every beta feature, whether this build includes it, and whether it is enabled. It reads the
global and project config merged (see [Configuration files](config.md#configuration-files)), so a
feature enabled in either `~/.murmur/config.yaml` or `<cwd>/.murmur/config.yaml` counts.

```text
Beta features:

  mur-new        built in   enabled    LLM-powered manifest generation from a task description
  mur-topology   built in   disabled   Capsule session graph viewer — requires a running Grafana Tempo OTel backend

Use `mur beta enable <name>` or `mur beta disable <name>` to opt in or out.
```

| Build column | State column | Meaning |
|---|---|---|
| `built in` | `enabled` or `disabled` | This `mur` includes the feature |
| `not built` | `saved` or `not saved` | This `mur` lacks the feature; `saved` means the name is in your config for a build that has it |

When any feature is `not built`, the list also names the Cargo feature each one needs and how to
get a `mur` that includes it.

### `mur beta enable <feature>`

Adds `feature` to `beta.enabled` in `~/.murmur/config.yaml`; there is no project-level flag.
Enabling a feature twice changes nothing and exits `0`. On a `mur` built without the feature, the
name is saved, exit `0`, and the output says it has no effect in this build.

A name that is not in the table of beta features is refused with exit `2`, and nothing is written:

```bash
mur beta enable topology
# error: 'topology' is not a beta feature of mur
#
#   tip: did you mean 'mur-topology'?
#   known beta features: mur-new, mur-topology
```

### `mur beta disable <feature>`

Removes `feature` from `beta.enabled` in `~/.murmur/config.yaml`. Disabling a feature that is not
enabled exits `0`. A name that is not a beta feature is removed if the file holds it, and refused
with exit `2` if it does not.

**Persistence:** enabled flags are written to `~/.murmur/config.yaml` under the `beta:` section.
See [Configuration files](config.md#configuration-files).

---

## `mur config`

Read and write individual keys in the CLI config files described in
[Configuration files](config.md#configuration-files).

```bash
mur config set <key> <value> [-g|--global]
mur config get <key> [-g|--global]
mur config scopes
```

### `mur config set <key> <value>`

Writes `<key>` to the project-level file at `<cwd>/.murmur/config.yaml` by default. Pass
`-g`/`--global` to write `~/.murmur/config.yaml` instead.

These dotted keys are settable:

| Key | Maps to |
|---|---|
| `registry.index_url` | `registry.index_url` |
| `registry.scopes.allow` | [`registry.scopes.allow`](config.md#allowed-scopes), from a comma-separated value: `murmur,acme`, `'*'` for every scope, or `''` for none. Replaces the whole list. An entry that is no scope, or `local`, is refused with [`E-CFG-003`](diagnostics.md#e-cfg-003) and nothing is written |
| `inference.provider` | `inference.provider` |
| `inference.model` | `inference.model` |
| `inference.api_key` | `inference.api_key`. Also prints a note that `mur run` reads provider keys from `credentials.<NAME>` |
| `inference.endpoint` | `inference.endpoint` |
| `spend.machine_tokens_per_day` | [`spend.machine_tokens_per_day`](config.md#spend), from a positive whole number of tokens such as `20000000`. Any other value, `0` included, is refused with [`E-CFG-006`](diagnostics.md#e-cfg-006) and nothing is written. A project file's value only lowers the global one |
| `credentials.<NAME>` | One entry of [`credentials:`](config.md#credentials). `-g` only; `NAME` matches `[A-Z_][A-Z0-9_]*`. Running capsules use a replaced entry on their next inference request |
| `oauth.<NAME>.<field>` | One field of an [`oauth:`](config.md#oauth) entry: `token_url`, `authorize_url`, `client_id`, `client_secret`, `scopes` (comma-separated) or `authorize_params.<key>`. `-g` only; `NAME` matches `[A-Z][A-Z0-9_]*`. A value the field cannot hold, or a `NAME` outside the grammar, is refused with [`E-CFG-006`](diagnostics.md#e-cfg-006), naming the key and not the value, and nothing is written. When the entry still lacks `token_url` or `client_id`, a note on stderr names them |

The config file holds these keys too. `mur config set` and `mur config get` refuse each one, and
any path inside it such as `host_paths[0].path`, with `E-CFG-002` and a hint naming the file to
edit; nothing is written:

| Key | Why it is edited by hand | File to edit |
|---|---|---|
| [`registry.sources`](config.md#registry-section) | A list of sources, each a `repo:` and a `token:` | The file the command targets |
| [`beta.enabled`](config.md#beta-section) | A list of feature names. [`mur beta enable`/`mur beta disable`](#mur-beta-enable-feature) write it in `~/.murmur/config.yaml` | The project file, by hand; the global file through `mur beta` |
| [`containment`](containment.md#field-containment) | A containment class, checked when the config is loaded | The file the command targets |
| [`host_paths`](config.md#host-paths) | A list of host folders that only the global config may hold | `~/.murmur/config.yaml`, with or without `-g` |
| [`cgroup.user_scope`](config.md#cgroup) | A systemd unit name that only the global config may set | `~/.murmur/config.yaml`, with or without `-g` |
| [`oauth`](config.md#oauth), `oauth.<NAME>`, and any key under an entry other than the fields above | Maps of OAuth credential entries that only the global config may hold | `~/.murmur/config.yaml`, with or without `-g` |

```bash
mur config set -g host_paths ~/src
# error[E-CFG-002]: mur config set does not write host_paths
#   hint: host_paths is a list of host folders that only the global config may hold; edit ~/.murmur/config.yaml to change it
```

Setting a key never clobbers other keys already present in the target file:

```bash
mur config set registry.index_url https://example.com/artifacts-index.json
# Set registry.index_url in ./.murmur/config.yaml

mur config set inference.model claude-haiku-4-5-20251001 -g
# Set inference.model in ~/.murmur/config.yaml
```

Any other dotted key — a known config field or not — is rejected with `E-CFG-002` and writes
nothing:

```bash
mur config set nonsense.field value
# error[E-CFG-002]: unsupported config key 'nonsense.field'
#   hint: supported keys: registry.index_url, registry.scopes.allow, inference.provider, inference.model, inference.api_key, inference.endpoint, spend.machine_tokens_per_day, credentials.<NAME>, and oauth.<NAME>.<field> with -g, where <field> is token_url, authorize_url, client_id, client_secret, scopes or authorize_params.<key>
```

`credentials.<NAME>` without `-g`, or with a `NAME` outside the grammar, and
`oauth.<NAME>.<field>` without `-g`, are refused with the same code:

```bash
mur config set credentials.ANTHROPIC_API_KEY sk-ant-...
# error[E-CFG-002]: 'credentials.ANTHROPIC_API_KEY' can only be set in the global config
#   hint: credentials are read from the global config (~/.murmur/config.yaml) only; run `mur config set -g credentials.ANTHROPIC_API_KEY <key>`
```

!!! warning "`inference.api_key` is always global"
    `inference.api_key` is the one key that ignores the project-wins merge rule below — the
    *effective* config always takes it from the global file, never the project file. Running
    `mur config set inference.api_key <value>` **without** `-g` still writes the value to the
    project file, but it prints a warning first and the value has no effect on what `mur`
    actually uses:

    ```text
    warning: writing a literal inference.api_key to ./.murmur/config.yaml has no effect; inference.api_key is always read from the global config (~/.murmur/config.yaml) — this project-level value will be ignored when resolving effective config
    ```

    No warning is printed for a `${VAR}`-shaped value — see
    [`inference.api_key` is always global](config.md#inferenceapi_key-is-always-global).

### `mur config get <key>` { #mur-config-get }

Prints `<key>`'s value from the file `mur config set` writes: `<cwd>/.murmur/config.yaml` by
default, `~/.murmur/config.yaml` with `-g`/`--global`. It reads that one file, not the merged
config, and never creates or changes a file.

```bash
mur config get -g spend.machine_tokens_per_day
# 20000000
```

| Key | Prints on stdout |
|---|---|
| `registry.index_url`, `inference.provider`, `inference.model`, `inference.endpoint` | The value. An empty `inference` value is unset |
| `registry.scopes.allow` | The entries joined with `,`, the form `mur config set` takes back: `murmur,acme`, `*`, or an empty line for `[]` |
| `spend.machine_tokens_per_day` | The number |
| `oauth.<NAME>.<field>`, with `-g` | The value as written. `scopes` is joined with `,`; `client_secret` prints the `${NAME}` reference |

An unset key, or a missing file, prints nothing on stdout, one line on stderr, and exits `0`:

```bash
mur config get -g spend.machine_tokens_per_day
# spend.machine_tokens_per_day is not set in ~/.murmur/config.yaml
```

Every refusal exits `1`, with `E-CFG-002` unless the table names another code:

| Key | Refusal |
|---|---|
| `inference.api_key`, `credentials.<NAME>` | `mur config get does not print <key>`: the value is a secret, and the hint names the file to open |
| `oauth.<NAME>.<field>` without `-g` | `'<key>' can only be read from the global config`, with a hint giving the `-g` command |
| `oauth.<NAME>.client_secret` holding anything but a `${NAME}` reference | [`E-CFG-007`](diagnostics.md#e-cfg-007): the value may be the secret itself, and is not printed |
| A key the config file holds that is edited by hand (the table above) | `mur config get does not read <key>`, with a hint naming the file |
| Any other key | `unsupported config key '<key>'`, with a hint listing the keys `get` reads |

```bash
mur config get -g credentials.ANTHROPIC_API_KEY
# error[E-CFG-002]: mur config get does not print credentials.ANTHROPIC_API_KEY
#   hint: it holds a secret; open ~/.murmur/config.yaml to read it
```

### `mur config scopes` { #mur-config-scopes }

Prints the scopes `mur` may fetch artifacts from, the effective
[`registry.scopes.allow`](config.md#allowed-scopes), then each file it read and what that file
sets. It writes nothing and asks no source.

```text
Allowed scopes: acme, murmur
  system   /etc/murmur/config.yaml          no file
  global   /home/ana/.murmur/config.yaml    acme, murmur, tools
  project  /home/ana/work/.murmur/config.yaml  does not set registry.scopes.allow
```

| First line | When |
|---|---|
| `Allowed scopes: murmur (no config file sets registry.scopes.allow)` | No file sets the key |
| `Allowed scopes: <scope>, …` | The scopes every file that sets the key allows, sorted |
| `Allowed scopes: every scope` | Every file that sets the key holds `'*'` |
| `Allowed scopes: no scope` | The files leave no scope in common, or one holds `[]` |

Each file line names the layer (`system`, `global`, `project`), the path, and one of:

| Value | Meaning |
|---|---|
| `no file` | The file does not exist |
| `does not set registry.scopes.allow` | The file exists and has no `registry.scopes.allow` |
| `<scope>, …` | The file's list |
| `*, every scope` | The file holds `'*'` |
| `[], no scope` | The file holds `[]` |

A file that cannot be read or holds an invalid list is refused as every other command refuses it:
`E-IO-003` or [`E-CFG-003`](diagnostics.md#e-cfg-003).
