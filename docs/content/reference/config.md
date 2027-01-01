# Configuration

## Configuration files

`mur` reads up to two YAML files and resolves them into one *effective* config:

| File | Scope | Discovery |
|---|---|---|
| `~/.murmur/config.yaml` | Global (per-user) | Fixed path |
| `<cwd>/.murmur/config.yaml` | Project (per-workspace) | `<cwd>` only; parent directories are not searched |

A third file, `/etc/murmur/config.yaml`, is set by the host's administrator and holds only
[`registry.scopes.allow`](#allowed-scopes).

The two files in the table are optional; a missing file is treated as empty. Write them with
[`mur config set`](cli.md#mur-config) (project by default, `-g` for global) or edit the YAML by
hand.

### Merge rules

Where both files set a value, the effective config is built per field:

| Field | Rule |
|---|---|
| `registry.index_url` | Project wins if non-empty, else global |
| `inference.provider`, `inference.model`, `inference.endpoint` | Project wins if non-empty, else global |
| `inference.api_key` | Always the global value — see [`inference.api_key` is always global](#inferenceapi_key-is-always-global) |
| `credentials` | Always the global map. A non-empty `credentials:` in the project file is ignored, with a warning naming that file — see [`credentials:` section](#credentials) |
| `registry.sources` | Union by scope: a project entry for a scope the global file also serves replaces the global entry; every other entry of both files is kept |
| `registry.scopes.allow` | **Narrowest wins**: a scope is allowed only when every file that sets the key allows it, so a project file may narrow the list and never widen it. See [Allowed scopes](#allowed-scopes) |
| `beta.enabled` | Union by value: global flags first, then any project-only flags appended, in the project file's order |
| `containment` | **Strongest wins**: a project file may raise the class the global file asked for, never lower it. `unconfined` is global-only: in the global file it chooses the [unconfined stance](containment.md#unconfined), which `mur` refuses as root with [`E-RUN-063`](diagnostics.md#e-run-063), and takes no part in the merge, and in a project file it is refused with [`E-CFG-005`](diagnostics.md#e-cfg-005). See [Containment class](containment.md#field-containment) |
| `spend.machine_tokens_per_day` | **Lowest wins**: a project file may lower the ceiling, never raise it. See [`spend:` section](#spend) |
| `cgroup.user_scope` | Always the global value. A project file setting it is ignored, with the line `<path> sets cgroup.user_scope, which only ~/.murmur/config.yaml may set; it is ignored` on stderr — see [`cgroup:` section](#cgroup) |
| `oauth` | Always the global map. A project file's `oauth:` is ignored, with a warning naming that file, and is never checked — see [`oauth:` section](#oauth) |
| `host_paths` | Always the global list. A project file holding the key at all, `host_paths: []` included, is refused with [`E-CFG-004`](diagnostics.md#e-cfg-004) by every command that reads the config — see [`host_paths:` section](#host-paths) |

The base of the merge is the global file, or an empty config when `~/.murmur/config.yaml` is
absent. The source of the `murmur` scope, `murmur-nexus/murmur-artifacts`, is built in and is
not a `registry.sources` entry, so it is present with or without either file.

`mur install` and `mur deploy` check each file's `registry:` section on its own before merging, and
refuse one they cannot use with [`E-CFG-003`](diagnostics.md#e-cfg-003), naming that file.

### `inference:` section

Which inference provider `mur` uses, and the credentials and endpoint to reach it with. Both
forms of [`mur new`](cli.md#mur-new) read this block from `~/.murmur/config.yaml` directly rather
than from the effective config, and neither writes it:

| Command | Reads | An empty or absent field |
|---|---|---|
| [`mur new --roster`](cli.md#mur-new-roster-provider) | `provider`, `model` and `endpoint`. Never `api_key`: the generated members reference the key by name | Takes the provider's default. With no block the provider is `anthropic` |
| [`mur new "<task description>"`](cli.md#mur-new-task) (beta) | All four keys | `provider` must be `anthropic` or `openai`, and `model` and `api_key` non-empty, or the whole block is skipped: `mur new` falls back to the `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` environment variables, then the interactive wizard |

```yaml
inference:
  provider: anthropic              # "anthropic" or "openai"
  model: claude-haiku-4-5-20251001
  api_key: sk-ant-...
  endpoint: ""                     # optional; leave empty for the provider default
```

| Key | Description |
|---|---|
| `provider` | `anthropic` or `openai` |
| `model` | Model name to request from the provider |
| `api_key` | API key for the provider |
| `endpoint` | Base URL of the provider's API, for a proxy or a compatible service. Empty selects the provider default |

An empty `endpoint` resolves per provider:

| Provider | Default endpoint |
|---|---|
| `anthropic` | `https://api.anthropic.com` |
| `openai` | `https://api.openai.com/v1` |

#### `inference.api_key` is always global

`inference.api_key` is the one field that does not follow "project wins": the effective config
reads it from `~/.murmur/config.yaml` only, whatever the project file contains, and whether that
value is a literal or a `${VAR}` reference. If the global file has no `inference:` block at all,
the effective `api_key` is `""`.

A **literal** `inference.api_key` in the project file triggers a warning — both when the
effective config is loaded and when [`mur config set`](cli.md#mur-config-set-key-value) writes it:

```text
warning: <cwd>/.murmur/config.yaml sets inference.api_key to a literal value, but inference.api_key is always read from the global config (~/.murmur/config.yaml); this project-level value will be ignored
```

A `${VAR}` reference prints no warning. The variable name must be uppercase letters, digits and
underscores, starting with a letter or underscore — `${MY_ORG_KEY}` is a reference, `${my_key}`
is a literal and warns.

`mur run` does not read this `inference.api_key`. It reads provider keys from
[`credentials:`](#credentials), and `mur config set inference.api_key` prints a one-line note saying
so.

### `credentials:` section { #credentials }

Provider and third-party API keys, by credential name. A manifest artifact entry's
[`gateway.api_key: ${NAME}`](manifest.md#gateway-api-key) names a credential, and `mur run` reads
its value from `credentials.NAME` here.

```yaml
credentials:
  ANTHROPIC_API_KEY: sk-ant-...
  OPENAI_API_KEY: sk-...
```

| Key | Type | Description |
|---|---|---|
| `<NAME>` | string | The key for credential `NAME`. `NAME` is uppercase letters, digits and underscores, starting with a letter or underscore. An empty value counts as absent |

Write an entry with `mur config set -g`. Only the global file holds credentials, so the command
refuses without `-g`, and it prints the key's name, never its value:

```bash
mur config set -g credentials.ANTHROPIC_API_KEY sk-ant-...
# Set credentials.ANTHROPIC_API_KEY in ~/.murmur/config.yaml
```

Every value under `credentials:` is replaced by `[redacted]` in what `mur` prints and what a
session records — see [Credential Masking](credential-masking.md).

#### Where `${NAME}` is read from { #credentials-precedence }

| Situation | Key used | Re-read while the capsule runs |
|---|---|---|
| [`oauth.NAME`](#oauth) is an entry in `~/.murmur/config.yaml`, and the manifest's `control.secrets` does not list `NAME` | An access token refreshed from `~/.murmur/oauth/NAME.json`, even when `credentials.NAME` or the variable `NAME` is also set — see [How the gateway uses an entry](#oauth-gateway) | Yes |
| `credentials.NAME` is a non-empty entry in `~/.murmur/config.yaml` | That entry, even when the environment variable `NAME` is also set | Yes |
| No entry, and the environment variable `NAME` is set | The variable, with [`W-SEC-027`](diagnostics.md#w-sec-027) | No |
| Neither | None: `mur run` refuses before any session directory exists, with `E-MAN-003` naming the artifact and both places. With [`gateway.required: false`](manifest.md#gateway-required) it launches with `W-RUN-024`, and the artifact's keyed requests fail with `E-RUN-069` | — |
| `gateway.api_key` is a literal, not `${NAME}` | The literal, with [`W-SEC-027`](diagnostics.md#w-sec-027) | No |
| No `gateway.api_key` | None | — |

#### Rotating a key { #credentials-rotation }

A replaced entry takes effect on the next request any running capsule sends with that key — an
inference request, or a tool's or hook's call through its gateway. Nothing restarts. Before each
request that carries the key, the runtime reads the entry from the config
file, however the file was last written.

| Change | When a running capsule uses it |
|---|---|
| `mur config set -g credentials.NAME <key>`, or any hand edit, in place or by rename | The next request that reads the file after the write completes. This is the worst case for every way of writing the file |
| A request that reads the file while an editor is part-way through saving it | That request uses the last key read, and the trace records `unreadable`. The next request uses the saved key |
| Removing the entry, or the file becoming missing or unparseable | Never. The capsule keeps the last key it read, and the trace records `change: "unreadable"` once for that state of the file |

Removing an entry does not revoke a running capsule's key; replacing it does.

When an upstream answers `401`, the runtime reads the file again before deciding whether to
resend. A changed value is sent in one resend of the same request, and that response goes to the
artifact whatever its status. An unchanged value is not resent. A `401` that stands on the
driver's upstream ends the task with [`E-RUN-027`](diagnostics.md#e-run-027); on any other
artifact's upstream it goes back to that artifact as the response. Every rotation and rejection is
recorded in the session trace, never with the key:

| Credential | Event |
|---|---|
| The configured driver's | [`inference_credential`](observability-schemas.md#inference-credential) |
| Any other artifact's | [`gateway_credential`](observability-schemas.md#gateway-credential) |

A capsule started by another capsule's `delegate-task` runs with the same `HOME`, so it reads the
same file and picks up a rotated key too.

#### File permissions { #credentials-permissions }

Every write to the global file leaves `~/.murmur/config.yaml` mode `0600` inside a `~/.murmur` held
at `0700`, whatever the umask and whatever modes the two had before. A write that cannot set either
mode fails with `E-IO-003`. The project-level `<cwd>/.murmur/config.yaml` is written under the
umask; it cannot hold credentials.

| Writes the global file | Command |
|---|---|
| Keys and credentials | `mur config set -g` |
| `beta.enabled` | `mur beta enable`, `mur beta disable` |
| `inference:` | The `mur new` first-run setup |

A file loosened after it was written stays loose until the next write, and is reported:

| Reports it | When | Output |
|---|---|---|
| `mur run` | A capsule reads a `gateway.api_key` from `credentials.<NAME>` in a file that grants any group or other permission | [`W-SEC-028`](diagnostics.md#w-sec-028) on stderr, once per launch |
| `mur doctor` | Always | The mode of every entry in `~/.murmur`, and `W-SEC-028` for each one wider than the table below — see [`mur doctor`](cli.md#doctor-murmur-home) |

Neither changes a mode or refuses. Tighten the file by hand:

```bash
chmod 600 ~/.murmur/config.yaml
```

#### `~/.murmur` modes { #murmur-home-permissions }

| Path | Mode | Holds | Written by |
|---|---|---|---|
| `~/.murmur/` | `0700` | Everything below | Held by every writer below before it creates anything |
| `config.yaml` | `0600` | Provider credentials, registry tokens | `mur config set -g`, `mur beta`, `mur new` |
| `state/`, `state/<store>/` | `0700`; inside, `0700` folders and `0600` files | Capsule state stores. The modes inside apply to what a WASM component creates there, whatever the umask. A file or folder already there, or moved in from outside the store, keeps its mode | `mur run` at staging; the component, for what it creates inside |
| `spend/`, `spend/<YYYY-MM-DD>.jsonl` | `0700`, `0600` | The machine spend ledger | `mur run` with [`spend.machine_tokens_per_day`](#spend) in effect |
| `conversations/` and each directory below, `conversation.jsonl` | `0700`, `0600` | Conversation records | `mur run`, on the first recorded message; `mur conversation` rewrites |
| `running/`, `running/<session_id>.json` | `0700`, `0600` | Running-capsule records | `mur run` when a session opens its door |
| `deployments.json` | `0600` | Deployment records | `mur deploy`, `mur destroy` |
| `deploy_staging/`, `deploy_staging/<deployment_id>/` | `0700` | A copy of the manifest, workdir and `mur` binary while a deploy uploads | `mur deploy` |
| `deploy_keys/` | Expected `0700`, files `0600` | SSH private keys for a deployment | Nothing writes here; `mur destroy` removes a deployment's directory |
| `artifacts/` | Umask | Installed artifacts | `mur install`, `mur publish` |
| `compiled/`, `compiled/<sha256>-<engine>.cwasm` | `0700`, `0600` | Compiled WASM artifacts, so a later launch or `manage.pull()` of the same artifact version skips compiling. An entry not read in 30 days is deleted by the next `mur install`, `mur precompile` or `mur run` that compiles a component; deleting the directory is safe | `mur install`, `mur precompile`, `mur run` at staging, and when a capsule pulls a WASM tool (`manage.pull()`, `pull-artifact`) |
| `host_facts/`, `host_facts/<sha256>.json` | `0700`, `0600` | One entry per [`capabilities.shell.allow` binary](containment.md#host-facts), named by the sha256 of its resolved path: whether it is a recognised interpreter, what it reported and the libraries its extension modules need, so a later launch skips running the interpreter. Entries are never pruned; deleting the directory is safe | `mur run` at staging and `mur run --explain-scope`, for a binary whose entry is missing or no longer matches; [`mur install`](cli.md#mur-install) in a project, for the manifest's binaries |
| `token_tables/`, `token_tables/cl100k-<digest>.bin`, `token_tables/cl100k-<digest>.bin.lock` | `0700` when created, `0600`, `0600` | The `cl100k` tokenizer tables, which every launch that counts tokens maps instead of building them in its own process. `<digest>` is the first 16 hex digits of the file's sha256. An existing `token_tables/` keeps the mode it has. The `.lock` file and a staged `.cl100k-<digest>.bin.<pid>.<nonce>.tmp` file are there only while one process writes the tables, or after that process was killed before finishing. A file another `mur` build named is left in place; deleting the directory is safe | [`mur install`](cli.md#mur-install), [`mur precompile`](cli.md#mur-precompile), and the first `mur run` that counts a token when no file is present |
| `bin/mur-*` | `0755` | Cached `mur` binaries for deploy targets | `mur deploy` |
| `formations/`, `formations/<frm_id>/`, `formations/<frm_id>/<member>/` | `0700` | Each formation peer's [working directory](roster.md#member-directories). What the member's sessions write inside its directory keeps the umask's modes; the owner-only member directory is what keeps it from other accounts. A formation's directory is kept until the formation has ended and the roster entry member's `trace.retain` [expires it](roster.md#formation-retention); with no `trace.retain`, it is kept forever | `mur run --roster` |
| `sessions/`, `sessions/<session_id>/` and the `runtime/`, `sealed-etc/` and `harness/` in it | `0700` | Each running session's [runtime directory](workdir.md#runtime-directory): its `MURMUR.md`, task, manifest copy, installed tools and plans. Files inside keep the umask's modes. Removed when the session ends; one a session left behind is removed by the next launch once its lock is free and it is more than 60 seconds old. A launch that cannot lock its own directory within about a third of a second fails with `E-IO-003`, naming the `.lock` path and the number of attempts. A `HOME` that cannot hold `~/.murmur` refuses the launch with [`E-IO-004`](diagnostics.md#e-io-004) | `mur run` at staging |
| `records/`, every directory of each mirrored workdir root and each `<session_id>/` in it | `0700` | Every session's [records directory](workdir.md#records-directory): its `trace.jsonl`, `blobs/`, `logs/`, `completion.json` and `hooks/`. Files inside keep the umask's modes. Kept after the session ends; removed by [`trace.retain`](manifest.md#trace-retain) | `mur run` at staging |
| `records/deployments/<deployment_id>/` and everything below | `0700` for directories, `0600` for files | The session records of a destroyed deployment, copied from its host, with the host's `record-seal.pub`. Kept until you delete it | [`mur destroy`](cli.md#mur-destroy), `mur deploy run --replace`, and a failed deploy whose capsule had started |
| `keys/`, `keys/record-seal.key`, `keys/record-seal.pub` | `0700`, `0600`, `0644` | The host's record-seal key, which signs every session's [sealed records](observability-schemas.md#sealed-records), and its public half. A key file that is a link, another user's, or readable by group or others is refused and records go unsealed. No capsule reaches it at `scoped` or `sealed`, and no [`host_paths`](#host-paths) entry may contain it | `mur run`, on the first launch that seals a record; `mur run` writes `record-seal.pub` again when it is missing |
| `build-cache/`, `build-cache/<sha256>/` and everything below | `0700` for directories and executable files, `0600` for the rest | Imported Cargo target folders, one per `Cargo.lock` SHA-256, each with its `entry.json`. A capsule whose work folder holds a matching `Cargo.lock` starts with a private copy of one; no capsule command reaches the store on a Linux host with Landlock. Kept until you delete an entry | [`mur build-cache add`](cli.md#mur-build-cache) |
| `oauth/`, `oauth/<NAME>.json`, `oauth/<NAME>.lock` | `0700`, `0600`, `0600` | OAuth refresh and access tokens, one [state file](#oauth-state-file) per `oauth:` entry, and the lock that serialises its refreshes. A state file that is not owner-only, or a symlink, is not used. The lock file is never removed. Deleting a state file signs the credential out | `mur run`, when a gateway's credential has an `oauth:` entry: the directory at staging, the files on a refresh. `mur auth login` and `mur auth import`, which write the state file, and `mur auth logout`, which deletes it |
| `formations/<frm_id>/formation.json` | `0600` | The formation's [ownership marker](roster.md#member-directories): its project directory and its launcher. A formation directory without one is never removed | `mur run --roster`, once, before the first peer starts |

`mur run` uses a file in `compiled/` only when all of these hold, and otherwise compiles the
artifact again and replaces the file:

- `compiled/` is a real directory, not a symlink, and it and the file are yours and owner-only.
- The file matches the checksum stored beside it. `mur` checks this when it writes the file, and
  again whenever the file has been changed, replaced or had its permissions changed since.
- `~/.murmur` is outside the capsule's workdir. When it is inside, `mur run` neither reads nor
  writes `compiled/`, and every launch and pull compiles.

Each value of the [`MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES`](../concepts/registry.md#artifact-integrity)
ceiling keeps its own compiled artifacts, so the first launch after you change it compiles every
artifact again, unless `mur install` or `mur precompile` has run under the new value first.
[`mur deploy run`](cli.md#deploy-precompile) compiles on the target under the target's value, the
one the capsule runs under.

`mur run` uses an entry in `host_facts/` only when all of these hold, and otherwise works the
binary's facts out again, runs the interpreter and replaces the entry:

- `host_facts/` is a real directory, not a symlink, and it and the entry are yours and owner-only.
  A directory found wider than `0700` is narrowed and emptied first.
- The entry was written by the same `mur` version, with the same interpreter table.
- The binary, its directory, the directory above it, and every reported path, extension module and
  library the entry records are unchanged since the entry was written: same file, size, owner,
  mode and change time.
- `~/.murmur` is outside every tree the capsule's commands can write. When it is inside,
  `mur run` neither reads nor writes `host_facts/`.

`mur run` uses the file in `token_tables/` only when all of these hold. Otherwise it builds the
tables in its own process, counts with them for the rest of the launch, and writes the file for
the next launch to map unless another process is already writing it; `mur install` and
`mur precompile` always rewrite a file that does not pass:

- `token_tables/` is a real directory, not a symlink, and it is yours and owner-only.
- The file is a regular file, not a symlink, and it is yours and owner-only.
- The file's sha256 is the one built into this `mur`.

One process writes the file at a time, however many launches start together on a host without
it. The first creates `cl100k-<digest>.bin.lock`, which names its process; every other launch
writes nothing and counts with the tables it built in its own process. The launch that writes
the file waits for its write to finish when its session ends, for at most 10 seconds, so it exits
with the file in place and its lock removed. A launch that exits before its write finishes leaves
the lock behind. The next process that needs the file takes over a lock when either holds:

- The process the lock names has exited.
- The lock is older than 60 seconds, whatever its process.

`mur` creates `token_tables/` at `0700` when it is missing. It never narrows, widens or empties a
`token_tables/` that exists. A launch that cannot write there counts with the tables it built in
its own process, prints nothing, and records one
[`token_table_unwritten`](observability-schemas.md#token-table-unwritten) line in its trace.
`mur install` and `mur precompile` print their one-line message and keep their exit status. A
launch cannot write there when `token_tables/` is any of these:

- read-only for you, such as `0500`;
- wider than owner-only, such as `0750`;
- a symlink, not a directory, or not yours.

A write that fails, on a full disk for example, removes its staged file. A staged file
`.cl100k-<digest>.bin.<pid>.<nonce>.tmp` that a killed process left is removed by the next process
that writes the table, and by `mur install` and `mur precompile`, once either holds:

- The process `<pid>` names no longer runs.
- The file is more than an hour old.

Which capsules can write to `compiled/` and `host_facts/`, and so choose what a later launch or
pull loads or grants, is set out under [Containment class](containment.md#field-containment).

Every mode marked `0700` or `0600` is set again on each write, not only when the path is created,
except for `token_tables/`, which keeps the mode it has.
A `mur run` that writes under an existing `~/.murmur` removes its group and other permissions and
leaves its owner permissions as they are, so a home closed with `chmod 500` stays closed.

### `oauth:` section { #oauth }

OAuth credentials, by credential name. Each key is the `NAME` a manifest's
[`gateway.api_key: ${NAME}`](manifest.md#gateway-api-key) uses, and each value names the token
endpoint, the client and the scopes. A gateway whose `api_key` is `${NAME}` sends an access token
the runtime refreshes from the grant in `~/.murmur/oauth/NAME.json` — see
[How the gateway uses an entry](#oauth-gateway). Neither the capsule nor the agent sees either
token. [`mur auth`](cli.md#mur-auth) signs a credential in and writes that file.

```yaml
oauth:
  GOOGLE_CALENDAR_TOKEN:
    token_url: https://oauth2.googleapis.com/token
    client_id: 1234.apps.googleusercontent.com
    client_secret: ${GOOGLE_CLIENT_SECRET}
    scopes: [https://www.googleapis.com/auth/calendar.readonly]
    authorize_url: https://accounts.google.com/o/oauth2/v2/auth
    authorize_params:
      access_type: offline
      prompt: consent
```

| Key | Type | Required | Rule |
|---|---|---|---|
| `<NAME>` | map | — | The credential name: an uppercase letter, then uppercase letters, digits and underscores. The map holds the six keys below and no other |
| `token_url` | string | yes | The token endpoint: an `https` URL, or an `http` URL whose host is `localhost`, an address in `127.0.0.0/8` or `::1`. It has a host, and no user name or password, query (`?`), fragment (`#`), whitespace or control character |
| `client_id` | string | yes | Not empty or blank, with no control character. Quote an ID that YAML would read as a number |
| `client_secret` | string | no | Exactly `${NAME}`, a reference to a credential: `NAME` is uppercase letters, digits and underscores, starting with a letter or underscore |
| `scopes` | list of strings | no | One scope per item, each non-empty with no whitespace. Absent, `null` and `[]` are no scopes |
| `authorize_url` | string | no | The page [`mur auth login`](cli.md#mur-auth-login) sends the browser to, under the same rules as `token_url`. Required by `mur auth login` only |
| `authorize_params` | map of strings | no | Extra query parameters of `mur auth login`'s authorize request, added after its own. Each key is one or more lowercase letters and underscores, and none of `client_id`, `redirect_uri`, `response_type`, `scope`, `state`, `code_challenge`, `code_challenge_method`. Each value is a string with no control character: quote a value YAML would read as a number or a boolean. Google needs `access_type: offline`, and `prompt: consent` to send a refresh token on a second sign in |

`client_secret` never holds the secret. The secret itself is `credentials.NAME` in this file
([`credentials:` section](#credentials)) or the environment variable `NAME`, so every value
under `oauth:` can be shown without exposing one.

The section is read from `~/.murmur/config.yaml` only. A project file's `oauth:` is ignored, with
a warning naming that file.

| Command | With a malformed entry |
|---|---|
| `mur run`, `mur doctor`, `mur search` without `--index`, `mur beta list`, `mur auth` | Refused with [`E-CFG-007`](diagnostics.md#e-cfg-007), naming the file, the entry and the field, never a value. `mur auth configure NAME --force` replaces a malformed `oauth.NAME` |
| `mur config set`, `mur config get`, `mur beta enable`, `mur beta disable` | Run as usual. A command that rewrites the file keeps every entry |

[`mur auth configure`](cli.md#mur-auth-configure) writes a whole entry in one write, so no
command reading the file sees it half written:

```bash
mur auth configure GOOGLE_CALENDAR_TOKEN \
  --token-url https://oauth2.googleapis.com/token \
  --client-id 1234.apps.googleusercontent.com \
  --client-secret-ref GOOGLE_CLIENT_SECRET
```

`mur config set -g` writes one field of an entry at a time, and `mur config get -g` reads it back:

| Key | Value given to `mur config set -g` |
|---|---|
| `oauth.NAME.token_url`, `oauth.NAME.authorize_url` | The URL |
| `oauth.NAME.client_id` | The ID |
| `oauth.NAME.client_secret` | `'${NAME}'`, single-quoted so the shell passes it as written |
| `oauth.NAME.scopes` | The scopes, separated by commas |
| `oauth.NAME.authorize_params.<key>` | The parameter's value |

```bash
mur config set -g oauth.GOOGLE_CALENDAR_TOKEN.token_url https://oauth2.googleapis.com/token
mur config set -g oauth.GOOGLE_CALENDAR_TOKEN.client_id 1234.apps.googleusercontent.com
mur config set -g oauth.GOOGLE_CALENDAR_TOKEN.client_secret '${GOOGLE_CLIENT_SECRET}'
```

Each value is checked with the rule in the table above and refused with
[`E-CFG-006`](diagnostics.md#e-cfg-006), naming the key and never the value, and the file is left
as it was. An entry written one field at a time can be incomplete: `mur config set` names the
fields it still needs, and every command that reads the merged config refuses it with `E-CFG-007`
until it has `token_url` and `client_id`. Without `-g`, these keys are refused with `E-CFG-002`.
`oauth`, `oauth.NAME` and any other key under `oauth` are refused with `E-CFG-002` and a hint to
edit `~/.murmur/config.yaml`.

An older `mur` reads a file holding `oauth:` without complaint and ignores the section, and its
`mur config set`, `mur beta enable` and `mur beta disable` rewrite the file without it.
`/etc/murmur/config.yaml` holds `registry.scopes.allow` only, so `oauth:` there is refused with
[`E-CFG-003`](diagnostics.md#e-cfg-003).

#### How the gateway uses an entry { #oauth-gateway }

| Situation | What a keyed request carries |
|---|---|
| `control.secrets` lists `NAME` | The controller's injected value. The `oauth:` entry is not read |
| `oauth.NAME` exists | An access token from the [state file](#oauth-state-file), refreshed first when the rules below call for it |
| No `oauth.NAME` | `credentials.NAME`, then the environment — see [Where `${NAME}` is read from](#credentials-precedence) |

Every keyed request reads the state file. When to refresh:

| State file holds | Before the request |
|---|---|
| An `access_token` whose `expires_at` is more than 60 seconds away, or with no `expires_at` | Nothing: the token is sent as it is |
| No `access_token`, an empty one, or one that expires within 60 seconds | One refresh; the new token is sent |

An upstream that answers `401` gets one refresh, then one resend of the same request with the new
token. A `401` to the resend is a rejection, as for a [rotated key](#credentials-rotation).

A refresh is a form `POST` to `token_url`:

| Part | Value |
|---|---|
| Headers | `content-type: application/x-www-form-urlencoded`, `accept: application/json` |
| Body | `grant_type=refresh_token`, `refresh_token`, `client_id`, and `client_secret` when the entry names one. No scope is sent |
| `client_secret` | Read when the refresh is made: `credentials.NAME` in this file, then the environment variable `NAME` |
| Deadlines | 10 seconds to connect, 30 seconds for the whole request |
| Response | At most 64 KiB is read. A redirect is not followed. A `2xx` must carry `access_token`; `expires_in` sets `expires_at`, and a `refresh_token` different from the one sent replaces it |

What a refresh's outcome does:

| Outcome | Effect |
|---|---|
| A new access token | The state file is rewritten, with a new refresh token when the endpoint sent one, before the token is used |
| `400` or `401` with `error: invalid_grant` | The state file is marked `needs_sign_in` and loses its `access_token`. Every keyed request fails with [`E-RUN-069`](diagnostics.md#e-run-069) until the file is replaced, and nothing is sent upstream |
| Any other failure | An access token that has not expired keeps being sent. Without one, keyed requests fail with `E-RUN-069`. The next refresh waits 5 seconds, doubling after each further failure up to 300 seconds, unless the state file's `refresh_token` changes |

Capsules of one `mur` process share each refresh. Separate `mur` processes take turns through
`~/.murmur/oauth/NAME.lock`, and a process that waited uses the token the other wrote.

A keyed request fails with `E-RUN-069`, sending nothing, when the state file is any of these:

- missing, a symlink, or readable or writable by group or others;
- not a JSON object, or without a non-empty `refresh_token`;
- marked `needs_sign_in: true`;
- in an `oauth/` directory that a capsule's working or records directory contains.

A missing state file never refuses the launch. Refreshes, refresh-token rotations, failures and
refusals are recorded as [`gateway_credential`](observability-schemas.md#gateway-credential) and
[`inference_credential`](observability-schemas.md#inference-credential) events with
`source: "oauth"`, never with a token.

#### State file { #oauth-state-file }

`~/.murmur/oauth/<NAME>.json`, mode `0600`, in `~/.murmur/oauth/` at `0700`.
[`mur auth login`](cli.md#mur-auth-login) and [`mur auth import`](cli.md#mur-auth-import) write
it, [`mur auth status`](cli.md#mur-auth-status) reads it and [`mur auth logout`](cli.md#mur-auth-logout)
deletes it, each holding `~/.murmur/oauth/<NAME>.lock` as the runtime's refresh does. A wider
`oauth/` directory is set to `0700` by the next `mur run` or `mur auth` that writes in it, and its
files are kept.

```json
{
  "refresh_token": "<refresh token>",
  "access_token": "<access token>",
  "expires_at": 1765560000,
  "refreshed_at": 1765556400
}
```

| Key | Type | Required | Meaning |
|---|---|---:|---|
| `refresh_token` | string | yes | The grant the runtime refreshes with. Must not be empty |
| `access_token` | string | no | The last token minted. Absent or empty: refreshed before the first request |
| `expires_at` | integer | no | When `access_token` expires, in Unix seconds. Absent: the token is used until an upstream answers `401` |
| `refreshed_at` | integer | no | When the runtime last refreshed, in Unix seconds |
| `needs_sign_in` | boolean | no | `true` after `invalid_grant`. The file then counts as not signed in until it is replaced |
| `scopes` | list of strings | no | The scopes granted at sign in, written by `mur auth login` and shown by `mur auth status` |

Every other key is kept when the runtime rewrites the file. Each rewrite is written beside the
file and renamed over it. Every token read from or written to the file is replaced by `[redacted]`
in what `mur` prints and what a session records — see [Credential Masking](credential-masking.md#known-values).

### `registry:` section

| Key | Description |
|---|---|
| `index_url` | The listing `mur search` fetches. Default: `https://map.murmur.nexus/facts.json`. See [Artifact index and custom registry URL](#artifact-index-and-custom-registry-url) |
| `sources` | The source of each third-party scope, one entry per scope. Default: none, so each scope is served by its owner's `murmur-artifacts` repository. See [Sources and scopes](installing-artifacts.md#sources-and-scopes) |
| `scopes.allow` | The scopes `mur` may fetch artifacts from. Default: `[murmur]`. See [Allowed scopes](#allowed-scopes) |

```yaml
registry:
  sources:
    - repo: ana/artifacts
      token: ${GITHUB_TOKEN}
```

Each `sources` entry has these keys:

| Key | Required | Notes |
|---|---:|---|
| `repo` | yes | The GitHub repository, `<owner>/<repo>`. It serves the scope `<owner>`, lowercased. An owner that names a [reserved scope](../concepts/registry.md#reserved-scopes) is refused |
| `token` | no | A GitHub token sent with the source's requests: `${VAR}`, `VAR`, or the literal token — see [Authentication](installing-artifacts.md#authentication). Default: `GITHUB_TOKEN` |

An entry for `murmur-nexus/murmur-artifacts` only sets the token of the built-in `murmur` source.
Two entries for one scope in one file, a `name`, `type` or `url` key on an entry, and a `default`
key under `registry:` are refused with [`E-CFG-003`](diagnostics.md#e-cfg-003).

#### Allowed scopes { #allowed-scopes }

`registry.scopes.allow` lists the scopes `mur` may fetch artifacts from. Nothing is fetched from a
scope it does not allow, and the request is refused with
[`E-REG-018`](diagnostics.md#e-reg-018) before any network request.

```yaml
registry:
  scopes:
    allow: [murmur, acme]
  sources:
    - repo: acme/internal-artifacts
```

| Value | Allows |
|---|---|
| Absent from every file | `murmur` only |
| A list of scopes, such as `[murmur, acme]` | Those scopes |
| `[]` | No scope |
| `['*']` | Every scope |

- Each entry is a scope or `*`. An entry that is no scope name, or that is `local`, is refused with
  [`E-CFG-003`](diagnostics.md#e-cfg-003), naming the file and the entry. A `local/` artifact is
  installed from a file and never fetched, so it is always usable.
- A `registry.sources` entry says where a scope's artifacts come from and does not allow the
  scope: list it in `scopes.allow` as well.
- `mur config set -g registry.scopes.allow murmur,acme` writes the list. `'*'` allows every scope,
  and an empty value allows none.
- [`mur config scopes`](cli.md#mur-config-scopes) prints the scopes allowed and what each file
  sets.

Each file that sets the key narrows the files above it:

| File | Sets |
|---|---|
| `/etc/murmur/config.yaml` | The ceiling for every user of the host. It may hold only `registry.scopes.allow`; any other key is refused with [`E-CFG-003`](diagnostics.md#e-cfg-003). When this file sets the list and `~/.murmur/config.yaml` does not, its list applies as written. A file there that cannot be read fails the command |
| `~/.murmur/config.yaml` | The user's list. When neither this file nor the system file sets it, only `murmur` is allowed |
| `<cwd>/.murmur/config.yaml` | A narrower list for one project. An entry the files above do not allow has no effect, and a warning names it |

Where the list is checked:

| Command | A scope outside the list |
|---|---|
| `mur install <scope>/<name>`, `mur install <scope>/<name>@<version>` | Refused when the version is fetched. A version the global store holds installs without a source |
| `mur install` with no argument | Refused before anything is fetched, for each artifact `murmur.yaml` declares that no store holds |
| `mur install github:<owner>/<repo>@<tag>` | Checked against the scope `<owner>` names |
| A runtime pull with [`capabilities.install.from: [stores, sources]`](manifest.md#field-install) | The pull is refused with a tool error. The capsule's install entries cannot widen the list |
| `mur new` | Refused when `murmur` is not allowed, since the artifacts it writes come from that scope |
| `mur deploy` | The list of `/etc/murmur/config.yaml` and `~/.murmur/config.yaml` applies |
| `mur search` | Listed, with a line under the table naming each scope `mur install` refuses |
| `mur doctor` | A declared artifact of that scope already in a store is reported with [`W-REG-007`](diagnostics.md#w-reg-007). `mur run` still launches it |

### `beta:` section

The beta features opted into with `mur beta enable` / `mur beta disable`. Those commands read and
write the global file only. [`mur config set`](cli.md#mur-config-set-key-value) refuses
`beta.enabled` with `E-CFG-002` and a hint to edit the file, so a project-level entry is added by
editing `<cwd>/.murmur/config.yaml` by hand.

```yaml
beta:
  enabled:
    - mur-new
    - mur-topology
```

| Key | Type | Description |
|---|---|---|
| `enabled` | array of strings | Feature names opted into: `mur-new`, `mur-topology`. An absent `beta:` section is equivalent to `enabled: []` |

A name saved here has no effect in a `mur` that does not include the feature. `mur-deploy`, if
saved, loads without error and is ignored: [`mur deploy`](cli.md#mur-deploy-run) and
[`mur destroy`](cli.md#mur-destroy) are in every build. `mur beta disable mur-deploy` removes it.
[`mur beta`](cli.md#mur-beta) says which builds include them, and
[`mur beta list`](cli.md#mur-beta-list) shows which ones yours does.

### `host_paths:` section { #host-paths }

Host folders every contained capsule on this host may reach: each entry is one host directory and
an access. Read from `~/.murmur/config.yaml` only. What a `scoped` and a `sealed` capsule get from
an entry, and every entry `mur run` refuses, is in
[Host paths](containment.md#host-paths); what a WASM tool gets is in
[Extra roots](containment.md#wasm-extra-roots).

```yaml
host_paths:
  - path: ~/.cargo
    access: read-write
  - path: ~/.config/gh
    access: read
```

| Key | Type | Required | Description |
|---|---|---|---|
| `path` | string | yes | An absolute path, or `~` / `~/…`, expanded against the `HOME` `mur` runs with. Write `~` alone quoted, `"~"`: unquoted it is YAML's null. `~user` and `$VAR` are not expanded, so such a path is relative and refused. Must name an existing directory |
| `access` | string | yes | `read` or `read-write`. No default |

[`mur config set`](cli.md#mur-config-set-key-value) refuses this key with `E-CFG-002` and a
hint to edit `~/.murmur/config.yaml`. A malformed entry is refused with
[`E-CFG-004`](diagnostics.md#e-cfg-004), naming its index and its path as written, by `mur run` and
`mur run --explain-scope`; `mur doctor` reports it as a warning.

### `cgroup:` section { #cgroup }

Where a launch's cgroups go when it would otherwise ask the systemd user manager for a scope of
its own. Read from `~/.murmur/config.yaml` only; off when unset.

```yaml
cgroup:
  user_scope: capsules.service
```

| Key | Type | Required | Description |
|---|---|---|---|
| `user_scope` | string | no | A persistent delegated user unit, `<name>.service` or `<name>.scope`, installed once. A launch that would ask the systemd user manager for a scope of its own is attached to the unit's `launches` leaf instead and builds its cgroups under the unit. The unit is used only when every check in [Persistent user scope](resource-limits.md#persistent-user-scope) passes; otherwise the launch prints one warning line and asks for a scope of its own, as without the key. No default |

A project file's `cgroup.user_scope` is ignored, with one line on stderr naming that file.
[`mur config set`](cli.md#mur-config-set-key-value) refuses this key with `E-CFG-002` and a hint to
edit `~/.murmur/config.yaml`.
`mur doctor` prints the commands that install and remove the named unit.

### `spend:` section { #spend }

A machine-wide ceiling on inference spend, counted in tokens per UTC day.

```yaml
spend:
  machine_tokens_per_day: 5000000
```

| Key | Type | Required | Description |
|---|---|---|---|
| `machine_tokens_per_day` | integer | no | Most tokens every run on this `~/.murmur` may spend per UTC day. No default: absent sets no machine ceiling. `0` is refused with `E-IO-003` when the config is loaded |

[`mur config set`](cli.md#mur-config-set-key-value) writes the key and
[`mur config get`](cli.md#mur-config-get) reads it back:

```bash
mur config set -g spend.machine_tokens_per_day 5000000
# Set spend.machine_tokens_per_day in ~/.murmur/config.yaml

mur config get -g spend.machine_tokens_per_day
# 5000000
```

A value that is not a positive whole number, `0` included, is refused with
[`E-CFG-006`](diagnostics.md#e-cfg-006) and nothing is written.

It charges every agent turn and every hook's `run-inference` call what
[`inference.max_session_tokens`](manifest.md#inference-max-session-tokens)
charges it: under `transport: http`, the provider's request and completion when the call reported
both, and the runtime's own counts otherwise. Under `transport: http`, before each call a run adds the day's
total, its own calls still in flight and the call's input plus its most output; a call that would
cross the ceiling is refused before it is sent. With this ceiling or
`inference.max_session_tokens` in effect, each agent turn's request is measured before it is sent;
with neither, it is measured alongside the call. Either way the trace and the meter carry the same
numbers. Under [`transport: process`](manifest.md#transport-process)
there is nothing to admit: each turn is charged the counts the harness reported once it closes, and
a turn that reaches the ceiling stops the run. Either way the stop carries `limit: "machine"` on its
[`spend_ceiling_reached`](observability-schemas.md#spend-ceiling-reached) line. A machine refusal
does not latch: the next call is checked again, and the total starts from zero at 00:00 UTC.

**The ceiling is approximate.** Each run appends a call to the shared ledger when the call settles,
and checks the ledger before its next call. A call that is admitted and not yet settled is
invisible to every other run. The machine total can therefore exceed
`spend.machine_tokens_per_day` by at most the tokens of the calls in flight on the machine
(admitted and not yet settled) when the last call was admitted, however much output each asked for.
A `transport: process` run adds one more turn's worth: its spend is known only once the turn is
over, so the turn that crosses the ceiling has already been paid for when the run stops.

Calls that can be in flight at the same time:

- one agent turn per running session
- one agent turn per [delegated child](roost-api.md#the-delegation-tool), since each child is a
  session of its own and keeps running after `delegate-task` returns, until it finishes or the
  task that delegated to it [ends it](roost-api.md#how-the-outcome-arrives)
- one `run-inference` call per [`execution_mode: async`](manifest.md#hook-contract-fields) hook,
  which runs alongside the agent turn

The bound holds only while the ledger can be read and appended to. A run that cannot append to it
prints a warning, and those calls are not counted.

| Covered | Not covered |
|---|---|
| Runs whose `HOME` shares this `~/.murmur` — in practice, one user account | Other user accounts on the same host |
| Sessions started by `mur run`, including delegated children, with the ceiling in effect | Sessions started by `mur eval run` or `mur new`, and any run launched without the ceiling in effect: they write no ledger lines and are not counted |
| `transport: http` capsules | `transport: process` capsules, whose CLI reaches its provider with its own credentials — see [`W-SEC-026`](diagnostics.md#w-sec-026) |
| A `~/.murmur` on a local filesystem | A `~/.murmur` on NFS, where the atomicity of appends the ledger relies on does not hold |

Each run enforces its own effective config's value against the shared total, so two runs launched
from projects with different ceilings each stop at their own.

**The ledger** is one file per UTC day:

| Property | Value |
|---|---|
| Path | `~/.murmur/spend/<YYYY-MM-DD>.jsonl` |
| Modes | Directory `0700`, file `0600` |
| Line | `{"ts":<unix ms>,"session_id":"ses_…","input_tokens":<n>,"output_tokens":<n>}` |
| When written | Once per settled call. A call cancelled, refused at dispatch or failed is written with its `input_tokens` and `output_tokens: 0`, unless the failed call's provider reported both counts |

What each line's two numbers are, by the call's [`inference`](observability-schemas.md#session-trace-tracejsonl) line:

| The `inference` line | `input_tokens` on the ledger | `output_tokens` on the ledger |
|---|---|---|
| `transport: http`, carries both `input_tokens_actual` and `output_tokens_actual` | `input_tokens_actual + cached_tokens + cache_write_tokens`, an absent cache member counted as `0` | `output_tokens_actual` |
| Any other line | Its `input_tokens` | Its `output_tokens`, or `0` for a call cancelled, refused at dispatch or failed |
| Retention | A run that opens the ledger removes `<YYYY-MM-DD>.jsonl` files dated more than 30 days before today. Other names are left alone |

A run that cannot create or open the ledger refuses to start with
[`E-RUN-026`](diagnostics.md#e-run-026).

### Where the effective config is used

| Consumer | Reads |
|---|---|
| Beta gating — which beta subcommands `mur --help` lists, and `mur beta list`'s enabled column | `beta.enabled` |
| `mur install` — the source of each scope | `registry.sources`, each file checked on its own |
| `mur search` | `registry.index_url` |
| `mur run`, `mur doctor` — the containment floor, and the global file's `unconfined` stance | `containment` |
| `mur run` — the key for each `gateway.api_key: ${NAME}`, re-read while the capsule runs; `mur doctor` — whether to warn with `W-SEC-027` | `credentials`, from the global file only |
| `mur run` — the machine spend ceiling; `mur run` and `mur doctor` — [`W-SEC-026`](diagnostics.md#w-sec-026) | `spend.machine_tokens_per_day` |
| `mur run`, `mur run --explain-scope`, `mur doctor` — the host folders a contained capsule reaches | `host_paths`, from the global file only |

`mur new` and `mur deploy` read `~/.murmur/config.yaml` only; a project-level file does not
affect them. `mur deploy` builds each scope's source from that file's `registry.sources`.

---

## Artifact index and custom registry URL

`mur search` fetches an [artifact index](artifact-index.md). The default is
[MAP's index](artifact-index.md#map), the public listing of Murmur artifacts, which lists every
artifact MAP has found:

```text
https://map.murmur.nexus/facts.json
```

To point `mur search` at a different index — a private org index, say — set
`registry.index_url` in `~/.murmur/config.yaml`, or in `<cwd>/.murmur/config.yaml` to scope it to
one project:

```yaml
registry:
  index_url: https://my-org.example.com/artifacts-index.json
```

`registry.index_url` applies to every `mur search` invocation that does not pass `--index`.

The index must be schema 1, such as a source's `artifacts-index.json`; `mur search` refuses any
other with [`E-IDX-002`](diagnostics.md#e-idx-002).

---

## Resolution order { #resolution-order }

`mur` reads artifacts from the stores on disk and the [source of each scope](installing-artifacts.md#sources-and-scopes). A
`murmur.yaml` does not choose between them: a top-level `registry:` key in one is refused with
[`E-MAN-003`](diagnostics.md#e-man-003).

| Command | Resolves from, in order |
|---|---|
| `mur install <scope>/<name>@<version>` | 1. The global store `~/.murmur/artifacts/`<br>2. The source of `<scope>`, through its [index](installing-artifacts.md#index-resolution). A `local/` artifact is never asked of a source |
| `mur install` (no argument) | 1. The project store<br>2. The global store<br>3. The source of the scope, by the [download location](workdir.md#lock-download) the `murmur.lock` entry records, else through its index — for each artifact `murmur.yaml` declares |
| `mur install <scope>/<name>` | The source of `<scope>`: the newest version that [fits this `mur`](installing-artifacts.md#version-selection) |
| `mur install github:<owner>/<repo>@<tag>` | That repository's release |
| `mur install <path>` | The file, installed as `local/<name>` |
| `mur publish` | Writes into the global store, as `local/<name>` |
| `mur run`, `mur doctor`, `mur eval` | 1. The project store `<project root>/.murmur/artifacts/`<br>2. The global store. Never a source |

A scope has one source, so no other source is asked when it does not list an artifact: a
`<scope>/<name>@<version>` that neither the global store nor the scope's source has fails with
[`E-REG-001`](diagnostics.md#e-reg-001), as does a scope whose `<scope>/murmur-artifacts`
repository does not exist.

