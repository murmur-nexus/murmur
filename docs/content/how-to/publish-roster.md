# How to publish a roster and run it by name

A [roster](../reference/roster.md) folder runs a formation from the folder it sits in. Publishing
it packs the folder into one `.mur.zip` that any machine installs and runs by name, with the
capsules its members run and everything they pin. This guide packs a two-member roster, `lead`
and `helper`, publishes it through an artifact source, installs it in a clean home and runs it.

The relevant options are:

| Option | Controls |
|---|---|
| [runtime: roster](../reference/roster.md#published-roster) | Makes the roster folder an artifact `mur build` packs |
| [requires](../reference/manifest.md#artifact-requires) | The lowest `mur` release the roster runs on |
| [members[].source](../reference/roster.md#source-members) | A **private member**: its capsule folder travels inside the archive |
| [members[].capsule](../reference/roster.md#members) | A **published member**: the archive names it, and installing the roster installs it |

??? definition "What is the roster summary?"
    `murmur-summary.json` is a file `mur build` generates into the archive. It names every member,
    what each one runs, and, for a private member, its pins with their `sha256` and its
    permissions. It is read from the archive's own files only, so every command that stores or
    runs the roster computes it again and refuses an archive whose packed copy differs, with
    [`E-REG-019`](../reference/diagnostics.md#e-reg-019).

The output below is from one run against a test source with the scope `ana`. Your paths, digests,
ids and ports will differ.

---

## Step 1 — lay out the roster folder

```text
roster-review/
├── murmur.yaml
├── roster.yaml
└── capsules/
    └── lead/
        └── murmur.yaml
```

The roster's own `murmur.yaml` names it. By convention a roster's name starts with `roster-`:

```yaml
name: roster-review
version: 0.1.0
runtime: roster
description: Reviews a change with a helper.
requires:
  mur: 0.18.0
```

`roster.yaml` is the one you run from a folder. Here `lead` is private and `helper` is published:

```yaml
roster_version: 1
members:
  - name: lead
    source: ./capsules/lead
    entry: true
  - name: helper
    capsule: ana/helper-capsule
    version: 0.1.0
```

A private member's folder must sit inside the roster folder.

## Step 2 — lock the private member

The archive carries the digest of everything a private member pins, read from its
`murmur.lock`. Write the lock by installing in the member's folder:

```bash
cd roster-review/capsules/lead
mur install
```

```yaml
# capsules/lead/murmur.lock
lock_version: 3
artifacts:
- name: ana/driver-anthropic
  resolved_version: 0.1.0
  sha256:
    any: b44926e11137840cfb2f7b8c488b8956a88321575bfbb5804ef0d9e0643e8981
  origin: operator
```

A member with no `murmur.lock`, or one pinning a version other than its `murmur.yaml` declares,
fails the build with [`E-BLD-012`](../reference/diagnostics.md#e-bld-012) naming the member.

## Step 3 — build the archive

```bash
mur build roster-review
```

```text
Built artifact: roster-review/roster-review-0.1.0.mur.zip (WIT level 9)
```

| Entry | Bytes |
|---|---|
| `murmur.yaml` | 120 |
| `roster.yaml` | 154 |
| `capsules/lead/murmur.yaml` | 510 |
| `capsules/lead/murmur.lock` | 327 |
| `murmur-summary.json` | 1043 |
| `murmur-build.json` | 21 |

Building the same folder again gives the same bytes.

## Step 4 — read the summary

```bash
unzip -p roster-review/roster-review-0.1.0.mur.zip murmur-summary.json
```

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
            "sha256": "b44926e11137840cfb2f7b8c488b8956a88321575bfbb5804ef0d9e0643e8981",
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

Every field is in [The summary](../reference/roster.md#roster-summary).

## Step 5 — publish it

Attach the archive to a release of your artifact source and regenerate its index, as in
[Publish your own artifact source](publish-artifact-source.md). `mur index` records the roster
with `"kind": "roster"` and its `requires`. On one machine, `mur publish` stores it as
`local/roster-review` instead.

## Step 6 — install it by name

```bash
mur install -g ana/roster-review@0.1.0 --json
```

```json
{
  "failed": [],
  "installed": [
    {
      "name": "ana/roster-review",
      "version": "0.1.0"
    },
    {
      "name": "ana/driver-anthropic",
      "pinned_by": "ana/roster-review@0.1.0",
      "version": "0.1.0"
    },
    {
      "name": "ana/helper-capsule",
      "pinned_by": "ana/roster-review@0.1.0",
      "version": "0.1.0"
    }
  ]
}
```

The driver is `lead`'s pin, held to the `sha256` in the summary, and `helper-capsule` the
published member. The helper pins the same driver, so it is installed once. Where each one goes is
in [Installing a roster](../reference/roster.md#roster-install).

## Step 7 — run it by name

```bash
mur run --roster ana/roster-review --roster-version 0.1.0 --task "Review the change" --json
```

```json
{"deadline":null,"entry":"lead","formation_id":"frm_01a29b26edfa70e0b63cf7375c0ed06f","peers":[{"lead_folder":null,"name":"helper","pid":1067643,"session_id":"ses_01a29b26ee4a7531b9ebef259df22c68","url":"http://localhost:42509","workdir":"/home/me/.murmur/formations/frm_01a29b26edfa70e0b63cf7375c0ed06f/helper"}]}
```

The roster is unpacked into `~/.murmur/formations/<frm_id>/_roster/`, beside the members'
directories, and launched as the folder would be. The current directory is the project: the
entry member works there unless `--workdir` says otherwise.

---

## Troubleshooting

| Code | Cause | Fix |
|---|---|---|
| [`E-BLD-012`](../reference/diagnostics.md#e-bld-012) | A private member's folder is outside the roster folder, has no `murmur.yaml` or `murmur.lock`, or its lock misses a pin | Move the folder inside, or run `mur install` in it |
| [`E-REG-019`](../reference/diagnostics.md#e-reg-019) | The archive's `murmur-summary.json` is missing or does not match its files | Rebuild with `mur build` and publish the new archive |
| [`E-REG-020`](../reference/diagnostics.md#e-reg-020) | The roster's `requires.mur` is a later release than this `mur` | Upgrade `mur`, or use a version of the roster that requires this one |
| [`E-ROS-001`](../reference/diagnostics.md#e-ros-001) | `--roster` named an artifact that is not a roster, or `--capsule` named a roster | Use `--roster` for a roster and `--capsule` for a capsule |
