# Roster Schema

A `roster.yaml` declares a formation: the capsules that run together as its **members**, the one
**entry member** that receives the formation's task, and which members may call which. It sits in
the project directory `mur run --roster` names, which needs no `murmur.yaml` of its own.

```yaml
roster_version: 1
members:
  - name: planner
    capsule: local/planner
    version: 0.3.0
    entry: true
  - name: coder
    capsule: local/coder
    version: 1.2.0
  - name: reviewer
    capsule: local/reviewer
    version: 0.9.0
reachability:
  - from: planner
    to: [coder, reviewer]
  - from: reviewer
    to: [coder]
```

[`mur run --roster`](cli.md#mur-run-roster) admits a roster and launches it — see
[Launching a formation](#launch). [`mur doctor`](cli.md#mur-doctor) admits it and reports the
result. `mur run` without `--roster` does not read `roster.yaml`.
[`mur new --roster <NAME>`](cli.md#mur-new-roster) writes a two-member roster, with a source
directory for each member, that admission accepts as written.

## Fields { #fields }

Every key is listed below. Any other key, at any level, is refused with
[`E-ROS-001`](diagnostics.md#e-ros-001).

| Field | Type | Required | Notes |
|---|---|---:|---|
| `roster_version` | integer | yes | Must be `1`. |
| `members` | list | yes | At least one entry. Order matters: admission reports faults in this order. |
| `members[].name` | string | yes | The member's name within this roster. Matches `^[a-z][a-z0-9-]{0,31}$`. Unique within the roster. |
| `members[].capsule` | string | no | Required for an installed member. The installed capsule the member runs, by its full name, `<scope>/<name>` — see [Artifact names](../concepts/registry.md#artifact-names). A capsule installed from its `.mur.zip` file is `local/<name>`. A bare name is refused with [`E-ROS-001`](diagnostics.md#e-ros-001) and a hint naming its scoped forms. Two members may run the same capsule. |
| `members[].version` | string | no | Required with `capsule`. The exact version of `capsule`. Not blank, and not `latest`, `stable` or `edge`. An unquoted number such as `1.10` reads as its text, as `artifacts[].version` does in `murmur.yaml`. Refused beside `source`. |
| `members[].source` | string | no | Required for a source member. A folder holding the member's `murmur.yaml` and `murmur.lock`, relative to the directory holding `roster.yaml`. May climb out of it with `..`. Not blank and not absolute. Refused beside `capsule` or `version`. Two members may name the same folder. See [Source members](#source-members). |
| `members[].entry` | boolean | no | `true` on exactly one member. Default: `false`. |
| `members[].model` | string | no | The model the member runs in place of its manifest's `inference.model`. Not blank. See [A member's model, effort and thinking](#member-inference). |
| `members[].effort` | string | no | The `effort` the member runs in place of its manifest's `inference.effort`. One word of at most 64 bytes, as [`inference.effort`](manifest.md#inference-effort-thinking) is read. |
| `members[].thinking` | `enabled` or `disabled` | no | The `thinking` the member runs in place of its manifest's `inference.thinking`. |
| `members[].reads_lead` | boolean | no | `true` lends the member the entry member's work folder, read-only. Default: `false`. Refused on the entry member. See [Lending the lead's work folder](#reads-lead). |
| `reachability` | `all` or list | no | Which members may call which. Default: no member may call another. An empty list means the same. |
| `reachability[].from` | string | yes | The calling member. |
| `reachability[].to` | list of strings | yes | The members `from` may call. At least one, never `from` itself, and never the entry member. |

A key written with no value, such as `entry:`, is the same as an absent key.

Every member has exactly one of two forms. A member with both, or with neither, is refused with
[`E-ROS-001`](diagnostics.md#e-ros-001).

| Form | Keys | Runs |
|---|---|---|
| Installed member | `capsule` and `version` | An installed artifact — see [Members and versions](#members) |
| Source member | `source` | The capsule folder it names — see [Source members](#source-members) |

```yaml
members:
  - name: lead
    source: ../capsules/lead
    entry: true
  - name: helper
    capsule: local/helper
    version: 1.0.0
```

## Members and versions { #members }

An installed member is a capsule at an exact version. Admission looks it up in the project store
(`.murmur/artifacts/`) and then the global store (`~/.murmur/artifacts/`), the order
`mur run --capsule` uses, and binds the member to the sha256 of the artifact it found.
`mur install` with no argument in the roster's folder installs every member, and every artifact
each one pins, into that folder's store; see
[Capsules and rosters](installing-artifacts.md#capsules-and-rosters). The roster's folder is then
the project root of every command run in or below it, whether or not it holds a `murmur.yaml`.

The `murmur.yaml` beside the roster is a member only when a member names its capsule.

### `murmur.lock` { #murmur-lock }

When the project's `murmur.lock` pins a member's capsule, the version and hash admission resolved
must match the pin, or the roster is refused with [`E-REG-005`](diagnostics.md#index). A capsule
the lock does not pin is admitted at the version the roster names. Admission never creates or
changes `murmur.lock`. A [source member](#source-members) is never checked against it.

## Source members { #source-members }

A source member runs a capsule folder that is never built or installed, as `mur run` run by hand
in that folder runs it. Its folder is `<directory holding roster.yaml>/<source>`, whatever the
current directory.

| What | For a source member |
|---|---|
| Name and version | Its folder's `murmur.yaml` `name` and `version`, shown as `name@version from <source>` in `mur doctor` and in launch output |
| Admission | The folder exists, holds a `murmur.yaml` that parses, and holds a `murmur.lock` that parses and pins every artifact that `murmur.yaml` declares without `source:`. Otherwise [`E-ROS-007`](diagnostics.md#e-ros-007) |
| Files its manifest names by relative path | Read from its folder, such as `inference.system_prompt_file` |
| Stores and lock | Its folder's: `.murmur/artifacts/` in the folder, then the global store, and the folder's `murmur.lock`. Whether its artifacts are installed is checked when it starts, as for an installed member |
| `.env` | The `.env` in its folder |
| Bytes | Not bound at admission: it runs its folder as the folder is at launch |
| Writes to its folder | None from the launch. A member granted [`capabilities.install`](manifest.md#field-install) records what it pulls or removes in the folder's `murmur.lock` |

Run `mur install` in the folder to write its `murmur.lock`.

## Published rosters { #published-roster }

A roster folder becomes an artifact when a `murmur.yaml` declaring `runtime: roster` sits beside
its `roster.yaml`. `mur build` packs it into one `.mur.zip` that `mur publish`, `mur index` and
`mur install` take like any other artifact, and `mur run --roster <scope>/<name> --roster-version
<version>` runs it by name.

```text
roster-review/
├── murmur.yaml          # runtime: roster
├── roster.yaml
└── capsules/
    └── lead/
        ├── murmur.yaml  # the private member's capsule
        └── murmur.lock  # written by `mur install` in this folder
```

| Field of the roster's `murmur.yaml` | Required | Value |
|---|---|---|
| `name` | yes | The roster's bare name. By convention it starts with `roster-` |
| `version` | yes | Its exact version |
| `runtime` | yes | `roster` |
| `description` | no | What the roster does; [`mur index`](cli.md#mur-index) records its first sentence |
| `requires` | no | The lowest `mur` and Nexus releases it needs; see [`requires:` block](manifest.md#artifact-requires) |
| `requires_files` | no | Files of the roster folder packed beside `roster.yaml` |

`roster.yaml` is unchanged. A member named by `capsule:` and `version:` is a **published member**:
the archive names it and does not hold it. A member named by `source:` is a **private member**:
its folder travels in the archive, so it must hold:

| Rule | Refused by `mur build` with |
|---|---|
| `source:` names a folder strictly inside the roster folder, as written and after links are followed | [`E-BLD-012`](diagnostics.md#e-bld-012) |
| The folder holds a `murmur.yaml` that `mur build` of that folder alone would pack | `E-BLD-012` |
| The folder holds a `murmur.lock` pinning every artifact its `murmur.yaml` declares, at the version declared. Run `mur install` in the folder to write it | `E-BLD-012` |
| No artifact of the member names its own `source:` | `E-BLD-012` |

`mur build` also runs the checks of [admission](#admission) that read no store: unique member
names, one entry member and reachability names. A malformed `roster.yaml` is
[`E-ROS-001`](diagnostics.md#e-ros-001).

### The archive { #roster-archive }

| Entry | What it is |
|---|---|
| `murmur.yaml` | The roster's manifest, byte for byte |
| `roster.yaml` | Byte for byte |
| Each of the roster's `requires_files` | Byte for byte |
| `<source>/…` | Each private member's folder, under its `source:` path with `.` and `..` resolved: what `mur build` of that folder packs, plus its `murmur.lock`. Two members naming one folder pack it once |
| `murmur-summary.json` | Generated; see [The summary](#roster-summary) |
| `murmur-build.json` | The newest WIT level this `mur` serves: a roster packs no component |

Building an unchanged folder twice gives the same bytes.

### The summary { #roster-summary }

`murmur-summary.json` says what the roster runs and what it pins, read from the archive's own
files and nothing else: no environment variable, store or clock. `mur install`, `mur publish`,
`mur index` and `mur run --roster … --roster-version …` each compute it again from the archive and
refuse an archive whose packed summary differs or is missing, with
[`E-REG-019`](diagnostics.md#e-reg-019) (`mur index`: [`E-IDX-001`](diagnostics.md#e-idx-001)),
before anything is stored, indexed or launched.

It is `serde_json` pretty JSON with sorted keys and a trailing newline:

| Field | Value |
|---|---|
| `schema` | `1` |
| `type` | `roster` |
| `name`, `version` | From the roster's `murmur.yaml` |
| `requires` | The roster's `requires:`, only the keys declared; `{}` when none |
| `roster.members[]` | One object per member, in `roster.yaml` order |
| `roster.reachability` | `"none"`, `"all"`, or the rules as `[{"from": …, "to": […]}]` in file order |

| Member field | Present on | Value |
|---|---|---|
| `name`, `entry`, `reads_lead` | Every member | As `roster.yaml` gives them; `false` when absent |
| `overrides` | Every member | The member's `model`, `effort` and `thinking`, only those set |
| `published` | A published member | `{"name": "<scope>/<name>", "version": …}` |
| `source` | A private member | Its folder in the archive |
| `capsule` | A private member | Its `murmur.yaml` `name` and `version` |
| `requires` | A private member | Its `murmur.yaml` `requires:`, only the keys declared |
| `pins` | A private member | Each artifact its `murmur.yaml` declares, in order: `name`, `version` and the `sha256` its `murmur.lock` records |
| `permissions` | A private member | Its `murmur.yaml` `capabilities:` mapping as written; `{}` when absent |

```json
{
  "name": "roster-review",
  "requires": {
    "mur": "0.18.0"
  },
  "roster": {
    "members": [
      {
        "capsule": {
          "name": "lead-capsule",
          "version": "0.1.0"
        },
        "entry": true,
        "name": "lead",
        "overrides": {},
        "permissions": {
          "network": {
            "allow": [
              "localhost"
            ]
          }
        },
        "pins": [
          {
            "name": "ana/driver-anthropic",
            "sha256": "<64 hex digits>",
            "version": "0.1.0"
          }
        ],
        "reads_lead": false,
        "requires": {},
        "source": "capsules/lead"
      },
      {
        "entry": false,
        "name": "helper",
        "overrides": {},
        "published": {
          "name": "ana/helper-capsule",
          "version": "0.1.0"
        },
        "reads_lead": false
      }
    ],
    "reachability": "none"
  },
  "schema": 1,
  "type": "roster",
  "version": "0.1.0"
}
```

### Installing a roster { #roster-install }

`mur install <scope>/roster-<name>@<version>` stores the roster, then:

| What | Where it goes | Held to |
|---|---|---|
| The roster | The target store: the global store with `-g`, else the project store. Only the roster is written to the project's `murmur.lock` | The fit, its summary |
| Each published member | The target store, `pinned_by` the roster, with every artifact it pins in turn | The fit, the scope allow-list |
| Each pin of each private member | The global store, whatever the target, `pinned_by` the roster: private members resolve from it | The `sha256` its member's `murmur.lock` records, else [`E-REG-002`](diagnostics.md#e-reg-002) for that pin while the rest stay stored; the scope allow-list |

Every pin's scope is checked against `registry.scopes.allow` before anything is stored
([`E-REG-018`](diagnostics.md#e-reg-018)). A pin under a
[reserved scope](../concepts/registry.md#reserved-scopes) that no store holds is refused with
[`E-REG-001`](diagnostics.md#e-reg-001). A pin shared by several members is installed once.

### Running a roster by name { #roster-run-by-name }

```bash
mur run --roster ana/roster-review --roster-version 0.1.0 --task "Review the change"
```

The roster resolves from the current directory's project store, then the global store, as
`mur run --capsule` resolves a capsule. Its stored hash, its `runtime`, its `requires.mur` and its
summary are checked; the archive is unpacked, without `murmur-summary.json` and
`murmur-build.json`, into `<murmur home>/formations/<frm_id>/_roster/`, then admitted and launched
as a roster folder is. A private member runs as
`mur run --manifest <_roster>/<source>/murmur.yaml`, so it resolves its pins from the global store.
The current directory is the project: installed members' store root, and the entry member's
`--workdir` unless one is given. A launch refused before its first member starts leaves no
formation directory.

Artifact names are one space across types: `--roster` refuses an artifact that is not a roster
with [`E-ROS-001`](diagnostics.md#e-ros-001), and `mur run --capsule` and a `capsule:` member refuse
a roster with `E-ROS-001` and [`E-ROS-007`](diagnostics.md#e-ros-007).

## A member's model, effort and thinking { #member-inference }

A member's `model`, `effort` and `thinking` run one capsule on a model and settings of the roster's
choosing, without editing or republishing the capsule. Two members, or two rosters, may run one
capsule on different models.

```yaml
members:
  - name: quick-review
    capsule: local/reviewer
    version: 1.0.0
    model: model-a
    effort: low
  - name: careful-review
    capsule: local/reviewer
    version: 1.0.0
    model: model-b
    effort: high
    thinking: enabled
```

| Key | Takes the place of |
|---|---|
| `model` | [`inference.model`](manifest.md#inference-config) |
| `effort` | [`inference.effort`](manifest.md#inference-effort-thinking) |
| `thinking` | [`inference.thinking`](manifest.md#inference-effort-thinking) |

A key the member sets replaces the manifest's value everywhere the session reads it: every request
the agent sends, a compaction call that inherits the primary's values, `--explain-scope` and the
trace. A key the member leaves out keeps the manifest's value. A member that sets no key runs
exactly what its manifest says. The keys never change:

- `inference.alternates`;
- an `inference.compaction` block that names its own `model`;
- `inference.max_tokens`, `inference.driver` and its `config`.

A key needs a capsule with an `inference:` block.

### The admission check { #member-inference-admission }

For each member that sets a key, admission applies the keys to the member's manifest and makes the
checks a launch makes at staging on the result, against every driver that inference names (the
primary and each alternate). Each driver is read from where the member's own launch reads it:

| Member | Stores | Version |
|---|---|---|
| Installed | The roster's project store, then the global store | The one the packed manifest declares |
| [Source](#source-members) | The folder's own store, `<folder>/.murmur/artifacts`, then the global store | The one the folder's `murmur.lock` pins |

The checks:

| Check | Launch code |
|---|---|
| The driver serves each model | [`E-RUN-068`](diagnostics.md#e-run-068) |
| Each model has an output cap and an input budget, within the driver's limits | [`E-RUN-052`](diagnostics.md#e-run-052), [`E-RUN-054`](diagnostics.md#e-run-054), [`E-RUN-055`](diagnostics.md#e-run-055) |
| The driver takes the `effort` and `thinking` for the model | [`E-RUN-070`](diagnostics.md#e-run-070) |

A failure, a capsule with no `inference:` block, or a driver no store holds refuses the roster with
[`E-ROS-009`](diagnostics.md#e-ros-009). The refusal names the member, the key, the value, and
whether the value came from `roster.yaml` or from the manifest: a manifest's `effort` the roster's
`model` does not take is the manifest's value. A member that sets no key is admitted without its
driver being read. Each member's own launch makes the same checks again at staging.

### Where the value in use shows { #member-inference-record }

| Where | What it shows |
|---|---|
| [`mur doctor`](cli.md#mur-doctor) | Under each member that sets a key, one line with the model, effort and thinking it runs, each marked `(roster)` or `(manifest)` |
| `session_start.model` and every `inference` line's `model`, `effort` and `thinking` | The values the session runs |
| [`session_start.effective_grants.inference.from_roster`](observability-schemas.md#effective-grants-inference) | The keys the roster set, in the order `model`, `effort`, `thinking`; `[]` when none |
| [`mur run --explain-scope --json`](cli.md#mur-run) | The same `inference` object |
| [`mur trace show`](cli.md#mur-trace-show) | An `inference:` line under `model:` naming the effort and thinking and the keys the roster set, for a session whose roster set any |

## The entry member { #entry-member }

The entry member receives the formation's tasks, splits each one up and hands the parts to the
members it may call. What it takes depends on the launch:

| Launch | The entry member |
|---|---|
| `mur run --roster --task "…"` | Runs that one task, and its outcome is the formation's outcome. The formation ends with it |
| `mur run --roster` | Takes tasks at its door, from the operator or a client, one after another, until the formation is stopped |

Either way the task is a task on its door: [`ListTasks`](agent-card.md#list-tasks) lists it,
`SubscribeToTask` follows it, and `CancelTask` reaches it.

The entry member is never called by a peer: no member holds a credential for its door. A rule
that lists it in `to` is refused with [`E-ROS-008`](diagnostics.md#e-ros-008).

| Reachability | The entry member calls | The entry member is called by |
|---|---|---|
| `all` | Every other member that serves peers, if it serves peers itself | No member |
| list of rules | The members its own rules list in `to` | No member |

To have a member report to the entry member, let the entry member call it: write a rule
`from: <entry>` with that member in `to`. The member's answer comes back into the entry member's
own task — see [Giving a member work](#member-calls).

## `reachability` { #reachability }

A rule means "`from` may call each member in `to`". Rules add together, and the same edge written
twice is one edge.

| Value | Edges |
|---|---|
| absent, or `[]` | None |
| `all` | Every ordered pair of distinct members that both declare [`exports.peer_tasks.accept: true`](manifest.md#field-exports-peer-tasks), except pairs into the entry member |
| list of rules | Each rule's `from` to each member in its `to` |

A rule names members only. Every member a rule lists in `to` must declare
`exports.peer_tasks.accept: true`, or the roster is refused with
[`E-ROS-005`](diagnostics.md#e-ros-005). A caller does not need to. A rule that lists the
[entry member](#entry-member) in `to` is refused with [`E-ROS-008`](diagnostics.md#e-ros-008).

## Authentication { #authentication }

When the roster has at least one edge, **every** member must declare
[`network.authentication`](manifest.md#field-network-authentication), including members on no
edge. A member's door is where the roster is enforced: a call from another member carries the
formation token its launcher issued for that edge, and the door checks it — see
[How reachability is enforced](#enforcement). A public door checks nothing and takes a task from
any caller. A missing declaration is refused with [`E-ROS-006`](diagnostics.md#e-ros-006).

A roster with one member, no `reachability`, or an `all` that pairs no members has no edges and
needs no authentication.

`murmur.yaml` refuses `network.authentication` beside a non-empty `capabilities.spawn.allow`
(`E-MAN-003`), so a member of a roster with edges cannot also delegate to child capsules.

## Admission order { #admission }

Admission admits the whole roster or refuses it with one code. It checks, in this order, and stops
at the first failure. Within a check, members are taken in roster order.

| Order | Check | Code |
|---:|---|---|
| 1 | `roster.yaml` reads and has the shape above | [`E-ROS-001`](diagnostics.md#e-ros-001) |
| 2 | Member names are unique | [`E-ROS-003`](diagnostics.md#e-ros-003) |
| 3 | Exactly one member has `entry: true` | [`E-ROS-002`](diagnostics.md#e-ros-002) |
| 4 | Every rule's `from` and `to` names a member | [`E-ROS-004`](diagnostics.md#e-ros-004) |
| 5 | No rule lists the entry member in `to` | [`E-ROS-008`](diagnostics.md#e-ros-008) |
| 6 | Each installed member is installed at its version, and its packed `murmur.yaml` parses. Each [source member](#source-members)'s folder holds a `murmur.yaml` that parses and a `murmur.lock` that pins its artifacts | [`E-ROS-007`](diagnostics.md#e-ros-007) |
| 6 | `murmur.lock` agrees with each installed member it pins | [`E-REG-005`](diagnostics.md#index) |
| 7 | Each member that sets `model`, `effort` or `thinking` runs values its driver takes | [`E-ROS-009`](diagnostics.md#e-ros-009) |
| 8 | Every member a rule calls serves peers | [`E-ROS-005`](diagnostics.md#e-ros-005) |
| 9 | With any edge, every member's door requires authentication | [`E-ROS-006`](diagnostics.md#e-ros-006) |

Checks 1–5 read no store and no source folder, so a roster with a structural fault is refused even
when no member is installed. Check 6 takes each member in turn through both rows before the next.

An admitted roster is then compared against each called member's `lifecycle`. When more members may
call a member than it holds tasks at once, [`W-ROS-001`](diagnostics.md#w-ros-001) names it and the
`lifecycle.queue_depth` that holds every caller. The roster is still admitted.

## Launching a formation { #launch }

[`mur run --roster`](cli.md#mur-run-roster) launches the admitted roster:

1. **Admit.** A `--workdir` that is not a directory and a `--context` that is not one path
   segment are refused first, then the roster is admitted as above. A refusal starts nothing.
2. **Mint.** One formation id and one signing key are minted for this launch. The key exists only
   in the launcher's memory.
3. **Start the peers.** Every member except the entry member starts at once, as its own
   `mur run --capsule <capsule> --capsule-version <version> --json` process — a source member as
   `mur run --manifest <folder>/murmur.yaml --json` — bound to `127.0.0.1`,
   in a [directory of its own](#member-directories), with its own
   [formation channel](#formation-channel) already holding its credentials. A peer takes work only
   at its door.
4. **Wait for each door.** A peer is ready when the door at the URL its readiness line reported
   serves an agent card naming the session id that line reported.
5. **Hand out addresses.** Each peer that may call other peers is sent their door URLs on its
   channel.
6. **Start the entry member.** The entry member starts last, with the lifecycle the launch sets
   in place of its manifest's, shown below. Its channel holds its credentials, its callees' door
   URLs and its role as the entry member before it starts.
7. **End.** When the entry member's process ends, for any reason, the formation ends: every peer
   is stopped and the signing key is dropped. See [How a formation ends](#launch-stop).

| Launch | The entry member's lifecycle | The formation ends |
|---|---|---|
| With `--task` | `--lifecycle-task-acceptance single --lifecycle-after-task exit`, and `--task` | When that task ends |
| Without `--task` | `--lifecycle-task-acceptance queue --lifecycle-after-task sleep`, with no [idle timeout](manifest.md#idle-timeout) | On [`mur stop <formation-id>`](cli.md#mur-stop-formation), a signal to the launcher, or `--deadline` |

`mur run --roster --deadline <SECONDS>` fixes one moment, counted from the launcher's start, and
passes it to every member as that member's deadline. Every member ends at the same instant however
far apart the members started. The same moment also bounds each peer's wait in step 4. See
[The deadline](cli.md#mur-run-deadline).

| Every member | Value |
|---|---|
| `MURMUR_FORMATION_ID` | The formation id minted in step 2 |
| `MURMUR_FORMATION_CHANNEL` | The number of the inherited file descriptor its [formation channel](#formation-channel) is read from |
| `MURMUR_FORMATION_LIFELINE` | The descriptor of the member's own [lifeline](#launch-stop). Set by the launcher; not for operators |
| `MURMUR_HOST_WARNINGS_REPORTED` | `1`: the launcher already printed [`W-SEC-013`](diagnostics.md#w-sec-013), so the member does not |
| Directory | The entry member runs in the folder `--workdir` names, or in the roster's project directory without it. Each peer runs in its own directory under `~/.murmur/formations/` — see [Member directories](#member-directories) |
| Stores | For an installed member, the roster's project: the project store, then the global store, and the project's `murmur.lock` — the stores admission read. For a [source member](#source-members), its folder's |
| Current directory | The launcher's, so a relative `--task` path names the same file |
| Roster keys | `--roster-model`, `--roster-effort` and `--roster-thinking`, in that order, for exactly the keys its entry sets. A member that sets none gets none — see [A member's model, effort and thinking](#member-inference) |
| The installed artifact | For an installed member, exactly the bytes admission bound it to. A member whose installed artifact changed since admission refuses with [`E-RUN-047`](diagnostics.md#e-run-047). A source member runs its folder as it is at launch |

### Member directories { #member-directories }

| Member | Work folder | Records directories |
|---|---|---|
| Entry member | The `--workdir` folder, else the roster's project directory | `~/.murmur/records/<folder>/<ses_id>/`, else `~/.murmur/records/<project>/<ses_id>/` |
| Each peer | `~/.murmur/formations/<frm_id>/<member>/` | `~/.murmur/records/<home>/.murmur/formations/<frm_id>/<member>/<ses_id>/` |

The runtime creates nothing in a member's work folder; each session's results, `home/` and `tmp/`
are in its records directory.

`<folder>`, `<project>` and `<home>` are those absolute paths without their leading `/` — see
[Records directory](workdir.md#records-directory).

`~/.murmur/formations/<frm_id>/` also holds `formation.json`, the formation's ownership marker.
The launcher writes it at mode `0600` before the first peer's directory is made. A roster with no
peers makes no formation directory and no marker.

| Key | Value |
|---|---|
| `project_dir` | The roster's project directory, with symlinks resolved |
| `launcher_pid` | The launcher's process id |
| `launcher_start` | When the launcher's process started, as the host reports it. Empty when it could not be read |

A launcher that cannot write the marker launches anyway and prints
`[mur run] warning: formation <frm_id> has no ownership marker (<reason>); its directory will never be removed automatically`.

- The launcher makes `~/.murmur/formations/` and `~/.murmur/formations/<frm_id>/` owner-only, and
  makes each peer's directory with mode `0700`. A path already there is never reused: the peer is
  refused with [`E-RUN-045`](diagnostics.md#e-run-045) naming it, and nothing is launched.
- Every member resolves its artifacts and its lock from the roster's project, wherever it runs, so
  a peer installed only in `<project>/.murmur/artifacts` launches.
- Files do not cross between members. A peer's directory is in no other member's reach, and each
  member's `task.md` is its own: two members working at once never touch each other's. A member
  that needs a file's content sends it in the task text. The one exception is the entry member's
  work folder, which a member with [`reads_lead: true`](#reads-lead) reads.
- The [formation line](cli.md#mur-run-roster) names each peer's directory as `workdir`.

### Removing formation directories { #formation-retention }

The entry member's [`trace.retain`](manifest.md#retention) bounds its roster's formation
directories, as it bounds the entry member's own sessions. Without it, no formation directory is
ever removed.

| Key | For formation directories |
|---|---|
| `max_sessions` | Keep this many of the project's formation directories, newest first, the current formation's included |
| `max_age` | Remove a formation directory older than this, measured from the time in its `frm_` id |

Both keys apply together: a directory over either limit is removed, whole, with its members'
records under `~/.murmur/records/`. The pass runs at the end
of every `mur run --roster`, after every member of that launch has stopped, whether the entry
member ended, the launcher was signalled, or the launch was refused after it started. Each removal
is one line on stderr, newest first:

```text
[mur run] retention: removed formation frm_0199c4e2f1b7712a9d3e4f5061728394 (max_sessions)
```

The reason is `max_age` for a directory over both limits. Nothing is written to stdout.

A formation directory is never removed when:

- it is the current launch's formation, or one minted after it — so a formation's directory always
  outlives the launch that made it;
- its launcher is still running, or a [running record](cli.md#mur-ps) names the formation and that
  member is still running. When `~/.murmur/running/` cannot be read, every formation counts as
  running;
- its `formation.json` names another project;
- it has no `formation.json`, or one that does not parse. Directories made by a `mur` that wrote no
  marker are in this case.

Removing an ended formation's directory by hand stops nothing that is running, and takes its peers'
traces with it: [`mur trace show frm_<id>`](cli.md#mur-trace-show) then finds only the entry
member's session.

### Readiness { #launch-readiness }

Each member has 180 seconds from its own start to become ready. A peer refuses the whole launch
with [`E-RUN-045`](diagnostics.md#e-run-045) when it:

- exits before it reports;
- prints a first line that is not a readiness line;
- reports no door;
- reports a formation other than the one it was launched with;
- does not report within the deadline;
- exits after it reports, before its door answers;
- reports a door that does not answer as its session within the deadline.

A refused launch stops every member already started, and never starts the entry member. Readiness
is the door: it is probed every 100 ms until it answers as the reported session.

### How a formation ends { #launch-stop }

Every member, the entry member included, is handed a **lifeline**: the read end of a pipe of its
own, whose other end only the launcher holds. Nothing is ever written to it. The member reads end
of file on it in exactly one case: the formation has ended. That happens when the launcher closes
it, or when the launcher's process dies by any means, `SIGKILL` and the OOM killer included.

| The formation ends because | The launcher |
|---|---|
| The entry member's process ended | Closes every peer's lifeline |
| The launcher received `SIGINT`, `SIGTERM` or `SIGHUP` | Closes every lifeline, the entry member's included |
| A peer did not come up | Closes the lifeline of every member already started |
| The formation's `--deadline` fell | Every member reaches it at the same moment and ends itself; the launcher then closes the remaining lifelines. Before the entry member started, the launcher stops every member it started and exits with [`E-RUN-053`](diagnostics.md#e-run-053) |
| The launcher was killed | Is gone; the kernel closes every lifeline |

[`mur stop <formation-id>`](cli.md#mur-stop-formation) ends a formation by sending its launcher
`SIGTERM`, so the launcher closes every lifeline, the entry member's included.

The launcher sends no member `SIGTERM`. A member whose lifeline closes winds down:

1. It appends one [`formation_ended`](observability-schemas.md#formation-ended) record to its
   `trace.jsonl`, naming the formation id, before anything else its wind-down writes.
2. It ends the way a first [`SIGTERM`](cli.md#mur-run-sigterm) ends it: every live task is
   cancelled, queued tasks are refused, live delegations are cancelled, asynchronous hooks are
   drained, and `session_end` is written.
3. 20 seconds after its lifeline closed, it exits with status 143 wherever its teardown is.

Work in flight is cancelled, not finished: the formation's task is over, and nothing remains to
receive a result. A wound-down member reports no error of its own:

| The member, when its lifeline closed | Exit code | `session_end.exit_status` and `status:` |
|---|---:|---|
| Was running a task | 0 | `formation_ended`. The task itself ends `canceled`, and `out/result.txt` in its records directory holds the [`canceled:` line](workdir.md#records-directory) |
| Was idle | 0 | `ok` |
| Had reached the formation's `--deadline` | 1 | `deadline_reached`, with [`E-RUN-053`](diagnostics.md#e-run-053). It writes [`deadline_reached`](observability-schemas.md#deadline-reached), not `formation_ended`, even when its lifeline closed a moment after the deadline. The launcher exits with the entry member's `1` |

A member already ending on a `SIGTERM` when its lifeline closed ends as that `SIGTERM` ends it: a
task it was running ends the session `canceled`, with [`E-RUN-040`](diagnostics.md#e-run-040) and
exit code 1.

A launch whose entry member completed therefore prints no `E-RUN-040` from any member, and exits
with the entry member's `0`.

| When | What happens |
|---|---|
| 20 seconds after the lifeline closed | The member exits with status 143 |
| 25 seconds after the launcher closed the lifeline | A launcher still running sends `SIGKILL` to the member's process group, then reaps it |
| A `SIGTERM` after the lifeline closed | Changes nothing; the wind-down is already under way |
| A second `SIGTERM` | The member exits at once, with status 143 |
| The lifeline closes after a `SIGTERM` | Changes nothing, and no `formation_ended` is written |

`kill -KILL` of the launcher, of the entry member, or of the launcher's whole process group leaves
no member of that formation running within 30 seconds. Every member that was not itself killed
winds down as above, and its trace ends in `session_end`. Each peer runs in a process group of its
own; the entry member stays in the launcher's, so a `kill -KILL` of that group takes the entry
member with it.

A peer's diagnostics go to the launcher's stderr behind its `[<member>] ` prefix while the launcher
runs, and to the peer's own `logs/bootstrap.log` once the launcher is gone. The entry member writes
to the stderr it shares with the launcher.

**A member started by hand.** A `mur run` whose environment carries `MURMUR_FORMATION_ID` but no
lifeline, and which is not a delegated child, runs as any other `mur run` does: nothing winds it
down when its formation ends. It prints [`W-RUN-007`](diagnostics.md#w-run-007) once at launch.
End it with [`mur stop`](cli.md#mur-stop); `mur stop <formation-id>` also stops it, as one
session, beside the members the launcher ends. A delegated child carries its parent's formation id and
no formation lifeline, and prints nothing. It holds a
[spawner lifeline](roost-api.md#spawner-lifeline) instead, so it winds down when the
member that delegated to it ends, however that member ends.

A process that already carries `MURMUR_FORMATION_ID` is a formation member, and refuses
`mur run --roster` with [`E-RUN-046`](diagnostics.md#e-run-046).

### Resuming a member's session { #launch-resume }

A member's session resumed with [`mur run --resume`](cli.md#mur-run) continues that session's
conversation and nothing else of its formation. A `mur run` belongs to a formation only when its
own environment places it in one, so a session resumed by hand never re-adopts a formation:

| Formation part | In a resumed session |
|---|---|
| Formation id | None: `session_start` has no `formation_id`, `formation_member` or `formation_callees`, and the `--json` readiness line has no `formation_id` |
| Credentials and callees' addresses | None: no [formation channel](#formation-channel) is handed to it |
| [`call-member`](runtime-provided-tools.md#call-member) | Not offered |
| Lifeline | None: nothing winds it down, and its trace has no `formation_ended` |
| [`W-RUN-007`](diagnostics.md#w-run-007) | Not printed |

To continue the entry member's conversation in a formation, launch the roster again with the
`--context` the earlier launch was given: `mur run --roster --context <id> --task <next task>`. The
new launch is a new formation, and its entry member runs the `--task` task under that id; a task
sent to its door carries its own context id. An entry member declaring
[`lifecycle.conversation: threaded`](manifest.md#lifecycle-conversation) continues the
conversation the id names, with everything the table above withholds from a hand resume: the new
formation's id, credentials, callees and lifeline, and
[`call-member`](runtime-provided-tools.md#call-member). Every peer starts
fresh, in a new directory under `~/.murmur/formations/<frm_id>/`. `mur run --roster` refuses
`--resume` with exit status 2: `--context` names the conversation directly.

## Lending the lead's work folder { #reads-lead }

A member with `reads_lead: true` may read the entry member's work folder: the folder `--workdir`
names, or the roster's project directory without it. Nothing it runs can write there. No other
member is lent it, and the roster names no path.

```yaml
members:
  - name: lead
    capsule: local/lead
    version: 1.0.0
    entry: true
  - name: reviewer
    capsule: local/reviewer
    version: 1.0.0
    reads_lead: true
```

The member reads the folder at its own absolute path through every route it has:

| Route | How it reaches the folder |
|---|---|
| Shell commands and plan shell steps | At its path, such as `cat /home/me/proj/src/lib.rs` |
| A WASM tool with no `capabilities.filesystem.scope` | Under `murmur-host/`, such as `murmur-host/home/me/proj/src/lib.rs` — see [Extra roots](containment.md#wasm-extra-roots) |
| A `transport: process` harness and its bridged tools | At its path |

| Tier | What keeps the folder read-only |
|---|---|
| `sealed` | A read-only bind at the folder's own path in the composed root, plus a read-only Landlock rule |
| `scoped` | A read-only Landlock rule over the folder |
| Any weaker tier, or unconfined | Nothing, so the launch is refused |

`mur run --roster` refuses with [`E-ROS-010`](diagnostics.md#e-ros-010), naming the first such
member, before anything starts, when:

- the roster runs unconfined;
- the folder is `/`, a system path or under `/tmp`, which no contained tier reaches at its own
  path, or it lies under `~/.murmur/formations/`, or contains the record-seal keys;
- a [`host_paths:`](config.md#host-paths) entry with `access: read-write` is, lies under or
  contains the folder.

A member whose own tier enforces no filesystem rule is refused with `E-ROS-010` when it starts, and
the launch fails with [`E-RUN-045`](diagnostics.md#e-run-045). A folder that reaches a credential
location warns once with [`W-SEC-035`](diagnostics.md#w-sec-035).

| Where | What it shows |
|---|---|
| The [formation line](cli.md#mur-run-roster) | `peers[].lead_folder`: the folder for a member that reads it, `null` for any other. Without `--json`, the member's `formation:` line ends `reads lead folder (read-only)` |
| [`mur doctor`](cli.md#mur-doctor) | The member's `Roster` line ends `reads lead folder (read-only)`, and a `lead folder:` line names the project directory, which `mur doctor` checks as the launch would |
| The member's session | [`effective_grants.lead_folder`](observability-schemas.md#session-trace-tracejsonl) in `session_start`, and `lead work folder:` in `mur run --explain-scope` |

The member is told the folder. Its capsule block, on both transports, and its `MURMUR.md` carry a
line under the work folder:

```text
Lead work folder: /home/me/proj (read-only). The formation lead's work folder: read its files by this absolute path; nothing can be written there.
```

## How reachability is enforced { #enforcement }

In a formation launched by `mur run --roster`, a member can call exactly the members the roster
lets it call, and no other member answers it. No member's model ever sees a credential.

### The formation credential { #formation-token }

The launcher is the only principal that issues credentials. For every edge `from → to` it
signs one **formation token** with the formation's signing key:

```text
mft1.<payload>.<signature>
payload: {"formation":"frm_…","from":"<member>","to":"<member>"}
```

Every member's door is handed the key's public half, which verifies a token and cannot sign one,
so no member can mint a token. A token names the one door it is for: `to` is part of what is
signed.

### What a door answers { #enforcement-door }

A member's door checks the `Authorization` header before anything else, in this order:

| Request | Status | `error` |
|---|---|---|
| No `Authorization` header | `401` | `unauthenticated` |
| A formation token that does not verify: forged, altered, another formation's, or any formation token at a door in no formation | `401` | `invalid_token` — the same body as any other invalid token |
| A valid formation token issued for another member's door | `403` | `not_permitted` — the message names only the member that presented it |
| A valid formation token issued for this door, calling a method outside its five scopes | `403` | `insufficient_scope`, naming the credential `member:<caller>` |
| A valid formation token issued for this door, within its scopes | Served, as the credential `member:<caller>` | — |

A formation token carries exactly these scopes:

| Scope | Lets the caller |
|---|---|
| `SendMessage` | Start a task |
| `GetTask` | Read the state of a task the calling member started; any other id is `-32001 Task not found`, as [Agent Card: `GetTask`](agent-card.md#tasks-get) describes |
| `CancelTask` | Cancel a task the calling member started; any other id is `-32001 Task not found`, and nothing is cancelled. The runtime sends it only for a task a member took just after the calling task ended — see [A busy member](runtime-provided-tools.md#call-member-busy) |
| `ListTasks` | List the tasks the calling member started, as [Agent Card: `ListTasks`](agent-card.md#list-tasks) describes |
| `SubscribeToTask` | Stream the rest of a live task the calling member started; any other id is `-32001 Task not found`, as [Agent Card: `SubscribeToTask`](agent-card.md#subscribe-to-task) describes |

Each reaches only the tasks the calling member started, by the rule
[Agent Card: Who sees a task](agent-card.md#task-access) states. A formation token does not reach
`SendStreamingMessage`, `murmur.WatchSession`, `murmur.StopSession`, `murmur.MarkDelivered` or
`resources/files`: a member follows a task it started with `SubscribeToTask` or `GetTask`.

The operator token and declared credentials work as they do outside a formation. A peer task is
still refused with `403 peer_not_accepted` by a member that does not declare
[`exports.peer_tasks.accept: true`](manifest.md#field-exports-peer-tasks).

### The formation channel { #formation-channel }

The launcher hands each member its credentials on a pipe that only that member's `mur run`
inherits. `MURMUR_FORMATION_CHANNEL` names the pipe's file descriptor. It is set by
`mur run --roster` and by nothing else.

| Line | Carries | Written |
|---|---|---|
| First | The formation id, the member's name, the verification key, and one token for each member it may call | Before the member starts |
| Later | The door URLs of the members it may call | Once every peer's door answers; for the entry member, before it starts |

`mur run` reads the first line before it stages the session, and refuses with
[`E-RUN-046`](diagnostics.md#e-run-046) when:

- `MURMUR_FORMATION_CHANNEL` is set without `MURMUR_FORMATION_ID`;
- the descriptor is not open, or is not a pipe or a file;
- no first line arrives within 10 seconds;
- the first line is not a member's credentials, or a token in it was not issued to this member;
- the first line names another formation than `MURMUR_FORMATION_ID`.

No token is put in an environment variable, a command line, a file, the trace, a log line or
stdout.

### What a member's components are handed { #formation-peers }

Every WASM component a member runs — its capsule, its tools, a `transport: http` driver and its
hooks — is handed `MURMUR_FORMATION_PEERS`, naming each member it may call at a virtual address,
in roster order:

```text
MURMUR_FORMATION_PEERS=coder=http://coder.formation.invalid reviewer=http://reviewer.formation.invalid
```

A component calls a member at its virtual address. `.invalid` never resolves; the member's runtime
recognises the address and sends the request on:

1. It mints the request's id: `mrq_` and 32 lowercase hex digits.
2. It resolves the name to the member's real door URL. A door URL that has not arrived on the
   channel yet is waited for up to 10 seconds.
3. It checks the real URL against the sending component's
   [`capabilities.network.allow`](manifest.md#field-capabilities), per-artifact narrowing
   included. The roster grants a credential and a name, never network access: a member whose
   components may not reach `localhost` cannot call anyone.
4. It removes any `Authorization`, `x-murmur-task-origin`, `x-murmur-task-trust` and
   `x-murmur-member-request-id` header the component set, attaches `Authorization: Bearer <token>`,
   stamps the origin `peer` with the trust class of the task the component is running for
   (`untrusted` when there is none), and sets `x-murmur-member-request-id` to the id it minted.

[`murmur:message/send`](wit-interfaces.md#message-send) resolves a virtual `peer-url` the same way, and the
trace records the virtual address.

Every request to a virtual address, a refused one included, writes one
[`member_request`](observability-schemas.md#member-request) line in the sender's trace, naming the
member, the component, the outcome and the id. The callee's door records that id on the task it
starts, as [`a2a_task_received.member_request_id`](observability-schemas.md#a2a-task-received), and
[`mur trace show <formation-id>`](cli.md#mur-trace-show-formation) joins the two into one call row.

A request to any other name under `formation.invalid` — a member it may not call, or no member at
all — is refused before a connection opens, with the same refusal either way.

| Property | Value |
|---|---|
| Pair | `<member name>=http://<member name>.formation.invalid` |
| Absent | When the member may call nobody. The variable is never set empty |
| Runtime-owned | `capabilities.env.allow` and `capabilities.shell.baseline_env` neither supply nor replace it |
| Shell commands, a `transport: process` harness | Do not receive it. A virtual address works only through the runtime |
| Set in `mur run`'s own environment | The launch is refused with [`E-RUN-046`](diagnostics.md#e-run-046) |

A shell-script component reads it without a parser:

```sh
for peer in $MURMUR_FORMATION_PEERS; do
  echo "${peer%%=*} answers at ${peer#*=}"
done
```

### Giving a member work { #member-calls }

A member's agent calls another member with the runtime-provided
[`call-member`](runtime-provided-tools.md#call-member) tool, which exists exactly when this roster
lets it call someone. A call is made from a running task, and names the member and states the task
in full:

1. The member's door gets the task as a `SendMessage`, carrying the caller's formation token. The
   tool call returns as soon as the door holds the task, or at once when the member is busy, in
   which case the runtime keeps offering it the task until it takes it or the call's deadline
   passes — see [A busy member](runtime-provided-tools.md#call-member-busy).
2. The member runs it in its own directory, as any task at its door.
3. When the caller's turn ends with an [`inference.max_turns`](manifest.md#field-inference) turn
   still left, the caller's same task waits for every answer to every call it made, and continues
   once with all of them, each fenced under `member:<name>`. A task with no turn left does not
   wait — see
   [How the answer arrives](runtime-provided-tools.md#call-member-answer).

The call reaches the member's real door only if the caller's own
[`capabilities.network.allow`](manifest.md#network-allow-entries) does. A door is served on
loopback `http` at a port chosen at launch, so the caller declares the bare host:

```yaml
capabilities:
  network:
    allow:
      - localhost
```

A member the roster lets call others, whose grant reaches no such door, prints
[`W-RUN-008`](diagnostics.md#w-run-008) at launch, and every call it makes fails.

The caller's runtime reads the answer from the member's [`GetTask`](agent-card.md#tasks-get).
On a formation token, `GetTask` answers only the tasks the calling member started.

### What each member learns { #enforcement-learns }

| A member | Learns |
|---|---|
| About itself | Its roster name and formation id, in the Identity section of its `MURMUR.md`. On `transport: http`, its roster name is also in the `[Capsule]` block at the head of its system prompt. Members running the same capsule are each told their own roster name |
| About a member it may call | The member's name, in its components' environment. Only its runtime holds the door URL and the token |
| About a member it may not call | Nothing: no name, no address, no token |
| Its delegated children | Inherit `MURMUR_FORMATION_ID` and nothing else of the formation: no channel, no token, no `MURMUR_FORMATION_PEERS`, no formation lifeline. A child's door belongs to no formation, so it refuses every formation token with `401`. Each child holds a [spawner lifeline](roost-api.md#spawner-lifeline) of its own, which ends it when the member does |

Each member's trace names it and its callees on `session_start`, and names the calling member on
each `a2a_task_received` a formation token let in — see the
[trace schema](observability-schemas.md#session-trace-tracejsonl).

### Why a formation credential never expires { #enforcement-lifetime }

A formation credential has no expiry, no rotation and no revocation list, because it cannot outlive
the formation it was issued for. The signing key exists only in the launcher's memory and is dropped
when the formation is torn down; a new launch of the same roster has a new formation id and a new
key, so a token from an earlier launch is `401` at every door of the new one. Rotation would solve
a problem that cannot occur.
