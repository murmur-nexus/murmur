# Artifact index

An artifact index lists every version of every artifact it covers: for each version, the release
that holds its payload, the payload's SHA-256, and the `murmur:` interfaces its component exports
and imports. Two kinds of file use the format:

| File | Lists | Written by | Read by |
|---|---|---|---|
| `artifacts-index.json` on a source's latest release | The artifacts of the source's one scope | [`mur index`](cli.md#mur-index), from a release's `.mur.zip` assets | [`mur install`](installing-artifacts.md#index-resolution), [`mur new`](cli.md#mur-new) |
| `https://map.murmur.nexus/facts.json` | The artifacts of every source MAP lists | MAP, from each source's `artifacts-index.json` | [`mur search`](cli.md#mur-search) |

To publish an index, see [Publish your own artifact source](../how-to/publish-artifact-source.md).

The format is schema 1. Its JSON Schema is published beside this page:
[`artifact-index.schema.json`](artifact-index.schema.json).

## Example { #example }

An index with a WASM tool at two versions, the older one kept from an earlier release:

```json
{
  "schema": 1,
  "artifacts": [
    {
      "scope": "ana",
      "name": "tool-editor",
      "kind": "tool",
      "description": "Read, write and patch files in the workdir.",
      "tags": [
        "tool",
        "editor"
      ],
      "version": "0.7.0",
      "release": "v1.1.0",
      "sha256": "fab03fef2d0325fdb97aea496f0e871a8e66cced74c74bd1dd978a04eda4f5a3",
      "exports": [
        "murmur:tool/run@0.2.0"
      ],
      "imports": [],
      "previous_versions": [
        {
          "version": "0.6.0",
          "release": "v1.0.0",
          "sha256": "f0b47543b547a0d150b3b40b082839b81464fb0107b669e0fbadca1e29de0932",
          "exports": [
            "murmur:tool/run@0.2.0"
          ],
          "imports": []
        }
      ]
    }
  ]
}
```

## Fields { #fields }

| Field | Type | Required | Notes |
|---|---|---:|---|
| `schema` | integer | yes | Always `1`. Any other value, and a document holding a `schema_version` key as the earlier format did, is refused with [`E-IDX-002`](diagnostics.md#e-idx-002) |
| `artifacts` | array | yes | One entry per artifact. Scope and name together are unique. A source's own index lists only the scope the source serves |
| `artifacts[].scope` | string | yes | The scope the artifact installs under. Follows the name rule for one part of an [artifact name](../concepts/registry.md#artifact-names); never `local` |
| `artifacts[].name` | string | yes | The bare name, the `name:` packed in the artifact's `murmur.yaml` |
| `artifacts[].kind` | string | yes | The packed `runtime:` of the newest version: `tool`, `hook`, `driver`, `skill`, `capsule`, `roster`, `preset`, or another role |
| `artifacts[].description` | string | yes | The first sentence of the newest version's packed `description:`. Empty when it has none |
| `artifacts[].tags` | array of strings | yes | Search keywords. May be empty. Unique |
| `artifacts[].version` | string | yes | The newest version. The [version fields](#version-fields) of that version sit beside it in the entry |
| `artifacts[].previous_versions` | array | yes | Every older version, newest first by semver precedence, each an object of [version fields](#version-fields). Empty for an artifact with one version |

A reader ignores keys these tables do not list. The one exception is
[`auth.requirement` in MAP's index](#map), which `mur search` reads.

### Version fields { #version-fields }

Each version, the newest inline in its artifact's entry and each older one in
`previous_versions`, carries these fields:

| Field | Type | Required | Notes |
|---|---|---:|---|
| `version` | string | yes | The packed `version:`. A semantic version; never `latest`, `stable` or `edge`. Versions of one artifact are unique |
| `release` | string | yes | The tag of the release whose assets hold the payload `<name>-<version>.mur.zip`. No whitespace |
| `sha256` | string | yes | SHA-256 of the payload's bytes as 64 lowercase hexadecimal characters, the same digest `murmur.lock` pins |
| `exports` | array of strings | yes | Every `murmur:` interface the version's component exports. Unique; `[]` for a payload with no component, such as a skill |
| `imports` | array of strings | yes | Every `murmur:` interface the version's component imports. Unique; `[]` for a payload with no component |
| `requires` | object | no | The lowest releases the version needs, from its packed [`requires:`](manifest.md#artifact-requires): `mur`, `nexus`, or both, each an exact semantic version. Absent when the manifest declares none |

## MAP's index { #map }

MAP, the Murmur Artifact Proxy, crawls the public sources it lists and publishes one index of all
of them at `https://map.murmur.nexus/facts.json`. MAP hosts no payload, and an install never
reads its index: `mur install` resolves every artifact through the source of its scope.

MAP's index adds fields only its crawl knows, such as each artifact's owner id, the payload's
download URL and whether its release is attested. `mur` reads none of them.

The index `mur index` writes does not carry an artifact's [`auth:` block](manifest.md#artifact-auth).
MAP's `facts.json` has an `auth` field for it, holding the block as the publisher declares
it. `mur` reads one key of it, from any index that holds it:

| Field | Read by | Value |
|---|---|---|
| `auth.requirement` | `mur search`, for its [`AUTH` column](cli.md#mur-search) | `required`, `optional` or `none`. Any other value, or an `auth` that is not an object, reads as undeclared and never makes the index invalid |

## How `mur index` derives each field { #derivation }

Every field comes from the `.mur.zip` files, except `scope` and `release`, which say where the
files are published.

| Field | Source |
|---|---|
| `scope` | `--repo <owner>/<repo>`: `murmur` for `murmur-nexus/murmur-artifacts`, otherwise the owner lowercased, the rule `mur install github:<owner>/<repo>@<tag>` uses |
| `release` | `--release <tag>` for every version in the directory. A version kept by `--merge` keeps its own |
| `name`, `version` | The packed `murmur.yaml` |
| `kind` | The packed `runtime:` of the newest version |
| `description` | The first non-empty line of the newest version's packed `description:`, cut after the first `.`, `!` or `?` that ends the line or is followed by a space |
| `tags` | The role tags of `kind`, then each `-`-separated word of the name except `murmur`, without repeats |
| `exports`, `imports` | The `murmur:` names the version's component exports and imports, sorted. A WASM payload whose component cannot be read is refused rather than given `[]`; a static payload, a [preset](installing-artifacts.md#presets) among them, has none |
| `requires` | The packed `requires:`, only the keys declared. A [roster](roster.md#published-roster) whose packed summary is not the one its files give is refused with `E-IDX-001`, and so is a [preset](installing-artifacts.md#presets) holding an unsafe entry |
| `sha256` | The file's bytes |

The role tags are:

| `kind` | Tags |
|---|---|
| `driver` | `driver`, `inference` |
| `hook` | `hook` |
| `tool` | `tool` |
| `skill` | `skill` |
| Any other role | The role itself |

`tool-editor` gets `["tool", "editor"]`, and `murmur-driver-anthropic` gets
`["driver", "inference", "anthropic"]`.

The output depends only on the files' names and bytes and the two flags, so indexing the same
files twice gives byte-identical files.

## Which version fits { #fit }

`mur install` and `mur search` pick the newest version that fits the `mur` running them. A version
fits when its `requires.mur`, if any, is not a later release than this `mur`, and every name in
its `exports` and `imports` is an interface this `mur` serves at exactly that version. The versions a `mur` serves are listed under [WIT interfaces](wit-interfaces.md).

When the newest version does not fit, `mur search` adds a line under its table naming that version
and the reason.
