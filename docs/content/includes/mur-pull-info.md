??? info "Different ways to install artifacts"
    `mur install` fetches an artifact from the source of its scope. `murmur/` artifacts come from
    the built-in source, `murmur-nexus/murmur-artifacts`, with no configuration. Any other scope
    must first be allowed in
    [`registry.scopes.allow`](../reference/config.md#allowed-scopes):

    ```bash
    mur config set -g registry.scopes.allow murmur,<owner>
    ```

    **Option A — install by full name**, with or without a version. The scope's source is its
    owner's `murmur-artifacts` repository:

    ```bash
    mur install <owner>/<artifact-name>@<version>
    ```

    A repository under another name is named as the scope's source in `~/.murmur/config.yaml`:

    ```yaml
    registry:
      sources:
        - repo: <owner>/<repo>
          token: "${GITHUB_TOKEN}"
    ```

    **Option B — pass a full GitHub reference**, which names the repository and release itself:

    ```bash
    mur install github:<owner>/<repo>@<tag>
    ```

    See [Installing artifacts](../reference/installing-artifacts.md) to learn more.
