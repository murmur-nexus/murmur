# How to publish your own artifact source

An artifact source is a GitHub repository whose releases carry `.mur.zip` assets and an
`artifacts-index.json` that lists them. Name the repository `murmur-artifacts` and anyone who
allows your scope can install your artifacts with `mur install <owner>/<name>`; a repository under
another name also needs a `registry.sources` entry on each machine that installs from it. Each
release adds its versions to the index and keeps every earlier version listed, so a `mur` that
cannot run your newest version can still find an older one that fits it.

??? definition "What is an artifact index?"
    An **artifact index** is the `artifacts-index.json` file a source publishes: every version of
    every artifact it serves, with the release that holds each version, the SHA-256 of its file,
    and the interfaces each version needs. Its format is in
    [Artifact index](../reference/artifact-index.md).

    Read more in [Sources and stores](../concepts/registry.md).

The relevant artifact manifest options are:

| Option | Controls |
|---|---|
| [name](../reference/manifest.md#artifact-manifest) | The bare name the index lists the artifact under |
| [version](../reference/manifest.md#artifact-manifest) | The version the index lists; a semantic version |
| [description](../reference/manifest.md#artifact-manifest) | The description `mur search` shows, cut to its first sentence |
| [auth](../reference/manifest.md#artifact-auth) | The credential the artifact needs, for the people and tools that install it |

The examples use the repository `ana/murmur-artifacts` and the release tag `v1.1.0`. Artifacts from
it install under the scope `ana`.

---

## Step 1 — declare how each artifact authenticates

Add an `auth:` block to each artifact's `murmur.yaml`. `tool-editor` reads and writes files in the
workdir and calls no upstream, so its block says it needs no credential:

```yaml
auth:
  requirement: none
```

An artifact that calls an upstream with a key names the key's variable instead, beside its
`upstream_auth:` block. The block for an API key, for an OAuth token and for no credential, and
what each asks of the operator, are in
[How to declare how an artifact authenticates](declare-artifact-auth.md).

## Step 2 — build every artifact into one directory

Create an empty directory for the release, then run `mur build` once per artifact with `--output`
pointing at it:

```bash
mkdir release
mur build ./tool-editor --output release/
mur build ./hook-audit --output release/
```

Each artifact becomes `<name>-<version>.mur.zip`, one file every host installs.

## Step 3 — write the index

Download the index from your previous release, then run `mur index` with `--merge` pointing at it:

```bash
gh release download v1.0.0 --repo ana/murmur-artifacts --pattern artifacts-index.json --dir previous
mur index release --repo ana/murmur-artifacts --release v1.1.0 --merge previous/artifacts-index.json -o release/artifacts-index.json
```

```text
Indexed 2 artifacts (3 versions) for scope ana into release/artifacts-index.json; 1 versions kept from previous/artifacts-index.json, 1 replaced
```

| Count | Meaning |
|---|---|
| `kept` | Versions only the previous index lists. They keep the release that holds them |
| `replaced` | Versions in both whose files differ, such as a rebuild of an unchanged version. They now point at this release |

On the first release there is no previous index: leave out `--merge`.

`mur index` refuses the whole directory, and writes nothing, if one file's name does not match the
`name:` and `version:` packed inside it. See [`E-IDX-001`](../reference/diagnostics.md#e-idx-001).

## Step 4 — upload the release

Create the release and upload every file in the directory as one of its assets:

```bash
gh release create v1.1.0 --repo ana/murmur-artifacts release/*
```

Upload the `.mur.zip` files and `artifacts-index.json` together. The index records `v1.1.0` as
the release holding every file in the directory, so each of those files must be an asset of it.

## Step 5 — search your source

Point `mur search` at the index of your latest release:

```bash
mur search editor --index https://github.com/ana/murmur-artifacts/releases/latest/download/artifacts-index.json
```

```text
NAME             VERSION  RUNTIME  AUTH  DESCRIPTION
ana/tool-editor  0.7.0    tool     —     Read, write and patch files in the workdir.

ana: not in registry.scopes.allow, so `mur install` refuses its artifacts
```

The last line names a scope this machine does not fetch from yet; Step 6 allows it.

To search it without `--index`, set `registry.index_url` to that URL — see
[Artifact index and custom registry URL](../reference/config.md#artifact-index-and-custom-registry-url).

## Step 6 — install from your source

A machine fetches only from the scopes its
[`registry.scopes.allow`](../reference/config.md#allowed-scopes) lists, which is `murmur` alone
until a config file names more. Allow `ana` once on each machine that installs from it:

```bash
mur config set -g registry.scopes.allow murmur,ana
```

Then install by full name. `mur install` asks `ana/murmur-artifacts` for the `ana` scope and reads
`artifacts-index.json` from its latest release, so upload it with every release:

```bash
mur install ana/tool-editor
```

```text
Installed ana/tool-editor@0.7.0 from github:ana/murmur-artifacts
```

--8<-- "includes/mur-pull-info.md"

Every artifact the index lists must have the scope `ana`, which
`mur index --repo ana/murmur-artifacts` writes.

A repository under another name, such as `ana/tools`, serves the scope once each machine that
installs from it names it in `~/.murmur/config.yaml`:

```yaml
registry:
  sources:
    - repo: ana/tools
```

See [Sources and scopes](../reference/installing-artifacts.md#sources-and-scopes).

## Summary

| Step | Command |
|---|---|
| Declare | An `auth:` block in each artifact's `murmur.yaml`; `requirement: none` when it needs no credential |
| Build | `mur build <artifact> --output release/`, once per artifact |
| Index | `mur index release --repo <owner>/<repo> --release <tag> --merge <previous index> -o release/artifacts-index.json` |
| Publish | Upload every file in `release/` as an asset of `<tag>` |
| Search | `mur search <query> --index https://github.com/<owner>/<repo>/releases/latest/download/artifacts-index.json` |
| Allow | `mur config set -g registry.scopes.allow murmur,<owner>`, on each installing machine |
| Install | `mur install <owner>/<name>`, from `<owner>/murmur-artifacts`; another repository needs `- repo: <owner>/<repo>` under `registry.sources` first |
