# Installing Artifacts

`mur install` fetches an artifact from the source of its scope and writes it into a local store. How you reference the artifact determines what gets fetched and where authentication comes from.

## Reference forms

| Form | Example | Resolved against | Stored as |
|---|---|---|---|
| Name and version | `murmur/tool-git@{{ v.murmur_tool_git }}` | The global store first, then the source of the scope. A `local/` name is never asked of a source | The name given |
| Name | `murmur/tool-git` | The source of the scope: the newest version that [fits this `mur`](#version-selection) | The name given |
| GitHub release | `github:<owner>/<repo>@<tag>` | That release, directly | `<scope>/<name>` for each asset, `<scope>` being the repository's scope and `<name>` the name the asset's `murmur.yaml` declares |
| Local file | `./tool-git-{{ v.murmur_tool_git }}.mur.zip` | A path on disk. A reference counts as a path when it starts with `./`, `../` or `/`, or contains `/` and ends in `.mur.zip` | `local/<name>`, `<name>` being the name the file's `murmur.yaml` declares |

Every name on the command line is a full name, `<scope>/<name>` — see
[Artifact names](../concepts/registry.md#artifact-names). A bare name such as `tool-git` is refused
with [`E-REG-007`](diagnostics.md#e-reg-007), and so is a `github:` reference whose owner names a
[reserved scope](../concepts/registry.md#reserved-scopes). A version of `latest`, `stable` or
`edge` is refused with [`E-REG-004`](diagnostics.md#index): leave the version out to get the
newest that fits.

```bash
mur install murmur/tool-git@{{ v.murmur_tool_git }}
```

## Sources and scopes { #sources-and-scopes }

Each scope has exactly one source, a GitHub repository its owner publishes from:

| Scope | Source |
|---|---|
| `murmur` | `murmur-nexus/murmur-artifacts`, built in. It is present with or without a config file, and no other repository serves it |
| `local` | None. A `local/` artifact is installed from its `.mur.zip` file |
| Any other [reserved scope](../concepts/registry.md#reserved-scopes) | None. Fetching from it is refused with [`E-REG-001`](diagnostics.md#e-reg-001) |
| Any scope that is not reserved, such as `ana` | The `registry.sources` entry whose `repo` is owned by `ana`, in the [effective config](config.md#configuration-files). With no such entry, `ana/murmur-artifacts` |

```yaml
registry:
  sources:
    - repo: ana/artifacts
      token: ${GITHUB_TOKEN}
```

The scope of an entry is its owner, lowercased: `Ana/artifacts` serves `ana`. One file may hold one entry per scope, and a project file's entry replaces the global file's entry for the same scope. An entry for `murmur-nexus/murmur-artifacts` lends the built-in source its `token:` and nothing else. Field reference: [`registry:` section](config.md#registry-section).

An owner who publishes from a repository named `murmur-artifacts` needs no entry: `mur install ana/tool-x@1.0.0` asks `ana/murmur-artifacts`. When that repository does not exist, or is private and no token is sent, the install fails with [`E-REG-001`](diagnostics.md#e-reg-001). `registry.sources: []` names no source, so every scope that is not [reserved](../concepts/registry.md#reserved-scopes) goes to its owner's `murmur-artifacts` repository.

A `github:<owner>/<repo>@<tag>` reference needs no entry: it names its repository, and its assets install in the owner's scope.

A scope must also be in [`registry.scopes.allow`](config.md#allowed-scopes), which allows only
`murmur` until a config file names more. A scope outside it is refused with
[`E-REG-018`](diagnostics.md#e-reg-018) before any request, whether or not it has a
`registry.sources` entry:

```bash
mur config set -g registry.scopes.allow murmur,ana
```

## Index resolution { #index-resolution }

A source answers through the `artifacts-index.json` asset of its latest release, a schema 1 [artifact index](artifact-index.md). `<scope>/<name>@<version>` resolves in these steps:

1. Check that [`registry.scopes.allow`](config.md#allowed-scopes) allows `<scope>`, or refuse with [`E-REG-018`](diagnostics.md#e-reg-018).
2. Read the owner's numeric GitHub id and check it — see [Owner identity](#owner-identity).
3. Read the index from the latest release. A missing or invalid index, or one in an earlier format, is refused with [`E-IDX-002`](diagnostics.md#e-idx-002).
4. Check that every `scope` the index lists is the source's scope. An index listing another scope is refused with [`E-REG-009`](diagnostics.md#e-reg-009).
5. Find the artifact whose `name` is `<name>` exactly, and its version `<version>` exactly. `tool-git` never matches `tool-git-validate`, and `1.0.0` never matches `v1.0.0`. A version that does not fit this `mur` is refused here with [`E-WIT-LEVEL-001`](diagnostics.md#e-wit-level-001) — see [Version selection](#version-selection).
6. Download the version's asset `<name>-<version>.mur.zip` from the version's `release`.
7. Check its SHA-256 against the index's `sha256`, and its packed `name:` and `version:` against the reference. A difference is refused with [`E-REG-002`](diagnostics.md#e-reg-002) and nothing is stored.

A name or version the index does not list is refused with [`E-REG-001`](diagnostics.md#e-reg-001), naming what the index does list.

| Reference | Assets installed |
|---|---|
| `<scope>/<name>` or `<scope>/<name>@<version>` | One: the payload of that version |
| `github:<owner>/<repo>@<tag>` | Every `.mur.zip` asset in that release. No index is read |

### Version selection { #version-selection }

A version fits this `mur` when every `murmur:` interface it names is one the [WIT level](wit-levels.md) this `mur` serves lists at that exact version. [`mur search`](cli.md#mur-search) lists by the same rule.

| Reference | Version installed |
|---|---|
| `<scope>/<name>@<version>` | `<version>`, when it fits. One that does not is refused with [`E-WIT-LEVEL-001`](diagnostics.md#e-wit-level-001) before anything is fetched or written, naming each interface that does not fit and the newest version in the index that does |
| `<scope>/<name>` | The newest version in the index that fits |

When no version fits, the install is refused with [`E-REG-001`](diagnostics.md#e-reg-001), naming the newest version and the first interface this `mur` does not serve.

The fit is checked on every install that resolves an artifact by name, wherever its bytes come from:

| Install | Checked against |
|---|---|
| `mur install <scope>/<name>@<version>` | The stored payload's interfaces when the global store holds it, else the version's `exports` and `imports` in the index, read before the payload is downloaded |
| `mur install` with no argument | Each version `murmur.yaml` pins: the project store's payload, the global store's, or the index's `exports` and `imports`. One that does not fit refuses the whole install, and nothing is written. A payload fetched by the [download location](workdir.md#lock-download) its `murmur.lock` entry records is checked once downloaded instead: one that does not fit is not stored, and the other artifacts still install |

These install the bytes they are given without the check; a launch refuses a driver among them that does not fit:

| Install | Why |
|---|---|
| `mur install ./<file>.mur.zip` | The file is installed as handed over; no index can name a version that fits |
| `mur install github:<owner>/<repo>@<tag>` | Every asset of the release is installed as published, with no index read |
| `mur publish` | The file is stored as built |
| `mur deploy` | It resolves for the `mur` the target runs, pinned by `deploy.mur_version`, whose level this `mur` cannot know |

A version also fits only when this `mur` is at least the release its [`requires.mur`](manifest.md#artifact-requires) names, comparing major, minor and patch only, so a `0.18.0-dev` build meets `requires.mur: 0.18.0`. `<scope>/<name>` skips a version that needs a later `mur`. Every other path refuses it with [`E-REG-020`](diagnostics.md#e-reg-020) before it is stored, the file, `github:` and `mur publish` paths included, and `mur run` refuses to stage one already stored. `requires.nexus` is never compared. A roster's [summary](roster.md#roster-summary) is checked on the same paths, refused with [`E-REG-019`](diagnostics.md#e-reg-019).
| A runtime pull (`manage.pull()`, `pull-artifact`) | The capsule's own grant decides what it may install, and `capabilities.install.from` whether it may fetch from a source |

## Owner identity { #owner-identity }

A scope is tied to the GitHub account that owns it, by that account's numeric id. The id is read from `GET /repos/<owner>/<repo>`, which answers without a token for a public repository, and recorded on every install from a source:

| Where | Key |
|---|---|
| The project's `murmur.lock` entry | `owner_id` |
| The payload's `.meta.json` in the store | `owner_id` |

Before anything is downloaded or written, the id the source answers with is compared:

| Scope | Compared with |
|---|---|
| `murmur` | `190196424`, the id of `murmur-nexus`, compiled into `mur`. Checked even with no `murmur.lock` |
| Any other | Every `owner_id` the project's `murmur.lock` records for an entry of that scope |

A project install served from the global store compares the `owner_id` of the stored payload the same way, without a request. One that fetches by [download location](workdir.md#lock-download) compares the `owner_id` of its `murmur.lock` entry, asks the source for no owner id, and holds the bytes to the entry's `sha256.any`.

A different id is refused with [`E-REG-010`](diagnostics.md#e-reg-010). It means the account that owned the scope was renamed and its name registered again by someone else, or the repository changed hands. To trust the new owner, delete the scope's entries from `murmur.lock` and install again.

`mur install -g` reads no `murmur.lock`, so it checks only the `murmur` scope's id. `mur deploy` does the same.

## Attestation { #attestation }

An attestation is a Sigstore bundle, as GitHub's `actions/attest-build-provenance` writes it, that ties a payload's SHA-256 to the GitHub repository and workflow that built it. `mur install` looks for one beside every payload it installs from a source:

| Install | Bundle looked up |
|---|---|
| `<scope>/<name>@<version>`, or `mur install` with no argument | The asset `<payload file>.sigstore.json` on the release that holds the payload, for example `tool-git-1.0.0.mur.zip.sigstore.json` |
| `github:<owner>/<repo>@<tag>` | `<payload file>.sigstore.json` on release `<tag>`, for each `.mur.zip` it installs |
| `mur install` with no argument, fetching by [download location](workdir.md#lock-download) | The asset `download.attestation_asset_id` names; none when the entry records none |
| From the project or global store | The `<name>-<version>.sigstore.json` file kept beside the payload |

A release that lists no bundle costs no request. Verification reads the bundle and the trusted root and nothing else, so it needs no network: a store copied to a host with none verifies the same way.

### What is checked

1. The bundle is a Sigstore bundle v0.3 (or v0.2) holding a DSSE envelope over an in-toto v1 statement, signed with an ECDSA P-256 key.
2. The envelope's signature verifies with the key of the bundle's signing certificate.
3. The bundle's Rekor transparency-log entry (kind `dsse` 0.0.1) carries a signed entry timestamp from a log the trusted root holds, its inclusion proof and signed checkpoint verify when present, and the entry records this envelope and this certificate. The entry's integrated time is the signing time.
4. The signing certificate chains to a certificate authority in the trusted root, valid for code signing at the signing time.
5. The certificate was issued to GitHub Actions (`https://token.actions.githubusercontent.com`), for the repository that served the payload and its owner id. The repository is compared by GitHub's numeric repository id, which a rename keeps: a payload signed before its repository was renamed verifies, and its recorded signer names the old repository. For a payload read from a store or fetched by download location, the owner id is the one the stored payload or the `murmur.lock` entry records (`190196424` for the `murmur` scope) and the repository is not compared.
6. Some subject of the statement carries the payload's SHA-256.

The signer `mur` records is the workflow from the certificate, without its `@<ref>`: `https://github.com/<owner>/<repo>/.github/workflows/<file>`. Certificate transparency timestamps (SCTs) in the certificate are not checked.

### Outcomes

| Outcome | `mur install` |
|---|---|
| The bundle verifies | Installs, and prints `attested by <signer>`. Keeps the bundle in the store as `<name>-<version>.sigstore.json` and records `signer` on the `murmur.lock` entry |
| A bundle is present and the payload's bytes, a signature, the certificate chain, the log entry or the identity does not hold | Refuses with [`E-REG-016`](diagnostics.md#e-reg-016). Writes nothing to the store or `murmur.lock` |
| No bundle, or a bundle in a form this `mur` does not verify | Installs with [`W-REG-005`](diagnostics.md#w-reg-005) naming the artifact and where it came from. Keeps no bundle and records no `signer` |

An entry whose recorded `signer` changes, or an artifact recorded as attested that comes back with no attestation, also prints [`W-REG-006`](diagnostics.md#w-reg-006). The `signer` on an entry always describes the bytes it pins. Under `--frozen` the warnings print and `murmur.lock` is not written.

`mur install -g` and `mur deploy` read no `murmur.lock`: they verify, keep a bundle that verifies and warn, and record no `signer`. `local/` artifacts, artifacts installed from a file and `source:` artifacts are never checked. An artifact with no attestation is installed with a warning; no setting refuses it. `mur run` checks no attestation.

[`mur doctor`](cli.md#mur-doctor) verifies each declared artifact's kept bundle offline and shows its state on the artifact's checklist line, as warnings only.

### Trusted root

`mur` carries Sigstore's public-good trusted root (`targets/trusted_root.json` of [sigstore/root-signing](https://github.com/sigstore/root-signing)) compiled in. It changes only with a `mur` release.

| Variable | Effect |
|---|---|
| `MUR_SIGSTORE_TRUSTED_ROOT` | Path of a `trusted_root.json` that replaces the built-in root completely. A file that cannot be read or parsed refuses the command with `E-IO-003` naming the variable; `mur` never falls back to the built-in root |

The root is read only when a bundle is checked.

## Authentication

Token resolution happens in this order:

1. The `token` field of the `registry.sources` entry for the scope in the [effective config](config.md#configuration-files)
2. The `GITHUB_TOKEN` environment variable

For `github:` URIs, Murmur borrows the token of the configured source whose `repo` is `<owner>/<repo>`, then falls back to `GITHUB_TOKEN`. Public repositories work without a token; private repositories require one.

The `token` field accepts three forms:

| Value | Resolved as |
|---|---|
| `${GITHUB_TOKEN}` | Value of the `GITHUB_TOKEN` env var. No token is sent when the variable is unset |
| `MY_TOKEN` | Value of the `MY_TOKEN` env var, or the literal string if the var is unset |
| `ghp_abc123` | Used as-is |

### Rate limits

Lookups sent without a token share GitHub's limit of 60 API requests an hour per IP address. A lookup of an artifact by its source makes these requests:

| Request | How often |
|---|---|
| `GET /repos/<owner>/<repo>` | Once per source |
| `GET /repos/<owner>/<repo>/releases/latest` | Once per source |
| The `artifacts-index.json` download | Once per source |
| `GET /repos/<owner>/<repo>/releases/tags/<release>` | Once per release other than the latest that holds an artifact asked for |
| The payload download | Once per artifact |
| The attestation download | Once per artifact whose release publishes one |

So the first artifact of a scope can spend five requests and each further one two, plus one for each attestation. What one artifact costs depends on where its bytes come from:

| Where the bytes come from | Requests |
|---|---|
| A lookup by the source | As above |
| The [download location](workdir.md#lock-download) the `murmur.lock` entry records, on `mur install` with no argument | The payload download, plus the attestation download when the entry records one |
| The global store | None |

A request refused by the limit fails with [`E-REG-006`](diagnostics.md#e-reg-006). To need no request for an artifact in later projects, install it once into the global store with `mur install -g <scope>/<name>@<version>`: every project that pins that version copies it from there.

A token raises the limit. Export one before installing:

```bash
export GITHUB_TOKEN=$(gh auth token)
```

Any GitHub token works; `gh auth token` is one way to get one. To send a token held in a different variable, name that variable on the source:

```yaml
registry:
  sources:
    - repo: murmur-nexus/murmur-artifacts
      token: ${GH_TOKEN}
```

`GH_TOKEN` is not read unless a source names it this way.

Prefer a `${NAME}` reference to a literal token in `config.yaml`. The token `gh auth token` prints is rotated by the GitHub CLI, so a copy written to disk stops working without warning and later lookups fail with `HTTP 401`.

## Local artifact cache

`mur install` writes into the project store; `mur install -g` writes into the global store. A project `mur install` also keeps a copy of each payload it downloaded from a source in the global store, unless the global store already holds that version, so the next project that pins the version copies it with no request. A copy the global store does not take prints [`W-REG-008`](diagnostics.md#w-reg-008) and fails nothing.

| Store | Root |
|---|---|
| Project | `<project root>/.murmur/artifacts/` — the nearest directory at or above the working directory that holds a `murmur.yaml` or a `roster.yaml`. Installing without one fails with `E-IO-001` |
| Global | `~/.murmur/artifacts/` |

Under either root, an artifact occupies `<scope>/<name>/<version>/`, and the files in it are named by the bare `<name>`: `murmur/tool-git@{{ v.murmur_tool_git }}` is filed at `murmur/tool-git/{{ v.murmur_tool_git }}/tool-git-{{ v.murmur_tool_git }}.mur.zip`. Every payload is one set of bytes each host resolves:

| File | Holds |
|---|---|
| `<name>-<version>.mur.zip` | The artifact — a WASM component, a static skill or roster, or a [preset](#presets) |
| `<name>-<version>.sha256` | Its SHA-256 |
| `<name>-<version>.meta.json` | Its full name, version, runtime, description, tags, WIT contracts and, for a payload a source served, the [owner id](#owner-identity) |
| `<name>-<version>.sigstore.json` | The [attestation](#attestation) the payload was installed with. Present only when it verified |

An artifact is filed under the bare name its own `murmur.yaml` declares: a payload whose packed `name:` differs from the bare part of the name it is installed as is refused with [`E-REG-002`](diagnostics.md#e-reg-002).

A store directory in the flat `<name>/<version>/` layout, with no scope directory, is not read by any command. [`mur doctor`](cli.md#mur-doctor) names each one in its `Artifact stores` block as safe to delete.

The `runtime` and `artifact_runtime` keys of the metadata file record what the packed `murmur.yaml` declares: the packaging type (`wasm` or `static`) and the role (`tool`, `skill`, `driver`, `hook`, `capsule`, `roster` or `preset`). Every command that resolves an artifact takes both from the artifact bytes, so a metadata file recording something else does not change what is resolved, run or deployed. `mur list` reads the metadata file rather than the artifact, so an artifact whose file records the wrong role is listed with a blank `RUNTIME` column until it is reinstalled.

The `wit_contracts` key of the metadata file records the versioned WIT interface names the packed component declares, under `exports` and `imports`. The store derives both lists from the artifact bytes on every write, so they always describe the artifact they sit beside. The key is absent for an artifact carrying no readable component — a skill, or a payload that is not a WebAssembly component. `mur list --contract <PREFIX>` reads it; see [`mur list`](cli.md#mur-list).

The global root is derived from `$HOME` (or `$USERPROFILE` on Windows). No environment variable overrides it; to relocate the store, set `HOME` before invoking `mur`.

## Capsules and rosters { #capsules-and-rosters }

Artifact names are one space across artifact types: a capsule, a tool, a driver and a roster cannot share a `<scope>/<name>`. By convention a bare name starts with what the artifact is:

| Prefix | Artifact |
|---|---|
| `tool-` | A tool |
| `driver-` | An inference driver |
| `roster-` | A published [roster](roster.md#published-roster) |
| `preset-` | A preset |

Installing a capsule package, a payload whose packed `murmur.yaml` declares `runtime: capsule`, also installs what it pins: every artifact its `artifacts:` lists with no `source:`, at the version listed. A roster installs its members and what each pins. Either one then runs with no second install.

| What is installed | Also installed | Into |
|---|---|---|
| A capsule package, by any [reference form](#reference-forms) or as a roster member | Each pin | The store the capsule went to: the project store, or the global store with `-g` |
| A published roster, a payload whose packed `murmur.yaml` declares `runtime: roster` | Each member named by `capsule:` with its pins, and each pin of each member packed in the roster. See [Installing a roster](roster.md#roster-install) | The store the roster went to for its members named by `capsule:`; the global store for the pins of its packed members |
| `mur install` with no argument in a project root holding `roster.yaml` | Each member running an installed capsule, in roster order, then that capsule's pins. A `source:` member installs nothing | The roster folder's project store, the store [roster admission](roster.md#members) reads first |

| Rule | Effect |
|---|---|
| Lookup | A pin, and a published member, is taken from the store being installed into when it is there, then from the global store, then from the source of its scope, with the fit, owner and attestation checks of `mur install <scope>/<name>@<version>`. A `local/` pin or member comes from a store or fails with [`E-REG-001`](diagnostics.md#e-reg-001) |
| Scope | The scope of every pin outside `local` is checked against [`registry.scopes.allow`](config.md#allowed-scopes) before the capsule is stored, wherever its bytes would come from. One refused scope refuses the capsule with [`E-REG-018`](diagnostics.md#e-reg-018): nothing of it is stored and the refused scope is never asked. A pin under a [reserved scope](../concepts/registry.md#reserved-scopes) that no store holds refuses the capsule the same way, with [`E-REG-001`](diagnostics.md#e-reg-001) |
| `murmur.lock` | Never holds a pin or member. `mur install` in a roster folder writes no entry, and a published roster writes only its own. A member whose version the roster folder's `murmur.lock` pins must match that entry's bytes, or fails with `E-REG-005` |
| Once | A pin or member named by several capsules or members is installed once per command |
| Depth | A pin's own packed manifest is not read, and `capabilities.spawn.allow` children are not installed |
| Project dependencies | A capsule that a project's `murmur.yaml` lists under `artifacts:` is installed without its pins, unless `roster.yaml` also names it as a member. `mur install <scope>/<name>@<version>` installs them |
| Global copy | A project install keeps a pin it downloaded in the global store, as [above](#local-artifact-cache) |
| Failure | A pin or member that fails does not stop the others or remove the capsule; `mur install` exits 1. `mur install --json` names the capsule in [`pinned_by`](cli.md#mur-install-json) |

## Presets { #presets }

A preset is a `.mur.zip` whose packed `murmur.yaml` declares `runtime: preset`. It holds the folders and files nexus sets a board up from, such as rosters, capsule folders and instructions. nexus packs a preset, unpacks it and sets it up; `mur` stores, indexes and installs it as one archive. By convention its bare name starts with `preset-`.

| Field of its `murmur.yaml` | Required | Notes |
|---|---:|---|
| `name` | yes | The bare name, as for every artifact |
| `version` | yes | An exact semantic version |
| `runtime` | yes | `preset` |
| `description` | no | Listed by `mur list` and `mur index` |
| `requires` | no | `mur` and `nexus`, each an exact version. A `requires.mur` later than the running `mur` is refused with [`E-REG-020`](diagnostics.md#e-reg-020); `requires.nexus` is written into the index for nexus to read |
| `execution` | no | `static`, the only packaging a preset takes. `execution: wasm` is refused with [`E-MAN-003`](diagnostics.md#e-man-003) |

`mur` reads the root `murmur.yaml` of a preset and no other entry:

| Command | What it does with a preset |
|---|---|
| [`mur publish`](cli.md#mur-publish) | Stores the archive as is, filed as `local/<name>` |
| [`mur install`](cli.md#mur-install), every [reference form](#reference-forms) | Stores the archive as is and nothing else. A capsule or roster inside it is not read, and nothing it holds or names is fetched |
| [`mur index`](cli.md#mur-index) | Lists it with `kind: "preset"`, no `exports` or `imports`, and the version's `requires` |
| [`mur build`](cli.md#mur-build) | Refuses a folder whose `murmur.yaml` declares `runtime: preset` with [`E-BLD-013`](diagnostics.md#e-bld-013) |
| `mur run --capsule`, `mur run --roster` | Refuse it with [`E-ROS-001`](diagnostics.md#e-ros-001), naming its runtime, before anything is staged |
| `mur precompile` | Compiles nothing of it |

Before a preset is stored or indexed, every entry of the archive is checked. One of these refuses the whole archive, and nothing is written: [`E-REG-021`](diagnostics.md#e-reg-021) from `mur install` and `mur publish`, [`E-IDX-001`](diagnostics.md#e-idx-001) from `mur index`.

| Entry | Example |
|---|---|
| A name starting with `/` | `/etc/escape.txt` |
| A name with a `..` component | `../escape.txt` |
| A symlink | `capsules/lead/link` → `/etc/passwd` |
| Two entries naming one path | `instructions/plan.md` and `./instructions/plan.md` |
| Entries whose unpacked size totals more than the artifact decompression ceiling | 500 MiB, or the byte count in `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES` |

Folder entries are allowed.

An installed preset is found by its name and version, at the [store path](#local-artifact-cache) every artifact takes:

```text
<store root>/<scope>/<name>/<version>/<name>-<version>.mur.zip
```

`ana/preset-runtime-rust-sdlc@0.3.0`, installed with `mur install -g`, is the file `~/.murmur/artifacts/ana/preset-runtime-rust-sdlc/0.3.0/preset-runtime-rust-sdlc-0.3.0.mur.zip`, with its SHA-256 in hex in `preset-runtime-rust-sdlc-0.3.0.sha256` beside it. [`mur list --json`](cli.md#mur-list) lists it with `"runtime": "preset"` and `"store"` naming the store that holds it, `project` or `global`.

## Resolution order { #resolution-order }

A `<scope>/<name>@<version>` reference is resolved from the global store `~/.murmur/artifacts/` first, and goes to the source of its scope only when the global store does not have it. `mur install` with no argument does the same for each artifact `murmur.yaml` declares. The order for every command is in [Resolution order](config.md#resolution-order).
