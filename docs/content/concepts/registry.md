# Sources and stores

`mur` gets artifacts from two kinds of place:

| Kind | What it is | Where it is configured |
|---|---|---|
| Store | A directory of installed `.mur.zip` artifacts on this machine: the project store `<project root>/.murmur/artifacts/` and the global store `~/.murmur/artifacts/`. See [Local artifact cache](../reference/installing-artifacts.md#local-artifact-cache) | Fixed paths |
| Source | The GitHub repository a scope's owner publishes from, whose latest release carries an `artifacts-index.json` listing its `.mur.zip` assets. Each scope has one; `murmur-nexus/murmur-artifacts` is built in as the source of `murmur` | `registry.sources` in `~/.murmur/config.yaml`, else the owner's repository named `murmur-artifacts` — see [Sources and scopes](../reference/installing-artifacts.md#sources-and-scopes). A source is asked only for a scope [`registry.scopes.allow`](../reference/config.md#allowed-scopes) allows, `murmur` alone by default |

`mur install` copies an artifact from a source, a store or a file into a store. `mur publish` writes
an artifact you built into the global store. `mur run` reads the stores only, so a capsule launches
with exactly what was installed and never reaches the network for an artifact.

A source can publish an [artifact index](../reference/artifact-index.md), `artifacts-index.json`,
beside its release assets. It lists every version the source serves, with the release holding each
one, the SHA-256 of its file, and the `murmur:` interfaces each version needs.
[`mur index`](../reference/cli.md#mur-index) writes the index from the release's files; see
[Publish your own artifact source](../how-to/publish-artifact-source.md).

MAP, at `https://map.murmur.nexus`, gathers what sources publish into one listing across every
scope. [`mur search`](../reference/cli.md#mur-search) reads it by default and shows, for each
artifact, the newest version that runs on this `mur`. MAP holds no artifact files and has no say in
an install: `mur install` resolves each scope through its own source.

`mur install <scope>/<name>@<version>` asks each source for the bare `<name>` and stores what it
finds under the full name you gave. The releases `murmur-nexus/murmur-artifacts` publishes list
their artifacts by bare name, `tool-git`, so `murmur/tool-git@{{ v.murmur_tool_git }}` resolves
from it.

## Artifact names { #artifact-names }

An installed artifact has a full name, `<scope>/<name>`: `murmur/tool-git`, `ana/tool-x`,
`local/my-tool`.

| Part | What it is |
|---|---|
| `<scope>` | Whose artifact it is |
| `<name>` | The bare name: the `name:` the artifact's own `murmur.yaml` declares, and the name a capsule's model calls it by |

A full name has exactly one `/`. Each part is lowercase letters, digits and `-`, does not start or
end with `-`, and is at most 100 characters.

The scope is chosen by where the artifact is installed from:

| Installed from | Scope |
|---|---|
| `murmur-nexus/murmur-artifacts` | `murmur` |
| A `.mur.zip` file (`mur install <path>`), or written by `mur publish` | `local`. No source is ever asked for a `local/` artifact |
| Any other GitHub repository | The repository owner, lowercased: `github:Ana/tools@v1` installs as `ana/<name>` |

Some scopes are [reserved](#reserved-scopes): no GitHub owner can publish under them.

Everything that resolves an artifact takes the full name: `mur install`, `mur run --capsule`,
`artifacts:` entries in `murmur.yaml`, `members[].capsule` in `roster.yaml`, `murmur.lock`, and
`manage.*`. A bare name there is refused, with a hint naming its scoped forms. Three places take
the bare name:

| Place | Example |
|---|---|
| An artifact's own `name:`, the one `mur build` packs | `name: tool-git` |
| A `source:` entry in `artifacts:` | `- name: style` with `source: ./skills/style` |
| Inside a session: the tool name the model calls, `tools/<name>/` in the [runtime directory](../reference/workdir.md#runtime-directory), skill names in `MURMUR.md` | `tool-git` |

When a name in `murmur.yaml` matches nothing installed, `mur run` and `mur install` refuse it,
and the hint names every installed artifact with a close name by its full `<scope>/<name>`. After
`mur install ./my-tool-1.0.0.mur.zip`, a manifest naming `my-tool` or `murmur/my-tool` is pointed
at `local/my-tool`.

Because a session names each artifact by its bare name, two artifacts a capsule declares cannot
share one: `murmur/tool-edit` and `ana/tool-edit` together are refused with
[`E-CAP-020`](../reference/diagnostics.md#e-cap-020).

### Reserved scopes { #reserved-scopes }

A reserved scope is one no GitHub owner can claim, in any letter case:

| Reserved because | Scopes |
|---|---|
| It has a fixed meaning | `local`, `murmur` |
| It looks like one of Murmur's own names | `murmurnexus`, `murmur-artifacts`, `murmur-official`, `mur-cli` |
| It is a product name | `nexus`, `mur`, `mcc` |
| It suggests endorsement | `official`, `verified`, `security`, `builtin` |
| It suggests something built in | `core`, `system`, `std`, `map` |

A GitHub owner with one of these names cannot publish artifacts for `mur` from that account. Each
place that turns an owner into a scope refuses it before any network request:

| Where the owner is named | Refused with |
|---|---|
| `mur install github:<owner>/<repo>@<tag>` | [`E-REG-007`](../reference/diagnostics.md#e-reg-007) |
| The `repo` of a [`registry.sources`](../reference/config.md#registry-section) entry | [`E-CFG-003`](../reference/diagnostics.md#e-cfg-003) |
| `mur index --repo <owner>/<repo>` | [`E-IDX-003`](../reference/diagnostics.md#e-idx-003) |

No source serves a reserved scope other than `murmur`, so fetching an artifact by a name such as
`core/tool-x` is refused with [`E-REG-001`](../reference/diagnostics.md#e-reg-001), whatever
[`registry.scopes.allow`](../reference/config.md#allowed-scopes) lists. An artifact that a store
already holds under a reserved scope installs from that store and runs.

Repositories of the `murmur-nexus` organization map to two scopes:

| Repository | Scope |
|---|---|
| `murmur-nexus/murmur-artifacts` | `murmur` |
| Any other `murmur-nexus` repository | `murmur-nexus` |

### Store layout { #store-layout }

Under a store root, an artifact is filed at:

```text
<root>/<scope>/<name>/<version>/<name>-<version>.mur.zip
```

with its `.sha256` and `.meta.json` beside it under the same stem. A store directory in the flat
`<root>/<name>/<version>/` layout is not read by any command, and [`mur doctor`](../reference/cli.md#mur-doctor)
names each one as safe to delete. An artifact is filed under the bare name its own `murmur.yaml`
declares: installing one under a full name whose bare part differs is refused with
[`E-REG-002`](../reference/diagnostics.md#e-reg-002). The files of the layout are in
[Local artifact cache](../reference/installing-artifacts.md#local-artifact-cache).

## Resolution order

`mur install <scope>/<name>@<version>`, and `mur install` with no argument, check the global store before
any source, so an artifact you published, installed with `-g` or downloaded for another project is
copied rather than downloaded again. `mur run`, `mur doctor` and `mur eval` read the project store, then the global store, and
never a source. A scope has one source, and that source answers only for its own scope and only
while its GitHub owner is the one recorded for it — see
[Owner identity](../reference/installing-artifacts.md#owner-identity). The order for every form of
`mur install` is in
[Resolution order](../reference/config.md#resolution-order).

A `murmur.yaml` does not choose where its artifacts come from: a top-level `registry:` key is
refused with [`E-MAN-003`](../reference/diagnostics.md#e-man-003).

## Versioning

Murmur treats versions as immutable identities. For reproducibility, lock data records concrete
resolved versions and artifact hashes — see
[Lockfile (`murmur.lock`)](../reference/workdir.md#lockfile-murmurlock) for which
commands read and write it.

## Lock integrity { #lock-integrity }

`murmur.lock` pins what a project actually resolved: for every artifact resolved from a store or a source, the
concrete version and the sha256 of its bytes. Artifacts declared with `source:` are never written to it —
they are read fresh from disk on every run.

When a lockfile is present, three things are checked before a session is staged:

1. The lock has an entry for the artifact, carrying one hash.
2. That entry's `resolved_version` matches the version `murmur.yaml` declares.
3. Its recorded sha256 matches the sha256 of the bytes actually installed.

An artifact is one payload for every host, so its entry pins one hash every host verifies against.
See [the lockfile reference](../reference/workdir.md#lockfile-murmurlock) for the file's shape.

Any disagreement is a refusal, not a warning — the artifact is never used. `mur run` applies the
check before staging, and `mur doctor` applies the same one without launching anything, so a
project `mur run` would reject never reports as healthy. A lockfile that exists but fails to parse
is a hard failure in both, reported before any artifact is checked.

With no lockfile present, resolution falls back to presence-only: the artifact is used if it is
installed, with nothing to compare it against.

## Artifact integrity

Every `.mur.zip` a capsule or the CLI reads — whether fetched from a source or already in a
store — goes through a shared hardening layer before any of its bytes are trusted:

- **Path sanitization** — an entry name with a leading `/` or any `..` component is never
  selected as the capsule's root `.wasm` file (or any other extracted file); it's treated as if
  the entry didn't exist at all.
- **Decompression ceiling** — reading an entry's decompressed bytes stops once more than
  500MB have been produced, so a crafted archive can't exhaust memory or disk before its
  content is even validated. Override the ceiling with the `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES`
  environment variable (bytes; falls back to the 500MB default if unset or unparseable).

This is independent of the sha256/lock verification above: hardening protects against a
malformed or malicious archive shape, while hash verification protects against a
tampered-but-well-formed one.
