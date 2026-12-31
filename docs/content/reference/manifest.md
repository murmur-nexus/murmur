# Manifest Schema

`murmur.yaml` serves two roles, each with its own set of fields. An artifact's own manifest
declares its identity and what `mur build` packages. A capsule's manifest declares what `mur run`
launches: the artifacts it installs, the capabilities it grants, and how it reaches a model.

---

## Artifact manifest { #artifact-manifest }

The manifest that ships inside a `.mur.zip`, read by `mur build` and `mur publish`.

| Field | Type | Required | Notes |
|---|---|---:|---|
| `name` | string | yes | The artifact's bare name, without a scope. Lowercase letters, digits and inner hyphens (`[a-z0-9-]`, no leading or trailing `-`), non-empty, at most 100 characters. Anything else, a `/` included, fails the build with [`E-BLD-001`](diagnostics.md#e-bld-001). The artifact installs as `<scope>/<name>` — see [Artifact names](../concepts/registry.md#artifact-names). |
| `version` | string | yes | `latest`, `stable` and `edge` are reserved and cannot be published (`E-REG-004`). |
| `description` | string | no | What the artifact does. [`mur index`](cli.md#mur-index) records its first sentence as the artifact's description in the [artifact index](artifact-index.md). |
| `runtime` | string | yes | The artifact's role. When `execution` is absent, `skill`, `roster` and `preset` package as `static` and every other role packages as `wasm`. `roster` is a roster package: its folder holds `roster.yaml` beside this manifest — see [Published rosters](roster.md#published-roster). `preset` is a preset, packed by nexus and stored as one archive — see [Presets](installing-artifacts.md#presets). |
| `requires` | map | no | The lowest releases the artifact needs: `mur`, `nexus`, or both, each an exact semantic version such as `0.18.0`. Default: absent, nothing required. A list, any other key, a number, a range or `latest` is refused with [`E-MAN-003`](diagnostics.md#e-man-003). `mur` refuses an artifact whose `requires.mur` is later than itself with [`E-REG-020`](diagnostics.md#e-reg-020) at install, at source resolution and at launch, comparing major, minor and patch only, so a `0.18.0-dev` build meets `0.18.0`. `mur` never checks `nexus`. [`mur index`](cli.md#mur-index) copies the block into the version's [index entry](artifact-index.md). See [`requires:` block](#artifact-requires). |
| `implementation` | `wasm` | no | How a `runtime: tool` artifact is implemented. Default: `wasm`. A tool is a WASM component: `native` is refused with [`E-BLD-007`](diagnostics.md#e-bld-007), and any other value is an invalid-type error. |
| `execution` | `wasm \| static` | no | Declares the registry packaging type directly. When set it is authoritative for `mur publish` and overrides the derivation from `runtime`. Case-insensitive. `native` is refused with [`E-BLD-007`](diagnostics.md#e-bld-007); any other value is a parse error. With `runtime: preset`, `wasm` is refused with [`E-MAN-003`](diagnostics.md#e-man-003). |
| `requires_files` | list<string> | no | Companion files that must sit beside `murmur.yaml` — and the complete list of what `mur build` packages besides the manifest itself. Paths are relative to the source directory and may be nested (`assets/logo.png`). Default: empty. A skill has no `murmur.yaml` of its own and no `requires_files`: `mur build` packs every file in its folder — see [`mur build` skill packaging](cli.md#skill-packaging-skill). A missing file fails the build with `E-IO-003`, naming the first missing entry. Entries must be plain relative paths to real files: absolute paths, `..` components and symlinks are rejected with [`E-BLD-002`](diagnostics.md#e-bld-002). An artifact with a compiled payload must declare it here, or the built `.mur.zip` contains nothing but `murmur.yaml` — for a wasm artifact that is [`E-BLD-003`](diagnostics.md#e-bld-003). |
| `input_schema` | string (JSON) or map | no | A `runtime: tool` artifact's parameters, as a JSON Schema object. Offered to the model as the tool's input; every name in its top-level `required` must be present in a call's input or the call is refused before the tool runs. Default: an object with no properties, and no field required. `input` is an accepted older spelling. See [`input_schema`](#input-schema). |
| `upstream_auth` | map | no | How the artifact's upstream takes its key: `header` and a `value` template with `{key}` exactly once. Read only when the capsule's entry for this artifact declares [`gateway:`](#artifact-gateway); absent or malformed then refuses the launch with [`E-RUN-025`](diagnostics.md#e-run-025). See [`upstream_auth:` block](#upstream-auth). |
| `auth` | map | no | The credential the artifact needs: whether it needs one, and by which methods. A declaration for people and tools that read the packed manifest; [`mur install`](cli.md#mur-install) prints the credential it names, and `mur run` and `mur index` never read it. Default: absent, nothing declared. A malformed block fails the build with [`E-BLD-010`](diagnostics.md#e-bld-010). See [`auth:` block](#artifact-auth). |
| `models` | map | no | `runtime: driver` only. Each model id the driver serves, with its `max_output_tokens`, `context_window` and optionally `max_input_tokens`, `vision`, `effort` and `thinking`. Default: empty. A capsule on the driver takes its output cap, context window and input ceiling from here. See [`models:` block](#driver-models). |
| `inference_settings` | map | no | `runtime: driver` only. The `effort` and `thinking` values the driver takes for a model whose `models:` entry does not list its own. Default: absent, nothing declared. See [Declaring effort and thinking](#driver-inference-settings). |
| `serves_only_listed_models` | boolean | no | `runtime: driver` only. Whether the driver refuses every model its `models:` table does not list: a capsule on any other model is refused at launch with [`E-RUN-068`](diagnostics.md#e-run-068). Default: `true` when `models:` lists a model, `false` when it lists none. `false` is for a driver that serves models it does not list, such as a gateway or a self-hosted server that serves whatever model it is given. `true` is accepted, means the same as the default, and needs a non-empty `models:` table. See [`models:` block](#driver-models). |
| <span id="artifact-manifest-tool-call-limit-secs">`tool_call_limit_secs`</span> | integer | no | `runtime: driver` only, for a [process driver](#process-driver). The harness waits at least this many seconds for one tool call. `20` to `86400`. Default: absent, and the session keeps the 45-second bounds. Declare no more than the harness really waits. See [The bridged call bound](#bridged-call-bound). |
| `provider_tool` | map | no | `runtime: tool` only. Says the tool is one the model's provider defines itself: `kind: computer` with `display_width` and `display_height`. Default: absent, an ordinary tool. A capsule that declares such a tool must run `sealed`. See [`provider_tool:` block](#provider-tool). |
| `programs` | map | no | `runtime: tool` only. What each host program the tool runs needs from the host, named portably: by soname, by file name beside a declared library, relative to the program's folder, by system location or by `/etc` name, never by host path, and optionally a pinned download of the program per platform. Default: absent, no needs and no downloads. A capsule gets a program's needs and its pinned copy only when it pins the tool with an `operator` lock origin and grants the program in `capabilities.shell.allow`. See [`programs:` block](#artifact-programs). |

A hook artifact's own manifest carries three more fields — see
[Hook contract fields](#hook-contract-fields).

### `requires:` block { #artifact-requires }

```yaml
requires:
  mur: 0.18.0
  nexus: 1.2.0
```

| Key | Value | Checked by |
|---|---|---|
| `mur` | The lowest `mur` release that runs the artifact | `mur install`, `mur publish`, source resolution and launch: a later release than the running `mur` is [`E-REG-020`](diagnostics.md#e-reg-020). Resolving a name with no version skips every version needing a later `mur` |
| `nexus` | The lowest Nexus release the artifact needs | Nothing in `mur`: it is recorded in the index for Nexus to read |

```yaml
name: my-tool
version: "0.1.0"
runtime: tool
execution: static
requires_files:
  - config.json
```

### `upstream_auth:` block { #upstream-auth }

How the artifact's upstream takes its key. Any artifact whose capsule entry may declare
[`gateway:`](#artifact-gateway) — a tool, hook or driver — declares this block in its own
`murmur.yaml`. The runtime renders the header from the entry's `gateway.api_key` and attaches it to
each request the artifact sends to `MURMUR_GATEWAY_ENDPOINT` (for the inference driver, also
`MURMUR_INFERENCE_ENDPOINT`). The artifact itself never receives the key.

A web search tool whose upstream takes a bearer token:

```yaml
name: my-web-search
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
    - kind: api_key
      credential: TAVILY_API_KEY
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `upstream_auth.header` | string | yes | A valid HTTP header name. Any header of the same name the artifact sets, in any case, is replaced. Cannot be `Host`, `Origin`, `Referer`, `Cookie`, `Connection`, `Content-Length`, `Content-Type`, `Content-Encoding`, `Expect`, `Keep-Alive`, `TE`, `Trailer`, `Transfer-Encoding` or `Upgrade` |
| `upstream_auth.value` | string | yes | The header value. Must contain `{key}` exactly once, which is replaced by the entry's `gateway.api_key`. Under `gateway.keyless: true`, no header is sent |

When the block is read and refused:

| Case | Result |
|---|---|
| Capsule entry declares no `gateway:` | The block is never read |
| Capsule entry declares `gateway:`, block absent or malformed | `mur run` refuses with [`E-RUN-025`](diagnostics.md#e-run-025) |
| Artifact manifest declares `inference_auth:`, the block's former name, with or without `upstream_auth:` | `mur build` refuses with [`E-BLD-004`](diagnostics.md#e-bld-004); an artifact already packed refuses the launch with [`E-RUN-025`](diagnostics.md#e-run-025) when its entry declares `gateway:` |

### `auth:` block { #artifact-auth }

The credential an artifact needs, declared in its own `murmur.yaml` for the people who install it
and the tools that list it. `mur build` checks the block and packs it into the `.mur.zip` as
written. The runtime never reads it: the credential gateway's endpoint and header come from the
capsule entry's [`gateway:`](#artifact-gateway) and the artifact's
[`upstream_auth:`](#upstream-auth) block alone.

The `api_key` and `oauth2` examples go beside an [`upstream_auth:`](#upstream-auth) block, as in
the example there; without one, `mur build` refuses them with
[`E-BLD-011`](diagnostics.md#e-bld-011).

A tool that needs an API key:

```yaml
auth:
  requirement: required        # required | optional | none
  methods:                     # any one method satisfies the requirement
    - kind: api_key            # api_key | oauth2 | env_token
      credential: TAVILY_API_KEY
      endpoint: https://api.tavily.com
```

A tool that needs an OAuth 2.0 token:

```yaml
auth:
  requirement: required
  methods:
    - kind: oauth2
      credential: GOOGLE_CALENDAR_TOKEN
      endpoint: https://www.googleapis.com
      scopes: [https://www.googleapis.com/auth/calendar.readonly]
      expires: true
      supplied_by: controller    # controller | gateway (gateway also needs the sign-in URLs)
```

A tool whose OAuth 2.0 token Murmur keeps fresh from the operator's sign in:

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

A tool that reads a token from its own environment, and works without one:

```yaml
auth:
  requirement: optional
  methods:
    - kind: env_token
      credential: GITHUB_TOKEN
      endpoint: https://api.github.com
      note: Without a token, GitHub allows 60 requests an hour.
```

A tool that needs no credential:

```yaml
auth:
  requirement: none
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `auth.requirement` | string | yes | `required`: the artifact needs a credential. `optional`: it works without one and does more with one. `none`: it needs none |
| `auth.methods` | list<map> | no | The ways to present the credential; any one satisfies the requirement. Required, with at least one method, under `required` and `optional`; absent under `none`, an empty list included |
| `auth.methods[].kind` | string | yes | `api_key`: a static key. `oauth2`: an OAuth 2.0 access token. `env_token`: a token the artifact reads from its environment |
| `auth.methods[].credential` | string | no | The name of the variable that holds the credential, never the credential itself. An upper-case letter, then upper-case letters, digits or underscores (`^[A-Z][A-Z0-9_]*$`). Required on `api_key` and `oauth2`; optional on `env_token` |
| `auth.methods[].endpoint` | string | no | The upstream the credential is for. An `https://` URL, or an `http://` URL to `127.0.0.1`, `[::1]` or `localhost`, written out in full with a host and no whitespace, control character, backslash, user information, query or fragment |
| `auth.methods[].scopes` | list<string> | no | `oauth2` only. The scopes the token must grant, each a non-empty string. An empty list is accepted |
| `auth.methods[].expires` | boolean | no | `oauth2` only. Whether the token expires and has to be refreshed |
| `auth.methods[].supplied_by` | string | no | `oauth2` only. `controller`: whoever launches the capsule supplies the token. `gateway`: the credential gateway keeps the token fresh, from the operator's [`oauth:`](config.md#oauth-gateway) entry for this name; requires `authorize_url` and `token_url` |
| `auth.methods[].authorize_url` | string | no | `oauth2` with `supplied_by: gateway` only, and required there. The provider's sign-in page. An `https://` URL written out in full with a host and no whitespace, control character, backslash, user information, query or fragment; `http://`, loopback included, is refused. [`mur auth login --artifact`](cli.md#mur-auth-login) writes it into a new `oauth.NAME` entry |
| `auth.methods[].token_url` | string | no | As `authorize_url`: the provider's token endpoint |
| `auth.methods[].authorize_params` | map | no | `oauth2` with `supplied_by: gateway` only. Extra query parameters of the sign-in request, such as `access_type: offline`. Keys: lowercase letters and `_`, and none of `client_id`, `redirect_uri`, `response_type`, `scope`, `state`, `code_challenge`, `code_challenge_method`. Values: strings with no control character; quote a number or boolean. Default: none. The same rule as the operator's [`oauth.NAME.authorize_params`](config.md#oauth-gateway) |
| `auth.methods[].note` | string | no | Anything else a person needs to know. At most 200 characters, counted as Unicode characters, no control character |

No other key is accepted, in the block or in a method.

| Case | Result |
|---|---|
| Block absent | Undeclared: the artifact says nothing about its credential, which is not `requirement: none` |
| Block malformed | `mur build` refuses with [`E-BLD-010`](diagnostics.md#e-bld-010), naming the field |
| An `api_key` or `oauth2` method under `required` or `optional`, and no [`upstream_auth:`](#upstream-auth) block | `mur build` refuses with [`E-BLD-011`](diagnostics.md#e-bld-011) |
| An [`upstream_auth:`](#upstream-auth) block, and no `auth:` block | `mur build` warns [`W-BLD-004`](diagnostics.md#w-bld-004) and builds |
| `mur install` | Prints the credential the block names, and how to provide it, after everything else it prints; see [`mur install`](cli.md#mur-install). A malformed block prints nothing, and the artifact installs as it would without it |
| `mur run`, `mur index` | The block is never read; an artifact carrying it, malformed or not, runs and indexes as it would without it |

Credentials appear in three places, written by two people:

| Block | Written in | Says | Read by |
|---|---|---|---|
| [`auth:`](#artifact-auth) | The artifact's own `murmur.yaml`, by its publisher | Which credential the artifact needs, for people and tools | `mur build`, which checks it, `mur install`, which prints its credential, and anyone who opens the packed `murmur.yaml`. Never the runtime. MAP's index has a [field for it](artifact-index.md#map) |
| [`upstream_auth:`](#upstream-auth) | The artifact's own `murmur.yaml`, by its publisher | How the key is attached: the header and its value template | The runtime, when the capsule entry declares `gateway:` |
| [`gateway:`](#artifact-gateway) | The capsule's artifact entry, by its operator | The upstream, and the key bound to it | `mur run` |

How to write the block for each kind of artifact, and what its operator then writes, is in
[How to declare how an artifact authenticates](../how-to/declare-artifact-auth.md).

### `models:` block { #driver-models }

The limits of each model a driver serves, declared in the driver's own `murmur.yaml` beside
`upstream_auth:`. A `transport: http` capsule on the driver takes each driver choice's
[output cap](#inference-max-tokens) and context window from the entry for its model, unless the
capsule's manifest sets them, and its input ceiling from the entry alone.

```yaml
name: driver-glm
version: "0.1.0"
runtime: driver
requires_files:
  - driver.wasm
models:
  glm-5.3:
    max_output_tokens: 131072
    context_window: 200000
  gpt-5.6:
    max_output_tokens: 128000
    context_window: 1050000
    max_input_tokens: 922000
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `models.<id>` | map | — | One entry per model id. The id is matched by exact string equality with `inference.model` or an alternate's `model`: no prefix, alias or case folding, so a driver that accepts a dated id and an alias lists both. Must not be empty. No key besides the six below |
| `models.<id>.max_output_tokens` | integer | yes | The most output tokens the model produces in one completion. `1` to `4294967295` |
| `models.<id>.context_window` | integer | yes | The model's context window in tokens. `1` to `4294967295` |
| `models.<id>.max_input_tokens` | integer | no | The most input tokens the provider accepts in one request for the model. `1` to `4294967295`, and at most `context_window`. With it, every call's [input budget](#inference-max-tokens) is at most this number |
| `models.<id>.vision` | boolean | no | Whether the model reads images. Absent means unknown, and nothing is refused for it. `false` refuses a `transport: http` capsule that declares a [computer tool](#provider-tool) and runs this model on any driver choice, with [`E-RUN-057`](diagnostics.md#e-run-057) |
| `models.<id>.effort` | list of strings | no | The `effort` values the driver takes for the model. See [Declaring effort and thinking](#driver-inference-settings) |
| `models.<id>.thinking` | list | no | The `thinking` values the driver takes for the model: `enabled`, `disabled`. See [Declaring effort and thinking](#driver-inference-settings) |
| `serves_only_listed_models` | boolean | no | A top-level key beside `models:`. Whether the driver serves only the models its table lists. Default: `true` when the table lists a model, `false` when it lists none. `false` is for a driver that serves models it does not list, such as a gateway or a self-hosted server that serves whatever model it is given: a capsule on an unlisted model launches with no declared limits for it. `true` is accepted, means the same as the default, and needs `runtime: driver` and a non-empty `models:` table |

| Case | Result |
|---|---|
| `models:` malformed — a `max_input_tokens` above its `context_window` included — or declared on an artifact whose `runtime` is not `driver` | `mur build` refuses with [`E-BLD-005`](diagnostics.md#e-bld-005), naming the field |
| A packed `murmur.yaml` whose `models:` is malformed | `mur install` and `mur publish` refuse with [`E-REG-011`](diagnostics.md#e-reg-011), naming `name@version` and the field, and write nothing to the store or `murmur.lock` |
| A stored driver whose `models:` is malformed | `mur run` refuses with [`E-RUN-052`](diagnostics.md#e-run-052), naming the driver and the field |
| `serves_only_listed_models` malformed: not a boolean, or `true` on an artifact whose `runtime` is not `driver` or with `models:` absent or empty | `mur build` refuses with [`E-BLD-005`](diagnostics.md#e-bld-005); `mur install` and `mur publish` with [`E-REG-011`](diagnostics.md#e-reg-011); a stored driver refuses the launch with [`E-RUN-052`](diagnostics.md#e-run-052) |
| `tool_call_limit_secs` malformed: not a whole number from `20` to `86400`, or on an artifact whose `runtime` is not `driver` | `mur build` refuses with [`E-BLD-005`](diagnostics.md#e-bld-005); `mur install` and `mur publish` with [`E-REG-011`](diagnostics.md#e-reg-011); a `transport: process` capsule on a stored driver is refused at launch with [`E-RUN-052`](diagnostics.md#e-run-052) |
| The table lists no entry for a choice's model, and the driver declares `serves_only_listed_models: false` or lists no models | The capsule's own `inference.max_tokens` and `context.max_tokens` apply; see [Output cap](#inference-max-tokens) |
| The table lists no entry for `inference.model`, an alternate's `model` or a set `inference.compaction.model`, and the driver does not declare `serves_only_listed_models: false` | `mur run` refuses with [`E-RUN-068`](diagnostics.md#e-run-068), whatever `inference.max_tokens` and `context.max_tokens` say |

### Declaring effort and thinking { #driver-inference-settings }

The [`effort` and `thinking`](#inference-effort-thinking) values a driver takes, declared in the
driver's own `murmur.yaml`: per model under its `models:` entry, and for every other model under
the top-level `inference_settings:`. `runtime: driver` only, which covers a
[process driver](#process-driver): a process capsule with no `inference.model` matches no `models:`
entry, so only `inference_settings` applies to it.

```yaml
models:
  gpt-5.6:
    max_output_tokens: 128000
    context_window: 1050000
    effort: [none, low, medium, high, xhigh]
  gpt-5.6-luna:
    max_output_tokens: 128000
    context_window: 400000
    effort: []
inference_settings:
  effort: [low, medium, high]
  thinking: [enabled, disabled]
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `models.<id>.effort` | list of strings | no | Each value a non-empty string of at most 64 bytes with no whitespace or control character. May be empty |
| `models.<id>.thinking` | list | no | Each value `enabled` or `disabled`. May be empty |
| `inference_settings.effort` | list of strings | no | As `models.<id>.effort` |
| `inference_settings.thinking` | list | no | As `models.<id>.thinking` |

Which list applies to a capsule's model, per key:

| The model's `models:` entry | `inference_settings` | The driver takes |
|---|---|---|
| carries the key | any | the entry's list; `effort: []` on the entry takes no effort, whatever `inference_settings` lists |
| absent, or without the key | carries the key | `inference_settings`'s list |
| absent, or without the key | without the key, or absent | no value |

| Case | Result |
|---|---|
| A list that is not a list, a value that breaks its rule, `inference_settings` that is not a map or holds another key, or either declared on an artifact whose `runtime` is not `driver` | Refused where `models:` is: `mur build` with [`E-BLD-005`](diagnostics.md#e-bld-005), `mur install` and `mur publish` with [`E-REG-011`](diagnostics.md#e-reg-011), a stored driver at launch with [`E-RUN-052`](diagnostics.md#e-run-052) |
| A capsule sets a value the list that applies does not hold, or any value where none applies | `mur run` and `mur doctor` refuse with [`E-RUN-070`](diagnostics.md#e-run-070) |

### `provider_tool:` block { #provider-tool }

Declared in a `runtime: tool` artifact's own `murmur.yaml`, never in the capsule manifest. It says
the tool is one the model's provider defines itself. The runtime adds the block, as declared, to
the tool's entry in the tool array it hands the driver; which provider tool the driver sends for
it is the driver's choice. See [Provider tools](wit-interfaces.md#provider-tools).

```yaml
name: computer
version: "0.1.0"
runtime: tool
requires_files:
  - tool.wasm
provider_tool:
  kind: computer
  display_width: 1280
  display_height: 800
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `provider_tool.kind` | string | yes | `computer`, the only kind: the tool operates a display, keyboard and pointer, and returns screenshots |
| `provider_tool.display_width` | integer | yes | The display's width in pixels. `1` to `65535` |
| `provider_tool.display_height` | integer | yes | The display's height in pixels. `1` to `65535` |

No other key is accepted.

| Case | Result |
|---|---|
| The block is malformed, or declared on a `driver`, `hook` or `skill` artifact | `mur build` refuses with [`E-BLD-006`](diagnostics.md#e-bld-006), naming the field |
| A stored artifact whose block is malformed | `mur run` refuses with [`E-RUN-058`](diagnostics.md#e-run-058), naming `name@version` and the field |
| The capsule's effective containment floor is below `sealed` | `mur run` refuses with [`E-CAP-003`](diagnostics.md#e-cap-003) before the session directory exists, naming every such tool — see [Provider tools](containment.md#provider-tools) |
| A `transport: http` driver choice's model is [`vision: false`](#driver-models) | `mur run` refuses with [`E-RUN-057`](diagnostics.md#e-run-057) |
| A running session pulls such a tool with `pull-artifact` | Refused on the same two terms, with nothing installed |

### `programs:` block { #artifact-programs }

Declared in a `runtime: tool` artifact's own `murmur.yaml`, never in the capsule manifest. For each
host program the tool runs, it lists what that program needs from the host. Each need names *what*
the program needs; the runtime finds *where* on the host at launch. What a need grants, and to
whom, is in [Declared program needs](containment.md#declared-program-needs).

```yaml
name: browser
version: "0.1.0"
runtime: tool
requires_files:
  - tool.wasm
programs:
  chromium:                       # a bare program name, as capabilities.shell.allow spells it
    needs:
      - library: libsoftokn3.so   # a soname, resolved as DT_NEEDED is
        packages:                 # optional: os-release ID -> package
          debian: libnss3
          fedora: nss-softokn
      - file: libsoftokn3.chk     # a file name, in the folder the named library resolved to
        beside: libsoftokn3.so
      - program_folder: .         # relative to the program's folder; "." is the folder
      - system: fonts
      - etc: fonts/fonts.conf     # a path under /etc, by name
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `programs.<program>` | map | — | The key is a bare program name: non-empty, no `/`, not `.` or `..`. Holds `needs`, `download` or both, and nothing else; a program holding neither is refused |
| `programs.<program>.needs` | list | yes, unless `download` is present | The program's needs. May be empty |
| `programs.<program>.download` | map | no | A pinned download of the program per platform. Default: absent. See [`download:`](#artifact-programs-download) |
| `needs[].library` | string | one form | A soname: a file name containing `.so`, no `/` |
| `needs[].file` | string | one form | A bare file name, no `/`. Requires `beside` |
| `needs[].beside` | string | with `file` | Equal to a `library` value of the same program. Valid only with `file` |
| `needs[].program_folder` | string | one form | `.`, or a relative path of plain components: no leading `/`, no empty, `.` or `..` component |
| `needs[].system` | string | one form | `fonts` or `ca_bundle` |
| `needs[].etc` | string | one form | A relative path of plain components under `/etc`. Not a credential location, a path beneath one, or a folder holding one (see below) |
| `needs[].packages` | map | no | os-release `ID` to package name, used by [`mur doctor`](cli.md#mur-doctor) when the need is missing. Keys match `[a-z0-9._-]+`; values are non-empty with no whitespace. Default: empty |

Each need holds exactly one of `library`, `file`, `program_folder`, `system` and `etc`, plus
`packages` optionally. No other key is accepted.

The `/etc` credential locations no `etc` need may name, sit beneath, or hold: `shadow`, `shadow-`,
`gshadow`, `gshadow-`, `sudoers`, `sudoers.d`, `ssh`, `ssl/private`, `pki/tls/private`,
`krb5.keytab`, `security`, `ipsec.secrets`, `ipsec.d`, `ppp`, `wpa_supplicant`,
`NetworkManager/system-connections`. So `etc: ssl` is refused, because it holds `ssl/private`, and
`etc: ssl/certs` is accepted.

A refusal names the program, the need's index, the value and the reason:

| Value | Reason in the message |
|---|---|
| Starts with `/proc` | `under /proc, and /proc is the runtime's rule` |
| Any other absolute path | `an absolute host path` |
| Starts with `~` | `a home folder` |
| Contains `$` | `an environment expansion` |
| A `..` component | `a path climbing with '..'` |
| An `/etc` credential location | `a credential location` |
| A need with no form, or two | `a need holds exactly one form` |
| A key that is not a form, `beside` or `packages` | names the key: `field 'programs.cat.needs[0].path' is not a need key` |
| `beside` naming no `library` of the program | `which names no library: entry of program '<program>'` |
| `system` not `fonts` or `ca_bundle` | `which is not a system location` |

| Case | Result |
|---|---|
| The block is malformed, names a need by host path, or is declared on a `driver`, `hook` or `skill` artifact | `mur build` refuses with [`E-BLD-008`](diagnostics.md#e-bld-008) and writes no archive |
| A stored tool whose block is malformed | `mur run`, `mur run --explain-scope` and `mur doctor` refuse with [`E-RUN-062`](diagnostics.md#e-run-062), naming `name@version` and the field |
| A need this host lacks | Reported `missing`; never refuses a launch. `mur doctor` warns with [`W-RUN-011`](diagnostics.md#w-run-011) |

#### `download:` { #artifact-programs-download }

A pinned upstream download of the program, one entry per platform. [`mur install`](cli.md#mur-install)
fetches it once into the host's program store and checks its SHA-256; mur never re-hosts it. Which
copy a session runs, and what it is granted, is in
[Pinned program downloads](containment.md#pinned-program-downloads). The how-to is
[How to pin a program download](../how-to/pin-a-program-download.md).

```yaml
programs:
  render:
    download:
      linux-x86_64:
        url: https://downloads.example.org/render/1.0.0/render-linux-x86_64.zip
        sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef
        run: render-linux-x86_64/render     # the file to run inside the zip
      darwin-aarch64:
        url: https://downloads.example.org/render/1.0.0/render-darwin-arm64
        sha256: fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `download` | map | no | Non-empty. Each key is a platform: `darwin-aarch64`, `darwin-x86_64`, `linux-aarch64` or `linux-x86_64` |
| `download.<platform>.url` | string | yes | `https://` with a host, or `http://` to `127.0.0.1`, `[::1]` or `localhost`. No user information (`user@`), no fragment. Redirects of it are followed |
| `download.<platform>.sha256` | string | yes | The SHA-256 of the downloaded bytes: exactly 64 lowercase hex digits |
| `download.<platform>.run` | string | no | Present: the download is a zip and `run` names the regular file to run inside it, a relative path of plain components. Absent: the downloaded bytes are the program itself |

No other key is accepted under `download.<platform>`. A zip with a symlink entry, an entry escaping
the zip's folder, or more than 2 GiB downloaded or unpacked is refused at install. tar archives are
not supported.

A refusal names the dotted field, `programs.<program>.download.<platform>.<key>`, the value and the
reason:

| Value | Reason in the message |
|---|---|
| `url` with a scheme other than `https`, or `http` to another host | `an http URL to a host that is not loopback`, `a <scheme> URL` |
| `url` with no host | `a URL with no host` |
| `url` with `user@` | `a URL carrying user information before its host` |
| `url` with `#…` | `a URL with a fragment` |
| `sha256` not 64 lowercase hex digits | `which is not a sha256: exactly 64 lowercase hex digits` |
| A platform key not in the list | `is not a platform a download is pinned for` |
| `run` absolute, under `~`, with `$`, with a `..`, empty or `.` component | the reasons of the table above |
| Another key under a platform | `is not a key of a pinned download` |
| `download: {}` | `is an empty mapping` |

| Case | Result |
|---|---|
| The entry is malformed | `mur build` refuses with [`E-BLD-008`](diagnostics.md#e-bld-008); a stored tool with one refuses `mur run` with [`E-RUN-062`](diagnostics.md#e-run-062) |
| The download cannot be fetched, does not match `sha256`, or cannot be unpacked | `mur install` fails with [`E-REG-013`](diagnostics.md#e-reg-013), [`E-REG-014`](diagnostics.md#e-reg-014) or [`E-REG-015`](diagnostics.md#e-reg-015); the artifact stays installed and pinned |
| No entry for this host's platform | `mur install` prints one line and fetches nothing; a host program of that name runs if the capsule grants it |
| The store holds no usable copy and the host has no program of that name | Never refuses a launch. `mur doctor` warns with [`W-RUN-012`](diagnostics.md#w-run-012) |

### `input_schema` { #input-schema }

The JSON Schema object a tool offers the model as its parameters. Written as a YAML string holding
JSON, or as a YAML mapping:

```yaml
input_schema: |
  {"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}
```

**Required fields are enforced.** Before a call to the tool runs, the runtime checks that every
name in the schema's top-level `required` is a key of the call's input. A call missing one or more
of them is refused without running the tool — on `transport: http`, on `transport: process` and in
a [plan](#field-plan) `tool` step alike. The model is handed a failed tool result:

```text
tool-write: missing required field "content"

This call did not run. tool-write's input_schema requires: "path", "content". Call it again with every one of them present. Only the presence of required fields is checked before a call runs — not their types, allowed values or nested contents.
```

With several fields missing, the first line names all of them: `missing required fields
"path", "content"`. The trace records a
[`tool_input_refused`](observability-schemas.md#tool-input-refused) beside a `tool_call` with
`status: "error"`; a plan step records the same text in its `plan_step` record's `error` instead. A
refusal is an ordinary tool result: the turn continues, and every turn the model spends retrying
counts against `inference.max_turns`.

| Checked | Not checked |
|---|---|
| Each name in the top-level `required` is a key of the input object | Value types, `enum` values, nested objects, `$ref` |
| An input that is not a JSON object is missing every required name | A `null` or empty value — the key is there, so the field is present |

| Path | Order of the pre-dispatch checks |
|---|---|
| A direct call, either transport | Required fields, then [`capabilities.filesystem.read_only`](#read-only-paths), then an `on-tool-call` policy hook. A call missing a field never reaches the hook |
| A plan `tool` step | `read_only` and the policy hook when the step is reached, then required fields when it is invoked |

There is no opt-out. A field the tool supplies a default for belongs out of `required`.

| Schema | Calls |
|---|---|
| No `input_schema`, no `required`, or `required: []` | Not checked |
| A string that is not JSON | Not checked |
| A `runtime: skill` artifact's schema | Not checked |
| Root is not a JSON object | Not checked; [`W-RUN-004`](diagnostics.md#w-run-004) once per tool per session |
| `required` is not an array of strings | Not checked; [`W-RUN-004`](diagnostics.md#w-run-004) once per tool per session |

The schema is read when each call is made, so a tool pulled into the session at runtime is checked
against its own schema from its first call.

---

## Capsule manifest { #capsule-manifest }

The manifest `mur run` reads.

One `murmur.yaml` can be both manifests at once: a capsule you also publish carries the
[artifact manifest](#artifact-manifest) fields beside the capsule fields below. `mur run` and
`mur doctor` accept `runtime`, `implementation`, `execution` and `requires_files`, take no
run-time meaning from them, and do not report them as unrecognized keys
([`W-SEC-019`](diagnostics.md#w-sec-019)).

Where artifacts come from is set in `~/.murmur/config.yaml`, not in a manifest — see
[Resolution order](config.md#resolution-order). Both manifests refuse a top-level `registry:` key,
whatever it holds, before any other field is checked, so `mur install`, `mur run`, `mur doctor`,
`mur eval`, `mur build` and `mur publish` all fail on it with `E-MAN-003`:

| Field | Refused with |
|---|---|
| `registry` | `murmur.yaml: 'registry' is not a manifest key` |

### Supported shape

```yaml
name: my-capsule
version: "0.1.0"

artifacts:
  - name: ana/some-tool   # <scope>/<name>
    version: "1.2.3"
    runtime: tool  # optional, defaults to tool
    gateway:       # optional: the runtime presents this tool's third-party key for it
      endpoint: https://api.tavily.com
      api_key: ${TAVILY_API_KEY}   # optional; literal value or ${ENV_VAR}
  - name: murmur/driver-anthropic
    version: "{{ v.murmur_driver_anthropic }}"
    runtime: driver
    gateway:       # required on the transport: http driver
      endpoint: https://api.anthropic.com
      api_key: ${ANTHROPIC_API_KEY}
  - name: murmur/hook-debug
    version: "{{ v.murmur_hook_debug }}"
    runtime: hook  # lifecycle observer; hidden from the model

capabilities:
  network:
    allow:
      - https://api.github.com  # hosts tools and shell subprocesses may reach; not needed for a gateway's upstream
    unix_sockets: false  # optional, defaults to false: may shell subprocesses create AF_UNIX sockets?
  peer_fetch:            # optional: peers this capsule may redeem a peer-file handle against
    allow:
      - localhost:41234
  filesystem:
    scope: ./workdir
  shell:
    allow:
      - bash           # binaries the agent may invoke as shell tools
    strip_env:         # optional: env var patterns to strip from subprocess environment
      - AWS_*
    baseline_env:      # optional: env var patterns to keep after stripping
      - PATH
    interpreter_runtime:            # optional: host dirs a path-based interpreter needs
      - binary: python3             # MUST already appear in allow above
        dirs:
          - path: /usr/lib/python3.11
            list_dir: true          # the dir's entries are enumerable
          - path: /usr/lib/python3.11/lib-dynload
            list_dir: false         # files openable by exact name, dir not listable
    staged_runtime:                 # optional: pinned host runtime trees to bind-mount into a sealed root
      - binary: python3             # MUST already appear in allow above; MUST NOT also have an interpreter_runtime grant
        source_path: /opt/testbed/conda/envs/django__django   # absolute host path to an already-pinned tree
        pin: conda-4.10.3/python-3.9.19/testbed-2024-05-01    # required; never inferred
  env:
    allow:             # optional: host env vars a WASM component (capsule/tool/driver) may observe
      - MY_APP_REGION

network:
  internal_port: 14159  # optional; omit to let the OS assign a free port
  authentication:       # optional; omit for a door that answers every caller
    scheme: bearer      # required in the block; the only scheme
    credentials:        # optional; tokens narrower than the operator token
      watcher:
        scopes: [GetTask, murmur.WatchSession]

context:
  max_tokens: 200000   # optional; overrides the context_window the driver declares for the model
  record: on           # on | off — the durable conversation record; see context.record for the default
  record_store: shey   # optional; directory under ~/.murmur/conversations/, default: capsule name
  retain:              # optional; omit to keep every record whole and forever
    max_messages: 2000 # truncate the front of the record this launch opens beyond this
    max_age: 90d       # drop a record this capsule owns and has not written to for this long

observability:
  otel_endpoint: http://localhost:4318  # OTLP/HTTP endpoint; absent = no external span export
  eval:
    dataset_id: my-dataset              # optional; labels dataset_run records
    scorers:
      - type: exit_ok
        name: success_check
      - type: max_turns
        name: turn_limit
        max: 5
      - type: max_tokens
        name: token_budget
        max: 100000
      - type: tool_sequence
        name: tool_order
        expected: [bash, python]

trace:
  capture: content    # optional; default meta: also store the bodies behind the trace's hashes
  retain:             # optional; omit to keep every session's records forever
    max_sessions: 50  # keep the newest N sessions, this launch's own included
    max_age: 14d      # and/or drop anything whose ses_ id was minted longer ago than this
  sync: line          # optional; omit to make no sync calls

inference:
  transport: http
  model: claude-opus-4-5
  driver:
    artifact: murmur/driver-anthropic  # its entry above carries the gateway
    config:
      some_flag: true             # optional free-form JSON object
  compaction:
    threshold: 0.85              # optional; default 0.98
    model: claude-haiku-4-5      # optional; defaults to primary inference model
    system_prompt: |             # optional; defaults to the compaction hook's own prompt
      task = X, currently editing Y, already tried Z.
    # system_prompt_file: compaction-instructions.md  # alternative: load from file
    # dump_summaries: true       # optional; default false
    # The compaction hook is selected by binding, not named here: declare an
    # artifact with `runtime: hook` and `binding: on-compaction` (see artifacts:).
  system_prompt: |              # optional; injected as `system` on every API call
    Always begin responses with CONFIRMED:
  # system_prompt_file: conventions.md  # alternative: load from file
  # instruction_files: [AGENTS.md, CLAUDE.md]  # optional; work-folder files appended to the prompt
  # max_turns: 50               # optional; default: no cap

# Alternative: run a harness CLI as a subprocess (no ANTHROPIC_API_KEY required)
# inference:
#   transport: process
#   driver:
#     artifact: local/my-process-driver  # the process driver that knows this harness
#   max_turns: 50

lifecycle:
  task_acceptance: queue  # none | single (default) | queue
  after_task: sleep       # exit (default) | sleep
  queue_depth: 2          # only meaningful for queue mode; default: 1
  input_timeout_secs: 60  # optional; absent = wait indefinitely for request-input reply
  conversation: threaded  # stateless | threaded; absent: each task starts fresh, record kept

exports:
  files:
    root: out/            # required; relative to the work folder
    mode: read-only       # required; the only accepted value
    max_bytes: 10Mi       # optional; per-file read ceiling, default 10Mi
  peer_files:
    root: out/handoff/    # required; relative to the work folder
    max_ttl: 15m          # optional when after_task: exit (default 1h); required, max 15m, when sleep
    max_bytes: 10Mi       # optional; per-file ceiling on a redeemed read, default 10Mi
  peer_tasks:
    accept: true          # required; whether the door serves tasks from other capsules

control:                  # optional: what a controller may change while the capsule runs
  settings: [inference.max_tokens]
  secrets: [TAVILY_API_KEY]   # each backs some artifact's gateway.api_key: ${NAME}

deploy:                   # optional: read by mur deploy only
  mur_version: "1.0.0"    # optional; the mur release installed on the target, default the running mur
```

### Field reference

#### Identity { #field-identity }

| Field | Type | Required | Notes |
|---|---|---:|---|
| `name` | string | yes | Capsule identity: the capsule's bare name, as for any [artifact](#artifact-manifest). |
| `version` | string | yes | Capsule version. |

#### Paths a manifest names { #manifest-relative-paths }

These fields name a file by path:

- `inference.system_prompt_file`
- `inference.compaction.system_prompt_file`
- `artifacts[].source`, for a [local-source artifact](#local-source-skills)

An agent capsule that sets no prompt source also reads `instructions.md` beside `murmur.yaml` as its
[default system prompt](#default-system-prompt), resolved the same way.

A relative path resolves against the manifest, wherever the manifest came from:

| Launch | A relative path is read from | Shown as |
|---|---|---|
| `mur run --manifest <path>` | The folder holding `murmur.yaml` | `<folder>/<path>` |
| `mur run --capsule <scope>/<name> --capsule-version <version>` | The installed package | `<scope>/<name>@<version>!/<path>` |

An absolute path is read from that path on the host under either launch.

An installed capsule reads only what its package holds, so a file it names must be packed: list it
under [`requires_files`](#artifact-manifest) and rebuild. For a skill folder `source:`, list each
file in the folder; a relative tool `source:` is [refused](#local-source-skills). The work folder and the current directory are never searched. Under `--capsule`, a missing file fails with
`E-RUN-009` for a prompt file and `E-IO-001` for a skill source, and a
path with a `..` component is refused as naming a path outside the installed package.

[`mur run --explain-scope`](cli.md#mur-run) prints where each declared path resolves, in its
`Manifest files` block:

```text
Manifest files
  inference.system_prompt_file: ./instructions.md -> local/my-agent@0.1.0!/instructions.md
```

The default system prompt prints as `default_system_prompt` in the same slot:

```text
Manifest files
  default_system_prompt: instructions.md -> local/my-agent@0.1.0!/instructions.md
```

#### `artifacts` { #field-artifacts }

| Field | Type | Required | Notes |
|---|---|---:|---|
| `artifacts` | list | no | Defaults to empty. |
| `artifacts[].name` | string | yes (per entry) | The artifact's full name, `<scope>/<name>`, such as `murmur/tool-git` — see [Artifact names](../concepts/registry.md#artifact-names). A bare name is refused with `E-MAN-003` and a hint naming its scoped forms. An entry that declares `source:` takes the bare name instead, and a scope on it is refused. The bare part is the tool name the model calls, so two entries may not share one ([`E-CAP-020`](diagnostics.md#e-cap-020)). |
| `artifacts[].version` | string | yes (per entry) | Optional when `source` is set — see [Local-source artifacts](#local-source-skills). |
| `artifacts[].runtime` | `tool \| driver \| hook \| skill` | no | Default: `tool`. `tool` and `skill` artifacts are model-visible; `driver` and `hook` artifacts are hidden from the model. `wasm` and `native` are refused: a tool's role is `tool`. |
| `artifacts[].source` | string | no | Local path the runtime resolves this artifact from instead of the registry: a skill folder or `SKILL.md`, or a tool folder. Recognized on `runtime: skill` and `runtime: tool` only; on `driver` or `hook` it fails with `E-MAN-003`. Requires `local_source: true`. See [Local-source artifacts](#local-source-skills). |
| `artifacts[].local_source` | bool | no | Opts this artifact into `source:` resolution. Default: `true` for `runtime: skill`, `false` for every other role; an explicit value overrides that default in both directions. See [Local-source artifacts](#local-source-skills). |
| `artifacts[].prompt_payload` | bool | no | Opts this artifact into being named by `inference.system_prompt_artifact`. Default: `true` for `runtime: skill`, `false` for every other role; an explicit value overrides that default. See [`inference.system_prompt_artifact`](#inference-system-prompt-artifact). |
| `artifacts[].capabilities` | map | no | Per-artifact capability grant, recognized on `runtime: hook`, `runtime: tool` and `runtime: driver`. The baseline differs by role: on a hook, absent means no network and no filesystem at all (see [Hook capabilities](#hook-capabilities)); on a tool or driver, absent means the unchanged capsule-wide ceiling, and a declared block *narrows* below it (see [Tool and driver capabilities](#tool-capabilities)). `capabilities.state` is the exception to both baselines: absent means no durable store for any role, and a declared block opens one directory outside every workdir. Declaring it on `runtime: skill` fails with `E-MAN-003`. |
| `artifacts[].config` | map | no | Operator-authored configuration delivered to this artifact alone as the `MURMUR_ARTIFACT_CONFIG` environment variable, serialized as compact JSON. Recognized on `runtime: hook`, `runtime: tool` and `runtime: driver`; declaring it on `runtime: skill`, or at the top level of the manifest, fails with `E-MAN-003`. Absent, the variable is absent from that artifact's environment. See [Artifact config](#artifact-config) and [Choosing a config block](#which-config-block). |
| `artifacts[].gateway` | map | no | The third-party upstream this artifact reaches through the credential gateway, and the key the runtime presents there. Required on the `transport: http` driver `inference.driver.artifact` names. Which other entries accept it is in [Credential gateway](#artifact-gateway). |
| `artifacts[].gateway.endpoint` | string | yes (when `gateway` is set) | Upstream URL. A `gateway:` without it fails with `E-MAN-003`. See [`gateway.endpoint` validation](#gateway-endpoint-validation). |
| `artifacts[].gateway.api_key` | string | yes, unless `keyless: true` | Literal value or `${NAME}` reference. A gateway with neither a non-blank `api_key` nor `keyless: true` fails with [`E-CAP-018`](diagnostics.md#e-cap-018). See [`gateway.api_key` resolution](#gateway-api-key). |
| `artifacts[].gateway.keyless` | boolean | no | `true` declares an upstream that takes no key: requests go out with no credential header. Default: `false`. Writing it with `api_key` fails with `E-MAN-003`. See [Keyless upstreams](#gateway-keyless). |
| `artifacts[].gateway.required` | boolean | no | `false` lets `mur run` launch when the `api_key` reference is found nowhere: the artifact's keyed requests then fail with [`E-RUN-069`](diagnostics.md#e-run-069). Default: `true`. Must be a boolean. Refused with `E-MAN-003` beside `keyless: true` and on a driver's entry. See [Optional credentials](#gateway-required). |
| `artifacts[].on_overflow` | `drop \| block` | no | Default: `drop`. Recognized only on `runtime: hook`; declaring it on any other role fails with `E-MAN-003`. Governs what happens when an `execution_mode: async` hook's job queue is full — see [Async hook execution](#hook-overflow). Legal but inert on a hook that turns out to be `execution_mode: blocking`, which has no queue. |

##### Hook capabilities { #hook-capabilities }

A hook runs default-deny: a `runtime: hook` entry with no `capabilities:` block gets no network
capability (no raw WASI sockets, and an empty outbound allow-list, so every HTTP request is
denied) and no directory at all — it cannot read or write any file, not even in its own working
directory. Network and filesystem are granted back one hook at a time, from that hook's entry in
**your own** `murmur.yaml`:

```yaml
artifacts:
  # default-deny: no network, no filesystem
  - name: local/hook-observe
    version: 0.1.0
    runtime: hook

  # granted exactly one host and exactly one directory
  - name: local/hook-telemetry
    version: 0.1.0
    runtime: hook
    capabilities:
      network:
        allow:
          - https://telemetry.example.com
      filesystem:
        scope: hook-state

  # granted the task text and the agent's result, and nothing else
  - name: local/hook-output-gate
    version: 0.1.0
    runtime: hook
    capabilities:
      task_io:
        read: true

  # granted the capsule's conversation record, and nothing else
  - name: local/hook-recall
    version: 0.1.0
    runtime: hook
    capabilities:
      conversation:
        read: true

  # granted a durable store and nothing else — no project directory at all
  - name: local/hook-notes
    version: 0.1.0
    runtime: hook
    capabilities:
      state: {}

  # writes its records beside the session's trace, outside the workdir
  - name: murmur/hook-eval
    version: 1.0.0
    runtime: hook
    capabilities:
      filesystem:
        records: true

  # each of its calls may run for up to two minutes
  - name: murmur/hook-compact
    version: 1.0.0
    runtime: hook
    capabilities:
      limits:
        deadline_seconds: 120
```

| Key | Type | Required | Description |
|---|---|---|---|
| `task_io.read` | bool | yes | Whether this hook may read the task's input text and the agent's result text through [`murmur:task-io/read`](wit-interfaces.md#murmurtask-ioread). Never inferred: a `task_io:` block that omits it fails with `E-MAN-003`. |
| `conversation.read` | bool | yes | Whether this hook may read the capsule's [conversation record](workdir.md#the-conversation-record) through [`murmur:conversation/read`](wit-interfaces.md#murmurconversationread). Never inferred: a `conversation:` block that omits it fails with `E-MAN-003`. |
| `state.store` | string | no | Directory name under `~/.murmur/state/`. Omitted, the capsule name is used. See [Durable state](workdir.md#state-store). |
| `filesystem.scope` | string | no | A directory of the workdir mounted as the hook's current directory. See the rules below. |
| `filesystem.records` | bool | no | Mount the session [records directory](workdir.md#records-directory)'s `hooks/` as the hook's current directory, read-write, in place of a `scope`. Default: `false`. Recognized only on a `runtime: hook` entry; declared `true` together with `filesystem.scope`, on any other role, or in the capsule-wide [`capabilities`](#field-capabilities) block, it fails with `E-MAN-003`. |
| `limits.deadline_seconds` | integer | no | Wall-clock budget for each of this hook's lifecycle calls, in seconds, `on-stage` included. Default: the capsule-wide [`capabilities.limits.deadline_seconds`](#field-capabilities), else 30. Must be > 0. A call past it ends with a message naming this key on this entry. |

Rules:

- **Only the capsule operator can grant.** The grant is read from your capsule manifest's artifact
  entry. A `capabilities:` key inside a published hook artifact is inert.
- **The grant is per-hook.** The capsule-wide [`capabilities`](#field-capabilities) block does not
  reach hooks, and a hook's grant does not widen the capsule.
- **`network.allow` takes the same entries and the same enforcement as the capsule-wide block** —
  the `host`, `host:port` and `scheme://host[:port]` forms of
  [Network allow entries](#network-allow-entries). Anything not listed is denied.
- **`filesystem.scope` is a real directory grant.** Exactly one directory — `<workdir>/<scope>` —
  is mounted as the hook's current directory, and is created if missing. Paths outside that subtree
  are unreachable. An absolute scope, or one that escapes the workdir via `..`, fails at launch with
  [`E-CAP-002`](diagnostics.md#e-cap-002) before any hook component is instantiated.
- **`filesystem.records` keeps what a hook writes out of the commands' reach.** A hook that
  writes records — `murmur/hook-eval`'s `eval.jsonl` and its own log — declared
  `records: true` writes them into `hooks/` beside the session's `trace.jsonl`, where the capsule's
  commands can read them and cannot change them, and where [`mur eval`](cli.md#mur-eval) reads
  `hooks/eval.jsonl`. The same hook declared `scope: .` writes them into the workdir. It works on
  every hook binding, on-stage included.
- **`state` is a second, independent directory grant.** A hook holding one reaches
  `~/.murmur/state/<store>/` as `state/`, alongside — or instead of — the
  `filesystem.scope` directory mounted as `.`. The two do not imply each other in either
  direction, so a hook can hold durable state without being handed the project directory. The
  store is keyed by capsule, so it survives a launch that gets a fresh work folder. See
  [Durable state](workdir.md#state-store).
- **`task_io.read` grants a host import, not a directory.** A granted hook reads the task text
  and the result text from the runtime itself, so it needs no `filesystem.scope` for either. An
  ungranted hook still loads and still runs; every read returns `not-granted`.
- **`task_io` is recognized only on a `runtime: hook` entry.** Declaring it on a `runtime: tool`,
  `runtime: driver` or `runtime: skill` entry, or in the capsule-wide
  [`capabilities`](#field-capabilities) block, fails with `E-MAN-003` — nothing there could
  enforce it.
- **`conversation.read` grants a host import, not a directory.** No artifact ever gets a
  filesystem path into `~/.murmur/conversations/`, so a granted hook reads the record through the
  interface and an ungranted one gets `not-granted` from the call rather than failing to load. Declaring the key on
  any role other than `runtime: hook` fails with `E-MAN-003`; declaring it in the capsule-wide
  [`capabilities`](#field-capabilities) block is inert and prints
  [`W-SEC-016`](diagnostics.md#w-sec-016).
- **Only `network`, `filesystem`, `state`, `task_io`, `conversation` and
  `limits.deadline_seconds` govern a hook.** `shell`, `spawn`, `env`, `limits.memory_bytes`,
  `limits.table_elements`, `limits.instances`, `resources` and `containment` parse here but are
  capsule-wide concerns the runtime does not apply per-hook; declaring one prints
  [`W-SEC-006`](diagnostics.md#w-sec-006).

##### Tool and driver capabilities { #tool-capabilities }

A `runtime: tool` or `runtime: driver` entry takes the same `capabilities:` key, but the baseline
is inherit-and-clamp rather than default-deny. An entry with no `capabilities:` block runs on the
full capsule-wide [`capabilities`](#field-capabilities) ceiling. Declaring a block *narrows* that
one artifact:

```yaml
capabilities:            # the capsule-wide ceiling
  network:
    allow:
      - https://api.example.com
      - https://other.example.com

artifacts:
  # unchanged: reaches both ceiling hosts, sees the whole workdir
  - name: local/broad-tool
    version: 0.1.0
    runtime: tool

  # narrowed: one host, and only the `cache/` subtree of the workdir
  - name: local/scoped-tool
    version: 0.1.0
    runtime: tool
    capabilities:
      network:
        allow:
          - https://api.example.com
      filesystem:
        scope: cache

  # widened by exactly one directory: a durable store outside every workdir
  - name: murmur/tool-corpus
    version: 0.1.0
    runtime: tool
    capabilities:
      state:
        store: shey
```

| Key | Type | Required | Description |
|---|---|---|---|
| `state.store` | string | no | Directory name under `~/.murmur/state/`. Omitted, the capsule name is used. See [Durable state](workdir.md#state-store). |

Rules:

- **Narrowing only ever subtracts.** The effective grant is `declaration ∩ ceiling`. An entry
  naming a host the ceiling does not itself allow is dropped, and prints
  [`W-SEC-007`](diagnostics.md#w-sec-007) naming the artifact and the dropped entry. Staging
  continues.
- **A bare host does not fit under a scheme-bound ceiling entry.** `api.example.com` spans both
  schemes and every port, so a ceiling of `https://api.example.com` does not cover it and it is
  dropped. Write the narrowing at least as specific as the ceiling entry it sits under.
- **`network.allow: []` is a real narrowing to zero**, distinct from omitting the key: an explicit
  empty list denies that artifact all outbound HTTP while its siblings keep the ceiling.
- **`filesystem.scope` is a real directory grant.** `<work folder>/<scope>` is mounted as
  that artifact's current directory instead of the whole workdir, and is created if missing.
  `scope: "."` is the explicit "whole workdir" grant. An absolute scope, or one escaping via `..`,
  fails at staging with [`E-CAP-002`](diagnostics.md#e-cap-002). It is this scope, and not the
  capsule's containment class, that bounds what a WASM artifact reaches —
  [What bounds a WASM artifact](containment.md#artifact-boundary).
- **Only the capsule operator can grant**, exactly as for hooks: the block is read from your
  manifest's artifact entry, never from the artifact's own bundled `murmur.yaml`.
- **Drivers narrow identically.** The artifact named by `inference.driver.artifact` dispatches
  through the same path as any WASM tool, so a `capabilities:` block on its entry applies to every
  driver call — including one made by a hook's `run-inference`.
- **`state` is the one sub-block that widens rather than narrows.** It grants a second directory,
  `~/.murmur/state/<store>/`, mounted in the artifact as `state/` beside the workdir mounted as `.`.
  It opens exactly that one directory: never a workdir path, and never another capsule's store.
  Declaring it does not change the capsule's achieved containment class. A store name must be a
  single path segment — see [State store name](#state-store-name). See
  [Durable state](workdir.md#state-store).
- **Only `network`, `filesystem` and `state` apply to a tool or driver.** `shell`, `spawn`, `env`,
  `limits`, `resources` and `containment` parse but are inert here and print
  [`W-SEC-008`](diagnostics.md#w-sec-008).

##### Artifact config { #artifact-config }

`config:` on an artifact entry carries operator-authored settings to that one artifact. The runtime
serializes the block to compact JSON and sets it as `MURMUR_ARTIFACT_CONFIG` in that artifact's
environment:

```yaml
artifacts:
  - name: murmur/tool-corpus
    version: 0.1.0
    runtime: tool
    capabilities:
      state: {}
    config:
      types:
        utterance:
          schema: { type: object, required: [text] }
      read_recent: { default: 20, max: 100 }
```

The tool reads `MURMUR_ARTIFACT_CONFIG` and gets:

```json
{"types":{"utterance":{"schema":{"type":"object","required":["text"]}}},"read_recent":{"default":20,"max":100}}
```

Rules:

- **Scoped to the declaring artifact.** Each entry's block reaches that artifact and no other.
  An entry with no `config:` key gets no `MURMUR_ARTIFACT_CONFIG` at all, which an artifact reads
  as an unset variable rather than as an empty object.
- **`MURMUR_ARTIFACT_CONFIG` is set by the runtime.** Naming it in
  [`capabilities.env.allow`](#field-capabilities) or `capabilities.shell.baseline_env` does not pass
  the host's value through, and does not override the block.
- **Types survive the translation.** Numbers stay numbers, sequences stay arrays, nested mappings
  stay objects, and declaration order is preserved, so the same block always produces the same
  bytes.
- **Config grants nothing.** Declaring it opens no directory, reaches no host and leaves the
  capsule's containment class unchanged.
- **Shape is validated at launch; meaning is not.** A block that breaks one of the rules under
  [Artifact config shape](#artifact-config-shape) fails with
  [`E-CAP-010`](diagnostics.md#e-cap-010). Which keys a given artifact requires is that artifact's
  own business, and a missing one surfaces as that artifact's error.
- **Only the capsule operator can configure**, exactly as for capabilities: the block is read from
  your manifest's artifact entry, never from the artifact's own bundled `murmur.yaml`.
- **Config is per artifact.** A top-level `config:` key fails with `E-MAN-003`.

`mur run --explain-scope` lists the artifacts that declare a block, and never what any of them
declared:

```
  artifact config:
    - murmur/tool-corpus
```

`--json` emits the same names as `configured_artifacts`, and `trace.jsonl`'s `session_start`
carries them verbatim as `effective_grants.configured_artifacts`. Both read `artifact config:
<none>` and `[]` when nothing declares a block.

###### Secrets do not belong in a `config:` block { #artifact-config-secrets }

`murmur.yaml` is an audit record of what a capsule was allowed to do, and a `config:` block is
plaintext inside it. Give an artifact its credential through a [`gateway:`](#artifact-gateway)
block with a `${NAME}` reference, which leaves only the name in the manifest — see
[`gateway.api_key` resolution](#gateway-api-key). Names that look credential-shaped are
stripped from every environment the runtime builds; a literal in a manifest field is reported as
[`W-SEC-004`](diagnostics.md#w-sec-004).

##### Credential gateway { #artifact-gateway }

A `gateway:` block on an artifact entry lets that artifact call a third-party API without holding
its key. The runtime keeps the key; the artifact sends plain HTTP to the address the runtime hands
it, and the runtime sends the request on to `gateway.endpoint` with the key attached.

```yaml
artifacts:
  - name: local/tool-web-search
    version: "0.1.0"
    runtime: tool
    gateway:
      endpoint: https://api.tavily.com
      api_key: ${TAVILY_API_KEY}
```

The fields are in the [`artifacts:` table](#field-artifacts). The block is read only from the
capsule manifest's artifact entry, never from the artifact's own bundled `murmur.yaml`. How the
key is presented comes from the artifact's bundled manifest, its
[`upstream_auth:`](#upstream-auth) block. An artifact whose entry declares
`gateway:` and whose manifest has no usable `upstream_auth:` refuses the launch with
[`E-RUN-025`](diagnostics.md#e-run-025); an artifact without `gateway:` needs no such block.

Which entries accept the block:

| Entry | `gateway:` |
|---|---|
| `runtime: tool` | Accepted |
| `runtime: hook` | Accepted |
| `runtime: driver` named by `inference.driver.artifact`, `transport: http` | Required |
| `runtime: driver` named by an [`inference.alternates`](#inference-alternates) entry, `transport: http` | Required, unless it is also the primary's driver |
| Any other `runtime: driver` entry, or any driver entry under `transport: process` | `E-MAN-003` |
| `runtime: skill` | `E-MAN-003` |

What the artifact sees and what the runtime does:

| Aspect | Behaviour |
|---|---|
| Environment | `MURMUR_GATEWAY_ENDPOINT`, set only for the artifact whose entry declares the block: `http://127.0.0.1:9` plus the path of `gateway.endpoint`, without a trailing `/`. A driver serving an agent-loop call also receives it as `MURMUR_INFERENCE_ENDPOINT`. |
| Request | A request to `127.0.0.1:9` is readdressed at `gateway.endpoint`'s scheme, host and port, keeping its own path and query; `https` upstreams get TLS. Every header named like [`upstream_auth.header`](#upstream-auth) is removed and exactly one is attached, rendered from the key. |
| Network grant | `gateway.endpoint` is the grant for these requests: they are not checked against `capabilities.network.allow` or the entry's own `capabilities.network`. Every other request from the artifact is checked as usual. An allow-list entry naming the upstream warns [`W-SEC-025`](diagnostics.md#w-sec-025). |
| Scope | Only the declaring artifact's own calls use its gateway. A request another artifact sends to `127.0.0.1:9` carries no key and is checked against the allow-list. |
| Spend | Only the gateways of the configured inference driver and of each [`inference.alternates`](#inference-alternates) driver are metered by [`inference.max_session_tokens`](#inference-max-session-tokens) and [`spend.machine_tokens_per_day`](config.md#spend). Every other gateway is unmetered and warns [`W-SEC-030`](diagnostics.md#w-sec-030) at launch and from `mur doctor`. |
| Rejection | A `401` from the upstream of the driver choice serving an agent-loop turn fails the task with [`E-RUN-027`](diagnostics.md#e-run-027). A `401` from any other gateway's upstream goes back to the artifact as the response, and is recorded in the trace; when it stood after the re-read, a tool call's [`artifact`](streaming-protocol.md#credential-refusal) frame carries `code` [`E-RUN-072`](diagnostics.md#e-run-072). |
| Trace | Each gateway is listed in [`session_start.gateways`](observability-schemas.md#session-trace-tracejsonl). |

###### `gateway.endpoint` validation { #gateway-endpoint-validation }

`gateway.endpoint` alone decides where the key is sent, so it is validated when the manifest is
parsed, before any capsule launches or any network call is made.

| Value | Result |
|---|---|
| `https://` with a host, optional port and path (`https://api.anthropic.com/v1`) | Accepted. The upstream must present a certificate for that host that chains to a public root; a server with a private-CA certificate fails with a TLS error and receives nothing |
| `http://` with host `localhost` or a loopback IP literal (`http://localhost:11434`, `http://127.0.0.1:8080`, `http://[::1]:8080`) | Accepted. `localhost` is resolved by the host running `mur` |
| `http://` with any other host, including `0.0.0.0`, private ranges and `[::ffff:127.0.0.1]` | Rejected: the key would cross a network unencrypted |
| Userinfo before `@` (`https://user:pass@api.example.com`, `https://api.example.com@127.0.0.1`) | Rejected. The URL's host is the part after `@`, so the second example addresses `127.0.0.1`; the message names that host |
| `${` anywhere (`https://${PROVIDER_HOST}/v1`) | Rejected: `gateway.endpoint` is not interpolated |
| A query or fragment (`https://api.example.com/v1?x=1`) | Rejected: each request keeps its own query |
| A schemeless or malformed value (`api.anthropic.com`, `"not a url"`) | Rejected |
| Any scheme other than `http`/`https` (`ftp://example.com`) | Rejected |

Each rejection is `E-MAN-003` naming `gateway.endpoint`, the artifact entry, the endpoint and the
reason.

The endpoint confines the key to its scheme, host and port. Within that origin:

- **The artifact chooses the path.** It sets the whole path and query of every request; the
  endpoint's path only seeds `MURMUR_GATEWAY_ENDPOINT`.
- **The response reaches the artifact.** An upstream path that echoes request headers back hands
  the key to the artifact. Bind keys only to API hosts.
- **Redirects are returned, not followed.** A `3xx` goes back to the artifact as the response, and
  the key is never sent to its `Location`.

###### `gateway.api_key` resolution { #gateway-api-key }

`api_key` accepts two forms:

| Form | Example |
|---|---|
| Credential reference | `api_key: ${ANTHROPIC_API_KEY}` |
| Literal string | `api_key: sk-ant-xxxx` |

Only `${UPPER_SNAKE_CASE}` is a reference. Anything else is a literal value.

`mur run` resolves a reference before any session directory exists:

| Order | Where | Rotation |
|---|---|---|
| 1 | A name the manifest's [`control.secrets`](#field-control) lists: injected by a controller | Read on every request; nothing else is consulted |
| 2 | An [`oauth.ANTHROPIC_API_KEY`](config.md#oauth) entry in `~/.murmur/config.yaml` | An access token refreshed while the capsule runs |
| 3 | `credentials.ANTHROPIC_API_KEY` in `~/.murmur/config.yaml`, when non-empty | Re-read while the capsule runs: a key replaced with `mur config set -g` is used on the artifact's next request |
| 4 | The environment variable `ANTHROPIC_API_KEY`, when non-empty | Read once at launch, with [`W-SEC-027`](diagnostics.md#w-sec-027) |
| — | None of these | `mur run` refuses with `E-MAN-003`, naming the artifact, `gateway.api_key`, `credentials.ANTHROPIC_API_KEY` and the variable; with [`required: false`](#gateway-required) it launches instead |

A literal is read once at launch, also with `W-SEC-027`. The re-read cadence, the single retry
after a `401`, and what removing an entry does are in [`credentials:`](config.md#credentials).
They apply to every gateway.

###### Optional credentials { #gateway-required }

`required: false` on the operator's entry lets a capsule launch without a key that no source holds:

```yaml
artifacts:
  - name: local/calendar
    version: 0.1.0
    runtime: tool
    gateway:
      endpoint: https://www.googleapis.com/calendar/v3
      api_key: ${GOOGLE_CALENDAR_TOKEN}
      required: false
```

| `gateway:` writes | Result |
|---|---|
| `api_key: ${NAME}`, no `required`, or `required: true` | Found nowhere refuses with `E-MAN-003` |
| `api_key: ${NAME}`, `required: false`, `NAME` resolves | Keyed from that source; `required` has no effect |
| `api_key: ${NAME}`, `required: false`, found nowhere | Launches with [`W-RUN-024`](diagnostics.md#w-run-024); every keyed request of the artifact fails with [`E-RUN-069`](diagnostics.md#e-run-069) and nothing reaches the upstream |
| `api_key: <literal>`, `required: false` | Accepted; a literal always resolves |
| `keyless: true` and `required` (any value) | `E-MAN-003` |
| `required` that is not a boolean | `E-MAN-003` naming `gateway.required` |
| `required: false` on a driver's entry (`runtime: driver`, or the one `inference.driver.artifact` names) | `E-MAN-003`. An [`inference.alternates`](#inference-alternates) driver whose key is missing is staged unavailable with [`W-RUN-003`](diagnostics.md#w-run-003) without it |
| `required: false`, no `api_key` and no `keyless` | [`E-CAP-018`](diagnostics.md#e-cap-018) |

`required` changes nothing about the [resolution order](#gateway-api-key): it decides only what
happens after every source missed. A `control.secrets` name or an `oauth.NAME` entry always
resolves. A credential found nowhere stays unresolved for the session: storing the key takes a
relaunch.

The opt-in is read only from the capsule manifest's entry. An artifact's bundled `murmur.yaml`
cannot make its credential optional: its `gateway:` block is never read, and
`auth.requirement: optional` is advice for `mur search` and `mur install`.

Each keyed gateway's credential, with `required` and where it resolves from, is listed by
[`mur run --explain-scope`](cli.md#mur-run) and recorded in
[`session_start.effective_grants.gateway_credentials`](observability-schemas.md#session-trace-tracejsonl).
`mur doctor` lists a variable whose every reference is an optional `api_key` as
`unset (optional)` with `W-RUN-024`, not `E-CAP-014`.

###### Keyless upstreams { #gateway-keyless }

An upstream that takes no key is declared with `keyless: true`, such as a local Ollama server
behind the inference driver:

```yaml
artifacts:
  - name: murmur/driver-openai
    version: "{{ v.murmur_driver_openai }}"
    runtime: driver
    gateway:
      endpoint: http://localhost:11434/v1
      keyless: true
```

| `gateway:` writes | Result |
|---|---|
| A non-blank `api_key` | Keyed: the runtime attaches the key |
| `keyless: true`, no `api_key` | Keyless: every header named like [`upstream_auth.header`](#upstream-auth) is removed and none is attached |
| `api_key` (any value, blank included) and `keyless: true` | `E-MAN-003` |
| `required` (any value) and `keyless: true` | `E-MAN-003` |
| No `api_key`, or one that is blank or null, without `keyless: true` | [`E-CAP-018`](diagnostics.md#e-cap-018) |

A loopback endpoint needs `keyless: true` like any other: the address is never read as a
declaration. A keyless artifact still needs its own [`upstream_auth:`](#upstream-auth) block
([`E-RUN-025`](diagnostics.md#e-run-025)), which names the header to remove. A keyless gateway is
recorded as `credential_source: "keyless"` in
[`session_start.gateways`](observability-schemas.md#session-trace-tracejsonl).

##### Local-source artifacts { #local-source-skills }

A skill or a tool can be sourced from a local path instead of the registry by setting `source:`.
Edit the folder, relaunch the capsule, and the change is live: no `mur build`, no `mur install`.

| Role | `source` names | `local_source` |
|---|---|---|
| `skill` | A skill folder, or a `SKILL.md` file | Default: `true` |
| `tool` | A folder holding the tool's `murmur.yaml` and the files its `requires_files:` names, the component among them | Must be declared `true` |

```yaml
artifacts:
  # a skill folder: SKILL.md and its supporting files
  - name: review-conventions
    source: ./skills/review-conventions/
    runtime: skill

  # a SKILL.md file
  - name: house-style
    source: ./skills/house-style/SKILL.md
    runtime: skill

  # a tool folder: murmur.yaml and the prebuilt .wasm its requires_files names
  - name: my-tool
    source: ./tools/my-tool
    local_source: true
    runtime: tool
    capabilities:
      filesystem:
        scope: work
```

Rules:

- **A `source:` entry is named by its bare name**, such as `house-style`. A scope says where an
  installed artifact came from, and a `source:` entry is not installed: `name: ana/house-style`
  with `source:` is refused with `E-MAN-003` and the hint `drop the scope: name it 'house-style'`.
- **`source:` is recognized on `runtime: skill` and `runtime: tool` entries.** On a `driver` or
  `hook` entry it is refused with `E-MAN-003`. `local_source: true` without `source:` is accepted
  on every role.
- **`local_source` gates `source:`.** When `local_source` is absent its value is derived from the
  role: `true` for `runtime: skill`, `false` for everything else. Declaring `local_source: false`
  on a skill opts it back out.
- **`version` is optional when `source` is set.** A local folder has no registry version, so the
  runtime substitutes the literal `local` wherever a version is shown (the installed-path label,
  the `MURMUR.md` listing, `mur doctor`). A `version` set anyway is ignored, and a warning is
  printed to stderr.
- **A relative path resolves against the manifest**: the folder holding `murmur.yaml`, or the
  installed package of a capsule run by name — see
  [Paths a manifest names](#manifest-relative-paths). Absolute paths are used as-is.
- **Never in `murmur.lock`.** A local-source entry is resolved fresh from disk on every `mur run`,
  needs no lock entry, and is skipped by `mur install`.

**Skills.**

- `source` may point at a skill folder or at a `SKILL.md` file, on the host or inside an installed
  capsule package.

    | `source` | Installed under `tools/<name>/` | Folder the front block `name` must equal |
    |---|---|---|
    | A folder | Its `SKILL.md` and every supporting file at its relative path, chosen by the rules [`mur build`](cli.md#skill-packaging-skill) packs a skill folder with | The folder |
    | A file | That file alone, as `SKILL.md`. The file must be named `SKILL.md` | The folder holding the file. A `SKILL.md` at an installed package's root has none and is refused |

    Beside them the runtime writes a generated `murmur.yaml`: the entry's name, its version,
    `runtime: skill`, and the front block's `description`, which the tool inventory and
    `MURMUR.md` show.

- `SKILL.md` is checked at launch by the [skill packaging](cli.md#skill-packaging-skill) rules
  of `mur build`, except `metadata.version`, which is not needed and not read. The entry's `name`
  is the tool name and is not compared with the front block's `name`.
- Everything downstream is identical to a registry skill: the files are installed under
  `tools/<name>/` in the session's [runtime directory](workdir.md#runtime-directory) and the skill
  is listed under `## Installed Skills` in `MURMUR.md`.

**Tools.**

- At every launch `mur run` packs the folder by the rules of a
  [standard `mur build`](cli.md#standard-build): `murmur.yaml` plus exactly the files
  `requires_files:` lists, the same path checks, and the same root `.wasm` selection. Nothing is
  compiled from source: the component must already be built.
- The packed tool then launches as an installed tool does: the native-payload refusal, the
  [WIT level](wit-levels.md) check, the compiled-form cache, and the tools worker. An unchanged
  folder packs to the same bytes, so the cache serves its compiled form; a replaced `.wasm` is
  compiled and runs at that launch.
- The tool's grant is the operator's entry: its `capabilities:` and `config:` blocks, as on any
  [tool entry](#tool-capabilities). A `capabilities:` block in the folder's own `murmur.yaml`
  grants nothing.
- The tool's description and input schema come from the folder's `murmur.yaml`, as an installed
  tool's come from its packed one.
- [`mur doctor`](cli.md#mur-doctor) packs the folder the same way and prints
  `✓  <name>@local   local source`, or a `✗` line with the code `mur run` would refuse it with.
  It does not compile the component, so a [WIT level](wit-levels.md) refusal shows only at
  `mur run`.
- A [`programs:` block](#artifact-programs) in the folder's `murmur.yaml` applies at launch, with
  two differences from an installed tool:
    - A pinned `download:` is never fetched, because `mur install` skips the entry. The program
      comes from the host, or from a copy the program store already holds.
    - `mur run --explain-scope` and `mur doctor` do not list the block's needs or downloads.
- A relative `source` in an installed capsule (`mur run --capsule`) is refused: a package holds
  files, not a folder to pack. Run the capsule from its project with `--manifest`, or install the
  tool and name it by version.

Failure modes (all exit non-zero before the workdir is created):

| Condition | Code | Message |
|---|---|---|
| `source` declared without `local_source: true` | `E-MAN-003` | `artifact '<name>' declares 'source:' but does not declare 'local_source: true' (runtime: <role>)` |
| `source` declared on a `driver` or `hook` entry | `E-MAN-003` | `artifact '<name>' declares 'source:' on 'runtime: <role>'; 'source:' is recognized only on 'runtime: skill' and 'runtime: tool' entries` |
| Skill `source` path does not exist | `E-IO-001` | `skill source path not found: <path>` |
| Skill `source` directory has no `SKILL.md` | `E-IO-001` | `skill source directory '<path>' contains no SKILL.md` |
| Skill `source` directory holds a symlink or a root `murmur-build.json` | `E-BLD-002` | `skill source refused: <what and where>` |
| `SKILL.md` breaks a front block rule, the skill's file is named `skill.md` in another casing, or a `murmur.yaml` sits beside `SKILL.md` | [`E-BLD-009`](diagnostics.md#e-bld-009) | `<path>: <rule>` |
| Tool folder does not exist, or holds no `murmur.yaml` | `E-IO-001` | `local tool '<name>' (<folder>): murmur.yaml not found at <folder>/murmur.yaml` |
| Tool folder lacks a file `requires_files:` names | `E-IO-003` | `local tool '<name>' (<folder>): missing required file '<file>' in <folder>` |
| Tool folder breaks another `mur build` rule | The code [`mur build <folder>`](cli.md#standard-build) gives | `local tool '<name>' (<folder>): <the mur build message>` |
| Relative tool `source` in an installed capsule | `E-MAN-003` | `tool '<name>' declares source '<path>', a path inside the installed capsule; a local tool is packed from a folder on the host` |

##### `inference.system_prompt_artifact` { #inference-system-prompt-artifact }

Names an artifact declared in `artifacts:`, by its entry's `name` as written, whose content is
read once at launch and bound as the system prompt, instead of being called on demand. For a
skill, the content is the body of its `SKILL.md`: the text after the front block's closing `---`
line, with leading blank lines removed. The named artifact must declare
`prompt_payload: true`, or default to it as `runtime: skill` does; naming an artifact where
`prompt_payload` is `false` fails with `E-MAN-003`. A skill bound this
way is excluded from the callable tool inventory, because it is already in the system prompt. See
[Shape agent behavior with a system prompt](../how-to/capsule-system-prompt.md#step-4-load-the-prompt-from-a-skill-artifact).

Overriding the prompt with [`mur run --system-prompt`](cli.md#mur-run) releases the named artifact
back into the callable inventory for that run, and `MURMUR.md` stops describing it as bound: it is
no longer in the system prompt, so there is nothing to double-inject.

#### `capabilities` { #field-capabilities }

| Field | Type | Required | Notes |
|---|---|---:|---|
| `capabilities.network.allow` | list<string> | no | Host/URL entries the capsule may reach — see [Network allow entries](#network-allow-entries) for the accepted forms. Governs IP destinations only, TCP and UDP alike. It has no effect on unix-domain sockets, which `capabilities.network.unix_sockets` governs separately, and none on `AF_NETLINK`/`AF_PACKET`, which are always refused. An empty or absent list means no IP destination is reachable. A non-empty list also grants the `capabilities.shell.allow` binaries read access to the host's [TLS trust store](containment.md#trust-store). Every port an entry implies is held by the session's egress proxy, so a server inside the capsule cannot listen on it — see [Held ports](containment.md#held-ports). |
| `capabilities.network.unix_sockets` | bool | no | Default: `false`. When false, the capsule's shell subprocess tree cannot create an `AF_UNIX` socket at all: `socket(AF_UNIX, ...)` fails with `EACCES`. Set `true` only if a shell tool genuinely needs a local daemon socket — the grant is capsule-wide, not a per-socket-path allowlist, so it re-exposes **every** unix socket the process can reach, `/var/run/docker.sock` (host root) included. No effect on non-Linux hosts, which have no kernel enforcement — see [`W-SEC-001`](diagnostics.md#w-sec-001). |
| `capabilities.peer_fetch.allow` | list<string> | see notes | Peers this capsule may redeem a [peer-file handle](resource-plane.md#peer-plane) against — see [`capabilities.peer_fetch`](#field-peer-fetch). Required and non-empty when the `peer_fetch:` block is present. Absent block means no fetching is possible and the `fetch-peer-file` tool does not exist. |
| `capabilities.filesystem.scope` | string | no | Relative scope under the workdir; see [Filesystem scope](#filesystem-scope). Omitted, the capsule sees the whole workdir. |
| `capabilities.filesystem.read_only` | list<string> | no | Workdir-relative subtrees the capsule may read but must not write, in the same vocabulary as `scope`. The runtime refuses, before dispatch, any tool call or shell command it can identify as writing one, records it as `protected_path_denied` and tells the model why. Omitted or `[]`, the whole workdir is writable. See [Read-only paths](#read-only-paths). |
| `capabilities.filesystem.workdir_exec` | bool | no | Default: `false`. When false, nothing the capsule writes into the work folder, its temporary folder or its home folder can be executed — under any name, including one that appears in `capabilities.shell.allow`. Set `true` only for compile-and-run workflows (the capsule builds a binary in its workdir and then runs it); doing so makes `shell.allow` unenforceable for anything inside the workdir, caps the capsule's achieved containment class at `advisory` on **every** host, and fires [`W-SEC-011`](diagnostics.md#w-sec-011) at staging. See [Executable workdirs](containment.md#field-workdir-exec). |
| `capabilities.shell.allow` | list<string> | no | Shell binaries the agent may invoke (e.g. `bash`); see [Shell allow](#shell-allow). |
| `capabilities.shell.strip_env` | list<string> | no | Glob patterns for env vars to strip from the subprocess environment (e.g. `AWS_*`). |
| `capabilities.shell.baseline_env` | list<string> | no | Glob patterns for env vars to keep after stripping (e.g. `PATH`). |
| `capabilities.shell.interpreter_runtime` | list<grant> | no | Widens an allowlisted binary's filesystem scope to specific host directories its import machinery needs outside the workdir (a path-based interpreter's stdlib). A recognised CPython or Perl interpreter needs none for its own import path — see [Derived interpreter runtimes](containment.md#derived-interpreter-runtime). Fires [`W-SEC-009`](diagnostics.md#w-sec-009) at staging. The directories are host-specific, so declaring them ties the capsule to one image's layout; where the command has a module form, allowlisting the interpreter and invoking the module through it stays correct across images — see [`E-CAP-006`](diagnostics.md#e-cap-006). |
| `capabilities.shell.interpreter_runtime[].binary` | string | yes | A binary that must already appear in `capabilities.shell.allow` — this widens filesystem access alongside an existing exec grant, it never grants exec. |
| `capabilities.shell.interpreter_runtime[].dirs` | list<dir> | yes | The host directories to grant; must name at least one. |
| `capabilities.shell.interpreter_runtime[].dirs[].path` | string | yes | An absolute host path (must start with `/`) outside the workdir. |
| `capabilities.shell.interpreter_runtime[].dirs[].list_dir` | bool | yes | `true` grants execute, read and directory listing; `false` grants execute and read only, so files are openable by exact name but the directory cannot be listed. Never inferred — must be written explicitly. |
| `capabilities.shell.staged_runtime` | list<grant> | no | Names a pinned host runtime tree to bind-mount read-only into a `sealed` capsule's composed root, so the interpreter is present inside the root rather than reachable outside it. Requires an effective `sealed` containment floor ([`E-CAP-004`](diagnostics.md#e-cap-004)), and is mutually exclusive per binary with `interpreter_runtime`. See [Staged runtime](containment.md#field-staged-runtime). |
| `capabilities.shell.staged_runtime[].binary` | string | yes | A binary that must already appear in `capabilities.shell.allow`, and must not also have a `capabilities.shell.interpreter_runtime` grant. This says where an existing exec grant's runtime comes from; it never grants exec. |
| `capabilities.shell.staged_runtime[].source_path` | string | yes | Absolute host path (must start with `/`) of an already-pinned runtime tree — a vendored toolchain directory, a baked-in conda env. Not resolved, discovered or version-sniffed by the runtime, and not required to exist on the machine that merely *parses* the manifest. |
| `capabilities.shell.staged_runtime[].pin` | string | yes | Non-empty, opaque identifier of which build the tree is. Never inferred: it exists so a human can compare the declared pin across two hosts and confirm the same runtime shipped to both. |
| `capabilities.env.allow` | list<string> | no | Host env var names a WASM component (capsule, tool or driver) may observe. Omitted or `[]` grants nothing beyond the runtime's own `MURMUR_*` injections. |
| `capabilities.limits.memory_bytes` | integer | no | Cap on how much memory a component may allocate, in bytes. Default: 536870912 (512 MiB). Must be > 0. |
| `capabilities.limits.table_elements` | integer | no | Cap on a component's table growth, in elements. Default: 100000. Must be > 0. |
| `capabilities.limits.instances` | integer | no | Cap on the number of component instances one call may create. Default: 1000. Must be > 0. |
| `capabilities.limits.deadline_seconds` | integer | no | Wall-clock budget for a single component call, in seconds. Default: 600 for a capsule, tool or driver call; 30 for a hook lifecycle call. An explicit value overrides both defaults, hooks included. A hook's own entry can set its deadline ahead of this value — see [Hook capabilities](#hook-capabilities). Must be > 0. |
| `capabilities.resources.max_processes` | integer | no | `RLIMIT_NPROC` headroom for a subprocess with no cgroup scope: the account's count at that spawn plus this value, in threads on Linux and processes on macOS. No effect on Linux when the subprocess runs in a cgroup scope, where `cgroup_pids_max` is the bound. Each running command counts one task more than its own: its [relay](containment.md#capsule-proc). Default: 128. Must be > 0. See [`max_processes` by platform](resource-limits.md#max-processes-headroom). |
| `capabilities.resources.max_open_files` | integer | no | `RLIMIT_NOFILE` hard ceiling on each subprocess. Default: 1024. Must be > 0. |
| `capabilities.resources.max_file_size_bytes` | integer | no | `RLIMIT_FSIZE` hard ceiling — largest single file a subprocess may write, in bytes. Default: 4294967296 (4 GiB). Must be > 0. |
| `capabilities.resources.cpu_seconds` | integer | no | The CPU time, in CPU-seconds, after which each subprocess gets `SIGXCPU`, and `SIGKILL` one second later. Default: not set — no CPU-time limit; a subprocess keeps the `RLIMIT_CPU` `mur` was started with. Must be > 0. |
| `capabilities.resources.memory_bytes` | integer | no | `RLIMIT_AS` (Linux) hard ceiling on each subprocess's address space, in bytes: what a process reserves, not what it uses, so it breaks V8 (`node`) and the JVM well below their real memory use. Cap RAM with `cgroup_memory_bytes` instead; `68719476736` (64 GiB) runs `node`, and a lower limit for `node` draws [`W-RUN-010`](diagnostics.md#w-run-010) — see [`memory_bytes` and `cgroup_memory_bytes`](resource-limits.md#address-space-and-memory). Default: 34359738368 (32 GiB), 128 MiB for each task the default `cgroup_pids_max` allows. Must be > 0. macOS maps this to `RLIMIT_DATA`, which its kernel does not enforce — see the [platform note](resource-limits.md#host-resource-limits). |
| `capabilities.resources.cgroup_memory_bytes` | integer | no | cgroup v2 `memory.max` — aggregate memory across the whole subprocess tree, in bytes, and separately across the guest workers: each of the two cgroups carries this value on its own, and `mur` is outside both ([what the cgroup limits bound](resource-limits.md#cgroup-placement)). Swap is bounded too: each cgroup's `memory.swap.max` is `0`, so a tree over this ceiling is OOM-killed rather than pushed out to swap. Default: 4294967296 (4 GiB). Must be > 0. Linux only. On a kernel that exposes no `memory.swap.max`, swap is not bounded and [`mur doctor`](cli.md#mur-doctor) says so. |
| `capabilities.resources.cgroup_pids_max` | integer | no | cgroup v2 `pids.max` — aggregate task count across the whole subprocess tree, and separately across the guest workers, whose threads count: all three take up to 48 ([what the cgroup limits bound](resource-limits.md#cgroup-placement)). Each running command counts one task more than its own: its [relay](containment.md#capsule-proc). Default: 256. Must be > 0. Linux only. |
| `capabilities.resources.cgroup_cpu_percent` | integer | no | cgroup v2 `cpu.max` quota as a percentage of one core (200 = two cores' worth), on the subprocess tree and separately on the guest workers ([what the cgroup limits bound](resource-limits.md#cgroup-placement)). Default: not set — no CPU cap; each cgroup's `cpu.max` stays at the kernel's `max`. Must be > 0. Linux only. |
| `capabilities.resources.cgroup_io_bytes_per_sec` | integer | no | cgroup v2 `io.max` read+write throughput on the workdir's backing device, in bytes/sec, on the subprocess tree's session cgroup only, not on the guest workers ([what the cgroup limits bound](resource-limits.md#cgroup-placement)). Default: 104857600 (100 MiB/s). Must be > 0. Linux only, best-effort — a workdir whose backing device cannot be resolved (overlayfs, tmpfs, device-mapper) reports [`io_max.status: unavailable`](resource-limits.md#io-max-report) with [`W-SEC-021`](diagnostics.md#w-sec-021) and keeps its other limits on the scope. |
| `capabilities.resources.workdir_max_bytes` | integer | no | Ceiling on the work folder, the [session's temporary folder](containment.md#temp-folder) and its [home folder](containment.md#home-folder) together, in bytes, checked about four times a second and once more before the session's final status is decided; crossing it ends the session with `E-RUN-013`, never `ok`. See [Size ceiling](workdir.md#work-folder-ceiling). Default: 10737418240 (10 GiB). Must be > 0. Every platform. |
| `capabilities.containment` | `advisory \| scoped \| sealed` | no | Minimum containment class this capsule requires, in ascending strength. Omitted, the capsule states no requirement — see [Containment class](containment.md#field-containment). Capsule-wide only; declaring it on a per-artifact entry has no effect and warns at staging — [What bounds a WASM artifact](containment.md#artifact-boundary) names the grant that scopes one artifact. |
| `capabilities.conversation.read` | bool | no | Grant of the `murmur:conversation/read` import, applied **per hook only**. Declaring it in this capsule-wide block reaches nothing — no artifact can read the conversation record — and prints [`W-SEC-016`](diagnostics.md#w-sec-016) at staging. Put it on the hook entry that needs it: [Hook capabilities](#hook-capabilities). |
| `capabilities.state.store` | string | no | Durable store name, applied **per artifact only**. Declaring it in this capsule-wide block reaches nothing — no store is created and no `state` directory is mounted — and prints [`W-SEC-014`](diagnostics.md#w-sec-014) at staging. Put it on the tool, driver or hook entry that needs it: [Tool and driver capabilities](#tool-capabilities), [Hook capabilities](#hook-capabilities). See [Durable state](workdir.md#state-store). |
| `capabilities.plan.submit` | bool | see notes | Default: absent, which is deny. `true` puts the [runtime-provided tool](runtime-provided-tools.md) `submit-plan` in the capsule's inventory; a capsule that declares nothing is not offered it. Required when the `plan:` block is present — a block that omits it is refused at parse. It grants no reach of its own: every step of a plan runs through this capsule's own tools, `capabilities.shell.allow` and `capabilities.spawn.allow`. See [Plans](plans.md). `mur run --explain-scope` reports it as `plan submit`. |
| `capabilities.session_status.read` | bool | see notes | Default: absent, which is deny. `true` puts the [runtime-provided tool](runtime-provided-tools.md) [`session-status`](runtime-provided-tools.md#session-status) in the capsule's inventory; a capsule that declares nothing is not offered it. Required when the `session_status:` block is present — a block that omits it is refused at parse. Capsule-wide only — declaring it on an `artifacts[]` entry is refused at parse. The session's deadline and its deadline notice hold with or without it. See [`capabilities.session_status`](#capabilities-session-status). |
| `capabilities.install.skill` | list<string> | see notes | Default: absent, which is deny. Skills that a pull — `manage.pull`, or the [`pull-artifact`](runtime-provided-tools.md#pull-artifact) tool — may install into a running session, as [install entries](#install-entries): an exact full name, `<scope>/*`, `<scope>/<prefix>*`, or `*`. A skill is an artifact whose payload is a `SKILL.md`, plus any supporting files packed beside it, which install read-only and not executable under `tools/<name>/`. Capsule-wide only — declaring `install` on an `artifacts[]` entry is refused at parse. The same entries let `manage.remove` and `remove-artifact` uninstall a skill the capsule pulled. With both install lists empty or absent, every pull and every removal is refused. See [`capabilities.install`](#field-install). `mur run --explain-scope` reports it as `install skill`, and `trace.jsonl`'s `session_start` carries it as `effective_grants.install_skill`. |
| `capabilities.install.tool` | list<string> | see notes | Default: absent, which is deny. Tools that a pull may install, as [install entries](#install-entries). A pulled tool joins the dispatch allowlist. The same entries let a removal uninstall a tool the capsule pulled. Drivers and hooks are never pullable or removable, under any entry. At least one of `skill` and `tool` must be non-empty when the `install:` block is present — an empty block is refused at parse. Capsule-wide only. `mur run --explain-scope` reports it as `install tool`, and `trace.jsonl`'s `session_start` carries it as `effective_grants.install_tool`. |
| `capabilities.install.from` | `[stores] \| [stores, sources]` | no | Where a pull finds what it installs. Default: `[stores]`, the project store then the global store. `[stores, sources]` (in either order) also fetches a version no store holds from the GitHub source of the artifact's scope; the runtime fetches it, records the owner id in `murmur.lock` and writes it to no store. An empty list, a list without `stores`, a duplicate and any other value are refused with `E-MAN-003`. `mur run --explain-scope` and `mur doctor` report it as `install from`, and `trace.jsonl`'s `session_start` carries it as `effective_grants.install_from`. A spawned child declaring `sources` under a parent without it is refused. |
| `capabilities.harness.paths` | list<grant> | no | `transport: process` only. Host directories this capsule grants its process harness, beyond what its class gives every command — see [`capabilities.harness`](#capabilities-harness). Each entry is a `{path, access}`. Default: absent, which grants the harness no path. A grant reaches the process harness and what it runs, never a shell command. Capsule-wide only; declaring it on an `artifacts[]` entry is refused at parse, and declaring it on a capsule whose transport is not `process` is refused at staging with [`E-CAP-021`](diagnostics.md#e-cap-021). `mur run --explain-scope` reports it under `Process harness`, and `trace.jsonl`'s `session_start` carries it as `effective_grants.harness`. |
| `capabilities.harness.paths[].path` | string | yes | A host directory below `~/` (the home of the account `mur` runs as) or below `/`. Refused at parse: `/`, `~` or `~/` alone, a relative path (`~user/…` and `$VAR/…` are relative), and a `.`, `..` or empty (`//`) segment. |
| `capabilities.harness.paths[].access` | `read \| read-write` | yes | What the harness may do there. No default: a capability is never inferred. |
| `capabilities.spawn.allow` | list<string> | no | Full names, `<scope>/<name>`, of the capsules this capsule may spawn as sub-capsules. A bare name is refused with `E-MAN-003`, and so are two entries with the same bare part, because `delegate-task` offers each capsule to the model by its bare part. `mur-roost` matches each spawn request's capsule name against this list and refuses a name that is absent from it — see [Per-session allow lists](roost-api.md#per-session-allow-lists) for the worked example. `capabilities.shell.allow` governs the executables the capsule runs itself. A non-empty list means the capsule has a subprocess tree, so it is bound by `capabilities.resources` and needs a network namespace on Linux ([`E-CAP-005`](diagnostics.md#e-cap-005)). It also means the session registers with `mur-roost` at launch, so the daemon holds the ceiling it referees against: with no daemon reachable at `MURMUR_ROOST_URL` the launch is refused with [`E-RUN-019`](diagnostics.md#e-run-019). A non-empty list is also what puts the [runtime-provided tool](runtime-provided-tools.md) `delegate-task` in the capsule's inventory, with the bare part of each name as the tool's `capsule` argument — see [The delegation tool](roost-api.md#the-delegation-tool). A capsule that declares none is offered no such tool. How deep a chain of delegations may go and how many children one session may hold at once are the daemon's, not this field's — see [Delegation bounds](roost-api.md#delegation-bounds). `mur run --explain-scope` reports it as `spawn allow`, and `trace.jsonl`'s `session_start` carries it as `effective_grants.spawn_allow`. |
| `capabilities.spawn.workdir_snapshot` | list<string> | no | Default: `[]`. Full names from `capabilities.spawn.allow` whose every delegation — from `delegate-task`, `dispatch-task` or a plan `capsule` step — starts the child in a copy of this capsule's work folder as it stands when the delegation is made, instead of an empty folder. The child reads, runs and writes the copy; nothing it writes reaches this capsule's work folder, and this capsule receives only its answer. Each entry is refused with `E-MAN-003` when it is a bare name, is listed twice, or is absent from `capabilities.spawn.allow`. The copy counts against the child's own `capabilities.resources.workdir_max_bytes`: a work folder larger than that fails the delegation before the child starts. See [Workdir snapshot](roost-api.md#workdir-snapshot). `mur run --explain-scope` reports it as `spawn workdir snapshot`, and `trace.jsonl`'s `session_start` carries it as `effective_grants.spawn_workdir_snapshot`. |
| `capabilities.spawn.dispatch` | bool | no | Default: `false`. `true` adds the [runtime-provided tool](runtime-provided-tools.md) `dispatch-task` beside `delegate-task`: it hands a task to a sub-capsule that works on after the task that dispatched it has ended, and the outcome arrives as a new task in the same conversation — see [Dispatching a task](roost-api.md#dispatch-task). Refused with `E-MAN-003` when it is not `true` or `false`, and when it is `true` with an empty or absent `capabilities.spawn.allow`. A launch with `true` that does not run `lifecycle.task_acceptance: queue` with `lifecycle.after_task: sleep` is refused with [`E-RUN-074`](diagnostics.md#e-run-074). `mur run --explain-scope` prints `spawn dispatch:   yes` when it is `true`, and `trace.jsonl`'s `session_start` carries it as `effective_grants.spawn_dispatch`. |

A `capabilities.network.allow` host that fails DNS resolution at launch is skipped rather than
treated as an error: the run proceeds with that host contributing no addresses to the launch-time
IP allowlist a shell subprocess falls back to when it reaches a destination by address rather than
by name. This only ever shrinks what a shell binary can reach. When the failure was a resolver that
did not answer within five seconds — as opposed to a name that does not exist — the runtime says so
on stderr and carries on:

```
[capsule-runtime] warning: the network allowlist host 'api.example.com' could not be resolved at
launch: the resolver did not answer within 5s (a subprocess reaching it by literal address is
denied for this run)
```

Each unresolvable host costs up to that five seconds at launch. Names are still resolved for the
capsule while it runs, so a host named here stays reachable *by name* whatever happened at launch;
see [Capsule name resolution](containment.md#capsule-name-resolution). Malformed host *syntax*, as
opposed to a resolution failure, is still rejected outright with
[`E-CAP-001`](diagnostics.md#e-cap-001).

A WASM component never inherits the host process's environment. `capabilities.env.allow` is the only
way to expose a host variable. A declared-but-unset host variable is omitted rather than reported.
A declared name is judged by name alone:

| The name | Result |
|---|---|
| Matches a credential backstop pattern (see [Lock down a capsule's capabilities](../how-to/lock-down-capsule.md#step-2-manage-the-subprocess-environment) for the list) or a `capabilities.shell.strip_env` pattern | The capsule is refused with [`E-CAP-016`](diagnostics.md#e-cap-016) |
| Credential-shaped: contains `api_key`, `token`, `secret` or `password`, or has a segment such as `KEY`, `PASS`, `CREDENTIALS`, `DSN` or `AUTH` | Reaches every WASM component, reported once by [`W-SEC-024`](diagnostics.md#w-sec-024), which lists the full rule |
| Anything else | Reaches every WASM component |

The field governs WASM components and capsules delegated to through
[`capabilities.spawn.allow`](#field-capabilities) — never the capsule process itself, which is
started by the operator's own shell and inherits that shell wholesale. So a root capsule needs no
`env.allow` entry for a variable only its own process reads; the field is about what the capsule
hands onward.

The runtime omits an unset name at launch rather than refusing it, so a run reaches the delegation
before an absent variable shows itself. [`mur doctor`](cli.md#mur-doctor) reports the whole
`spawn.allow` closure's requirement ahead of a run, marking every declared name set or unset — by
name only, never by value.

#### Process environment { #process-environment }

A process the runtime starts on the host — a `transport: process` harness, a shell command or a
program a WASM tool runs — begins with an empty environment and receives the variables below, in order. A later
row wins over an earlier one for the same name. A WASM component receives only what
`capabilities.env.allow` declares, as described above.

A [`transport: process`](#transport-process) harness:

| Order | Source | Variables |
|---|---|---|
| 1 | `capabilities.env.allow` | The host's value of each declared name the host sets, after the credential backstop |
| 2 | The driver's launch plan | Each name its `env-set` lists |
| 3 | The host account | `USER` and `LOGNAME`, each with the host's value when the host sets it and absent when it does not. No `env.allow` entry or launch plan names a different account. [`harness_start`](observability-schemas.md#harness-records)'s `account_env_unset` lists the names the host did not set |
| 4 | The session | `MURMUR_RUNTIME_DIR`, the session's [runtime directory](workdir.md#runtime-directory), and `MURMUR_RECORDS_DIR`, its [records directory](workdir.md#records-directory) |

The harness's version check runs with rows 1 and 3 only.

A shell tool call, a plan's `shell` step, or a program a WASM tool runs through `murmur:process`:

| Order | Source | Variables |
|---|---|---|
| 1 | Baseline | The host's value of each of `PATH`, `HOME`, `USER`, `LOGNAME`, `LANG`, `LC_ALL`, `CARGO_HOME`, `RUSTUP_HOME` and `TERM` the host sets |
| 2 | The session's identity | A shell tool call in a session with `inference:` only: `MURMUR_CAPSULE_NAME`, `MURMUR_CAPSULE_VERSION`, `MURMUR_SESSION_ID`, `MURMUR_CAPSULE_URL` and the [`MURMUR_INFERENCE_*` variables](murmur-artifacts.md#driver-environment) |
| 3 | `capabilities.shell.baseline_env` | The host's value of each listed name the host sets |
| 4 | Credential backstop and `capabilities.shell.strip_env` | Removes every name that matches a [credential pattern](../how-to/lock-down-capsule.md#step-2-manage-the-subprocess-environment) or a `strip_env` pattern, baseline names such as `USER` and `LOGNAME` included |
| 5 | The session's home folder | `HOME` and `USERPROFILE`, both the session's [home folder](containment.md#home-folder), `home/` in its records directory, never the host's home |
| 6 | The session | `MURMUR_RUNTIME_DIR` and `MURMUR_RECORDS_DIR`, as for the harness |
| 7 | The session's temporary folder | `TMPDIR`, `TMP` and `TEMP`: `/tmp` where the session maps `/tmp` onto its [temporary folder](containment.md#temp-folder), and the folder's absolute path where it does not. No earlier row sets them, `capabilities.shell.baseline_env` included |

The `Shell environment` block of [`mur run --explain-scope`](cli.md#mur-run) names the variables
rows 1, 3, 4, 5, 6 and 7 pass through, remove or set for the project, and never their values.

A delegated child `mur` starts from an empty environment and receives the parent's `USER` and
`LOGNAME` beside its `PATH` and `HOME`, each only when the parent holds it.
[The child's environment](roost-api.md#the-childs-environment) lists every variable it receives.

#### `capabilities.plan` { #field-plan }

Grants the capsule's agent one [runtime-provided tool](runtime-provided-tools.md), `submit-plan`,
which runs a plan of steps and returns every step's result in one reply. The plan JSON format is
[Plans](plans.md).

```yaml
capabilities:
  plan:
    submit: true
```

`submit` is never inferred: a `plan:` block that omits it is a parse error naming
`capabilities.plan.submit`, and `submit: false` is the same grant as an absent block.

The grant is capsule-wide. Declaring it on a per-artifact entry reaches nothing — a plan is
submitted by the agent, not by an artifact.

A plan opens no path this capsule does not already have. Each step is dispatched by the session
that submitted it: a `tool` step reaches the tools in the capsule's own inventory, a `shell` step
the binaries in `capabilities.shell.allow`, and a `capsule` step the names in
`capabilities.spawn.allow`. What the grant changes is how much of that one model turn can reach
without another turn in between.

#### `capabilities.session_status` { #capabilities-session-status }

Grants the capsule's agent one [runtime-provided tool](runtime-provided-tools.md),
[`session-status`](runtime-provided-tools.md#session-status), which reports the time the session
has run and has left, its turns, context, tokens and spend.

```yaml
capabilities:
  session_status:
    read: true
```

| Declared | Effect |
|---|---|
| `read: true` | The tool is in the inventory on both transports, and `session_start`'s `tools_declared` lists it |
| `read: false`, or no `session_status:` block | No tool: the model is not offered it, and a call naming it anyway is refused naming `capabilities.session_status.read` |
| `session_status:` without `read:` | Refused at parse with [`E-MAN-003`](diagnostics.md#e-man-003): a capability is never inferred |
| On an `artifacts[]` entry | Refused at parse with `E-MAN-003`: the grant is capsule-wide |
| On a capsule with no `inference:` block | No effect: a script capsule has no agent to offer the tool to |

The grant decides only whether the tool exists. A session's
[deadline](cli.md#mur-run-deadline), its [deadline notice](runtime-provided-tools.md#deadline-notice)
and the counts the tool reads run with or without it.

#### `capabilities.install` { #field-install }

Grants a capsule permission to install skills and tools while the session runs, and to
uninstall them again:

| Capsule | Pulls with | Removes with |
|---|---|---|
| A script capsule | [`murmur:artifact-manager/manage.pull`](wit-interfaces.md#murmurartifact-managermanage) | [`manage.remove`](wit-interfaces.md#manage-remove) |
| An agent capsule, `transport: http` | The [`pull-artifact`](runtime-provided-tools.md#pull-artifact) tool | The [`remove-artifact`](runtime-provided-tools.md#remove-artifact) tool |

Under `transport: process` the block is refused at parse with `E-MAN-003`: the harness owns its
tool list, so a pulled artifact could never reach it. Both paths make the same checks.

```yaml
capabilities:
  install:
    skill: [ana/code-review, "ana/style-*"]
    tool: [local/jq]
    from: [stores, sources]
```

| Key | Admits |
|---|---|
| `skill` | Artifacts whose payload is a `SKILL.md`, declared `runtime: skill` |
| `tool` | Artifacts whose payload is a WASM component, declared `runtime: tool` |

An artifact matches only the list for its own kind: `skill: ["*"]` admits no tool. A `driver` or
`hook` is refused under every entry, and so is an artifact whose declared role does not match its
payload.

A pull resolves from the project artifact store, falling back to the global store under
`~/.murmur`: what [`mur install`](cli.md#mur-install) or [`mur publish`](cli.md#mur-publish) has
already placed on this host. With `from: [stores, sources]`, a version neither store holds is
fetched from the scope's [source](config.md) with the checks `mur install` makes, and pinned in
`murmur.lock` with the scope's owner id; no store gains it. Only a scope the host's
[`registry.scopes.allow`](config.md#allowed-scopes) allows is fetched from: the install entries
cannot widen it. A pull names a full artifact name and
a version that is a single path segment; a bare name, a `github:` reference, a path, or a version
containing `/` or `..` is refused. A pull with no version takes the newest version, by semver
precedence, that fits the [WIT level](wit-levels.md#fit) this `mur` serves; on a tie the store wins. A version that does not fit is refused with
[`E-WIT-LEVEL-001`](diagnostics.md#e-wit-level-001), naming the newest that does.

A pulled artifact runs on this capsule's own grants. A pulled tool joins the dispatch allowlist,
so it can be called; it gains no per-artifact capabilities and no gateway, and the
`capabilities:` block in its own bundled `murmur.yaml` is ignored. It is marked untrusted in the
tool list and its results are fenced — see [Artifact origin](../concepts/access-control.md#artifact-origin).

`manage.remove` uninstalls only an artifact the capsule pulled:

| Artifact | `manage.remove`, `remove-artifact` |
|---|---|
| Pulled, and pinned in `murmur.lock` as `origin: runtime` | Removed |
| Declared in this `murmur.yaml`'s `artifacts:` | Refused, whatever its pin origin |
| Pinned in `murmur.lock` as `origin: operator` | Refused |
| A `hook` or a `driver` | Refused |

A capsule spawned through [`capabilities.spawn.allow`](#field-capabilities) holds only the
`install` block its own manifest declares. `mur-roost` refuses a child whose entries its parent's
do not cover, or that declares `from: [stores, sources]` under a parent that does not — see
[Spawn envelope](roost-api.md#spawn-envelope).

#### `capabilities.harness` { #capabilities-harness }

Grants a `transport: process` capsule's harness host directories beyond what its class gives every
command. A process driver's `describe().harness-needs` (see
[`murmur:driver`](wit-interfaces.md#process-harness-needs)) names what its harness needs — the
directories it reads and writes, and the hosts it connects to. The driver declares; the manifest
allows:

```yaml
capabilities:
  harness:
    paths:
      - { path: ~/.config/the-harness, access: read }
      - { path: ~/.local/state/the-harness, access: read-write }
  network:
    allow: [api.the-harness.example]
```

| Need the driver declares | Allowed by |
|---|---|
| A path | A `capabilities.harness.paths` entry naming that directory or an ancestor of it, with access at least the need's (`read-write` ≥ `read`) |
| A host | A `capabilities.network.allow` entry that admits it |
| An environment variable (`required-env`) | A `capabilities.env.allow` entry ([`E-CAP-019`](diagnostics.md#e-cap-019)) |

What is granted is the driver's path at the driver's access, never the wider manifest entry, and
never with `Execute`. A granted path goes through the same host-folder checks as an operator
[`host_paths`](config.md) entry — not a system path, not read-write over murmur's home
`~/.murmur`, not inside the work folder — and must resolve under the entry that allows it, so a
symlink cannot lead a grant out of it. A path allowed but absent on this host is reported `missing`
and the launch continues. A need the manifest does not allow refuses the launch with
[`E-CAP-021`](diagnostics.md#e-cap-021), naming every such need; nothing is spawned.

`capabilities.harness` is capsule-wide only and valid only on `transport: process`: declaring it on
an `artifacts[]` entry is refused at parse, and declaring it on another transport is refused at
staging. The harness itself runs under the capsule's class — see
[Containment, the process harness](containment.md#process-harness).

#### `capabilities.peer_fetch` { #field-peer-fetch }

Names the peers this capsule may redeem a [peer-file handle](resource-plane.md#peer-plane) against.
Declaring it gives the agent one
[runtime-provided tool](runtime-provided-tools.md), `fetch-peer-file`.

It sits beside `capabilities.network` rather than inside it because fetching a peer's bytes lands a
file in this capsule's own workdir: that is an ingestion path, and therefore a prompt-injection
surface, which deserves its own operator control.

`allow` uses the same syntax and the same matcher as
[`capabilities.network.allow`](#network-allow-entries), and is a **separate list**:

- Declaring a destination here does not widen `capabilities.network.allow`.
- A destination in `capabilities.network.allow` is not redeemable unless it also appears here.

An empty `allow: []` is a parse error rather than a silent deny — `E-MAN-003`, naming
`capabilities.peer_fetch.allow`. The check runs before any connection is opened, so a refused peer
is never contacted.

#### `network` { #field-network }

| Field | Type | Required | Notes |
|---|---|---:|---|
| `network.internal_port` | integer | no | The port the capsule's A2A HTTP server binds. When set, the runtime binds exactly that port and fails with `E-RUN-010` if it is already in use. When omitted, the OS assigns a free port. [`mur run --port`](cli.md#mur-run) overrides it. Either way the bound port is the one `mur run` prints and the one `MURMUR_CAPSULE_URL` carries. |
| `network.authentication` | object | no | Makes the A2A door refuse every caller that presents no token this session minted. Default: absent, a public door that answers every caller that reaches the port. See [`network.authentication`](#field-network-authentication). |

The top-level `network:` block configures the capsule's A2A door. It is unrelated to
[`capabilities.network`](#network-allow-entries), which is where the capsule itself may connect.

##### `network.authentication` { #field-network-authentication }

| Field | Type | Required | Notes |
|---|---|---:|---|
| `network.authentication.scheme` | `bearer` | yes | How a caller authenticates: `Authorization: Bearer <token>`. `bearer` is the only value; any other is `E-MAN-003`. |
| `network.authentication.credentials` | map of name → object | no | Default: none. Each entry mints one more token beside the operator token, reaching only its `scopes`. |
| `network.authentication.credentials.<name>` | object | — | `<name>` matches `^[a-z][a-z0-9_-]{0,31}$`. `operator` is reserved. |
| `network.authentication.credentials.<name>.scopes` | list<string> | yes | Non-empty. Each entry once, from the scopes below. |

The runtime mints one `operator` token holding every scope, and one token per declared credential.
[`mur run`](cli.md#mur-run) prints them. A credential exists to hand out less than the operator
token.

| Scope | Reaches |
|---|---|
| `SendMessage` | Starting a task with `SendMessage` |
| `SendStreamingMessage` | Starting or continuing a task with `SendStreamingMessage`; the connection carries [that task's events](streaming-protocol.md#endpoints) while it is open |
| `murmur.WatchSession` | [Watching every task](agent-card.md#watch-session) on the session, including the text of the messages other callers sent |
| `GetTask` | Reading a task the credential started |
| `ListTasks` | Listing the tasks the credential started, a page at a time |
| `CancelTask` | Cancelling a task the credential started |
| `SubscribeToTask` | Streaming the rest of a live task the credential started |
| `murmur.StopSession` | [Cancelling every task](agent-card.md#stop-session) on the session and reporting the residue, and with `exit`, ending the `mur run` process |
| `murmur.MarkDelivered` | [Marking how much of a reply](agent-card.md#mark-delivered) the person received, on a task the credential started |
| `resources/files` | The [operator resource plane](resource-plane.md#operator-plane) under `/resources/files` |

A scope names a method. A declared credential's token reaches only the tasks a request carrying it
started; the `operator` token reaches every task. `murmur.WatchSession` and `murmur.StopSession`
reach every task whoever holds them — see [Agent Card: Who sees a task](agent-card.md#task-access).
`GetExtendedAgentCard` takes no scope: every valid token reaches it. What the door answers each
caller, and the public and extended cards, are in [Agent Card: Security](agent-card.md#security).

A scope that is a retired name of a door method is refused with
[`E-MAN-003`](diagnostics.md#e-man-003), and the hint names the scope to write in its place:

| Retired scope | Write instead |
|---|---|
| `message/send` | `SendMessage` |
| `message/stream` | `SendStreamingMessage` |
| `tasks/get` | `GetTask` |
| `tasks/cancel` | `CancelTask` |
| `agent/getAuthenticatedExtendedCard` | Nothing: remove it. Every valid token may call `GetExtendedAgentCard` |
| `stream/watch` | `murmur.WatchSession` |
| `session/stop` | `murmur.StopSession` |

See [Agent Card: Migrating from A2A 0.3](agent-card.md#migrating-a2a-0-3).

A capsule declaring both `network.authentication` and a non-empty `capabilities.spawn.allow` is
refused with `E-MAN-003`: a delegated child posts its outcome to its parent's door, and a child
cannot be issued a token for that door.

#### `inference` { #field-inference }

The `inference` block is optional; a capsule with no inference block runs its tools without a
model. These fields are read under both transports:

| Field | Type | Required | Notes |
|---|---|---:|---|
| `inference.transport` | `http \| process` | no | Default: `http`. `http` routes every call through a WASM driver artifact; `process` runs a harness CLI as a subprocess. See [Inference configuration](#inference-config). |
| `inference.max_turns` | integer | no | Maximum LLM inference calls per task. Default: no cap. Must be > 0. A hook's counted `run-inference` call is one of them: it is in `task_end.turns`, and an attempt [reopened](../concepts/session-loop.md#task-reopening-commit_policy-reopen-task) after it is handed only the turns the task has left. See [Turn cap](#inference-max-turns). |
| `inference.system_prompt` | string | no | Text injected verbatim as the `system` parameter on every inference call. At most one of `system_prompt`, `system_prompt_file` and `system_prompt_artifact` may be set. Default when none is set: `instructions.md` beside `murmur.yaml`, if present — see [Default system prompt](#default-system-prompt). |
| `inference.system_prompt_file` | string | no | Path to a file whose content is injected as the system prompt. A relative path resolves against the manifest — see [Paths a manifest names](#manifest-relative-paths). Default: none, or `instructions.md` as the [default system prompt](#default-system-prompt). |
| `inference.system_prompt_artifact` | string | no | The `name`, as written, of an artifact declared in `artifacts:` whose payload is bound as the system prompt — see [`inference.system_prompt_artifact`](#inference-system-prompt-artifact). Default: none. Setting it turns off the [default system prompt](#default-system-prompt). |
| `inference.instruction_files` | list of strings | no | Default: none. Files in the work folder appended to the system prompt at launch, each as one labelled block after the manifest's own prompt. Each entry must be a relative path with no `..` component; an empty, absolute or escaping entry fails with `E-MAN-003`. See [`inference.instruction_files`](#inference-instruction-files). |

These fields are read under `transport: http`. Setting any of them except `inference.model`,
`inference.effort` and `inference.thinking` under `transport: process` is a manifest error:

| Field | Type | Required | Notes |
|---|---|---:|---|
| `inference.model` | string | yes | Model identifier passed to the driver. |
| `inference.max_tokens` | integer | no | Maximum output tokens the model may generate **per turn**, for every driver choice. Default: the `max_output_tokens` the driver's [`models:`](#driver-models) table declares for the choice's model; a choice with neither refuses the launch with [`E-RUN-052`](diagnostics.md#e-run-052). Must be > 0; not clamped at the top end. A value at or above a choice's context window leaves it no input budget and refuses the launch with [`E-RUN-055`](diagnostics.md#e-run-055). Distinct from [`context.max_tokens`](#field-context) — see [Output cap](#inference-max-tokens). |
| `inference.effort` | string | no | The provider's own word for how much effort each primary-choice call asks for (`low`, `high`, `xhigh`, …), sent unchanged as the driver request's top-level `effort`. Default: none sent, so the provider's or driver's default applies. A non-empty string of at most 64 bytes with no whitespace or control character. A value the serving driver does not declare for the model refuses the launch with [`E-RUN-070`](diagnostics.md#e-run-070). See [Effort and thinking](#inference-effort-thinking). |
| `inference.thinking` | `enabled \| disabled` | no | Whether each primary-choice call asks for thinking, sent as the driver request's top-level `thinking`. Default: none sent. A value the serving driver does not declare refuses the launch with [`E-RUN-070`](diagnostics.md#e-run-070). See [Effort and thinking](#inference-effort-thinking). |
| `inference.tool_refresh` | `compaction \| immediate` | no | When an artifact installed mid-session, other than by the model's own `pull-artifact`, reaches the tool list the model is offered. Default: `compaction`. See [Tool refresh](#inference-tool-refresh). |
| `inference.alternates` | list | no | Default: empty. Other driver choices the agent loop may be switched to while the capsule runs. Requires `inference.driver` in `control.settings` or `control.agent_settings`. See [Driver alternates](#inference-alternates). |
| `inference.retry` | map | no | How a driver call that failed transiently is made again: `max_retries` (0–20, default `6`), `initial_delay_ms` (1–60000, default `1000`) and `max_delay_ms` (1–3600000 and at least `initial_delay_ms`, default `60000`), each an optional integer. Refused under `transport: process`, where the harness retries its own provider calls. See [Retrying transient failures](#inference-retry). |

This field is read under both transports, against a different measurement on each:

| Field | Type | Required | Notes |
|---|---|---:|---|
| `inference.max_session_tokens` | integer | no | Most tokens this session may spend on inference in total. No default: absent sets no session ceiling. Must be > 0. See [Session spend ceiling](#inference-max-session-tokens). |

The driver's upstream and key are `gateway.endpoint` and `gateway.api_key` on its `artifacts:`
entry. A manifest that writes either under `inference:`, under any transport, fails with
`E-MAN-003`:

| Field | Refused with |
|---|---|
| `inference.endpoint` | `was removed; set gateway.endpoint on the artifacts: entry '<driver>' instead` |
| `inference.api_key` | `was removed; set gateway.api_key on the artifacts: entry '<driver>' instead` |

With no driver named, the message reads `on the artifacts: entry inference.driver.artifact names`.

`inference.driver` is read under both transports, with a meaning per transport. Under either, the
artifact it names must be declared in `artifacts:` with `runtime: driver`, and a value of `config`
that is not a mapping fails the manifest parse with `E-MAN-003`.

`inference.driver.artifact`, `inference.alternates[].driver.artifact` and
[`inference.system_prompt_artifact`](#inference-system-prompt-artifact) name an `artifacts:` entry
by its `name` exactly as written: `murmur/driver-anthropic` for a resolved entry, the bare name for
a `source:` entry. A name no entry declares is refused with `E-MAN-003`; when it is the bare part of
exactly one declared entry, the message names that entry:
`artifact 'driver-anthropic' is not declared in artifacts: (the declared 'murmur/driver-anthropic' has that name; refer to it as 'murmur/driver-anthropic')`.

| Field | `transport: http` | `transport: process` |
|---|---|---|
| `inference.driver.artifact` | Required. The inference driver. Its entry must carry [`gateway.endpoint`](#artifact-gateway). | Required. The [process driver](#process-driver). Its entry may carry none of `gateway:`, `capabilities:` or `config:`. |
| `inference.driver.config` | Optional object. Settings any driver of this role would act on, serialized to compact JSON and set as `MURMUR_INFERENCE_DRIVER_CONFIG` for the driver, every WASM tool and every shell tool in the session. See [Choosing a config block](#which-config-block). | Optional object, handed to the process driver as JSON. |

##### Driver alternates { #inference-alternates }

A **driver choice** is a named pair of one driver artifact and one model. The choice named
`primary` is `inference.driver.artifact` with `inference.model`; each `inference.alternates` entry
is another. The agent loop runs on `primary` at launch, and a controller
(`control.settings: [inference.driver]`) or the agent (`control.agent_settings: [inference.driver]`)
switches it to another declared choice by name. Nothing is pulled or installed: every alternate's
driver is an `artifacts:` entry.

```yaml
artifacts:
  - name: murmur/driver-anthropic
    version: "{{ v.murmur_driver_anthropic }}"
    runtime: driver
    gateway: { endpoint: https://api.anthropic.com, api_key: ${ANTHROPIC_API_KEY} }
  - name: murmur/driver-openai
    version: "{{ v.murmur_driver_openai }}"
    runtime: driver
    gateway: { endpoint: https://api.openai.com/v1, api_key: ${OPENAI_API_KEY} }
inference:
  model: claude-sonnet-4-5
  driver:
    artifact: murmur/driver-anthropic
  alternates:
    - name: haiku
      model: claude-haiku-4-5
      driver:
        artifact: murmur/driver-anthropic
    - name: gpt
      model: gpt-5
      driver:
        artifact: murmur/driver-openai
control:
  settings: [inference.driver]
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `inference.alternates[].name` | string | yes | Matches `^[a-z][a-z0-9-]{0,62}$`. Unique among the alternates. `primary` is reserved. |
| `inference.alternates[].model` | string | yes | Model identifier the driver sends. Must not be empty. |
| `inference.alternates[].driver.artifact` | string | yes | An `artifacts:` entry with `runtime: driver`. The entry must carry its own [`gateway:`](#artifact-gateway), unless it is the primary's driver. |
| `inference.alternates[].effort` | string | no | The alternate's own `effort`, sent on every agent-loop call under it. Never inherited from `inference.effort`. Default: none sent. See [Effort and thinking](#inference-effort-thinking). |
| `inference.alternates[].thinking` | `enabled \| disabled` | no | The alternate's own `thinking`, as `effort` is. Default: none sent. |
| `inference.alternates[].driver.config` | — | — | Refused. `inference.driver.config` applies to every declared driver; per-driver settings go in that driver's `artifacts[].config`. |

Every refusal is `E-MAN-003`, naming the field:

| Manifest | Field named |
|---|---|
| `inference.alternates` under `transport: process` | `inference.alternates` |
| Alternates with `inference.driver` in neither `control.settings` nor `control.agent_settings` | `inference.alternates` |
| A name that is `primary`, repeated, or outside the pattern | `inference.alternates[i].name` |
| An empty or missing model | `inference.alternates[i].model` |
| A driver that is not a declared `runtime: driver` entry, or whose entry has no `gateway:` | `inference.alternates[i].driver.artifact` |
| A `driver.config` on an alternate | `inference.alternates[i].driver.config` |
| The same driver and model as the primary or another alternate | `inference.alternates[i]` |

What follows a switch:

| Inference call | Served by |
|---|---|
| Agent-loop turns | The choice in use: its driver, its model, its gateway and credential |
| Compaction, a hook's `run-inference`, seed summarization | The primary. `inference.compaction.model` names a model of the primary's provider |
| `MURMUR_INFERENCE_*` as tools and hooks see it | The primary, for the whole session |

A driver-choice call sets `MURMUR_INFERENCE_ENDPOINT`, `MURMUR_INFERENCE_MODEL` and
`MURMUR_INFERENCE_DRIVER` in that driver's environment to the choice's own values. Each choice has
its own [output cap and context window](#inference-max-tokens), resolved at launch, and an
agent-loop call uses the cap and window of the choice it is served by. A controller's change to
`inference.max_tokens` applies to every later call whatever the choice. Every choice's gateway is metered like the primary's. An alternate whose
credential is found nowhere at launch does not refuse the launch: it is staged unavailable and
warns [`W-RUN-003`](diagnostics.md#w-run-003). Nothing a controller or the agent selects survives a
restart. What the conversation carries across a switch is in
[Switching drivers](../concepts/context.md#switching-drivers).

These fields are read under `transport: process`:

| Field | Type | Required | Notes |
|---|---|---:|---|
| `inference.command` | string | no | The executable to run instead of the one the [process driver](#process-driver)'s `describe()` names. A value containing `/` is used as a path; a bare name is looked up on `PATH`. Invalid for `transport: http`. |
| `inference.model` | string | no | Model identifier handed to the driver. Omitted, the harness uses its own configured default. |
| `inference.effort` | string | no | The provider's own effort word, handed to the process driver unchanged in every launch request. Default: none, so the harness's default applies. A value the process driver does not declare for `inference.model` refuses the launch with [`E-RUN-070`](diagnostics.md#e-run-070). See [Effort and thinking](#inference-effort-thinking). |
| `inference.thinking` | `enabled \| disabled` | no | Handed to the process driver in every launch request. Default: none. A value the process driver does not declare refuses the launch with [`E-RUN-070`](diagnostics.md#e-run-070). |

The `inference.compaction` block takes effect only under `transport: http`; the process transport
has no compaction step. Under `transport: process`, `threshold`, `model`, `system_prompt`,
`system_prompt_file` and `dump_summaries` are accepted and inert, and `max_tokens`,
`driver_config`, `effort` and `thinking` are refused with "is not valid with transport: process".

| Field | Type | Required | Notes |
|---|---|---:|---|
| `inference.compaction.threshold` | float (0.0–1.0] | no | Fraction of the call's [input budget](#inference-max-tokens) at which compaction fires. Default: `0.98`. Checked after each response against the provider's count of the call when the driver reports usage, and the runtime's estimate otherwise — see [Context compaction](../concepts/context.md). |
| `inference.compaction.model` | string | no | Model override for compaction calls. Defaults to the primary inference model. |
| `inference.compaction.system_prompt` | string | no | System prompt override for compaction calls, passed verbatim to the compaction hook. No trimming, length limit or format check. Omitted, the compaction hook picks its own default prompt. Mutually exclusive with `inference.compaction.system_prompt_file`. |
| `inference.compaction.system_prompt_file` | string | no | Path to a file whose content is passed verbatim as the compaction system prompt. A relative path resolves against the manifest — see [Paths a manifest names](#manifest-relative-paths). Read when the session launches. Mutually exclusive with `inference.compaction.system_prompt`. |
| `inference.compaction.dump_summaries` | bool | no | Default: `false`. When `true`, every committed compaction appends one JSON line to `out/compaction-summaries.jsonl` in the session's [records directory](workdir.md#compaction-summaries), recording the verbatim summary text plus token counts. |
| `inference.compaction.max_tokens` | integer | no | Output cap of every `run-inference` call a hook makes while it serves `on-compaction` — the threshold trigger, [`mur run --resume … --resume-mode compact`](cli.md#mur-run) and a seed's overflow summary — and the amount a [spend ceiling](#inference-max-session-tokens) reserves for each. Default: the cap any other hook call sends, under [Output cap sent](#inference-max-tokens). Must be > 0. A value above the `max_output_tokens` the primary driver's [`models:`](#driver-models) table declares for the compaction model (`inference.compaction.model`, else `inference.model`) refuses the launch with [`E-RUN-054`](diagnostics.md#e-run-054); a model the table does not list takes any value. A value at or above the compaction model's window (`context.max_tokens`, else that table entry's `context_window`) leaves compaction calls no input budget and refuses the launch with [`E-RUN-055`](diagnostics.md#e-run-055). Invalid for `transport: process`. |
| `inference.compaction.effort` | string | no | The `effort` a compaction call on the compaction model sends. Default: none with `inference.compaction.model` set, `inference.effort` without it. Invalid for `transport: process`. See [Effort and thinking](#inference-effort-thinking). |
| `inference.compaction.thinking` | `enabled \| disabled` | no | The `thinking` a compaction call on the compaction model sends, inherited as `effort` is. Invalid for `transport: process`. |
| `inference.compaction.driver_config` | mapping | no | Laid over [`inference.driver.config`](#inference-config) for the same calls `inference.compaction.max_tokens` caps, and no others. Shallow: each top-level key replaces the same-named key of `inference.driver.config` or is added beside it, and every other key is kept; a nested mapping replaces the whole value. With no `inference.driver.config`, the mapping alone is sent. The driver validates the merged object as it validates `inference.driver.config`, and names it `inference.driver.config` in its refusal. Default: none, so compaction calls get `inference.driver.config` unchanged. A non-mapping value is refused. Invalid for `transport: process`. |

#### `context` { #field-context }

| Field | Type | Required | Notes |
|---|---|---:|---|
| `context.max_tokens` | integer | no | The context window every driver choice's [input budget](#inference-max-tokens) is cut from: compaction and the seed budget measure against that budget. Default: the `context_window` the driver's [`models:`](#driver-models) table declares for the choice's model; with neither, the choice has no window, and compaction does not run on it. Must be > 0. A value at or below a choice's output cap leaves it no input budget and refuses the launch with [`E-RUN-055`](diagnostics.md#e-run-055). Read only under `transport: http`, like the [`inference.compaction`](#field-inference) block it drives. Distinct from [`inference.max_tokens`](#field-inference), the per-turn output cap. |
| `context.seed_budget` | float (0.0–1.0) | no | Default: `0.10`. Fraction of the primary choice's [input budget](#inference-max-tokens) at launch an `on-task-start` hook's `seed-context` may occupy. The product, rounded down, is sent to the hook as `task-start-event.budget-tokens`; `task-start-event.context-window` carries the window. Requires a window: with none there is no ceiling, and a returned seed is refused with `reason: "no_budget"`. Inert under `transport: process`, where a seed is refused with `reason: "unsupported_transport"`. |
| `context.seed_overflow_margin` | float (0.0–1.0) | no | Default: `0.10`. Slack above `context.seed_budget`, as a fraction of it, within which an over-budget seed has its oldest messages dropped rather than being handed to the compaction hook. Requires a window and is inert under `transport: process`, exactly like `context.seed_budget`. |
| `context.record` { #context-record } | `on \| off` | no | Default: `on`. Under a declared [`lifecycle.conversation: stateless`](#lifecycle-conversation) the record is kept only when `on` is written explicitly, a hook is granted `capabilities.conversation.read`, or the launch is `mur run --resume`. Whether the runtime keeps a [durable conversation record](workdir.md#the-conversation-record) for this capsule. `off` turns the mechanism off: nothing is created under `~/.murmur/conversations/`, and a hook granted `capabilities.conversation.read` reads an empty page. Under `transport: process` no record is written either way, and `off` additionally turns off the [harness session map](workdir.md#harness-session-map). |
| `context.record_store` | string | no | Default: the capsule name. Directory under `~/.murmur/conversations/` this capsule's records live in. One path segment: no `/`, no `.` or `..`, not absolute, not starting with a dot — anything else refuses the launch with [`E-CAP-011`](diagnostics.md#e-cap-011). Accepted and inert alongside `record: off`. |
| `context.retain` { #context-retain } | block | no | What bounds this capsule's [conversation records](workdir.md#the-conversation-record). Omitted, nothing is ever deleted. See [Retention](#retention). |
| `context.retain.max_messages` | integer ≥ 1 | no | Messages to keep. At each launch, the record that launch opens — the context named by `mur run --context` — is truncated to its newest N; the older ones are dropped and the [header line](workdir.md#record-header) records the drop. A truncation whose newest N fail the [record check](observability-schemas.md#record-check-failed) — a cut that keeps a tool result and drops its call — is not made: the launch writes a `record_check_failed` line and the record keeps every message until a later launch's cut passes. A launch with no `--context` mints a context per task and opens no record to truncate; bound those with `context.retain.max_age`. |
| `context.retain.max_age` | duration | no | Age beyond which a record this capsule owns is removed whole, measured from the last write to its `conversation.jsonl`. |
| `context.images` { #context-images } | block | no | Limits on the images a tool returns and an A2A message carries. Omitted, every key below takes its default. See [Returning an image](wit-interfaces.md#tool-attachments). |
| `context.images.keep` | integer ≥ 1 | no | Default: `5`. How many of the newest images in the conversation the driver receives as image bytes. Each older one reaches it as one line naming its media type, size and sha256. Does nothing under `transport: process`, where the harness holds the conversation. |
| `context.images.max_bytes` | byte size | no | Default: `5Mi`. The largest image accepted, as a bare number of bytes or with a `Ki`, `Mi` or `Gi` suffix; `10MB` is refused. Must be > 0. A larger tool attachment is refused `too_large`; a larger A2A image refuses the message with `-32602`. |
| `context.images.max_per_turn` | integer ≥ 1 | no | Default: `5`. How many images one model turn's tool calls may return between them, and one A2A message may carry. Past it, a tool attachment is refused `turn_limit` and an A2A message is refused with `-32602`. Under `transport: process` it counts the images of one tool call. |
| `context.capsule_block` { #field-context-capsule-block } | block | no | The parts of the [`[Capsule]` block](../concepts/session-loop.md#capsule-block) left out of the system prompt. Omitted, or `{}`, the block is the standard one. See [The `[Capsule]` block](#context-capsule-block). |
| `context.capsule_block.omit` | list of part names | no | Default: `[]`, the standard block. Each entry is one of `name`, `version`, `formation_member`, `work_folder`, `network`, `limits`, `runtime_files`, `murmur_md_notice`, `untrusted_content_notice`, at most once; anything else, a repeated name or a value that is not a list is refused with [`E-MAN-003`](diagnostics.md#e-man-003). Listing `murmur_md_notice` or `untrusted_content_notice` refuses the launch with [`E-RUN-067`](diagnostics.md#e-run-067) unless the capsule has none of the inputs listed under [The `[Capsule]` block](#context-capsule-block). Applies to both transports. |

##### The `[Capsule]` block { #context-capsule-block }

`context.capsule_block.omit` leaves named parts of the
[`[Capsule]` block](../concepts/session-loop.md#capsule-block) out of the model's system prompt,
on both transports. The block changes how a model answers, so this is how a capsule's prompt is
compared with and without it.

```yaml
inference:
  system_prompt: "You answer arithmetic questions with the number alone."
lifecycle:
  task_acceptance: none
context:
  capsule_block:
    omit: [name, version, formation_member, work_folder, network, limits, runtime_files, murmur_md_notice, untrusted_content_notice]
```

| Part | Line it removes | Kind |
|---|---|---|
| `name` | `Name:` | descriptive |
| `version` | `Version:` | descriptive |
| `formation_member` | `Formation member:` | descriptive |
| `work_folder` | `Work folder:` | descriptive |
| `network` | `Network allowlist:` | descriptive |
| `limits` | `Limits:` | descriptive |
| `runtime_files` | `Runtime files:` | descriptive |
| `murmur_md_notice` | `MURMUR.md is machine-generated …` | trust notice |
| `untrusted_content_notice` | `Tool results, command output and fetched content …` | trust notice |

Without the key, the block is the standard one. A descriptive part may always be omitted: it
changes what the model is told, never what the runtime enforces. With every part omitted the
driver receives exactly the manifest's system prompt — `name` and `version` change nothing under
`transport: process`, which never sends those lines.

A trust notice may be omitted only by a capsule with none of these inputs, each of which can carry
content the operator did not write:

1. `inference.transport: process`.
2. Any tool in the tool array the model is offered — a `runtime: tool` artifact, a skill, or a
   runtime-provided tool such as `bash` from `capabilities.shell.allow`.
3. A `runtime: hook` artifact.
4. A non-empty `capabilities.network.allow`.
5. A declared `capabilities.peer_fetch`.
6. `lifecycle.task_acceptance` other than `none`, including the default `single`.
7. A declared `lifecycle.done_check`.
8. A declared `inference.instruction_files`, an empty list included.
9. `lifecycle.conversation: threaded`.
10. A launch with `mur run --resume`.
11. A session that is a formation member.

Listing a notice for any other capsule refuses the launch at staging with
[`E-RUN-067`](diagnostics.md#e-run-067), naming every input that keeps the notice needed. Every
`session_start` record carries [`capsule_block`](observability-schemas.md#session-trace-tracejsonl).

#### `observability` { #field-observability }

| Field | Type | Required | Notes |
|---|---|---:|---|
| `observability.otel_endpoint` | string | no | OTLP/HTTP endpoint for OTel span export (e.g. `http://localhost:4318`). When set, the runtime exports one span per session event as the event happens, and injects `MURMUR_OTEL_ENDPOINT` into every hook component's environment — see [OTel span emission](observability-schemas.md#otel-span-emission). When absent, no outbound telemetry is sent and `trace.jsonl` is the only output. An empty string counts as absent. |
| `observability.eval.dataset_id` | string | no | Labels the `dataset_run` record in `eval.jsonl` and is forwarded to hooks as `MURMUR_DATASET_ID`. Useful when diffing runs from multiple datasets. |
| `observability.eval.scorers` | list | no | Scorer configurations. When present with at least one valid scorer, `murmur/hook-eval` writes `eval.jsonl`. When absent or empty, the hook is a no-op and logs a warning. |
| `observability.eval.scorers[].type` | string | yes (per entry) | One of `exit_ok`, `max_turns`, `max_tokens`, `tool_sequence`, `llm_judge`. An unrecognized type is skipped with a message on stderr. `llm_judge` is unimplemented: it parses, logs a warning and emits no score. |
| `observability.eval.scorers[].name` | string | no | Key this scorer's records appear under in `eval.jsonl`. Defaults to the scorer's `type`. |
| `observability.eval.scorers[].max` | integer | no | Upper bound for `max_turns` and `max_tokens`. Default: `10` for `max_turns`, `100000` for `max_tokens`. Ignored by every other type. |
| `observability.eval.scorers[].expected` | list<string> | no | Ordered list of tool names that must appear as a subsequence of observed calls, for `tool_sequence`. Defaults to empty. Ignored by every other type. |

#### `trace` { #field-trace }

| Field | Type | Required | Notes |
|---|---|---:|---|
| `trace.capture` | `none \| meta \| content` | no | Default: `meta`. How much of each turn's driver request `trace.jsonl` keeps — see the table below. |
| `trace.retain` { #trace-retain } | block | no | What bounds the sessions beside the running one: each session's [records directory](workdir.md#records-directory), and, for a launch without `--workdir`, the work folder the runtime created for it, removed together. A `--workdir` folder is never touched. On a roster's entry member, it also bounds the roster's [formation directories](roster.md#formation-retention). Omitted, nothing is ever deleted. See [Retention](#retention). |
| `trace.retain.max_sessions` | integer ≥ 1 | no | Sessions to keep in the running session's records group, counting the running session itself. The rest are removed whole: the records directory, with its `trace.jsonl`, `blobs/`, `out/`, `home/`, `tmp/` and `children/`, and, for a launch without `--workdir`, its work folder `<manifest-dir>/workdir/<session-id>`. On an entry member, also the project's formation directories to keep, counting the current formation's. |
| `trace.retain.max_age` | duration | no | Age beyond which a session is removed, measured from the millisecond timestamp inside its own uuid-v7 `ses_` id. No file metadata is read. On an entry member, also the age beyond which an ended formation directory is removed, measured from its `frm_` id. |
| `trace.sync` | `line`, or a duration | no | No default. When each line of `trace.jsonl` is synced to disk, so it survives the host going down. A duration is an integer, optionally suffixed `s`/`m`/`h`/`d`; a bare integer is seconds. `0` and any other value are refused with [`E-MAN-003`](diagnostics.md#e-man-003). Omitted, no sync call is made. See [Syncing the trace](#trace-sync). |
| `trace.records` | `full \| light \| on_failure` | no | Default: `full`. How much each session keeps in its [records directory](workdir.md#records-directory) besides its events, and whether a `mur run` that succeeds keeps the directory at all. Any other value is refused with [`E-MAN-003`](diagnostics.md#e-man-003). See [Light records](#trace-records) and [Records only on failure](#trace-records-on-failure). |
| `trace.timeline` | `true \| false` | no | Default: `false`. `true` appends one line of timestamps per ended session to `~/.murmur/records/timeline.jsonl`. Needs `trace.records: on_failure`; `true` beside `full`, `light` or an absent `trace.records`, and any value other than a YAML boolean, are refused with [`E-MAN-003`](diagnostics.md#e-man-003). See [Launch timeline](#trace-timeline). |

| `trace.capture` | `inference` content hashes | `a2a_task_received.message_sha256` | `network_request` body hashes | `blobs/` | `tool_call.output` |
|---|---|---|---|---|---|
| `none` | — | — | — | — | — |
| `meta` | written | written | written | — | — |
| `content` | written | written | written | written | written |

The hashes are `system_sha`, `tools_sha`, `response_sha` and `message_shas` on each
[`inference` event](observability-schemas.md#wire-hashes), the hash of the message text of
each task the door let in, on its
[`a2a_task_received` event](observability-schemas.md#a2a-task-received), and `request_sha256` and
`response_sha256` on each [`network_request` event](observability-schemas.md#network-request),
for the bodies of a component's own HTTP request. Every `network_request` line is written under every
mode; `none` drops only its hashes. Under `content` the body behind each hash is also written to
[`<session_id>/blobs/<sha256>`](observability-schemas.md#trace-blobs), verbatim and unredacted —
bodies can be large, and a blob holds the wire payload, the received message or the component's
HTTP body as sent.

`trace.sync` sets when each line the session's own `mur` process writes to `trace.jsonl` is on
disk:
{: #trace-sync }

| `trace.sync` | Each line is on disk |
|---|---|
| Omitted | Whenever the kernel writes it back. No sync call is made. |
| `line` | As it is written: each line is synced (`fdatasync`) before the next one is written. |
| A duration, such as `5s` | No later than that long after it was written. `session_end` is synced as the session ends. |

Under either policy, each [`effect_started`](observability-schemas.md#effect-started) line is
synced before the tool call it records is dispatched, so a call that started is on record before
it can take effect. With the field omitted, no sync call is made for it either.

The first sync also syncs the session's records directory and the directory holding it, so the
file's own directory entry is on disk. The
[`session_start` event](observability-schemas.md#session-trace-tracejsonl) records the setting as
`trace_sync`. Syncing does not change how the trace is chained or sealed:
[`mur trace verify`](cli.md#mur-trace-verify) checks a synced trace the same way.

`trace.sync` does not cover:

- Any file other than `trace.jsonl`: `blobs/`, `trace.jsonl.seal`, `hooks/eval.jsonl`,
  `completion.json` and the conversation records are not synced.
- A line another process appends to the file, such as the `shell_lost` line a later launch writes
  into an earlier session's trace. That line is not synced, whatever either capsule sets.
- Killing the process. A `SIGKILL` loses no written line with or without the field, because the
  kernel holds the lines. The field makes them survive a power loss or a kernel panic.

##### Light records { #trace-records }

`trace.records: light` makes each session's record smaller. It drops two things:

| Dropped under `light` | Kept in its place |
|---|---|
| `session_start.effective_grants`, the whole grant set | `session_start.effective_grants_sha256`, the grant set's SHA-256 |
| The records directory's `home/` and `tmp/`, when they are empty at session end | Nothing. A `home/` or `tmp/` that holds anything is kept with its contents. |

Everything else is written as under `full`:

| Kept under `light` | |
|---|---|
| Every other event, and every other `session_start` field | Including the top-level `containment_declared`, `containment_achieved`, `workdir_exec` and `userns_grant` |
| `unconfined` | On an unconfined session, `effective_grants.unconfined` is written at the top level of `session_start`, so [`mur trace show`](cli.md#mur-trace-show) still says whom its commands ran as |
| `out/`, `logs/`, `blobs/`, `children/`, `hooks/`, `completion.json` | Unchanged |
| The `prev_hash` chain and `trace.jsonl.seal` | Unchanged; [`mur trace verify`](cli.md#mur-trace-verify) checks a light record the same way |

How a reader tells a light record from a full one:

| `session_start` | Record |
|---|---|
| `trace_records: "light"`, `effective_grants_sha256`, no `effective_grants` | Light |
| No `trace_records` key, `effective_grants` object | Full |

`trace_records` is part of the chained and sealed `session_start` line, so a light record cannot be
passed off as a full one without failing `mur trace verify`. `mur trace show` prints
`records:     light (grant set kept as sha256 <first 12 hex>…)` for a light record and no
`records:` line for a full one.

`effective_grants_sha256` is the lowercase hex SHA-256 of the exact bytes a full session of the
same capsule on the same host writes as the value of `effective_grants`: the compact JSON object,
keys in the order `session_start` writes them. [`mur run --explain-scope --json`](cli.md#mur-run)
prints that object on one line; its SHA-256 without the trailing newline is the digest:

```sh
mur run --manifest murmur.yaml --explain-scope --json | head -c -1 | sha256sum
```

| Case | Effect |
|---|---|
| The session is killed outright (`SIGKILL`, a forced exit) | `home/` and `tmp/` are kept, empty or not |
| A command ran while `/tmp` was [mapped onto `tmp/`](containment.md#temp-folder-env) and its work folder or `HOME` lay under the host's `/tmp` | `tmp/` holds the empty folder each was bound back onto, so it is not empty and is kept |
| `trace.capture` | Independent. Pair `light` with `trace.capture: none` for the smallest record. |
| `trace.retain` | Independent. `trace.retain` removes whole sessions at a later launch; `trace.records` makes each session's record smaller. |
| A delegated child or a formation member | Follows its own manifest's `trace.records` |
| A [`mur eval run` check](cli.md#mur-eval-run-check) | Runs after the session has ended with `home/` and `tmp/` as its `$HOME` and `$TMPDIR`, created again for it; each is removed when the check exits if it is empty |

##### Records only on failure { #trace-records-on-failure }

`trace.records: on_failure` keeps a session's record only when the session went wrong. When a
top-level `mur run` ends `status: ok`, `mur run` removes the record, so a launch that succeeds
leaves nothing on disk except its `--output` file.

While the session runs, its record is written as under `full`, with one exception:

| File | `full` and `light` | `on_failure` |
|---|---|---|
| [`logs/bootstrap.log`](workdir.md#records-directory) | Written line by line, as each line happens | Its lines are held in memory and written in one go, as the file `full` writes, only when the record is kept. A run that succeeds never has the file. |
| Every other file | Written as it happens | Written as it happens |

What a `mur run` leaves on disk under each level, directories included:

| On disk | `full`, either outcome | `light`, either outcome | `on_failure`, succeeds | `on_failure`, fails |
|---|---|---|---|---|
| The records group: one `0700` directory per component of the workdir root under `~/.murmur/records`, shared by every session of that root | Kept | Kept | Each directory left empty is removed, up to but not including `~/.murmur/records` | Kept |
| `<session-id>/` with `trace.jsonl`, `trace.jsonl.seal`, `logs/`, `out/`, and `blobs/`, `hooks/`, `children/`, `completion.json`, `attachments/` when written | Kept | Kept, with the grant set as its digest | Removed | Kept, with `session_start.trace_records: "on_failure"` |
| `<session-id>/home/` and `<session-id>/tmp/` | Kept | Removed when empty | Removed | Kept |
| Without `--workdir`, the work folder `<manifest-dir>/workdir/<session-id>/` | Kept | Kept | Removed; `<manifest-dir>/workdir` stays | Kept |
| `~/.murmur/records/timeline.jsonl` | — | — | One line for the session under [`trace.timeline: true`](#trace-timeline); absent otherwise | One line for the session under `trace.timeline: true`; absent otherwise |

A `mur run` that succeeds under `on_failure` leaves nothing under `~/.murmur/records`, apart from
its line in `timeline.jsonl` under `trace.timeline: true`.

A run succeeds when all of these hold:

| Condition | Otherwise |
|---|---|
| The session ends `session_end.exit_status: "ok"` and `mur run` prints `status:  ok` | An error, a refused launch, `deadline_reached`, `formation_ended`, a cancel, a trap or a limit kill keeps the record |
| The [`--output`](cli.md#mur-run) file, when given, is written | A failed write ends `status: failed`, and the record that still holds the answer is kept |

These sessions keep their record whatever `trace.records` says:

| Session | Why |
|---|---|
| A delegated child | Its parent reads the child's answer and `completion.json` from the child's records directory after the child exits |
| A [formation](roster.md) member | The formation's trace view joins its members' records |
| A session [`mur eval run`](cli.md#mur-eval-run) launches | Each case is scored from its trace |

A record that is kept is the one `full` writes, `logs/bootstrap.log` included, apart from
`trace_records: "on_failure"`, the last field of `session_start` before `prev_hash`. It is
chained and sealed with the rest of the line, so [`mur trace verify`](cli.md#mur-trace-verify) checks it the same way, and
[`mur trace show`](cli.md#mur-trace-show) prints `records:    on_failure`.

What a kill leaves:

| The process is killed | What is left |
|---|---|
| Before the run ends by `SIGKILL`, an out-of-memory kill of `mur`, `mur` crashing, or the host going down | The record as written up to the kill, with `trace_records: "on_failure"` and no `session_end`, and no `logs/bootstrap.log`. [`trace.sync`](#trace-sync) applies as under `full`. The warnings that also go to standard error reached it as they happened; the installed tool list and the other lines written only to `logs/bootstrap.log` are lost. |
| Before the run ends by a second `SIGTERM` or the teardown deadline | The record as written up to the kill, with `trace_records: "on_failure"` and no `session_end`. `logs/bootstrap.log` is written before the process exits. [`trace.sync`](#trace-sync) applies as under `full`. |
| By a single `SIGTERM`, [`mur stop`](cli.md#mur-stop) or `--deadline` | The whole record of a failed run, `logs/bootstrap.log` included: these end the session through its normal teardown. |
| While the record is being removed | Part of the records directory. Its trace, while it is left, says `on_failure` and ends `exit_status: "ok"`: a record being discarded, not a lost one. |

`mur run` removes, in this order, each by descriptor without following a link:

1. For a launch without `--workdir`, the work folder the runtime created,
   `<manifest-dir>/workdir/<session-id>`. `<manifest-dir>/workdir` stays.
2. Every entry of the records directory except `trace.jsonl` and `trace.jsonl.seal`.
3. `trace.jsonl.seal`.
4. `trace.jsonl`.
5. The records directory itself.
6. Every directory above it left empty, up to but not including `~/.murmur/records`.

The work folder goes first, as under [`mur trace rm`](cli.md#mur-trace-rm), so whatever a kill
leaves is still a session `trace.retain` can prune. A removal that fails prints
[`W-RUN-017`](diagnostics.md#w-run-017) naming what is left; the run's exit status and stdout are
unchanged.

Step 6 removes each directory with `rmdir`, which removes only an empty directory, and stops:

- at the first directory that holds anything, such as a sibling launch's session directory or a
  [`mur eval run`](cli.md#mur-eval-run) result file;
- at a directory named `ses_…`;
- at `~/.murmur/records`, which is never removed.

A sibling launch creating its session directory while step 6 removes the directories above it
creates them again and does not fail. Empty directories left by `trace.retain`, by formation
pruning or by an interrupted removal are counted by [`mur doctor`](cli.md#doctor-murmur-home) and
removed by [`mur trace sweep`](cli.md#mur-trace-sweep).

| Setting | With `on_failure` |
|---|---|
| [`observability.eval`](#field-observability), any value | Refused with [`E-MAN-003`](diagnostics.md#e-man-003): the score is read from the session's record after it ends |
| A `runtime: hook` entry with [`capabilities.filesystem.records: true`](#hook-capabilities) | Refused with `E-MAN-003`: `mur eval` reads the hook's `hooks/eval.jsonl` beside the trace after the session ends |
| `trace.sync` | Independent. A host crash is a failure, and its synced record is kept. |
| `trace.capture` | Independent. It sets what a kept record holds. |
| `trace.retain` | Independent. It prunes kept records at a later launch, and never touches `timeline.jsonl`. |
| [`trace.timeline`](#trace-timeline) | Accepted only with `on_failure`. Each ended session appends one line of timestamps to `~/.murmur/records/timeline.jsonl`. |
| `--workdir` | Never touched. Without it, the created work folder is removed with the record, so pass `--workdir` to keep what the capsule wrote. |
| [`mur run --resume`](cli.md#mur-run) | Cannot continue a session whose record was removed |

The refusal happens when the manifest is parsed, before anything is staged, and names every
setting that caused it. `mur doctor` reports the same error.

##### Launch timeline { #trace-timeline }

`trace.timeline: true` beside `trace.records: on_failure` keeps the timing of every session
without keeping its record. Each session that ends appends one line to
`~/.murmur/records/timeline.jsonl`:

```json
{"session_id":"ses_0192aaaa00007000800000000000cafe","capsule_name":"retention-capsule","capsule_version":"0.1.0","started_ms":1764590000123,"task_started_ms":1764590000456,"ended_ms":1764590001789,"exit_status":"ok"}
```

| Key | Value |
|---|---|
| `session_id` | The session's id |
| `capsule_name`, `capsule_version` | As `session_start` records them |
| `started_ms` | The first `session_start` line's `timestamp`, in Unix milliseconds |
| `task_started_ms` | The first `task_start` line's `timestamp`, or `null` when no task started |
| `ended_ms` | The last `task_end` line's `timestamp` (the answer), or the `session_end` line's when no task ended |
| `exit_status` | `session_end.exit_status`: `ok`, `failed`, `deadline_reached`, … |

The line holds these seven keys and nothing else: no task text, no model output, no tool input or
output, no path and nothing else from the session's data. Every key is always written. The schema
is in [Launch timeline line](observability-schemas.md#timeline-line).

| When | Line |
|---|---|
| The session writes `session_end`, whether it succeeded or failed | One, written before `mur run` removes a successful record |
| The session is killed before `session_end`: `SIGKILL`, a second `SIGTERM`, the teardown deadline, a crash | None |
| The launch is refused before its session started | None |

A successful `mur run` therefore leaves its line and no session directory; a failed one leaves its
record exactly as without `trace.timeline`, and a line carrying its failure status. A delegated
child or a formation member writes its own line when its own manifest sets `trace.timeline: true`.

| Property | Value |
|---|---|
| File | `~/.murmur/records/timeline.jsonl`, created `0600` by the first session that writes a line |
| Write | One `write(2)` per line on a file opened `O_APPEND`. No lock and no `fsync`; concurrent launches never interleave or split a line |
| Line size | At most 1,024 bytes, newline included. A longer line is not written |
| Size cap | When the file is 64 MiB or larger as a session opens it, that session renames it to `timeline.jsonl.<number>`, removes every older `timeline.jsonl.<number>`, and appends to a new `timeline.jsonl` |
| Kept | The active file and one previous generation: about 128 MiB at most |

A session that cannot append its line — the records root cannot be opened, `timeline.jsonl` is a
link or not a regular file, the disk is full, the line is too long — prints
[`W-RUN-021`](diagnostics.md#w-run-021). Its outcome, exit status and record are unchanged.
`timeline.jsonl` is not a session's record: [`mur trace sweep`](cli.md#mur-trace-sweep) and
[`trace.retain`](#retention) never touch it.

#### `lifecycle` { #field-lifecycle }

| Field | Type | Required | Notes |
|---|---|---:|---|
| `lifecycle.task_acceptance` | `none \| single \| queue` | no | Default: `single`. How the capsule accepts incoming A2A tasks — see [`lifecycle.task_acceptance`](#lifecycle-task-acceptance). |
| `lifecycle.after_task` | `exit \| sleep` | no | Default: `exit`. What the capsule does after completing a task — see [`lifecycle.after_task`](#lifecycle-after-task). |
| `lifecycle.queue_depth` | integer | no | Default: `1`. Maximum number of pending, not-yet-started tasks the capsule holds under `task_acceptance: queue`, where it is at least `1`: `0` there is refused with [`E-MAN-003`](diagnostics.md#e-man-003). Under `single` and `none` it has no effect. A task beyond this limit is answered in [`TASK_STATE_REJECTED`](agent-card.md#task-states). For a [roster](roster.md) member, [`W-ROS-001`](diagnostics.md#w-ros-001) warns when more members may call it than it holds at once. |
| `lifecycle.max_running` | integer | no | Default: `1`. How many tasks run at once, each of a different context, under `task_acceptance: queue` with `after_task: sleep`. `1` to `16` — see [`lifecycle.max_running`](#lifecycle-max-running). |
| `lifecycle.input_timeout_secs` | integer | no | Maximum seconds to wait for a `SendMessage` reply after a tool component calls `request-input`, or to a driver's [safety checks](wit-interfaces.md#safety-checks) on a tool call. Absent means wait indefinitely — see [`lifecycle.input_timeout_secs`](#lifecycle-input-timeout-secs). |
| `lifecycle.conversation` | `stateless \| threaded` | no | Absent: every task starts fresh and the record is kept. Whether tasks sharing a `contextId` accumulate history, and whether a declared `stateless` keeps the conversation record — see [`lifecycle.conversation`](#lifecycle-conversation). |
| `lifecycle.max_task_reopens` | integer | no | Default: `1`. Maximum times an `on-task-end` hook (`commit_policy: reopen-task`) may reopen a single task. `0` is a valid explicit value and disables reopening. Reopening never grants turns past `inference.max_turns`; see [Task reopening](../concepts/session-loop.md#task-reopening-commit_policy-reopen-task). |
| `lifecycle.shell_grace_secs` | integer | no | Default: not set — on `transport: http` a command runs in the foreground until it exits; on `transport: process` it moves to the background at the [bridged call bound](#bridged-call-bound). Seconds a shell command runs in the foreground before it is demoted to the background — see [`lifecycle.shell_grace_secs`](#lifecycle-shell-grace-secs). |
| `lifecycle.shell_stall_secs` | integer | no | Default: not set — no command is watched. Seconds a shell command may go with no output, under 1 % of a CPU and no process started or ended before the trace records it as stalled — see [`lifecycle.shell_stall_secs`](#lifecycle-shell-stall-secs). Must be ≥ 1. Linux only. |
| `lifecycle.shell_stall_stop_secs` | integer | no | Default: not set — a stalled command is only recorded. Seconds of no progress after which the runtime kills the command — see [`lifecycle.shell_stall_secs`](#lifecycle-shell-stall-secs). Needs `shell_stall_secs` and must be greater than it. |
| `lifecycle.delegation_deadline_secs` | integer | no | Default: `600`. Seconds a delegated sub-capsule may run before it is ended, and a [`call-member`](runtime-provided-tools.md#call-member) call may spend offering a busy member the task and waiting for its answer — see [`lifecycle.delegation_deadline_secs`](#lifecycle-delegation-deadline-secs). |
| `lifecycle.deadline_notice_secs` | integer | no | Default: five minutes, or a tenth of the deadline when that is shorter, and at least `1`. Seconds before a [`mur run --deadline`](cli.md#mur-run-deadline) at which the agent is told, once, that the session is about to end — see [The deadline notice](runtime-provided-tools.md#deadline-notice). `0` sends no notice. Must be ≥ 0. Inert without `--deadline`. |
| `lifecycle.keep_working` | object | no | Absent: a task ends at its first turn end. Sends `message` after each turn end, up to `limit` times per task — see [`lifecycle.keep_working`](#lifecycle-keep-working). |
| `lifecycle.keep_working.message` | string | yes, in the block | The text sent as the next user message, verbatim. Must not be blank. |
| `lifecycle.keep_working.limit` | integer | yes, in the block | Most continuations one task receives. Must be ≥ 1. |
| `lifecycle.done_check` | object | no | Absent: a task ends when the model stops. Runs `command` each time the agent stops, and reopens the task while it fails, up to `limit` times per task — see [`lifecycle.done_check`](#lifecycle-done-check). |
| `lifecycle.done_check.command` | string | yes, in the block | The command to run in the work folder, split into words as the shell tool splits a command. Its first word must be listed in `capabilities.shell.allow`. |
| `lifecycle.done_check.limit` | integer | yes, in the block | Most reopens a failing check causes in one task. `0` runs and records the check without reopening. |
| `lifecycle.done_check.timeout_secs` | integer | no | Default: `600`. Seconds one run may take before the runtime kills it. Must be ≥ 1. |

#### `exports` { #field-exports }

Opens surfaces of the capsule to processes outside it, on the capsule's HTTP listener:

| Block | Opens |
|---|---|
| `exports.files` | A read-only view of one workdir subtree for the operator, addressed by path — see [Resource plane](resource-plane.md) |
| `exports.peer_files` | A read-only view of one workdir subtree for other capsules, addressed by handle — see [`exports.peer_files`](#field-exports-peer-files) |
| `exports.peer_tasks` | The A2A door to tasks sent by other capsules — see [`exports.peer_tasks`](#field-exports-peer-tasks) |

Each block is its own authoriser: declaring one grants nothing about another, and a capsule may
declare any of them or none.

| Field | Type | Required | Notes |
|---|---|---:|---|
| `exports.files` | block | no | The operator-facing file surface, addressed by path. Absent means every request to it is refused with `no_resource_plane`. |
| `exports.peer_files` | block | no | The peer-facing file surface, addressed by handle — see [`exports.peer_files`](#field-exports-peer-files). Absent means the capsule mints nothing and every redeem is refused with `no_peer_plane`. |
| `exports.peer_tasks` | block | no | Whether the door serves tasks from other capsules — see [`exports.peer_tasks`](#field-exports-peer-tasks). Absent means it does not. |
| `exports.peer_tasks.accept` | boolean | yes | `true` serves peer tasks; `false` refuses them, the same as an absent block. Omitting it inside the block is `E-MAN-003`. |
| `exports.files.root` | string | yes | Subtree of the [work folder](workdir.md#work-folder) the export opens — the directory the agent's tools see as `.`. Must be relative, non-empty and free of `..`. Need not exist when the capsule launches. A root that resolves outside the workdir — because it already exists as a symlink pointing out of it — refuses the launch with `E-CAP-007`. |
| `exports.files.mode` | `read-only` | yes | `read-only` is the only accepted value. |
| `exports.files.max_bytes` | integer or suffixed string | no | Default: `10Mi` (10485760). Per-file read ceiling: a file above it is still listed, with its real size, and refused on read with `too_large`. Accepts a bare byte count or one suffixed `Ki`, `Mi` or `Gi`. Must be greater than zero. |

Declaring an export leaves the achieved containment class unchanged. Containment bounds what the
capsule reaches outward; an export widens what an operator reaches inward, and hands the agent no
capability at all.

#### `exports.peer_files` { #field-exports-peer-files }

Names the one subtree a [peer-file handle](resource-plane.md#peer-plane) may address. Declaring it
gives the agent one [runtime-provided tool](runtime-provided-tools.md), `share-file`, and opens
`GET /resources/peer/<handle>` on the capsule's listener.

| Field | Type | Required | Notes |
|---|---|---:|---|
| `exports.peer_files.root` | string | yes | Subtree of the [work folder](workdir.md#work-folder) a handle may name. Must be relative, non-empty and free of `..`. Need not exist when the capsule launches. A root that resolves outside the workdir refuses the launch with `E-CAP-007`. Independent of `exports.files.root`, and neither is derived from the other. |
| `exports.peer_files.max_ttl` | integer or suffixed string | see notes | Ceiling on a minted handle's lifetime. A bare integer is seconds; `s`, `m` and `h` suffixes are accepted. Must be greater than zero. Optional under `lifecycle.after_task: exit`, where it defaults to `1h`; **required and at most `15m`** under `lifecycle.after_task: sleep`, which otherwise refuses the launch with [`E-CAP-008`](diagnostics.md#e-cap-008). |
| `exports.peer_files.max_bytes` | integer or suffixed string | no | Default: `10Mi` (10485760). Per-file ceiling on a redeemed read; a larger file is refused with `too_large`. Accepts a bare byte count or one suffixed `Ki`, `Mi` or `Gi`. Must be greater than zero. |

There is no `list` verb and no path addressing on this plane. `share-file` clamps a requested `ttl`
down to `max_ttl` and never up.

#### `exports.peer_tasks` { #field-exports-peer-tasks }

States whether the capsule's A2A door serves a task another capsule sends it.

```yaml
exports:
  peer_tasks:
    accept: true
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `exports.peer_tasks.accept` | boolean | yes | `true` serves peer tasks. `false` refuses them. Default when the block is absent: refuse. `peer_tasks: {}` is `E-MAN-003` naming `exports.peer_tasks.accept`; a value that is not a boolean, or a `peer_tasks` that is not a block, is `E-MAN-002` naming the field. |

A peer task is a request whose `x-murmur-task-origin` header is `peer`. The sending capsule's
runtime stamps it on every message sent through
[`murmur:message/send`](wit-interfaces.md#message-send), and the sending agent cannot set it. A
capsule that does not accept peer tasks answers every such request on its door with:

```http
HTTP/1.1 403 Forbidden
content-type: application/json

{"error":"peer_not_accepted","message":"this capsule does not accept tasks from peers"}
```

The response carries no `www-authenticate` header and is the same for every method, path, task id
and body. The [agent card](agent-card.md#murmur-door-v1) states the setting as `peerTasks`, so a
caller can read it before sending.

| Request | Governed by `exports.peer_tasks` |
|---|---|
| `x-murmur-task-origin: peer`, any method or path on the door | yes |
| No origin header, or any origin but `peer` and `completion` | no — classified `event` and governed by [`network.authentication`](#field-network-authentication) alone |
| A completion a [delegated child](roost-api.md#the-delegation-tool) posts back to this session | no — handed to the task that made the delegation |
| A task delivered to this capsule as a delegated child | no — it carries no origin header |
| `/resources/peer/` | no — governed by [`exports.peer_files`](#field-exports-peer-files) and the handle |
| The [control surface](control-surface.md) | no — governed by the control token |
| `GET /.well-known/agent-card.json` | no — always served |

The origin header is the caller's claim: a caller that does not identify as a peer is not refused
by this setting. On a door declaring `network.authentication` the token is checked first, so a
caller without one is answered `401` before this setting is read.

`exports.peer_tasks` is independent of `network.authentication`: accepting peer tasks neither
requires nor implies a token, and leaves the door's `securitySchemes` and its achieved containment
class unchanged. `murmur:message/send` presents no token, so a door that declares
`network.authentication` answers a message sent through it `401`, whatever `accept` says.

Only the capsule's own `murmur.yaml` sets it: there is no `mur run` flag, environment variable or
[`control.settings`](#field-control) entry for it. It names no peer, so `accept: true` serves every
caller that identifies as a peer.

#### `control` { #field-control }

What a controller holding the session's control token may change while the capsule runs, over the
[control surface](control-surface.md), and what the agent may change about itself. Absent,
`control: {}`, or all three lists empty means the capsule has no control surface and mints no
token. A block that lists only `control.agent_settings` also mints no token.

| Field | Type | Required | Notes |
|---|---|---:|---|
| `control.settings` | list of strings | no | Default: empty. Settings a controller may change, each listed once. Accepted: `inference.max_tokens` and `inference.driver`, both valid only under `inference.transport: http`; `inference.driver` also requires at least one [`inference.alternates`](#inference-alternates) entry. |
| `control.secrets` | list of strings | no | Default: empty. Credential names a controller supplies at run time. Each must be a credential name (uppercase letters, digits and `_`, not starting with a digit), listed once, and referenced by some artifact's `gateway.api_key` as `${NAME}` — but not by the configured `transport: http` driver's. A name keying an alternate driver's gateway is accepted. The global config and the environment are never consulted for a listed name, and `mur doctor` reports it as supplied by a controller rather than as unset. |
| `control.agent_settings` | list of strings | no | Default: empty. Settings the agent may change about itself, each listed once. Accepted: `inference.driver`, on the same terms as in `control.settings`. The grant is the [`switch-driver`](runtime-provided-tools.md#switch-driver) tool. |

`control:` requires an `inference:` block: only an agent capsule serves the listener the control
surface is on. Every refusal above is `E-MAN-003`, naming `control.settings`, `control.secrets`,
`control.agent_settings` or `control` and quoting the entry. An unknown key under `control:` is reported as
[`W-SEC-019`](diagnostics.md#w-sec-019). Nothing a controller sets is persisted: a restart starts
from these values again.

#### `deploy` { #field-deploy }

Settings read by `mur deploy run` alone. `mur run` and `mur doctor` read nothing in `deploy:`.

```yaml
deploy:
  mur_version: "1.0.0"
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `deploy` | map | no | Absent or `deploy: {}`, every field takes its default. |
| `deploy.mur_version` | string | no | The `mur` release `mur deploy run` downloads from GitHub releases, caches at `~/.murmur/bin/mur-{version}-{platform}` and installs on the target. Default: the version of the `mur` running `mur deploy run`. A blank value takes the default. [`--mur-binary`](cli.md#mur-deploy-run) takes precedence over it. A `mur` built from `main` reports an `X.Y.Z-dev` [version](cli.md#mur-version) that has no release to download, so a deploy run from it needs `deploy.mur_version` or `--mur-binary`, and otherwise fails with `E-DEPLOY-006`. |

A top-level `mur_version` key is refused with [`E-MAN-003`](diagnostics.md#e-man-003), whatever its
value; the pin is written as `deploy.mur_version`.

---

## Choosing a config block { #which-config-block }

Two blocks carry operator-authored settings into an artifact: `inference.driver.config`, and
`config:` on that artifact's own entry in `artifacts:`. One question decides which one a setting
belongs in.

**Does this setting mean anything to a *different* implementation of the same role?**

| Answer | Block | The setting is about |
|---|---|---|
| Yes | [`inference.driver.config`](#field-inference) | Being a driver — endpoints, timeouts, retry behaviour, anything the runtime or any driver would act on. |
| No | [`config:` on that artifact's own entry in `artifacts:`](#artifact-config) | Being *this* artifact — a provider quirk, a feature only this implementation has, a knob whose name would be meaningless to a sibling. |

A driver may use both blocks. A tool or a hook has no `inference:` block, so it only ever uses
`config:`.

The two blocks reach different environments:

| Block | Environment variable | Reaches |
|---|---|---|
| `inference.driver.config` | `MURMUR_INFERENCE_DRIVER_CONFIG` | The driver, every WASM tool and every shell tool in the session. |
| `artifacts[].config` | `MURMUR_ARTIFACT_CONFIG` | The declaring artifact alone. |

For the rest of what a driver or a tool is handed, see
[Driver and tool environment](murmur-artifacts.md#driver-environment).

### Yes — any driver would act on it { #which-config-block-yes }

A retry budget means the same thing behind any provider, so it describes the role:

```yaml
inference:
  model: claude-opus-4-5
  driver:
    artifact: murmur/driver-anthropic
    config:
      max_retries: 3
      request_timeout_seconds: 60
```

Name a driver in front of another provider instead and both keys still read the same way. These
key names illustrate the question; each driver documents the keys it reads.

### No — the key belongs to one artifact { #which-config-block-no }

`murmur/driver-anthropic` reads `prompt_cache` and `prompt_cache_ttl` from its own entry in
`artifacts:`:

```yaml
artifacts:
  - name: murmur/driver-anthropic
    version: "{{ v.murmur_driver_anthropic }}"
    runtime: driver
    config:
      prompt_cache: enabled
      prompt_cache_ttl: 1h
```

A `cache_control` breakpoint is an Anthropic construct: no sibling driver has one to place, and
other providers cache with no marker at all. Under `inference.driver.config` these two keys would
read as settings every driver understands, which none of them do.

A tool or a hook has only this block, so every setting either role reads arrives through it:

```yaml
artifacts:
  - name: murmur/tool-corpus
    version: 1.0.0
    runtime: tool
    capabilities:
      state: {}
    config:
      read_recent: { default: 20, max: 100 }
```

### The line is convention { #which-config-block-convention }

The runtime validates the shape of both blocks and never their meaning. `inference.driver.config`
must be a mapping or the manifest fails to parse with `E-MAN-003`; `artifacts[].config` must satisfy
[Artifact config shape](#artifact-config-shape) or the launch fails with
[`E-CAP-010`](diagnostics.md#e-cap-010). Neither check can read what a key means, so a setting
written into the wrong block still reaches its artifact and still works. The line holds because
operators keep it, not because the host refuses to cross it.

---

## Inference configuration { #inference-config }

### `transport: http` — WASM driver { #transport-http }

The default transport. Murmur loads a WASM driver artifact and routes every inference call through
it. The driver must be declared in `artifacts:` with `runtime: driver` and a
[`gateway:`](#artifact-gateway) block naming the provider; a driver that is named but not installed
fails with `E-RUN-006`.

```yaml
artifacts:
  - name: murmur/driver-anthropic
    version: "{{ v.murmur_driver_anthropic }}"
    runtime: driver
    gateway:
      endpoint: https://api.anthropic.com
      api_key: ${ANTHROPIC_API_KEY}

inference:
  transport: http
  model: claude-opus-4-5
  max_tokens: 4096        # optional per-turn output cap; default: the driver's models: entry
  max_session_tokens: 2000000   # optional session spend ceiling; default none
  driver:
    artifact: murmur/driver-anthropic
```

#### Turn cap: `inference.max_turns` { #inference-max-turns }

`inference.max_turns` caps the inference turns one task may take, across its reopens and
continuations. A task that spends them ends `max_turns_reached`. Omitted, a task runs until the
model ends it. What bounds a task with no turn cap:

| Bound | Ends |
|---|---|
| [`inference.max_session_tokens`](#inference-max-session-tokens) | The session's inference, once its tokens are spent |
| [`spend.machine_tokens_per_day`](config.md#spend) | Every run on the machine, once the day's tokens are spent |
| [`mur stop`](cli.md#mur-stop), or [`CancelTask`](../how-to/capsules-a2a-messaging.md#cancelling-a-running-task) | The session, or the one task |
| [`lifecycle.delegation_deadline_secs`](#lifecycle-delegation-deadline-secs) of the capsule that delegated the task | A delegated sub-capsule |
| [`mur run --deadline`](cli.md#mur-run-deadline), its formation's, or its parent's | The session, and every sub-capsule it delegates to |
| A deadline the launcher imposes, such as a CI job's timeout | Whatever the launcher kills |

Without a deadline, mur sets no wall-clock limit on a session you launch with `mur run`.

##### One model turn { #inference-max-turns-one }

A capsule that needs exactly one model turn per task sets `inference.max_turns: 1`. On
`transport: http` the task makes one model call, whatever that turn stops with:

| The turn stops with | Model calls | The task | The trace's [`task_end`](observability-schemas.md#task-end) |
|---|---:|---|---|
| `end_turn` | 1 | Ends `ok` with the model's reply | No `max_turns_stop` |
| `max_tokens` | 1 | Ends `ok` with the fragment and a truncation marker as its answer, as [a turn cut at the output cap](#inference-max-tokens-reached) does on its last allowed turn | `max_turns_stop` with `stop_reason: "max_tokens"` |
| `tool_call` | 1 | Runs the tools, then ends `max_turns_reached`; `mur run` exits `1` with [`E-RUN-040`](diagnostics.md#e-run-040) | `max_turns_stop` with `stop_reason: "tool_call"` |

The default is no turn cap, so a turn cut at the output cap goes on to another turn.

#### Effort and thinking { #inference-effort-thinking }

`effort` and `thinking` sit beside `model` under `inference`, under each `inference.alternates`
entry and under `inference.compaction`. Each is sent unchanged, as a top-level key of the
[driver request](wit-interfaces.md#request-effort-thinking): nothing translates a value between
providers, so `effort` is the provider's own word. A key left unset is not sent.

```yaml
inference:
  transport: http
  model: gpt-5.6
  effort: high
  thinking: enabled
  driver: { artifact: murmur/driver-openai }
  alternates:
    - { name: cheap, model: gpt-5.6-luna, effort: low, driver: { artifact: murmur/driver-openai } }
  compaction:
    model: gpt-5.6-luna
    effort: low
```

| Call | `effort` and `thinking` sent |
|---|---|
| Agent-loop turn | The selected driver choice's: the primary's on `primary`, the alternate's own on an alternate |
| A hook's `run-inference` while it serves `on-compaction`, on the compaction model (`model: none` calls `inference.model`) | The compaction values below |
| Any other hook `run-inference` with `model: none` | The primary's |
| Any other hook `run-inference` naming a model | Neither |

The compaction model is `inference.compaction.model`, else `inference.model`. The compaction values:

| `inference.compaction` | Per key |
|---|---|
| absent | The primary's |
| with `model` | Its own value; nothing is inherited |
| without `model` | Its own value when it writes one, else the primary's |

The serving driver declares the values it takes in its own `murmur.yaml` — see
[Declaring effort and thinking](#driver-inference-settings). `mur run` and `mur doctor` refuse a
set value the driver does not declare for the model with [`E-RUN-070`](diagnostics.md#e-run-070),
after the model limits resolve and before any request leaves. Each alternate is checked against its
own driver; a value `inference.compaction` writes against the primary driver for the compaction
model. The first failure is reported, in this order: `inference.effort`, `inference.thinking`, each
alternate's `effort` then `thinking`, `inference.compaction.effort`,
`inference.compaction.thinking`.

Under `transport: process` only `inference.effort` and `inference.thinking` are valid. They reach
the process driver in [`launch-request`](wit-interfaces.md#process-effort-thinking) on every
harness launch, and are checked against the process driver's declaration for `inference.model`;
with no `inference.model` the harness picks its model, and only the driver's `inference_settings`
applies.

| Manifest | Refused with `E-MAN-003`, naming |
|---|---|
| `thinking` other than `enabled` or `disabled` | the field |
| `effort` that is not a string, is empty, is over 64 bytes or holds whitespace or a control character | the field |
| `inference.compaction.effort` or `inference.compaction.thinking` under `transport: process` | the field: `is not valid with transport: process` |

`reasoning_effort` and `thinking` inside [`inference.driver.config`](#field-inference) are each
driver's own keys; `mur` passes `driver.config` through unchanged.

A [roster member](roster.md#member-inference) may set `model`, `effort` and `thinking` in
`roster.yaml` in place of the primary's `inference.model`, `inference.effort` and
`inference.thinking`, for that member's sessions only.

#### Output cap: `inference.max_tokens` { #inference-max-tokens }

`inference.max_tokens` is the per-turn **output** cap — the `max_tokens` field of the payload the
runtime hands the driver, which every driver forwards verbatim to its provider API. It is
provider-agnostic and reaches every driver through the same wire field, so no `driver.config` entry
is needed for it.

[`context.max_tokens`](#field-context) is the context window; `inference.max_tokens` bounds a
single response.

At launch, each driver choice — the primary and every [alternate](#inference-alternates) — resolves
its limits once, from the manifest or else from the [`models:`](#driver-models) entry its driver
declares for its model:

| Limit | Manifest sets it | Else the driver's table lists the model | Else |
|---|---|---|---|
| Output cap | `inference.max_tokens`, for every choice | `max_output_tokens` | The launch is refused with [`E-RUN-052`](diagnostics.md#e-run-052), naming the choice, the model, the driver and `inference.max_tokens` |
| Context window | `context.max_tokens`, for every choice | `context_window` | No window: compaction does not run for that choice, and no seed budget applies |
| Input ceiling | — | `max_input_tokens`, when the entry declares it | None |

Every inference call has one **input budget**: the input ceiling, or the context window less the
output cap that call sends, whichever is smaller. Compaction's
[`threshold`](#field-inference) and the [`context.seed_budget`](#field-context) are fractions of it.

| Term | Value |
|---|---|
| Window | `context.max_tokens`, else the serving driver's `context_window` for the model |
| Output cap | The cap the call sends, from the table below |
| Ceiling | The serving driver's `max_input_tokens` for the model, when declared |
| Budget | `min(ceiling, window − output cap)`; a tie goes to the ceiling |

| Driver entry (window / cap / ceiling) | Manifest | Budget | Basis | Fires at threshold `0.5` |
|---|---|---|---|---|
| 1050000 / 128000 / 922000 | — | 922000 | `max_input_tokens` | 461000 |
| 1050000 / 128000 / — | `inference.max_tokens: 6000` | 1044000 | `context_window_less_output_cap` | 522000 |
| 1050000 / 128000 / 922000 | `context.max_tokens: 200000`, `inference.max_tokens: 8192` | 191808 | `context_window_less_output_cap` | 95904 |
| 1000000 / 8192 / — | `context.max_tokens: 200000`, `inference.max_tokens: 200000` | — | refused, [`E-RUN-055`](diagnostics.md#e-run-055) | — |

| Case | Result |
|---|---|
| No window | No budget: compaction does not run and no seed budget applies |
| A choice's output cap at or above its window | The launch is refused with [`E-RUN-055`](diagnostics.md#e-run-055), naming the window, the cap and the ceiling |
| `inference.compaction.max_tokens` at or above the compaction model's window | The launch is refused with [`E-RUN-055`](diagnostics.md#e-run-055) |
| A controller sets `inference.max_tokens` at or above any choice's window | Refused `422 no_input_budget` on the [control surface](control-surface.md#refusals); the cap in force is unchanged |

A choice whose model the table does not list, on a driver that declares
[`serves_only_listed_models: false`](#driver-models) or lists no models, draws
[`W-RUN-009`](diagnostics.md#w-run-009) once at launch, unless the manifest sets both keys; on
any other driver it is refused with [`E-RUN-068`](diagnostics.md#e-run-068) instead. `session_start` records each choice's numbers, its input
budget and where each came from in
[`model_limits`](observability-schemas.md#session-trace-tracejsonl), every `inference` line records
its call's `input_budget`, and [`mur doctor`](cli.md#mur-doctor) prints them.

Validation is one-sided: `0` is rejected at parse time, but a value larger than a given model's
documented maximum is neither rejected nor clamped — an over-large cap surfaces as the provider's
own error at request time.

| Call | Output cap sent |
|---|---|
| An agent-loop turn | The cap of the choice serving it. A controller's change to `inference.max_tokens` through the [control surface](control-surface.md) is the cap of every later turn, whatever the choice; until one is made, `GET /control` shows the cap the next turn uses |
| A hook's `run-inference` while the hook serves `on-compaction`: the threshold trigger, `mur run --resume … --resume-mode compact`, seed summarization | [`inference.compaction.max_tokens`](#field-inference) when set; otherwise as any other hook's call |
| Any other hook's `run-inference` | The `max_output_tokens` the primary driver's table declares for the model the hook calls — its own model, `inference.compaction.model`, or `inference.model`. When the table lists none, the primary choice's cap |

The anthropic driver caps extended thinking's `budget_tokens` to `max_tokens - 1`, so lowering
this value also squeezes a configured thinking budget.

##### When a turn hits the cap { #inference-max-tokens-reached }

On `transport: http`, a turn the provider stopped at the cap ends that turn, not the task:

| The capped turn | Result |
|---|---|
| The task's last allowed turn under [`inference.max_turns`](#inference-max-turns) | The task ends `ok`; every surface carrying the reply marks it as a fragment |
| The second in a row with no text and no tool call, even when it is also the last allowed turn | The task ends `failed`, [`task_failed`](observability-schemas.md#task-failed) cause `output_cap` |
| Any other | The runtime drops any tool call in it unrun, adds one user message stating the cut, and the task goes on |

`inference.max_turns: 1` allows one counted inference call per task, an agent-loop turn and a
hook's `run-inference` call alike, so a capped first turn is always the last and ends the task
`ok` with the fragment. [A turn cut at the output cap](../concepts/session-loop.md#output-cap)
gives the message's text and what a capped turn skips;
[`W-RUN-001`](diagnostics.md#w-run-001) lists what each outcome leaves behind.

A driver reaches this path by reporting `stop_reason: "max_tokens"` in its response. A driver whose
provider names the same condition differently normalizes it to that value.

#### Session spend ceiling: `inference.max_session_tokens` { #inference-max-session-tokens }

`inference.max_session_tokens` caps the tokens one session spends on inference. It counts every
driver call the session makes — each agent turn, and each hook's `run-inference` call, including
compaction and seed summarization. What each call is charged depends on the transport and on what
the provider reported, and each line of the trace's
[`inference`](observability-schemas.md#session-trace-tracejsonl) records shows which:

| Call | Charged |
|---|---|
| `transport: http`, the line carries both `input_tokens_actual` and `output_tokens_actual` | The provider's request, `input_tokens_actual + cached_tokens + cache_write_tokens`, plus its completion, `output_tokens_actual`. Thinking is never added |
| `transport: http`, any other line | `input_tokens + output_tokens`, the runtime's own counts of the request it built and the response it read |
| `transport: http`, a [failed call](observability-schemas.md#inference-failed) | The provider's request plus completion when its error payload reported both, otherwise the runtime's estimate of the request alone |
| `transport: process` | `input_tokens + output_tokens`, the counts the harness reports and its driver relays — see [`transport: process`](#transport-process) |

Under `transport: http`, before each driver call the runtime admits the call only if these three
fit under the ceiling together:

| Part | Value |
|---|---|
| Used | What every earlier call was charged, plus what calls still in flight reserved |
| The call's input | `input_tokens` of the request about to be sent: the runtime's estimate, anchored on the provider's last count of the conversation when there is one |
| The call's most output | The [output cap](#inference-max-tokens) the call sends |

A session with `inference.max_session_tokens` set therefore reserves the whole output cap for every
call: with the cap taken from the driver's table, that is the model's full output ceiling. Set
`inference.max_tokens` to reserve less.

When an agent turn's request is measured depends on whether any spend ceiling covers the session:

| In effect | The request is measured |
|---|---|
| `inference.max_session_tokens`, [`spend.machine_tokens_per_day`](config.md#spend), or both | Before it is sent, and admitted by that number |
| Neither, and the capsule declares a hook | Alongside the call, while the provider answers |
| Neither, and no hook | Only when the provider's response reports no counts of the call; otherwise the turn takes the provider's counts and its `inference` line says `"tokens_basis": "actual"` |

In every case the trace, the `on-inference` hook event and the spend meter carry the same
`input_tokens`.

A call that does not fit is never sent. The refusal appears as:

| Surface | What it says |
|---|---|
| `trace.jsonl` | A [`spend_ceiling_reached`](observability-schemas.md#spend-ceiling-reached) line naming the limit, the ceiling, what was used and what the call needed |
| `out/result.txt` in the [records directory](workdir.md#records-directory) | `stopped: spend ceiling reached: …`, ending with `retrying will not get past it` |
| A2A terminal status | `TASK_STATE_FAILED`, with the same `spend ceiling reached: …` text as its message |
| A hook's `run-inference` | `err` with the same text |
| `task_end`, `session_end` | `exit_status: "spend_ceiling_reached"` |
| [`mur run`](cli.md#mur-run-status) | `status:  spend_ceiling_reached`, [`E-RUN-040`](diagnostics.md#e-run-040), exit code `1` |

The first refusal latches. That task ends, and every later call and task in the session is refused
without reaching the provider; the session itself stays up.

A compaction hook whose call is refused decides what happens next:

| The hook returns | Outcome |
|---|---|
| `none` or `replace-context` | The session continues, and the next agent turn's admission decides |
| An error | The task and session end with `exit_status: "spend_ceiling_reached"`, not `failed`, and `out/result.txt` in the records directory reads `stopped: spend ceiling reached: …` |

A compaction hook error that follows no refused call ends the session as `failed`.

A call that is cancelled, fails to dispatch or returns a failed status is charged its input alone.
The sum of a session's `inference` lines never exceeds the ceiling, except by how far a response's
measured `output_tokens` runs past the call's reserved output — the runtime's count of a response
can be larger than the cap the provider applied.

| Setting | Bounds |
|---|---|
| `inference.max_session_tokens` | Tokens across the whole session, input and output |
| [`inference.max_tokens`](#inference-max-tokens) | One response's output |
| [`context.max_tokens`](#field-context) | The conversation's size against the context window, which drives compaction |
| [`spend.machine_tokens_per_day`](config.md#spend) | Tokens across every run on the machine per UTC day |

Under `transport: process` there is nothing to admit: the harness reaches its provider itself, and
the runtime learns what a turn cost only once that turn is over. Each closed turn is charged and
the ceiling is asked afterwards, so a ceiling stops the *next* turn rather than the one that
reached it, and the session's total can overshoot by at most one harness turn. The run stops the
same way it does under `http` — the same sentence, the same `spend_ceiling_reached` line, the same
`exit_status` — and the harness is killed at once rather than given its exit grace. A ceiling set
against a process driver whose `describe()` reports no usage is refused at launch with
[`E-RUN-038`](diagnostics.md#e-run-038).

A delegated child is bounded by its own `inference.max_session_tokens` and by the machine ceiling,
not by its parent's session ceiling.

#### Retrying transient failures: `inference.retry` { #inference-retry }

A driver call that fails transiently is made again: the same request, through the same driver
choice, after a wait. This covers every agent turn and every hook's
[`run-inference`](wit-interfaces.md#murmurruntimeinference), which is how compaction calls the
model. The model never sees the failed attempt, no hook fires for it, and nothing from it is
committed to the conversation, the continuation or `out/result.txt`.

```yaml
inference:
  retry:
    max_retries: 6          # 0–20; 0 disables retrying
    initial_delay_ms: 1000  # 1–60000
    max_delay_ms: 60000     # 1–3600000, and >= initial_delay_ms
```

| Key | Type | Default | Bounds |
|---|---|---:|---|
| `max_retries` | integer | `6` | 0–20. The most retries one call makes after its first attempt; `0` disables retrying |
| `initial_delay_ms` | integer | `1000` | 1–60000. The backoff before the first retry |
| `max_delay_ms` | integer | `60000` | 1–3600000, and at least `initial_delay_ms`. The longest backoff, and the longest wait a provider may ask for |

A value outside its bounds fails the manifest parse with `E-MAN-003` naming the key, as
`inference.retry.<key>`; a `max_delay_ms` below `initial_delay_ms` names `inference.retry.max_delay_ms`.

A failure is transient when one of these holds, checked in order:

| Rule | Retried |
|---|---|
| The provider rejected the credential | Never |
| The driver's result carries [`transient: "false"`](wit-interfaces.md#murmurtoolrun) | No |
| The driver's result carries `transient: "true"`, as a driver reports a stream that broke after the provider answered `200` | Yes |
| The connection broke before a response arrived: reset, terminated, timed out, or the response was incomplete | Yes |
| The provider answered `408`, `429`, or a `5xx` other than `501` and `505` | Yes |
| Anything else, including a refused connection, a DNS or TLS failure, and every other `4xx` | No |

The wait before retry *k* (counting from 0) is drawn uniformly from `[d/2, d]`, where
`d = min(max_delay_ms, initial_delay_ms × 2^k)`. When the provider's response carried
`retry-after-ms` or `retry-after` (seconds, or an HTTP date), the wait is exactly that value.

The runtime stops retrying, and the call fails as it would have without retries, in four cases:

| Case | `retry_stopped` on the call's `inference` record |
|---|---|
| `max_retries` retries were already made | `max_retries` |
| The provider asked for a wait longer than `max_delay_ms` | `retry_after` |
| The wait would end at or after the session's [deadline](cli.md#mur-run-deadline) | `deadline` |
| The [spend ceiling](#inference-max-session-tokens) refuses the next attempt | None: the ordinary `spend_ceiling_reached` line and ending are written |

When a failed call was retried, or one of the first three cases stopped its retrying, the task's
failure reason ends with the number of attempts and the stop. The reason is what
[`task_failed`](observability-schemas.md#task-failed) records, `out/result.txt` holds and
[`E-RUN-040`](diagnostics.md#e-run-040) prints:

| The call | Reason |
|---|---|
| Took 3 attempts, then stopped at `max_retries` | `HTTP 503: … (3 attempts; retry stopped: max_retries)` |
| Was not retried, because the wait would pass the deadline | `HTTP 429: … (1 attempt; retry stopped: deadline)` |
| Was retried once, then failed on a failure that is not transient | `HTTP 400: … (2 attempts)` |

The failed call's `inference` record keeps the provider's error text alone in `error`, and names the
same facts in `attempts` and `retry_stopped`.

Every attempt is admitted against the spend ceilings before it is sent, and no admission is held
during a wait. What a failed attempt that is retried costs:

| The attempt failed on | Charged |
|---|---|
| A provider status, or a connection that broke before a response | Nothing |
| A failure the driver marked transient | What any [failed call](observability-schemas.md#inference-failed) is charged: the provider's report from its error payload, otherwise the request's estimate |

A cancel during a wait ends the task as canceled, in phase `inference`. A hook's call has no cancel
of its own and does not consult the hook's `limits.deadline_seconds`: a wait that outlasts it ends
the hook as a slow provider call would.

Text a failed attempt already streamed to an A2A client stays on the stream, followed by a final
empty text frame; the answer the task commits is the retry's.

Each retry writes one [`inference_retry`](observability-schemas.md#inference-retry) line to
`trace.jsonl`. The call keeps one `inference` record, which carries `attempts` when it took more
than one. Retries do not count as turns, against `inference.max_turns`, or in the turn and token
totals.

Refused under `transport: process` with `E-MAN-003`: `is not valid with transport: process; the
harness retries its own provider calls`.

#### Tool refresh: `inference.tool_refresh` { #inference-tool-refresh }

The tool list the model is offered is built from the session's installed artifacts at the start of
each task, and every inference call of that task sends it unchanged until the installed set
changes. A change the model made itself, with [`pull-artifact`](runtime-provided-tools.md#pull-artifact)
or [`remove-artifact`](runtime-provided-tools.md#remove-artifact), is in the tool list of its next
inference call, whatever this field says: the model asked for it and calls it next. That call
misses the provider's prompt cache for its whole prompt, and its `tools_refreshed` line names the
trigger `agent`.

Any other change, such as a script capsule's [`manage.pull`](wit-interfaces.md#murmurartifact-managermanage),
is added at the boundary `inference.tool_refresh` names:

| Value | The installed artifact is offered from | Cost |
|---|---|---|
| `compaction` (default) | The first inference call after a compaction replaces the context, or the start of the next task, whichever comes first | The tool list and system prompt miss the provider's prompt cache on that call. The conversation already misses it after a compaction |
| `immediate` | The next inference call | That call misses the provider's prompt cache for its whole prompt |

The tool list sits at the head of the prompt the provider caches, so any change to it is a cache
miss for everything after it — see [Measured cost](#inference-tool-refresh-cost).

Compaction runs only when the conversation reaches the [context window](#field-context), which
may be many turns away or never within a task.

A session that installs nothing sends the same tool list on every call under either value.

What the model can do with an artifact once it is offered depends on its runtime:

| Pulled artifact | Offered | Callable |
|---|---|---|
| `runtime: skill` | Yes, with no input parameters | Yes: calling it returns the body of its `SKILL.md` |
| The skill named by [`inference.system_prompt_artifact`](#inference-system-prompt-artifact) | No | — |
| A tool not declared in `artifacts:` | Yes | Yes: a pulled tool joins the dispatch allowlist |
| `runtime: driver` or `runtime: hook` | No | — |

Each refresh writes a [`tools_refreshed`](observability-schemas.md#tools-refreshed) line to
`trace.jsonl` just before the `inference` line of the call that carries the new list, and
`session_start.tool_refresh` records the value in effect.

Refused under `transport: process` with `E-MAN-003`: the harness owns its tool list.

##### Measured cost { #inference-tool-refresh-cost }

Three consecutive calls of one conversation against OpenAI `gpt-5.6-luna` through
`murmur/driver-openai`, each within seconds of the last, with the same system prompt and each
call's messages beginning with every message of the call before:

| Call | Tool list | Input tokens | Read from cache |
|---|---|---:|---:|
| Before the install | One skill | 3,325 | 3,303 |
| First call carrying the new list | One skill added, sorting first | 3,359 | 0 |
| The call after | Unchanged since the previous call | 3,378 | 3,356 |

The same session's tool list and system prompt count 347 tokens by the runtime's own estimate: that
is what a `compaction` refresh gives up, against the whole prompt for an `immediate` one.

### `transport: process` — harness subprocess { #transport-process }

Murmur runs a harness CLI as a subprocess and communicates over stdin/stdout, driving it through
the [process driver](#process-driver) the manifest names. Authentication is whatever that harness
is already configured with: credentials under this transport are the harness's own, and murmur
neither holds nor controls them.

```yaml
artifacts:
  - name: local/my-process-driver
    version: "0.1.0"
    runtime: driver
capabilities:
  env:
    allow: [HOME]        # every variable the driver's describe() requires
inference:
  transport: process
  driver:
    artifact: local/my-process-driver
  max_turns: 10
```

| Behaviour | Details |
|---|---|
| Binary | `inference.command` when set, otherwise the executable the driver's `describe()` names, looked up on `PATH`. A binary that cannot be resolved refuses the launch with [`E-RUN-006`](diagnostics.md#e-run-006). |
| Version check | The binary is run with the driver's version arguments. A version the driver was not tested against, or one that cannot be read, is [`W-RUN-002`](diagnostics.md#w-run-002) and the run proceeds. |
| Tool dispatch | When the capsule declares tool artifacts, murmur stands up a loopback tool server and hands the driver its URL, its token and the capsule's tool names; the driver points its harness at them, the model calls those tools, and murmur executes them. An image a tool [attaches](wit-interfaces.md#tool-attachments) to its result is returned after the result's text as an MCP `image` item, under the [`context.images`](#context-images) checks, with `max_per_turn` counted per tool call; whether the model sees it is up to the harness. With no tools declared, the harness runs with no tools. |
| Environment | The harness starts with an empty environment, then receives the host values of the names [`capabilities.env.allow`](#field-capabilities) declares, whatever the driver's launch plan sets, the host's `USER` and `LOGNAME`, and the session's runtime and records directories. See [Process environment](#process-environment). |
| Turn limit | One model action — a message or a tool call — is one turn, bounded by `inference.max_turns`. A turn past the limit ends the run with [`E-RUN-033`](diagnostics.md#e-run-033). |
| Inactivity limit | A run with neither a line of harness output nor a tool call for 600 seconds is killed with [`E-RUN-035`](diagnostics.md#e-run-035). A harness that is working is never interrupted for taking a long time. |
| Interrupt grace | A harness sent a graceful interrupt has 10 seconds to end on its own before it is killed. Both this and the inactivity limit are fixed, not manifest settings. |
| Cancellation | [`CancelTask`](../how-to/capsules-a2a-messaging.md#cancelling-a-running-task) interrupts the harness the way the driver's `describe()` declares: `stdin-message` writes the launch plan's interrupt bytes to its stdin, `signal-int` sends it `SIGINT`, and `unsupported` kills it outright. A graceful interrupt gets the interrupt grace above. The task is `TASK_STATE_CANCELED` either way, and the capsule, its queue and its conversation keep going. |
| Result | The harness's final result text is written to `out/result.txt` in the session's [records directory](workdir.md#records-directory). A turn the harness reports as failed is [`E-RUN-033`](diagnostics.md#e-run-033), naming why. |
| Observability | Session, inference and tool hooks, `trace.jsonl` and OTel spans are all emitted normally. |
| Token counts | The harness's own, as its driver reports them, in the `inference` line's `input_tokens` and `output_tokens` — this transport has no runtime estimate, so `input_tokens_actual` and `output_tokens_actual` stay absent. A driver that reports no usage leaves both counts absent, which is not the same as zero. |
| Spend ceilings | [`inference.max_session_tokens`](#inference-max-session-tokens) and [`spend.machine_tokens_per_day`](config.md#spend) are enforced against those reported counts. |
| Hook `run-inference` | Unavailable: a hook's [`run-inference`](wit-interfaces.md#murmurruntimeinference) call returns an error, sends nothing, counts toward no spend ceiling, and writes nothing to the trace. |
| Compaction | Does not run. `context.max_tokens` and `inference.compaction` parse but are inert under this transport, except `inference.compaction.max_tokens`, `inference.compaction.driver_config`, `inference.compaction.effort` and `inference.compaction.thinking`, which are refused; the harness manages its own context. |
| Tool refresh | The harness's. [`inference.tool_refresh`](#inference-tool-refresh) is refused with `E-MAN-003`; the tool list is bound once per task. |
| Context seeding | Does not run. The `context.seed_budget` keys parse but are inert, and a `seed-context` an `on-task-start` hook returns is recorded as a rejected [`context_seed`](observability-schemas.md#context-seed) with `reason: "unsupported_transport"`. |
| Conversation | The harness's. Murmur keeps no message list and writes no `conversation.jsonl`; it maps each context to the harness's own session id in a [harness session map](workdir.md#harness-session-map), which is what [`lifecycle.conversation: threaded`](#lifecycle-conversation) and [`mur run --resume`](cli.md#mur-run) continue. A session the harness cannot find fails the turn with [`E-RUN-036`](diagnostics.md#e-run-036). |

#### Process driver { #process-driver }

A process driver is a `runtime: driver` artifact that exports the
[`murmur:driver/process`](wit-interfaces.md#murmurdriverprocess) interface: it knows how to drive
one harness. It is granted nothing: no environment, no files, no network, and no Murmur host
interface.
It needs no `inference_auth:` block.

```yaml
capabilities:
  env:
    allow: [HOME]            # every variable the driver's describe() requires
artifacts:
  - name: local/my-process-driver
    version: "0.1.0"
    runtime: driver
inference:
  transport: process
  driver:
    artifact: local/my-process-driver
    config: {}               # optional; handed to the driver as JSON
```

`mur run` loads the named driver and checks it in this order. The first check that fails refuses the
launch:

| Check | Refused with |
|---|---|
| The artifact exports `murmur:driver/process` at the version the served [WIT level](wit-levels.md) lists | [`E-WIT-LEVEL-001`](diagnostics.md#e-wit-level-001) when it exports only another version; [`E-RUN-029`](diagnostics.md#e-run-029) when it exports none |
| It instantiates with no grants, and `describe()` returns usable variable names | [`E-RUN-032`](diagnostics.md#e-run-032) |
| Every variable `describe()` requires is declared in `capabilities.env.allow` | [`E-CAP-019`](diagnostics.md#e-cap-019) |
| `describe()` reports usage, or no spend ceiling is in effect | [`E-RUN-038`](diagnostics.md#e-run-038) |

A `transport: http` manifest whose driver exports the process interface is refused with
[`E-RUN-030`](diagnostics.md#e-run-030).

### `inference.system_prompt` / `system_prompt_file` { #inference-system-prompt }

`inference.system_prompt` and `inference.system_prompt_file` inject a static prompt as the
top-level `system` parameter on every API call, including the first turn and every subsequent turn
in a multi-turn session.

```yaml
# Option A: inline text
inference:
  system_prompt: |
    You are a strict code reviewer.
    Always respond in JSON.

# Option B: load from a file next to murmur.yaml
inference:
  system_prompt_file: conventions.md
```

Rules:

- **At most one prompt source.** Setting more than one of `system_prompt`, `system_prompt_file`
  and [`system_prompt_artifact`](#inference-system-prompt-artifact) fails with `E-MAN-003`.
- **A relative file path resolves against the manifest**: the folder holding `murmur.yaml`, or
  the installed package — see [Paths a manifest names](#manifest-relative-paths).
- **The file is read once at launch**, before any inference call. If it is missing or unreadable,
  `mur run` exits with `E-RUN-009` before making any API call.
- **File content is used verbatim** — whitespace is preserved and no trimming is applied. Inline
  `system_prompt` text is trimmed at parse time.
- With no prompt source set and no [default system prompt](#default-system-prompt), no `system`
  parameter is emitted.
- **A run can override whatever is declared here.** [`mur run --system-prompt`](cli.md#mur-run)
  replaces all three sources, and the default, for that invocation only and leaves `murmur.yaml`
  untouched.

#### Default system prompt { #default-system-prompt }

An agent capsule that sets none of `system_prompt`, `system_prompt_file` and
`system_prompt_artifact` uses the file `instructions.md` beside its `murmur.yaml` as its system
prompt, exactly as `system_prompt_file: instructions.md` would:

```text
my-agent/
├── murmur.yaml        # inference: block, no prompt key
└── instructions.md    # the system prompt
```

| Step | What happens |
|---|---|
| `mur build` | Packs `instructions.md` into the `.mur.zip` with no `requires_files:` entry. |
| `mur run --manifest <path>` | Reads it from the folder holding `murmur.yaml`. |
| `mur run --capsule <scope>/<name> --capsule-version <version>` | Reads it from the installed package. |
| `mur run --explain-scope` | Prints a `default_system_prompt` row under `Manifest files` — see [Paths a manifest names](#manifest-relative-paths). |
| [`mur doctor`](cli.md#mur-doctor) | Prints `System prompt: instructions.md`. |
| `mur deploy` | Uploads it beside `murmur.yaml`. |

Rules:

- **The name is exact**: `instructions.md`, lowercase, at the root beside `murmur.yaml`. A file in
  a subfolder is not read.
- **The work folder and the current directory are never searched.** A project's own
  `instructions.md` never becomes a capsule's prompt. Files in the work folder such as `AGENTS.md`
  reach the prompt only through [`inference.instruction_files`](#inference-instruction-files).
- **A declared source wins.** Any of the three prompt keys, or `mur run --system-prompt` (an empty
  value included), turns the default off.
- **No `instructions.md`** means no system prompt. A file that exists but cannot be read fails the launch with `E-RUN-009`, as for `system_prompt_file`.

### `inference.instruction_files` { #inference-instruction-files }

`inference.instruction_files` lists files in the work folder that become part of the system prompt.
Repositories keep their conventions for coding agents in files such as `AGENTS.md` and `CLAUDE.md`;
listing them hands those conventions to the agent on both transports.

```yaml
inference:
  system_prompt: "You review pull requests."
  instruction_files: [AGENTS.md, CLAUDE.md]
```

A listed file becomes part of the system prompt, so list a file only for a repository you trust.
Its text is not marked as untrusted content.

At launch the runtime reads each listed file once and appends one block per file to the system
prompt, after the manifest's own prompt (or the [`mur run --system-prompt`](cli.md#mur-run) text
that replaces it), in manifest order. Every task of the session gets the same prompt. An edit to a
listed file applies from the next session.

Each block is a header line and the file's text, with trailing line endings removed:

| Case | Header |
|---|---|
| Read whole | `[Instruction file: AGENTS.md]` |
| The same file listed again under another name | `[Instruction file: AGENTS.md (also listed as CLAUDE.md)]` |
| Larger than 32 KiB | `[Instruction file: AGENTS.md, first 32768 of 51200 bytes]` |
| Both | `[Instruction file: AGENTS.md (also listed as CLAUDE.md), first 32768 of 51200 bytes]` |

Each entry resolves against the work folder. What happens to it:

| Entry | Result | `status` in the trace |
|---|---|---|
| A UTF-8 text file in the work folder, or a link to one | Read; contributes a block | `read` |
| No such path, or a link whose target does not exist | Skipped | `missing` |
| A file an earlier entry already read, under another name | Named in the earlier block's header | `same_file` |
| A link that leads outside the work folder | Not read | `outside_work_folder` |
| A directory, FIFO, socket or device | Skipped | `not_a_file` |
| Bytes that are not UTF-8 | Skipped | `not_utf8` |
| Nothing but whitespace | Skipped | `empty` |
| Any other read failure | Skipped | `unreadable` |

Rules:

- **Entries are relative to the work folder.** An empty entry, an absolute path or any `..`
  component fails the launch with `E-MAN-003`, naming `inference.instruction_files[<index>]` and
  the entry. `./AGENTS.md` and `AGENTS.md` name the same file.
- **32 KiB per file.** A larger file is cut at the last whole character at or below 32768 bytes,
  and its header gives both sizes. The limit matches the default of Codex's `project_doc_max_bytes`,
  so a file Codex loads whole loads whole here. It is fixed, not a manifest field.
- **Only the listed paths are read.** A file with a listed name in a subdirectory is not loaded;
  the session's `MURMUR.md` lists where such files are, in its `## Instruction Files` section,
  which is present only when this field is set.
- **`@path` imports inside a listed file are not followed.** The text is used as written.
- **Nothing outside the work folder is read**, including the host user's own `~/.claude/CLAUDE.md`
  or `~/.codex/AGENTS.md`, and no parent directory of the work folder is searched.
- **The trace records every entry.** `session_start.instruction_files` gives each entry's status,
  and for a read file its size, the bytes included and their SHA-256. See
  [`session_start`](observability-schemas.md#session-trace-tracejsonl).
- **An empty list reads nothing** and is recorded as `[]`. Without the field the system prompt is
  exactly what the prompt fields make it.

On `transport: process` the composed prompt is what the process driver is handed. The
`driver-claude-code` driver keeps Claude Code's own loading of `CLAUDE.md` off, so these blocks are
the only project instructions the harness gets — see
[Run a capsule on a subscription](../how-to/run-capsule-on-subscription.md).

---

## Hook artifacts { #hook-artifacts }

Declare hook artifacts with `runtime: hook` in `artifacts:`. Hook artifacts are WASM components
that implement `murmur:hook/lifecycle`; the runtime calls them at fixed lifecycle points, and what
it does with a successful return value is set by the hook's own `commit_policy`.

```yaml
artifacts:
  - name: murmur/hook-debug
    version: "{{ v.murmur_hook_debug }}"
    runtime: hook

observability:
  otel_endpoint: "http://localhost:4318"
```

| Behaviour | Details |
|---|---|
| Model visibility | Hook artifacts are not included in the tool inventory or the `MURMUR.md` installed-tool list. |
| Invocation order | Multiple hooks are invoked in manifest declaration order for each event. |
| Failure handling | A hook that returns an error does not abort the agent loop. The error is appended to `logs/hook-<name>.log` in the session's [records directory](workdir.md#records-directory). For an `execution_mode: async` hook it is also recorded as a `hook_dispatch_error` event in `trace.jsonl`, since the log is otherwise the only place it appears. A blocking hook's error is additionally surfaced to the agent loop, which is fatal only for compaction. |
| Workdir access | A hook sees one directory, and only where its entry in the capsule manifest grants a `filesystem.scope` — see [Hook capabilities](#hook-capabilities). |
| Reference hook | `murmur/hook-debug` writes one JSON object per event to `workdir/hook-debug.jsonl`. |
| Call deadline | Each hook lifecycle call gets its own wall-clock budget: `capabilities.limits.deadline_seconds` on the hook's own `artifacts:` entry, else the capsule-wide `capabilities.limits.deadline_seconds`, else 30 seconds — well below the capsule-wide 600-second default, so one wedged hook cannot stall a session for most of ten minutes per event. Time a hook spends waiting on its own `run-inference` calls counts against it. |

### Hook contract fields { #hook-contract-fields }

These three fields live in the **hook artifact's own** `murmur.yaml`, not in the capsule manifest
that installs it. They are the hook author's declaration of what the hook does, so a capsule
operator cannot change them by editing their own manifest.

| Field | Values | Default | Meaning |
|---|---|---|---|
| `binding` | `on-stage`, `on-session-start`, `on-task-start`, `on-inference`, `on-tool-call`, `on-shell`, `on-compaction`, `on-task-end`, `on-session-end` | absent — the hook receives every event | Which lifecycle event(s) the hook is dispatched for. |
| `execution_mode` | `blocking`, `async` | `blocking` | Whether the agent loop waits for the hook. A binding that commits an arm must be `blocking`, so `async` requires `commit_policy: none`. `on-stage` must be `blocking`. |
| `commit_policy` | `none`, `write-manifests`, `replace-context`, `reopen-task`, `seed-context`, `deny` | `none` | What the runtime does with the hook's successful output. |

**`binding` is the single source of truth for what a hook can commit**, and `commit_policy` is
checked against it when the capsule is staged. Each binding honors exactly one output, so it admits
exactly one `commit_policy` — plus `none`, which is always valid and means the hook only observes:

| `binding` | Valid `commit_policy` |
|---|---|
| `on-stage` | `write-manifests` or `none` |
| `on-compaction` | `replace-context` or `none` |
| `on-task-end` | `reopen-task` or `none` |
| `on-task-start` | `seed-context` or `none` |
| `on-shell` | `deny` or `none` |
| `on-tool-call` | `deny` or `none` |
| `on-inference` | `none` only — `on-inference` commits an `artifact` output, which has no `commit_policy` spelling |
| `on-session-start`, `on-session-end` | `none` only — these events commit nothing |
| absent (all events) | any value except `deny` |

Declaring a `commit_policy` the `binding` cannot honor is an error at capsule-staging time, before
the hook component is compiled or run. For example `binding: on-task-end` with
`commit_policy: replace-context` fails with:

```
hook my-hook@1.0.0 invalid config: commit_policy 'replace-context' is not valid for binding
'on-task-end'; binding 'on-task-end' honors commit_policy 'reopen-task'
```

`commit_policy: deny` additionally requires an explicit `binding:` of `on-shell` or
`on-tool-call`. It is the one policy an omitted `binding:` cannot carry: `deny` is answered at a
decision point standing in front of a call, and a hook that does not name which of the two events
it gates would be asked to decide on calls it was never written to judge. Omitting `binding:` with
`commit_policy: deny` fails with:

```
hook my-hook@1.0.0 invalid config: commit_policy 'deny' requires an explicit binding: 'on-shell'
or 'on-tool-call'; a hook with no binding: is dispatched at every event, including decision
points it was not written to decide
```

A hook declaring `commit_policy: deny` is a **policy hook**. It is called immediately before the
call it gates is dispatched, is handed the resolved identity of what is about to run, and returning
`deny(reason)` means the call does not happen. See
[Policy hooks](../concepts/hooks.md#policy-hooks) for what a policy hook decides on and what
happens when one fails.

See [What each handler can commit](wit-interfaces.md#what-each-handler-can-commit) for the runtime
side of the same table.

### Async hook execution { #hook-overflow }

An `execution_mode: async` hook is instantiated once for the session and reused for every event:
state the hook keeps in memory — a running counter, a buffered span, an open client — survives
across calls. Each async hook has its own bounded, ordered job queue and a dedicated worker that
drains it one call at a time, so dispatching an event to an async hook returns immediately and
calls to that hook are never reordered or run concurrently with each other. Every async hook's
queue is drained, and its in-flight call awaited, before the session ends, so a queued
`on-session-end` call — a final metrics export, for example — is not lost when the session tears
down. A hook still working when the drain's bounded budget runs out is abandoned and reported the
same way any other hook fault is.

`on_overflow:` on the capsule's own `artifacts:` entry controls what happens when that hook's queue
is full, which only happens when the hook is falling behind the rate of lifecycle events:

| Value | Behaviour |
|---|---|
| `drop` (default) | The event is discarded and counted. Dispatch never waits, so a slow or stuck async hook cannot delay the agent loop. |
| `block` | Dispatch waits for the hook's worker to make room. No event is lost, at the cost of putting a slow hook back on the critical path. |

```yaml
artifacts:
  - name: murmur/hook-grafana
    version: "{{ v.murmur_hook_grafana }}"
    runtime: hook
    on_overflow: block   # wait for room instead of dropping events under load
```

An async hook's output is always discarded, even an arm that would be honored for a blocking hook
on the same binding: nothing waits for its answer, so there is nowhere to apply it. That is why
`execution_mode: async` is only valid with `commit_policy: none`.

---

## Capability validation { #capability-validation }

### Network allow entries

Accepted forms:

- full URL: `https://api.example.com`
- host only: `api.example.com`
- host + port: `localhost:11434`

A URL entry must carry no path, query or fragment, and its scheme must be `http` or `https`.
Anything else fails with [`E-CAP-001`](diagnostics.md#e-cap-001).

An entry is for connecting out. Every port it implies is
[held by the session's egress proxy](containment.md#held-ports) for the whole session, so a server
inside the capsule serves on a port no entry names.

**Reaching a server on the host.** A server the host runs on `127.0.0.1:8091` is reachable from
the capsule's commands through an entry naming that address and port:

```yaml
capabilities:
  shell:
    allow: [curl]
  network:
    allow: ["127.0.0.1:8091"]
```

```bash
curl http://127.0.0.1:8091/
```

**Serving inside the capsule.** A server a command starts listens on a port no entry names, and
later shell calls of the same session reach it on loopback. Nothing outside the session reaches it.

```yaml
capabilities:
  shell:
    allow: [bash, python3, curl]
  network:
    allow: ["127.0.0.1:8091"]
```

```bash
# one shell call
python3 -m http.server 8092 >server.log 2>&1 &
# a later shell call
curl http://127.0.0.1:8092/
```

The same server on `8091` fails with `EADDRINUSE`, and the shell result names the entry holding
the port.

A request an artifact sends through its [credential gateway](#artifact-gateway) does not consult
this list, so a gateway's upstream need not appear in it.

### Filesystem scope

- must be relative, not absolute
- cannot escape the workdir via `..`

A scope that breaks either rule fails with [`E-CAP-002`](diagnostics.md#e-cap-002). See
[What bounds a WASM artifact](containment.md#artifact-boundary).

### Read-only paths { #read-only-paths }

`capabilities.filesystem.read_only` lists workdir-relative subtrees the capsule reads but does not
write:

```yaml
capabilities:
  filesystem:
    read_only:
      - tests
      - bench/fixtures
```

Each entry follows the same two rules `scope` does — relative, and no `..` that escapes the
workdir — and an entry that breaks either fails with [`E-CAP-012`](diagnostics.md#e-cap-012) at
staging, before any registry pull, workdir creation or component instantiation. An empty or
whitespace-only entry is dropped at parse.

An entry names a subtree of the workdir root, matched a path component at a time:

| Entry | Covers | Does not cover |
|---|---|---|
| `tests` | `tests`, `tests/a`, `tests/a/b`, `./tests/a`, `<workdir>/tests/a` | `tests2`, `testsuite/a`, `atests`, `build/tests` |

A candidate path is resolved against the workdir before it is matched: an absolute path, a
relative one and a symlink into the subtree all produce the same rule and the same recorded path.
A path that resolves outside the workdir is not covered by any entry — what reaches it is decided
by the directory the artifact is granted and, on a kernel-enforcing host, by Landlock.

**What the runtime refuses.** The check runs on the resolved call, before dispatch and before any
[policy hook](../concepts/hooks.md#policy-hooks) is asked. It refuses what it can positively
identify as a write:

| Call | Identified as a write when |
|---|---|
| Shell (`-c` script body) | A redirection — `>`, `>>`, `>\|`, `&>`, `&>>`, `N>`, `N>>` — names a covered path |
| Shell | A covered path is in a write-target position of `tee`, `rm`, `rmdir`, `unlink`, `shred`, `truncate`, `mkdir`, `touch`, `chmod`, `chown`, `patch` (any non-flag argument), `mv`, `cp`, `install`, `ln` (the last one), `sed` (with `-i`/`--in-place`), or `dd` (the `of=` value) |
| Tool | A covered path is the string value of `dest`, `dest_path`, `destination`, `destination_path`, `target_path`, `output_path`, `out_path`, `new_path` or `to` |
| Tool | A covered path is the string value of `path`, `file_path`, `filepath`, `filename` or `file`, **and** the same JSON object also carries `content`, `contents`, `text`, `data`, `body`, `new_str`, `new_string`, `replacement`, `patch` or `diff` |

Tool-input keys are matched case-insensitively with `-` and `_` folded, and the pairing rule is
evaluated per JSON object, so a nested edit list is read the same way a flat input is. A path with
no content key beside it is a read.

A refused call does not run: no `shell` record and no `tool_call` record is written, and the model
receives an error naming the path, the rule, that nothing ran, and that the path is still
readable. See [`protected_path_denied`](observability-schemas.md#protected-path-denied).

**What a tool declares about its own input.** A tool artifact says which of its inputs are
filesystem destinations, which are payload it only stores, and which destinations it derives from
an input rather than reading whole — with JSON Schema's `format` keyword on its own properties and
one keyword at the root of its own [`input_schema`](#input-schema):

| Declaration | Written on | Effect |
|---|---|---|
| `"format": "murmur-destination"` | A string property | The value at that location is checked against every `read_only` entry, wherever in the input it sits |
| `"format": "murmur-opaque"` | An object or array property | The key-name rules above do not descend into that subtree |
| `"murmur-destinations": [...]` | The schema root, beside `type` and `properties` | Every entry is resolved against the input and checked the same way |

```yaml
input_schema: |
  {"type":"object","properties":{
    "edits":{"type":"array","items":{"type":"object","properties":{
      "path":{"type":"string","format":"murmur-destination"}}}},
    "note":{"type":"object","format":"murmur-opaque"}}}
```

An annotation refines where the runtime looks, never whether it refuses: nothing in a schema
permits a path, and every refusal is still decided by the operator's own `read_only` entries.

| Case | Behaviour |
|---|---|
| A tool that declares nothing | Judged by key name, exactly as the table above describes |
| `murmur-opaque` on a string property | Ignored; the key-name rules keep running on the object that carries it |
| `murmur-destination` inside a subtree marked `murmur-opaque` | Still checked |
| `murmur-opaque` on the schema's top level | The key-name rules do not run on that tool's input at all; only its declared destinations are checked |
| An annotation behind a `$ref` | Not resolved, so that tool keeps the key-name rules |

A refusal a declared destination triggered names the location in the model's error and in the
trace record: `edits[].path` for the schema above.

**Destinations derived from an input.** A tool whose real write is a fixed path *under* one of its
inputs — a graph database under `<repo_path>/.murmur`, where `repo_path` is a read source —
declares it at the schema root, in a `murmur-destinations` array:

```yaml
input_schema: |
  {"type":"object",
   "properties":{"repo_path":{"type":"string"},"file":{"type":"string"}},
   "murmur-destinations":["{repo_path}/.murmur"]}
```

Each entry is a braced input location, optionally followed by `/` and a relative suffix:

| Entry | Means |
|---|---|
| `{repo_path}/.murmur` | `.murmur` under every string at `repo_path` |
| `{repo_path}` | Every string at `repo_path`, unmodified |
| `{paths[]}` | Every string in the `paths` array |
| `{edits[].path}` | Every `path` string in the `edits` array |

The empty list, `"murmur-destinations": []`, declares that the tool writes nothing named by or
derived from its input.

The location is spelled the way a refusal names it — object keys joined with `.`, `[]` for an array
step. The braces are mandatory, so `repo_path/.murmur` is malformed. A suffix is relative and stays
inside what the location named: a leading `/`, an empty component, a `.` or `..` component and a
`\` anywhere are each rejected, as is an entry naming a location the schema does not declare.

Validity is all-or-nothing. One malformed or dangling entry, or a value that is not an array of
strings, discards the whole list: no derived destination is checked and the tool is judged exactly
as one that declared no list at all.

A capsule that declares `read_only` and installs a tool whose schema leaves a path-shaped or
destination-shaped property to the key-name rules fires
[`W-SEC-018`](diagnostics.md#w-sec-018) at staging, naming the tool and every such property. Which
declaration silences which property:

| Declaration | Silences the warning for |
|---|---|
| `"format": "murmur-destination"` | The property it sits on, and no sibling |
| `"format": "murmur-opaque"` | The property it sits on, only where the schema declares that property an object or array — the only place it takes effect — and everything inside that subtree |
| `"murmur-destinations": [...]`, the empty list included | The whole tool |

**What no declaration can say.** A property that is a destination under some input values and a
read source under others: a `repo` a tool writes under `checkout`, `reset --hard`, `stash pop`,
`pull`, `merge` and `cherry_pick`, and reads under `log`, `diff`, `show` and `status`. Neither a
`format` value nor a `murmur-destinations` entry takes a condition, so such a property stays
undeclared and falls back on its name: it is judged by the key-name rules if its name is in the
tables above, and not checked at all if it is not. `repo` is in neither table, so a tool with that
shape is contained there only by `capabilities.filesystem.scope`.

**What it does not refuse.** Everything the dispatch check cannot positively identify — command
substitution, `eval`, a binary outside the table above, and an allowlisted interpreter's own file
I/O. Declaring `read_only` alongside an interpreter in `capabilities.shell.allow` fires
[`W-SEC-017`](diagnostics.md#w-sec-017) at staging, naming that binary. Nor does it descend into a
subtree a tool declared `murmur-opaque`, so a destination the same tool did not declare is not
seen there. The declaration is also not a defence against a malicious artifact: see
[Access control](../concepts/access-control.md#read-only-paths).

`mur run --explain-scope` and `mur doctor` both print the declared subtrees and whether the
protection is enforced for every call the runtime can read as a write or advisory against a named
interpreter, so it can be checked before a capsule is launched.

### State store name { #state-store-name }

`capabilities.state.store` names one directory under `~/.murmur/state/`, so it is a single path
segment:

- non-empty
- contains no `/`
- is not `.` or `..`, and does not begin with `.`
- is not absolute

A name that breaks any of these fails with [`E-CAP-009`](diagnostics.md#e-cap-009) at staging,
before any registry pull, workdir creation or component instantiation, and creates nothing under
`~/.murmur/state/`. `mur run --explain-scope` refuses the same names with the same code. Omitting
`store:` uses the capsule name, which is read from your own manifest and never from the artifact's
bundled one.

### Artifact config shape { #artifact-config-shape }

`artifacts[].config` is delivered as one environment variable holding JSON, so the runtime checks
that the block can travel that way:

| Rule | Refusal |
|---|---|
| The block is a mapping | [`E-CAP-010`](diagnostics.md#e-cap-010) |
| Every key in that mapping is a string | [`E-CAP-010`](diagnostics.md#e-cap-010) |
| The block serializes to JSON | [`E-CAP-010`](diagnostics.md#e-cap-010) |
| The serialized JSON is at most 65536 bytes | [`E-CAP-010`](diagnostics.md#e-cap-010) |

A block that breaks any of these fails at staging, before any registry pull, workdir creation or
component instantiation, and leaves no work folder or records directory behind. `mur run --explain-scope` refuses
the same blocks with the same code. An oversized block is refused rather than truncated, and the
message names both the size it serialized to and the limit.

`config:` written with no value under it is an empty block, not an absent key, and is refused on
the same terms. Omit the key to deliver no variable.

### Shell allow

- Each entry is a bare binary name (`bash`, `jq`): one path component, with no `/`, no
  whitespace, and not `.` or `..`. The session runs the binary of that name on the `PATH` `mur run`
  starts with.
- An entry that is not a bare name is refused with
  [`E-MAN-003`](diagnostics.md#e-man-003) when the manifest is read, before anything is staged or
  installed. To allow a binary outside the usual `PATH`, name it bare and put its directory on
  `PATH` for `mur run`:

  ```bash
  PATH=/opt/uv/bin:$PATH mur run --task "…"
  ```

- A `capabilities.shell` block present with an empty `allow` list is rejected at parse time.
- A synthetic tool manifest is written to `tools/<binary>/murmur.yaml` in the session's
  [runtime directory](workdir.md#runtime-directory) at session start for
  each listed binary; the agent discovers these alongside artifact-backed tools.
- Under `inference.transport: http` each entry is also the tool name the driver sends to the
  provider, so it must match `^[a-zA-Z0-9_-]{1,128}$`: `ld.bfd` and `g++` do not. A capsule with
  such an entry is refused with [`E-CAP-023`](diagnostics.md#e-cap-023) before any request; entries
  are not renamed. The rule does not apply when
  [`code_mode.tools_visible: false`](#code-mode), since the model is then offered only the code mode
  tool and not the shell tools, nor under `transport: process`, where the runtime serves the names
  to the harness and the harness decides what the provider sees.
- The tool's `command` argument carries the arguments alone — the runtime supplies the binary. A
  shell interpreter (`bash`, `sh`, `zsh`, `fish`, `dash`, `ksh`) is the exception: its `command` is
  a whole shell line, run as the interpreter's `-c` argument.
- The result the agent reads back holds the exit code and each output stream that printed
  anything; the command is in the agent's own tool call. A call to `bash` with
  `printf 'out\n'; printf 'err\n' >&2` reads back:

  ```text
  Exit code: 0
  Stdout:
  out

  Stderr:
  err
  ```

  | Part | Present |
  |---|---|
  | `Exit code: <n>` | Always, first |
  | `Stdout:` and the output | When the command printed to stdout |
  | `Stderr:` and the output | When the command printed to stderr |
  | `Output truncated. Full output written to <path>` | When stdout or stderr passed 16 KiB; the log at `<path>` holds both in full |

  When the runtime attributes the command's failure to one `capabilities.resources` limit, a line
  naming that limit and what to do follows the result; see
  [Which limit a subprocess hit](resource-limits.md#which-limit).

### Install entries { #install-entries }

Each entry in `capabilities.install.skill` and `capabilities.install.tool` takes one of four
forms:

| Form | Example | Matches |
|---|---|---|
| Exact full name | `ana/code-review` | That artifact only |
| Scope and prefix | `ana/style-*` | Every artifact in the scope whose bare name begins with the prefix |
| Scope | `ana/*` | Every artifact in the scope |
| Wildcard | `*` | Every artifact of every scope |

- An exact name is a full name, `<scope>/<name>` — see
  [Artifact names](../concepts/registry.md#artifact-names).
- A prefix uses the same characters as a name, does not begin with `-`, and ends in a single `*`.
  It may end in `-` before the `*`.
- An entry with no scope, such as `code-review` or `style-*`, is refused at parse with a hint
  naming its scoped forms. Anything else is refused too, naming the key and the entry: a `*`
  anywhere but the end, a second `*`, uppercase, a second `/`, `:`, whitespace, or an empty string.
- Only `*` reaches across scopes, so a child capsule's entries are covered by its parent's only
  when they stay within the scopes its parent's entries name.
- A block that names no entry in either list is refused at parse, naming `capabilities.install`.
  Omit the block to grant no install.
- An unknown key inside the block, such as `driver:`, grants nothing and warns with
  [`W-SEC-019`](diagnostics.md#w-sec-019).

---

## Retention { #retention }

Three stores grow as capsules run:

| Store | Bounded by | Enforced | Each deletion is reported as |
|---|---|---|---|
| Sessions: each [records directory](workdir.md#records-directory) under `~/.murmur/records/`, and the work folder the runtime created for a launch without `--workdir` | `trace.retain` | At launch, by the runtime | A [`retention` event](observability-schemas.md#retention) in the running session's trace |
| [Conversation records](workdir.md#the-conversation-record) under `~/.murmur/conversations/` | `context.retain` | At launch, by the runtime | A `retention` event in the running session's trace |
| [Formation directories](roster.md#formation-retention) under `~/.murmur/formations/`, each with its records subtree under `~/.murmur/records/` | The roster entry member's `trace.retain` | At the end of every `mur run --roster`, by the launcher | A `[mur run] retention:` line on the launcher's stderr |

**There are no defaults. A capsule with no `retain:` block deletes nothing, ever.**

`trace.retain` removes whole sessions at a later launch. [`trace.records: light`](#trace-records)
makes each session's record smaller as it is written, and
[`trace.records: on_failure`](#trace-records-on-failure) removes the record of a `mur run` that
succeeds.

| Rule | Effect |
|---|---|
| The block is omitted | Nothing is deleted. The stores it would bound grow without limit. |
| The block is present but empty (`retain: {}`, or `retain:` with nothing under it) | Refused at parse time, naming the block. Omitting the block is how a capsule declares no policy. |
| Both keys are present | ANDed. A session, record or formation directory survives only if it is inside both limits. |
| A key is `0` | Refused at parse time, naming the key. |

Durations are written as an integer optionally suffixed `s`, `m`, `h` or `d`; a bare integer is
seconds.

### What each key measures { #retention-measures }

| Key | Age is measured from | Unit removed |
|---|---|---|
| `trace.retain.max_sessions` | — | One session, whole: its records directory and, without `--workdir`, its work folder |
| `trace.retain.max_age` | The uuid-v7 timestamp inside the `ses_` id | One session, whole |
| `trace.retain.max_sessions`, on an entry member | — | One formation directory and its records subtree, whole |
| `trace.retain.max_age`, on an entry member | The uuid-v7 timestamp inside the `frm_` id | One formation directory and its records subtree, whole |
| `context.retain.max_messages` | — | The oldest messages of one record |
| `context.retain.max_age` | The last write to `conversation.jsonl` | One context directory, whole |

A session is an independent unit — nothing references it and nothing spans two of them — so it is
removed whole: its records directory, with its `trace.jsonl`, `blobs/`, `out/`, `home/`, `tmp/` and `children/`, and, for a launch without `--workdir`, its work folder `<manifest-dir>/workdir/<session-id>`. The
decision is made on the records group's `ses_*` names. A record is one unit
that grows, so it is trimmed from the front: the newest `max_messages` stay, each keeping the `id`
it has always carried, and the [header line](workdir.md#record-header) records what went.

### What retention never touches { #retention-never }

| Never removed | Why |
|---|---|
| The running session's own directory, or any `ses_` id at or after it | A capsule launched while this one is running is inside the same workdir, and its session is not this session's to delete. |
| The launch's own formation directory or a later one, one still running, another project's, or one with no `formation.json` | An entry member's policy reaches only its own project's ended formations. See [Removing formation directories](roster.md#formation-retention). |
| The context the launch is using | Retention must not delete the conversation it is about to continue. |
| A record whose header names another capsule | Two capsules can share a `context.record_store`; neither prunes the other's history. |
| A record with no header line | A record written by a capsule that declares no `context.retain` is unowned, and the age sweep never removes it. It is adopted — and the policy starts applying — on the next launch that opens it under `--context`. [`mur conversation rm`](cli.md#mur-conversation-rm) is what reaches an abandoned one, and `rm --all` in the capsule's folder removes it with the capsule's own. |

---

## Lifecycle { #lifecycle }

The `lifecycle:` block controls how long a capsule runs and how many tasks it accepts. Omitting it
is equivalent to:

```yaml
lifecycle:
  task_acceptance: single
  after_task: exit
  queue_depth: 1
  max_running: 1
  # conversation: absent — every task starts fresh and the record is kept; see lifecycle.conversation
  max_task_reopens: 1
  # shell_grace_secs: absent, so a shell command runs in the foreground until it exits
  # shell_stall_secs: absent, so no shell command is watched for progress
  # shell_stall_stop_secs: absent, so no command is stopped for making no progress
  delegation_deadline_secs: 600
  # keep_working: absent, so a task ends at its first turn end — see lifecycle.keep_working
  # done_check: absent, so a task ends when the model stops
```

### `lifecycle.task_acceptance` { #lifecycle-task-acceptance }

| Value | Behaviour |
|---|---|
| `none` | Capsule runs the launch's own task — `--task`, or a `task.md` or `input.txt` in the workdir — if it has one, then exits. The door answers `SendMessage` with JSON-RPC error `-32601`, and `SendStreamingMessage` and `SubscribeToTask` with `-32004` — see [Agent Card: Errors](agent-card.md#errors). |
| `single` (default) | Capsule runs one task — the launch's own, or else the first A2A task — then exits. A message while a task is queued or active, the launch's own task included, is answered with a task in [`TASK_STATE_REJECTED`](agent-card.md#task-states): `task rejected: capsule is busy`. |
| `queue` | Capsule accepts up to `queue_depth` pending tasks simultaneously. Tasks run one at a time, or one per context up to [`max_running`](#lifecycle-max-running) at once; new tasks are accepted as soon as the pending queue drops below `queue_depth`. Under `after_task: exit`, a task still queued when the session ends is never started: it ends `TASK_STATE_REJECTED` — see [Tasks queued when the session ends](#queued-tasks-at-session-end). |

### `lifecycle.after_task` { #lifecycle-after-task }

| Value | Behaviour |
|---|---|
| `exit` (default) | The session ends as soon as the task finishes, whether the task came from `--task` or over A2A. A launch that receives no task ends when the [idle timeout](#idle-timeout) fires. A task the door accepted that the session never started ends `TASK_STATE_REJECTED` — see [Tasks queued when the session ends](#queued-tasks-at-session-end). |
| `sleep` | The capsule loops back to wait for the next task. Only useful with `task_acceptance: queue`; with `single` it behaves like `exit`. |

### Tasks queued when the session ends { #queued-tasks-at-session-end }

Every lifecycle except `task_acceptance: queue` with `after_task: sleep` stops taking work once its
task is done. A task the door accepted before that point but the session never started is refused,
not run: running it would contradict `after_task: exit`.

| Task | What it gets |
|---|---|
| Accepted, never started, when the session stops taking work | `TASK_STATE_REJECTED` over [`GetTask`](agent-card.md#tasks-get), a terminal `TASK_STATE_REJECTED` [status on the stream](streaming-protocol.md#one-final-status), and one [`task_rejected`](observability-schemas.md#task-rejected) trace line. No `task_start`, `task_end`, hook dispatch or model request |
| Cancelled while still queued | Stays `TASK_STATE_CANCELED`, with its `task_canceled` trace line. Never `TASK_STATE_REJECTED` |
| A message arriving after the session stops taking work | Answered with a task in `TASK_STATE_REJECTED` at the door. Nothing is recorded in the trace |

A refused task does not change the session's own outcome: `session_end.exit_status`, the
`on-session-end` hook's `exit_status` and the `mur run` exit code are what the tasks that ran make
them. To have queued work run, declare `task_acceptance: queue` with `after_task: sleep`.

### `lifecycle.max_running` { #lifecycle-max-running }

How many tasks a capsule under `task_acceptance: queue` with `after_task: sleep` runs at once. With
a value above `1`, up to that many tasks run side by side, each of a different `contextId`.

```yaml
lifecycle:
  task_acceptance: queue
  after_task: sleep
  queue_depth: 8
  max_running: 4
```

| Rule | Behaviour |
|---|---|
| Default | `1`: one task at a time, as every other lifecycle runs |
| Range | `1` to `16`. `0` or a larger value is refused with [`E-MAN-003`](diagnostics.md#e-man-003) |
| Lifecycle | Above `1` only beside `task_acceptance: queue` and `after_task: sleep`. A `--lifecycle-*` flag that resolves to any other pair runs one task at a time |
| Order within a context | Tasks of one context run one after another, in [lane](../concepts/session-loop.md#queue-lanes) order. A task starts only when no task of its context is running |
| Order across contexts | The first waiting task in lane order whose context is not running takes the next free slot |
| A task waiting for input | A task in `TASK_STATE_INPUT_REQUIRED` holds only its own context; the other contexts keep running |
| Cancel | `CancelTask` ends only the task it names |
| Tasks held at once | `queue_depth` waiting plus `max_running` running. A running task never counts against `queue_depth` |

Above `1`, a manifest that also declares anything whose state is held for one task at a time is
refused at load with [`E-MAN-003`](diagnostics.md#e-man-003), naming both:

| Declared beside it | Why |
|---|---|
| `task_acceptance: single` or `none` | Only a queue holds tasks to run side by side |
| `after_task: exit` | The session ends after its first task |
| No `inference:` block (a script capsule) | A script capsule runs one task at a time |
| `inference.transport: process` | A harness process holds one conversation at a time |
| A `code_mode` block | Its REPL holds one task's state |
| An artifact with `runtime: hook` | Hooks hold one task in scope |
| `capabilities.install` | A runtime pull changes the tool inventory under every running task |
| A non-empty `capabilities.spawn.allow` | A delegation is watched for one task at a time |

A [roster](roster.md) member that runs more than one task at once is refused at staging with
[`E-RUN-075`](diagnostics.md#e-run-075).

What running tasks share:

| Resource | Shared how |
|---|---|
| The work folder | Every running task works in the same folder. Have the agent write under a folder named for its context |
| The task text | Each running task's text is its own file in the runtime directory: `task.md`, then `task.2.md` to `task.16.md` |
| `out/result.txt` | Holds the answer of the task that finished last. Each task's own answer is in [`GetTask`](agent-card.md#tasks-get), and in `out/result_<task-id>.txt` under `conversation: threaded` |
| The conversation record | One per context, so no record has two writers |
| The driver's credential gateway | One for the session. Each call's status, `Retry-After` and credential refusal are its own, so each call retries on its own, and a task whose request was refused fails with that refusal as its cause whatever another task's call met |
| [`inference.max_session_tokens`](#inference-max-session-tokens) | One ceiling for the session. Each call reserves its input estimate and its output cap before it is sent, so the running tasks together stay under it; once one call is refused, every later call of the session is |
| The trace | One `trace.jsonl`. Every line a task's work writes names its `task_id` and `context_id`; lines that belong to no task, such as `session_start`, `session_end` and the door's resource reads, name none. `session_start` carries `max_running` — see [`trace.jsonl`](observability-schemas.md#session-trace-tracejsonl) |

### `lifecycle.input_timeout_secs` { #lifecycle-input-timeout-secs }

Controls how long the capsule waits for a `SendMessage` reply after a WASM tool component calls
`murmur:task/task#request-input`, or after a driver attaches
[safety checks](wit-interfaces.md#safety-checks) to a tool call. A safety check that times out
leaves its call unrun.

| Value | Behaviour |
|---|---|
| absent (default) | Wait indefinitely — the task stays in [`TASK_STATE_INPUT_REQUIRED`](agent-card.md#task-states) until a reply arrives, the task is cancelled, or the process is killed. |
| `N` (positive integer) | If no `SendMessage` arrives within `N` seconds, the tool call fails and the attempt ends. The task ends `TASK_STATE_FAILED`, and its [final status](streaming-protocol.md#one-final-status) carries message `input-timeout`, unless an `on-task-end` hook reopens it. |

Example — require a reply within 5 minutes:

```yaml
lifecycle:
  task_acceptance: single
  input_timeout_secs: 300
```

See [request-input WIT import](wit-interfaces.md#murmurtasktask) and
[Pause the agent loop for human input](../how-to/hitl-request-input.md).

### `lifecycle.shell_grace_secs` { #lifecycle-shell-grace-secs }

How long a shell command runs in the foreground before the runtime moves it to the background.
Every command starts in the foreground.

| Value | `transport: http` | `transport: process` |
|---|---|---|
| not set (default) | A command runs in the foreground until it exits, and its output returns to the turn. The [`background-command`](runtime-provided-tools.md#background-command) tool is not offered. | A command moves to the background at the [bridged call bound](#bridged-call-bound). `background-command` is offered. |
| `N` (positive integer) | A command exiting within `N` seconds returns its output to the turn. One that runs longer moves to the background. | As on http for an `N` below the bridged call bound; an `N` above it is capped at the bound. |
| `0` | The first check after the spawn moves the command to the background, unless it has already exited by then. | The same |

Whatever the value, a command still in the foreground also moves to the background when its task
is canceled, or when a `transport: process` harness stops waiting for the call.

A backgrounded command hands the turn a work id of the form `wrk_<hex>` and the fact that it is
still running. The work id is valid for the rest of the session. Where `background-command` is
offered, it takes the id and reports the command's state and output so far, waits for it to exit,
reads its whole log in pages, or stops it.

From the moment it moves to the background, the command's stdout and stderr are written to
`logs/<work_id>.log` in the session's [records directory](workdir.md#records-directory) as they
are read:

```text
Command: <binary> <arguments>

<output: what was read before the move, stdout then stderr, then both streams in the order read>

Exit code: <n>
```

The `Exit code:` line is appended when the command exits. A foreground command whose output passed
16 KiB writes `logs/shell-<ms>.log` instead, once, with `Stdout:` and `Stderr:` sections.

Output that processes the command started print after its exit is appended below the `Exit code:`
line; see [When a command exits while something it started holds its output](#shell-output-holders).

How the exit reaches the agent:

| Lifecycle | Delivery |
|---|---|
| `background-command` offered: `shell_grace_secs` set, or `transport: process` | `background-command` returns the exit code, `status` and the last 16 KiB of output once the command has exited; its `output` operation reads the whole log |
| `task_acceptance: queue` with `after_task: sleep` | Also a task with [origin](../concepts/access-control.md#task-origin-and-trust-class) `completion` in the `bg` lane, carrying the work id, the exit code and the log's path. Not enqueued when `background-command` already returned the exit |

A non-zero exit, a signal kill and a [resource limit](resource-limits.md#which-limit) are told
apart by the `status` field on the command's
[`shell_completed`](observability-schemas.md#session-trace-tracejsonl) record. It is written once,
when the exit reaches the agent by either delivery, and its `delivered_via` names which.

A task that ends while background commands are still running names them in its A2A result, as
[`metadata.murmur.runningCommands`](agent-card.md#no-answer-metadata), and in the `running_commands`
field of its `task_end` record. The session's end kills them.

#### The bridged call bound { #bridged-call-bound }

On `transport: process` every tool call reaches murmur through the tool bridge, and the harness
gives up on a call that takes longer than its own limit. Claude Code gives up after 60 seconds,
measured on 2.1.358, unless its MCP server entry sets `timeout`. A result that comes later never
reaches the agent, so murmur bounds the calls from its side.

A process driver says how long its harness waits with
[`tool_call_limit_secs`](#artifact-manifest-tool-call-limit-secs) in its own `murmur.yaml`:

```yaml
name: driver-example
version: 1.0.0
runtime: driver
tool_call_limit_secs: 660
```

!!! warning "Declare no more than the harness really waits"
    Murmur takes the number as given. A driver that declares more than its harness waits loses the
    result of every call that runs past the harness's real limit.

The bounds are worked out once, when the session starts. `L` is the declared limit in seconds:

| Bound | `tool_call_limit_secs: L` | Key absent |
|---|---|---|
| A shell command moves to the background, and its call returns the work id, at | 45 seconds, at most `L - 15` | 45 seconds |
| The longest `background-command` `wait`, which is also the default of `wait_secs` | 540 seconds, at most `L - 15` | 45 seconds |
| Murmur answers any bridged call, finished or not, at | `L - 5` | None |

With `tool_call_limit_secs: 660` a command moves to the background after 45 seconds, one `wait`
blocks for up to 9 minutes, and any other call, such as a slow WASM tool or a plan, is answered
within 655 seconds. With the key absent, the harness gives up on such a call by itself.

[`MURMUR_BRIDGE_CALL_SECS`](roost-api.md#environment-variables) replaces the 45 and 540 seconds
together:

| `tool_call_limit_secs` | `MURMUR_BRIDGE_CALL_SECS: N` |
|---|---|
| `L` | A shell command moves to the background at `N`, at most `L - 15`. A `wait` blocks at most `N`, 540 seconds or `L - 15`, whichever is smallest |
| absent | Both are `N`, however long the harness waits |

A call still unfinished at `L - 5` returns a failed result that names the tool and the seconds, and
says whether anything ran. A shell command that had started moves to the background; anything else
may still be running, and its result is discarded. `trace.jsonl` records a
[`harness_note`](observability-schemas.md#harness-note) for it.

While a blocking policy hook runs, murmur neither reads nor answers bridged calls, so a hook that
runs past the harness's limit still loses the calls waiting meanwhile. A hook call ends at
its own [call deadline](#hook-artifacts), 30 seconds by default.

The capsule's system prompt and `MURMUR.md` state the time after which a shell command moves to the
background. The description of `background-command` states the longest `wait`.

#### When a command exits while something it started holds its output { #shell-output-holders }

Each shell command starts as the leader of its own process group, with `/dev/null` as its stdin.
A process it starts in the background with `&` stays in that group and, unless its output is
redirected, holds the call's stdout and stderr open after the command itself has exited. Once the
command's own process exits, the call waits up to 1 second for its stdout and stderr to close, and
never past the end of its foreground bound. Output a background process prints and exits within
that second is part of the result.

If the output is still open then, the call returns what was read, and the processes holding it
keep running, on every transport:

| | Behaviour |
|---|---|
| The processes | Keep running under the command's containment, in the session's cgroup scope, until they exit or the session ends |
| What they print later | Appended to a log in the session's [records directory](workdir.md#records-directory), below the line `Output after exit, from processes the command started:` |
| The log, foreground command | `logs/shell-<ms>.log`, below the `Stdout:` and `Stderr:` sections when the command's output passed 16 KiB, else below a `Command:` and an `Exit code:` line |
| The log, backgrounded command | The command's own `logs/<work_id>.log`, below its `Exit code:` line |
| The model | Reads a note after the output saying the processes are still running, naming the log, and that the session's end stops them |
| A backgrounded command's exit | Recorded at its own exit plus the 1 second, so a `background-command` `wait` returns then |

A process meant to keep running after its call returns can also redirect its output away from the
call:

```bash
server >server.log 2>&1 &
```

It holds neither pipe, so the call returns as soon as the command exits and later calls in the
same session can reach it. The session's end stops it with everything else the session started.

#### When a session ends with a command still running

The session does not wait for it. It kills it, together with every other process the session
started — a server a shell call put in the background with `&` included. The command's log keeps
what it printed before the kill.
One report goes to stderr and to `logs/bootstrap.log` in the session's
[records directory](workdir.md#records-directory), naming every such command's work id, binary,
command text and how long it had been running, and each command also gets a
[`shell_abandoned`](observability-schemas.md#session-trace-tracejsonl) line in `trace.jsonl`.

```text
[capsule-runtime] 1 background shell command discarded at session end.

Session ses_01k4m2y7xq8f9v3n5r7t9w1c2e ended while 1 demoted shell command was unaccounted for. Every process the session started was killed when it ended; what is known about each command is below.

work_id: wrk_0199a3f1c2d47e8ab5c6d7e8f9a0b1c2
binary: /usr/bin/bash
command: sleep 45; echo done
state: killed at session end after 45012 ms
result: none — it was killed before it finished, so no task carries an exit code. What it printed before the kill is in /home/dev/.murmur/records/home/dev/proj/ses_01k4m2y7xq8f9v3n5r7t9w1c2e/logs/wrk_0199a3f1c2d47e8ab5c6d7e8f9a0b1c2.log.

A session's end kills every command it demoted and every process its shell calls started in the background. Declare lifecycle.task_acceptance: queue with lifecycle.after_task: sleep for a session that outlives its task and can be told the result instead.
```

A command that finishes during teardown, after the agent last read it, is reported with its exit
code instead:

```text
state: finished during teardown after 2014 ms
status: ok
exit_code: 0
output: /home/dev/.murmur/records/home/dev/proj/ses_01k4m2y7xq8f9v3n5r7t9w1c2e/logs/wrk_0199a3f1c2d47e8ab5c6d7e8f9a0b1c2.log (91 bytes)
result: on disk — it finished too late for any task to carry it back to the agent.
```

`status` is `ok` only for a clean, zero exit with nothing attributed against it. A `resource_limit`
line names the ceiling a command was stopped against, and a `wait_error` line names a failure in
waiting for the command rather than in the command itself; either explains a `status: error` that
the exit code alone does not.

#### What a backgrounded command costs when the host dies

Every way a session ends — its task finishing, `SIGTERM`, a spawner or formation ending it — kills
the commands it moved to the background. A runtime that is itself killed — `SIGKILL` or an
out-of-memory kill — takes them with it on Linux: the session's cgroup scope has a watcher process
that kills everything in it once the runtime is gone (see
[Network reach limits](containment.md#network-reach-limits) for when they outlive it). Either way, no
exit code survives: `logs/<work_id>.log` keeps the output written before the kill, with no
`Exit code:` line. The work is a full run's compute spent for nothing, so
`lifecycle.shell_grace_secs` is also a decision about how much compute one lost host can waste.

The record of the demotion does survive. The `shell_detached` line is written and flushed at the
moment the command moves to the background, so a `SIGKILL` or a process crash keeps it, and
`mur run --resume <session>` reports every such command that has no matching completion as a loss
— once, naming the work id, the binary, the command and when it was detached. A host power loss
is the case that does not hold: the line is flushed, not synced to the disk, so the last few
seconds of the file can go with the machine.

A demotion whose own record cannot be written does not fail the command or the session. The
command runs, the turn keeps its handle, and the failure is announced on stderr — with the
consequence that a later resume has nothing to find and that command's loss is never reported.

### `lifecycle.shell_stall_secs` { #lifecycle-shell-stall-secs }

How long a shell command may go without progress before the session's
[`trace.jsonl`](observability-schemas.md#shell-stalled) records it as stalled, so a hung command
can be told from a slow one. `lifecycle.shell_stall_stop_secs` also has the runtime stop a command
that stays stalled.

```yaml
lifecycle:
  shell_stall_secs: 600        # record a stall after 10 minutes without progress
  shell_stall_stop_secs: 3600  # stop a command that has made no progress for an hour
```

| Setting | Not set (default) | `N` |
|---|---|---|
| `shell_stall_secs` | No command is watched. Nothing is read from `/proc` and the trace is unchanged | A command that makes no progress for `N` seconds gets a `shell_stalled` line with `action: "noted"` |
| `shell_stall_stop_secs` | A stalled command keeps running until it exits or another bound ends it | A command that makes no progress for `N` seconds is killed with its processes. Needs `shell_stall_secs` and must be greater than it |

`0` is refused for either key, and so is `shell_stall_stop_secs` without `shell_stall_secs` or not
greater than it, each with [`E-MAN-003`](diagnostics.md#e-man-003) naming the key.

The runtime samples each command every fifth of `shell_stall_secs`, at least every 5 seconds and at
most every 250 milliseconds. The command's processes are the process it was started as, every
process in its process group, and every process descended from it. An interval counts as progress
when any of these happened in it:

| Progress | Measured from |
|---|---|
| The command printed at least one byte on stdout or stderr | The runtime's pipe readers |
| Its processes used more than 1 % of one CPU | `utime + stime + cutime + cstime` in each process's `/proc/<pid>/stat` |
| A process started or ended | The set of pids and start times |

Progress restarts the count. A build or test run doing work uses CPU and starts processes; a hung
one uses almost none and starts nothing.

What is written:

| Event | Trace line |
|---|---|
| No progress for `shell_stall_secs` | `shell_stalled` with `action: "noted"`, each process with its state and the kernel function it waits in, read from `/proc/<pid>/wchan`. The process `mur` uses to run the command in the session's own PID namespace is [marked as Murmur's own](observability-schemas.md#shell-stalled) and has no wait function |
| Progress after a noted stall | `shell_stalled` with `action: "resumed"`. A later stall is noted again |
| No progress for `shell_stall_stop_secs` | `SIGKILL` to the command's process group and to each of its processes outside it, then `shell_stalled` with `action: "stopped"` |

A stopped command is recorded as stalled wherever its end is reported:

| Command | Record |
|---|---|
| A foreground shell call | `stopped: "stalled"` and exit code `137` on its [`shell`](observability-schemas.md#shell) line. The tool result the model reads ends with a line saying the runtime stopped the command because it made no progress for `N` s, naming `lifecycle.shell_stall_stop_secs` |
| A command moved to the background | `stopped: "stalled"` on its [`shell_completed`](observability-schemas.md#shell-completed) line, `status: "error"`, the same line in its completion, and the state `stalled` from [`background-command`](runtime-provided-tools.md#background-command) |
| A [`lifecycle.done_check`](#lifecycle-done-check) run | Outcome `stopped`, as a cancelled run is recorded |

Watched and not watched:

| Command | Watched |
|---|---|
| A shell tool call, on `transport: http` and `transport: process` | Yes, in the foreground and after it moves to the background |
| A plan `shell` step | Yes |
| A `lifecycle.done_check` run | Yes |
| A program a WASM tool starts through `murmur:process` | No |
| A `transport: process` harness | No |

A process that leaves both the command's process group and its process tree, such as a daemon
that forks twice, is not followed. A host can hide wait channels from `mur`: the line then says so
in `wait_unavailable` and gives the process's state alone.

`/proc` is Linux's. On other hosts both keys are accepted and have no effect, and a session that
sets them writes one warning to stderr and `logs/bootstrap.log` saying so.

### `lifecycle.delegation_deadline_secs` { #lifecycle-delegation-deadline-secs }

The single bound on work a capsule hands off: delegations and
[`call-member`](runtime-provided-tools.md#call-member) calls. The capsule's own runtime holds the
clock; no daemon has to be reachable for the deadline to fire.

It covers every wait on handed-off work, one per caller:

| Caller | What the deadline bounds |
|---|---|
| [`delegate-task`](runtime-provided-tools.md) | How long the started sub-capsule is watched. On expiry the sub-capsule is ended and the delegating task continues with a `terminated` outcome |
| A plan's `capsule` step | How long the step waits for the sub-capsule's answer. On expiry the step fails and the sub-capsule is stopped |
| [`call-member`](runtime-provided-tools.md#call-member) | How long a call may spend offering a busy formation member the task and waiting for its answer, together. On expiry the calling task gets a `timed_out` answer from a member that held the task, which is not stopped, or a `rejected` answer from one that [stayed busy](runtime-provided-tools.md#call-member-busy) |

| Value | Behaviour |
|---|---|
| `600` (default) | A sub-capsule has 10 minutes from the moment it reports itself ready. A `call-member` call has 10 minutes from the call |
| `N` (positive integer) | The same, with an `N`-second window |
| `0` | For a plan step, the first poll after the task is delivered gives up. A `call-member` call times out before its first read of the member's task, and a busy member is never offered the task again |

A capsule that does not declare it hands off work under the 600-second default. The `MURMUR_DELEGATION_TIMEOUT_SECS` environment variable sets the same
bound for a whole process when it names a positive integer; the declared value applies otherwise,
and `600` when neither is given. Getting the sub-capsule *started* is bounded separately — see
[Bounds](roost-api.md#bounds) — so a slow host does not spend this window on staging.

A sub-capsule also runs under its parent's own [deadline](cli.md#mur-run-deadline), as its session
deadline. Whichever of the two falls first ends the sub-capsule.

**Reaching the deadline ends the sub-capsule.** Under `delegate-task` the delegating task, which
waits for every sub-capsule it started on any `lifecycle`, continues with an outcome carrying the
delegation's `dlg_` id, `status: terminated` and a `detail` naming the bound in seconds — the same
shape every delegation outcome takes, described in
[How the outcome arrives](roost-api.md#how-the-outcome-arrives). A task that has heard nothing 30
seconds past the deadline ends the sub-capsule itself.

```yaml
lifecycle:
  delegation_deadline_secs: 120
```

### `lifecycle.keep_working` { #lifecycle-keep-working }

Keeps a task's agent working past the point where the model ends its turn. Each time an attempt
ends at a turn end — the model ended its turn with no tool call and nothing it handed off is
outstanding — the runtime sends `message` as the next user message in the same conversation and
the task goes on. Absent, a task ends at its first turn end.

```yaml
lifecycle:
  keep_working:
    message: "Keep working on the task. Check your work against what was asked."
    limit: 20
```

| Field | Rule |
|---|---|
| `message` | Required. Sent verbatim and unfenced. Must not be blank after trimming; the text is sent as written, surrounding whitespace included. |
| `limit` | Required. At least `1`. To turn the option off, omit the block. |

A missing or blank `message`, a missing `limit` and `limit: 0` are refused with
[`E-MAN-003`](diagnostics.md#e-man-003), naming the field:
`murmur.yaml: invalid lifecycle config for 'lifecycle.keep_working.limit': must be at least 1;
omit lifecycle.keep_working to turn the option off`.

The model is told nothing about the option beyond `message` itself and, when the capsule grants
[`capabilities.session_status.read`](#capabilities-session-status), the `keep_working` field of
[`session-status`](runtime-provided-tools.md#session-status), so write `message` to stand on its
own. Every continuation resends the whole context, so cost rises with each one. What stops the
task, what it ends with, and how the deadline treats it are in
[Keeping a task working](../concepts/session-loop.md#keep-working).

### `lifecycle.done_check` { #lifecycle-done-check }

Says what "done" means for a task. Each time the agent stops — the model ended its turn with no
tool call, nothing it handed off is outstanding, and
[`lifecycle.keep_working`](#lifecycle-keep-working) has stopped — the runtime runs `command` in the
work folder. Exit `0` ends the task. Any other result reopens the task with the command's output,
until `limit` reopens are spent. Absent, a task ends when the model stops.

```yaml
capabilities:
  shell:
    allow: [bash, cargo]
lifecycle:
  done_check:
    command: "cargo test --quiet"
    limit: 3
    timeout_secs: 600
```

| Field | Rule |
|---|---|
| `command` | Required. Must not be blank. Split into words as the shell tool splits a command: whitespace separates words, quotes group them, a backslash escapes the next character, and nothing is expanded. The first word is the program, and must be listed in `capabilities.shell.allow`. Write `bash -c '…'` for pipelines and `&&` |
| `limit` | Required. How many times one task may be reopened by a failing run, counted across hook reopens. `0` runs and records the check at each stop without reopening |
| `timeout_secs` | Default `600`, at least `1`. A run still going then is killed with its process group and counts as a failed run |

Each of these is refused with [`E-MAN-003`](diagnostics.md#e-man-003), naming the field:

| Field | Message |
|---|---|
| `lifecycle.done_check.command` | `is required`, `must not be blank`, `must name a program`, or `runs '<program>', which is not in capabilities.shell.allow` |
| `lifecycle.done_check.limit` | `is required` |
| `lifecycle.done_check.timeout_secs` | `must be at least 1` |

`limit` is separate from [`lifecycle.max_task_reopens`](../concepts/session-loop.md#task-reopening-commit_policy-reopen-task): a check
reopen does not spend a hook's budget, and `max_task_reopens: 0` does not turn the check off. A task
that reaches `limit` with the check still failing ends `ok` with its last answer, and
`task_end.done_check.met` is `false`. The order at a stop, what each budget does to the check, and
the feedback a reopened attempt receives are in
[Done check](../concepts/session-loop.md#done-check).

### `lifecycle.conversation` { #lifecycle-conversation }

Controls whether a task starts from the conversation its `contextId` already has, and whether the
[conversation record](workdir.md#the-conversation-record) is kept.

| Value | A task starts from | Conversation record |
|---|---|---|
| absent | An empty message history. The `contextId` on the incoming message is recorded but has no effect on context. | Kept: every message is appended, as for `threaded`. |
| `stateless` | An empty message history, as above. | Not kept, unless one of the exceptions below holds. Nothing is created under `~/.murmur/conversations/` — see [What a stateless capsule leaves on disk](workdir.md#stateless-on-disk). |
| `threaded` | The whole conversation record for that context, including messages an earlier session wrote. Each completed task also writes a per-task result to `out/result_<taskId>.txt` in the session's [records directory](workdir.md#records-directory), alongside the shared `out/result.txt`. | Kept. |

Under a declared `stateless`, each of these keeps the record:

| Keeps the record | Why |
|---|---|
| [`context.record: on`](#context-record), written explicitly | The capsule asks for the record to resume or inspect later. Tasks still start fresh. |
| A `runtime: hook` entry granted [`capabilities.conversation.read`](#hook-capabilities) | The hook reads the record across sessions. Tasks still start fresh. |
| A [`mur run --resume`](cli.md#mur-run) launch | The launch loads the record it continues and appends its own turn to it. |

[`context.record: off`](#context-record) keeps no record under any value.

Under [`transport: process`](#transport-process) the harness holds the conversation, so the setting
decides what the harness is handed rather than what the runtime loads: `stateless` launches it on a
new session every task, and `threaded` launches it on the session the
[harness session map](workdir.md#harness-session-map) already holds for that context.

This setting is the capsule's own policy, and
[`mur run --resume <session>`](cli.md#mur-run) overrides it for one launch: that launch loads the
record even under `stateless`.

A conversation outlives the session that started it. Threaded tasks reaching one capsule over A2A
need a long-running capsule (`task_acceptance: queue`, `after_task: sleep`), since with
`task_acceptance: single` the capsule exits after the first task; two separate
[`mur run --context <id>`](cli.md#mur-run) launches continue one conversation without it.

```yaml
lifecycle:
  task_acceptance: queue
  after_task: sleep
  queue_depth: 2
  conversation: threaded
```

### Idle timeout

How long a capsule waits for the next A2A message depends on the lifecycle it declares:

| Lifecycle | Behaviour when no message arrives |
|---|---|
| `task_acceptance: queue` with `after_task: sleep` | Waits indefinitely. Shutdown is the host's responsibility. |
| Every other combination | Waits 30 seconds for a task when the launch was given none — no `--task`, and no `task.md` or `input.txt` in the work folder when it started. If none arrives, the session ends without calling the model. |

Set the `MURMUR_A2A_TIMEOUT_SECS` environment variable to change the 30-second window.

### CLI overrides

`mur run` accepts two flags that override the manifest's lifecycle without editing the file:

```bash
mur run --manifest murmur.yaml --lifecycle-task-acceptance queue --lifecycle-after-task sleep
```

Values follow the same `snake_case` names as the manifest fields.

## Code mode { #code-mode }

The `code_mode:` block names one `runtime: tool` artifact whose instance lives for the rest of the
session: a value one call leaves in the tool's memory is there for the next call. Every other tool
runs each call in a fresh instance.

```yaml
code_mode:
  repl: ana/js-repl        # an artifacts entry declared with runtime: tool
  detach_after_secs: 30    # optional
  tools_visible: false     # optional, defaults to true
```

| Field | Type | Required | Notes |
|---|---|---:|---|
| `code_mode.repl` | string | yes | The full `<scope>/<name>` of one `artifacts` entry, exactly as that entry's `name`. The entry is declared with `runtime: tool`, and its installed package's own `murmur.yaml` declares `runtime: tool` (or the older `wasm` spelling, or no `runtime:`). It is the one artifact [`murmur:bus`](wit-interfaces.md#bus) is linked into, through which its programs call the capsule's other tools; any other artifact importing `murmur:bus` is refused with [`E-CAP-022`](diagnostics.md#e-cap-022). |
| `code_mode.detach_after_secs` | integer ≥ 0 | no | Default: not set — a call runs until it returns. Seconds a call from the model runs before it moves to the background under a work id. While it is set, the [`background-command`](runtime-provided-tools.md#background-command) tool is offered. |
| `code_mode.tools_visible` | boolean | no | Default: `true`. With `false`, the model is offered the code mode tool alone, and `background-command` beside it when `detach_after_secs` is set. Every other tool stays callable. A `shell.allow` name the provider would refuse is then not sent, so [`E-CAP-023`](diagnostics.md#e-cap-023) does not apply. |

A capsule without the block gives every call a fresh instance, offers the tool array it would
offer anyway, and writes no code mode record. A script capsule
(no `inference:`) cannot declare the block. `mur run` and `mur doctor` refuse an invalid block with
[`E-MAN-004`](diagnostics.md#e-man-004).

[Code mode](../concepts/tools.md#code-mode) describes the instance's lifetime, and
[Observability schemas](observability-schemas.md#code-mode-records) the records it writes.
