# A murmur-artifacts index

`artifacts-index.json` is the schema 1 index `mur index` writes for the `murmur` scope's release
assets. It is test data:

| Reader | Uses it as |
|---|---|
| `default_versions` and `commands::new` unit tests in `murmur-cli` | An index the version resolver picks the newest fitting version of each artifact `mur new` writes from |
| `tests/new_roster.rs` | The `--index` every `mur new --roster` case passes, and the versions it expects the scaffold to pin |

No version `mur` writes, and no version the docs show, is read from it: `mur new` reads the
latest release's index at run time, and the docs read it at build time.

## Provenance: Case B, indexed from two releases' assets

| | |
|---|---|
| Case | B: written by `mur index` from the release assets below |
| Release `v0.25.0` | Every `.mur.zip` asset except the ten whose file name ends `-darwin-aarch64.mur.zip` or `-linux-x86_64.mur.zip`: 21 files, one version each. Those ten are native tools, which `mur index` refuses |
| Release `v0.37.0` | `tool-registry-search-0.6.0.mur.zip`, sha256 `7a951b1f0e6ce884ad274c381e09eed89f9b2be4a6eb274004a9674f9a1dd1fd`, the first WASM version of that tool |
| Repository | <https://github.com/murmur-nexus/murmur-artifacts> |
| Written | 2026-12-03, by the `mur` of the change that introduced schema 1 |
| sha256 of `artifacts-index.json` | `3b457e6008e39d221c7e59e8a44c4afdc1f88f47172ed2615025b21a44313d93` |

The 21 `v0.25.0` versions carry the digests and interfaces that release's own index listed. The
file was written with these commands, each download into an empty directory:

```bash
gh release download v0.25.0 -R murmur-nexus/murmur-artifacts -p '*.mur.zip' -D <dir a>
rm <dir a>/*-darwin-aarch64.mur.zip <dir a>/*-linux-x86_64.mur.zip
gh release download v0.37.0 -R murmur-nexus/murmur-artifacts -p tool-registry-search-0.6.0.mur.zip -D <dir b>
mur index <dir a> --repo murmur-nexus/murmur-artifacts --release v0.25.0 --output artifacts-index.json
mur index <dir b> --repo murmur-nexus/murmur-artifacts --release v0.37.0 --merge artifacts-index.json --output artifacts-index.json
sha256sum artifacts-index.json
```

## Replacing the file

1. Download a release's `artifacts-index.json` into an empty directory, or write one with
   `mur index` from release assets as above, and copy it here unchanged.
2. Update the provenance above: the case, the releases and files, the date and the sha256.
3. Update the versions the tests above expect where the new file lists other ones.
