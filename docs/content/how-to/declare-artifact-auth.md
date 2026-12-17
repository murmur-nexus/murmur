# How to declare how an artifact authenticates

An artifact that calls an upstream service with a credential has to tell the people who install it
which credential to supply. The `auth:` block in the artifact's own `murmur.yaml` says it: whether
the artifact needs a credential, which kind, and the name of the variable that holds it. `mur build`
checks the block and packs it into the `.mur.zip`, where a person or an agent can read what to
supply. The runtime never reads the block: the key reaches the upstream through the operator's
`gateway:` entry and your `upstream_auth:` block.

??? definition "What is the credential gateway?"
    The **credential gateway** is the part of `mur run` that holds an artifact's key and attaches it
    to each request the artifact sends to its upstream, so the artifact never receives the key. The
    operator binds the upstream and the key in the capsule's artifact entry; the artifact's
    `upstream_auth:` block names the header the key goes in.

    Read more in [Credential gateway](../reference/manifest.md#artifact-gateway).

The relevant manifest options are:

| Option | Controls |
|---|---|
| [auth.requirement](../reference/manifest.md#artifact-auth) | Whether the artifact needs a credential |
| [auth.methods](../reference/manifest.md#artifact-auth) | Each way to present it: its kind, its variable's name, its upstream |
| [upstream_auth](../reference/manifest.md#upstream-auth) | The header the credential gateway attaches the key in |
| [gateway](../reference/manifest.md#artifact-gateway) | The upstream and the key an operator binds to the artifact's entry |
| [control.secrets](../reference/manifest.md#field-control) | Credential names a controller supplies while the capsule runs |

---

## Step 1 — choose the requirement and the method

Every artifact you publish gets an `auth:` block, the ones that need no credential included. An
artifact without the block has declared nothing, and a reader cannot tell whether it needs a key.

Pick the requirement:

| `requirement` | Write it when the artifact |
|---|---|
| `required` | Does not work without a credential |
| `optional` | Works without one and does more with one |
| `none` | Needs no credential. The block then has no `methods` key |

`optional` is advice to the people who install the artifact. A capsule still refuses to launch
when the key is found nowhere, unless the operator writes
[`required: false`](../reference/manifest.md#gateway-required) in their own `gateway:` entry. Say in
your artifact's description what it does without the key, so they can decide.

Under `required` and `optional`, list one or more methods. Any one of them satisfies the
requirement. Pick each method's kind:

| `kind` | The credential | Needs `upstream_auth:` |
|---|---|---|
| `api_key` | A static key the credential gateway attaches | Yes |
| `oauth2` | An OAuth 2.0 access token the credential gateway attaches | Yes |
| `env_token` | A token the artifact reads from its own environment | No |

`credential` is the name of the variable that holds the credential, in upper case, never the
credential itself. Every field and its rules are in the [`auth:` block](../reference/manifest.md#artifact-auth)
reference.

## Step 2 — declare an API key

`murmur/tool-tavily` searches the web with Tavily, which takes an API key as a bearer token. Its
`murmur.yaml` already has the `upstream_auth:` block that names the header. Add an `auth:` block
naming the key's variable and the upstream it is for. The tool's `murmur.yaml`, without its
`version:`, `description:` and `input_schema:`:

```yaml
name: tool-tavily
runtime: tool
implementation: wasm
upstream_auth:
  header: Authorization
  value: "Bearer {key}"
auth:
  requirement: required
  methods:
    - kind: api_key
      credential: TAVILY_API_KEY
      endpoint: https://api.tavily.com
requires_files:
  - tool_tavily.wasm
```

## Step 3 — declare that no credential is needed

A tool that calls no upstream with a key, such as one that counts words in a file, declares
`requirement: none` and nothing else. Create its `murmur.yaml`:

```yaml
name: tool-word-count
version: "0.1.0"
runtime: tool
requires_files:
  - tool.wasm
auth:
  requirement: none
```

The same block, beside an `upstream_auth:` block, declares an upstream that takes no key, such as a
search server on the operator's own machine. Its operator binds a `gateway:` with `keyless: true`,
and the credential gateway removes the header `upstream_auth:` names and attaches none:

```yaml
name: tool-local-search
version: "0.1.0"
runtime: tool
requires_files:
  - tool.wasm
upstream_auth:
  header: Authorization
  value: "Bearer {key}"
auth:
  requirement: none
```

## Step 4 — declare an OAuth token a controller supplies

A calendar tool calls the Google Calendar API with an OAuth 2.0 access token. The token expires, so
whoever launches the capsule obtains it and hands it over while the capsule runs. Create the tool's
`murmur.yaml` with `supplied_by: controller`:

```yaml
name: tool-calendar
version: "0.1.0"
runtime: tool
requires_files:
  - tool.wasm
upstream_auth:
  header: Authorization
  value: "Bearer {key}"
auth:
  requirement: required
  methods:
    - kind: oauth2
      credential: GOOGLE_CALENDAR_TOKEN
      endpoint: https://www.googleapis.com
      scopes: [https://www.googleapis.com/auth/calendar.readonly]
      expires: true
      supplied_by: controller
```

`scopes` lists what the token must grant. `expires: true` tells the operator the token has to be
replaced while the capsule runs.

## Step 5 — declare an OAuth token Murmur keeps fresh

With `supplied_by: gateway`, the operator signs in once with `mur auth login` and the credential
gateway refreshes the token itself, so nobody hands it over while the capsule runs. Declare where
the provider's sign in happens, so `mur auth login` can write the operator's `oauth:` entry from
your block:

```yaml
auth:
  requirement: required
  methods:
    - kind: oauth2
      credential: GOOGLE_CALENDAR_TOKEN
      endpoint: https://www.googleapis.com
      scopes: [https://www.googleapis.com/auth/calendar.readonly]
      supplied_by: gateway
      authorize_url: https://accounts.google.com/o/oauth2/v2/auth
      token_url: https://oauth2.googleapis.com/token
      authorize_params:
        access_type: offline
        prompt: consent
```

The manifest needs an `upstream_auth:` block, as in Step 4.

| Field | Holds |
|---|---|
| `authorize_url` | The provider's sign-in page. Required with `supplied_by: gateway` |
| `token_url` | The provider's token endpoint. Required with `supplied_by: gateway` |
| `authorize_params` | Extra parameters of the sign-in request. Optional. Google sends a refresh token only with `access_type: offline`, and again on a second sign in only with `prompt: consent` |

Both URLs are `https://`, with no loopback exception. The three fields are refused on any other
method, `supplied_by: controller` included. `scopes` must hold no space for `mur auth login` to
adopt the declaration, since an `oauth:` entry's scopes hold none.

## Step 6 — build and check

Build the artifact into a `release/` directory. `--output` takes a directory only when it exists:

```bash
mkdir -p release
mur build ./tool-calendar --output release/
```

A correct block adds nothing to the output: `mur build` prints its one `Built artifact:` line and
writes `release/tool-calendar-0.1.0.mur.zip`. It checks the block, and the block's pairing with
`upstream_auth:`:

| Code | When | Fix |
|---|---|---|
| [W-BLD-004](../reference/diagnostics.md#w-bld-004) | `upstream_auth:` and no `auth:` block. The build completes | Add the `auth:` block, or `auth: { requirement: none }` for an upstream that takes no key |
| [E-BLD-011](../reference/diagnostics.md#e-bld-011) | An `api_key` or `oauth2` method under `required` or `optional`, and no `upstream_auth:` block. Nothing is written | Add the `upstream_auth:` block, or declare a token the artifact reads itself as `kind: env_token` |
| [E-BLD-010](../reference/diagnostics.md#e-bld-010) | The block is malformed. The message names the field. Nothing is written | Correct the named field |
| [E-BLD-010](../reference/diagnostics.md#e-bld-010) | `supplied_by: gateway` without `authorize_url` or `token_url`, or one that is not `https://`. Nothing is written | Write both URLs in full as `https://` |

`tool-tavily` built without its `auth:` block writes the `.mur.zip` and warns on standard error:

```text
warning[W-BLD-004]: the artifact takes a key through 'upstream_auth:' and declares no 'auth:' block, so a registry shows nothing about the credential it needs
  → add an 'auth:' block naming the requirement, the method's kind and the credential's variable name, or 'auth: { requirement: none }' for a keyless upstream
  → https://docs.murmur.nexus/reference/diagnostics/#w-bld-004
```

## Step 7 — tell the operator what to write

The operator of a capsule that uses your artifact binds the credential in the capsule's
`murmur.yaml`, not in yours. What they write for each case:

| Your `auth:` | The operator's artifact entry | What the operator does besides |
|---|---|---|
| `api_key` | `gateway:` with the upstream and `api_key: ${TAVILY_API_KEY}` | Stores the key with `mur config set -g` |
| `requirement: none`, no `upstream_auth:` | No `gateway:` | Nothing |
| `requirement: none`, with `upstream_auth:` | `gateway:` with the upstream and `keyless: true` | Nothing |
| `oauth2`, `supplied_by: controller` | `gateway:` with the upstream and `api_key: ${GOOGLE_CALENDAR_TOKEN}`, and the name in `control.secrets` | Supplies the token with `mur control secret` while the capsule runs |
| `oauth2`, `supplied_by: gateway` | `gateway:` with the upstream and `api_key: ${GOOGLE_CALENDAR_TOKEN}` | Registers an app with the provider and signs in once with `mur auth login GOOGLE_CALENDAR_TOKEN --artifact <scope>/<name> --client-id <client id>` |

When the operator installs your artifact, `mur install` reads your `auth:` block from the packed
`murmur.yaml` and prints, after everything else, the credential it names and how to provide it:

```text
murmur/tool-tavily@{{ v.murmur_tool_tavily }} needs a credential (required)
  API key  TAVILY_API_KEY  for https://api.tavily.com
  Set it:  mur config set -g credentials.TAVILY_API_KEY <key>
```

An `oauth2` method with `supplied_by: controller`, or an `env_token` method, names the credential
and gives no command; `requirement: none` prints nothing. An `oauth2` method with
`supplied_by: gateway` prints the sign-in command:

```text
ana/tool-calendar@0.1.0 needs a credential (required)
  OAuth token  GOOGLE_CALENDAR_TOKEN  for https://www.googleapis.com
  Sign in:  mur auth login GOOGLE_CALENDAR_TOKEN --artifact ana/tool-calendar --client-id <client id>
  The client id comes from registering an app with the provider at accounts.google.com
```

The operator registers an app with the provider and runs the command with the client id it gives.
`mur auth login` writes `oauth.GOOGLE_CALENDAR_TOKEN` into their `~/.murmur/config.yaml` from your
block, unless they already have one, and signs in; the runtime reads the credential from their
config alone. Your block holds no client secret: an operator whose provider requires one adds it
to the entry and signs in again, as
[How to sign in to an OAuth credential](sign-in-to-an-oauth-credential.md#step-2-describe-the-credential-in-the-config)
shows.
[`mur install`](../reference/cli.md#mur-install) lists what is printed for each case.

For the API key, the operator's entry for `murmur/tool-tavily`:

```yaml
artifacts:
  - name: murmur/tool-tavily
    version: "{{ v.murmur_tool_tavily }}"
    runtime: tool
    gateway:
      endpoint: https://api.tavily.com
      api_key: ${TAVILY_API_KEY}
```

They store the key once on each machine that runs the capsule:

```bash
mur config set -g credentials.TAVILY_API_KEY <key>
```

For an `optional` artifact, an operator who wants the capsule to run on machines without the key
adds `required: false` under `gateway:`. Where the key is found nowhere, `mur run` warns
[`W-RUN-024`](../reference/diagnostics.md#w-run-024) and launches, and the artifact's requests to
its upstream fail with [`E-RUN-069`](../reference/diagnostics.md#e-run-069).

For the OAuth token, the operator lists the name in `control.secrets`. A name listed there is never
read from the config or the environment, and `control:` needs an `inference:` block, so the capsule
is an agent capsule:

```yaml
name: calendar-agent
version: "0.1.0"

network:
  internal_port: 52222

artifacts:
  - name: murmur/driver-anthropic
    version: "{{ v.murmur_driver_anthropic }}"
    runtime: driver
    gateway:
      endpoint: https://api.anthropic.com
      api_key: ${ANTHROPIC_API_KEY}
  - name: ana/tool-calendar
    version: "0.1.0"
    runtime: tool
    gateway:
      endpoint: https://www.googleapis.com
      api_key: ${GOOGLE_CALENDAR_TOKEN}

inference:
  transport: http
  model: {{ v.model_anthropic }}
  driver:
    artifact: murmur/driver-anthropic

control:
  secrets: [GOOGLE_CALENDAR_TOKEN]
```

Once the capsule runs, the controller supplies the token on standard input:

```bash
printf '%s\n' "$GOOGLE_CALENDAR_TOKEN_VALUE" | mur control secret GOOGLE_CALENDAR_TOKEN
```

```text
secret: GOOGLE_CALENDAR_TOKEN
set:    yes (new)
```

Until it does, the tool's requests to its upstream are refused inside the runtime and nothing is
sent. When the token expires, the controller runs the same command with a new one. See
[Controllable secrets](../reference/control-surface.md#secrets) and
[`mur control`](../reference/cli.md#mur-control).

## Step 8 — know what MAP's facts.json holds

MAP, the Murmur Artifact Proxy, publishes one index of the public artifact sources at
`https://map.murmur.nexus/facts.json`. An artifact's entry has an `auth` field holding the block
you declare, copied as written; MAP leaves out a block that fails its check. The field's value for
each block:

| Your `murmur.yaml` | `auth` in `facts.json` |
|---|---|
| The `api_key` block | `{"requirement": "required", "methods": [{"kind": "api_key", "credential": "TAVILY_API_KEY", "endpoint": "https://api.tavily.com"}]}` |
| `requirement: none` | `{"requirement": "none"}`, with no `methods` |
| The `oauth2` block | The `oauth2` method with its `credential`, `endpoint`, `scopes`, `expires` and `supplied_by: "controller"` |
| The `supplied_by: gateway` block | The `oauth2` method with `supplied_by: "gateway"`, `authorize_url`, `token_url` and `authorize_params` |
| No `auth:` block | No `auth` field. A reader learns nothing about the credential |

`mur search` shows the requirement in its `AUTH` column: `required`, `optional`, `none`, or `—`
when the entry has no `auth`. It never shows the credential name or the methods. The index
`mur index` writes does not carry `auth`; see [MAP's index](../reference/artifact-index.md#map)
and [`mur search`](../reference/cli.md#mur-search).

## Summary

| Case | `auth:` | Beside it | The operator |
|---|---|---|---|
| API key | `requirement: required`, `kind: api_key`, `credential: <NAME>` | `upstream_auth:` | Binds `gateway:` with `api_key: ${<NAME>}` and runs `mur config set -g credentials.<NAME> <key>` |
| No credential | `requirement: none` | Nothing, or `upstream_auth:` for a keyless upstream | Binds no `gateway:`, or one with `keyless: true` |
| OAuth token from a controller | `requirement: required`, `kind: oauth2`, `supplied_by: controller` | `upstream_auth:` | Binds `gateway:` with `api_key: ${<NAME>}`, lists the name in `control.secrets`, and supplies it with `mur control secret <NAME>` |
| OAuth token Murmur keeps fresh | `requirement: required`, `kind: oauth2`, `supplied_by: gateway`, `authorize_url`, `token_url` | `upstream_auth:` | Binds `gateway:` with `api_key: ${<NAME>}` and runs `mur auth login <NAME> --artifact <scope>/<name> --client-id <client id>` |

Before you release, check that `mur build` prints no `W-BLD-004` and that each `auth:` block names
every credential the artifact takes, as Step 1 of
[Publish your own artifact source](publish-artifact-source.md) asks.
