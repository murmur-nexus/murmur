# How to publish your own artifact source

Publish your artifacts from a GitHub repository, and anyone can install them with
`mur install <owner>/<name>`. The repository holds one release per version batch: each release
carries your `.mur.zip` files and an `artifacts-index.json` that lists them.

You need:

- `mur` and the [GitHub CLI](https://cli.github.com) (`gh`), signed in with `gh auth login`
- a GitHub repository named `murmur-artifacts`
- one folder per artifact, each with a `murmur.yaml` that declares `name`, `version` and `runtime`

The examples use the repository `ana/murmur-artifacts`, the release tag `v1.1.0` and the artifacts
`tool-editor` and `hook-audit`. Artifacts from it install under the scope `ana`.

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
| [auth](../reference/manifest.md#artifact-auth) | The credential the artifact needs, shown to the people who install it. Optional |

---

## Step 1: build every artifact into one folder

Create a folder for the release, then build each artifact into it:

```bash
mkdir release
mur build ./tool-editor --output release/
mur build ./hook-audit --output release/
```

Each artifact becomes `<name>-<version>.mur.zip`, one file every host installs.

If an artifact needs a credential from the person who installs it, add an `auth:` block to its
`murmur.yaml` first. [How to declare how an artifact authenticates](declare-artifact-auth.md) has
the block for each kind of credential.

## Step 2: write the index

```bash
mur index release --repo ana/murmur-artifacts --release v1.1.0 -o release/artifacts-index.json
```

```text
Indexed 2 artifacts (2 versions) for scope ana into release/artifacts-index.json
```

For every release after the first, keep the versions you published before. Download the previous
index and add `--merge`:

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

`mur index` refuses the whole folder, and writes nothing, if a file's name does not match the
`name:` and `version:` packed inside it. See [`E-IDX-001`](../reference/diagnostics.md#e-idx-001).

## Step 3: check the index before you upload

Search the index file on your disk:

```bash
mur search editor --index release/artifacts-index.json
```

```text
NAME             VERSION  RUNTIME  AUTH  DESCRIPTION
ana/tool-editor  0.7.0    tool     —     Read, write and patch files in the workdir.

ana: not in registry.scopes.allow, so `mur install` refuses its artifacts
```

Your artifacts are listed. The last line is expected: this machine does not fetch from `ana` yet,
and Step 5 allows it.

## Step 4: upload the release

```bash
gh release create v1.1.0 --repo ana/murmur-artifacts release/*
```

Upload the `.mur.zip` files and `artifacts-index.json` together. The index names `v1.1.0` as the
release that holds every file, so each of them must be an asset of that release.

## Step 5: install from your source

A machine fetches only from the scopes its
[`registry.scopes.allow`](../reference/config.md#allowed-scopes) lists, which is `murmur` alone
until a config file names more. On each machine that installs your artifacts, allow your scope
once, then install by full name:

```bash
mur config set -g registry.scopes.allow murmur,ana
mur install ana/tool-editor
```

```text
Installed ana/tool-editor@0.7.0 from github:ana/murmur-artifacts
```

`mur install` reads `artifacts-index.json` from the latest release of `ana/murmur-artifacts`, so
upload it with every release.

--8<-- "includes/mur-pull-info.md"

### Use a repository with another name

A repository such as `ana/tools` serves the scope once each machine that installs from it names it
in `~/.murmur/config.yaml`:

```yaml
registry:
  sources:
    - repo: ana/tools
```

See [Sources and scopes](../reference/installing-artifacts.md#sources-and-scopes). To search a
published index without `--index`, set `registry.index_url` as described in
[Artifact index and custom registry URL](../reference/config.md#artifact-index-and-custom-registry-url).

## Summary

| Step | Command |
|---|---|
| Build | `mur build <artifact> --output release/`, once per artifact |
| Index | `mur index release --repo <owner>/<repo> --release <tag> [--merge <previous index>] -o release/artifacts-index.json` |
| Check | `mur search <query> --index release/artifacts-index.json` |
| Publish | `gh release create <tag> --repo <owner>/<repo> release/*` |
| Install | `mur config set -g registry.scopes.allow murmur,<owner>`, then `mur install <owner>/<name>`, on each installing machine |
