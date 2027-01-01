# Diagnostics

`mur` reports every problem it finds with a code. An `E-*` code is a failure that stops the
command; a `W-*` code is a warning that lets it continue. The index lists every code with the
section that explains it.

## Index { #index }

| Code | Meaning | Details |
|---|---|---|
| `E-AUTH-001` | A `mur auth` `NAME` cannot be used for the command: not a credential name, no `oauth.NAME` entry, `login` without `authorize_url`, or a `client_secret` reference set nowhere | [E-AUTH-001](#e-auth-001) |
| `E-AUTH-002` | The sign-in redirect failed the check: wrong, missing or repeated `state`, wrong path or method | [E-AUTH-002](#e-auth-002) |
| `E-AUTH-003` | No sign-in redirect arrived within `mur auth login --timeout` | [E-AUTH-003](#e-auth-003) |
| `E-AUTH-004` | The provider refused or did not complete the sign in | [E-AUTH-004](#e-auth-004) |
| `E-AUTH-005` | `mur auth import` input is not one refresh token | [E-AUTH-005](#e-auth-005) |
| `E-AUTH-006` | `mur auth login --artifact` finds no sign-in declaration it can use | [E-AUTH-006](#e-auth-006) |
| `E-AUTH-007` | `mur auth configure` input is not one whole, valid `oauth:` entry | [E-AUTH-007](#e-auth-007) |
| `E-AUTH-008` | `mur auth configure` found an `oauth.NAME` entry already | [E-AUTH-008](#e-auth-008) |
| `E-BLD-001` | Manifest `name:` is not a valid artifact identifier, or carries a scope | [E-BLD-001](#e-bld-001) |
| `E-BLD-002` | `requires_files:` entry is unsafe (absolute, `..`, symlink) or collides inside the archive, or a skill folder holds a symlink or a root `murmur-build.json` | [E-BLD-002](#e-bld-002) |
| `E-BLD-003` | Packed entry set is not a launchable wasm payload | [E-BLD-003](#e-bld-003) |
| `E-BLD-004` | Artifact manifest declares `inference_auth:`, the former name of `upstream_auth:` | [E-BLD-004](#e-bld-004) |
| `E-BLD-005` | A driver's `models:` table is malformed — a `max_input_tokens` above its `context_window` included — or its `tool_call_limit_secs` is, or either is declared on an artifact that is not a driver | [E-BLD-005](#e-bld-005) |
| `E-BLD-006` | An artifact's `provider_tool:` block is malformed, or declared on a `driver`, `hook` or `skill` artifact | [E-BLD-006](#e-bld-006) |
| `E-BLD-007` | An artifact's `murmur.yaml` declares `implementation: native` or `execution: native` | [E-BLD-007](#e-bld-007) |
| `E-BLD-008` | An artifact's `programs:` block names a need by host path, is malformed, or is declared on a `driver`, `hook` or `skill` artifact | [E-BLD-008](#e-bld-008) |
| `E-BLD-009` | A skill folder does not follow the Agent Skills standard: its `SKILL.md` front block breaks a rule, its file is not named `SKILL.md` exactly, or a `murmur.yaml` sits beside it; or a `murmur.yaml` declaring `runtime: skill` was built | [E-BLD-009](#e-bld-009) |
| `E-BLD-010` | An artifact's `auth:` block is malformed | [E-BLD-010](#e-bld-010) |
| `E-BLD-011` | An artifact's `auth:` block names an `api_key` or `oauth2` method and the manifest has no `upstream_auth:` block | [E-BLD-011](#e-bld-011) |
| `E-BLD-012` | A roster folder's private member cannot be packed: its folder is outside the roster folder or is the roster folder, it holds no `murmur.yaml` or `murmur.lock`, its lock does not pin what its manifest declares at that version, or an artifact names its own `source:` | [E-BLD-012](#e-bld-012) |
| `E-BLD-013` | `mur build` was given a folder whose `murmur.yaml` declares `runtime: preset`, which nexus packs; nothing was written | [E-BLD-013](#e-bld-013) |
| `E-CAP-001` | A `capabilities.network.allow` entry could not be parsed | [E-CAP-001](#e-cap-001) |
| `E-CAP-002` | A `filesystem.scope` is not relative to the workdir, or escapes it via `..` | [E-CAP-002](#e-cap-002) |
| `E-CAP-003` | Declared containment floor (`advisory`\|`scoped`\|`sealed`) is not achievable on this host, or a declared provider tool needs `sealed` and the effective floor is below it | [E-CAP-003](#e-cap-003) |
| `E-CAP-004` | `capabilities.shell.staged_runtime` is declared below an effective `sealed` containment floor | [E-CAP-004](#e-cap-004) |
| `E-CAP-005` | Creating a network namespace for the capsule's subprocess tree — shell commands, the programs WASM tools run, and spawned capsules — failed on this host, so `capabilities.network.allow` cannot be enforced for it | [E-CAP-005](#e-cap-005) |
| `E-CAP-006` | Nothing declared makes an allowlisted interpreted entrypoint's package tree reachable inside a `sealed` composed root | [E-CAP-006](#e-cap-006) |
| `E-CAP-007` | an export root resolves outside the work folder | [E-CAP-007](#e-cap-007) |
| `E-CAP-008` | a persistent capsule declares `exports.peer_files` without a short enough `max_ttl` | [E-CAP-008](#e-cap-008) |
| `E-CAP-009` | `capabilities.state.store` does not name a usable durable store | [E-CAP-009](#e-cap-009) |
| `E-CAP-010` | An artifact entry's `config:` block cannot be delivered as `MURMUR_ARTIFACT_CONFIG` | [E-CAP-010](#e-cap-010) |
| `E-CAP-011` | `context.record_store`, or `mur run --context`, does not name one conversation record directory | [E-CAP-011](#e-cap-011) |
| `E-CAP-012` | A `capabilities.filesystem.read_only` entry is not a usable workdir subpath | [E-CAP-012](#e-cap-012) |
| `E-CAP-013` | An artifact's tool name is the name of a tool the runtime provides itself | [E-CAP-013](#e-cap-013) |
| `E-CAP-014` | A variable this project needs is set by nothing in the environment | [E-CAP-014](#e-cap-014) |
| `E-CAP-015` | A capsule declares a `capabilities.env.allow` entry the capsule that spawns it does not hold | [E-CAP-015](#e-cap-015) |
| `E-CAP-016` | A `capabilities.env.allow` entry names a variable the credential backstop strips from every WASM component | [E-CAP-016](#e-cap-016) |
| `E-CAP-018` | A `gateway:` names an endpoint but binds no `api_key` and does not declare `keyless: true` | [E-CAP-018](#e-cap-018) |
| `E-CAP-019` | A process driver requires a variable `capabilities.env.allow` does not declare | [E-CAP-019](#e-cap-019) |
| `E-CAP-020` | Two declared artifacts share a tool name, the part of their names after the `/` | [E-CAP-020](#e-cap-020) |
| `E-CAP-021` | A process driver's harness needs a path or host the capsule manifest does not allow | [E-CAP-021](#e-cap-021) |
| `E-CAP-022` | An artifact imports `murmur:bus` but is not the `runtime: tool` artifact `code_mode.repl` names | [E-CAP-022](#e-cap-022) |
| `E-CAP-023` | A `capabilities.shell.allow` entry of an `inference.transport: http` capsule is not a tool name a provider accepts | [E-CAP-023](#e-cap-023) |
| `E-CNV-001` | No such record store or context id under `~/.murmur/conversations/` | [E-CNV-001](#e-cnv-001) |
| `E-CNV-002` | A context id is present under more than one record store | [E-CNV-002](#e-cnv-002) |
| `E-CNV-003` | `mur conversation truncate --keep` is not a usable number of messages to keep | [E-CNV-003](#e-cnv-003) |
| `E-CNV-004` | `mur conversation truncate --keep` would leave the record breaking a structural rule | [E-CNV-004](#e-cnv-004) |
| `E-CNV-005` | `mur conversation rm --all` names no capsule: no `murmur.yaml` in the current directory, no `--manifest`, no `--record` | [E-CNV-005](#e-cnv-005) |
| `E-CNV-006` | `mur conversation rm --all` while the capsule, or one named like its record store, is running | [E-CNV-006](#e-cnv-006) |
| `E-CNV-007` | `mur conversation rm --all` was not confirmed | [E-CNV-007](#e-cnv-007) |
| `E-CFG-001` | No inference provider configured and wizard cannot run in non-interactive mode | [`mur new`](cli.md#mur-new) |
| `E-CFG-002` | `mur config set` or `mur config get` given a key it does not write or read: an unknown key, a key the config file holds that is edited by hand, or a secret `get` does not print | [`mur config`](cli.md#mur-config) |
| `E-CFG-003` | `registry:` in a config file cannot be used: a removed `default:` key, a source's `name:`, `type:` or `url:`, a `repo` that is not `<owner>/<repo>`, a reserved scope claimed, two sources for one scope, or a `scopes.allow` entry that is no scope; or `/etc/murmur/config.yaml` holds more than `registry.scopes.allow` | [E-CFG-003](#e-cfg-003) |
| `E-CFG-004` | A `host_paths` entry cannot be used: it is malformed, it is named outside `~/.murmur/config.yaml`, or it cannot be honoured on this host | [E-CFG-004](#e-cfg-004) |
| `E-CFG-005` | A project's `.murmur/config.yaml` says `containment: unconfined`, which only the global config may | [E-CFG-005](#e-cfg-005) |
| `E-CFG-006` | `mur config set` given a value its key cannot hold | [E-CFG-006](#e-cfg-006) |
| `E-CFG-007` | An `oauth:` entry in `~/.murmur/config.yaml` cannot be used | [E-CFG-007](#e-cfg-007) |
| `E-DEPLOY-001` | No `--host` given, or an `--env` value is not `KEY=VALUE` | [`mur deploy run`](cli.md#mur-deploy-run) |
| `E-DEPLOY-003` | The deploy target was unreachable (`host unreachable`), refused the SSH login (`login refused`, quoting what the server said), or an upload or command on it failed | [`mur deploy run`](cli.md#mur-deploy-run) |
| `E-DEPLOY-004` | The deployed capsule printed no usable startup line within 120 s; its unit was stopped, the deploy's files and `.env` were removed from the host, and nothing was recorded | [The capsule's service](cli.md#deploy-service) |
| `E-DEPLOY-006` | There is no `mur` or `mur-roost` binary to upload: it could not be downloaded from GitHub, or, for a capsule that spawns, no `mur-roost` lies beside `--mur-binary` | [Getting the `mur` binary](cli.md#deploy-mur-binary) |
| `E-DEPLOY-007` | The deployed capsule was not up after its start: it exited before its startup line, exited during the settle time, or its door did not answer; its unit was stopped, the deploy's files and `.env` were removed from the host, and nothing was recorded | [The capsule's service](cli.md#deploy-service) |
| `E-DEPLOY-008` | The deploy target has no systemd system manager; nothing was uploaded | [`mur deploy run`](cli.md#mur-deploy-run) |
| `E-DEPLOY-009` | The SSH login user is neither root nor allowed passwordless `sudo`, which installing the capsule's system service needs; nothing was uploaded | [`mur deploy run`](cli.md#mur-deploy-run) |
| `E-DEPLOY-010` | Opening the deployed capsule's port failed at the `route_localnet` or `iptables` step, so its URL cannot be reached; its unit was stopped, the deploy's files and `.env` were removed from the host, and nothing was recorded | [`mur deploy run`](cli.md#mur-deploy-run) |
| `E-DEPLOY-011` | `mur deploy run --port` was given, but the target's `mur` does not accept `mur run --port`; nothing was started | [`mur deploy run`](cli.md#mur-deploy-run) |
| `E-DEPLOY-012` | `mur deploy run` was not given `--replace`, and the host already holds a deployment: `~/.murmur/deployments.json` holds one on the literal `--host` (nothing was sent to the host), or the host itself reports one, whatever name `--host` reached it by, made from whatever machine, running or not, finished or not (nothing on the host was changed). The message names each deployment's ID | [`mur deploy run`](cli.md#mur-deploy-run) |
| `E-DEPLOY-013` | `mur destroy` could not take everything of a deployment down: a teardown step failed on the host, the host could not be reached, its records could not be copied to this machine, or the deployment's provider has no client in this build, so its VM was not terminated; the record was kept. From `mur deploy run --replace`: a deployment it takes over could not be stopped, or the binary or artifact files it runs could not be kept aside, before the install (nothing was installed, and what was stopped runs again), or could not be torn down entirely once the new deployment was recorded (the new one runs; the message names what is left of the old one and how to remove it) | [`mur destroy`](cli.md#mur-destroy), [`mur deploy run`](cli.md#mur-deploy-run) |
| `E-DEPLOY-014` | `mur deploy run` was interrupted by `SIGINT`, `SIGTERM` or `SIGHUP` after it began writing to the host; it removed what it had put there, or names what it could not with the command that removes it, and recorded nothing | [A failed or interrupted deploy](cli.md#deploy-failure) |
| `E-DEPLOY-015` | The deployed capsule runs on the host and its door answered there, but it did not answer at the URL `mur deploy run` reports: probed from this machine for 15 s, or the `--reach-check` command exited non-zero or ran past 60 s. The message names the URL and port and what the check saw: for `--reach-check`, how the command ended and its stderr; for the probe from this machine, whether the URL's host does not resolve here, the connection was refused, it timed out, there is no route, or something answered without HTTP. The fix fits the finding, as [step 14](cli.md#mur-deploy-run) lists. When `--host` is an SSH config alias, it names the `HostName` the URL uses. Its unit was stopped, its port's rules and the deploy's files and `.env` were removed from the host, and nothing was recorded | [`mur deploy run`](cli.md#mur-deploy-run) |
| `E-DEPLOY-016` | `mur deploy run` or `mur destroy` found that the host presented an SSH host key other than the one this machine trusts for it (pinned in a known-hosts file, or held by a deployment record), or not the one `--accept-host-key` named. Nothing was uploaded to the host or changed on it. The message names both fingerprints, where the trusted one is pinned, and the `--accept-host-key` command that accepts the new key once it is checked on the host | [The host's SSH key](cli.md#deploy-host-key) |
| `E-EVAL-001` | Eval file parse error (malformed JSON, unknown `record_type`, missing required field); message includes `:line:` number | [`eval.jsonl` schema](observability-schemas.md#structured-evaluation-evaljsonl) |
| `E-EVAL-002` | No eval file found for the session named on the command line (a full session id is looked up in every records group under `~/.murmur/records`), a full session id whose eval file the workdir's group does not hold and several other records groups do, or no eval-run record for the run `mur eval diff --run` names | [`mur eval`](cli.md#mur-eval), [Session addresses](cli.md#session-addresses) |
| `E-EVAL-003` | A dataset case's `start` or `check.files` is missing, is not a directory, or holds a symbolic link or special file; its `check.command` is empty; or its `check.timeout_secs` is 0. Names the case and the path or field | [`mur eval run`](cli.md#mur-eval-run) |
| `E-EVAL-004` | A case's check binary is not in an arm's `capabilities.shell.allow` (names the case, the arm and the binary), or the baseline's and the variant's `inference.model` differ (names both) | [`mur eval run`](cli.md#mur-eval-run) |
| `E-EVAL-005` | `mur eval diff --run --require`: a requirement is not met, or the record is incomplete. Names each unmet requirement, or the recorded and expected run counts; printed after the comparison | [`mur eval diff --run`](cli.md#mur-eval-diff-require) |
| `E-EVAL-006` | `mur eval diff --run --require`: `pass-lead` or a `variant.` requirement on a run with one arm. Names the requirement and the run; nothing is printed | [`mur eval diff --run`](cli.md#mur-eval-diff-require) |
| `E-IDX-001` | A file in the directory given to `mur index` cannot be indexed, or the directory holds no `.mur.zip` | [E-IDX-001](#e-idx-001) |
| `E-IDX-002` | An artifact index is not a schema 1 index this `mur` reads: an earlier format, another schema, not JSON, or invalid; or a source's latest release has no index | [E-IDX-002](#e-idx-002) |
| `E-IDX-003` | `mur index` was not given a usable source: `--repo` or `--release` is unusable, or `--merge` names an index of another scope | [E-IDX-003](#e-idx-003) |
| `E-IO-001` | File or directory not found | — |
| `E-IO-002` | Permission denied on a host path (the host's own permissions, not a capsule capability) | — |
| `E-IO-003` | General I/O error (read/write failure), including a write to standard output that failed for a reason other than its reader going away; also a `mur run --output` path or lifecycle refused before launch, a `mur run --workdir` that does not exist or is not a directory, and a completed task's answer that could not be written to the `--output` file | [Piped output](cli.md#piped-output), [`mur run --output`](cli.md#mur-run) |
| `E-IO-004` | `HOME` is unset, relative, or names a directory in which `~/.murmur` cannot be created, so there is nowhere to keep a session's runtime and records directories | [E-IO-004](#e-io-004) |
| `E-IO-005` | `mur build-cache add` was given a lockfile that is not a regular file, or a source that is not a Cargo target folder, lies inside `~/.murmur` or is larger than the work folder limit (`--workdir-max-bytes`, else the `--manifest`'s `workdir_max_bytes`, else `10737418240`) | [E-IO-005](#e-io-005) |
| `E-MAN-001` | Missing required manifest field | — |
| `E-MAN-002` | YAML syntax error in manifest | — |
| `E-MAN-003` | Field type mismatch in manifest, or a structurally valid value the runtime rejects (artifact entry, inference config, capability config), a removed `inference.endpoint` or `inference.api_key`, a [`gateway.endpoint`](manifest.md#gateway-endpoint-validation) with userinfo, `${` or another rejected shape, a `gateway:` that writes both `api_key` and `keyless: true`, a malformed [`network.authentication`](manifest.md#field-network-authentication), a credential scope that names a retired door method, a `network.authentication` declared beside a non-empty `capabilities.spawn.allow`, a `lifecycle.queue_depth: 0` under `task_acceptance: queue`, a [`lifecycle.max_running`](manifest.md#lifecycle-max-running) of `0` or above `16`, or above `1` beside a lifecycle other than `queue` with `sleep`, no `inference:` block, `inference.transport: process`, a `code_mode` block, a `runtime: hook` artifact, `capabilities.install` or a non-empty `capabilities.spawn.allow`, a [`lifecycle.shell_stall_secs`](manifest.md#lifecycle-shell-stall-secs) or `lifecycle.shell_stall_stop_secs` of `0`, a `shell_stall_stop_secs` without `shell_stall_secs` or not greater than it, a [`lifecycle.keep_working`](manifest.md#lifecycle-keep-working) block with a missing or blank `message` or a missing or zero `limit`, a [`lifecycle.done_check`](manifest.md#lifecycle-done-check) block with a missing or blank `command`, a `command` whose program `capabilities.shell.allow` does not list, a missing `limit` or a zero `timeout_secs`, a top-level `mur_version`, which is pinned as [`deploy.mur_version`](manifest.md#field-deploy), a `gateway.api_key: ${NAME}` that no source holds (no `control.secrets` name, `oauth.NAME`, `credentials.NAME` in `~/.murmur/config.yaml` or environment variable `NAME`) on an entry without [`gateway.required: false`](manifest.md#gateway-required), a `gateway.required` that is not a boolean, written beside `keyless: true`, or `false` on a driver's entry, an artifact name that is not `<scope>/<name>` where a full name is required, a scope on a `source:` entry, a `source:` on a `runtime: driver` or `runtime: hook` entry (`'source:' is recognized only on 'runtime: skill' and 'runtime: tool' entries`), a relative tool `source:` in a capsule run with `--capsule`, two `capabilities.spawn.allow` entries with one bare part, or a top-level `registry:` key | [E-MAN-003](#e-man-003) |
| `E-MAN-004` | An invalid [`code_mode`](manifest.md#code-mode) block: a missing, blank or non-string `repl`, a `detach_after_secs` that is not a whole number of seconds, a `tools_visible` that is not `true` or `false`, a `repl` that names no `artifacts` entry or one declared with another runtime, `code_mode` in a script capsule, or a `repl` whose installed package declares a runtime other than `tool` | [E-MAN-004](#e-man-004) |
| `E-NEW-001` | The generator agent produced no `out/murmur.yaml` | [`mur new`](cli.md#mur-new-task) |
| `E-NEW-002` | The name given to `mur new --roster`, or a capsule name derived from it, is not an artifact name | [`mur new --roster`](cli.md#mur-new-roster) |
| `E-NEW-003` | The directory `mur new --roster` would write already exists | [`mur new --roster`](cli.md#mur-new-roster-writing) |
| `E-NEW-004` | `inference.provider` in `~/.murmur/config.yaml` names a provider `mur new --roster` has no driver for | [`mur new --roster`](cli.md#mur-new-roster-provider) |
| `E-NEW-005` | `mur new` was given `--index local`, the global store, which is not a published artifact index | [`mur new`](cli.md#mur-new) |
| `E-NEW-006` | `mur new` could not read the artifact index it takes the versions of the artifacts it writes from | [E-NEW-006](#e-new-006) |
| `E-NEW-007` | The artifact index `mur new` read lists no version of an artifact it writes that fits this `mur` | [E-NEW-007](#e-new-007) |
| `E-REG-001` | The scope's index lists no such name, no such version, or no version that fits this `mur`; or a `local/` artifact is not in the store, and no source serves the `local` scope; or the scope is a [reserved scope](../concepts/registry.md#reserved-scopes) with no source; or `mur deploy run` of a capsule that spawns finds the capsule, or a capsule it may spawn, missing from the global store | [E-REG-001](#e-reg-001) |
| `E-REG-002` | Artifact bytes do not match the sha256 recorded for them or listed in the source's index, or an artifact's packed `name:` or `version:` is not the one it is installed as | [E-REG-002](#e-reg-002) |
| `E-REG-003` | An artifact of that name and version is already published | [`mur publish`](cli.md#mur-publish) |
| `E-REG-004` | Reserved version string (`latest`, `stable`, `edge`), given to `mur publish` or `mur install` | [`mur install`](cli.md#mur-install) |
| `E-REG-005` | An artifact resolves, at the version its `murmur.lock` entry pins, to another hash; under `mur install --frozen`, also a version other than the entry pins, a declared artifact with no entry, or no `murmur.lock`; or a [roster member's](roster.md#murmur-lock) version or hash disagrees with the `murmur.lock` entry | [Lockfile](workdir.md#lockfile-murmurlock) |
| `E-REG-006` | A source did not answer an artifact lookup — rate limited, refused or unreachable — so whether it publishes the artifact is not known | [E-REG-006](#e-reg-006) |
| `E-REG-007` | An artifact name on the command line is not `<scope>/<name>`, or a `github:` owner claims a reserved scope | [E-REG-007](#e-reg-007) |
| `E-REG-009` | A source's index lists a scope the source does not own | [E-REG-009](#e-reg-009) |
| `E-REG-010` | A scope's GitHub owner id is not the one recorded for it in `murmur.lock`, in the stored payload, or compiled in for `murmur` | [E-REG-010](#e-reg-010) |
| `E-REG-011` | `mur install` or `mur publish` was handed a payload whose packed `murmur.yaml` ships a malformed `models:` table, `serves_only_listed_models` key or `tool_call_limit_secs` key | [E-REG-011](#e-reg-011) |
| `E-REG-012` | `mur install` or `mur publish` was handed a payload whose packed `murmur.yaml` declares `implementation: native` or `execution: native` | [E-REG-012](#e-reg-012) |
| `E-REG-013` | `mur install` could not fetch a program download a tool pins: a transport failure, a non-2xx status, or more than 2 GiB | [E-REG-013](#e-reg-013) |
| `E-REG-014` | A program download a tool pins does not hash to the sha256 the tool pins; nothing was stored | [E-REG-014](#e-reg-014) |
| `E-REG-015` | A program download a tool pins cannot be unpacked: `run` names no regular file, a symlink or escaping entry, or more than 2 GiB unpacked | [E-REG-015](#e-reg-015) |
| `E-REG-016` | An attestation published beside a payload, or kept beside it in a store, does not verify against it; nothing was stored | [E-REG-016](#e-reg-016) |
| `E-REG-017` | A skill artifact holds no root `SKILL.md`: it was built before skills followed the Agent Skills standard; nothing was stored or installed | [E-REG-017](#e-reg-017) |
| `E-REG-018` | The scope is not in `registry.scopes.allow`; nothing was fetched | [E-REG-018](#e-reg-018) |
| `E-REG-019` | A roster archive's packed `murmur-summary.json` is missing or is not the summary its files give; nothing was stored or indexed | [E-REG-019](#e-reg-019) |
| `E-REG-020` | An artifact's `requires.mur` is a later release than the running `mur`; nothing was stored or launched | [E-REG-020](#e-reg-020) |
| `E-REG-021` | A preset archive holds an entry named from `/` or with a `..` component, a symlink, two entries naming one path, or more bytes than the decompression ceiling; nothing was stored | [E-REG-021](#e-reg-021) |
| `E-ROS-001` | `roster.yaml` is missing, unreadable, or does not have the roster shape, names a member's capsule by a bare name, or gives a member both or neither of `capsule` and `source` | [E-ROS-001](#e-ros-001) |
| `E-ROS-002` | A roster marks no member `entry: true`, or more than one | [E-ROS-002](#e-ros-002) |
| `E-ROS-003` | Two roster members share one `name` | [E-ROS-003](#e-ros-003) |
| `E-ROS-004` | A `reachability` rule names a member the roster does not have | [E-ROS-004](#e-ros-004) |
| `E-ROS-005` | A `reachability` rule calls a member that does not declare `exports.peer_tasks.accept: true` | [E-ROS-005](#e-ros-005) |
| `E-ROS-006` | A roster with peer traffic has a member with no `network.authentication` | [E-ROS-006](#e-ros-006) |
| `E-ROS-007` | A roster member is not installed at its version, its packed `murmur.yaml` cannot be read, or its `source` folder cannot be run | [E-ROS-007](#e-ros-007) |
| `E-ROS-008` | A `reachability` rule lists the entry member in `to` | [E-ROS-008](#e-ros-008) |
| `E-ROS-009` | A roster member's `model`, `effort` or `thinking` runs a value its driver does not take | [E-ROS-009](#e-ros-009) |
| `E-ROS-010` | A member with `reads_lead: true` cannot be lent the entry member's work folder read-only; nothing starts | [E-ROS-010](#e-ros-010) |
| `E-RUN-001` | Capsule crashed, compile failure, missing component export, execution deadline exceeded (`capabilities.limits.deadline_seconds`), or resource limit exceeded (`capabilities.limits.memory_bytes`/`table_elements`) | [Execution limits](resource-limits.md#execution-limits) |
| `E-RUN-002` | Missing WASI import (linker error) | — |
| `E-RUN-003` | A `lock_version` other than `3`, a lock entry not named `<scope>/<name>`, missing lock entry, a lock entry that pins per-platform hashes (`sha256.platforms`), or a malformed `origin` / `session` pair. For a missing entry, the hint lists any installed artifact with a close name | [Lockfile](workdir.md#lockfile-murmurlock) |
| `E-RUN-004` | Capsule WASM not found at expected path | — |
| `E-RUN-005` | Inference driver not configured in manifest | [Inference configuration](manifest.md#inference-config) |
| `E-RUN-006` | Inference driver artifact not installed, or a `transport: process` harness binary was not found | [E-RUN-006](#e-run-006) |
| `E-RUN-007` | Agent loop failed at runtime | — |
| `E-RUN-008` | Required artifact not installed locally. The hint lists any installed artifact with a close name | [`mur run`](cli.md#mur-run) |
| `E-RUN-009` | `inference.system_prompt_file` (or the compaction system-prompt file) could not be read. For an installed capsule the path is shown as `<scope>/<name>@<version>!/<entry>`, and a missing entry means the package was built without the file | [Paths a manifest names](manifest.md#manifest-relative-paths) |
| `E-RUN-010` | The door's port, from `mur run --port` or `network.internal_port`, is already bound | [`network`](manifest.md#field-network) |
| `E-RUN-011` | A subprocess was killed for exceeding a `capabilities.resources` limit | [Which limit a subprocess hit](resource-limits.md#which-limit) |
| `E-RUN-012` | The capsule can spawn subprocesses but no cgroup v2 scope could be delegated to bound them (Linux only), or its [guest-worker cgroup](resource-limits.md#cgroup-placement) could not be created with its limits, which the reason names by path before any guest worker starts. The message names the cause found on this host after `this host:`, and the hint carries the fix for that cause. `mur run --explain-scope` reports a delegation failure ahead of the launch as `cgroup scope: unavailable`, with the same reason, and `mur doctor` fails its `Cgroup scope` check, printing the same cause and fix | [Platform behavior](resource-limits.md#platform-behavior), [Whether the launch gets its cgroup scope](containment.md#cgroup-scope), [Cgroup scope](cli.md#doctor-cgroup-scope) |
| `E-RUN-013` | The work folder, `$HOME` and `$TMPDIR` together grew past `capabilities.resources.workdir_max_bytes` | [Size ceiling](workdir.md#work-folder-ceiling) |
| `E-RUN-014` | A `sealed` session cleared the host probe at launch but its composed root could not be built for a subprocess | [Containment class](containment.md#field-containment) |
| `E-RUN-015` | `mur run --resume` and `--context` were both given | [E-RUN-015](#e-run-015) |
| `E-RUN-016` | The session `--resume` named records no `task_start` carrying a context id | [E-RUN-016](#e-run-016) |
| `E-RUN-017` | The context `--resume` resolved to kept no conversation record | [E-RUN-017](#e-run-017) |
| `E-RUN-018` | `--resume-mode compact` with no hook bound to `on-compaction` | [E-RUN-018](#e-run-018) |
| `E-RUN-019` | A session that can delegate could not register with `mur-roost` | [E-RUN-019](#e-run-019) |
| `E-RUN-020` | `MURMUR_SPAWNER` is set to something that is not a spawner handle, or `MURMUR_SPAWNER_LIFELINE` to something that is not this session's spawner lifeline | [E-RUN-020](#e-run-020) |
| `E-RUN-022` | A session address or formation id names no capsule running on this machine | [E-RUN-022](#e-run-022) |
| `E-RUN-023` | The capsule a session address named is running and did not answer | [E-RUN-023](#e-run-023) |
| `E-RUN-024` | The session or formation named could not be ended and is still running, or `mur trace rm` or `mur trace export` named a session that is still running | [E-RUN-024](#e-run-024) |
| `E-RUN-025` | An artifact whose entry declares `gateway:` has no usable `upstream_auth:` block | [E-RUN-025](#e-run-025) |
| `E-RUN-026` | `spend.machine_tokens_per_day` is set and the spend ledger under `~/.murmur/spend` cannot be used | [E-RUN-026](#e-run-026) |
| `E-RUN-027` | The provider kept rejecting the inference credential after it was re-read | [E-RUN-027](#e-run-027) |
| `E-RUN-028` | The running-capsule records under `~/.murmur/running/` could not be read | [E-RUN-028](#e-run-028) |
| `E-RUN-029` | A `transport: process` driver exports no version of the process interface, or a driver imports a `murmur:stream` interface that does not exist at the served version | [E-RUN-029](#e-run-029) |
| `E-RUN-030` | The `transport: http` inference driver exports the process driver interface | [E-RUN-030](#e-run-030) |
| `E-RUN-032` | A process driver could not be loaded with no grants, or described itself unusably | [E-RUN-032](#e-run-032) |
| `E-RUN-033` | A `transport: process` turn failed — the harness reported it, or the runtime ended it at the turn limit | [E-RUN-033](#e-run-033) |
| `E-RUN-034` | A call into the process driver refused, crashed or ran out of time | [E-RUN-034](#e-run-034) |
| `E-RUN-035` | A `transport: process` harness went silent and was killed | [E-RUN-035](#e-run-035) |
| `E-RUN-036` | The harness could not find the session it was asked to continue | [E-RUN-036](#e-run-036) |
| `E-RUN-037` | `--resume-mode compact` under `inference.transport: process` | [E-RUN-037](#e-run-037) |
| `E-RUN-038` | A spend ceiling is set against a process driver that reports no usage | [E-RUN-038](#e-run-038) |
| `E-RUN-039` | A forget was asked of a capsule that keeps no harness session | [E-RUN-039](#e-run-039) |
| `E-RUN-040` | The session ran and its task did not complete: it failed, spent `inference.max_turns`, hit a spend ceiling, or was canceled | [E-RUN-040](#e-run-040) |
| `E-RUN-041` | A capsule declaring `control:` could not write its control token beside its running record, and did not launch | [E-RUN-041](#e-run-041) |
| `E-RUN-042` | `mur control` named a session with no control surface, or the control surface refused the request | [E-RUN-042](#e-run-042) |
| `E-RUN-043` | A `murmur.lock` pin written by `manage.pull()` is declared as `runtime: hook`, `runtime: driver`, with `gateway:`, or bound as `inference.system_prompt_artifact` | [E-RUN-043](#e-run-043) |
| `E-RUN-044` | `MURMUR_FORMATION_ID` is set to something that is not a formation id | [E-RUN-044](#e-run-044) |
| `E-RUN-045` | A formation member did not come up, so `mur run --roster` launched nothing and stopped every member it had started | [E-RUN-045](#e-run-045) |
| `E-RUN-046` | `mur run --roster` was run inside a formation member, a member's formation channel cannot be read, `MURMUR_FORMATION_PEERS` is set in `mur run`'s environment, or `MURMUR_FORMATION_LIFELINE` does not name this member's lifeline | [E-RUN-046](#e-run-046) |
| `E-RUN-047` | An installed capsule's bytes no longer hash to the sha256 roster admission bound its member to | [E-RUN-047](#e-run-047) |
| `E-RUN-048` | `mur token` named a session whose door is public, which minted no token | [E-RUN-048](#e-run-048) |
| `E-RUN-049` | `mur token --credential` named a credential the session did not mint | [E-RUN-049](#e-run-049) |
| `E-RUN-050` | The runtime met a symbolic link, or the wrong kind of file, inside the workdir — while staging the session, or during the task `mur run` ran — or `mur trace rm` met one on the way to a directory it removes | [E-RUN-050](#e-run-050) |
| `E-RUN-051` | A delegated child's `--workdir` is not the directory its parent created; nothing was written | [E-RUN-051](#e-run-051) |
| `E-RUN-052` | A driver choice has no output cap — its driver lists no limits for its model and the manifest sets no `inference.max_tokens` — or its driver ships a malformed `models:` table, a `max_input_tokens` above its `context_window` included, or a malformed `tool_call_limit_secs` | [E-RUN-052](#e-run-052) |
| `E-RUN-053` | The session reached its deadline, own or inherited, and was ended; a formation's `--deadline` fell before its entry member started; or a launch was handed a deadline it cannot enforce | [E-RUN-053](#e-run-053) |
| `E-RUN-054` | `inference.compaction.max_tokens` is above the output ceiling the primary driver's `models:` table declares for the compaction model | [E-RUN-054](#e-run-054) |
| `E-RUN-055` | A driver choice's output cap, or `inference.compaction.max_tokens`, is at or above its context window, leaving its calls no input budget | [E-RUN-055](#e-run-055) |
| `E-RUN-056` | The running session a session address named is a script capsule, which binds no door to connect to | [E-RUN-056](#e-run-056) |
| `E-RUN-057` | A capsule declares a computer tool and a `transport: http` driver choice runs a model its driver marks `vision: false` | [E-RUN-057](#e-run-057) |
| `E-RUN-058` | A stored tool artifact ships a malformed `provider_tool:` block, or one on an artifact that is not a tool | [E-RUN-058](#e-run-058) |
| `E-RUN-059` | The unconfined stance was chosen for a capsule the manifest or a config file declares a containment floor for | [E-RUN-059](#e-run-059) |
| `E-RUN-060` | `--unconfined` was given to a launch the runtime started contained | [E-RUN-060](#e-run-060) |
| `E-RUN-061` | An installed artifact's `murmur.yaml` declares `implementation: native` or `execution: native`; refused by a launch, `mur doctor` and a runtime pull | [E-RUN-061](#e-run-061) |
| `E-RUN-062` | A staged tool's `programs:` block is malformed or names a need by host path; refused by a launch, `mur run --explain-scope` and `mur doctor` | [E-RUN-062](#e-run-062) |
| `E-RUN-063` | The unconfined stance was chosen while `mur` runs as root | [E-RUN-063](#e-run-063) |
| `E-RUN-064` | `mur doctor`: a `transport: process` harness is not logged in for this user, as its process driver reads its login check | [E-RUN-064](#e-run-064) |
| `E-RUN-065` | A guest worker died or stopped answering mid-task: the task failed and the session ended | [E-RUN-065](#e-run-065) |
| `E-RUN-066` | A guest worker could not be started, or answered with the wrong protocol | [E-RUN-066](#e-run-066) |
| `E-RUN-067` | `context.capsule_block.omit` names a trust notice the capsule still needs: it has an input that can carry untrusted content | [E-RUN-067](#e-run-067) |
| `E-RUN-068` | `inference.model`, an `inference.alternates` entry's `model` or `inference.compaction.model` names a model its driver does not serve: the driver's `models:` table lists other models, and the driver does not declare `serves_only_listed_models: false` | [E-RUN-068](#e-run-068) |
| `E-RUN-069` | An OAuth credential has no usable access token: it is not signed in, or its refresh failed with no valid token left; or an optional gateway credential was found nowhere at launch. The keyed request is refused and nothing is sent upstream | [E-RUN-069](#e-run-069) |
| `E-RUN-070` | `inference.effort`, `inference.thinking`, an `inference.alternates` entry's or `inference.compaction`'s sets a value its driver does not declare for the model, or any value where the driver declares none | [E-RUN-070](#e-run-070) |
| `E-RUN-071` | A tool call's keyed request was refused because its `control.secrets` credential has no injected value. Nothing is sent upstream | [E-RUN-071](#e-run-071) |
| `E-RUN-072` | A tool call's keyed request was answered `401` by its gateway's upstream, and the rejection stood after the credential was re-read | [E-RUN-072](#e-run-072) |
| `E-RUN-073` | `mur run --parent-pid <PID>` names no process that can be watched: nothing holds the pid, it is a zombie, or its start time cannot be read. Nothing is staged | [E-RUN-073](#e-run-073) |
| `E-RUN-074` | [`capabilities.spawn.dispatch: true`](manifest.md#field-capabilities) on a launch that does not run `lifecycle.task_acceptance: queue` with `lifecycle.after_task: sleep`, after any `--lifecycle-*` flag. Nothing reaches the model | [E-RUN-074](#e-run-074) |
| `E-RUN-075` | A [roster](roster.md) member whose lifecycle runs more than one task at once: [`lifecycle.max_running`](manifest.md#lifecycle-max-running) above `1` under `task_acceptance: queue` with `after_task: sleep`. Nothing is staged | [E-RUN-075](#e-run-075) |
| `E-TOP-001` | Tempo endpoint unreachable, or invalid `--window` format | [`mur topology`](cli.md#mur-topology) |
| `E-TOP-002` | Tempo HTTP query failed (search or trace fetch) | [`mur topology`](cli.md#mur-topology) |
| `E-TOP-003` | Tempo response JSON parse failure | [`mur topology`](cli.md#mur-topology) |
| `E-TRC-001` | Trace file parse error (malformed JSON, missing required `session_start`, empty file); unknown event types are silently skipped. `mur trace show` reads a trace with no `session_end`, and skips a torn final line; `mur trace diff` and `mur trace report` refuse both, and a formation member's missing `session_end` names its formation and `mur trace show <formation-id>`. Also a `mur trace show --body` selector that names no recorded hash, or a hash whose body was never stored, a `--turn` that names several turns, `--body` or `--turn` with a formation id, and `mur trace steps` with a formation id, which names the `mur trace show <formation-id>` that lists its members and calls. `mur trace attach` raises it for a records directory that holds no `trace.jsonl` | [`trace.jsonl` schema](observability-schemas.md#session-trace-tracejsonl), [`mur trace show --body`](cli.md#mur-trace-show-body), [Listing a formation](cli.md#mur-trace-show-formation), [`mur trace steps`](cli.md#mur-trace-steps) |
| `E-TRC-002` | No session found in the workdir, or a session selector matched none or several. A full session id is refused when no records group under `~/.murmur/records` holds it, or when the workdir's group does not and several other records groups do. Also a `frm_` argument to `mur trace show` that is not a formation id, or a formation no session under any searched root belongs to, and a literal path given to `mur trace rm`. `mur trace attach` raises it on the same terms | [`mur trace`](cli.md#mur-trace), [Session addresses](cli.md#session-addresses), [Listing a formation](cli.md#mur-trace-show-formation), [`mur trace rm`](cli.md#mur-trace-rm) |
| `E-TRC-003` | `mur trace verify`, `mur trace attach`: a stream of the session's record changed since it was sealed | [E-TRC-003](#e-trc-003) |
| `E-TRC-004` | `mur trace verify`, `mur trace attach`: a stream of the session's record is not covered by a seal | [E-TRC-004](#e-trc-004) |
| `E-TRC-005` | `mur trace verify`, `mur trace attach`: the session's record cannot be checked with the key given | [E-TRC-005](#e-trc-005) |
| `E-TRC-006` | `mur trace attach`: the evaluator, the value or an `--event` is refused | [E-TRC-006](#e-trc-006) |
| `E-TRC-007` | `mur trace attach`: the attachment file cannot be written | [E-TRC-007](#e-trc-007) |
| `E-TRC-008` | `mur trace export`: the destination exists, a link or non-regular file is among the record's files, or the bundle cannot be written | [E-TRC-008](#e-trc-008) |
| `E-TRC-009` | `mur trace verify --bundle`: the path is not a usable bundle | [E-TRC-009](#e-trc-009) |
| `E-WIT-LEVEL-001` | A driver a launch stages, an artifact version `mur install` names, or a version a runtime pull resolves, does not fit the WIT level this `mur` serves | [E-WIT-LEVEL-001](#e-wit-level-001) |
| `W-BLD-001` | A declaration names an archive entry the packer already fills | [W-BLD-001](#w-bld-001) |
| `W-BLD-002` | `capsule.wasm` shadows another root `*.wasm` | [W-BLD-002](#w-bld-002) |
| `W-BLD-003` | A compiled artifact packages build inputs | [W-BLD-003](#w-bld-003) |
| `W-BLD-004` | An artifact declares `upstream_auth:` and no `auth:` block | [W-BLD-004](#w-bld-004) |
| `W-DEPLOY-001` | A deploy's target compiled none, or not all, of the uploaded artifacts; those compile on the capsule's first launch | [W-DEPLOY-001](#w-deploy-001) |
| `W-DEPLOY-002` | A deploy's target runs under a different `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES` from the deploying machine | [W-DEPLOY-002](#w-deploy-002) |
| `W-DEPLOY-003` | The deployed capsule's lifecycle ends it on its own: it ends after a task, or when no task arrives in its idle window | [W-DEPLOY-003](#w-deploy-003) |
| `W-DEPLOY-004` | `ufw status` or `ufw allow <port>/tcp` failed on a deploy's target; the deploy succeeded | [W-DEPLOY-004](#w-deploy-004) |
| `W-DEPLOY-005` | The target's `mur` cannot keep the capsule's port or door tokens across a restart; the deploy succeeded | [W-DEPLOY-005](#w-deploy-005) |
| `W-REG-002` | A capsule in the spawn closure could not be inspected | [W-REG-002](#w-reg-002) |
| `W-REG-003` | An installed artifact does not fit the WIT level this `mur` serves | [W-REG-003](#w-reg-003) |
| `W-REG-004` | A declared artifact's `murmur.lock` pin came from a capsule's runtime pull | [W-REG-004](#w-reg-004) |
| `W-REG-005` | An artifact was installed, or is held, with no attestation this `mur` verified | [W-REG-005](#w-reg-005) |
| `W-REG-006` | An artifact's attested signer differs from the `signer` its `murmur.lock` entry records, or an attested artifact came back unattested | [W-REG-006](#w-reg-006) |
| `W-REG-007` | A declared artifact in a store belongs to a scope `registry.scopes.allow` does not allow | [W-REG-007](#w-reg-007) |
| `W-REG-008` | A project install could not keep a copy of a downloaded payload in the global store | [W-REG-008](#w-reg-008) |
| `W-ROS-001` | A roster lets more members call a member than its `lifecycle` holds at once | [W-ROS-001](#w-ros-001) |
| `W-RUN-001` | A turn stopped at the `inference.max_tokens` output cap | [W-RUN-001](#w-run-001) |
| `W-RUN-002` | A `transport: process` harness reports a version its process driver was not tested against | [W-RUN-002](#w-run-002) |
| `W-RUN-003` | An `inference.alternates` driver choice's credential was found nowhere at launch, so the choice is unavailable | [W-RUN-003](#w-run-003) |
| `W-RUN-004` | A tool's `input_schema` is malformed where the required-field check reads it, so its calls run unchecked | [W-RUN-004](#w-run-004) |
| `W-RUN-007` | A session carries a formation id but no lifeline, so it does not wind down when its formation ends | [W-RUN-007](#w-run-007) |
| `W-RUN-008` | A formation member the roster lets call another reaches no member's door with its `capabilities.network.allow` | [W-RUN-008](#w-run-008) |
| `W-RUN-009` | A driver choice's driver lists no limits for its model, and lists no models or declares `serves_only_listed_models: false`, so it runs on `inference.max_tokens` with no context window | [W-RUN-009](#w-run-009) |
| `W-RUN-010` | `capabilities.shell.allow` names `node` or `nodejs` and the address-space limit its commands run under is below 32 GiB | [W-RUN-010](#w-run-010) |
| `W-RUN-011` | A tool the capsule pins declares a need for a program `shell.allow` grants, and this host cannot grant it | [W-RUN-011](#w-run-011) |
| `W-RUN-012` | A tool the capsule pins pins a download of a program `shell.allow` grants, and nothing usable runs under that name, or the stored copy fails its checksum | [W-RUN-012](#w-run-012) |
| `W-RUN-013` | `mur doctor` could not tell whether a `transport: process` harness is logged in | [W-RUN-013](#w-run-013) |
| `W-RUN-014` | The build cache holds an entry for the work folder's `Cargo.lock`, and it could not be seeded into the session | [W-RUN-014](#w-run-014) |
| `W-RUN-015` | `mur doctor --programs` probed a program `capabilities.shell.allow` grants, and it cannot run in this capsule | [W-RUN-015](#w-run-015) |
| `W-RUN-016` | `mur doctor` found a soft open-file limit below 65,536 | [W-RUN-016](#w-run-016) |
| `W-RUN-017` | `trace.records: on_failure` could not remove the record of a `mur run` that succeeded | [W-RUN-017](#w-run-017) |
| `W-RUN-018` | `mur doctor` runs alone in a delegated user scope of its own, one scope per launch, which does not survive a burst | [W-RUN-018](#w-run-018) |
| `W-RUN-019` | `MURMUR_SUPERVISOR_WORKERS` is set to a value that is not a positive whole number | [W-RUN-019](#w-run-019) |
| `W-RUN-020` | `mur doctor` found `cgroup.user_scope` set, and a launch here is not attached to the unit it names | [W-RUN-020](#w-run-020) |
| `W-RUN-021` | `trace.timeline: true` could not append a session's line to `~/.murmur/records/timeline.jsonl` | [W-RUN-021](#w-run-021) |
| `W-RUN-022` | `mur build-cache add` stored an entry whose dependency units were compiled from folders the lockfile's project does not read its dependencies from | [W-RUN-022](#w-run-022) |
| `W-RUN-023` | `mur doctor` found the first `mur` on `PATH` older than another `mur`, or with a version it could not read | [W-RUN-023](#w-run-023) |
| `W-RUN-024` | A gateway credential the operator marked `gateway.required: false` is found nowhere: the capsule launches and the artifact's keyed requests fail with `E-RUN-069` | [W-RUN-024](#w-run-024) |
| `W-SEC-001` | No kernel-level subprocess sandbox on this platform | [W-SEC-001](#w-sec-001) |
| `W-SEC-002` | Linux host without Landlock — filesystem scope and exec unenforced | [W-SEC-002](#w-sec-002) |
| `W-SEC-003` | `network.allow` doesn't constrain bash's own outbound connections | [W-SEC-003](#w-sec-003) |
| `W-SEC-004` | Literal secret value found in a manifest field | [W-SEC-004](#w-sec-004) |
| `W-SEC-005` | Linux kernel enforcement is in force — what it covers, and the one key that re-widens it | [W-SEC-005](#w-sec-005) |
| `W-SEC-006` | A hook's `capabilities:` block declares a sub-key that is inert on hooks — any but `network`, `filesystem`, `state`, `task_io`, `conversation` and `limits.deadline_seconds` | [W-SEC-006](#w-sec-006) |
| `W-SEC-007` | A tool/driver narrowed to a host the capsule-wide ceiling does not allow — the entry was dropped | [W-SEC-007](#w-sec-007) |
| `W-SEC-008` | A tool/driver `capabilities:` block declares something per-artifact narrowing does not apply | [W-SEC-008](#w-sec-008) |
| `W-SEC-009` | `capabilities.shell.interpreter_runtime` couples the capsule to a specific host interpreter-version layout | [W-SEC-009](#w-sec-009) |
| `W-SEC-010` | No cgroup on this platform — the subprocess tree has no aggregate memory/pids/cpu bound | [W-SEC-010](#w-sec-010) |
| `W-SEC-011` | An executable workdir makes `capabilities.shell.allow` advisory | [W-SEC-011](#w-sec-011) |
| `W-SEC-012` | A compiler driver's helper binaries have no `Execute` grant under `sealed` | [W-SEC-012](#w-sec-012) |
| `W-SEC-013` | Unprivileged user namespaces are unrestricted host-wide, not granted to `mur` by the shipped AppArmor profile | [W-SEC-013](#w-sec-013) |
| `W-SEC-014` | A capsule-wide `capabilities.state` block grants nothing — a durable store is granted per artifact | [W-SEC-014](#w-sec-014) |
| `W-SEC-016` | A capsule-wide `capabilities.conversation` block grants nothing — the grant is per hook | [W-SEC-016](#w-sec-016) |
| `W-SEC-017` | `capabilities.filesystem.read_only` is advisory for an allowlisted interpreter | [W-SEC-017](#w-sec-017) |
| `W-SEC-018` | An installed tool's `input_schema` leaves a path-shaped property undeclared, so calls naming it are judged by key name | [W-SEC-018](#w-sec-018) |
| `W-SEC-019` | A key in `murmur.yaml` this build does not recognize was parsed and ignored | [W-SEC-019](#w-sec-019) |
| `W-SEC-021` | A cgroup scope was created and the declared `cgroup_io_bytes_per_sec` ceiling did not apply to it | [W-SEC-021](#w-sec-021) |
| `W-SEC-023` | A session opened its door and its running-capsule record could not be written | [W-SEC-023](#w-sec-023) |
| `W-SEC-024` | `capabilities.env.allow` names a credential-shaped variable — the grant hands the capsule a secret murmur does not broker | [W-SEC-024](#w-sec-024) |
| `W-SEC-025` | A `capabilities.network.allow` entry names an artifact's `gateway.endpoint` host — the gateway does not use the entry, and it grants direct reach to that host without the key | [W-SEC-025](#w-sec-025) |
| `W-SEC-027` | An artifact's `gateway.api_key` is read only at launch — from the environment or a literal in `murmur.yaml` — so a rotated key does not reach the running capsule | [W-SEC-027](#w-sec-027) |
| `W-SEC-028` | A file under `~/.murmur` that holds a secret, or the config file a `gateway.api_key` was read from, is readable by other accounts | [W-SEC-028](#w-sec-028) |
| `W-SEC-029` | A compiler driver could not be run to ask where its helper binaries live, so `W-SEC-012` was not evaluated for it | [W-SEC-029](#w-sec-029) |
| `W-SEC-030` | An artifact reaches its upstream through an unmetered credential gateway, which the spend ceilings do not cover | [W-SEC-030](#w-sec-030) |
| `W-SEC-031` | A `transport: process` harness session reports it is authenticating as something other than a subscription | [W-SEC-031](#w-sec-031) |
| `W-SEC-032` | The A2A door is exposed off loopback and `network.authentication` is not declared | [W-SEC-032](#w-sec-032) |
| `W-SEC-033` | The session's runtime or records directory lies inside the workdir, so the capsule's commands can change the files the runtime owns or the records it keeps | [W-SEC-033](#w-sec-033) |
| `W-SEC-034` | A capsule declaring a `scoped` or `sealed` floor runs code on a route that class does not confine | [W-SEC-034](#w-sec-034) |
| `W-SEC-035` | A `host_paths` entry reaches a credential location, so every contained capsule on the host can read it | [W-SEC-035](#w-sec-035) |
| `W-SEC-036` | The capsule runs unconfined: its commands run as the operator | [W-SEC-036](#w-sec-036) |

---

## Manifest errors

### E-MAN-003 — a manifest value the runtime rejects { #e-man-003 }

A field in `murmur.yaml` has the wrong type, or a value of the right type the runtime refuses. The
message names the field and the value; the cases are listed in the [index](#index), and a
`gateway.api_key: ${NAME}` that nothing holds is explained under
[Where `${NAME}` is read from](config.md#credentials-precedence).

A credential scope that is a retired name of a door method — an A2A 0.3 method name, or an older
name of a murmur method — is refused, and the hint names the scope to write in its place:

```text
error[E-MAN-003]: murmur.yaml: invalid network config for 'network.authentication.credentials.watcher.scopes': 'tasks/get' is a retired name of a door method, and the door answers only the names its card lists
  hint: write 'GetTask' in place of 'tasks/get'
```

```text
error[E-MAN-003]: murmur.yaml: invalid network config for 'network.authentication.credentials.watcher.scopes': 'stream/watch' is a retired name of a door method, and the door answers only the names its card lists
  hint: write 'murmur.WatchSession' in place of 'stream/watch'
```

`agent/getAuthenticatedExtendedCard` has no replacement scope, because every valid token may call
`GetExtendedAgentCard`:

```text
  hint: remove 'agent/getAuthenticatedExtendedCard': every authenticated caller may call GetExtendedAgentCard, so a credential lists no scope for it
```

The scopes are listed under
[`network.authentication`](manifest.md#field-network-authentication).

An `artifacts:` entry, a `capabilities.spawn.allow` entry and a `capabilities.install` entry name
an artifact by its full name, `<scope>/<name>`. A bare name is refused, and the hint names its
scoped forms — see [Artifact names](../concepts/registry.md#artifact-names):

```text
error[E-MAN-003]: murmur.yaml: invalid artifact name in 'artifacts[0].name': 'tool-edit' is not a full artifact name: an artifact is named <scope>/<name>
  hint: name it with its scope: 'murmur/tool-edit' for one Murmur publishes, '<owner>/tool-edit' for one published from github.com/<owner>, or 'local/tool-edit' for one installed from a .mur.zip file
```

When an installed artifact has a close name, `mur run` and `mur install` name it in the hint
instead, with its full name and installed versions:

```text
error[E-MAN-003]: murmur.yaml: invalid artifact name in 'artifacts[0].name': 'tool-edit' is not a full artifact name: an artifact is named <scope>/<name>
  hint: installed under a close name: local/tool-edit (0.6.0) — name it 'local/tool-edit' in murmur.yaml; an artifact installed from a .mur.zip file is named local/<name>
```

| Manifest | Refused because |
|---|---|
| A `source:` entry named `ana/style` | A `source:` entry is named by its bare name; the hint is `drop the scope: name it 'style'` |
| `capabilities.spawn.allow: [local/worker, ana/worker]` | `delegate-task` offers each capsule to the model by its bare part, so two entries may not share one |
| `capabilities.install.tool: ["tool-*"]` | An install entry names its scope: `ana/tool-*`, `ana/*`, an exact full name, or `*` |
| `inference.driver.artifact: driver-anthropic` beside a declared `murmur/driver-anthropic` | `inference.driver.artifact` names the entry as written; the message names the declared entry to refer to |

A `capabilities.shell.allow` entry is a bare binary name, the one the session looks up on `PATH`.
An entry that is anything else is refused when the manifest is read, before anything is staged or
installed — see [Shell allow](manifest.md#shell-allow):

```text
error[E-MAN-003]: murmur.yaml: invalid capability config for 'capabilities.shell.allow[1]': '/opt/uv/bin/uv' is a path; an entry is a bare binary name
  hint: name the binary bare (uv, not /opt/uv/bin/uv) and put its directory on PATH for mur run: PATH=/opt/uv/bin:$PATH mur run …
```

| Entry | Reason in the message |
|---|---|
| `/opt/uv/bin/uv`, `bin/uv` | `is a path` |
| `.`, `..` | `names a directory` |
| `""` | `is empty` |
| `"a b"` | `contains whitespace` |
| An entry holding a NUL character | `contains a NUL byte` |

A top-level `registry:` key is refused by every command that reads a `murmur.yaml`, before any
other field is checked. Artifacts resolve from the stores and the sources in
`~/.murmur/config.yaml`; see [Resolution order](config.md#resolution-order):

```text
error[E-MAN-003]: murmur.yaml: 'registry' is not a manifest key
  hint: remove it; artifacts resolve from the project store (.murmur/artifacts/), the global store (~/.murmur/artifacts/), and then the sources under registry.sources in ~/.murmur/config.yaml
```

A `lifecycle.queue_depth` of `0` under `task_acceptance: queue` leaves the queue no room for a
waiting task, and is refused before anything launches:

```text
error[E-MAN-003]: murmur.yaml: invalid lifecycle config for 'lifecycle.queue_depth': 0 leaves task_acceptance: queue no room for a waiting task
  hint: set lifecycle.queue_depth to 1 or more, or use lifecycle.task_acceptance: single to take one task at a time
```

`mur run --lifecycle-task-acceptance queue` over a manifest that declares `queue_depth: 0` under
another acceptance is refused the same way:

```text
error[E-MAN-003]: the launch sets lifecycle.task_acceptance to queue, and murmur.yaml declares lifecycle.queue_depth: 0, which leaves the queue no room for a waiting task
  hint: set lifecycle.queue_depth to 1 or more in murmur.yaml, or launch without --lifecycle-task-acceptance queue
```

Under `single` and `none`, `queue_depth` has no effect, and any value is accepted. See
[`lifecycle.queue_depth`](manifest.md#field-lifecycle).

A top-level `mur_version` key is refused whatever its value, including blank, and with or without a
`deploy:` block beside it:

```text
error[E-MAN-003]: murmur.yaml: 'mur_version' is not a top-level key — the mur release a deploy installs is pinned as 'deploy.mur_version'
  hint: move the pin under deploy: as deploy.mur_version — only mur deploy reads it, to choose the mur it installs on the target
```

See [`deploy`](manifest.md#field-deploy).

### E-MAN-004 — an invalid `code_mode` block { #e-man-004 }

`mur run` and `mur doctor` refuse a [`code_mode`](manifest.md#code-mode) block the runtime cannot
act on. The message names the field:

| Field | Refused when |
|---|---|
| `code_mode.repl` | Missing, blank or not a string; names no `artifacts` entry; names an entry declared with `runtime: driver`, `hook` or `skill` |
| `code_mode.detach_after_secs` | Not a whole number of seconds, 0 or more |
| `code_mode.tools_visible` | Not `true` or `false` |
| `code_mode` | The capsule declares no `inference:` |

```text
error[E-MAN-004]: murmur.yaml: invalid code_mode config for 'code_mode.repl': 'ana/js-repl' is declared with runtime: skill; code_mode.repl names a runtime: tool artifact
```

The installed package `repl` names is checked once it is resolved: `mur run` refuses it while
staging, before any task, and `mur doctor` reports it as an error on the artifact's line. A package
whose own `murmur.yaml` declares `runtime: tool`, the older `wasm` spelling, or no `runtime:` is a
tool's:

```text
error[E-MAN-004]: murmur.yaml: invalid code_mode config for 'code_mode.repl': 'ana/js-repl' is a script capsule's package (its murmur.yaml declares runtime: capsule)
```

## Capability errors

### E-CAP-001 — invalid `network.allow` entry { #e-cap-001 }

An entry in a `capabilities.network.allow` list could not be parsed, so the capsule is refused
before any registry pull, artifact compile or workdir creation:

```text
error[E-CAP-001]: invalid network allow entry '<entry>': <reason>
```

The accepted forms are a full URL, a bare host, and a host with a port. A path, query or fragment
on the entry, and any scheme other than `http`/`https`, are rejected — see
[Network allow entries](manifest.md#network-allow-entries).

### E-CAP-002 — invalid `filesystem.scope` { #e-cap-002 }

A `filesystem.scope` value is not a usable subdirectory of the work folder:

```text
error[E-CAP-002]: invalid filesystem scope '<scope>': scope must be relative to the workdir
error[E-CAP-002]: invalid filesystem scope '<scope>': scope cannot escape the workdir via '..'
```

The same two rules apply wherever a scope is declared: the capsule-wide
`capabilities.filesystem.scope`, a per-hook grant, and a per-tool or per-driver narrowing. Like
`E-CAP-001`, the check runs before any registry pull, artifact compile or workdir creation.
`scope: "."` is the explicit "whole workdir" grant. `mur doctor` prints the same error for a
per-artifact scope, under `<unresolved>` in its `Filesystem preopens` block, and exits `1`. See
[Filesystem scope](manifest.md#filesystem-scope).

### E-CAP-003 — declared floor not achievable on this host { #e-cap-003 }

If the achieved class is weaker than the effective declared floor, `mur run` refuses to launch
before any registry pull, artifact compile, or workdir creation. The message names both classes
and the reason. The hint is chosen by the cause:

| Cause | Hint |
|---|---|
| The host lacks the mechanism | `lower the declared floor to '<achieved>' (capabilities.containment in murmur.yaml, containment in .murmur/config.yaml, or --containment), or run on a host that provides '<declared>'` |
| [`capabilities.filesystem.workdir_exec: true`](containment.md#field-workdir-exec) | `set capabilities.filesystem.workdir_exec to false, or lower the declared floor to 'advisory' (…the same three places)` |
| The runtime or records directory lies inside the workdir | `run with a --workdir that does not contain ~/.murmur, or lower the declared floor to 'advisory' (…the same three places)` |
| A declared [provider tool](containment.md#provider-tools) needs `sealed` and the effective floor is below it | ``set `capabilities.containment: sealed` in murmur.yaml (or pass `--containment sealed`); this host can back '<class>'`` and, when that class is below `sealed`, `so the capsule also needs a host that provides 'sealed'` |

```text
error[E-CAP-003]: declared containment class 'scoped' is not achievable on this host (achieved: 'advisory'): scoped requires Landlock filesystem mediation (Linux 5.13+ with a usable Landlock ABI); this host provides no kernel filesystem mediation, so paths outside the workdir are constrained by convention only
  hint: lower the declared floor to 'advisory' (capabilities.containment in murmur.yaml, containment in .murmur/config.yaml, or --containment), or run on a host that provides 'scoped'
```

For `sealed` the reason names the *specific* missing piece and the command that fixes it, because
"no composed root here" has several completely different causes. Whether `sealed` is refused is
decided by the [namespace probe](containment.md#telling-host-conditions-apart) building the
composed root inside the capsule's network namespace, never by the AppArmor setting. When a probe
attempt failed, the reason has three parts: the class sentence below, the call the probe saw fail,
and the readings line `E-CAP-005` ends with:

```text
error[E-CAP-003]: declared containment class 'sealed' is not achievable on this host (achieved: 'scoped'): <class sentence and remedy> The probe's <call> failed with <ERRNO> (<description>). Host readings: kernel.apparmor_restrict_unprivileged_userns=<0|1>; AppArmor profile confining mur: <profile>.
```

When the capsule declares a [provider tool](containment.md#provider-tools), a `sealed` refusal
names each such tool on its own line under the message, before the hint:

```text
error[E-CAP-003]: declared containment class 'sealed' is not achievable on this host (achieved: 'scoped'): <reason>
  required by: tool 'computer' (provider_tool: computer)
  hint: lower the declared floor to 'scoped' (capabilities.containment in murmur.yaml, containment in .murmur/config.yaml, or --containment), or run on a host that provides 'sealed'
```

A probe that could not run reads `The probe could not run: <the runtime's message>.` in place of
the failed call. A non-Linux host and a host without Landlock fail no attempt, and their reason is
the class sentence alone. The runtime never falls back to a weaker class, whichever one it reports:

| Reason reported | What to do |
|---|---|
| This platform has no mount namespace and never will | Nothing — macOS and every other non-Linux host stay at `advisory` permanently |
| AppArmor's unprivileged-userns restriction is active while the `mur-sealed` profile is not confining this binary. Reported only when the network namespace was refused at `unshare` or `writing uid_map/gid_map` with `EPERM` or `EACCES`, the setting reads `1` and `mur` is unconfined | Run the command the reason names for its case — no profile loaded, binary path not profiled, or loaded and not attached — the same command [`E-CAP-005`](#e-cap-005-profile-cases) names. Where the loaded profiles cannot be read, the reason gives the install command and `sudo scripts/install-dev-apparmor.sh` for a checkout build. Last resort, only where a profile genuinely cannot be loaded: `sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0`, which removes unprivileged-userns hardening from every program on the machine and reports [`W-SEC-013`](#w-sec-013) |
| A user namespace was refused — the usual answer inside a container, whose runtime's seccomp profile refuses `unshare(CLONE_NEWUSER)`, and `setns`, `mount`, `umount2` and `pivot_root` after it | Run the container with a seccomp profile that permits those calls, with `CLONE_NEWPID` among `unshare`'s flags and a PID namespace among `setns`'s (Docker `--security-opt seccomp=<file>`, Kubernetes `seccompProfile: Localhost`), or create the namespaces outside the container and run `mur` inside them. Adding capabilities does not lift a seccomp refusal |
| The namespace was created but its identity `uid_map`/`gid_map` could not be written, so the process cannot own it | Check that `/proc/sys/user/max_user_namespaces` is non-zero, that no LSM policy blocks `uid_map` writes for this binary, and that `mur` is not already running inside an unmapped user namespace |
| The namespace was created but `mount(2)` inside it was refused — a confinement that permits `userns_create` and then withholds `CAP_SYS_ADMIN`, or a container runtime's seccomp profile | Load the shipped profile with `sudo apparmor_parser -r /etc/apparmor.d/mur-sealed`; inside a container, whose seccomp profile refuses `mount`, `umount2` and `pivot_root` whatever capabilities it holds, run it with a profile that permits them (Docker `--security-opt seccomp=<file>`, Kubernetes `seccompProfile: Localhost`), or establish the mount namespace outside it |
| The namespace was created and mounted inside, but `pivot_root(2)` was refused | On an AppArmor host, check the loaded profile carries a `pivot_root,` rule and reload it; inside a container, whose seccomp profile refuses `pivot_root` whatever capabilities it holds, run it with a profile that permits `pivot_root` (Docker `--security-opt seccomp=<file>`, Kubernetes `seccompProfile: Localhost`), or establish the mount namespace outside the container |
| `sealed` is built inside the capsule's network namespace, and this host could not create or enter it | Fix the network namespace first: [`E-CAP-005`](#e-cap-005) names the step that failed and its remedy |
| The probe could not run, so whether this host can back `sealed` is unknown; refused rather than assumed | Re-run once the process or descriptor limit or memory is relieved, or allow the probe's syscalls |
| The kernel provides no unprivileged user namespaces at all (`CONFIG_USER_NS=n`, or `user.max_user_namespaces=0`) | `sudo sysctl -w user.max_user_namespaces=10000` if the sysctl is merely zeroed, otherwise run on a kernel built with `CONFIG_USER_NS=y` |
| No usable Landlock ABI, which `sealed` keeps inside the composed root as defence in depth | Run on Linux 5.13+ — a host that cannot back `scoped` cannot back `sealed` either |

**One case names the manifest rather than the host**, because no host can satisfy it:
[`capabilities.filesystem.workdir_exec: true`](containment.md#field-workdir-exec) declared
alongside `capabilities.containment: scoped` (or `sealed`). An executable workdir keeps the
Landlock `Execute` right on the work folder, so a binary the capsule compiles, downloads or
renames inside it runs regardless of `capabilities.shell.allow` — the allowlist stops being an
enforceable property of the capsule, and the achieved class is capped at `advisory` on every host.
Remove `workdir_exec`, or lower the declared floor to `advisory`.

**A second case names the workdir:** `~/.murmur/sessions`, where the session's
[runtime directory](workdir.md#runtime-directory) is created, or the session's
[records directory](workdir.md#records-directory), lying inside the workdir the capsule's commands
write — `HOME` and `--workdir` the same directory, for one. The commands could then change the
task, `MURMUR.md`, a submitted plan, an installed tool or the session's trace, and the achieved
class is capped at `advisory`. The reason names the directory and the workdir:

```text
error[E-CAP-003]: declared containment class 'scoped' is not achievable on this host (achieved: 'advisory'): the runtime directory /home/dev/.murmur/sessions and the records directory /home/dev/.murmur/records/home/dev/<session-id> lie inside the workdir /home/dev, so this capsule's commands can change the files the runtime owns — task.md, MURMUR.md, plans and installed tools — and the records it keeps about the session — its trace, logs, eval scores and delegation outcome, and no host can back a class above advisory for it; run with a --workdir that does not contain ~/.murmur
  hint: run with a --workdir that does not contain ~/.murmur, or lower the declared floor to 'advisory' (capabilities.containment in murmur.yaml, containment in .murmur/config.yaml, or --containment)
```

Run with a `--workdir` that does not contain `~/.murmur`. Below a `scoped` floor the launch runs
and prints [`W-SEC-033`](#w-sec-033) instead.

A `sealed` host that clears the probe at launch and *then* fails to build the composed root for a
particular subprocess is a different event and gets its own code, `E-RUN-014`. Two causes reach it,
and the message names the failing step and its errno:

- A [`capabilities.shell.staged_runtime`](containment.md#field-staged-runtime) grant whose
  `source_path` does not exist on this host. Each grant is planned as a *required* bind ahead of
  `pivot_root`, so the `mount(2)` fails with `ENOENT` and the session aborts. Fix the path, or drop
  the grant.
- Something moved underneath the runtime mid-session — an AppArmor profile reloaded, a container
  policy changed. Re-probe with `mur run --explain-scope`.

Neither means the declared floor was wrong; `E-CAP-003` covers that.

**A provider tool below `sealed` names the manifest.** A capsule declaring a tool whose artifact
carries a [`provider_tool:` block](manifest.md#provider-tool) needs the `sealed` floor whatever the
host can back. It is decided against the effective declared floor, after the artifacts are read
and before the session directory exists or any driver is called; the floor is never raised for it:

```text
error[E-CAP-003]: tool 'computer' (provider_tool: computer) declares a provider tool, which runs only under the 'sealed' containment floor, and the effective containment floor is 'scoped'
  hint: set `capabilities.containment: sealed` in murmur.yaml (or pass `--containment sealed`); this host can back 'sealed' — see https://docs.murmur.nexus/reference/containment/#provider-tools
```

Every such tool is named. Set the floor to `sealed`, or remove the tool from `artifacts:`.

### E-IO-004 — `HOME` cannot hold `~/.murmur` { #e-io-004 }

Every launch keeps its [runtime directory](workdir.md#runtime-directory) and its
[records directory](workdir.md#records-directory) under `~/.murmur`. A `HOME` that cannot hold it is
refused, and nothing is written anywhere:

| Cause | Message |
|---|---|
| `HOME` is unset | `HOME is not set, so there is no ~/.murmur to hold this session's runtime and records directories` |
| `HOME` is a relative path | `HOME is '<value>', which is not an absolute path, so there is no ~/.murmur to hold this session's runtime and records directories` |
| `~/.murmur`, `~/.murmur/sessions` or `~/.murmur/records` is not a directory this user can write, or `~/.murmur` is absent and `HOME` cannot be written | `~/.murmur (<path>) cannot hold this session's runtime and records directories: <reason>` |

```text
error[E-IO-004]: HOME is not set, so there is no ~/.murmur to hold this session's runtime and records directories
  hint: set HOME to the absolute path of a directory you own, in which ~/.murmur exists or can be created as a 0700 directory
```

| Raised by | When |
|---|---|
| `mur run` | Before any artifact store, lockfile or registry is read; also under `--explain-scope` |
| `mur eval run` | When a case is staged |
| `mur trace show`, `steps`, `diff`, `report`, `list`, `rm`, `mur eval show`, `diff`, `mur run --resume` | When the address needs a records group, which `list` and `rm` always do; the path form needs none |
| `mur doctor` | In place of the runtime and records directory paths, counted as a failed check |

### E-IO-005 — not something `mur build-cache add` imports { #e-io-005 }

[`mur build-cache add`](cli.md#mur-build-cache) refuses before writing anything:

| Cause | Message |
|---|---|
| `--lockfile` names a directory or another non-regular file | `mur build-cache add: the lockfile <path> is not a regular file` |
| The target folder holds neither `CACHEDIR.TAG` nor `.rustc_info.json` | `mur build-cache add: <path> is not a Cargo target folder: it holds neither CACHEDIR.TAG nor .rustc_info.json, one of which Cargo writes into every target folder it uses` |
| The target folder is not a directory | `mur build-cache add: <path> is not a Cargo target folder: it is not a directory` |
| The target folder lies inside `~/.murmur` | `mur build-cache add: <path> is inside <murmur home>, where every session's records and home folder live, so it is never imported` |
| The target folder holds more bytes than the work folder limit | `mur build-cache add: <path> holds <n> bytes, more than the <max> bytes a capsule's work folder may hold (capabilities.resources.workdir_max_bytes), so no session could be seeded with it; pass --manifest <the capsule's murmur.yaml> or --workdir-max-bytes <BYTES> with the value your capsules declare; limit used: <limit>` |

The `<limit>` names the limit and its source, worded as on the [`limit:` line](cli.md#build-cache-output): `--workdir-max-bytes`, the `--manifest` that declared it, or the default `10737418240` with why it applied.

**What to do:** point `add` at the `Cargo.lock` of the project and at the target folder a host build of it wrote (`--target-dir`, or the project's `target/`). For a folder that is too large, pass the capsule's `murmur.yaml` as `--manifest`, so its [`capabilities.resources.workdir_max_bytes`](resource-limits.md) is the limit; or pass that value as `--workdir-max-bytes`; or build fewer targets into it.

### E-RUN-006 — a harness binary was not found { #e-run-006 }

A `transport: process` capsule names an executable that is not installed on this host. `mur run`
refuses at staging, before the session directory exists.

```text
error[E-RUN-006]: harness binary 'my-cli', named by the process driver's describe(), was not found on this host
  hint: install the harness this capsule's process driver drives, or point inference.command at the executable to run
```

The name comes from one of two places, and the message says which:

| Named by | Resolved as |
|---|---|
| `inference.command` | A value containing `/` is used as a path and must be an executable file; a bare name is looked up on `PATH` |
| The process driver's `describe()` | Looked up on `PATH` |

The same code covers a `transport: http` inference driver artifact that is not installed in the
local artifact store.

[`mur doctor`](cli.md#doctor-process-harness) reports it for a process capsule, as an error in its
`Process harness` block.

### E-RUN-064 — the process harness is not logged in { #e-run-064 }

`mur doctor` ran a `transport: process` capsule's harness with its process driver's
[`login-check`](wit-interfaces.md#process-login) command, and the driver read the answer as logged
out for this user. The first turn of `mur run` would fail on authentication with
[`E-RUN-033`](#e-run-033).

```text
  ✗  error[E-RUN-064]: claude-code is not logged in for this user: not logged in; run claude auth login
```

The reason after the colon is the process driver's, cut to one line of at most 200 characters.
What the harness printed is never shown.

**What to do:** log the harness in as the user who runs `mur`, on this host, the way the driver's
reason says. `mur run` checks nothing at launch: the code comes only from `mur doctor`, in its
[`Process harness`](cli.md#doctor-process-harness) block.

### E-RUN-065 — a guest worker was lost { #e-run-065 }

A [guest worker](../concepts/guest-workers.md) died while it ran a call, or stopped answering well
past the call's `capabilities.limits.deadline_seconds` and was killed. The task in flight fails and
the session ends.

```text
error[E-RUN-065]: the tools guest worker (pid 48211) was lost while running tool 'stall-tool': it was killed by signal 9 (SIGKILL); the task failed and the session ended
```

The message names the worker kind, its pid, the call it was running and how it ended: `exited
with status N`, `was killed by signal N (NAME)`, `closed its connection` or `stopped answering and
was killed`. When the kernel counted a limit reached in the session's
[guest-worker cgroup](resource-limits.md#cgroup-placement), the message adds which one, after how
the worker ended:

| Counter in the guest-worker cgroup | Added |
|---|---|
| `memory.events` `oom_kill` above 0 | `; the guest-worker cgroup reached capabilities.resources.cgroup_memory_bytes (<N> bytes)` |
| `pids.events` `max` above 0 | `; the guest-worker cgroup reached capabilities.resources.cgroup_pids_max (<N>)` |

```text
error[E-RUN-065]: the driver guest worker (pid 48230) was lost while running capsule 'balloon': it was killed by signal 9 (SIGKILL); the guest-worker cgroup reached capabilities.resources.cgroup_memory_bytes (268435456 bytes); the task failed and the session ended
```

The trace records `task_failed` with cause `runtime_error` and this message as its
reason, then `task_end` with `exit_status: failed`, then `session_end`, and `mur` exits non-zero.
A script capsule, which runs no task, records `session_end` with `exit_status: failed`. The worker
is not restarted.

**What to do:** when the worker `stopped answering and was killed`, `mur` ended it: its call ran
far past `capabilities.limits.deadline_seconds` without answering. When the message names a
`capabilities.resources` field, the workers outgrew it: raise that field, or have the capsule
use less. Otherwise look for what ended
the process: an out-of-memory kill in the system log, a signal sent from outside, or a WASM
artifact that crashed the worker. Run the capsule again.

### E-RUN-066 — a guest worker could not be started { #e-run-066 }

`mur` starts each [guest worker](../concepts/guest-workers.md) by running its own binary again.
The worker did not start, refused to start, or its first answer named a protocol version this
`mur` does not speak. The launch is refused before the session directory is created.

```text
error[E-RUN-066]: the driver guest worker could not be started: it refused to start: its environment holds variables mur did not set: LC_ALL
```

The message names the worker kind and the reason, and the limit reached in the
[guest-worker cgroup](resource-limits.md#cgroup-placement) with the same suffix as
[`E-RUN-065`](#e-run-065) when the kernel counted one. A worker that refuses its environment
names the variables it found, never their values, at most eight and then how many more.

**What to do:** act on the reason the message gives.

| Reason | Meaning | What to do |
|---|---|---|
| `its environment holds variables mur did not set: …` | `mur` starts each worker with an empty environment. Something in the worker's process set the named variables before `mur`'s own code ran, such as a library the binary links. | Report it with the named variables. |
| Any other reason, such as `it speaks guest-worker protocol …` | The worker could not be run, or answered as another version of `mur`: the `mur` binary was damaged, or replaced by another version while the launch started. | Check that the `mur` binary is intact, reinstall it if it is not, and launch again. |

### E-RUN-067 — a trust notice the capsule still needs { #e-run-067 }

The manifest's [`context.capsule_block.omit`](manifest.md#context-capsule-block) lists
`murmur_md_notice` or `untrusted_content_notice`, and the capsule has at least one input through
which content the operator did not write can reach the model. Those notices tell the model that
such content is data, so they stay while any such input exists. The launch is refused at staging,
before the session starts and before any trace is written.

```text
error[E-RUN-067]: context.capsule_block.omit names untrusted_content_notice, which this capsule still needs: capabilities.network.allow is not empty; lifecycle.task_acceptance is single, so the door accepts a task from another caller
  hint: take the notice out of context.capsule_block.omit, or remove the inputs named so no untrusted content can reach the model — see https://docs.murmur.nexus/reference/diagnostics/#e-run-067
```

The message names every omitted notice and every input that keeps it needed, each by the manifest
key or flag that opens it. The full list of inputs is under
[The `[Capsule]` block](manifest.md#context-capsule-block).

**What to do:** take the notice out of `context.capsule_block.omit`, or remove every input the
message names. Omitting only descriptive parts is never refused.

### E-RUN-068 — the driver does not serve the model { #e-run-068 }

A driver whose own `murmur.yaml` lists models under [`models:`](manifest.md#driver-models)
refuses every model that table does not list, unless it declares
[`serves_only_listed_models: false`](manifest.md#driver-models). A `transport: http` capsule that names such a model is refused at launch,
before the session directory exists, before the door opens or a task is accepted, and before any
request leaves:

```text
error[E-RUN-068]: inference.model names model 'gpt-5', which driver murmur/driver-openai@1.0.0 does not serve; it serves only the models its murmur.yaml lists: gpt-5.6-luna, gpt-6-luna
  hint: set inference.model to one of the models the driver serves, or use a driver that serves 'gpt-5' — see https://docs.murmur.nexus/reference/diagnostics/#e-run-068
```

The message names the field, the model, the driver as `name@version`, and the models the driver
serves, sorted. Each field is checked against its own driver:

| Field | Checked against |
|---|---|
| `inference.model` | `inference.driver.artifact` |
| `inference.alternates[<index>].model` | That alternate's `driver.artifact` |
| `inference.compaction.model`, when set | `inference.driver.artifact`, which serves every compaction call |

The model id is matched by exact string equality. The check runs before the output cap is looked
up, so a choice refused here never draws [`W-RUN-009`](#w-run-009) or [`E-RUN-052`](#e-run-052),
whatever `inference.max_tokens` and `context.max_tokens` say. A driver that declares
`serves_only_listed_models: false`, or lists no models, never draws this code: `mur` treats a
model its table does not list as one with no declared limits.
[`mur doctor`](cli.md#mur-doctor) reports the same refusal with a `Fix:` line, and
[`mur deploy run`](cli.md#mur-deploy-run) of such a capsule is refused with this code before it
connects to the host; the message ends with `nothing was sent to <host>`.

**What to do:** set the field the message names to one of the models listed, or use a driver that
serves the model. A driver author whose driver serves models its table does not list, such as a
gateway, declares `serves_only_listed_models: false` in the driver's `murmur.yaml`.

### E-RUN-069 — a gateway has no usable credential to send { #e-run-069 }

A gateway whose `api_key` is `${NAME}` with an [`oauth.NAME`](config.md#oauth) entry carries an
access token refreshed from `~/.murmur/oauth/NAME.json`. When there is none it can carry, the
request is refused before anything is sent upstream. A gateway whose credential is
[optional](manifest.md#gateway-required) and was found nowhere at launch carries none either. The
code has three reasons:

| Reason | When | Message names |
|---|---|---|
| Not signed in | The [state file](config.md#oauth-state-file) is missing, a symlink, open to group or others, not a JSON object, without a `refresh_token`, or marked `needs_sign_in`; the token endpoint answered `invalid_grant`; or the `oauth/` directory is inside a capsule's working or records directory | The credential, the artifact, the reason, and `mur auth login NAME` or `mur auth import NAME` |
| Token endpoint failed | A refresh failed and no access token that has not expired is held | The credential, the artifact, the token endpoint's host, the reason, and how many seconds until the next attempt |
| Optional credential found nowhere | The entry writes `gateway.required: false`, and at launch no `control.secrets` name, `oauth.NAME`, non-empty `credentials.NAME` or non-empty environment variable held `NAME`. [`W-RUN-024`](#w-run-024) was printed at launch | The credential, the artifact, and the places looked |

```text
error[E-RUN-069]: OAuth credential GOOGLE_CALENDAR_TOKEN of artifact 'local/calendar' is not signed in (invalid_grant): run `mur auth login GOOGLE_CALENDAR_TOKEN`, or pipe a refresh token into `mur auth import GOOGLE_CALENDAR_TOKEN`; nothing was sent upstream
  hint: sign in again with `mur auth login GOOGLE_CALENDAR_TOKEN`, or pipe a refresh token into `mur auth import GOOGLE_CALENDAR_TOKEN`; `mur auth status GOOGLE_CALENDAR_TOKEN` shows the state — see https://docs.murmur.nexus/reference/diagnostics/#e-run-069
```

```text
error[E-RUN-069]: OAuth credential GOOGLE_CALENDAR_TOKEN of artifact 'local/calendar' has no valid access token: its refresh at oauth2.googleapis.com failed (http_status), and the next attempt is allowed in 5 s; nothing was sent upstream
  hint: check that oauth2.googleapis.com answers and that oauth.GOOGLE_CALENDAR_TOKEN in ~/.murmur/config.yaml names the right token_url, client_id and client_secret; a running capsule retries after the backoff, or at once when ~/.murmur/oauth/GOOGLE_CALENDAR_TOKEN.json changes — see https://docs.murmur.nexus/reference/diagnostics/#e-run-069
```

```text
E-RUN-069: gateway credential GOOGLE_CALENDAR_TOKEN of artifact 'local/calendar' is optional (gateway.required: false) and was found at launch nowhere it was looked for (oauth.GOOGLE_CALENDAR_TOKEN and credentials.GOOGLE_CALENDAR_TOKEN in /home/dev/.murmur/config.yaml, and the environment variable GOOGLE_CALENDAR_TOKEN), so nothing was sent upstream; store the key and relaunch the capsule to use it — see https://docs.murmur.nexus/reference/diagnostics/#e-run-069
```

Sign in with `mur auth login NAME`, or pipe a refresh token into `mur auth import NAME`.
`mur auth status NAME` shows the state file's state. See [`mur auth`](cli.md#mur-auth). An optional
credential found nowhere is read only at launch: store it with
`mur config set -g credentials.NAME <key>` or export `NAME`, then relaunch the capsule.

| Artifact | What happens |
|---|---|
| A tool or hook | Its request fails with the message, starting `E-RUN-069:`. The capsule keeps running. A tool call's [`artifact`](streaming-protocol.md#credential-refusal) frame carries `code` `E-RUN-069` and the credential's name |
| The configured driver, in the agent loop or a hook's `run-inference` | `mur run` prints the error and hint above. The message, without the code, goes to `out/result.txt` and to a [`task_failed`](observability-schemas.md#task-failed) line with `cause: "credential_rejected"`, and the task fails, as for [`E-RUN-027`](#e-run-027) |

The trace records an OAuth refusal as a `needs_sign_in` or `refresh_failed`
[`gateway_credential`](observability-schemas.md#gateway-credential) or
[`inference_credential`](observability-schemas.md#inference-credential) event. An optional
credential found nowhere writes neither; its refused request is a `failed`
[`network_request`](observability-schemas.md#session-trace-tracejsonl) line.

### E-RUN-070 — the driver does not take the effort or thinking value { #e-run-070 }

A driver declares the [`effort` and `thinking`](manifest.md#inference-effort-thinking) values it
takes for each model in its own `murmur.yaml` — see
[Declaring effort and thinking](manifest.md#driver-inference-settings). A capsule that sets a value
its serving driver does not declare for the model, or any value where the driver declares none, is
refused at launch, before the session directory exists and before any request leaves or any harness
is spawned. Under `transport: process` the serving driver is the process driver.

```text
error[E-RUN-070]: inference.effort is 'max', which driver murmur/driver-openai@1.0.0 does not take for model 'gpt-5.6'; it takes: low, high
  hint: set inference.effort to one of the values the driver takes, or remove it to use the provider's default — see https://docs.murmur.nexus/reference/diagnostics/#e-run-070
```

The message names the field, the value, the model, the driver as `name@version`, and the values the
driver takes, in its order, or `it declares no <effort|thinking> values for that model`. Each field
is checked against its own driver:

| Field | Checked against |
|---|---|
| `inference.effort`, `inference.thinking` | `inference.driver.artifact`, for `inference.model` |
| `inference.alternates[<index>].effort`, `.thinking` | That alternate's `driver.artifact`, for its `model` |
| `inference.compaction.effort`, `.thinking`, when written | `inference.driver.artifact`, for `inference.compaction.model`, else `inference.model` |

A `transport: process` capsule with no `inference.model` leaves the model to its harness: only the
process driver's `inference_settings` applies, and the message names `the harness's default model`
in place of `model '<id>'`.

The first failure is reported, in the order of the table. [`mur doctor`](cli.md#mur-doctor) reports
the same refusal with a `Fix:` line, under `Model limits:` for `transport: http` and under
`Process harness` for `transport: process`.

**What to do:** set the field to one of the values listed, or remove it to use the provider's
default. A driver author declares the values the driver takes under `models.<id>.effort`,
`models.<id>.thinking` or `inference_settings:`.

### E-RUN-071 — a controller has not injected the credential { #e-run-071 }

A gateway whose `api_key` is `${NAME}` with `NAME` in [`control.secrets`](control-surface.md#secrets)
carries only a value a controller has injected. A keyed request made while none is held is refused
before anything is sent upstream.

| Where it shows | What it says |
|---|---|
| The tool's request | Fails with a message naming the credential and the artifact and saying it has not been injected. The capsule keeps running |
| The call's [`artifact`](streaming-protocol.md#credential-refusal) frame | `code` `E-RUN-071`, `credential` `NAME` |
| The trace | A [`gateway_credential`](observability-schemas.md#gateway-credential) event with `change: "unreadable"`, `reason: "not_injected"`, once per period with no value |

Inject the value with `mur control secret NAME`; the gateway uses it on its next request. See the
[control surface](control-surface.md#secrets).

### E-RUN-072 — the upstream rejected a tool's credential { #e-run-072 }

A tool's gateway upstream answered a keyed request with `401`, and re-reading the credential did
not cure it: the value was unchanged, or the one resend with a new value was rejected too.

| Where it shows | What it says |
|---|---|
| The tool's request | Receives the `401` response itself. The capsule keeps running |
| The call's [`artifact`](streaming-protocol.md#credential-refusal) frame | `code` `E-RUN-072`, and `credential` the credential's name, `null` for a key written literally as `gateway.api_key` |
| The trace | A [`gateway_credential`](observability-schemas.md#gateway-credential) event with `change: "rejected"`, `status: 401` and `retried` |

Replace the key where it comes from:

| Source | What to do |
|---|---|
| `credentials.<NAME>` in the global config | `mur config set -g credentials.<NAME> <key>`; running capsules use it on their next call |
| A `control.secrets` name | Inject a valid value with `mur control secret NAME`; the gateway uses it on its next request |
| An `oauth.<NAME>` entry | Sign in again with `mur auth login NAME`, or pipe a refresh token into `mur auth import NAME` |
| The environment, or a literal `gateway.api_key` | Restart the capsule with a valid key, or store it as `credentials.<NAME>` |

### E-RUN-073 — `--parent-pid` names no process that can be watched { #e-run-073 }

[`mur run --parent-pid <PID>`](cli.md#mur-run-parent-pid) ties the session to a process by its pid
and start time, read when `mur run` starts. The launch is refused, with exit code `1`, before
anything is staged — no session folder, no records directory, no running-capsule record — when
that process cannot be watched:

| Reason in the message | Cause |
|---|---|
| `no process holds pid <PID>` | The process has already ended, or the pid was mistyped. A zombie, ended but not yet reaped by its parent, reads the same |
| `pid <PID>'s start time could not be read` | The process exists, but its start time cannot be read (`/proc/<pid>/stat` on Linux, `proc_pidinfo` on macOS) |

```text
error[E-RUN-073]: --parent-pid 48213 cannot be watched: no process holds pid 48213; a capsule that cannot see that process end would outlive it, so the launch is refused
  hint: pass the pid of a running process, normally the app that launches mur run, or drop --parent-pid (https://docs.murmur.nexus/reference/diagnostics/#e-run-073)
```

Pass the pid of a process that is running when `mur run` starts, normally the app that launches it.

### E-RUN-074 — `dispatch-task` needs a queue that sleeps { #e-run-074 }

A [`dispatch-task`](roost-api.md#dispatch-task) delegation's outcome arrives as a new task after
the task that dispatched it has ended, and only `lifecycle.task_acceptance: queue` with
`lifecycle.after_task: sleep` takes one. A capsule declaring
[`capabilities.spawn.dispatch: true`](manifest.md#field-capabilities) on any other pair — from
`murmur.yaml`, or after a [`--lifecycle-task-acceptance` or `--lifecycle-after-task`](cli.md#mur-run)
flag — is refused at staging, before any model request. The message names the pair the launch
would have run:

```text
error[E-RUN-074]: capabilities.spawn.dispatch is true, but this launch runs lifecycle.task_acceptance: queue with lifecycle.after_task: exit; a dispatched sub-capsule's outcome arrives as a new task after the task that dispatched it has ended, which only lifecycle.task_acceptance: queue with lifecycle.after_task: sleep can take
  hint: set lifecycle.task_acceptance: queue and lifecycle.after_task: sleep in murmur.yaml and launch without a --lifecycle-* flag that changes them, or remove capabilities.spawn.dispatch — see https://docs.murmur.nexus/reference/diagnostics/#e-run-074
```

Set `lifecycle.task_acceptance: queue` and `lifecycle.after_task: sleep` and launch without a flag
that changes them, or remove `capabilities.spawn.dispatch`.

### E-RUN-075 — a formation member runs one task at a time { #e-run-075 }

A formation member's [`call-member`](runtime-provided-tools.md#call-member) calls are scoped to one
task at a time, so a member whose launch lifecycle runs more than one task at once —
[`lifecycle.max_running`](manifest.md#lifecycle-max-running) above `1` under
`task_acceptance: queue` with `after_task: sleep` — is refused at staging, before any registry pull
or model request:

```text
error[E-RUN-075]: this formation member declares lifecycle.max_running: 2, and a formation member runs one task at a time
  hint: remove lifecycle.max_running from the member's murmur.yaml, or set it to 1 — see https://docs.murmur.nexus/reference/diagnostics/#e-run-075
```

Remove `lifecycle.max_running` from the member's `murmur.yaml`, or set it to `1`.

### E-RUN-015 — `--resume` and `--context` together { #e-run-015 }

[`mur run --resume <session>`](cli.md#mur-run) resolves a session address to the context id that
session ran under, and then runs exactly as `--context <id>` would. The two name the same thing two
ways, so passing both is refused rather than resolved by precedence:

```text
error[E-RUN-015]: --resume and --context name the same thing two ways
  hint: --resume <session> resolves that session's context id for you; --context <id> names one directly. Pass whichever you have, not both — see https://docs.murmur.nexus/reference/cli/
```

Refused before the session address is resolved and before anything is staged, so no session
directory appears.

### E-RUN-016 — the resumed session ran no task { #e-run-016 }

`--resume` reads the context id off the named session's `trace.jsonl`, from the first
[`task_start`](observability-schemas.md#session-trace-tracejsonl) line. A session that never
reached a task carries none, and there is no conversation to continue:

```text
error[E-RUN-016]: cannot resume session ses_0193f2…: its trace.jsonl records no task_start carrying a context id
  hint: only a session that actually ran a task has a conversation to continue. Run `mur trace show <session>` to see what it did, and resume one that reached a task — see https://docs.murmur.nexus/reference/cli/
```

Run [`mur trace show <session>`](cli.md#mur-trace-show) to see what that session did.

### E-RUN-017 — the resumed context kept no record { #e-run-017 }

The context id `--resume` resolved has nothing on disk to continue. Resuming it would start a
fresh conversation while reporting success, so it is refused instead, naming the session, the
context and which of the reasons applies:

```text
error[E-RUN-017]: cannot resume session ses_0193f2…: context 'ctx_0193f2…' has no conversation record (no conversation record at /home/you/.murmur/conversations/shey/ctx_0193f2…/conversation.jsonl)
  hint: a session is resumable only if its capsule kept something to continue it with: a conversation record under transport: http, or a harness-session.json under transport: process. Either way context.record: off keeps neither, and a capsule that declares lifecycle.conversation: stateless keeps a record only with context.record: on or a hook granted capabilities.conversation.read. Run `mur trace show <session>` to see what that session did, and omit --resume to start a fresh conversation — see https://docs.murmur.nexus/reference/cli/
```

What "nothing to continue" means is the one thing the transport decides:

| Transport | What is looked for |
|---|---|
| `http` | The context's [`conversation.jsonl`](workdir.md#the-conversation-record) |
| `process` | The context's [`harness-session.json`](workdir.md#harness-session-map), which holds the session id the harness answers to |

Under `http`, a capsule that declares
[`lifecycle.conversation: stateless`](manifest.md#lifecycle-conversation) keeps a record to resume
only with `context.record: on` or a hook granted `capabilities.conversation.read`. Without either,
the reason names both keys:

```text
error[E-RUN-017]: cannot resume session ses_0193f2…: context 'ctx_0193f2…' has no conversation record (the capsule declares lifecycle.conversation: stateless, which keeps no conversation record unless context.record: on is declared; there is none at /home/you/.murmur/conversations/shey/ctx_0193f2…/conversation.jsonl)
```

The other reasons apply to both: [`context.record: off`](manifest.md#context-record), a capsule
with no `inference:` block, and a host whose home directory cannot be resolved. Refused at staging,
before this launch's session directory is created.

### E-RUN-018 — `--resume-mode compact` with no compaction hook { #e-run-018 }

`--resume-mode compact` runs the capsule's `on-compaction` hook over the loaded record and
continues from its summary. With nothing bound to that event there is nothing to produce the
summary, and quietly serving `full` instead would give the operator a mode they did not ask for:

```text
error[E-RUN-018]: --resume-mode compact needs a hook bound to on-compaction; this capsule declares none
  hint: declare a hook artifact whose binding is on-compaction (or all) with commit_policy: replace-context, or use --resume-mode full, which loads the record verbatim and needs no hook — see https://docs.murmur.nexus/reference/cli/
```

`--resume-mode full` is often the cheaper mode anyway: a verbatim reload can hit the provider's
prompt cache, while compaction changes the prefix from the first altered token, guarantees a cache
miss, and costs an extra inference call to produce the summary.

### E-RUN-019 — the session could not register with mur-roost { #e-run-019 }

A capsule whose manifest declares `capabilities.spawn.allow` is refereed by `mur-roost` every time
it asks to spawn something, and the daemon can only referee a session whose grants it holds. The
session announces itself at launch (see
[`POST /register`](roost-api.md#post-register)); a registration it cannot complete refuses the
launch rather than leaving a capsule that can delegate running outside the knowledge of the daemon
that bounds it:

```text
error[E-RUN-019]: failed to register this session with mur-roost at http://127.0.0.1:7700: failed to connect to 127.0.0.1:7700: Connection refused (os error 111); a capsule declaring capabilities.spawn.allow must be known to the daemon that referees its spawns, so the launch is refused rather than run unrefereed
  hint: start the daemon the capsule registers with — `mur-roost --port 7700 --registry-path <store>` — and set MURMUR_ROOST_URL to its base URL, or drop capabilities.spawn.allow from the manifest if this capsule spawns nothing
```

`MURMUR_ROOST_URL` unset or blank reports the same code with `MURMUR_ROOST_URL is not set` as the
reason. The message names the daemon and the reason, never a token.

`mur doctor` reports the same two states — `MURMUR_ROOST_URL` not set, and nothing answering at
the URL it names — as this error for a capsule declaring `capabilities.spawn.allow`, and exits `1`.
When `mur-roost` is not on `PATH`, the error also gives the install command. See
[Start the daemon](roost-api.md#start-the-daemon) for how to obtain `mur-roost` and start it.

A capsule that declares no spawn capability never reaches this — it opens no connection to the
daemon at all, and `mur run` succeeds with nothing listening.

### E-RUN-020 — the spawner handle or spawner lifeline could not be read { #e-run-020 }

A capsule launched as a delegated child is handed `MURMUR_SPAWNER`, which names where its outcome
is reported and under which delegation id (see
[The completion path](roost-api.md#the-completion-path)). A child that cannot read it can tell
nobody that it finished, so the launch is refused before a session is staged:

```text
error[E-RUN-020]: MURMUR_SPAWNER does not carry a readable spawner handle: it is not JSON: expected value at line 1 column 1; a delegated child must be able to tell its spawner that it finished, so the launch is refused rather than run unreportable
  hint: MURMUR_SPAWNER is injected by a parent capsule's runtime at launch; unset it to run this capsule directly
```

The reason names what about the value could not be read — that it is not JSON, that a field is
missing, or that `trust` is not a trust class — and never the value itself, which names another
capsule's address and session.

An unset or blank `MURMUR_SPAWNER` is not this error: it is the ordinary case of a capsule nobody
delegated, which reports to nobody and runs exactly as it would have.

The same code refuses a `MURMUR_SPAWNER_LIFELINE` that does not name this session's
[spawner lifeline](roost-api.md#spawner-lifeline), before any session directory exists. A child
that cannot hear its spawner would outlive it:

```text
error[E-RUN-020]: MURMUR_SPAWNER_LIFELINE does not carry this session's spawner lifeline: descriptor 9 is a regular file, and a lifeline is a pipe's read end; a delegated child that cannot hear its spawner would keep running after the session that delegated to it has ended, so the launch is refused
  hint: MURMUR_SPAWNER_LIFELINE is set by a parent capsule's runtime for each child it launches, beside MURMUR_SPAWNER, and is not for operators; unset it to run this capsule directly
```

| Reason | The value |
|---|---|
| `it is not a decimal descriptor number` | Holds anything but digits |
| `it is not a descriptor number this platform has` | Is too large to be a descriptor |
| `descriptor N is a standard stream, and a lifeline is 3 or above` | Is 0, 1 or 2 |
| `descriptor N is not open` | Names no open descriptor |
| `descriptor N is a character device` / `a regular file` / `a directory` / `a socket` / `not a pipe`, `and a lifeline is a pipe's read end` | Names something other than a pipe |
| `descriptor N is open for writing, and a child holds only a read end` | Names a pipe's write end |
| `this session was launched by a caller that does not own its process, and a lifeline ends the process` | Reached a launch embedded in another program rather than `mur run` |

A blank `MURMUR_SPAWNER_LIFELINE` is absent. The variable needs no `MURMUR_SPAWNER` and no
`MURMUR_FORMATION_ID` beside it.

### E-RUN-021 — retired { #e-run-021 }

Nothing raises this code and nothing reuses it.

### E-RUN-022 — the address names no running capsule { #e-run-022 }

[`mur watch`](cli.md#mur-watch) and [`mur cancel`](cli.md#mur-cancel) resolve a
[session address](cli.md#session-addresses) against the
[running-capsule records](cli.md#running-capsule-records) on this machine. This is the refusal when
none of them names a capsule that is still there.

```text
error[E-RUN-022]: ses_019f01a940ce7761854e768ecbe3d399 is not running: no process holds pid 48213
  hint: its record has been removed; start the capsule again to make the address resolve
```

The record naming a session whose process is gone is removed by the read that reported this, so a
second attempt reports that nothing is running rather than naming the same session twice:

```text
error[E-RUN-022]: no capsule is running on this machine
  hint: start a capsule with `mur run`; it is addressable for as long as it serves
```

The reason names which of the two local checks the record failed.

| Reason | Means |
|---|---|
| `no process holds pid N` | Nothing is running under that process id |
| `pid N is held by a process that started at another time` | The process id was handed out again to something unrelated |

The same code covers an address that is not a session address at all — a path, a `host:port`, or
fewer than four characters:

```text
error[E-RUN-022]: 'localhost:41235' is not a session address
  hint: name a running session with @1, a ses_ id, or a 4-character suffix of one
```

To reach a capsule by address rather than by name, pass `--url <host:port>`.

[`mur stop <formation-id>`](cli.md#mur-stop-formation) refuses with this code, and signals nothing,
when the formation id is malformed or names no running member:

```text
error[E-RUN-022]: no member of formation frm_019f01a93ff27c1e9a3b5d0c4e8f2a61 is running on this machine
  hint: `mur ps` lists the formations running here
```

| Message | Means |
|---|---|
| `'<arg>' is not a formation id: …` | The argument starts `frm_` and is not a whole formation id |
| `no member of formation <id> is running on this machine` | No record names that formation |
| `formation <id> is not running: N member record(s) named processes that are gone, and were removed` | Every record naming it was stale |

### E-RUN-023 — the capsule did not answer { #e-run-023 }

The address named a capsule whose process is alive, and the capsule's agent card did not come back:

```text
error[E-RUN-023]: ses_019f01a940ce7761854e768ecbe3d399 is running but its capsule did not answer at localhost:41235: failed to connect to localhost:41235: Connection refused (os error 111)
  hint: the process holding the door is alive — it may be suspended or the host overloaded; its record is kept
```

`E-RUN-022` removes the record; this one keeps it. The process is running, so the record still
names something real, and a capsule that was slow to answer must not lose the only handle anyone
has on it. Try again, or read what the session is doing with
[`mur trace show`](cli.md#mur-trace-show) in its workdir.

| Reason | Means |
|---|---|
| `failed to connect to …`, or a read timeout | The door did not answer in time — the process may be suspended, or the host too loaded to run it |
| `the capsule at … answers for session …` | Another session holds that address |
| `the agent card from … names no session` | The capsule was started by `mur` v0.4.0 or earlier, whose [agent card](agent-card.md#no-supported-interfaces) this version cannot read a session from. It stays unreachable until it ends; `mur stop` still ends it |
| `pid N's start time could not be read` | A process holds the process id and the host would not say when it started, so whether it is the capsule is unknown |

### E-RUN-024 — the session could not be ended { #e-run-024 }

| Raised by | When |
|---|---|
| [`mur stop`](cli.md#mur-stop) | The session or formation could not be ended |
| [`mur trace rm`](cli.md#mur-trace-rm) | The session to remove is still running |
| [`mur trace export`](cli.md#mur-trace-export) | The session to export is still running: `session <id> is still running (pid <pid>); nothing was exported` |

[`mur stop`](cli.md#mur-stop) could not end the process a [running-capsule
record](cli.md#running-capsule-records) names: a signal was refused, or the process is still there
afterwards.

```text
error[E-RUN-024]: ses_019f01a940ce7761854e768ecbe3d399 could not be ended: SIGTERM to pid 48213 was refused: Operation not permitted (os error 1)
  hint: the capsule is still running and its record is kept; the process may belong to another user
```

The message names which signal was refused and why.

| Reason | Means |
|---|---|
| `SIGTERM to pid N was refused: pid N's start time could not be read` | A process holds the process id and the host would not say when it started, so it could not be confirmed as the capsule and was not signalled |
| `SIGTERM to pid N was refused: …` with an OS error | The process is there and this user may not signal it — usually another user's capsule |
| `SIGKILL to pid N was refused: …` | The same two, at the escalation step |
| `pid N was still running 5 seconds after SIGKILL` | The kernel accepted the signal and the process has not gone, which an uninterruptible wait can cause |

The record is **not** removed. Unlike [`E-RUN-022`](#e-run-022), the capsule it names is still
running, so unlinking the record would remove the only handle anyone has on it. Every task the
session held was cancelled before the signalling started, so the capsule is idle even though it is
still there.

[`mur stop <formation-id>`](cli.md#mur-stop-formation) reports a formation it could not end with
the same code, as `formation <id> could not be ended: <reason>`:

| Reason | Means |
|---|---|
| `its members record N different launchers (pid A, pid B)` | The members disagree about which process launched them; nothing was signalled. End each member with `mur stop <session>` |
| `SIGTERM to its launcher, pid N, was refused: …` | The launcher could not be confirmed or may not be signalled by this user; nothing was signalled and every member is still running |
| `SIGKILL to its launcher, pid N, was refused: …` | The same, at the escalation step |
| `its launcher, pid N, was still running 5 seconds after SIGKILL` | The kernel accepted the signal and the launcher has not gone |
| `N of its members were still running 25 seconds later: <session>, …` | Those members' processes outlived the wait; their records are kept |

A member started by hand that could not be ended is reported as `error: …` in the
[report](cli.md#mur-stop-formation) and counted among the members still running.

[`mur trace rm`](cli.md#mur-trace-rm) refuses a session that a running-capsule record names while
its process is alive, or alive with a start time that could not be read, and removes nothing:

```text
error[E-RUN-024]: session ses_019f0193c7d871a5b2e30ff41a7c0ce1 is still running (pid 48213); nothing was removed
  hint: stop it with `mur stop ses_019f0193c7d871a5b2e30ff41a7c0ce1` first, then remove it
```

### E-RUN-025 — an artifact with a gateway declares no usable `upstream_auth:` block { #e-run-025 }

An artifact entry declares [`gateway:`](manifest.md#artifact-gateway), and the artifact's own
`murmur.yaml` does not say how its upstream takes the key. The runtime attaches the key to each of
the artifact's gateway requests itself, so without that declaration it cannot, and `mur run`
refuses at staging, before any component runs or any request is sent. The refusal applies whether
or not `gateway.api_key` is set, and to the inference driver, tools and hooks alike.

```text
error[E-RUN-025]: artifact 'murmur/driver-anthropic@{{ v.murmur_driver_anthropic }}' declares no usable upstream_auth: block
  hint: the runtime presents the key itself and needs the artifact to say how; update the artifact to a version whose murmur.yaml declares upstream_auth:, or remove gateway: from its entry
```

A block that is present and malformed adds the reason in parentheses:

| Reason names | Means |
|---|---|
| `field 'inference_auth' was renamed to 'upstream_auth'` | The artifact declares the block under its former name. Nothing under that name is read; update the artifact to a version that declares `upstream_auth:` |
| `'upstream_auth' has invalid type` | The block is not a mapping |
| `missing required field 'upstream_auth.header'` or `'upstream_auth.value'` | A child is absent |
| `'upstream_auth.header' has invalid type` or `'upstream_auth.value' has invalid type` | A child is not a string |
| `is not a valid HTTP header name` | `header` cannot be sent as a header |
| `cannot carry the key` | `header` names a header that routes or frames the request, or that upstreams commonly echo back, such as `Host` or `Origin` |
| `must contain {key} exactly once` | `value` has no `{key}`, or more than one |
| `contains characters an HTTP header value cannot hold` | `value` has a control character such as a newline |

The block's shape is in [`upstream_auth:` block](manifest.md#upstream-auth).

### E-RUN-026 — the spend ledger cannot be used { #e-run-026 }

[`spend.machine_tokens_per_day`](config.md#spend) is set, and the shared ledger the machine ceiling
is counted in cannot be used: `HOME` is unset, `~/.murmur/spend` cannot be created or held as a
`0700` directory, or today's file cannot be opened. `mur run` refuses a `transport: http` capsule
at staging, before the session directory exists and before any provider request.

```text
error[E-RUN-026]: spend ledger at /home/me/.murmur/spend is unavailable: failed to create the directory: File exists (os error 17)
  hint: spend.machine_tokens_per_day is set in config.yaml, and the machine spend ceiling cannot be kept without its ledger; make ~/.murmur/spend a directory this user can write, or remove spend.machine_tokens_per_day
```

### E-RUN-027 — the provider rejected the inference credential { #e-run-027 }

The provider answered a `transport: http` inference request with `401`, and re-reading the
credential did not cure it. When a request is rejected, the runtime re-reads
[`credentials.<NAME>`](config.md#credentials) at once. If the value there has changed, the request
is sent once more with it. The task ends with this error when the value is unchanged, or when that
single resend is rejected too. It replaces the driver's own error text. The same message, without
the code, is written to `out/result.txt` in the session's
[records directory](workdir.md#records-directory) and to a [`task_failed`](observability-schemas.md#task-failed)
line with `cause: "credential_rejected"`, and the task fails: `mur run` then also prints
[`E-RUN-040`](#e-run-040) carrying the same message, and exits `1`.

```text
error[E-RUN-027]: the provider rejected the inference credential credentials.ANTHROPIC_API_KEY in /home/me/.murmur/config.yaml (HTTP 401)
  hint: replace it with `mur config set -g credentials.ANTHROPIC_API_KEY <key>`; running capsules use it on their next call
```

What the message names depends on where the key came from:

| Source | Message names | Hint |
|---|---|---|
| `credentials.<NAME>` in the global config | The entry and the config file path | Replace the entry; running capsules use it on their next call |
| The environment variable `<NAME>` | The variable, and that it is read once at launch | Restart the capsule with a valid key, or store the key as `credentials.<NAME>` |
| A literal `gateway.api_key` on the driver's entry in `murmur.yaml` | The manifest literal, and that it is read once at launch | As for the environment |

When the single resend was also rejected, the message adds that the credential was re-read and its
new value was rejected too. The session trace records the rejection as an
[`inference_credential`](observability-schemas.md#inference-credential) event with
`change: "rejected"`. Any status other than `401`, including `403`, reaches the driver unchanged
and is reported as the driver reports it.

### E-RUN-028 — the running-capsule records could not be read { #e-run-028 }

[`mur ps`](cli.md#mur-ps), [`mur watch`](cli.md#mur-watch), [`mur cancel`](cli.md#mur-cancel),
[`mur stop`](cli.md#mur-stop), [`mur ps --json`](cli.md#mur-ps-json),
[`mur trace list`](cli.md#mur-trace-list) and [`mur trace rm`](cli.md#mur-trace-rm) read the
[running-capsule records](cli.md#running-capsule-records) under `~/.murmur/running/`, and that
directory could not be created, held at `0700`, or listed. `mur ps --json`, `mur trace list` and
`mur trace rm` only list it, and also report a `HOME` from which it cannot be located.
Which capsules are running is unknown, so nothing is listed, nothing is removed and nothing is
signalled.

```text
error[E-RUN-028]: the running-capsule records could not be read: /home/me/.murmur/running: failed to create the directory: File exists (os error 17)
  hint: nothing was listed and nothing was removed; check that ~/.murmur/running is a directory this user owns
```

The message ends with the path and the operating system's error.

| Error | Means |
|---|---|
| `File exists`, `Not a directory` | A file is where the directory belongs |
| `Permission denied` | The directory exists and this user may not list it |

### E-TRC-003 — a record changed since it was sealed { #e-trc-003 }

[`mur trace verify`](cli.md#mur-trace-verify) found a stream whose verdict is `changed`: a line no
longer hashes to what the [chain or the seal](observability-schemas.md#sealed-records) recorded, a
line lost its `prev_hash`, or the seal's head, line count or signature does not match. The message
names the stream and the first bad line:

```text
error[E-TRC-003]: the record of session ses_01a1… has changed: trace.jsonl line 3: line 3 changed, or line 4's prev_hash did: line 4 names a hash line 3 no longer has
```

Raised before [`E-TRC-004`](#e-trc-004) and [`E-TRC-005`](#e-trc-005) when several streams fail.
Compare the line against a copy of the record held elsewhere, or against the
`murmur.record.head` an [OTel collector](observability-schemas.md#otel-span-emission) received.

### E-TRC-004 — a record is not covered by a seal { #e-trc-004 }

A stream's chain is intact but no seal covers exactly the lines it holds:

| Cause | Message ends |
|---|---|
| The runtime was killed, or the host crashed, before the session ended | `the session ended without a seal; no seal; the chain is intact through line <n>` |
| Lines were cut off the end | `the seal covers <s> lines but the stream holds <n>: lines were cut off; …` |
| Lines were appended after the seal | `the seal covers lines 1-<s>; <k> line(s) were appended after it; …` |
| The session is still running | `…; the session is still running` |
| The record-seal key could not be used when the session ended | `no seal; …`, after a line on the run's stderr naming the key file and why |

```text
error[E-TRC-004]: the record of session ses_01a1… is not sealed: trace.jsonl: the session ended without a seal; no seal; the chain is intact through line 41
```

### E-TRC-005 — a record cannot be checked { #e-trc-005 }

| Cause | Message ends |
|---|---|
| The record was written before records were sealed | `written before records were sealed: line 1 carries no prev_hash` |
| No public key: `~/.murmur/keys/record-seal.pub` does not exist and `--public-key` was not given | `no public key is available to check the seal (sealed by key <id>)` |
| Another host's key sealed it | `sealed by key <id>, not by the key given (<id>)` |
| `--public-key` names a file that cannot be read or holds no 64-hex key | `--public-key cannot be used: <path>: <reason>` |

```text
error[E-TRC-005]: the record of session ses_01a1… cannot be verified: trace.jsonl: sealed by key 9c2e41d07a5b3f18, not by the key given (1508dc0fd94150e8)
```

Pass the sealing host's `record-seal.pub` with `--public-key`.

[`mur trace attach`](cli.md#mur-trace-attach) refuses a record that does not verify with the code
`mur trace verify` would exit with — `E-TRC-003`, `E-TRC-004`, `E-TRC-005`, or `E-TRC-001` for a
directory with no `trace.jsonl` — and the same finding, after `cannot attach to session <id>:`.
It writes nothing:

```text
error[E-TRC-003]: cannot attach to session ses_01a1…: trace.jsonl line 3: line 3 changed, or line 4's prev_hash did: line 4 names a hash line 3 no longer has
```

[`mur eval run`](cli.md#mur-eval-run) attaches each check result the same way. On any of these
codes, or on [`E-TRC-007`](#e-trc-007), it prints
`warning: check result not attached: error[<code>]: <message>`, records `<code>: <message>` as the
run's [`attachment_error`](observability-schemas.md#eval-run-record) and goes on; its exit status
does not change.

### E-TRC-006 — an attachment's input is refused { #e-trc-006 }

[`mur trace attach`](cli.md#mur-trace-attach) refused its input before verifying anything and
wrote nothing. The message names the flag:

| Cause | Message |
|---|---|
| `--evaluator ''` | `--evaluator is empty` |
| An evaluator holding a newline, tab or other control character | `--evaluator "<name>" holds a control character` |
| `--value ''`, or a `--value-file` with no bytes | `--value is empty`, `--value-file <file> is empty` |
| A `--value-file` that does not exist or cannot be read | `--value-file <file> cannot be read: <reason>` |
| A `--value-file` whose bytes are not UTF-8 | `--value-file <file> is not UTF-8: <reason>` |
| A value larger than 64 MiB | `--value is larger than 67108864 bytes` |
| An `--event` no line of `trace.jsonl` carries as its `event_id` | `--event <id> names no event of session <id>'s trace.jsonl` |

`--value-file -` reads standard input and names it `--value-file - (standard input)`. Copy event ids
from [`mur trace show`](cli.md#mur-trace-show) or from `trace.jsonl` itself. The `--event` check runs
after the record verifies, so a record that does not verify is refused with its own code first.

### E-TRC-007 — an attachment cannot be written { #e-trc-007 }

[`mur trace attach`](cli.md#mur-trace-attach) verified the record but could not write
`attachments/<attachment_id>.json` beneath the records directory. The message names the file and
the reason:

| Cause | Reason reads |
|---|---|
| This user may not write the records directory or its `attachments/` | `Permission denied` |
| `attachments` is a link | `refused to write attachments/<attachment_id>.json: attachments is a symbolic link …` |
| A file is where the `attachments` directory belongs | The path refused and why |
| The disk is full | `No space left on device` |

```text
error[E-TRC-007]: the attachment /home/me/.murmur/records/…/ses_01a1…/attachments/att_019a3c….json cannot be written: attachments: Permission denied (os error 13)
```

No partial file is left behind, and the record is unchanged.

### E-TRC-008 — a bundle cannot be exported { #e-trc-008 }

[`mur trace export`](cli.md#mur-trace-export) wrote no bundle. The records directory and the
conversation record are unchanged, and no partial bundle is left behind.

| Cause | Message |
|---|---|
| `--out` exists: a file, a directory, even an empty one, or a link | `<path> already exists; nothing was exported` |
| A stream, a seal, or an entry of `blobs/` or `attachments/` is a link | `<file> in <dir> is a symbolic link; nothing was exported` |
| One of those is a FIFO, a device or another non-regular file | `<file> in <dir> is not a regular file; nothing was exported` |
| The destination's directory does not exist or this user may not write it, or the disk is full | `the bundle <path> cannot be written: <reason>` |

```text
error[E-TRC-008]: /home/me/project/ses_01a1….bundle.zip already exists; nothing was exported
```

Choose another `--out`, or remove the old bundle.

### E-TRC-009 — not a usable bundle { #e-trc-009 }

[`mur trace verify --bundle`](cli.md#mur-trace-verify-bundle) could not read the path as a
[run bundle](run-bundle.md) and printed no report:

| Cause | Reason reads |
|---|---|
| The path does not exist | `it does not exist` |
| A zip entry's name holds a `..` component or is absolute | `zip entry '<name>' has an unsafe path: …` |
| A zip entry is a symbolic link or another non-regular file | `zip entry '<name>' is a symbolic link`, `… is not a regular file` |
| Two zip entries name one file | `zip holds two entries named <name>` |
| A zip entry is larger than the decompression limit | `zip entry '<name>' exceeds the <n>-byte decompression ceiling` |
| No `bundle.json` at the root | `it holds no bundle.json` |
| `bundle.json` is not JSON, or names another format | `bundle.json is not JSON: …`, `bundle.json has format "<x>", not murmur.bundle/1` |

```text
error[E-TRC-009]: /home/me/bundle.zip is not a usable bundle: zip entry '../escape.txt' has an unsafe path: contains a '..' component
```

A refused zip writes nothing outside its private extraction directory, which is removed. The
decompression limit is 500 MiB per entry, or `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES`.

### E-WIT-LEVEL-001 — an artifact does not fit the served WIT level { #e-wit-level-001 }

An artifact fits the [WIT level](wit-levels.md) this `mur` serves when every `murmur:*` interface
it names is at the version the level lists for its package. Two commands refuse one that does not:

| Command | Refuses |
|---|---|
| `mur install` | A version it resolves by name, before anything is fetched or written: `<scope>/<name>@<version>` and each version `murmur.yaml` pins when run with no argument, whether its payload would come from the project store, the global store or the scope's source. A payload fetched by its [download location](workdir.md#lock-download) is refused after the download, before it is stored |
| `mur run`, `mur eval`, `mur new` | A driver, at staging, before any driver runs |

`mur install ./<file>.mur.zip`, `mur install github:<owner>/<repo>@<tag>`, `mur publish` and
`mur deploy` install the bytes as given; a launch refuses a driver among them that does not fit. A
version left out of `mur install <scope>/<name>` is always the newest that fits.

A runtime pull — `manage.pull()` or the [`pull-artifact`](runtime-provided-tools.md#pull-artifact)
tool — refuses a version that does not fit before anything is written, as a tool error or a
`manage.pull` error opening `does-not-fit:`. Its hint names the newest version that fits in the
places the pull may use, or says none does:

```text
does-not-fit: [E-WIT-LEVEL-001] artifact 'murmur/tool-edit@2.0.0' does not fit WIT level 5, the level this mur serves: it imports murmur:tool-registry/invoke@9.9.9, and level 5 has murmur:tool-registry@0.2.0; murmur/tool-edit@1.0.0 is the newest version in the global store that fits level 5
```

| Situation | Hint |
|---|---|
| An allowed place holds a version that fits | `<scope>/<name>@<V> is the newest version in <the project store \| the global store \| github:<owner>/<repo>> that fits level <N>` |
| None does | `no version of <scope>/<name> in <places> fits level <N>` |

At staging:

| Driver | Refused when |
|---|---|
| Every `runtime: driver` artifact the manifest declares, except a `transport: process` inference driver | It imports any `murmur:text` interface, or a `murmur:stream` interface at another version |
| The `inference.driver` artifact of a `transport: process` capsule | It exports `murmur:driver/process` only at another version |

The message names the artifact, the served level, and one clause per interface that does not fit:

```text
error[E-WIT-LEVEL-001]: artifact 'ana/tool-x@2.0.0' does not fit WIT level 5, the level this mur serves: it names murmur:tool/run@9.9.9, and level 5 has murmur:tool@0.2.0
  hint: ana/tool-x@1.0.0 is the newest version in github:ana/artifacts's index that fits level 5; pin it in murmur.yaml and run `mur install`, or run `mur install ana/tool-x@1.0.0`
```

```text
error[E-WIT-LEVEL-001]: artifact 'ana/process-driver@1.0.0' does not fit WIT level 5, the level this mur serves: it exports murmur:driver/process@0.4.0, and level 5 has murmur:driver@0.5.0
```

A clause reads `it exports|imports <interface>, and level <N> has <package>@<version>`, or
`…, and level <N> has no version of <package>` for a package the level does not list. When
`mur install` refuses a version from the source's index rather than from a stored payload, the
clause reads `it names <interface>`: the index lists a version's interfaces without saying which
it exports and which it imports.

The hint names the newest version of the artifact in its scope's source index that fits the
served level. Finding it downloads no payload:

| Situation | Hint |
|---|---|
| The index lists a version that fits | `` <scope>/<name>@<V> is the newest version in <source>'s index that fits level <N>; pin it in murmur.yaml and run `mur install`, or run `mur install <scope>/<name>@<V>` `` |
| The index lists none that fits | `` no version of <scope>/<name> in <source>'s index fits level <N>; rebuild it against level <N>'s packages (`mur version` lists them) `` |
| The index could not be read | `` the index of <source> could not be read (<reason>), so no fitting version can be named; run `mur search <scope>/<name>` once it answers, or rebuild it against level <N>'s packages (`mur version` lists them) `` |
| No source serves the scope | `` no source serves the '<scope>' scope, so no index can name a version of <scope>/<name> that fits level <N>; add the repository it publishes from under registry.sources and run `mur search <scope>/<name>`, or rebuild it against level <N>'s packages (`mur version` lists them) `` |
| The artifact was installed from a file (`local/`) | `` local/<name> was installed from a file, so no source's index can name a version of it that fits level <N>; rebuild it against level <N>'s packages (`mur version` lists them), then run `mur install <file>` on the rebuilt file `` |

```text
  hint: ana/process-driver@1.1.0 is the newest version in github:ana/drivers's index that fits level 5; pin it in murmur.yaml and run `mur install`, or run `mur install ana/process-driver@1.1.0`
  hint: no version of ana/process-driver in github:ana/drivers's index fits level 5; rebuild it against level 5's packages (`mur version` lists them)
  hint: the index of github:ana/drivers could not be read (request failed: io: Connection refused), so no fitting version can be named; run `mur search ana/process-driver` once it answers, or rebuild it against level 5's packages (`mur version` lists them)
  hint: no source serves the 'ana' scope, so no index can name a version of ana/process-driver that fits level 5; add the repository it publishes from under registry.sources and run `mur search ana/process-driver`, or rebuild it against level 5's packages (`mur version` lists them)
  hint: local/process-driver was installed from a file, so no source's index can name a version of it that fits level 5; rebuild it against level 5's packages (`mur version` lists them), then run `mur install <file>` on the rebuilt file
```

`mur doctor` lists every installed artifact that does not fit, under its
[WIT level block](cli.md#doctor-interface-versions).

### E-RUN-029 — the driver does not speak the driver interface { #e-run-029 }

`mur run` refuses at staging, before any driver runs, when a driver names no interface it could
be served by at any level:

| Driver | Refused when | Hint |
|---|---|---|
| The `inference.driver` artifact of a `transport: process` capsule | It exports no version of `murmur:driver/process`, so it is not a process driver | `rebuild the driver against murmur:driver/process@0.5.0, or name a process driver` |
| Every `runtime: driver` artifact the manifest declares, except a `transport: process` inference driver | It imports a `murmur:stream` interface at the served package version under a name the package does not define, such as `murmur:stream/other@0.1.0` | `` rebuild <name> against murmur:stream/events@0.1.0, the stream interface this mur serves; pin a release built against it in murmur.yaml and run `mur install` `` |

```text
error[E-RUN-029]: artifact 'my-process-driver@1.0.0' is the transport: process driver but does not export murmur:driver/process@0.5.0; a process driver must be built against the process-driver world
  hint: rebuild the driver against murmur:driver/process@0.5.0, or name a process driver
```

A driver at another version of either interface is
[`E-WIT-LEVEL-001`](#e-wit-level-001), which is reported when a driver fails both checks.

### E-RUN-030 — the http driver is a process driver { #e-run-030 }

A `transport: http` manifest names an artifact under `inference.driver` that exports the process
driver interface. `mur run` refuses at staging, before the driver runs.

```text
error[E-RUN-030]: artifact 'my-process-driver@1.0.0' is the transport: http inference driver but exports murmur:driver/process@0.5.0, the process driver interface; name it under transport: process, or name an http driver
  hint: set inference.transport: process to use this driver, or name an http driver
```

### E-RUN-032 — the process driver could not be loaded { #e-run-032 }

A [process driver](manifest.md#process-driver) is loaded with no grants: no environment, no files,
no network and no Murmur host interface. `mur run` refuses at staging when the driver:

- imports anything but WASI,
- fails or runs out of time while describing itself, or
- names a required variable that is empty or contains `=`.

The message ends with the reason; for an import, it names the interface.

```text
error[E-RUN-032]: process driver 'my-process-driver@1.0.0' could not be loaded with no grants: component imports instance `murmur:stream/events@0.1.0`, but a matching implementation was not found in the linker
  hint: the driver must export murmur:driver/process@0.5.0 and import nothing but WASI
```

### E-RUN-033 — a harness turn failed { #e-run-033 }

A `transport: process` turn ended in failure. The kind names what went wrong, and the message is
the harness's own.

```text
error[E-RUN-033]: the harness turn failed (auth): not signed in on this host
  hint: see `mur trace show` for the turn; auth means the harness is not signed in on this host, quota means wait or raise the plan's limit, and max-turns means raise inference.max_turns
```

| Kind | Means |
|---|---|
| `auth` | The harness could not authenticate |
| `quota` | The harness ran out of quota, or was rate limited |
| `max-turns` | The turn limit was reached — the harness's own, or [`inference.max_turns`](manifest.md#inference-config) |
| `canceled` | The turn was interrupted |
| `harness-error` | The harness reported an error of its own |
| `other` | Anything else the harness reported |

The trace carries the same failure as a `harness_failed` event, whose `source` says whether the
harness reported it (`harness`) or the runtime ended the turn itself (`runtime`, which is what a
turn past `inference.max_turns` is). `mur trace show` prints it as one line.

### E-RUN-034 — a process driver call failed { #e-run-034 }

A call into the [process driver](manifest.md#process-driver) refused, crashed, or ran out of time.
The message names the WIT function and what came back.

```text
error[E-RUN-034]: process driver 'my-process-driver@1.0.0' failed in launch: launch refused by config
  hint: the driver refused or failed to translate for its harness; check inference.driver.config, or use a driver release built for this harness version
```

| Call | Made |
|---|---|
| `launch` | Once per run, to plan the harness's arguments, environment, files and stdin |
| `parse` | For each batch of complete stdout lines |
| `classify-exit` | When the harness's output ended without a terminal event |

A driver that runs past its 30-second per-call deadline, or whose launch plan names an unusable
environment variable or file, fails the same way.

### E-RUN-035 — the harness went silent { #e-run-035 }

A `transport: process` run went 600 seconds with neither a line of harness output nor a tool call
through the bridge, so the harness was killed.

```text
error[E-RUN-035]: the harness produced neither a line of output nor a tool call for 600s and was killed
  hint: the harness was waiting on something that never came; check `mur trace show` for the last thing it did
```

There is no limit on how long a run may take: any output, and any tool call, starts the window
again. Output on stderr does not. The trace's `harness_exit` event records `cause: "inactivity"`.

The 600 seconds is fixed, as is the 10-second [interrupt grace](manifest.md#transport-process) a
cancelled harness gets. Neither is a manifest setting.

### E-RUN-036 — the harness could not find the session { #e-run-036 }

A turn on [`transport: process`](manifest.md#transport-process) was launched to continue the
session this context's [harness session map](workdir.md#harness-session-map) holds, and the harness
failed it without ever reporting that session. The conversation is gone from the harness's own
store:

```text
error[E-RUN-036]: the harness 'claude-code' could not continue session 0199c7d4-1f60-7c31-9a6e-0f2b9c1d4e55, which context 'ctx_0193f2…' names: no conversation found with session id 0199c7d4-1f60-7c31-9a6e-0f2b9c1d4e55 (that id is recorded in /home/you/.murmur/conversations/shey/ctx_0193f2…/harness-session.json)
  hint: the harness no longer holds that conversation. murmur left the id where it is, so the next task in this context fails the same way rather than answering from nothing. Ask for it to be dropped and this context starts a new conversation: `mur run --context <id> --forget-session`, or `"forgetSession": true` under the murmur door extension's key in the next SendMessage or SendStreamingMessage message's metadata — see https://docs.murmur.nexus/reference/agent-card/#forget-session
```

The map entry is left exactly as it was. Starting a new conversation instead would be silent memory
loss: the next message would be answered as if nothing had been said. Dropping the entry is a
person's decision, asked for on the request that starts the next turn — with
[`mur run --forget-session`](cli.md#run-forget-session) or the door's
[`forgetSession`](agent-card.md#forget-session) message field, both described under
[what removes an entry](workdir.md#what-removes-an-entry). A forget asked of a capsule on any other
transport is [`E-RUN-039`](#e-run-039).

The turn must have been launched to continue a session, the harness must never have reported one,
and the failure kind must be `harness-error` or `other`. A turn that started a new conversation had
nothing to lose, and `auth`, `quota`, `max-turns` and `canceled` each name a cause of their own —
an expired login is not a missing conversation — so all of those stay
[`E-RUN-033`](#e-run-033).

### E-RUN-037 — `--resume-mode compact` under `transport: process` { #e-run-037 }

`--resume-mode compact` runs the capsule's `on-compaction` hook over the conversation and continues
from its summary. On [`transport: process`](manifest.md#transport-process) the harness holds the
conversation, so there is no history to hand that hook:

```text
error[E-RUN-037]: --resume-mode compact is not available under inference.transport: process; the harness holds this conversation and murmur has no history to compact
  hint: use --resume-mode full, which hands the harness the session id this context already has and lets it answer from everything it was told — see https://docs.murmur.nexus/reference/cli/
```

`--resume-mode full` is what this transport resumes with: the harness is launched on the session id
the map holds and answers from everything it was told before.

### E-RUN-038 — a spend ceiling against a driver that reports no usage { #e-run-038 }

A [`transport: process`](manifest.md#transport-process) spend ceiling is enforced against the token
counts the harness reports and its driver relays. A driver whose `describe()` sets
`reports-usage: false` relays none, so a ceiling set against it could never be reached. `mur run`
refuses at staging, before anything is spawned and before a session directory exists:

```text
error[E-RUN-038]: process driver 'my-process-driver@1.0.0' reports no usage — its describe() sets reports-usage: false — so inference.max_session_tokens and spend.machine_tokens_per_day could never be enforced
  hint: use a driver release that reports its harness's token usage, or remove the ceiling — a ceiling murmur can never measure against would let the run go on for ever
```

The message names whichever ceilings are in effect:
[`inference.max_session_tokens`](manifest.md#inference-max-session-tokens) from the manifest,
[`spend.machine_tokens_per_day`](config.md#spend) from the effective config, or both. The same
capsule with neither in effect runs normally — a driver that reports no usage is a supported
driver, and its turns simply carry no token counts.

### E-RUN-039 — nothing to forget on this transport { #e-run-039 }

`--forget-session` and the door's [`forgetSession`](agent-card.md#forget-session) message field
drop the harness session a context names. Only
[`transport: process`](manifest.md#transport-process) has one — on every other transport the
runtime holds the conversation itself, in a
[conversation record](workdir.md#the-conversation-record). The CLI refuses at staging, before the
launch creates anything:

```text
error[E-RUN-039]: --forget-session forgets the harness session a context names, and only inference.transport: process has one; this capsule's transport is 'http'
  hint: a harness owns the conversation only under inference.transport: process, so that is the only transport with a session to forget; every other one keeps its conversation record here, which `mur conversation rm` removes — see https://docs.murmur.nexus/reference/cli/
```

The door refuses `forgetSession: true` on `SendMessage` and `SendStreamingMessage` with JSON-RPC
`-32602`, and starts no task — see [`forgetSession`](agent-card.md#forget-session).

### E-RUN-040 — the task did not complete { #e-run-040 }

The session ran, shut down cleanly, and the task it ran for ended without completing. `mur run`
prints the task's exit status on its `status:` line, prints this error and exits `1`:

```text
status:  failed
error[E-RUN-040]: the task ended failed: driver: failed to parse Anthropic response JSON: EOF while parsing a string at line 1 column 38
  hint: the task's result text is in out/result.txt in the session's records directory, and `mur trace show <session>` shows the turn it ended on and why
```

| Exit status | Reason printed |
|---|---|
| `failed` | The `reason` of the run's [`task_failed`](observability-schemas.md#task-failed) line, whose `cause` names the kind of failure. When a driver call failed, it is the text the driver reported |
| `max_turns_reached` | That the task used every turn `inference.max_turns` allows |
| `spend_ceiling_reached` | That a spend ceiling refused the next inference call. The [`spend_ceiling_reached`](observability-schemas.md#spend-ceiling-reached) line names which ceiling and the numbers |
| `canceled` | That the task was canceled, by `CancelTask`, [`murmur.StopSession`](agent-card.md#stop-session), `mur stop`, `SIGTERM` or the end of the session that delegated it. A task canceled by its formation's end is no error: the member ends [`formation_ended`](cli.md#mur-run-status) |

For a turn the provider refused, the anthropic driver's text names:

- the provider's stop reason, `refusal`
- its refusal category, or `none given`
- its explanation, or `the provider gave no explanation`

```text
status:  failed
error[E-RUN-040]: the task ended failed: Anthropic response refused (stop_reason: refusal, category: cyber): This request asks for working exploit code.
  hint: the task's result text is in out/result.txt in the session's records directory, and `mur trace show <session>` shows the turn it ended on and why
```

For `canceled` the hint says there is no result to read:

```text
status:  canceled
error[E-RUN-040]: the task ended canceled: the task was canceled
  hint: the task was canceled before it completed, so out/result.txt in the session's records directory holds no result; `mur trace show <session>` shows the turn it was canceled on and why
```

A launch reports the first task that did not complete; a later run that completed does not replace
it. See [Status and exit code](cli.md#mur-run-status). Under `--json` no `status:` line is printed,
and the error and exit code are the same.

### E-RUN-041 — the control token could not be written { #e-run-041 }

A capsule whose manifest declares [`control:`](manifest.md#field-control) writes its control token
to `~/.murmur/running/<session_id>.control` before its door is announced. When that file cannot be
written, the capsule does not run:

```text
error[E-RUN-041]: this capsule declares control: and its control token could not be written: <path>: <reason>
  hint: make ~/.murmur/running a directory this user can write, or remove control: from murmur.yaml — a capsule whose declared controllability no controller could reach does not run
```

No inference call is made. The message names the path and the failure, never the token.

### E-RUN-042 — no control surface, or a refused control request { #e-run-042 }

`mur control` prints this in two cases:

| Case | Message |
|---|---|
| The session holds no control token, because its manifest declares no `control:` block | `<session_id> has no control surface: it holds no control token, because its murmur.yaml declares no control: block` |
| The [control surface](control-surface.md#refusals) answered anything but `200` | `the control surface of <session_id> refused <METHOD> <path>: HTTP <status>: <reason>` |

What is controllable is fixed at launch, so the first case is answered by declaring `control:` and
restarting the capsule. Neither message carries the token or a secret value.

### E-RUN-043 — a runtime pull declared in an operator-only role { #e-run-043 }

A `murmur.lock` entry with [`origin: runtime`](workdir.md#lock-origin) was written by a capsule's
`manage.pull()`, not by an operator command. Such a pin stages only as a tool or a skill without a
`gateway:` block, reached by the model as a marked [tool-array entry](../concepts/access-control.md#artifact-origin).
`mur run` refuses the launch, before any session directory exists, when `murmur.yaml` gives it one
of these roles. When more than one applies, the first in the table is named:

| Named in the message | Where `murmur.yaml` declares it | Hint's second remedy |
|---|---|---|
| `runtime: hook` | The artifact's entry | `remove runtime: hook from its murmur.yaml entry` |
| `runtime: driver` | The artifact's entry | `remove runtime: driver from its murmur.yaml entry` |
| `gateway:` | The artifact's entry | `remove gateway: from its murmur.yaml entry` |
| `inference.system_prompt_artifact` | `inference:`, naming the skill as the system prompt | `stop binding it as inference.system_prompt_artifact in murmur.yaml` |

```text
error[E-RUN-043]: murmur.lock pins 'ana/some-tool@1.2.3' from a runtime pull by session ses_0190a1b2c3d4..., and murmur.yaml declares it with gateway:, which only an operator-declared pin may carry
  hint: run `mur install ana/some-tool@1.2.3` to adopt the pin as operator-declared, or remove gateway: from its murmur.yaml entry
```

```text
error[E-RUN-043]: murmur.lock pins 'ana/some-skill@1.0.0' from a runtime pull by session ses_0190a1b2c3d4..., and murmur.yaml declares it with inference.system_prompt_artifact, which only an operator-declared pin may carry
  hint: run `mur install ana/some-skill@1.0.0` to adopt the pin as operator-declared, or stop binding it as inference.system_prompt_artifact in murmur.yaml
```

A `mur run --system-prompt` override replaces the binding, so an overridden launch stages the skill
as an ordinary marked entry.

`mur eval run` refuses the same pin per case: the case is recorded as `stage_failed` with this
message.

`mur install <name>@<version>` rewrites the entry as `origin: operator` and the next launch stages
it. [`mur doctor`](cli.md#mur-doctor) reports the same refusal ahead of a run.

### E-RUN-044 — the formation id could not be read { #e-run-044 }

A session launched as a member of a formation is handed
[`MURMUR_FORMATION_ID`](roost-api.md#environment-variables), and it hands the same value to every
child it delegates to. A formation id is `frm_` followed by 32 lowercase hex digits. Any other
value refuses the launch before a session directory exists:

```text
error[E-RUN-044]: MURMUR_FORMATION_ID does not carry a formation id: it does not start with 'frm_'; a session that cannot tell which formation it belongs to would be grouped with the wrong one, so the launch is refused
  hint: MURMUR_FORMATION_ID is set by the runtime that launches a formation's members and by a member's runtime for the children it spawns; unset it to run this capsule on its own
```

The reason names what is wrong — the prefix, the number of digits, or a character outside
lowercase hex — and never the value itself.

An unset or blank `MURMUR_FORMATION_ID` is not this error: it is the ordinary case of a session in
no formation.

### E-RUN-045 — a formation member did not come up { #e-run-045 }

[`mur run --roster`](cli.md#mur-run-roster) starts every peer and waits for each one's door to
answer. A peer that does not come up refuses the whole launch. Every member already started is
stopped, the entry member is never started, and no formation line is printed:

```text
error[E-RUN-045]: the formation could not be launched
  'broken' (broken@0.1.0): its process exited with status 1 before reporting; its last stderr lines were:
      [capsule-runtime] warning[W-SEC-027]: artifact 'murmur/driver-anthropic' gateway.api_key is written literally in murmur.yaml, so the key is read once at launch and this capsule cannot pick up a rotated key until it is restarted; store the key with `mur config set -g credentials.<NAME> <key>` to have it re-read (https://docs.murmur.nexus/reference/diagnostics/#w-sec-027)
      error[E-RUN-008]: missing artifacts: murmur/driver-anthropic@9.9.9
        hint: run `mur install` to install all manifest dependencies
  stopped: coder (pid 529088), reviewer (pid 529091)
  hint: the formation was not launched, and nothing it started is still running; fix the member named above and launch again. To see a member's whole output, run it on its own: `mur run --capsule <capsule> --capsule-version <version>`, or `mur run --manifest <source>/murmur.yaml` for a source member
```

Each failed member is named as `'<name>' (<capsule>@<version>)`, or `'<name>' (<capsule>@<version> from <source>)`
for a [source member](roster.md#source-members), in roster order, with one reason:

| Reason | Means |
|---|---|
| `its process could not be started: <why>` | The `mur` binary could not be executed, or `<why>` is `its directory <dir> could not be made: …`: the peer's [directory](roster.md#member-directories) could not be made, or something is already at its path |
| `its process exited with <status> before reporting` | The member's `mur run` refused or crashed before its readiness line. Its last stderr lines follow, and carry the member's own error code |
| `its process reported and then exited with <status> before its door answered` | The member reported a door and ended before it answered |
| `it did not report within 180s` | No readiness line within the [deadline](roster.md#launch-readiness) |
| `its first line is not a readiness line` | The member printed something other than a JSON readiness line first |
| `it reported no door` | The readiness line names no URL |
| `it reported formation <x> instead of <minted>`, or `it reported no formation instead of <minted>` | The member is not running in the formation it was launched into |
| `its door at <url> did not answer as session <ses> within 180s` | Nothing answered at the reported address, or something else did. The last probe's error follows |

`stopped:` lists the members that were running when the launch was refused, as `name (pid N)`, or
`none`. Every one of them has been stopped and reaped.

### E-RUN-046 — not a formation's launcher, or an unreadable formation channel or lifeline { #e-run-046 }

A process that already carries `MURMUR_FORMATION_ID` is a formation member, and a member cannot
launch a formation:

```text
error[E-RUN-046]: MURMUR_FORMATION_ID is set, so this process is already a member of a formation, and a formation member cannot launch a formation
  hint: a member joins the formation it was launched into and never starts one; unset MURMUR_FORMATION_ID to launch this roster as a formation of its own
```

The same code refuses a member whose [formation channel](roster.md#formation-channel) cannot be
read, before a session directory exists. The reason names the problem and never quotes the line:

```text
error[E-RUN-046]: MURMUR_FORMATION_CHANNEL does not carry this member's formation credentials: descriptor 987 is not open; a member that cannot read what its launcher handed it could neither prove who it is nor call anyone, so the launch is refused
  hint: MURMUR_FORMATION_CHANNEL is set by `mur run --roster` alone, for each member it starts, beside MURMUR_FORMATION_ID; launch the formation with `mur run --roster`, or unset both to run this capsule on its own
```

| The reason says | Means |
|---|---|
| `it is set, but MURMUR_FORMATION_ID is not` | `MURMUR_FORMATION_CHANNEL` without a formation id |
| `it does not name a file descriptor by number` | The variable is not a descriptor number |
| `descriptor N is standard input, output or error, never a channel` | The variable names 0, 1 or 2 |
| `descriptor N is not open` | Nothing is open at that descriptor |
| `descriptor N is neither a pipe nor a file` | The descriptor is a socket, a terminal or a directory |
| `the channel ended before its first line arrived` | The channel was closed empty |
| `no first line arrived within 10s` | The channel stayed open and silent for 10 seconds |
| `its first line is not JSON`, `… is not a JSON object`, `… has no string <field>`, `… has no calls array` | The first line is not a member's credentials |
| `its first line's formation_id is not a formation id: …` | As [`E-RUN-044`](#e-run-044) for the id |
| `its first line's member is not a member name: …` | The name does not match `^[a-z][a-z0-9-]{0,31}$` |
| `its first line's verify_key is not a formation key: …` | The key is not 32 bytes of base64url |
| `its first line's calls[N].name …`, `calls[N] names a member a second time` | A callee name is not a member name, or is listed twice |
| `its first line's calls[N].token was not issued to this member for that callee under the line's own key` | A token does not verify as this member's for that callee |
| `its first line names another formation than MURMUR_FORMATION_ID` | The channel belongs to another formation |

`MURMUR_FORMATION_PEERS` in `mur run`'s own environment is refused the same way. The runtime sets
it inside a member's components, never in a process environment:

```text
error[E-RUN-046]: MURMUR_FORMATION_PEERS cannot be used: it is set in this process's environment, so the launch is refused
  hint: MURMUR_FORMATION_PEERS is set by a formation member's runtime inside its own WASM components, never in a process environment; unset it to run this capsule
```

It also refuses a `mur run` whose [`MURMUR_FORMATION_LIFELINE`](roster.md#launch-stop) does not
name the member's end of its lifeline, before a session directory exists:

```text
error[E-RUN-046]: MURMUR_FORMATION_LIFELINE does not carry this member's formation lifeline: descriptor 9 is a character device, and a lifeline is a pipe's read end; a member that cannot hear its lifeline would keep running after its formation ends, so the launch is refused
  hint: MURMUR_FORMATION_LIFELINE is set by `mur run --roster` for each member it launches, beside MURMUR_FORMATION_ID, and is not for operators; unset it to run this capsule on its own
```

| The reason says | Means |
|---|---|
| `it is not a decimal descriptor number` | The value is not digits only. A blank value is absent, not refused |
| `descriptor N is a standard stream` | The value is 0, 1 or 2 |
| `descriptor N is not open` | The process holds no descriptor N |
| `descriptor N is a character device`, `a regular file`, `a directory`, `a socket` | Descriptor N is not a pipe |
| `descriptor N is open for writing` | Descriptor N is a pipe's write end |
| `it is set, but MURMUR_FORMATION_ID is not` | A lifeline belongs to a formation member |
| `it was already read by this process` | The lifeline is read once per process |
| `a script capsule opens no door` | Only an agent capsule can be a formation member |

Unset the variable to run the capsule on its own.

### E-RUN-047 — the capsule changed since admission { #e-run-047 }

Every member `mur run --roster` starts is handed the sha256 of the artifact admission resolved for
it. A member whose installed artifact now hashes differently — reinstalled or republished between
admission and launch — refuses before staging, rather than run other bytes:

```text
error[E-RUN-047]: capsule 'local/coder@1.2.0' resolved to bytes with sha256 7bec909458461f9f56fca830b2c939a63eb79f2041c758e7390c1a9704a0167f, but it was admitted with sha256 0000000000000000000000000000000000000000000000000000000000000000
  hint: the installed artifact changed after the roster was admitted; launch the formation again so admission reads what is installed now
```

Under `mur run --roster` it reaches the operator inside [`E-RUN-045`](#e-run-045), quoted from the
member's stderr. Launching again admits what is installed now.

### E-RUN-048 — the session's door is public { #e-run-048 }

[`mur token`](cli.md#mur-token) named a running session whose capsule declares no
[`network.authentication`](manifest.md#field-network-authentication). Its door takes no token, so
none was minted:

```text
error[E-RUN-048]: ses_019f01a940ce7761854e768ecbe3d399 has a public door: its capsule declares no network.authentication, so it minted no token
```

Call the door without one, or check that the address names the session you meant: `@1` is the most
recent running session on the machine, whichever capsule it is.

### E-RUN-049 — the session minted no such credential { #e-run-049 }

`mur token --credential` named a credential the session's manifest does not declare. The message
lists every name it did mint, `operator` first:

```text
error[E-RUN-049]: ses_019f01a940ce7761854e768ecbe3d399 minted no credential 'admin'; it has: operator, reader, watcher
```

Pass one of the listed names. A credential added to `network.authentication.credentials` after
launch is minted by the next launch, not this one.

### E-RUN-050 — a link inside the workdir { #e-run-050 }

The runtime met a symbolic link, or the wrong kind of file, inside the work folder, the records
directory or the runtime directory, refused to write, read, create or remove through it, and wrote
nothing outside them. `mur run` reports this code in two cases:

| When | Typical paths |
|---|---|
| Staging the session, before the capsule starts | The tools, skills and `MURMUR.md` staging writes in the runtime directory |
| During the task `mur run` ran, after the capsule created a link | The operator's `task.md` read when the session starts, a script capsule's `out/result.txt`, `peer-in/` |

The message names the path and the part of it that is the link. A path in the work folder is named
relative to it; a path in the runtime or records directory, by its absolute path:

```text
error[E-RUN-050]: refused to create directory peer-in: peer-in is a symbolic link inside the workdir
  hint: the runtime never follows a link inside the workdir; replace peer-in with a regular file or directory, or remove it, and run again
```

[`mur trace rm`](cli.md#mur-trace-rm) raises it too, for a link or a file that is not a directory
in place of the work folder or records directory it removes. Nothing is removed, and nothing the
link points at is touched. The message names the directory the path is relative to:

```text
error[E-RUN-050]: refused to remove ses_019f0193c7d871a5b2e30ff41a7c0ce1: ses_019f0193c7d871a5b2e30ff41a7c0ce1 is a symbolic link (in /home/me/proj/workdir)
  hint: the runtime never follows a link inside the workdir; replace /home/me/proj/workdir/ses_019f0193c7d871a5b2e30ff41a7c0ce1 with a regular file or directory, or remove it, and run again
```

The hint names where the path is:

| Path | Hint |
|---|---|
| In the workdir | `the runtime never follows a link inside the workdir; replace <path> with a regular file or directory, or remove it, and run again` |
| Under `~/.murmur/records`, mur's [records directory](workdir.md#records-directory) — `mur trace rm`'s session records directory, or one a run writes to | `<path> is in mur's records directory, where mur never follows a link; remove it, or replace it with the directory it stands in for, and run again` |

```text
error[E-RUN-050]: refused to remove ses_019f0193c7d871a5b2e30ff41a7c0ce1: ses_019f0193c7d871a5b2e30ff41a7c0ce1 is a symbolic link (in /home/me/.murmur/records/home/me/proj/workdir)
  hint: /home/me/.murmur/records/home/me/proj/workdir/ses_019f0193c7d871a5b2e30ff41a7c0ce1 is in mur's records directory, where mur never follows a link; remove it, or replace it with the directory it stands in for, and run again
```

Remove the link, or replace it with the file or directory it stands in for. A refusal during
a task also writes a [`workdir_path_refused`](observability-schemas.md#workdir-path-refused) trace
line naming the path, and an A2A task that meets one ends `failed` with the refusal as its status
message; see [Links inside the work folder](workdir.md#links-inside-the-workdir).

### E-RUN-051 — a delegated child's workdir is not the one its parent created { #e-run-051 }

A capsule that delegates creates the child's work folder under `children/` in its own
[records directory](workdir.md#records-directory) and launches the child with that directory's
identity. The child compares it with the `--workdir` it opens, before writing anything there, and
refuses when they differ: something replaced the directory under `children/`, with a link or
another directory, between its creation and the launch:

```text
error[E-RUN-051]: the workdir /home/dev/.murmur/records/home/dev/project/ses_019f01a9c3e47d1a9b2c3d4e5f6a7b8c/children/worker-3f9c2a1b7e4d5c60 is not the directory the delegating capsule created (expected 2049:1311021, found 2049:1311042)
  hint: the delegating capsule's child work folder in children/ changed between the directory's creation and this launch; nothing was written
```

The delegation fails at the child's start, as any child that cannot launch does. Nothing was
written under either directory.

### E-RUN-052 — a driver choice has no output cap { #e-run-052 }

Each driver choice of a `transport: http` capsule takes its
[output cap](manifest.md#inference-max-tokens) from `inference.max_tokens`, or else from the
[`models:`](manifest.md#driver-models) entry its driver declares for its model. With neither, the
launch is refused before any request leaves:

```text
error[E-RUN-052]: driver choice 'primary' has no output cap: driver murmur/driver-openai@1.0.0 declares no limits for model 'gpt-5.6-luna' and the manifest sets no inference.max_tokens
  hint: set inference.max_tokens to the model's output cap, or use a release of the driver whose murmur.yaml lists the model under models:
```

The choice is `primary` or an `inference.alternates` entry's `name`. The model id is matched by
exact string equality, so a dated id and its alias are separate entries. Set `inference.max_tokens`
in the capsule's manifest, or install a release of the driver that lists the model. Only a driver
that lists no models, or declares `serves_only_listed_models: false`, reaches this check with an
unlisted model; any other driver refuses it first with [`E-RUN-068`](#e-run-068).
[`mur doctor`](cli.md#mur-doctor) reports the same condition as a fix.

A driver whose own `models:` table or `serves_only_listed_models` key is malformed refuses the
launch under the same code, naming the driver and the field. An entry's `max_input_tokens` above its
`context_window` is one such table:

```text
error[E-RUN-052]: driver local/driver-glm@0.1.0 ships a malformed models: table: murmur.yaml: field 'models.glm-5.3.max_output_tokens' must be an integer from 1 to 4294967295
  hint: the driver's own murmur.yaml is at fault; use a release of the driver whose models: table and tool_call_limit_secs are well formed
```

On `transport: process` a driver whose
[`tool_call_limit_secs`](manifest.md#bridged-call-bound) is malformed refuses the launch under the
same code.

`mur install` and `mur publish` refuse such a payload with [`E-REG-011`](#e-reg-011), so the launch
meets one only in a store written some other way.

### E-RUN-053 — the session reached its deadline { #e-run-053 }

[`mur run --deadline <SECONDS>`](cli.md#mur-run-deadline) ends the session that many seconds after
`mur run` started. Reached, the running task is cancelled — or, when
[`lifecycle.keep_working`](manifest.md#lifecycle-keep-working) is keeping it working, ends `ok` with
its last turn end's answer — the session's teardown runs, and the run exits `1`:

```text
status:  deadline_reached
error[E-RUN-053]: the session reached its --deadline of 600 seconds; the runtime stopped the running task and ended the session
  hint: raise --deadline, or set lifecycle.deadline_notice_secs so the agent is told sooner; `mur trace show <session>` shows where the task was when the deadline fell
```

The trace records `deadline_reached` and ends with `session_end.exit_status: "deadline_reached"`.

A session runs under the [earliest deadline](cli.md#mur-run-deadline) placed on it. When that is
the one it inherited, from its formation's `--deadline` or from the capsule that delegated to it,
the message names the moment instead:

```text
error[E-RUN-053]: the session reached the deadline it inherited, at 2026-10-20T14:00:00Z, from the formation or the capsule that launched it; the runtime stopped the running task and ended the session
  hint: raise the --deadline the formation or the delegating capsule was launched with; `mur trace show <session>` shows where the task was when the deadline fell
```

A formation launched with [`mur run --roster --deadline`](cli.md#mur-run-roster) exits `1` with
this code when its entry member ends at the deadline. When the deadline falls before the entry
member has started, the launcher stops every member it started and names them:

```text
error[E-RUN-053]: the formation reached its --deadline of 60 seconds before its entry member started
  stopped: coder (pid 41871), reviewer (pid 41872)
  hint: raise --deadline so it covers the members' launch as well as the task; nothing the formation started is still running
```

The same code refuses a session staged with a deadline that its launch cannot enforce: one launched
by a program embedding the runtime rather than by `mur run`, or a script capsule.

### E-RUN-054 — the compaction cap is above the model's ceiling { #e-run-054 }

[`inference.compaction.max_tokens`](manifest.md#field-inference) caps the calls a hook makes while
it serves `on-compaction`. The primary driver serves those calls, so a value above the
`max_output_tokens` its [`models:`](manifest.md#driver-models) table declares for the compaction
model — `inference.compaction.model`, else `inference.model` — refuses the launch before any request
leaves:

```text
error[E-RUN-054]: inference.compaction.max_tokens (9000) is above the output ceiling of 8192 that driver local/murmur-driver-openai@0.1.0 declares for compaction model 'gpt-5'
  hint: lower inference.compaction.max_tokens to at most 8192, or remove it to use the driver's ceiling
```

A value equal to the ceiling is accepted. A compaction model the table does not list, on a driver
that declares `serves_only_listed_models: false` or lists no models, has no ceiling to check
against, and the value is used as written. [`mur doctor`](cli.md#mur-doctor) reports the
same condition as a fix.

### E-RUN-055 — a driver choice has no input budget { #e-run-055 }

Every inference call's [input budget](manifest.md#inference-max-tokens) is the input ceiling, or
the context window less the output cap the call sends, whichever is smaller. An output cap at or
above the window leaves no input tokens, and the launch is refused before any request leaves:

```text
error[E-RUN-055]: driver choice 'primary' has no input budget: its context window of 200000 (manifest) less its output cap of 200000 (manifest) leaves no input tokens; input ceiling none (model 'test-model', driver local/murmur-driver-anthropic@0.1.0)
  hint: lower inference.max_tokens below the context window, or raise context.max_tokens above the output cap
```

| Field | Value |
|---|---|
| Choice | `primary` or an `inference.alternates` entry's `name`. Each choice is checked on its own window |
| Window, cap | Each followed by its source: `manifest` or `driver` |
| Input ceiling | The driver's `max_input_tokens` for the model, or `none` |

The same code refuses an [`inference.compaction.max_tokens`](manifest.md#field-inference) at or
above the compaction model's window — `context.max_tokens`, else the `context_window` the primary
driver's [`models:`](manifest.md#driver-models) table declares for that model:

```text
error[E-RUN-055]: compaction calls have no input budget: the context window of 100000 (manifest) for compaction model 'gpt-5.6' less inference.compaction.max_tokens of 100000 leaves no input tokens; input ceiling 922000 (driver local/driver-openai@0.1.0)
  hint: lower inference.compaction.max_tokens below 100000
```

A compaction model with neither window is not checked. [`mur doctor`](cli.md#mur-doctor) reports
both conditions as a fix.

### E-RUN-056 — a script capsule has no door { #e-run-056 }

`mur watch`, `mur cancel` and `mur control` connect to a capsule's door. The address named a
running [script capsule](../concepts/capsules.md#script-capsules), which binds none, so nothing is
connected to:

```text
error[E-RUN-056]: ses_019f01a940ce7761854e768ecbe3d399 is a script capsule: it binds no door, so there is nothing to connect to
  hint: mur ps lists it and mur stop ends it
```

[`mur stop`](cli.md#mur-stop) ends a script capsule with a signal, and its
[trace](observability-schemas.md) records what it did.

### E-RUN-057 — a computer tool on a model without vision { #e-run-057 }

A computer tool returns screenshots, so every `transport: http` driver choice of a capsule that
declares one — the primary and each [alternate](manifest.md#inference-alternates) — must run a model
that reads images. A choice whose driver's [`models:` table](manifest.md#driver-models) marks its
model `vision: false` refuses the launch before the session directory exists:

```text
error[E-RUN-057]: tool 'computer' is a computer (provider_tool: computer) but model 'probe-model' of driver choice 'primary' has no vision: driver local/driver-example@1.0.0 declares vision: false for it
  hint: run that driver choice on a model that reads images, or remove the computer tool from artifacts: — see https://docs.murmur.nexus/reference/diagnostics/#e-run-057
```

The first such tool and the first such choice, primary first, are named. A model whose entry has
no `vision` key, or that the table does not list, is not refused. A `transport: process` capsule
is not checked. A `pull-artifact` of a computer tool into such a session is refused the same way.

### E-RUN-058 — a malformed `provider_tool:` block { #e-run-058 }

A stored tool artifact's [`provider_tool:` block](manifest.md#provider-tool) does not parse, or
sits on an artifact whose `runtime` is `driver`, `hook` or `skill`:

```text
error[E-RUN-058]: artifact 'local/computer@1.0.0' ships a malformed provider_tool: block: murmur.yaml: field 'provider_tool.display_width' must be an integer from 1 to 65535
  hint: provider_tool: holds kind: computer with display_width and display_height, each an integer from 1 to 65535; install a version of the artifact that ships a valid block, or remove it from artifacts: — see https://docs.murmur.nexus/reference/diagnostics/#e-run-058
```

`mur build` refuses the same block with [`E-BLD-006`](#e-bld-006).

### E-RUN-059 — unconfined against a declared floor { #e-run-059 }

The operator chose the [unconfined stance](containment.md#unconfined), with `--unconfined` or
`containment: unconfined` in `~/.murmur/config.yaml`, for a capsule that some source declares a
containment floor for. A declared floor is never lowered, so the launch is refused before it
creates a workdir or a records directory or starts anything. `mur run --explain-scope` refuses on
the same terms.

```text
error[E-RUN-059]: --unconfined cannot run this capsule unconfined: a containment floor is declared (scoped in the manifest's capabilities.containment), and a declared floor is never lowered
  hint: remove the declared floor to run unconfined, or run without --unconfined to run contained
```

| Chosen by | Floors that refuse it |
|---|---|
| `--unconfined` | `capabilities.containment` in the manifest, `containment` in `.murmur/config.yaml`, a declarable `containment` in `~/.murmur/config.yaml` |
| `containment: unconfined` in `~/.murmur/config.yaml` | `capabilities.containment` in the manifest, `containment` in `.murmur/config.yaml`. Pass `--containment <class>` to run this launch contained instead |

Every declared floor is named with its source. `mur doctor` prints the same refusal as an error
and exits `1`.

### E-RUN-060 — unconfined on a contained launch { #e-run-060 }

`--unconfined` was given to a launch the runtime started on the operator's behalf — a delegated
child, a plan `capsule` step, a contained roster member, a deployed capsule — or to one redeeming a
roost spawn approval (`--spawn-grant-stdin`). Those always run contained; only a capsule the
operator launches with `--unconfined` runs unconfined.

```text
error[E-RUN-060]: --unconfined cannot be given to a launch the runtime started on the operator's behalf (--contained-launch), which always runs contained
  hint: a delegated child, a plan capsule step, a contained roster member, a deployed capsule and a spawn-approval redemption run contained; only a capsule the operator launches with --unconfined themselves runs unconfined
```

### E-RUN-061 — an installed artifact declares a native implementation { #e-run-061 }

A tool is a WASM component. An installed artifact whose own `murmur.yaml` declares
`implementation: native` or `execution: native` is refused, naming the artifact and the field:

```text
error[E-RUN-061]: installed artifact local/nat-tool declares implementation: native in its murmur.yaml; murmur runs tools only as WASM components
  hint: remove local/nat-tool from the store and from murmur.yaml's artifacts:, or install a release of it built as WASM — mur build refuses the same manifest with E-BLD-007
```

| Where | What happens |
|---|---|
| `mur run`, and every launch that stages artifacts | The launch stops before any session starts |
| [`mur doctor`](cli.md#mur-doctor) | That artifact's check fails |
| A runtime pull — `manage.pull()` or the [`pull-artifact`](runtime-provided-tools.md#pull-artifact) tool | The call returns an error carrying `E-RUN-061`, the artifact and the field, and nothing is staged |

A store written by an older `mur` can hold such a payload, with a metadata sidecar that records
`runtime: native`. It is refused the same way. [`mur list`](cli.md#mur-list) still lists it, so you
can find it and delete its `<scope>/<name>/<version>/` folder from the store — see
[Local artifact cache](installing-artifacts.md#local-artifact-cache).

`mur install` and `mur publish` refuse the same payload with [`E-REG-012`](#e-reg-012), and
`mur build` refuses the manifest with [`E-BLD-007`](#e-bld-007).

### E-RUN-062 — a malformed `programs:` block { #e-run-062 }

A stored tool's [`programs:` block](manifest.md#artifact-programs) does not parse, names a need by
host path, or sits on an artifact that is not a tool. Every staged tool's block is read, whatever
its lock origin:

```text
error[E-RUN-062]: artifact 'local/needs-tool@1.0.0' ships a malformed programs: block: murmur.yaml: field 'programs.cat.needs[0].library' is '/usr/lib/libx.so', an absolute host path; a need names what the program needs, never where a host keeps it
  hint: a programs: need names a library by soname, a file beside a declared library, a program_folder, a system location or an etc name, never a host path; install a version of the artifact that ships a valid block, or remove it from artifacts: — see https://docs.murmur.nexus/reference/diagnostics/#e-run-062
```

| Where | What happens |
|---|---|
| `mur run`, and every launch that stages artifacts | The launch stops before the session directory exists |
| `mur run --explain-scope` | Refused the same way |
| [`mur doctor`](cli.md#mur-doctor) | The `Declared needs` check fails |

`mur build` refuses the same block with [`E-BLD-008`](#e-bld-008).

### E-RUN-063 — unconfined as root { #e-run-063 }

The operator chose the [unconfined stance](containment.md#unconfined) while `mur`'s effective uid
is 0. An unconfined capsule's commands run as the user who launched it, so as root they would run
as root on the host with no boundary at all. The launch is refused before it creates a workdir, a
records directory or a formation directory. Nothing overrides it: no flag, environment variable or
config key.

```text
error[E-RUN-063]: --unconfined cannot run as root: mur's effective uid is 0, so the capsule's commands would run as root on this host with no boundary at all
  hint: run mur as a normal user (on a machine whose only user is root, add one), or run without --unconfined to run contained
```

| Chosen by | Run contained instead with |
|---|---|
| `--unconfined` | the same command without `--unconfined` |
| `containment: unconfined` in `~/.murmur/config.yaml` | `--containment <class>` on this launch |

Either way, the other fix is to run `mur` as a normal user; on a machine whose only user is root,
add one.

| Where | What happens |
|---|---|
| `mur run` | Refused before any staging. A declared floor's [`E-RUN-059`](#e-run-059) is not reached |
| `mur run --explain-scope` | Refused the same way |
| [`mur run --roster`](cli.md#mur-run-roster) | Refused before the roster is read or any member starts. Each member is a `mur run --unconfined` and refuses on the same terms |
| [`mur doctor`](cli.md#mur-doctor) | When the global config chooses the stance, prints the same refusal as an error and exits `1` |

A contained run as root is unaffected.

### E-CAP-004 — staged runtime below the `sealed` floor { #e-cap-004 }

A `staged_runtime` grant is staged into a composed root, and a composed root is built only for a
capsule that asked for `sealed` (see
[A weaker declaration is never silently upgraded](containment.md#field-containment)). A capsule
declaring `staged_runtime` below an effective `sealed` floor is therefore refused before any
registry pull, artifact compile or workdir creation:

```text
error[E-CAP-004]: capabilities.shell.staged_runtime is declared for python3 but the effective containment floor is 'scoped' — staging a runtime tree requires the 'sealed' floor, because there is no composed root to bind-mount it into below that
  hint: set `capabilities.containment: sealed` in murmur.yaml (or pass `--containment sealed`) so the capsule gets a composed root to stage the runtime into, or remove the capabilities.shell.staged_runtime grant.
```

The check reads the declared floor alone, so it fires identically on a host that could deliver
`sealed`. That is what separates it from `E-CAP-003`, whose remedy points the opposite way:

| | `E-CAP-003` | `E-CAP-004` |
|---|---|---|
| What went wrong | the host is too weak for what the capsule declared | the capsule declared too little for what it asked for |
| Remedy | lower the floor, or move hosts | raise the floor, or drop the grant |

`mur doctor` reports the same condition as an error ahead of a run, and exits `1`.

### E-CAP-005 — no network namespace for the subprocess tree { #e-cap-005 }

`capabilities.network.allow` is enforced for a subprocess by putting its whole tree in a
network namespace of its own, whose only way out is an egress proxy in the runtime process. A
Linux host where that namespace cannot be created refuses the launch:

```text
error[E-CAP-005]: this host cannot give the capsule's subprocess tree its own network namespace, so capabilities.network.allow cannot be enforced for it: <failed call> failed with <ERRNO> (<description>). <likely cause and remedy> Host readings: kernel.apparmor_restrict_unprivileged_userns=<0|1>; AppArmor profile confining mur: <profile>.
```

`mur` decides by creating the namespace: a short-lived child runs exactly the construction a
launch runs, and its result is the answer. AppArmor's unprivileged-userns restriction
(`kernel.apparmor_restrict_unprivileged_userns`) and the profile confining `mur` are read only to
explain a refusal. A container confined by its own AppArmor profile, on a host whose restriction
reads `1`, is not refused when the namespace can be created inside it.

The refusal names the failed call, its `errno` and the host readings. Together they identify the
host condition:

| Failed call and `errno` | Readings line | Host condition | What to do |
|---|---|---|---|
| `writing uid_map/gid_map` or `unshare(CLONE_NEWUSER \| CLONE_NEWNET)`, `EPERM` | `=1`; profile `unconfined` or `not reported` | AppArmor's restriction applies to `mur`, and no `mur-sealed` profile confines it. Ubuntu lets the `unshare` through and refuses the identity map that follows, so the failed call is usually `writing uid_map/gid_map` | The refusal names which of the [profile cases](#e-cap-005-profile-cases) applies and its command. Setting the restriction to `0` host-wide is the last resort |
| Any call, usually `unshare(…)` with `EPERM` | Profile is another name, such as `docker-default` | A container confined by its own AppArmor profile; that profile and the container runtime's seccomp profile refused the namespace. The restriction setting does not govern it | Run the container with an AppArmor profile and a seccomp profile that permit `unshare` with `CLONE_NEWUSER`, `CLONE_NEWNET` and `CLONE_NEWPID`, and `setns` (Docker `--security-opt apparmor=<profile> --security-opt seccomp=<file>`, Kubernetes `appArmorProfile` and `seccompProfile: Localhost`), or create the network namespace outside the container and run `mur` inside it |
| Any call, usually `unshare(…)` with `EPERM` | `=0`, or `AppArmor not enabled` | A container runtime's seccomp profile, which refuses `unshare(CLONE_NEWUSER)` and `setns` whatever capabilities the container holds, or another security module such as SELinux | Run the container with a seccomp profile that permits `unshare` with `CLONE_NEWUSER`, `CLONE_NEWNET` and `CLONE_NEWPID`, and `setns` (Docker `--security-opt seccomp=<file>`, Kubernetes `seccompProfile: Localhost`), or create the network namespace outside the container; on a bare host, the policy of the security module in use |
| Any call | Profile `mur-sealed` | The `mur-sealed` profile confines `mur` and the namespace still failed: the loaded profile may be out of date | `sudo apparmor_parser -r /etc/apparmor.d/mur-sealed`, then compare the installed profile in `mur doctor` |
| `writing uid_map/gid_map`, `bringing lo up` or `installing the local default route` | Any other | The namespace was created and then could not be owned (`uid_map`) or configured (`lo`, route) — a confinement that withholds capabilities inside the namespace | As the row matching the readings line |
| `unshare(CLONE_NEWUSER \| CLONE_NEWNET \| CLONE_NEWPID)`, `EPERM` | Any | The user and network namespaces can be created and a PID namespace with them is refused — a seccomp profile that permits `unshare` but not `CLONE_NEWPID`. No command runs without the session's PID namespace | Permit `unshare` with `CLONE_NEWPID` and `setns` of a PID namespace in the profile |
| `unshare(CLONE_NEWUSER \| CLONE_NEWNET \| CLONE_NEWPID)`, `ENOSPC` or `EINVAL` | Any | The kernel's PID-namespace limit `user.max_pid_namespaces` is `0` or exhausted (`ENOSPC`), or the kernel is built with `CONFIG_PID_NS=n` (`EINVAL`) | Raise `user.max_pid_namespaces`, or run on a kernel built with `CONFIG_PID_NS=y` |
| `forking the PID namespace's holder process` | Any | The namespaces were created and their first process could not be forked: a process limit (`RLIMIT_NPROC`, or the `pids.max` of the cgroup `mur` runs in) or memory ran out | Re-run once the limit is relieved |
| `unshare(…)`, `ENOSPC`, `EINVAL`, `ENOSYS` or `EUSERS` | Any | The kernel does not provide the mechanism: `user.max_user_namespaces` is `0` or exhausted (`ENOSPC`), the kernel is built with `CONFIG_USER_NS=n` (`EINVAL`, `ENOSYS`), or the nesting limit for user namespaces is reached (`EUSERS`) | Raise `user.max_user_namespaces`, run on a kernel built with `CONFIG_USER_NS=y`, or run `mur` fewer user namespaces deep |
| No call: the runtime's own message, such as `fork() for the namespace creator failed` or `the namespace creator exited without handing anything over (killed by signal …)` | Any | The namespace creator could not run, or stopped before reporting: a process or descriptor limit or memory ran out, or a policy killed it | Re-run once the limit is relieved; if the message names a signal, allow the creator's syscalls in the policy that killed it |

With the profile `unconfined`, the refusal reads the profiles the kernel has loaded and the path
`mur` runs from, and names one case:
{: #e-cap-005-profile-cases }

| Case | What the refusal says | Command |
|---|---|---|
| No profile loaded | No `mur-sealed` profile naming this binary's path is loaded | `sudo apparmor_parser -r /etc/apparmor.d/mur-sealed` when the profile file is installed. When it is not, a `curl` line that downloads the profile from the release tag of the running `mur`, installs it and loads it. For a checkout build, `sudo scripts/install-dev-apparmor.sh` |
| Binary path not profiled | No `mur-sealed` profile names the binary's resolved path. When `mur` was started through a symlink at a profiled path, it names the link and the file it resolves to | `mv -f <file> <link>`, with `sudo` outside your home directory. With no such link, `sudo rm -f /usr/local/bin/mur && sudo install -m 755 <file> /usr/local/bin/mur`. When no profile is loaded either, the load command follows |
| Loaded and not attached | The profile named for this path is loaded and `mur` still runs unconfined, so the loaded profile may be out of date | `sudo apparmor_parser -r /etc/apparmor.d/mur-sealed`; for a checkout build, `sudo scripts/install-dev-apparmor.sh` from that checkout |

Where the loaded profiles or the binary's path cannot be read, the refusal gives the install
command and the checkout script together. [Install mur by hand](../how-to/install-mur-by-hand.md) lists the
paths the shipped profiles name.

This applies to **every** Linux capsule that can spawn a subprocess, including one whose
`capabilities.network.allow` is empty: with the namespace missing, an empty allowlist would mean
unrestricted egress rather than none. There is no path that continues at reduced enforcement.

A capsule can spawn a subprocess when `capabilities.shell.allow` or `capabilities.spawn.allow` is
non-empty, or when it has a WASM tool, driver or hook — any `runtime: tool`, `runtime: driver` or `runtime: hook` artifact, or a non-empty `capabilities.install.tool` — because each runs in a [guest worker](../concepts/guest-workers.md) process. Every agent capsule has a driver, so every agent
capsule needs the namespace. `mur run` checks at staging, before any artifact is pulled.

`mur run` and `mur doctor` print the same reason; for a capsule that can spawn a subprocess,
`mur doctor` prints it as this error and exits `1`. `mur doctor` reports the answer as the
`network namespace:` line of its `AppArmor / user namespaces` block, for every project, beside the
`mount namespace:` and `sealed root:` lines. How the three lines and the readings tell host
conditions apart: [Telling host conditions apart](containment.md#telling-host-conditions-apart).

It is not part of the containment ladder — every class needs the namespace equally — so neither
raising nor lowering a declared floor changes this answer.

When the capsule declares a [provider tool](containment.md#provider-tools), the refusal names each
such tool on its own line under the message, before the hint:
`  required by: tool 'computer' (provider_tool: computer)`.

### E-CAP-006 — interpreted entrypoint unreachable under `sealed` { #e-cap-006 }

Staging a `shell.allow` binary's own ELF dependency closure into the composed root is what makes
that binary runnable, and for an interpreted entrypoint it stages nothing useful. A console script
such as `pip` at `~/.local/bin/pip` is a `#!` script, not an ELF image, so its dependency closure
is *empty* — and the package it needs (`~/.local/lib/python3.12/site-packages/pip`) is a different
directory nothing derives. The capsule would launch cleanly and fail deep into a run, so under a
declared `sealed` floor this is decided at staging, before any registry pull, artifact compile or
workdir creation.

`mur run` refuses unless one of the following holds: the script already resolves under a fixed
sealed runtime path (`/usr`, `/bin`, `/sbin`, `/lib`, `/lib32`, `/lib64`, `/libx32`), or it lives
inside a directory a `staged_runtime`/`interpreter_runtime` grant already names, or some such grant
names the script or its shebang interpreter:

```text
error[E-CAP-006]: capabilities.shell.allow grants 'pip' (/home/dev/.local/bin/pip, a script run by 'python3') under the 'sealed' containment floor, but nothing declared makes the interpreted entrypoint's own package tree reachable inside the composed root — ...
  hint: if this command also has a module form, prefer it: allowlist the interpreter and invoke the module through it — `python3 -m pytest` in place of `pytest` — which runs the same code and needs no grant at all when the interpreter is the distro's ...
```

Two remedies answer this refusal, and which one you want depends on the command:

| Situation | Remedy |
|---|---|
| The command has a module form — `python3 -m pytest` runs what `pytest` runs, and `node`, `ruby` and `perl` have the same form | Allowlist the interpreter and invoke the module through it. Under a distro interpreter this needs no grant at all, because `/usr/bin` is already a fixed sealed runtime path, and it stays correct across base images. murmur does not check whether a module form exists, so confirm one from the command's own documentation |
| The command has no module form — a wrapper script with no module entry point, or a case where that exact script must run | Declare `capabilities.shell.interpreter_runtime` (or `staged_runtime`) for the interpreter, naming the directories its import machinery reads, measured with `strace -f -e trace=openat,getdents64 <the command>`. Those directories are host-specific — `/opt/venv/lib/python3.11/site-packages` on one image, a distro `dist-packages` on the next — so declaring them ties the capsule to one image's layout |

The name match is deliberately loose, and the guarantee is correspondingly narrow: declaring
`interpreter_runtime` for `python3` satisfies every `python3` script, whatever directories the
grant names. murmur does not derive an interpreted program's import closure — `sys.path`, `.pth`
files and whatever the script does at runtime make that undecidable in general — so this check
verifies you declared *something*, never that the directory you declared is the right one.
Measuring it is still yours to do, which is why the hint names the `strace` invocation.

The check reads only the *declared* floor, never a host probe, and is inert at `scoped` and
`advisory`: below `sealed` there is no composed root, and the host filesystem is simply the host
filesystem. `mur doctor` reports the same condition as an error ahead of a run, and exits `1`.

Two neighbouring codes are easy to confuse with this one:

| Code | Fires when | Say |
|---|---|---|
| [`E-CAP-004`](#e-cap-004) | a grant exists at too low a floor | raise the floor |
| `E-CAP-006` | the floor is already `sealed` and no grant exists | add a grant |
| [`W-SEC-012`](#w-sec-012) | an allowlisted compiler driver's helpers have no `Execute` grant | name the helper's directory in a grant |

### E-CAP-007 — export root outside the workdir { #e-cap-007 }

[`exports.files.root`](manifest.md#field-exports) and
[`exports.peer_files.root`](manifest.md#field-exports-peer-files) each name a subtree of the
[work folder](workdir.md#work-folder). When one of those paths already exists and resolves somewhere
else — because it is a symlink pointing out of the workdir — `mur run` refuses at staging, before
the workdir is created and before any session runs:

```text
error[E-CAP-007]: exports.files.root 'out/' resolves to '/srv/elsewhere', which is outside the capsule workdir '/home/dev/project'
  hint: point the export root at a directory inside the capsule workdir. A root that already exists as a symlink out of the workdir is refused whole rather than followed — see https://docs.murmur.nexus/reference/resource-plane/
```

The root is refused whole rather than followed one file at a time: a per-request check would let
the first file leave before anyone noticed. A root that does not exist yet is accepted — the agent
may create it during a task.

This is not a containment shortfall, and no change to `capabilities.containment` affects it. An
export is a disclosure the operator makes, and the path named simply is not inside the capsule. See
[Resource plane](resource-plane.md) and
[Containment and disclosure](containment.md#containment-and-disclosure).

### E-CAP-008 — a persistent capsule needs a short handle lifetime { #e-cap-008 }

A [peer-file handle](resource-plane.md#peer-plane) is bounded by the minting capsule's own
lifetime: the key it is verified with is generated in memory at launch and destroyed at teardown,
so an ephemeral capsule (`lifecycle.after_task: exit`, the default) needs no declared ceiling at
all.

`lifecycle.after_task: sleep` withdraws that bound deliberately. The capsule stays alive, its
instance key stays alive, and a handle sitting in persisted A2A message history stays redeemable —
so the declared lifetime becomes the only one there is. It must therefore be declared, and it must
be at most `15m`:

```text
error[E-CAP-008]: exports.peer_files with lifecycle.after_task: sleep requires exports.peer_files.max_ttl to be declared and at most 900s (declared 1800s); a handle's lifetime is not a durability mechanism
  hint: declare `exports.peer_files.max_ttl: 15m` or shorter, or drop `lifecycle.after_task: sleep` so teardown bounds every handle instead. A consumer that needs these bytes after the capsule is gone should have the operator relaunch the runtime against the still-present workdir and request again — see https://docs.murmur.nexus/reference/resource-plane/
```

`mur run` refuses at staging, before the workdir is created and before any session runs, so no
`trace.jsonl` appears.

A handle's lifetime is not a durability mechanism, and the remedy is never a longer one. Workdirs
persist past teardown: a consumer that needs the bytes after the capsule is gone should have the
operator relaunch the runtime against the same workdir and request again — see
[The minting key](resource-plane.md#minting-key).

### E-CAP-009 — `capabilities.state.store` does not name a usable store { #e-cap-009 }

A [durable state store](workdir.md#state-store) is one directory under `~/.murmur/state/`, so its
name is one path segment: non-empty, no `/`, not `.` or `..`, not beginning with `.`, and not
absolute. Anything else names either a directory tree or somewhere outside the state root, and
neither is a store:

```text
error[E-CAP-009]: invalid state store name '../escape': a store name is a single path segment and must not contain '/'
  hint: capabilities.state.store names one directory under ~/.murmur/state/, so it must be a single path segment: no '/', no '.' or '..', not absolute, and not starting with a dot. Omit `store:` to use the capsule name — see https://docs.murmur.nexus/reference/workdir/#state-store
```

The same code covers a well-formed name whose directory this host cannot supply — an unresolvable
home directory, or a `~/.murmur/state/` that cannot be created as a `0700` directory:

```text
error[E-CAP-009]: state store 'shey' is unavailable at /home/dev/.murmur/state: failed to create the directory: File exists (os error 17)
  hint: a capsule declaring capabilities.state needs a resolvable home directory: run with HOME set to an absolute path, and make sure ~/.murmur/state/ can be created as a 0700 directory — see https://docs.murmur.nexus/reference/workdir/#state-store
```

Both are decided at staging, before any registry pull, workdir creation or component
instantiation, so nothing is created under `~/.murmur/state/` and no `trace.jsonl` appears.
`mur run --explain-scope` refuses the same declarations with the same code, so a manifest that
would not launch does not pass the diagnostic either.

Neither is a containment shortfall, and no floor change fixes one: the remedy is the store name or
the host's home directory, never `capabilities.containment`.

### E-CAP-010 — an artifact's `config:` block cannot be delivered { #e-cap-010 }

[`config:`](manifest.md#artifact-config) on an artifact entry travels to that artifact as one
environment variable holding JSON, so the block has to be a string-keyed mapping that serializes to
JSON within 65536 bytes. Each rule refuses by name, quoting what the entry declared:

```text
error[E-CAP-010]: invalid config for artifact 'murmur/tool-corpus': 'config:' must be a mapping of keys to values, but this entry declares a sequence
  hint: config: on an artifact entry must be a mapping with string keys that serializes to at most 65536 bytes of JSON; it is delivered to that artifact alone as MURMUR_ARTIFACT_CONFIG. Omit the key entirely to deliver no variable, and keep secrets out of it — see https://docs.murmur.nexus/reference/manifest/#artifact-config
```

An oversized block is refused rather than truncated, and the message names the size it serialized
to alongside the limit:

```text
error[E-CAP-010]: invalid config for artifact 'murmur/tool-corpus': 'config:' serializes to 70011 bytes of JSON, over the 65536-byte limit for MURMUR_ARTIFACT_CONFIG
```

`config:` written with no value under it is an empty block, refused on the same terms. Omit the key
to deliver no variable at all.

The refusal is decided at staging, before any registry pull, workdir creation or component
instantiation, so no work folder or records directory appears and no `trace.jsonl` is written.
`mur run --explain-scope` refuses the same blocks with the same code.

The runtime checks the shape and not the meaning: which keys a given artifact requires is that
artifact's own business, and a missing one surfaces as that artifact's error rather than this one.

### E-CAP-011 — a conversation record path segment is not usable { #e-cap-011 }

The [conversation record](workdir.md#the-conversation-record) lives at
`~/.murmur/conversations/<record>/<context-id>/`, and both segments come from the operator:
[`context.record_store`](manifest.md#field-context) and
[`mur run --context`](cli.md#mur-run). Each must be a single path segment, and a value that is not
refuses the launch, quoting what was written:

```text
error[E-CAP-011]: invalid context.record_store 'a/b': must be a single path segment: no '/', no '.' or '..', not absolute, and not starting with a dot
  hint: context.record_store names one directory under ~/.murmur/conversations/, and --context names one directory beneath that, so each must be a single path segment. Omit context.record_store to use the capsule name, and omit --context to get a fresh id per task — see https://docs.murmur.nexus/reference/manifest/#field-context
```

The refusal is decided at staging, before any registry pull, workdir creation or component
instantiation, so nothing is created under `~/.murmur/conversations/`.

Distinct from [`E-CAP-009`](#e-cap-009), which is the same shape rule applied to
`capabilities.state.store` and points at a different key and a different directory.

A `contextId` an A2A client sends is not an operator value and never refuses a launch: a task whose
context id is not a usable segment simply goes unrecorded, reported once to stderr and to
`logs/bootstrap.log`.

### E-CAP-012 — invalid `filesystem.read_only` entry { #e-cap-012 }

A `capabilities.filesystem.read_only` entry is not a usable subdirectory of the work folder:

```text
error[E-CAP-012]: invalid read-only path '/etc': read-only path must be relative to the workdir
error[E-CAP-012]: invalid read-only path '../outside': read-only path cannot escape the workdir via '..'
```

The same two rules [`E-CAP-002`](#e-cap-002) applies to `filesystem.scope`, applied to each entry
of the read-only list. The check runs at staging, before any registry pull, workdir creation or
component instantiation, so no session directory is created and no call is ever checked against a
rule the runtime could not build. An empty or whitespace-only entry is dropped at manifest parse
rather than refused. See [Read-only paths](manifest.md#read-only-paths).

### E-CAP-013 — an artifact claims a runtime-provided tool name { #e-cap-013 }

`share-file`, `fetch-peer-file`, `delegate-task`, `dispatch-task`, `submit-plan`, `switch-driver`, `call-member`,
`end-without-answer`, `pull-artifact`, `remove-artifact`, `session-status` and
`background-command` are answered by the runtime itself, so
no artifact may have one of them as its tool name, the part of its full name after the `/`.
`ana/pull-artifact` is refused as `pull-artifact` would be:

```text
error[E-CAP-013]: artifact 'ana/pull-artifact' has the tool name 'pull-artifact', which collides with a tool the runtime provides itself; the reserved names are share-file, fetch-peer-file, delegate-task, dispatch-task, submit-plan, switch-driver, call-member, end-without-answer, pull-artifact, remove-artifact, session-status, background-command
  hint: the runtime answers these names itself, so an artifact under one of them would be shadowed at dispatch whatever the tool allowlist said. Rename the artifact, or drop the dependency if the runtime-provided tool is what you wanted — see https://docs.murmur.nexus/reference/runtime-provided-tools/
```

The check runs at staging, ahead of every artifact in the manifest, so no artifact is resolved,
pulled or hash-verified and no session directory is created. `mur run --explain-scope` refuses the
same manifest by the same code. An in-session pull of one of these names, by `manage.pull()` or by
`pull-artifact`, is refused the same way, and the capsule receives that refusal as an error string.

Shell binary names are not reserved: they come from `capabilities.shell.allow`. See
[Runtime-provided tools](runtime-provided-tools.md#reserved-names).

### E-CAP-014 — a variable nothing sets { #e-cap-014 }

A variable this project needs is set by neither this shell nor the workspace `.env`. Two manifest
keys name one:

| Key | Read from |
|---|---|
| `capabilities.env.allow` | Any capsule in the `capabilities.spawn.allow` closure `mur doctor` walked |
| `artifacts[].gateway.api_key` | The project manifest, where the value is written `${VAR}` |

```text
error[E-CAP-014]: this project needs 1 variable nothing in this environment sets: WORKER_TOKEN
  Every name is copied from the launching shell at the moment of the spawn, so an unset one reaches the capsule that declared it as absent — export it, or declare it in the workspace .env.
```

Reported only by [`mur doctor`](cli.md#mur-doctor). A capsule declaring no
`capabilities.spawn.allow` has no closure to walk and is reported only for a variable its own
manifest references. What `mur run` does with the same name depends on the key: an unset
`capabilities.env.allow` name is omitted from the launched environment, and an
`gateway.api_key` reference it cannot resolve is refused with
[`E-MAN-003`](#index). A name whose every reference is an `api_key` on an entry writing
[`gateway.required: false`](manifest.md#gateway-required) is listed `unset (optional)` with
[`W-RUN-024`](#w-run-024) instead.

Names only: no value is read into the report or printed. A name set to the empty string counts as
set, because the runtime copies it through as-is. The matching stdout line is
`✗ NAME   unset   — <capsule>@<version>`, naming every capsule that needs the name. A name reached
through a field other than `capabilities.env.allow` carries that field in brackets, as
`✗ NAME   unset   — solo@0.0.1 (artifacts.murmur/driver-anthropic.gateway.api_key)`. This is one of the two `Environment requirements` findings
that make `mur doctor` exit non-zero.

### E-CAP-015 — a declaration `mur-roost` will refuse { #e-cap-015 }

A capsule declares a `capabilities.env.allow` entry the capsule that spawns it does not hold:

```text
error[E-CAP-015]: 1 declaration in the spawn closure exceeds the envelope the capsule spawning it holds, and mur-roost refuses a spawn that widens one.
  A child may declare no more than its parent does on capabilities.env.allow.
```

A spawn may narrow its parent's envelope, never widen it, so `mur-roost` refuses this delegation at
the moment the parent reaches for it. [`mur doctor`](cli.md#mur-doctor) predicts that refusal
offline, naming both capsules and the axis:

```text
  declarations mur-roost will refuse:
    ✗  worker@0.1.0 declares capabilities.env.allow 'WORKER_ONLY', which its parent root-capsule@0.0.1 does not
```

Add the name to the parent's `capabilities.env.allow`, or drop it from the child's.

### E-CAP-016 — an `env.allow` entry the credential backstop strips { #e-cap-016 }

A `capabilities.env.allow` entry names a variable the credential backstop removes from every WASM
component's environment:

```text
error[E-CAP-016]: capabilities.env.allow names 'GITHUB_TOKEN' (credential backstop pattern 'GITHUB_TOKEN'), 'MY_SERVICE_SECRET' (capabilities.shell.strip_env pattern '*_SERVICE_SECRET'); these entries are removed from every guest environment before any guest is built, so the grant would deliver nothing
  hint: remove these entries from capabilities.env.allow. No manifest setting exempts a name from the credential backstop, and a provider key never belongs in env.allow: the runtime presents it itself through the artifact's gateway.api_key — see https://docs.murmur.nexus/reference/diagnostics/#e-cap-016
```

**Fires when:** a name matches one of these patterns. The error names every matching entry once, in
declaration order, with the pattern that matched and where that pattern comes from.

| Pattern source | Patterns |
|---|---|
| `credential backstop` | [The built-in list](../how-to/lock-down-capsule.md#step-2-manage-the-subprocess-environment): `GITHUB_TOKEN`, `AWS_*`, `DOCKER_*`, `*_API_KEY` among them |
| `capabilities.shell.strip_env` | The [patterns the manifest declares](manifest.md#field-capabilities) |

A built-in pattern covers names that carry no secret too, such as `AWS_REGION` and `DOCKER_HOST`.

The verdict comes from the name alone, so a host that has the variable set and one that does not
get the same result, and no value ever appears in the message. It is reported by:

| Surface | Outcome |
|---|---|
| `mur run`, `mur new`, `mur eval`, and every capsule `mur-roost` launches | Refused at staging, before any artifact is resolved or pulled and before a session directory is created |
| `mur run --explain-scope` | Refused, by the same code |
| [`mur doctor`](cli.md#mur-doctor) | `error[E-CAP-016]`, followed by `` `mur run` will refuse this capsule ``; the rest of the checklist still runs, and `mur doctor` exits `1` |

**Why it is a refusal:** the backstop removes these names whatever the manifest declares, so the
grant would deliver nothing, and a capsule that launched with it would look granted and hold
nothing.

**What to do:** remove the entries. For a provider or third-party API key, set
[`gateway.api_key`](manifest.md#artifact-gateway) on the entry of the artifact that uses it: the
runtime presents the key itself. For a variable a component needs, give it a host name no pattern
matches. A name the backstop keeps but that looks like a credential is reported by
[`W-SEC-024`](#w-sec-024).

---

### E-CAP-017 — retired { #e-cap-017 }

Nothing raises this code and nothing reuses it.

### E-CAP-018 — a gateway that binds no credential { #e-cap-018 }

An artifact entry's [`gateway:`](manifest.md#artifact-gateway) names an `endpoint` but has no
non-blank `api_key` and does not write `keyless: true`. An `api_key` that is absent, `""`,
whitespace or null counts as none, as does `keyless: false`.

```text
error[E-CAP-018]: murmur.yaml: invalid artifact declaration at index 0: artifact 'local/tool-web-search' declares gateway.endpoint 'https://api.tavily.com' but binds no credential
  hint: set gateway.api_key: ${NAME} on this entry to have the runtime present a key, or write gateway.keyless: true if this upstream takes no key — the runtime never infers keylessness from the address
```

Refused when the manifest is parsed, by `mur run`, `mur doctor` and a roost reading a child's
manifest alike, before a session directory is created or a request is sent. The endpoint's address
plays no part: a loopback endpoint is refused the same way.

| Remedy | When |
|---|---|
| `api_key: ${NAME}` on the entry, with the key stored by `mur config set -g credentials.NAME <key>` | The upstream takes a key |
| `keyless: true` on the entry | The upstream takes no key, such as a local model server — see [Keyless upstreams](manifest.md#gateway-keyless) |

### E-CAP-019 — a process driver needs an undeclared variable { #e-cap-019 }

A [process driver](manifest.md#process-driver) requires variables in its CLI's environment, and
`capabilities.env.allow` does not declare every one of them. The CLI sees only the variables the
manifest declares. `mur run` refuses at staging and names each missing variable.

```text
error[E-CAP-019]: process driver 'my-process-driver@1.0.0' requires MY_PROFILE in its environment, which capabilities.env.allow does not declare
  hint: add each variable to capabilities.env.allow — the harness sees only variables the manifest declares
```

### E-CAP-020 — two artifacts share a tool name { #e-cap-020 }

A session offers each declared artifact to the model by its tool name, the part of its full name
after the `/`, and stages it under `tools/<tool name>/` in the session's
[runtime directory](workdir.md#runtime-directory). Two declared artifacts with one
tool name are refused, whatever their scopes:

```text
error[E-CAP-020]: artifacts 'murmur/tool-edit' and 'ana/tool-edit' share the tool name 'tool-edit'; a capsule offers each artifact to the model by its tool name, so no two may share one
  hint: declare one of them: the model calls each artifact by the part of its name after the '/', so two scopes cannot both serve one tool name in a capsule — see https://docs.murmur.nexus/reference/diagnostics/#e-cap-020
```

A `source:` entry counts by its bare name, so `- name: tool-edit` with `source:` beside
`murmur/tool-edit` is refused the same way. The check runs before any artifact is resolved, so
nothing is resolved and no session directory is created. Declare one of the two.

### E-CAP-021 — the harness needs a path or host the manifest does not allow { #e-cap-021 }

A `transport: process` capsule's process driver declares what its harness needs beyond what the
capsule's class gives every command — the host directories it reads and writes, and the hosts it
connects to — in `description.harness-needs` (see
[`murmur:driver`](wit-interfaces.md#process-harness-needs)). Each need is granted only where the capsule
manifest also allows it: a path by [`capabilities.harness.paths`](manifest.md#capabilities-harness),
a host by `capabilities.network.allow`. A need the manifest does not allow refuses the launch,
naming every such need and the manifest key that would allow it; nothing is spawned.

```text
error[E-CAP-021]: process driver 'local/the-driver@1.0.0' declares harness needs the capsule manifest does not allow: ~/.claude (read-write): no capabilities.harness.paths entry names it or an ancestor of it; api.anthropic.com:443: no capabilities.network.allow entry admits it
  hint: grant each path under capabilities.harness.paths (on this transport: process capsule) and each host under capabilities.network.allow — the harness reaches only what the manifest also allows, never more than the class gives every command
```

The same code also refuses:

- a `capabilities.harness` block on a capsule whose `inference.transport` is not `process` — the
  block reaches the process harness and nothing else;
- an allowed path that resolves to a refused location on this host — a system path, read-write
  over murmur's home `~/.murmur`, or inside the work folder — on the same terms as an operator
  `host_paths` entry;
- an allowed path that a symlink on its way leads outside the `capabilities.harness.paths` entry
  that allows it.

A path the manifest allows but that is absent on this host is reported `missing` and the launch
continues. `mur run --explain-scope` prints each need's status and exits `0`; `mur doctor` reports
a disallowed need here in its `Process harness` block.

### E-CAP-022 — an artifact imports `murmur:bus` that `code_mode.repl` does not name { #e-cap-022 }

[`murmur:bus`](wit-interfaces.md#bus) is linked only into the `runtime: tool` artifact
[`code_mode.repl`](manifest.md#code-mode) names. Any other artifact whose `murmur:*` imports name
package `murmur:bus`, at any version, is refused — a tool, a driver, a hook or a script capsule's
own component:

```text
error[E-CAP-022]: artifact 'local/bus-repl-copy' imports murmur:bus but is not the artifact code_mode.repl names
  hint: murmur:bus is linked only into the runtime: tool artifact code_mode.repl names — name this artifact in code_mode.repl, or use a build of it that does not import murmur:bus
```

| Where | What happens |
|---|---|
| `mur run` | Refused at launch, before the session starts |
| `mur doctor` | A coded error finding on the artifact's row in the Artifacts checklist |
| A mid-session [`pull-artifact`](runtime-provided-tools.md#pull-artifact) | Refused `not-fetched: [E-CAP-022] artifact '<name>' imports murmur:bus but is not the artifact code_mode.repl names`; nothing is installed |

The artifact `code_mode.repl` names, importing a `murmur:bus` version other than `0.1.0`, is
refused with [`E-WIT-LEVEL-001`](#e-wit-level-001) instead, as any artifact that does not fit the
served level.

### E-CAP-023 — a shell allow name a provider refuses as a tool name { #e-cap-023 }

Under `inference.transport: http`, each [`capabilities.shell.allow`](manifest.md#shell-allow) entry
is offered to the model as a tool under its own name, and the driver sends that name to the provider
as an API tool name. Anthropic accepts only names matching `^[a-zA-Z0-9_-]{1,128}$`, and OpenAI
accepts the same characters:

```text
error[E-CAP-023]: /home/ana/build-agent/murmur.yaml: capabilities.shell.allow[25] 'ld.bfd', capabilities.shell.allow[26] 'ld.lld' cannot be sent as a tool name under inference.transport: http; a provider accepts only tool names matching ^[a-zA-Z0-9_-]{1,128}$, so the first model call would be refused
  hint: remove these entries from capabilities.shell.allow, declare a code mode tool (code_mode.repl) with code_mode.tools_visible: false so the model is offered only that tool and these names are never sent, or run the capsule under inference.transport: process, where these names are not checked. murmur does not rename shell tools — see https://docs.murmur.nexus/reference/diagnostics/#e-cap-023
```

**Fires when:** the capsule's `inference.transport` is `http`, `code_mode.tools_visible` is not
`false`, and a `shell.allow` entry is empty, longer than 128 bytes, or holds any byte other than an
ASCII letter, an ASCII digit, `_` or `-`: `ld.bfd`, `ld.lld` and `g++` among them. The error names
the manifest, then every such entry once, in declaration order, with its index. A capsule installed
by name is named as `<scope>/<name>@<version>!/murmur.yaml`.

These capsules are not checked:

| Capsule | Why |
|---|---|
| [`code_mode.tools_visible: false`](manifest.md#code-mode) | The tool array holds only the code mode tool, plus `background-command` when `code_mode.detach_after_secs` is set, so no `shell.allow` entry is sent |
| `inference.transport: process` | The runtime serves the names to the harness, and the harness decides what the provider sees |
| A script capsule | It has no model |

| Surface | Outcome |
|---|---|
| `mur run`, `mur new`, `mur eval`, and every capsule `mur-roost` launches | Refused at staging, before any of the capsule's artifacts is resolved or pulled, before a session directory is created and before any request reaches the provider |
| `mur run --explain-scope` | Refused, by the same code |
| [`mur doctor`](cli.md#mur-doctor) | `error[E-CAP-023]`, followed by `` `mur run` will refuse this capsule ``; the rest of the checklist still runs, and `mur doctor` exits `1` |

**Why it is a refusal:** the provider answers the first model call that carries such a name with
HTTP 400, which the session reports as [`E-RUN-040`](#e-run-040) after it has started.

**What to do:** murmur does not rename shell tools. Pick one:

- Remove the entries from `capabilities.shell.allow`.
- Declare a [code mode](manifest.md#code-mode) tool in `code_mode.repl` and set
  `code_mode.tools_visible: false`. The model is offered only that tool, and the entries stay
  allowed without being sent: its programs can still run them. Use this for a toolchain that runs
  `ld.bfd` or `g++` underneath and so needs those entries under Landlock.
- Run the capsule under `inference.transport: process`.

## Conversation record errors

[`mur conversation`](cli.md#mur-conversation) acts on the
[record store](workdir.md#the-conversation-record) directly. Every refusal happens before
anything is written.

### E-CNV-001 — no such record or context { #e-cnv-001 }

`show`, `rm` and `truncate` name one context id, optionally narrowed with `--record`. Inside a
capsule folder, or with `--manifest`, `rm` and `truncate` look only in
[the capsule's record store](cli.md#conversation-capsule-scope). Nothing matching it is refused
naming what was looked for and where. For `show`, a context directory that
holds neither `conversation.jsonl` nor `harness-session.json` matches nothing:

```text
error[E-CNV-001]: no context 'ctx_nowhere' in any record under ~/.murmur/conversations/
  hint: `mur conversation ls` lists every record and context on this host
```

The capsule-folder form names the store and where it came from:

```text
error[E-CNV-001]: no context 'ctx_b1' under record store 'cap-a' in ~/.murmur/conversations/
  hint: record store 'cap-a' is the one /home/me/cap-a/murmur.yaml names; --record <NAME> acts on another
```

### E-CNV-002 — a context id is ambiguous across record stores { #e-cnv-002 }

A context id is unique inside one record store and nowhere else: two capsules can be handed the
same one, and two capsules can be pointed at one
[`context.record_store`](manifest.md#field-context). An id present under more than one store is
refused naming every store it is in, rather than guessing which conversation to show, delete or
rewrite. `rm` and `truncate` give it only outside a capsule folder with no `--manifest` and no
`--record`; [inside one](cli.md#conversation-capsule-scope) they look in one store:

```text
error[E-CNV-002]: context 'ctx_fixed' is present under 2 record stores: store-a, store-b
  hint: pass --record <NAME> to say which one, e.g. --record store-a
```

### E-CNV-003 — invalid `--keep` { #e-cnv-003 }

`mur conversation truncate --keep 0` is refused, because truncating a record to nothing is
[`mur conversation rm`](cli.md#mur-conversation-rm):

```text
error[E-CNV-003]: --keep must be at least 1
  hint: truncating a record to nothing is `mur conversation rm ctx_fixed`
```

### E-CNV-004 — truncation would break the record { #e-cnv-004 }

`mur conversation truncate` refuses a `--keep` whose kept messages fail the
[record check](observability-schemas.md#record-check-failed): most often a cut that keeps a tool
result and drops the tool call it answers. The message names the first fault's `check`, its
position among the kept messages and its tool call id, or `none`. The record is not changed.

```text
error[E-CNV-004]: keeping the newest 2 messages would leave orphaned_tool_result at index 0 (tool call c1)
  hint: nothing was changed; a --keep that starts the kept messages at a turn boundary avoids it
```

Pick a `--keep` that starts the kept messages at a user message.

### E-CNV-005 — `rm --all` names no capsule { #e-cnv-005 }

[`mur conversation rm --all`](cli.md#mur-conversation-rm-all) removes the conversations of one
capsule from one record store, and refuses when nothing names one: no `murmur.yaml` in the current
directory, no `--manifest` and no `--record`. No form of the command removes conversations from
more than one store. Nothing is read or removed.

```text
error[E-CNV-005]: mur conversation rm --all names no capsule: there is no murmur.yaml in the current directory and neither --manifest nor --record was given
  hint: run it in the capsule's folder, or pass --manifest <PATH> or --record <NAME>
```

### E-CNV-006 — the capsule is running { #e-cnv-006 }

`mur conversation rm --all` refuses while a session listed under `~/.murmur/running/` is running
with a capsule name equal to the capsule's or to the record store's: that session may be writing
to a conversation about to be removed. The message names the session and its process. Nothing is
removed.

```text
error[E-CNV-006]: capsule 'cap-a' is running as session ses_019f0193c7e07c3a9d5e1b2f4a6c8e01 (pid 41872) and may write to record store 'cap-a'; nothing was removed
  hint: `mur stop ses_019f0193c7e07c3a9d5e1b2f4a6c8e01` first
```

### E-CNV-007 — `rm --all` was not confirmed { #e-cnv-007 }

Without `--yes`, `mur conversation rm --all` prints its plan and asks on stderr. Any answer other
than `y` or `yes`, an empty line and end of input decline, and nothing is removed.

```text
error[E-CNV-007]: removing 4 conversations from record store 'cap-a' was not confirmed; nothing was removed
  hint: --yes skips the question
```

### A mark refused by the door { #mark-delivered-refusals }

A client's [`murmur.MarkDelivered`](agent-card.md#mark-delivered) call is refused with a JSON-RPC
error, not an `E-` code. Each leaves the record unchanged:

| Code | `reason` | Do this |
|---|---|---|
| `-31003` | `DELIVERED_NOT_A_PREFIX` | Send text from the start of the reply, as the client received it |
| `-31004` | `NOT_THE_LAST_REPLY` | Mark only the newest reply of a context, once its task has completed or been cancelled |
| `-31005` | `REPLY_HAS_NEWER_MESSAGE` | Mark before sending the context's next message |
| `-31006` | `REPLY_ALREADY_MARKED` | Nothing: the reply keeps its first mark |
| `-31007` | `CONVERSATION_NOT_RECORDED` | Run the capsule with a [conversation record](workdir.md#the-conversation-record) |

[Murmur errors](agent-card.md#murmur-errors) lists each with its metadata.

---

## Build lints

`mur build` checks the manifest and file set it is about to pack before it writes a byte of zip.
What it finds is reported two ways:

- **`E-BLD-NNN` errors** stop the build. No `.mur.zip` is written — not a partial one, not an
  empty one.
- **`W-BLD-NNN` warnings** go to stderr and the build completes. They flag a packaging mistake
  that still produces a working artifact.

Both classes are about *packaging*: what ends up inside the archive, and whether the runtime
will be able to launch it. They are distinct from the [`W-SEC-NNN`](#security-warnings)
warnings, which are about capability and enforcement posture.

### E-BLD-001 — invalid artifact name { #e-bld-001 }

```text
error[E-BLD-001]: invalid artifact name '<name>': <reason>
```

An artifact `name:` is its bare name. It becomes a filename (`<name>-<version>.mur.zip`), the tool
name the model calls and a directory in the local store, so it is held to the lowest common
denominator of all three:

- non-empty, at most 100 characters
- ASCII lowercase letters, digits and `-` only
- no leading or trailing `-`

Uppercase letters, spaces, `\` and `_` are rejected by the character rule. A `/` is refused on its
own, because the scope belongs to the source the artifact is installed from — see [Artifact names](../concepts/registry.md#artifact-names):

```text
error[E-BLD-001]: invalid artifact name 'ana/tool-x': an artifact's own name carries no scope, so it may not contain '/'
  hint: the scope belongs to the source the artifact is published from, not to the artifact: name it 'tool-x', and it installs as <owner>/tool-x from github.com/<owner> or as local/tool-x from its .mur.zip file
```

```yaml
name: my-tool        # ok
name: My Tool        # E-BLD-001
name: my_tool        # E-BLD-001
name: -my-tool       # E-BLD-001
name: ana/my-tool    # E-BLD-001
```

### E-BLD-002 — unsafe or colliding packed entry { #e-bld-002 }

```text
error[E-BLD-002]: requires_files entry '<entry>' has an unsafe path: <reason>
error[E-BLD-002]: requires_files entry '<entry>' is a symlink (<path>); declare the file it points to instead
error[E-BLD-002]: requires_files entries '<a>' and '<b>' both pack as the archive entry '<name>'
error[E-BLD-002]: requires_files entry 'murmur-build.json' packs as the archive entry 'murmur-build.json', which is reserved for mur build
error[E-BLD-002]: <path> is a symlink; a skill folder packs regular files only
error[E-BLD-002]: <folder>/murmur-build.json packs as the archive entry 'murmur-build.json', which is reserved for mur build
error[E-BLD-002]: skill source refused: <one of the two skill-folder messages above>
```

Every `requires_files:` entry must be a plain relative path to a real file inside the source
directory, and the entries must not collide once they are inside the archive:

- **No absolute paths.** `/etc/hosts` joined onto the source directory *is* `/etc/hosts`.
- **No `..` components.** This is the same rule a `.mur.zip` reader applies to an entry name it
  unpacks, applied at authoring time.
- **No symlinks.** The link is not followed: packing it would ship whatever it resolves to —
  plausibly from outside the source tree — under the declared name.
- **No two declarations claiming one archive entry.** The archive name is a rewrite of the
  declared path (`\` → `/`), so two distinct files can otherwise land in the same slot, where
  one silently overwrites the other on unpack.

- **No `murmur-build.json` at the archive root.** `mur build` writes that entry itself, with the
  artifact's [built-at WIT level](wit-levels.md#built-at-level). The same name at the root of a
  skill folder is refused too.

A skill folder built by [`mur build` skill packaging](cli.md#skill-packaging-skill), or installed
as a local `source:` directory, follows the same rules over every file it holds: no symlink
anywhere and no root `murmur-build.json`. What the Agent Skills standard asks of the folder is
[`E-BLD-009`](#e-bld-009).
The `skill source refused:` form is `mur run` refusing a local `source:` directory before any
workdir is created.

A `requires_files:` entry that redundantly names `murmur.yaml` is *not* a collision — it is
dropped before packing, and reported as [`W-BLD-001`](#w-bld-001) instead.

### E-BLD-003 — packed entry set is not a launchable payload { #e-bld-003 }

```text
error[E-BLD-003]: missing root .wasm file (expected capsule.wasm or one root *.wasm)
error[E-BLD-003]: multiple root .wasm files found: <names>
```

The artifact's `runtime:`/`execution:` resolve to a **wasm** artifact, but the entry set about
to be packed does not contain exactly one payload the runtime could select. `mur build` never
compiles anything, so a `.wasm` must already exist on disk *and* be declared in
`requires_files:`.
`mur run` and `mur doctor` apply the same check to a
[local tool folder](manifest.md#local-source-skills), with the message prefixed
`local tool '<name>' (<folder>): `.

The rule and the message are the runtime's own, so a build that passes this check cannot fail
payload selection at `mur run` time:

- exactly one root `*.wasm` entry → selected
- a root `capsule.wasm` → always selected, however many other root `*.wasm` entries exist
  (which is why that case is a warning, not an error — see [`W-BLD-002`](#w-bld-002))
- zero root `*.wasm` entries → `missing root .wasm file`
- two or more, none named `capsule.wasm` → `multiple root .wasm files found`

A `*.wasm` in a subdirectory is not a root entry and does not count. This check applies only to
wasm artifacts — static artifacts (`runtime: skill`, `execution: static`) are packed without it.

### E-BLD-004 — manifest declares a retired block name { #e-bld-004 }

```text
error[E-BLD-004]: murmur.yaml: field 'inference_auth' was renamed to 'upstream_auth'; this murmur reads only the new name
  hint: rename the block to upstream_auth: — an artifact published with inference_auth: is refused at launch with E-RUN-025
```

The artifact's `murmur.yaml` declares `inference_auth:`, the former name of the
[`upstream_auth:` block](manifest.md#upstream-auth). `mur build` refuses before writing the
`.mur.zip`, including when `upstream_auth:` is also declared. Rename the block; its fields are
unchanged.

### E-BLD-005 — malformed `models:` table { #e-bld-005 }

```text
error[E-BLD-005]: murmur.yaml: field 'models.glm-5.3.max_output_tokens' must be an integer from 1 to 4294967295
  hint: models: is a driver's table of model id to max_output_tokens and context_window, and optionally max_input_tokens (at most context_window), each an integer from 1 to 4294967295, and vision, a boolean; serves_only_listed_models is a boolean, true only on a driver whose models: table lists a model; tool_call_limit_secs is a whole number of seconds from 20 to 86400, only on a driver; a driver shipped with any of them malformed is refused at launch with E-RUN-052
```

`mur build` refuses before writing the `.mur.zip`, naming the field:

| `models:` | Field named |
|---|---|
| Not a mapping | `models` |
| An empty model id | `models` |
| Declared on an artifact whose `runtime` is not `driver` | `models` |
| An entry that is not a mapping | `models.<id>` |
| An entry missing `max_output_tokens` or `context_window` | `models.<id>.<key>` |
| A value that is not an integer from `1` to `4294967295` | `models.<id>.<key>` |
| A `max_input_tokens` above the entry's `context_window` | `models.<id>.max_input_tokens` |
| A `vision` that is not a boolean | `models.<id>.vision` |
| An entry holding any other key | `models.<id>.<key>` |
| `serves_only_listed_models` that is not a boolean | `serves_only_listed_models` |
| `serves_only_listed_models: true` on an artifact whose `runtime` is not `driver` | `serves_only_listed_models` |
| `serves_only_listed_models: true` with `models:` absent or empty | `serves_only_listed_models` |
| `tool_call_limit_secs` that is not a whole number from `20` to `86400` | `tool_call_limit_secs` |
| `tool_call_limit_secs` on an artifact whose `runtime` is not `driver` | `tool_call_limit_secs` |

The block's shape is in [`models:` block](manifest.md#driver-models), and what
`tool_call_limit_secs` does in [The bridged call bound](manifest.md#bridged-call-bound).

### E-BLD-006 — malformed `provider_tool:` block { #e-bld-006 }

```text
error[E-BLD-006]: murmur.yaml: field 'provider_tool.display_width' must be an integer from 1 to 65535
  hint: provider_tool: goes on a runtime: tool artifact and holds kind: computer with display_width and display_height, each an integer from 1 to 65535; a tool shipped with a malformed block is refused at launch with E-RUN-058
```

`mur build` refuses before writing the `.mur.zip`, naming the field:

| `provider_tool:` | Field named |
|---|---|
| Declared on an artifact whose `runtime` is `driver`, `hook` or `skill` | `provider_tool` |
| Not a mapping | `provider_tool` |
| No `kind`, a `kind` that is not a string, or a kind other than `computer` (the message lists the known kinds) | `provider_tool.kind` |
| A `display_width` or `display_height` missing, not an integer, or outside `1` to `65535` | `provider_tool.<key>` |
| Any other key | `provider_tool.<key>` |

The block's shape is in [`provider_tool:` block](manifest.md#provider-tool).

### E-BLD-007 — the manifest declares a native implementation { #e-bld-007 }

```text
error[E-BLD-007]: murmur.yaml: artifact 'nat-tool' declares implementation: native; murmur runs tools only as WASM components
  hint: a tool is a WASM component: build it for wasm32-wasip2, declare the .wasm in requires_files:, and remove the native declaration — a program the tool needs to run goes in the capsule's capabilities.shell.allow and is started through murmur:process
```

`mur build` refuses before writing the `.mur.zip`, naming the artifact and the field:

| Field | Accepts | `native` | Any other value |
|---|---|---|---|
| `implementation` | `wasm` | `E-BLD-007` | Invalid-type error naming `implementation`, expected `wasm` |
| `execution` | `wasm`, `static` | `E-BLD-007` | Invalid-type error naming `execution` |

A program a tool needs goes in the capsule's [`capabilities.shell.allow`](manifest.md#field-capabilities),
and the tool starts it through `murmur:process` — see
[Programs a WASM tool runs](containment.md#wasm-tool-programs). An already-built payload that
declares a native implementation is refused by `mur install` and `mur publish` with
[`E-REG-012`](#e-reg-012), and by a launch with [`E-RUN-061`](#e-run-061).

### E-BLD-008 — a `programs:` need named by host path { #e-bld-008 }

```text
error[E-BLD-008]: murmur.yaml: field 'programs.chromium.needs[2].program_folder' is '/home/someone/.fonts', an absolute host path; a need names what the program needs, never where a host keeps it
  hint: programs: goes on a runtime: tool artifact; each need names what the program needs, never where: library (a soname), file with beside (a file name beside a declared library), program_folder (relative to the program's folder), system (fonts or ca_bundle) or etc (a name under /etc) — see https://docs.murmur.nexus/reference/manifest/#artifact-programs
```

`mur build` refuses before writing the `.mur.zip`. The message names the program, the need's index,
the value and the reason; the forms are in [`programs:` block](manifest.md#artifact-programs):

| Need | Reason named |
|---|---|
| A value under `/proc` | `/proc is the runtime's rule` |
| Any other absolute path | `an absolute host path` |
| A value starting with `~` | `a home folder` |
| A value containing `$` | `an environment expansion` |
| A `..` component | `a path climbing with '..'` |
| An `etc` name equal to, beneath or holding an `/etc` credential location | `a credential location` |
| No form, or two forms | `a need holds exactly one form` |
| A key other than a form, `beside` and `packages` | the key, in the field name |
| `beside` naming no `library` of the same program | `names no library: entry` |
| A `system` other than `fonts` and `ca_bundle` | `not a system location` |
| The block on a `driver`, `hook` or `skill` artifact | `only valid on an artifact whose runtime is tool` |

A tool packed with such a block some other way is refused at launch with [`E-RUN-062`](#e-run-062).

### E-BLD-009 — a skill folder does not follow the Agent Skills standard { #e-bld-009 }

```text
error[E-BLD-009]: <path>/SKILL.md: <rule>
  hint: <what to change>
```

A skill is a folder that follows the [Agent Skills standard](https://agentskills.io/specification):
named for the skill, holding `SKILL.md` at its root, which opens with a front block. `mur build`
checks the folder before writing the `.mur.zip`, and `mur run` checks a local
[`source:` skill](manifest.md#local-source-skills) the same way before any workdir is created. The
front block rules are in [Skill packaging](cli.md#skill-packaging-skill).

| Rule in the message | Cause |
|---|---|
| `has no front block: …` | The text does not open with a line `---`, or no later line is `---` |
| `front block is not valid YAML: <error>` | The block does not parse, typically an unquoted value holding `: `. The hint: `quote a value that holds ': ', e.g. description: "Fill forms: use when …"` |
| `front block is not a YAML mapping of keys to values` | The block parses to something other than a mapping |
| `front block <key> is not a string` | `name`, `description` or `metadata.version` is a number, list or mapping |
| `front block has no name` | `name` is absent or empty |
| `front block name '<name>' may contain only lowercase letters, digits and '-'` | `name` holds another character, such as `PDF-helper` or `pdf_helper` |
| `front block name '<name>' may not start with '-'`, `… may not end with '-'` | `name` starts or ends with `-` |
| `front block name '<name>' may not contain '--'` | `name` holds `--` |
| `front block name '<name>' is <n> characters; a skill name is at most 64` | `name` is longer than 64 characters |
| `front block name '<name>' differs from the folder name '<folder>'` | `name` is not the folder's name, the last component of its canonical path. The hint: `set name: <folder>, or rename the folder to <name>` |
| `is not inside a folder, so front block name '<name>' has no folder name to match` | A `source:` names a `SKILL.md` at an installed package's root. The hint: `move SKILL.md into a folder named <name>` |
| `front block has no description` | `description` is absent, or empty after trimming |
| `front block description is <n> characters; a description is at most 1024` | `description` is longer than 1024 characters after trimming |
| `front block has no metadata.version` | `mur build` only: `metadata.version` is absent |
| `front block metadata.version '<version>' is not a semver version: <error>` | `mur build` only: the version is not semver, such as `1.2` |

The folder itself breaks the standard in three more ways:

```text
error[E-BLD-009]: <path>/skill.md: a skill's file is named SKILL.md, exactly
  hint: rename skill.md to SKILL.md
error[E-BLD-009]: <path>/murmur.yaml: a skill folder holds no murmur.yaml beside SKILL.md
  hint: a skill's name, description and version go in the SKILL.md front block; delete murmur.yaml
error[E-BLD-009]: <path>/murmur.yaml declares runtime: skill; a skill is built from a folder holding SKILL.md, not from murmur.yaml
```

| Message | Cause |
|---|---|
| `a skill's file is named SKILL.md, exactly` | A root file whose name lowercases to `skill.md` is not `SKILL.md`, such as `skill.md` or `Skill.md`, including beside a `SKILL.md`; or a `source:` names such a file |
| `a skill folder holds no murmur.yaml beside SKILL.md` | A `murmur.yaml`, in any casing, sits at the root beside `SKILL.md` |
| `declares runtime: skill; …` | `mur build` was run on a folder holding a `murmur.yaml` declaring `runtime: skill` and no `SKILL.md` |

A `SKILL.md`, `skill.md` or `murmur.yaml` in a subfolder is a supporting file and is not checked.
Nothing is written.

**What to do:** follow the hint. A skill's name, description and version live in its front block:

```yaml
---
name: pdf-helper
description: Fill PDF forms. Use when a task hands you a PDF form to complete.
metadata:
  version: "1.0.0"
---
```

### E-BLD-010 — malformed `auth:` block { #e-bld-010 }

```text
error[E-BLD-010]: murmur.yaml: field 'auth.methods[0].credential' must name the variable that holds the credential, never the credential itself: an upper-case letter, then upper-case letters, digits or underscores
  hint: auth: holds requirement (required, optional or none) and, unless it is none, methods: each with kind (api_key, oauth2 or env_token), credential (the upper-case name of the variable holding it, required on api_key and oauth2), an optional https endpoint, scopes, expires and supplied_by on oauth2 only, https authorize_url and token_url (required) and authorize_params on an oauth2 method with supplied_by: gateway only, and a note of at most 200 characters; the runtime never reads the block — see https://docs.murmur.nexus/reference/manifest/#artifact-auth
```

`mur build` refuses before writing the `.mur.zip`, naming the field.

| `auth:` | Field named |
|---|---|
| Not a mapping, an empty `auth:` included | `auth` |
| No `requirement`, or one other than `required`, `optional` and `none` | `auth.requirement` |
| `methods` present under `requirement: none`, an empty list included | `auth.methods` |
| `methods` absent, empty or not a list under `required` or `optional` | `auth.methods` |
| A method that is not a mapping | `auth.methods[<i>]` |
| No `kind`, or one other than `api_key`, `oauth2` and `env_token` (the message lists the known kinds) | `auth.methods[<i>].kind` |
| No `credential` on `api_key` or `oauth2`, or one that is not an upper-case variable name | `auth.methods[<i>].credential` |
| An `endpoint` that is not written as `https://`, or `http://` to `127.0.0.1`, `[::1]` or `localhost`; or has no host, or holds whitespace, a control character or a backslash, or carries user information, a query or a fragment | `auth.methods[<i>].endpoint` |
| `scopes`, `expires` or `supplied_by` on a method that is not `oauth2` | `auth.methods[<i>].<key>` |
| `scopes` not a list of non-empty strings | `auth.methods[<i>].scopes` or `auth.methods[<i>].scopes[<j>]` |
| `expires` not a boolean | `auth.methods[<i>].expires` |
| `supplied_by` other than `controller` and `gateway` | `auth.methods[<i>].supplied_by` |
| `authorize_url`, `token_url` or `authorize_params` on a method that is not `oauth2` with `supplied_by: gateway` | `auth.methods[<i>].<key>` |
| `supplied_by: gateway` without `authorize_url` or `token_url` | `auth.methods[<i>].authorize_url` or `auth.methods[<i>].token_url` |
| An `authorize_url` or `token_url` that is not written as `https://`, `http://` to a loopback host included, or breaks the other `endpoint` rules | `auth.methods[<i>].authorize_url` or `auth.methods[<i>].token_url` |
| `authorize_params` not a mapping, or a key that is not lowercase letters and `_` or is one `mur auth login` sets itself (`client_id`, `redirect_uri`, `response_type`, `scope`, `state`, `code_challenge`, `code_challenge_method`) | `auth.methods[<i>].authorize_params` |
| An `authorize_params` value that is not a string or holds a control character | `auth.methods[<i>].authorize_params.<key>` |
| A `note` over 200 characters or holding a control character | `auth.methods[<i>].note` |
| Any other key | `auth.<key>` or `auth.methods[<i>].<key>` |

The block's shape is in [`auth:` block](manifest.md#artifact-auth). A correct block for each kind
of artifact is in [How to declare how an artifact authenticates](../how-to/declare-artifact-auth.md).

### E-BLD-011 — `auth:` names a key the manifest never says how to send { #e-bld-011 }

```text
error[E-BLD-011]: murmur.yaml: field 'auth.methods[0].kind' is 'api_key', a key the credential gateway presents, and the manifest has no 'upstream_auth' block saying how; a capsule entry that gives this artifact a 'gateway:' is refused at launch with E-RUN-025
  hint: add an upstream_auth: block naming the header and a value template holding {key}, or, if the artifact reads the token from its own environment, declare the method as kind: env_token — see https://docs.murmur.nexus/reference/manifest/#upstream-auth
```

The artifact's [`auth:` block](manifest.md#artifact-auth) says it needs a key the credential
gateway presents, and its `murmur.yaml` has no [`upstream_auth:` block](manifest.md#upstream-auth)
naming the header the key goes in. A capsule entry that gives the artifact a `gateway:` is refused
at launch with [`E-RUN-025`](#e-run-025), so that method could never be satisfied. `mur build`
refuses before writing the `.mur.zip`.

| `auth:` | Without `upstream_auth:` |
|---|---|
| `requirement: required` or `optional`, with a method of `kind: api_key` or `kind: oauth2` | Refused, naming the first such method's `auth.methods[<i>].kind` |
| `requirement: required` or `optional`, with only `kind: env_token` methods | Builds: the artifact reads that token from its own environment |
| `requirement: none` | Builds |

Fix it in one of two ways:

- Add an `upstream_auth:` block with the `header` the upstream reads and a `value` template
  holding `{key}`.
- If the artifact reads the token from its own environment, declare the method as
  `kind: env_token`.

Both blocks together, for an API key and for an OAuth token, are in
[How to declare how an artifact authenticates](../how-to/declare-artifact-auth.md).

### E-BLD-012 — a roster member's folder cannot be packed { #e-bld-012 }

```text
error[E-BLD-012]: roster member 'lead' (source ../lead) cannot be packed: its folder is outside the roster folder
  hint: keep each source: member folder inside the roster folder, with no artifacts of its own named by source:, and run `mur install` in the member's folder so its murmur.lock pins what its murmur.yaml declares
```

**Fires when** `mur build` packs a [roster folder](roster.md#published-roster) and one of its
`source:` members cannot travel in the archive. Nothing is written.

| Message ends | What to do |
|---|---|
| `its folder is outside the roster folder` | Move the member's folder inside the roster folder, and name it with a path that stays inside. A link leading out is refused too |
| `it names the roster folder itself` | Give the member a folder of its own below the roster folder |
| `its folder holds no murmur.yaml` | Put the capsule's `murmur.yaml` in the folder |
| `its folder holds no murmur.lock pinning what its murmur.yaml declares` | Run `mur install` in the member's folder |
| `its murmur.lock pins no '<artifact>'` or `pins '<artifact>' at <v>` | Run `mur install` in the member's folder again |
| `its artifact '<name>' declares a source: folder` | Publish that artifact and pin it by version: no other machine has the folder |
| `mur build of its folder refuses it: …` | Fix what `mur build` of that folder alone reports |

### E-BLD-013 — a preset folder given to `mur build` { #e-bld-013 }

```text
error[E-BLD-013]: preset-review/murmur.yaml declares runtime: preset; a preset is packed by nexus, not by mur build
  hint: a preset is packed by nexus; publish or install the .mur.zip nexus writes
```

**Fires when** `mur build` is given a folder whose `murmur.yaml` declares `runtime: preset`.
Nothing is written. Pack the folder with nexus, then `mur publish` or `mur install` the archive it
writes — see [Presets](installing-artifacts.md#presets).

### W-BLD-001 — declaration names a reserved archive entry { #w-bld-001 }

```text
warning[W-BLD-001]: requires_files entry '<entry>' names the reserved archive entry '<name>', which mur build already packs
```

Two root entries have a fixed meaning inside a `.mur.zip`: `murmur.yaml` is seeded by the
packer itself, and `capsule.wasm` is the payload the runtime prefers over every other root
`*.wasm`. Declaring `murmur.yaml` in `requires_files:` packs nothing extra — the entry is
deduplicated away and the artifact is byte-identical without it.

Remove the declaration.

### W-BLD-002 — `capsule.wasm` shadows another root payload { #w-bld-002 }

```text
warning[W-BLD-002]: root 'capsule.wasm' is always selected as the payload, so <names> ships but never runs
```

The artifact carries a root `capsule.wasm` *and* at least one other root `*.wasm`. The build
succeeds — `capsule.wasm` makes payload selection unambiguous — but the other file is shipped
and never executed.

Keep exactly one root `*.wasm`: drop `capsule.wasm`, or rename the payload you meant to run.

### W-BLD-003 — compiled artifact packages build inputs { #w-bld-003 }

```text
warning[W-BLD-003]: compiled artifact packages build inputs: <names>
```

A wasm artifact declares an obvious build input in `requires_files:` — `Cargo.toml`,
`Cargo.lock`, a `*.rs` file, or anything under a `target/` path. A compiled artifact ships its
payload, not the sources it was built from, so this is almost always a stray declaration.

Static artifacts (`runtime: skill`) are exempt: their files *are* their content.

### W-BLD-004 — the artifact takes a key and does not declare it { #w-bld-004 }

```text
warning[W-BLD-004]: the artifact takes a key through 'upstream_auth:' and declares no 'auth:' block, so a registry shows nothing about the credential it needs
```

The artifact's `murmur.yaml` has an [`upstream_auth:` block](manifest.md#upstream-auth), so it
takes a key through the credential gateway, and no [`auth:` block](manifest.md#artifact-auth)
naming that key. The build completes; a registry and anyone reading the packed manifest see
nothing about which credential to supply.

Add an `auth:` block naming the requirement, the method's kind and the credential's variable
name. For an upstream that takes no key, write `auth: { requirement: none }`.

| `murmur.yaml` | `mur build` |
|---|---|
| `upstream_auth:` and no `auth:` | Warns |
| `upstream_auth:` beside `auth: { requirement: none }` | Silent |
| `upstream_auth:` beside a well-formed `auth:` | Silent |
| `upstream_auth:` beside a malformed `auth:` | Refused with [`E-BLD-010`](#e-bld-010) alone |
| Neither block | Silent |

The warning reads only whether each top-level key is present: an `upstream_auth:` that is present
and malformed still counts, and is refused at launch with [`E-RUN-025`](#e-run-025).

Which `auth:` block to add for each kind of artifact is in
[How to declare how an artifact authenticates](../how-to/declare-artifact-auth.md).

---

## Deploy warnings

[`mur deploy run`](cli.md#mur-deploy-run) prints these on stderr. The deploy continues and the
capsule starts.

| Code | Printed |
|---|---|
| [`W-DEPLOY-001`](#w-deploy-001), [`W-DEPLOY-002`](#w-deploy-002) | After the target has been asked to compile the uploaded artifacts; see [Precompile on the target](cli.md#deploy-precompile) |
| [`W-DEPLOY-003`](#w-deploy-003) | After the manifest is read, before the deploy connects to the target |
| [`W-DEPLOY-004`](#w-deploy-004) | While the capsule's port is opened on the target, when `ufw` fails |
| [`W-DEPLOY-005`](#w-deploy-005) | Before the capsule starts, when the target's `mur run` does not take `--port` (for a port the OS assigns) or `--door-key-file` (for an authenticated capsule); printed with the deploy's other warnings once it succeeded, once per missing flag |

### W-DEPLOY-001 — the target did not precompile { #w-deploy-001 }

Two forms:

```text
warning[W-DEPLOY-001]: the target did not precompile (error: unrecognized subcommand 'precompile'); the capsule compiles its artifacts on its first launch
warning[W-DEPLOY-001]: the target could not precompile tool-echo@1.0.0; the capsule compiles it on its first launch
```

| Form | Cause | Fix |
|---|---|---|
| `did not precompile (<error>)` | The target's `mur` printed no [`mur precompile`](cli.md#mur-precompile) report. The parenthesis quotes the first line it printed on stderr: `unrecognized subcommand 'precompile'` means the target runs a `mur` release older than the command; an SSH error means the command never ran | Set [`deploy.mur_version`](manifest.md#field-deploy) in the manifest to a release that has `mur precompile`, or pass `--mur-binary` |
| `could not precompile <name@version>, …` | The report names those artifacts `failed`: the payload is not a `.mur.zip`, has no `murmur.yaml` that parses, or its WASM does not compile on the target | Rebuild or re-publish the artifact. An artifact whose WASM does not compile also fails the capsule's launch |

The capsule's first launch compiles what the target did not, taking as long as a launch with
`--no-precompile`.

### W-DEPLOY-002 — the target's decompression ceiling differs { #w-deploy-002 }

```text
warning[W-DEPLOY-002]: the artifact decompression ceiling is 524288000 bytes on this machine and 600000000 bytes on the target; the capsule runs, warm, under the target's value. To align them, pass --env MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES=524288000
```

The target's `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES` — the value in the deploy's `.env`, or the
default — is not this machine's. The target compiled and the capsule runs under the target's value,
so the first launch is still warm, but an artifact that extracts here may be refused there, or the
reverse. To run under this machine's value, pass the `--env` the warning gives.

### W-DEPLOY-003 — the deployed capsule will end on its own { #w-deploy-003 }

Two forms:

```text
warning[W-DEPLOY-003]: the deployed capsule will end on its own: under lifecycle task_acceptance: single, after_task: exit (the defaults) it waits 30 s (MURMUR_A2A_TIMEOUT_SECS) for a first task, ends if none arrives, and ends after the first task it runs. To keep it serving, declare lifecycle: task_acceptance: queue, after_task: sleep; for a capsule meant to end, pass --allow-exit (https://docs.murmur.nexus/reference/diagnostics/#w-deploy-003)
warning[W-DEPLOY-003]: the deployed capsule will end on its own: under lifecycle task_acceptance: none, after_task: exit its door takes no task, so it ends after its workdir task, or at once without one. To keep it serving, declare lifecycle: task_acceptance: queue, after_task: sleep; for a capsule meant to end, pass --allow-exit (https://docs.murmur.nexus/reference/diagnostics/#w-deploy-003)
```

The manifest's [`lifecycle.task_acceptance`](manifest.md#lifecycle-task-acceptance) and
[`lifecycle.after_task`](manifest.md#lifecycle-after-task), with their defaults applied, end the
deployed capsule without anyone asking. `(the defaults)` marks a manifest with no `lifecycle:`
block. A capsule with no `inference:` block is never warned about.

| Lifecycle | Cause | Fix |
|---|---|---|
| `task_acceptance: single` or `queue`, any `after_task` but `queue` with `sleep` | The capsule waits its [idle timeout](manifest.md#idle-timeout) for a first task and ends if none arrives. It ends after its first task: `single` always does, and `after_task: exit` does under `queue`. The seconds are the deploy's `MURMUR_A2A_TIMEOUT_SECS`, from `--env` or the `.env` it uploads, else `30` | Declare `lifecycle:` with `task_acceptance: queue` and `after_task: sleep` |
| `task_acceptance: none` | The capsule's door takes no task. It runs a `task.md` or `input.txt` from the uploaded workdir and ends, or ends at once without one | Declare `lifecycle:` with `task_acceptance: queue` and `after_task: sleep` |

For a capsule meant to end on its own, pass [`--allow-exit`](cli.md#mur-deploy-run) to skip the
warning.

### W-DEPLOY-004 — ufw did not open the port { #w-deploy-004 }

```text
warning[W-DEPLOY-004]: ufw did not open port 9000 on 1.2.3.4: ERROR: Could not load logging rules; when ufw is active on 1.2.3.4 it drops connections to the capsule until `ufw allow 9000/tcp` is run there as root
```

| Cause | Fix |
|---|---|
| `ufw status` or `ufw allow <port>/tcp` exited non-zero on the target; the warning quotes its first line | Run `ufw allow <port>/tcp` on the target as root. A target whose `ufw` is inactive forwards the port without it |

The capsule is running and recorded, and the deploy exits `0`. A target whose `ufw` is not
installed or not active skips the step and prints nothing. See the port steps of [`mur deploy run`](cli.md#mur-deploy-run).

### W-DEPLOY-005 — the target's mur cannot keep the port or the tokens { #w-deploy-005 }

```text
warning[W-DEPLOY-005]: the target's mur (--mur-binary ./mur-0.13) does not accept `mur run --door-key-file`, so the capsule's door tokens are not kept across a restart: after a crash or a reboot it mints new ones and every token read before stops working; pass a --mur-binary whose `mur run` takes --door-key-file
```

The warning names the target's `mur`: its `--mur-binary` path, or the downloaded release and
platform.

| Cause | What changes at a restart or a reboot | Fix |
|---|---|---|
| The OS assigns the capsule's port (no `--port`, no [`network.internal_port`](manifest.md#field-network)), and the target's `mur run` takes no `--port` | The capsule binds a new port, which the port forwarding does not reach | Pass a `--mur-binary` whose `mur run` takes `--port`, or deploy with `--port` or `network.internal_port` |
| The manifest declares [`network.authentication`](manifest.md#field-network-authentication), and the target's `mur run` takes no `--door-key-file` | The capsule mints new door tokens; every token read before is refused | Pass a `--mur-binary` whose `mur run` takes `--door-key-file` |

The capsule is running and recorded, and the deploy exits `0`; its service leaves the flag out. See
[The capsule's service](cli.md#deploy-service).

---

## Config errors

### E-CFG-003 — a config file's `registry:` section cannot be used { #e-cfg-003 }

`mur install` and `mur deploy` build each scope's [source](installing-artifacts.md#sources-and-scopes)
from the `registry:` section of every config file they read, and refuse a section they cannot use,
naming the file. Every command that checks [allowed scopes](config.md#allowed-scopes) — `mur
search`, `mur doctor`, `mur new` and a launch whose capsule pulls from sources too — refuses a
`registry.scopes` it cannot use. Nothing is requested or written.

```text
error[E-CFG-003]: /home/ana/.murmur/config.yaml sets registry.default, which this mur no longer reads: each scope has exactly one source, so there is no first source to choose
  hint: delete registry.default; a source is one registry.sources entry, `- repo: <owner>/<repo>` with an optional `token:`; it serves the scope named by its owner, and the murmur scope is always served by murmur-nexus/murmur-artifacts
```

| Message names | Fix |
|---|---|
| `sets registry.default` | Delete the key |
| `registry.sources[N] sets name:`, `type:` or `url:` | Delete those keys and keep `repo:` and `token:` |
| `registry.sources[N] names no repo` | Add `repo: <owner>/<repo>` |
| `repo '…' is not a GitHub repository written <owner>/<repo>` | Write the repository as `<owner>/<repo>` |
| `repo '…' claims the reserved scope '…'` | Remove the entry: no owner can claim a [reserved scope](../concepts/registry.md#reserved-scopes). Only `murmur-nexus/murmur-artifacts` serves `murmur`, and an entry naming it may only set its `token:` |
| `repo '…' names no usable scope` | The owner is not a valid scope; name another repository |
| `registry.sources[N] (…) and registry.sources[M] (…) both serve scope '…'` | Keep one of them |
| `registry.scopes.allow[N] is 'local'` | Remove the entry: a `local/` artifact is never fetched |
| `registry.scopes.allow[N] '…' is not a scope` | Write the scope in lowercase letters, digits and `-` |
| `sets registry.scopes with no allow list` | Add `allow:` under `scopes:`, `[]` for no scope |
| `/etc/murmur/config.yaml cannot be used` | Leave only `registry:` › `scopes:` › `allow:` in that file |

### E-CFG-004 — a `host_paths` entry cannot be used { #e-cfg-004 }

[`host_paths:`](config.md#host-paths) is read from `~/.murmur/config.yaml` only, and `mur run`
refuses an entry it cannot honour rather than launch without it. The refusal names the entry's
index, its path as written, the directory it resolves to when it has one, and the reason. Nothing
is staged. `mur run --explain-scope` refuses the same entries, and `mur doctor` prints each as an
error, continues, and exits `1`.

```text
error[E-CFG-004]: ~/.murmur/config.yaml: host_paths[1] (~/tools, resolved to /home/ana/tools): is read-write over /home/ana/tools/bin, a folder this session may run /home/ana/tools/bin/fmt from, so the capsule could rewrite what it runs; at scoped nothing prevents that. Name a folder that does not contain it, make the entry `access: read`, or declare containment: sealed, which binds it read-only
```

| Message names | Why it is refused | Fix |
|---|---|---|
| `<cwd>/.murmur/config.yaml sets host_paths:` | Only the operator's global config lends a host folder; a project file holding the key at all, `host_paths: []` included, is refused by every command that reads the config | Move the entries to `~/.murmur/config.yaml` |
| `the entry has no path`, `access is required`, `access '…' is neither` | Every entry needs both keys, and `access` has no default. An unquoted `path: ~` is YAML's null, so it reads as no path | Write `path:` (a bare `~` must be quoted, `"~"`) and `access: read` or `access: read-write` |
| `is relative` | Only `/…`, `~` and `~/…` are understood; `~user` and `$VAR` are not expanded | Write the absolute path |
| `names /`, `resolves to /` | The whole host filesystem is not a folder | Name the folder the capsule needs |
| `does not exist`, `is not a directory` | An entry names an existing folder | Create the folder, or fix the path |
| `lies under /usr` (or `/bin`, `/sbin`, `/lib*`, `/etc`, `/proc`, `/sys`, `/dev`, `/tmp`) | A composed root carries its own copy of these or replaces them, and the private `/tmp` replaces `/tmp`, so the entry would not reach the host's folder on every tier | Name a folder outside them |
| `is read-write over murmur's own home` | `~/.murmur` holds this file, whose `host_paths` and `containment` grant every later session, and every session's records; a capsule that could write it would widen what the next capsule gets | Name a folder that does not contain `~/.murmur`, or use `access: read` on a folder beneath it that does not contain `~/.murmur/keys`, such as `~/.murmur/records` |
| `is or contains …/.murmur/keys, which holds the record-seal key` | `~/.murmur/keys` holds the [record-seal key](containment.md#record-seal-key) that signs every session's records; no capsule may reach it at any access, so `~/.murmur` itself and the whole home folder are refused too | Name a narrower folder that does not contain it, such as `~/.murmur/records` or a project folder |
| `lies inside the work folder` | The capsule already reaches its work folder read-write, so a `read` entry there would not be read-only | Remove the entry |
| `names the same directory as`, `resolves to the same directory as` | One directory, one entry | Keep one entry |
| `is read-write inside …, a folder this session may run … from` | On `sealed` the folder's read-only bind would hide the entry; on `scoped` the capsule could write a file there and run it | Name a folder outside it, or use `access: read` |
| `is read-write over …, a folder this session may run … from` | At `scoped` nothing keeps the capsule from rewriting a binary it may run in place. Refused at `scoped` only: `sealed` binds that folder read-only on top of the entry | Name a folder that does not contain it, use `access: read`, or declare `containment: sealed` |

### E-CFG-005 — a project config chooses unconfined { #e-cfg-005 }

Only the operator chooses the [unconfined stance](containment.md#unconfined): `containment:
unconfined` is read from `~/.murmur/config.yaml` alone. A project's `.murmur/config.yaml` saying
it is refused, naming the file, by every command that reads the config.

```text
error[E-CFG-005]: /home/ana/project/.murmur/config.yaml says containment: unconfined, which a project config cannot choose
  hint: only the operator chooses unconfined, with `mur run --unconfined` or `containment: unconfined` in ~/.murmur/config.yaml; remove the key or name a floor (advisory, scoped, sealed)
```

### E-CFG-006 — a `mur config set` value its key cannot hold { #e-cfg-006 }

[`mur config set`](cli.md#mur-config-set-key-value) checks the value before it writes the config
file. A value the key cannot hold is refused, naming the key, and the file is left as it was.
`spend.machine_tokens_per_day` quotes the value; an `oauth.<NAME>.<field>` key never does.

```text
error[E-CFG-006]: spend.machine_tokens_per_day must be a positive whole number of tokens, not '1.5'
  hint: give a whole number above 0 with no separators, such as 20000000 — see https://docs.murmur.nexus/reference/diagnostics/#e-cfg-006
```

| Key | Accepted value | Fix |
|---|---|---|
| [`spend.machine_tokens_per_day`](config.md#spend) | A whole number from `1` to `18446744073709551615`, digits only | Give the ceiling as digits, such as `20000000`. To remove the ceiling, delete the key from the file |
| [`oauth.<NAME>.<field>`](config.md#oauth) | What the loader accepts for that field, under an entry name that is a credential name; the message gives the field's rule | Give a value that follows the rule in the [`oauth:` table](config.md#oauth) |

### E-CFG-007 — an `oauth:` entry cannot be used { #e-cfg-007 }

`mur run`, `mur doctor`, `mur search` without `--index`, `mur beta list` and `mur auth` check the
[`oauth:` section](config.md#oauth) of `~/.murmur/config.yaml` before they use the config, and
refuse the first entry that cannot be used. The message names the file, the entry and the field,
never a value from the entry. `mur config set` and `mur beta enable` still load and rewrite the
file, keeping the entry. While the entry stands, beta gating reads as no beta feature
enabled.

```text
error[E-CFG-007]: /home/ana/.murmur/config.yaml: oauth.GOOGLE_CALENDAR_TOKEN.client_secret: must be a ${NAME} reference to a credential, never the secret itself
  hint: write `client_secret: ${NAME}` in /home/ana/.murmur/config.yaml and keep the secret itself under credentials.NAME in that file or in the environment variable NAME — see https://docs.murmur.nexus/reference/diagnostics/#e-cfg-007
```

| Message names | Why it is refused | Fix |
|---|---|---|
| `oauth: the section must be a map`, `oauth: an entry name must be a credential name` | `oauth:` is a map of credential names to entries; a key is a number or another non-string | Write one `NAME:` key per credential |
| `oauth.<NAME>: an entry name must be a credential name` | An entry name is an uppercase letter, then uppercase letters, digits and underscores | Rename the entry to the `NAME` the manifest's `gateway.api_key: ${NAME}` uses |
| `oauth.<NAME>: an entry's keys must be strings` | A key inside the entry is a number or another non-string | Remove the key |
| `oauth.<NAME>: the entry must be a map` | An entry holds `token_url`, `client_id` and the optional keys | Write the entry as a map |
| `oauth.<NAME>.<key>: unknown key` | An entry holds `token_url`, `client_id`, `client_secret`, `scopes`, `authorize_url` and `authorize_params` only | Remove the key |
| `oauth.<NAME>.token_url` | Missing, not an `https` URL (or `http` to `localhost`, `127.0.0.0/8` or `::1`), or holding a user name, password, query, fragment, whitespace or control character | Write the token endpoint as a plain `https` URL |
| `oauth.<NAME>.client_id` | Missing, empty, blank, holding a control character, or not a string | Write the client ID; quote one YAML reads as a number |
| `oauth.<NAME>.client_secret` | Not exactly `${NAME}`: the secret itself, a bare name, `$NAME` or a lowercase name. `mur config get -g` refuses to print such a value | Write `client_secret: ${NAME}` and keep the secret under [`credentials:`](config.md#credentials) or in the environment variable `NAME` |
| `oauth.<NAME>.scopes`, `oauth.<NAME>.scopes[<i>]` | Not a list, or an item that is not a string, is empty or holds whitespace or a control character | Write one scope per list item |
| `oauth.<NAME>.authorize_url` | Not an `https` URL (or `http` to `localhost`, `127.0.0.0/8` or `::1`), or holding a user name, password, query, fragment, whitespace or control character | Write the authorize page as a plain `https` URL; its parameters go under `authorize_params` |
| `oauth.<NAME>.authorize_params`, `oauth.<NAME>.authorize_params.<key>` | Not a map; a key that is not lowercase letters and underscores, or is one `mur auth login` sets itself (`client_id`, `redirect_uri`, `response_type`, `scope`, `state`, `code_challenge`, `code_challenge_method`); a value that is not a string or holds a control character | Write one lowercase key per parameter, and quote a value YAML reads as a number or a boolean |

---

## Sign-in errors

[`mur auth`](cli.md#mur-auth) refusals. Each names the credential and the step, never a token,
code, verifier, `state` or client secret, and none writes or changes a state file.

### E-AUTH-001 — the credential cannot be used for this command { #e-auth-001 }

```text
error[E-AUTH-001]: oauth.GOOGLE_CALENDAR_TOKEN has no authorize_url, the page mur auth login sends the browser to
  hint: set it with `mur config set -g oauth.GOOGLE_CALENDAR_TOKEN.authorize_url <url>`, or sign in another way and pipe the refresh token into `mur auth import GOOGLE_CALENDAR_TOKEN` — see https://docs.murmur.nexus/reference/diagnostics/#e-auth-001
```

| Message names | Fix |
|---|---|
| `the name given is not a credential name` | Give the `NAME` of an `oauth.NAME` entry: an uppercase letter, then uppercase letters, digits and underscores |
| `has no oauth.NAME entry` | Add one with `mur config set -g oauth.NAME.token_url <url>` and `mur config set -g oauth.NAME.client_id <id>` |
| `has no authorize_url` (`mur auth login`) | `mur config set -g oauth.NAME.authorize_url <url>` |
| `client_secret names REF, which is set neither` (`mur auth login`) | `mur config set -g credentials.REF <secret>`, or export `REF` |
| `the client id it needs is missing` (`mur auth login --artifact`) | Register an app with the provider, then run the command again with `--client-id <client id>` |
| `--client-id` and a rule (`mur auth login --artifact`) | Give the client id the provider gave, non-empty and with no control character |
| `--client-id differs from oauth.NAME.client_id` (`mur auth login --artifact`) | Leave `--client-id` out to sign in with the entry as it is, or change the entry with `mur config set -g oauth.NAME.client_id <client id>` |

### E-AUTH-002 — the sign-in redirect failed the check { #e-auth-002 }

The first request to reach `mur auth login`'s listener decides the login. It must be
`GET /callback` with exactly one `state`, the one this login sent. Anything else ends the login,
and the browser gets a `400` page.

| Message names | Cause |
|---|---|
| `its method is not GET`, `its path is not /callback`, `its request is not HTTP` | Another program, or another page, reached the port first |
| `it carries no state`, `more than one state`, `its state is not the one this sign in sent` | The redirect belongs to another sign in, or was altered |

Run `mur auth login NAME` again and finish the sign in in the browser it prints the URL for.

### E-AUTH-003 — no sign-in redirect arrived in time { #e-auth-003 }

No request reached the listener within `--timeout` seconds (default `300`). Run
`mur auth login NAME` again and open the URL before it times out, or give a longer `--timeout`. On
another machine, forward the port first, for example `ssh -L <port>:127.0.0.1:<port>` with a fixed
`--port`.

### E-AUTH-004 — the provider refused or did not complete the sign in { #e-auth-004 }

```text
error[E-AUTH-004]: the token endpoint at oauth2.googleapis.com did not complete the sign in for GOOGLE_CALENDAR_TOKEN: its answer holds no refresh token, so mur could not renew the access token
  hint: many providers send a refresh token only when the authorize request asks for one: for Google, run `mur config set -g oauth.GOOGLE_CALENDAR_TOKEN.authorize_params.access_type offline` and `mur config set -g oauth.GOOGLE_CALENDAR_TOKEN.authorize_params.prompt consent`, then `mur auth login GOOGLE_CALENDAR_TOKEN` again — see https://docs.murmur.nexus/reference/diagnostics/#e-auth-004
```

| Message names | Fix |
|---|---|
| `the redirect carries the error <code>` | The provider refused the sign in, for example `access_denied` when consent was declined. The code is shown when it is letters, digits, `_`, `.` and `-`, up to 64 characters; the provider's description never is |
| `the redirect carries no authorization code`, `more than one authorization code` | Sign in again |
| `it answered HTTP <status>`, with the provider's error code when it sent one | Check the entry's `token_url`, `client_id` and `client_secret` |
| `it could not be reached` | Check that the token endpoint answers from this machine |
| `its answer holds no access token` | Check the entry against the provider's documentation |
| `its answer holds no refresh token` | Set the `authorize_params` the provider needs to send one, such as Google's `access_type: offline` and `prompt: consent` |

### E-AUTH-005 — `mur auth import` input is not one refresh token { #e-auth-005 }

`mur auth import` reads one refresh token from standard input, with at most one trailing `\n` or
`\r\n`. Input that is empty, not UTF-8, longer than 16 KiB, or holding whitespace or a control
character is refused, quoting nothing of it. Pipe exactly one token:

```bash
printf '%s\n' "$TOKEN" | mur auth import NAME
```

### E-AUTH-006 — `--artifact` finds no sign-in declaration it can use { #e-auth-006 }

```text
error[E-AUTH-006]: local/calendar@0.1.0 cannot supply oauth.NOPE_TOKEN: its auth: block has no oauth2 method with credential: NOPE_TOKEN and supplied_by: gateway; nothing was written
  hint: --artifact needs an installed artifact whose auth: block has an oauth2 method with credential: NOPE_TOKEN and supplied_by: gateway; or write the entry yourself with `mur config set -g oauth.NOPE_TOKEN.<field> <value>` and run `mur auth login NOPE_TOKEN` — see https://docs.murmur.nexus/reference/diagnostics/#e-auth-006
```

`mur auth login NAME --artifact <scope>/<name>` writes nothing when the artifact cannot supply an
`oauth.NAME` entry:

| Message names | Fix |
|---|---|
| `it is not installed`, `version <v> is not installed` | Install the artifact, or run from the project whose store holds it |
| `it could not be read from the store`, `the artifact stores could not be read` | Fix what the message names, such as the file's permissions, or install the artifact again |
| `its packed murmur.yaml cannot be read`, `its murmur.yaml has no auth: block`, `its auth: block is malformed` | Ask the publisher for a version that declares the sign in |
| `its auth: block has no oauth2 method with credential: NAME and supplied_by: gateway` | Check `NAME` against the block `mur install` printed; a method with `supplied_by: controller` or none has no sign in to adopt |
| `it declares auth.methods[<i>].<field>, which an oauth: entry does not accept` | The declared value breaks an [`oauth:`](config.md#oauth) rule, such as a scope holding a space. Write the entry yourself with `mur config set -g oauth.NAME.<field> <value>` and run `mur auth login NAME` |

### E-AUTH-007 — `mur auth configure` input is not one whole, valid entry { #e-auth-007 }

```text
error[E-AUTH-007]: oauth.GOOGLE_CALENDAR_TOKEN.client_id: is required; nothing was written
  hint: give `mur auth configure GOOGLE_CALENDAR_TOKEN` at least --token-url and --client-id, and the client secret only as the name of a credential (--client-secret-ref NAME) that holds it under credentials.NAME or in the environment; or pipe one JSON object with those keys into --stdin — see https://docs.murmur.nexus/reference/diagnostics/#e-auth-007
```

[`mur auth configure`](cli.md#mur-auth-configure) checks the whole entry with the
[`oauth:` rules](config.md#oauth) before it writes anything. The message names the field and the
reason, never the value given, and the config file is left as it was:

| Message names | Fix |
|---|---|
| `oauth.NAME.token_url: is required`, `oauth.NAME.client_id: is required` | Give `--token-url` and `--client-id`, or both keys on standard input |
| `oauth.NAME.<field>:` with a rule, such as `must be an https URL` | Give a value the rule in the [`oauth:` table](config.md#oauth) accepts |
| `oauth.NAME.client_secret: must be a ${NAME} reference` | Store the secret with `mur config set -g credentials.NAME '<secret>'` and give `--client-secret-ref NAME`, or `"client_secret": "${NAME}"` on standard input |
| `oauth.NAME.authorize_params: an --authorize-param is not KEY=VALUE`, `oauth.NAME.authorize_params.<key>: --authorize-param gives this key more than once` | Give each parameter once, as `KEY=VALUE` |
| `oauth.NAME.<key>: unknown key` | Keep standard input to the six keys of an entry |
| `standard input is not JSON (line <l>, column <c>)`, `is not one JSON object`, `holds more than 64 KiB` | Pipe one JSON object of at most 64 KiB |

### E-AUTH-008 — `mur auth configure` found an entry already { #e-auth-008 }

```text
error[E-AUTH-008]: ~/.murmur/config.yaml already has an oauth.GOOGLE_CALENDAR_TOKEN entry; nothing was written
  hint: add --force to replace the whole entry with the one given, or change one field with `mur config set -g oauth.GOOGLE_CALENDAR_TOKEN.<field> <value>` — see https://docs.murmur.nexus/reference/diagnostics/#e-auth-008
```

`mur auth configure NAME` never changes an existing `oauth.NAME`, well formed or not, without
`--force`. With `--force` the whole entry is replaced by the one given: a field not given is
removed. To change one field and keep the rest, use `mur config set -g oauth.NAME.<field>`.

---

## Index errors

`mur index` writes an [artifact index](artifact-index.md) and `mur search` reads one. A refused
`mur index` writes nothing and leaves an existing output file as it was.

### E-NEW-006 — `mur new` could not read the artifact index { #e-new-006 }

`mur new` writes each artifact it declares at the newest version that fits this `mur` in a published
artifact index — see [`mur new`](cli.md#mur-new). With no index to read it refuses and writes
nothing. The message names the index and why it was not read:

```text
error[E-NEW-006]: could not read the artifact index of github:murmur-nexus/murmur-artifacts: request failed: io: Connection refused
  hint: pass --index <PATH|URL> to take versions from an artifact index file or http(s) URL instead
```

| Index | Message names |
|---|---|
| Omitted `--index`: the latest murmur-artifacts release | `the artifact index of github:murmur-nexus/murmur-artifacts` and what the source answered. A rate limit adds the token advice `mur install` gives to the hint |
| An `--index` URL | `the artifact index at <URL>` and the request's failure or HTTP status |
| An `--index` file | `the artifact index file <PATH>` and the read error |

Restore the network or the source, or pass `--index` naming a copy of an index you hold.

### E-NEW-007 — no fitting version of an artifact `mur new` writes { #e-new-007 }

The artifact index `mur new` read is of another scope, does not list an artifact it writes,
or lists only versions that do not fit this `mur`. The message names the artifact and the index,
and for versions that do not fit, the newest one and why:

```text
error[E-NEW-007]: the artifact index github:murmur-nexus/murmur-artifacts v1.0.0 lists no version of murmur/driver-anthropic that fits this mur; the newest it lists, 1.1.0, needs murmur:driver/process@9.9.9, this mur serves murmur:driver@0.5.0
  hint: upgrade mur, or pass --index <PATH|URL> naming an artifact index that lists a version of murmur/driver-anthropic this mur fits
```

A version fits when this `mur` serves its WIT level — see [WIT levels](wit-levels.md).

### E-IDX-001 — a file cannot be indexed { #e-idx-001 }

`mur index` refuses the whole directory when one `.mur.zip` in it cannot be indexed, naming the
file and the reason:

```text
error[E-IDX-001]: release/tool-editor-0.7.0.mur.zip cannot be indexed: its file name does not match its packed name 'tool-editor' and version '0.6.0': expected tool-editor-0.6.0.mur.zip
```

| Reason | Fix |
|---|---|
| `it is not a zip archive`, `it holds no packed murmur.yaml`, `its packed murmur.yaml is invalid` | Rebuild the artifact with `mur build` |
| `its packed name '<name>' …` | Give the artifact a valid `name:` — see [Artifact names](../concepts/registry.md#artifact-names) |
| `its packed version '<v>' is not a semantic version`, `… is reserved` | Set `version:` to a semantic version such as `1.0.0` |
| `its file name does not match its packed name … and version …` | Rename the file to `<name>-<version>.mur.zip`, or rebuild it |
| `its wasm payload cannot be read as a component: it has no root .wasm entry …`, `… its root .wasm entries are ambiguous: …` | A wasm payload carries its component as `capsule.wasm` or as its one root `*.wasm`; rebuild it with `mur build` |
| `its wasm payload cannot be read as a component: its root .wasm entry <file> is a core module, not a component` | Build the payload as a component (`--target wasm32-wasip2`), then `mur build` |
| `its wasm payload cannot be read as a component: its root .wasm entry <file> does not parse as a component: …` | The file is not wasm, or is truncated; rebuild it |
| `its wasm payload cannot be read as a component: its root .wasm entry <file> is over the <N>-byte decompression cap` | The component is larger than `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES` allows |
| `it is a preset that cannot be indexed: entry '<entry>' …` | The entry fails a rule of [`E-REG-021`](#e-reg-021); repack the preset |

A payload whose packaging is wasm must carry a component `mur index` can read, because the index
records the interfaces it names, and an empty list would fit every `mur`:

```text
error[E-IDX-001]: release/tool-w-0.1.0.mur.zip cannot be indexed: its wasm payload cannot be read as a component: its root .wasm entry capsule.wasm is a core module, not a component
```

A skill carries no component and is indexed with no interfaces.

A directory with no `.mur.zip` directly inside it is refused too:

```text
error[E-IDX-001]: release holds no .mur.zip file to index
```

### E-IDX-002 — not a schema 1 artifact index { #e-idx-002 }

`mur install`, `mur search`, `mur new` and `mur index --merge` read only a schema 1
[artifact index](artifact-index.md). An index in an earlier format, which carries a
`schema_version` key, is refused with a hint for its publisher:

```text
error[E-IDX-002]: artifact index https://github.com/ana/murmur-artifacts/releases/latest/download/artifacts-index.json is a schema_version 2 index, and this mur reads only the schema 1 index
  hint: its publisher regenerates it with `mur index <dir> --repo <owner>/<repo> --release <tag>`
```

| Message ends with | Cause |
|---|---|
| `is a schema_version <value> index, and this mur reads only the schema 1 index` | The index's publisher has not regenerated it with this `mur`'s `mur index` |
| `has schema <value>, and this mur reads only schema 1` | Another schema |
| `is not valid JSON: …` | The file is not JSON, or is truncated |
| `is not a valid schema 1 index: <location> <reason>` | A field breaks the [format](artifact-index.md#fields); `<location>` names it, such as `artifacts[0].previous_versions[1].sha256 is missing` |

`mur install` reads a source's index from its latest release, so a release with no
`artifacts-index.json`, or one carrying an index in an earlier format, is refused too, naming the
artifact being resolved. Its publisher writes and uploads one — see
[How to publish your own artifact source](../how-to/publish-artifact-source.md):

```text
error[E-IDX-002]: github:ana/artifacts publishes no artifacts-index.json on its latest release v2, so ana/tool-git@1.0.0 cannot be looked up
  hint: its publisher writes the index with `mur index <dir> --repo ana/artifacts --release v2` and uploads artifacts-index.json to release v2
```

### E-IDX-003 — `mur index` was not given a usable source { #e-idx-003 }

`--repo` must be a GitHub repository `<owner>/<repo>` whose owner is a valid scope, and
`--release` a tag with no whitespace. The scope comes from `--repo` by the rule
`mur install github:<owner>/<repo>@<tag>` uses, so an owner that names a
[reserved scope](../concepts/registry.md#reserved-scopes) is refused:

```text
error[E-IDX-003]: --repo 'nexus/tools' would index under 'nexus', a reserved scope
  hint: 'nexus' is reserved because it could pass as an official Murmur scope; no GitHub owner can claim it
```

An index given to `--merge` must have the scope `--repo` names:

```text
error[E-IDX-003]: --merge previous.json lists scope 'bob', and --repo ana/tools names scope 'ana'
```

---

## Registry errors

### E-REG-001 — the source does not list the artifact { #e-reg-001 }

The scope's source answered, and its [index](installing-artifacts.md#index-resolution) lists no
artifact of that exact name, or no such version:

```text
error[E-REG-001]: could not resolve ana/tool-git@2.0.0: the index of github:ana/artifacts lists ana/tool-git at 1.0.0, 0.9.0
  hint: name one of those versions, or omit the version to install the newest that fits this mur: mur install ana/tool-git
```

| Message | Fix |
|---|---|
| `the index of <source> (release <tag>) lists no <scope>/<name>` | Check the name. A name matches exactly: `ana/tool-git` is not `ana/tool-git-validate` |
| `lists <scope>/<name> at <versions>` | Name one of the listed versions, or leave the version out |
| `no version of <scope>/<name> in <source> fits WIT level <N>, the level this mur serves; the newest is …` | The reference named no version and no version [fits](installing-artifacts.md#version-selection); the hint links the [WIT levels](wit-levels.md) page, which lists the `mur` release serving each level |
| `the index of <source> lists it as <file> on release <tag>, and …` | The index and the releases disagree; the publisher regenerates the index |

An explicit version that is listed but does not fit is refused with
[`E-WIT-LEVEL-001`](#e-wit-level-001).

A `local/` artifact missing from the store is refused with the same code; no source serves the
`local` scope:

```text
error[E-REG-001]: artifact local/tool-gi@1.0.0 is not in the store, and no source serves the 'local' scope
  hint: a local/ artifact is installed from its .mur.zip file: mur install ./tool-gi-1.0.0.mur.zip
```

`murmur` is the only [reserved scope](../concepts/registry.md#reserved-scopes) with a source. A
fetch from any other is refused, whether or not `registry.scopes.allow` lists it. Name the artifact
by the scope it is published under:

```text
error[E-REG-001]: core/tool-x@1.0.0 cannot be fetched: no source serves 'core', a reserved scope
  hint: 'core' is reserved because it could pass as an official Murmur scope; no GitHub owner can claim it
```

A launch whose `murmur.yaml` names an artifact neither store holds is refused at staging:

```text
error[E-REG-001]: artifact ana/tool-gi@1.0.0 is not in the store
  hint: install it: mur install ana/tool-gi@1.0.0
```

[`mur deploy run`](cli.md#deploy-spawn) of a capsule that declares `capabilities.spawn.allow` refuses, before anything is sent, when the global store lacks one of these:

| Missing | Fix |
|---|---|
| The deployed capsule, `local/<name>@<version>` from its manifest | `mur build`, then `mur install -g <zip>`; see [what the manifest needs](../how-to/deploy-capsule-cloud.md#reference-deploying-a-capsule-that-spawns) |
| A capsule a `spawn.allow` names, at any version; the message names the capsule whose `spawn.allow` names it | `mur install -g` it |
| A readable packed manifest in such a capsule | Rebuild and reinstall it |

### E-REG-002 — an artifact's bytes or name do not match { #e-reg-002 }

Installed bytes that do not hash to the sha256 [`murmur.lock`](workdir.md#lockfile-murmurlock)
records for them are refused:

```text
error[E-REG-002]: artifact integrity check failed for ana/tool-x@1.0.0
  hint: artifact on disk does not match murmur.lock — re-publish or delete the lock
```

A payload fetched from a source is checked against the source's index before anything is stored.
A digest or a packed `version:` other than the index lists is refused:

```text
error[E-REG-002]: could not resolve ana/tool-git@1.0.0: tool-git-1.0.0.mur.zip from github:ana/artifacts has sha256 bbe05ded0b5b42985748292a0d20b482c73d5e7f346a275c80f0d45b4386a038, and its index lists sha256 ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff
  hint: the payload is not the one the index describes, so nothing was stored; its publisher regenerates the index, or the download was altered on the way
```

```text
error[E-REG-002]: tool-git-1.0.0.mur.zip from github:ana/artifacts packs version '1.0.1', and its index lists it as ana/tool-git@1.0.0
  hint: the asset was built before its version was set, so nothing was stored; its publisher rebuilds it and regenerates the index
```

An artifact is filed under the bare name its own `murmur.yaml` declares — see
[Store layout](../concepts/registry.md#store-layout). Installing it under a full name whose bare
part differs is refused, and nothing is written to the store:

```text
error[E-REG-002]: artifact ana/tool-x@1.0.0 declares name 'tool-y' in its murmur.yaml, so it cannot be filed as ana/tool-x
  hint: an artifact is filed under the name its own murmur.yaml declares; install it as ana/tool-y
```

### E-REG-006 — a source did not answer the lookup { #e-reg-006 }

`mur install` and `mur deploy run` ask the
[source of the artifact's scope](installing-artifacts.md#sources-and-scopes). When that source fails
to answer a request, the install fails with `E-REG-006` rather than
[`E-REG-001`](#e-reg-001): the source may publish the artifact. The message gives what the source
returned:

```text
error[E-REG-006]: could not look up murmur/driver-anthropic@1.0.0: github:murmur-nexus/murmur-artifacts did not answer — rate limited by GitHub (HTTP 403, x-ratelimit-remaining: 0): API rate limit exceeded for 203.0.113.7. — resets in about 41 minutes
  hint: set GITHUB_TOKEN to any GitHub token, for example `export GITHUB_TOKEN=$(gh auth token)`, or point the source's `token:` in config.yaml at a variable you already export, such as `token: ${GH_TOKEN}` — GitHub allows 60 unauthenticated API requests an hour and the first artifact of a scope can spend five; see https://docs.murmur.nexus/reference/installing-artifacts/; to need no GitHub request for it next time, install it once into the global store with `mur install -g murmur/driver-anthropic@1.0.0` after the limit resets, and every project that pins it copies it from there
```

On `mur install`, the hint of a rate limit, with or without a token, ends by naming the
`mur install -g` that installs the artifact once into the global store; `mur deploy run` leaves
that part out.

The parenthesis after `rate limited` names what identified the rate limit:

| Shown | Identified by |
|---|---|
| `(HTTP 429)` | The status alone |
| `(HTTP 403, x-ratelimit-remaining: 0)` | GitHub's rate-limit header |
| `(HTTP 403, retry-after header)` | A `retry-after` header, sent with GitHub's secondary rate limits |
| `(HTTP 403, response body says rate limit)` | Only the response text; no rate-limit header was present |

An explicit `mur install github:<owner>/<repo>@<tag>` reports a rate limit the same way.

| After `did not answer —` | Meaning | Fix |
|---|---|---|
| `rate limited by GitHub`, requests sent without a token | The anonymous limit for this IP address is spent | Export `GITHUB_TOKEN`, or set `token:` on the source — see [Rate limits](installing-artifacts.md#rate-limits). After the reset, install the artifact once with `mur install -g <scope>/<name>@<version>` so projects that pin it need no request |
| `rate limited by GitHub`, requests sent with a token | The token's own limit is spent | Retry after the reset the message shows, with `mur install -g <scope>/<name>@<version>` to keep the artifact in the global store |
| `HTTP 401` or `HTTP 403` without `rate limited` | GitHub refused the token — for example, an organization's SAML enforcement, or a revoked token | Authorize or replace the token |
| `HTTP 5xx`, `request failed: …` | GitHub or the network did not answer | Retry |

### E-REG-007 — a command-line artifact name is not `<scope>/<name>` { #e-reg-007 }

`mur install <ref>` and `mur run --capsule` take an artifact's full name, `<scope>/<name>` — see
[Artifact names](../concepts/registry.md#artifact-names). A bare name is refused with a hint naming
its scoped forms:

```text
error[E-REG-007]: 'tool-edit' is not a full artifact name: an artifact is named <scope>/<name>
  hint: name it with its scope: 'murmur/tool-edit' for one Murmur publishes, '<owner>/tool-edit' for one published from github.com/<owner>, or 'local/tool-edit' for one installed from a .mur.zip file
```

A name with more than one `/`, or a part the name rule refuses, is refused with the reason and no
hint:

```text
error[E-REG-007]: 'a/b/c' is not a valid artifact name: expected exactly one '/', between the scope and the name
```

A `github:` reference whose owner names a [reserved scope](../concepts/registry.md#reserved-scopes)
is refused:

```text
error[E-REG-007]: github:nexus/repo cannot be installed: 'nexus' is a reserved scope
  hint: 'nexus' is reserved because it could pass as an official Murmur scope; no GitHub owner can claim it
```

### E-REG-008 — retired { #e-reg-008 }

Nothing raises this code and nothing reuses it.

### E-REG-009 — a source's index names another scope { #e-reg-009 }

A source answers only for the scope of its owner, so every `scope` its
[index](artifact-index.md) lists must be that scope. An index listing another one is refused, and
nothing is downloaded beyond it:

```text
error[E-REG-009]: could not resolve ana/tool-x@1.0.0: github:ana/claims-bob publishes an index listing scope 'bob', and it serves scope 'ana'
  hint: a source answers only for the scope of its owner, so nothing was installed; its publisher regenerates the index with `mur index <dir> --repo ana/claims-bob --release <tag>`
```

Only `murmur-nexus/murmur-artifacts` may publish an index listing `murmur`:

```text
error[E-REG-009]: could not resolve murmur-nexus/tool-x@1.0.0: github:murmur-nexus/other publishes an index listing scope 'murmur', which only murmur-nexus/murmur-artifacts serves; this source serves scope 'murmur-nexus'
```

### E-REG-010 — a scope's owner has changed { #e-reg-010 }

A scope is tied to the numeric id of the GitHub account that owns it — see
[Owner identity](installing-artifacts.md#owner-identity). An install whose source answers with
another id than the one recorded for the scope is refused before anything is downloaded, written
or pinned:

```text
error[E-REG-010]: could not resolve ana/tool-git@1.0.0: the owner of scope 'ana' has changed: github:ana/artifacts is now owned by GitHub account id 2222, and murmur.lock records owner id 1111 (entry ana/tool-git)
  hint: the GitHub account that owned the scope was renamed and its name registered again by someone else, or the repository changed hands; if you trust the new owner, delete the 'ana' entries from murmur.lock and install again
```

| Recorded in | Message |
|---|---|
| `murmur.lock` | `… murmur.lock records owner id <id> (entry <name>)` |
| The `.meta.json` of a payload the global store serves to a project install | `<name>@<version> in the global store was installed from GitHub account id <id>, and murmur.lock records owner id …` |
| `mur` itself, for `murmur` | `… scope 'murmur' is owned by GitHub account id 190196424, the owner of murmur-nexus/murmur-artifacts, and github:murmur-nexus/murmur-artifacts answered with owner id <id>` |

To trust the new owner, delete the scope's entries from `murmur.lock` and install again. The
`murmur` scope's id cannot be changed: a different one means the request did not reach GitHub's own
`murmur-nexus/murmur-artifacts`, for example through `MUR_GITHUB_API_BASE`.

### E-REG-011 — a payload ships a malformed `models:` table { #e-reg-011 }

`mur install` — from a file, GitHub, the global store or a manifest's dependencies — and
`mur publish` read the payload's packed `murmur.yaml` before anything is stored. A
[`models:`](manifest.md#driver-models) table, `serves_only_listed_models` key or
[`tool_call_limit_secs`](manifest.md#bridged-call-bound) key [`E-BLD-005`](#e-bld-005) would refuse
is refused here too, and neither the store nor `murmur.lock` is written:

```text
error[E-REG-011]: local/murmur-driver-anthropic@0.1.0 cannot be stored: its murmur.yaml ships a malformed models: table: murmur.yaml: field 'models.test-model.max_input_tokens' is 1050001, above this entry's context_window of 1050000; an input ceiling is at most the window
  hint: the driver's own murmur.yaml is at fault; use a release of the driver whose models: table and tool_call_limit_secs are well formed — mur build refuses the same declaration with E-BLD-005
```

A payload with no readable `murmur.yaml` declares no table, and is stored.

### E-REG-012 — a payload declares a native implementation { #e-reg-012 }

`mur install` — from a file, GitHub, the global store or a manifest's dependencies — and
`mur publish` read the payload's packed `murmur.yaml` before anything is stored. A payload that
declares `implementation: native` or `execution: native` is refused, naming the artifact and the
field, and neither the store nor `murmur.lock` is written:

```text
error[E-REG-012]: local/nat-tool@0.1.0 declares implementation: native in its murmur.yaml; murmur runs tools only as WASM components, so the store refuses it
  hint: install a release of the artifact built as WASM — mur build refuses the same manifest with E-BLD-007
```

When one install names several artifacts, the others still install, and the native one is reported
as failed; the command exits non-zero.

### E-REG-013 — a pinned program download could not be fetched { #e-reg-013 }

```text
error[E-REG-013]: could not fetch the pinned download of fixture-prog for linux-x86_64 (local/pinned-tool@0.1.0) from https://downloads.example.org/fixture.zip: HTTP 404
  hint: the artifact stays installed and pinned; check this host reaches the URL and run mur install again to retry — see https://docs.murmur.nexus/reference/diagnostics/#e-reg-013
```

**Fires when** [`mur install`](cli.md#mur-install) fetches a program download a tool
[pins](manifest.md#artifact-programs-download) and the request fails, the server answers with a
status other than 2xx, or the body runs past 2 GiB. The reason after the URL names which.

The artifact is stored and pinned; nothing of the download is kept, and `mur install` exits 1.

**What to do:** check the host reaches the URL, then run `mur install` again. A URL the upstream has
withdrawn needs a release of the tool that pins another.

### E-REG-014 — a pinned program download does not match its sha256 { #e-reg-014 }

```text
error[E-REG-014]: the pinned download of fixture-prog for linux-x86_64 (local/pinned-tool@0.1.0) from https://downloads.example.org/fixture.zip has sha256 5ac22964f3ba6483f435783da1b85c69c0fc3839af3591f667c01defd92670b9, and the artifact pins abababababababababababababababababababababababababababababababab; nothing was stored
```

**Fires when** the bytes `mur install` downloaded hash to another SHA-256 than the tool's
`download.<platform>.sha256`. The message names both.

Nothing is stored under `~/.murmur/programs/`; the artifact stays stored and pinned, and
`mur install` exits 1.

**What to do:** the upstream file is not the one the tool's author pinned. Install a release of the
tool whose pin matches, or ask its author to pin the file again.

### E-REG-015 — a pinned program download cannot be unpacked { #e-reg-015 }

```text
error[E-REG-015]: the pinned download of fixture-prog for linux-x86_64 (local/pinned-tool@0.1.0) cannot be unpacked: run names fixture/absent, and the zip holds no such file
```

**Fires when** a download that matched its sha256 is not a tree the program store takes:

| Reason in the message | Cause |
|---|---|
| `run names <path>, and the zip holds no such file` | `run` names a file the zip does not hold |
| `run names <path>, which is not a regular file in the zip` | `run` names a folder |
| `zip entry '<name>' is a symlink` | The zip holds a symlink |
| `zip entry '<name>' escapes the archive's folder` | An entry name is absolute or climbs with `..` |
| `zip entry '<name>' appears more than once` | Two entries name the same file |
| `the unpacked tree is over the <n>-byte cap` | More than 2 GiB unpacked |
| `the download is no zip` | `run` is set and the bytes are not a zip |

Nothing is stored; the artifact stays stored and pinned, and `mur install` exits 1.

**What to do:** ask the tool's author to fix the `download:` entry: `run` names a regular file inside
the zip, or is absent for a download that is the program itself.

### E-REG-016 — a payload does not match its attestation { #e-reg-016 }

```text
error[E-REG-016]: ana/tool-git@1.0.0 from github:ana/artifacts does not match its attestation: the attestation does not cover the payload's sha256 9f2c…
  hint: the payload or its attestation changed after it was published; nothing was stored — tell the artifact's publisher
```

**Fires when** a `<payload file>.sigstore.json` bundle is present and parses, and a check of
[Attestation](installing-artifacts.md#attestation) fails. The origin is the source label, `the
project store` or `the global store`. The reason names the check:

| Reason in the message | Cause |
|---|---|
| `the attestation does not cover the payload's sha256 <hex>` | No subject of the statement carries the payload's digest |
| `its DSSE signature does not verify with the signing certificate's key` | The envelope or its signature changed |
| `its certificate was issued for <repository> (repository id <id>) with owner id <id>, not …` | The bundle was signed for another repository or owner. The repository is compared by its id, so a renamed repository still matches |
| `it was issued by <issuer>, not by GitHub Actions …` | The certificate's OIDC issuer is not GitHub Actions |
| `its signing certificate does not chain to a certificate authority in the trusted root at <time> …` | The certificate was not issued by a trusted authority, or not valid at the signing time |
| `its log entry names a log key the trusted root does not hold …`, `its signed entry timestamp does not verify …`, `its inclusion proof …`, `its checkpoint …`, `its log entry records a different …` | The transparency-log entry does not verify or does not record this bundle |

Nothing is written to the store or `murmur.lock`. Under `mur install` with no argument and
`mur install github:<owner>/<repo>@<tag>`, the artifact is a failure in the per-artifact report and
the others install. A runtime pull through `manage.pull()` is refused the same way.

**What to do:** tell the artifact's publisher; the payload or its bundle changed after it was
built. For a store copy, `mur install <name>@<version>` from the source replaces both.

### E-REG-017 — a skill artifact holds no `SKILL.md` { #e-reg-017 }

```text
error[E-REG-017]: skill artifact ana/pdf-helper@1.0.0 cannot be stored: it holds skill.md, so it was built before skills followed the Agent Skills standard, which names the file SKILL.md
  hint: install a newer version, built with mur build from a folder holding SKILL.md
```

**Fires when** a payload whose packed `murmur.yaml` declares `runtime: skill` holds no `SKILL.md`
at its root. A skill built by an earlier `mur` release holds a lowercase `skill.md`.

| Where | What happens |
|---|---|
| `mur install`, `mur publish` | Refused before anything is stored; neither the store nor `murmur.lock` is written. A payload with no `skill.md` either says `it holds no SKILL.md at its root` |
| A launch, for a skill holding `skill.md` already in a store | Refused before any skill file is installed, with `skill artifact <scope>/<name>@<version> cannot be installed: …` |
| A runtime pull through `manage.pull()` or [`pull-artifact`](runtime-provided-tools.md#pull-artifact) | A tool error carrying the message; nothing is installed |

**What to do:** install a version of the skill built with `mur build` from a folder holding
`SKILL.md`, or rebuild it yourself — see
[Package a skill into an artifact](../how-to/package-skill-artifact.md#step-1-write-the-skill-folder).

### E-REG-018 — the scope is not allowed { #e-reg-018 }

```text
error[E-REG-018]: ana/tool-git@1.0.0 cannot be fetched: the scope 'ana' is not allowed, because no config file sets registry.scopes.allow, so only the murmur scope is allowed
  hint: allow it with `mur config set -g registry.scopes.allow murmur,ana`, or every scope with `mur config set -g registry.scopes.allow '*'`
```

**Fires when** an artifact would be fetched from a scope that
[`registry.scopes.allow`](config.md#allowed-scopes) does not allow. Nothing is requested, stored
or pinned. The message names the file whose list refuses the scope:

| Message ends | What to do |
|---|---|
| `no config file sets registry.scopes.allow, so only the murmur scope is allowed` | Allow the scope in `~/.murmur/config.yaml`, with the command the hint prints |
| `/home/<user>/.murmur/config.yaml allows only …` or `… allows no scope` | Add the scope to that file's list |
| `<project>/.murmur/config.yaml allows only …` or `… allows no scope` | Add the scope to the project file's list. A project file only narrows the global list |
| `/etc/murmur/config.yaml allows only …` or `… allows no scope` | Ask the host's administrator: that file is the ceiling for every user |

A capsule whose [pin](installing-artifacts.md#capsules-and-rosters) names a refused scope is
refused whole, before anything of it is stored; the message names the pin and the capsule:

```text
error[E-REG-018]: zed/tool-x@1.0.0 (pinned by ana/helper-capsule@0.1.0) cannot be fetched: the scope 'zed' is not allowed, because /home/<user>/.murmur/config.yaml allows only ana, murmur
```

A runtime pull refused for this reason fails as a tool error carrying the same message.
[`mur config scopes`](cli.md#mur-config-scopes) prints the scopes allowed and what each file sets.

### E-REG-019 — a roster's summary does not match its files { #e-reg-019 }

```text
error[E-REG-019]: roster 'local/roster-review@0.1.0': the packed murmur-summary.json does not match the summary of its files
  hint: rebuild the roster with `mur build` from its folder and publish the new archive; an archive whose summary does not describe its files is never stored
```

**Fires when** `mur install`, `mur publish` or `mur run --roster <name> --roster-version <v>` is
handed a roster archive whose [`murmur-summary.json`](roster.md#roster-summary) is missing or is
not the summary its own files give. Each command computes the summary again from the archive's
files before anything is stored or launched. [`mur index`](cli.md#mur-index) refuses the same
archive with [`E-IDX-001`](#e-idx-001).

### E-REG-020 — an artifact needs a later `mur` { #e-reg-020 }

```text
error[E-REG-020]: artifact 'local/tool-later@0.1.0' requires mur 999.0.0 or later, and this mur is 0.18.0
  hint: upgrade mur to the release the artifact requires or a later one, or use a version of the artifact that requires this mur or an earlier one
```

**Fires when** an artifact's [`requires.mur`](manifest.md#artifact-requires) is a later release
than the running `mur`: at `mur install` and `mur publish` before anything is stored, at a source's
version chosen by `name@version`, and at launch for the capsule and every artifact it stages. The
running version is compared on major, minor and patch only. A name installed with no version takes
the newest version that needs no later `mur`.

### E-REG-021 — a preset holds an unsafe entry { #e-reg-021 }

```text
error[E-REG-021]: preset local/preset-review@0.1.0 cannot be stored: entry '../escape.txt' has an unsafe path: contains a '..' component
  hint: repack the preset so every entry is a plain file or folder under the archive root, named once, within the decompression ceiling (MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES)
```

**Fires when** `mur install` or `mur publish` meets a [preset](installing-artifacts.md#presets)
whose archive holds an entry that could land outside the folder it is unpacked into. Every entry
is checked before anything is stored, and nothing is. [`mur index`](cli.md#mur-index) refuses the
same archive with [`E-IDX-001`](#e-idx-001).

| Message ends | Fix |
|---|---|
| `entry '<entry>' is an absolute path` | Name the entry relative to the archive root |
| `entry '<entry>' has an unsafe path: contains a '..' component` | Name the entry without `..` |
| `entry '<entry>' is a symlink` | Pack the file itself in place of the link |
| `entry '<entry>' names the same path as entry '<first>'` | Pack each path once: `./a.md` and `a.md` name one path |
| `entry '<entry>' takes its entries past the <N>-byte decompression ceiling` | Shrink the preset, or raise `MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES` on the machine that installs it |
| `the archive cannot be read entry by entry: …` | The archive names one entry twice, or is damaged; pack it again |

---

## Registry warnings

`mur run`, `mur install` and `mur doctor` print non-fatal warnings about what an artifact store holds. Each one
carries a `W-REG-NNN` code and a link back to its section on this page, and none of them changes
the exit code of `mur doctor`.

### W-REG-001 — retired { #w-reg-001 }

Nothing raises this code and nothing reuses it.

### W-REG-002 — a capsule in the spawn closure could not be inspected { #w-reg-002 }

```text
warning[W-REG-002]: 1 capsule in the spawn closure could not be inspected, so what it declares is absent from the report above: ghost-worker
  The walk not being able to read a capsule is not evidence that a run fails, so this does not change the exit code.
  (https://docs.murmur.nexus/reference/diagnostics/#w-reg-002)
```

[`mur doctor`](cli.md#mur-doctor) walks a capsule's `capabilities.spawn.allow` closure to report
what every capsule in it needs from the operator's environment. A capsule it cannot open
contributes nothing to that report, so the report is incomplete. The matching stdout block names
each one and why:

```text
  could not inspect 1 of 3 capsules in the spawn closure:
    - local/ghost-worker (declared by root-capsule@0.0.1): not installed in the project or global store
```

Three reasons:

| Reason | What it means |
|---|---|
| not installed in the project or global store | Neither store holds any version of that name |
| N versions installed (…) and nothing pins which one a run would get | More than one version is installed and no `murmur.lock` entry pins one; no version is chosen, because there is no `latest` alias and guessing would report the wrong capsule's requirement as fact |
| installed but unreadable | A version resolved, but its archive or packed `murmur.yaml` could not be read |

Install the capsule, or pin its version in `murmur.lock`, and `mur doctor` folds its declarations
into the report.

### W-REG-003 — an installed artifact does not fit the WIT level this mur serves { #w-reg-003 }

```text
  installed:
    ana/stale-hook@0.3.0   global    built at none (derived)   does not fit level 5
  ⚠  ana/stale-hook@0.3.0   global    exports murmur:hook/lifecycle@0.8.0 — this mur serves murmur:hook@0.9.0
  mur run refuses these at launch (warning[W-REG-003], https://docs.murmur.nexus/reference/diagnostics/#w-reg-003)
```

An artifact is built against one version of each Murmur interface it uses, and this `mur` serves
the one set of versions its [WIT level](wit-levels.md) lists. An installed artifact that does not
fit that level does not load. The common cause is upgrading `mur` past an interface change while
the store still holds artifacts built for the older `mur`.

Reinstalling the same version fetches the same build. Install a release of the artifact built
against the version this `mur` serves, and pin it in `murmur.yaml` if the project declares it.

[`mur doctor`](cli.md#doctor-interface-versions) prints this warning for every stale artifact in
the project and global stores that this project does not declare. A stale artifact the project
does declare fails the checklist instead, because the next `mur run` refuses it.

### W-REG-004 — a declared artifact is pinned from a runtime pull { #w-reg-004 }

```text
  ⚠  ana/demo-skill@0.1.0   — pulled at runtime by session ses_0190a1b2c3d4
```

**Fires when** `murmur.yaml` declares a tool or skill whose `murmur.lock` entry a capsule wrote
when it pulled the artifact at runtime, rather than `mur install`. `mur run` stages it,
[marked untrusted](../concepts/access-control.md#artifact-origin). Nothing is refused, and
[`mur doctor`](cli.md#lock-integrity) counts it among its warnings.

**What to do:** run `mur install <name>@<version>`, which makes the pin the operator's.

### W-REG-005 — no verified attestation { #w-reg-005 }

```text
warning[W-REG-005]: ana/tool-git@1.0.0 from github:ana/artifacts has no attestation; installed without proof of who published it
  → https://docs.murmur.nexus/reference/diagnostics/#w-reg-005
```

**Fires when** `mur install` installs an artifact from a source or a store and no
[attestation](installing-artifacts.md#attestation) verified for it:

| Message | Cause |
|---|---|
| `… has no attestation; installed without proof of who published it` | The release lists no `<payload file>.sigstore.json`, or the store keeps none |
| `… has an attestation in a form this mur does not verify (<reason>); installed without proof of who published it` | The bundle is not JSON, has another media type, has no DSSE envelope or Rekor entry this `mur` reads, or its certificate lacks an identity extension. The reason names what was not understood |

The artifact is installed with no `signer` on its `murmur.lock` entry. `mur doctor` reports the
same finding for each declared artifact whose kept bundle is missing or does not verify. Never
printed for `local/` artifacts.

**What to do:** nothing is refused. To have the install prove who published the artifact, ask the
publisher to attest its release assets with `actions/attest-build-provenance` and publish each
bundle as `<payload file>.sigstore.json`.

### W-REG-006 — the signer changed { #w-reg-006 }

```text
warning[W-REG-006]: ana/tool-git@1.1.0 is attested by https://github.com/ana/artifacts/.github/workflows/other.yml; murmur.lock recorded https://github.com/ana/artifacts/.github/workflows/release.yml
warning[W-REG-006]: ana/tool-git@1.2.0 has no attestation; murmur.lock recorded it as attested by https://github.com/ana/artifacts/.github/workflows/release.yml
```

**Fires when** an install's verified signer differs from the `signer` the artifact's `murmur.lock`
entry records, or the entry records a signer and the new bytes have no verified attestation (with
`W-REG-005` beside it). `mur doctor` reports the first case for a kept bundle. The entry's `signer`
is rewritten to describe the new bytes, except under `--frozen`.

**What to do:** confirm with the publisher that the new workflow, or the unattested release, is
theirs. Nothing is refused.

### W-REG-007 — a declared artifact's scope is not allowed { #w-reg-007 }

```text
  ⚠  ana/tool-git@1.0.0   scope 'ana' is not in registry.scopes.allow: it launches from the store, and mur install refuses to fetch it
```

**Fires when** `mur doctor` finds an artifact `murmur.yaml` declares, installed in a store, whose
scope [`registry.scopes.allow`](config.md#allowed-scopes) does not allow. The list decides what is
fetched, so `mur run` still launches it from the store.

**What to do:** add the scope to `registry.scopes.allow`, or remove the artifact from
`murmur.yaml`.

### W-REG-008 — a payload was not kept in the global store { #w-reg-008 }

```text
warning[W-REG-008]: could not keep ana/tool-git@1.0.0 in the global store /home/ana/.murmur/artifacts: <reason>
```

**Fires when** a project `mur install` downloaded a payload from a source and could not also write
it to the global store `~/.murmur/artifacts/`, for example because that folder is read-only. The
project store holds the payload and `murmur.lock` pins it, so the install succeeds. See
[Local artifact cache](installing-artifacts.md#local-artifact-cache).

**What to do:** nothing for this project. The next project that pins the same version asks the
source again; make `~/.murmur/artifacts/` writable to have it copied from there instead.

---

## Roster errors

A [`roster.yaml`](roster.md) is admitted whole or refused with one of these codes. Every message
names `roster.yaml`. Every code except `E-ROS-001` names the member at fault, apart from an
`E-ROS-002` for a roster with no entry member, where no single member is at fault. The order
admission checks them in is in [Admission order](roster.md#admission).

### E-ROS-001 — the roster is missing or malformed { #e-ros-001 }

The message names the key path, such as `members[1].version`, and the member's name when the fault
is inside a member entry:

```text
error[E-ROS-001]: roster.yaml: members[1].version (member 'coder'): 'latest' is a reserved alias, not an exact version; pin the version the member runs
```

| Fault | Fix |
|---|---|
| YAML syntax error | Fix the YAML at the line and column shown |
| `unknown key` | Remove or correct the key. A misspelt `reachability` is refused rather than read as no reachability |
| `is required`, or a wrong type | Write the field with the type in [Fields](roster.md#fields) |
| `roster_version` other than `1` | Write `roster_version: 1` |
| `members` empty | List at least one member |
| A `name` that does not match `^[a-z][a-z0-9-]{0,31}$` | Use lowercase letters, digits and `-`, starting with a letter, at most 32 characters |
| A `capsule` that is a bare name, such as `crew-lead` | Name the capsule by its full name, as `mur list` shows it: `local/crew-lead` for one installed from its `.mur.zip` file |
| A `capsule` that is not a valid artifact name | Name the capsule as `mur list` shows it |
| A `version` that is blank, `latest`, `stable` or `edge` | Write the exact installed version |
| A member with both `capsule` and `source`, or neither | Give it `capsule` with `version` for an installed member, or `source` for a capsule folder — see [Source members](roster.md#source-members) |
| A `version` beside `source` | Remove `version`: a source member runs what its folder's `murmur.lock` pins |
| A `source` that is blank, absolute or not a string | Write the folder's path relative to the directory holding `roster.yaml` |
| A `reachability` string other than `all` | Write `all` or a list of rules |
| A rule with an empty `to`, or one listing its own `from` | List at least one other member |

### E-ROS-002 — no entry member, or several { #e-ros-002 }

Exactly one member has `entry: true`. With none, the message says so; with several, it names
every member that claims it. Mark the member that receives the formation's task, and only that
one. See [The entry member](roster.md#entry-member).

### E-ROS-003 — two members share a name { #e-ros-003 }

Give each member its own `name`. Two members may run the same `capsule` under different names.
This is checked before the entry member, so a roster with a duplicate is refused with `E-ROS-003`
whatever its `entry` lines say.

### E-ROS-004 — a rule names no member { #e-ros-004 }

The message names the rule's `from` and the name that matches no member, which is `from` itself
when the rule's `from` is unknown. Add the member to `members`, or correct the name in the rule.

### E-ROS-005 — a rule calls a member that does not serve peers { #e-ros-005 }

Every member in a rule's `to` must declare
[`exports.peer_tasks.accept: true`](manifest.md#field-exports-peer-tasks) in its own `murmur.yaml`.
Declare it and rebuild and reinstall the capsule, or remove the member from every rule's `to`.
`reachability: all` never pairs a member that does not serve peers, so it never raises this code.

### E-ROS-006 — a public door in a roster with peer traffic { #e-ros-006 }

When the roster has at least one edge, every member declares
[`network.authentication`](manifest.md#field-network-authentication), including members on no
edge. Declare it in the member's `murmur.yaml` and rebuild and reinstall the capsule, or remove the
roster's reachability. A capsule that declares `network.authentication` cannot also declare
`capabilities.spawn.allow` (`E-MAN-003`). See [Authentication](roster.md#authentication).

### E-ROS-007 — a member cannot be resolved { #e-ros-007 }

For an installed member, the message names the member and its `capsule@version`. The capsule is
in neither the project store nor the global store at that version, its bytes do not match the hash
the store recorded for them, or its packed `murmur.yaml` cannot be read or parsed. Run
`mur install` with no argument in the folder holding `roster.yaml`, which
[installs every member and its pins](installing-artifacts.md#capsules-and-rosters), or change the
member's `version` to one `mur list` shows.

For a [source member](roster.md#source-members), the message names the member and its `source`:

| Fault | Fix |
|---|---|
| The path cannot be read, or is not a directory | Correct `source`, relative to the directory holding `roster.yaml` |
| The folder holds no `murmur.yaml`, or it does not parse | Point `source` at the capsule's own folder, or fix its `murmur.yaml` |
| The folder holds no `murmur.lock`, or it does not parse | Run `mur install` in the folder |
| `murmur.lock` pins no entry for an artifact the `murmur.yaml` declares | Run `mur install` in the folder |

### E-ROS-008 — a rule calls the entry member { #e-ros-008 }

```text
error[E-ROS-008]: roster.yaml: the reachability rule from 'coder' lists the entry member 'planner' in `to`, but the entry member is never called by a peer: it takes the formation's tasks from the launch or from a client at its door
  hint: remove 'planner' from that rule's `to` in roster.yaml. For 'coder' to report to 'planner', write the edge the other way — `- from: planner` with `to: [coder]` — so 'planner' hands 'coder' its work with call-member and 'coder''s answer comes back into 'planner''s own task; 'coder' then needs exports.peer_tasks.accept: true in its murmur.yaml
```

The message names the rule's `from` and the entry member. The entry member is never called by a
peer: its tasks come from the launch's `--task` or from a client at its door, and no member is
issued a credential for it. See [The entry member](roster.md#entry-member).

Turn the edge around: remove the entry member from the rule's `to`, and write a rule `from:` the
entry member with the caller in `to`. The entry member then hands the caller its work with
[`call-member`](runtime-provided-tools.md#call-member), and the caller's answer comes back into the
entry member's own task. The caller, as a callee, then needs
[`exports.peer_tasks.accept: true`](manifest.md#field-exports-peer-tasks) in its `murmur.yaml`.
`reachability: all` never pairs a member with the entry member as its callee, so it never raises
this code.

### E-ROS-009 — a member's model, effort or thinking is one its driver does not take { #e-ros-009 }

```text
error[E-ROS-009]: roster.yaml: member 'w1' (local/worker@0.1.0): effort 'max' from roster.yaml cannot run: inference.effort is 'max', which driver local/murmur-driver-anthropic@0.1.4 does not take for model 'test-model'; it takes: low, high
  hint: set `effort` on member 'w1' in roster.yaml to a value its driver takes, or remove it to run the manifest's value; `mur doctor` shows what each member runs — see https://docs.murmur.nexus/reference/roster/#member-inference
```

A member that sets `model`, `effort` or `thinking` in `roster.yaml` runs its manifest's inference
with those keys in place of its own. Admission checks that inference against every driver it names,
as a launch does at staging — see
[A member's model, effort and thinking](roster.md#member-inference-admission). The message names
the member, its capsule, the key, the value, and where the value came from:

| Source | Meaning |
|---|---|
| `from roster.yaml` | The member's entry sets the value |
| `from the manifest` | The manifest writes the value, the roster leaves it alone, and the driver does not take it: a manifest's `effort` the roster's `model` does not take, say. The key is a manifest field such as `inference.compaction.effort` for a value `roster.yaml` cannot set |

What follows `cannot run:` is the launch's own reason:

| Reason | The launch code it matches |
|---|---|
| The driver does not serve the model | [`E-RUN-068`](#e-run-068) |
| The model has no output cap | [`E-RUN-052`](#e-run-052) |
| The compaction cap is above the model's output ceiling | [`E-RUN-054`](#e-run-054) |
| A model is left no input budget | [`E-RUN-055`](#e-run-055) |
| The driver does not take the `effort` or `thinking` for the model | [`E-RUN-070`](#e-run-070) |
| The capsule has no `inference:` block | — |
| The driver is not in the stores the member's launch reads, at the version it runs: for an installed member, the project store or the global store at the version its manifest declares; for a [source member](roster.md#source-members), its folder's store or the global store at the version its folder's `murmur.lock` pins | — |

Set the key to a value the driver declares for the model, or remove it from the member to run the
manifest's value. [`mur doctor`](cli.md#doctor-roster) prints, under each member that sets a key,
the model, effort and thinking it runs and where each came from. A member that sets no key never
raises this code.

### E-ROS-010 — the lead folder cannot be lent read-only { #e-ros-010 }

```text
error[E-ROS-010]: the lead work folder /tmp/proj cannot be lent to member 'reviewer' read-only: lies under /tmp, which the runtime replaces with its own copy in a composed root (and a private /tmp replaces /tmp), so the entry would not reach the host's folder on every tier
```

A member with [`reads_lead: true`](roster.md#reads-lead) reads the entry member's work folder, and
nothing may write there. The message names the folder, the first such member and the reason.

| Reason | Fix |
|---|---|
| The roster runs unconfined | Launch without `--unconfined`, or drop `containment: unconfined` from the config |
| The folder is `/`, a system path, under `/tmp`, under `~/.murmur/formations/`, or contains the record-seal keys | Pass `--workdir` naming a project folder outside them |
| A `host_paths:` entry with `access: read-write` is, lies under or contains the folder | Make that entry `access: read`, or name a folder that does not overlap it |
| The member's tier enforces no filesystem rule (`seccomp-only`, `none`, macOS) | Run on a host that reaches `scoped` or `sealed` |

| From | When |
|---|---|
| `mur run --roster` | Before any member starts; the last reason comes from the member as it starts, inside [`E-RUN-045`](#e-run-045) |
| `mur doctor` | For the project directory, the default lead folder |
| A member's `mur run` | At staging, and under `--explain-scope` on the tier it reports |

Or remove `reads_lead` from the member in `roster.yaml`.

---

## Roster warnings

[`mur run --roster`](cli.md#mur-run-roster) prints these on stderr after admitting the roster and
before the formation launches. [`mur doctor`](cli.md#doctor-roster) prints them in its `Roster` block
on stdout and counts each as a warning. Each one carries a `W-ROS-NNN` code and a link back to its
section on this page. None of them refuses the roster or changes an exit code.

### W-ROS-001 — more members may call a member than it holds { #w-ros-001 }

```text
warning[W-ROS-001]: roster.yaml lets 10 members call 'reviewer' (w01, w02, w03, w04, w05, w06, w07, w08, w09, w10), but it holds 2 tasks at once — one running and lifecycle.queue_depth: 1 waiting — so a call that arrives while it is full waits and is offered again, and is rejected only if it stays full until the call's deadline; lifecycle.queue_depth: 9 would hold them all (https://docs.murmur.nexus/reference/diagnostics/#w-ros-001)
```

A member holds a fixed number of tasks at once, set by its own
[`lifecycle`](manifest.md#field-lifecycle). A call that arrives while it holds that many waits:
the calling member's [`call-member`](runtime-provided-tools.md#call-member) offers the task again
with backoff until the member takes it, and ends the call `rejected` only if the member stays full
until the call's deadline. A member the table below gives 0 tasks never takes one, so every call
to it ends `rejected` at its deadline. See [A busy member](runtime-provided-tools.md#call-member-busy).

| `lifecycle.task_acceptance` | Tasks held at once |
|---|---|
| `queue` | `queue_depth` + 1: one running and `queue_depth` waiting |
| `single` | 1 |
| `none` | 0 |

Callers are counted from the roster's expanded [`reachability`](roster.md#reachability), `all`
included, one per calling member: a member holds at most one unanswered call to a given member.
The warning names the member, how many members may call it and which, what it holds, and the
`queue_depth` that holds every caller.

Fix it with one of:

- raise `lifecycle.queue_depth` in the called member's `murmur.yaml` to the value the warning
  names;
- under `single` or `none`, set `task_acceptance: queue` with that `queue_depth`;
- narrow the roster's rules so fewer members may call it.

A member's own background work — a demoted shell command's completion, a delegation's outcome —
takes a queue slot too, and is not counted here.

Nothing is refused, because the calls may never overlap: a roster whose callers take turns runs
without a rejection.

---

## Runtime warnings

A session prints non-fatal warnings about what a turn did while the loop was running. Each one
carries a `W-RUN-NNN` code and a link back to its section on this page. The session still produces
a result, still ends `ok`, and `mur run` still exits `0`.

These are decided mid-session, so they go to stderr alone. `logs/bootstrap.log` covers the launch,
which is over by the time a turn happens.

### W-RUN-001 — a turn stopped at the output cap { #w-run-001 }

```text
[capsule-runtime] warning[W-RUN-001]: this turn stopped at the inference.max_tokens output cap of 256 tokens and was cut off; the task goes on with another turn
  (https://docs.murmur.nexus/reference/diagnostics/#w-run-001)
```

The provider reported `stop_reason: "max_tokens"`: it generated the whole budget
[`inference.max_tokens`](manifest.md#inference-max-tokens) allowed and stopped mid-reply. The cap
named in the warning is the value that was in force — the manifest's `inference.max_tokens`, the
driver's [`models:`](manifest.md#driver-models) entry for the model, or a controller's change.

The warning prints once per capped turn, worded by what the turn does to the task:

| Outcome | Warning body |
|---|---|
| The task goes on | `this turn stopped at the inference.max_tokens output cap of <N> tokens and was cut off; the task goes on with another turn` |
| The task's last allowed turn under [`inference.max_turns`](manifest.md#inference-max-turns) | `this turn stopped at the inference.max_tokens output cap of <N> tokens, so out/result.txt holds a fragment rather than a finished answer` |
| The second turn in a row with no text and no tool call | `this turn stopped at the inference.max_tokens output cap of <N> tokens with no text and no tool call, the second in a row, so the task ends failed` |

What each outcome leaves behind:

| Surface | The task goes on | Last allowed turn | Second empty turn in a row |
|---|---|---|---|
| `out/result.txt` in the session's [records directory](workdir.md#records-directory), and `out/result_<task-id>.txt` under `mode: threaded` | Untouched by this turn; the turn that ends the task writes it | The model's partial text, then a marker naming `inference.max_tokens` and the cap | `error: ` and the failure reason |
| The task's [`response` artifact](streaming-protocol.md#standard-events) that `GetTask` reports, and the task output an `on-task-end` hook reads | — | The same marked text | The failure |
| The [conversation record](workdir.md#the-conversation-record) | The turn's thinking and text, with `"truncated": true`, then the runtime's user message stating the cut | The turn's thinking and text, with `"truncated": true` | The turn's thinking and text, with `"truncated": true`, when it had any |
| The trace's [`inference`](observability-schemas.md#session-trace-tracejsonl) event | `"decision": "capped"`, `"stop_reason": "max_tokens"` | The same | The same |
| The trace's [`task_end`](observability-schemas.md#task-end) | `capped_turns` counts the turn | The same; `exit_status` `"ok"`; [`max_turns_stop`](observability-schemas.md#task-end) names `inference.max_turns` and `stop_reason` `"max_tokens"` | The same; `exit_status` `"failed"`, after a [`task_failed`](observability-schemas.md#task-failed) with cause `output_cap` |

A tool call in a capped turn is never run, in any outcome: its arguments may be cut. The user
message names it, and the record keeps only the turn's thinking and text.
[A turn cut at the output cap](../concepts/session-loop.md#output-cap) gives the message's exact
text.

`inference.max_turns: 1` makes every capped turn the last: the task ends `ok` with the fragment.
The `output_cap` failure's reason names both turns and the cap:

```text
two turns in a row (turn 0 and turn 1) stopped at the inference.max_tokens output cap of 256 tokens with no text and no tool call
```

Raising `inference.max_tokens` gives a turn room to finish. A model that spends the whole cap
reasoning, with no text and no tool call, is the case the `output_cap` failure stops: lower its
reasoning effort, or raise the cap.

### W-RUN-002 — an untested harness version { #w-run-002 }

```text
[capsule-runtime] warning[W-RUN-002]: the harness reports version 'my-cli 0.9.0', which this process driver was not tested against (tested against 1.0.0)
  (https://docs.murmur.nexus/reference/diagnostics/#w-run-002)
```

Before each run, `mur run` runs the harness binary with the version arguments the
[process driver](manifest.md#process-driver)'s `describe()` names, and compares what it printed
against the versions that driver release was tested against. A harness whose flags or output format
have moved since may be driven wrongly in ways that only show up mid-run.

The version could also not be read at all, in which case the warning says why:

| Reason | Message ends |
|---|---|
| The binary exited non-zero | `it exited non-zero` |
| It did not answer within 10 seconds | `it did not answer within 10s` |
| It printed nothing | `it printed nothing` |
| It could not be run | `it could not be run: <error>` |

Nothing is refused: the run proceeds on the driver as written. The trace carries the same text as a
`harness_warning` event, and `harness_start.version_tested` records the verdict.

### W-RUN-003 — an unavailable driver choice { #w-run-003 }

```text
[capsule-runtime] warning[W-RUN-003]: driver choice 'gpt' (driver murmur/driver-openai, model gpt-5) is unavailable: its credential OPENAI_API_KEY was found in neither the global config's credentials: nor the environment, so a switch to it will be refused; the session runs on the primary
  (https://docs.murmur.nexus/reference/diagnostics/#w-run-003)
```

The gateway of an [`inference.alternates`](manifest.md#inference-alternates) driver is keyed by a
`${NAME}` that neither [`credentials.<NAME>`](config.md#credentials) nor the launching environment
holds. The primary's credential is what the launch needs, so the launch goes on:

| Where | What it shows |
|---|---|
| `session_start.inference_choices` | The choice with `available: false` and `credential_source: "none"` |
| `mur control show` | The choice marked `unavailable` |
| A switch to it | Refused `409 credential_unresolvable` — see [Control surface](control-surface.md#settings) |

Set the credential and restart the capsule to make the choice available. A credential supplied at
run time goes in [`control.secrets`](manifest.md#field-control) instead of the environment.

### W-RUN-004 — a malformed `input_schema` { #w-run-004 }

```text
[capsule-runtime] warning[W-RUN-004]: the tool 'my-tool' declares an input_schema whose `required` is not an array of strings, so its calls are dispatched without the required-field check (https://docs.murmur.nexus/reference/diagnostics/#w-run-004)
```

A tool's [`input_schema`](manifest.md#input-schema) cannot be read where the runtime checks a
call's required fields. The tool stays callable and its calls run unchecked; the warning prints the
first time the tool is called in a session, and not again.

| The message says the schema's | Means |
|---|---|
| `root is not a JSON object` | The schema is an array, a string, a number or `null` rather than `{...}` |
| `` `required` is not an array of strings `` | `required` is a string, an object or `null`, or one of its entries is not a string |

Fix the schema in the tool's own `murmur.yaml`: `required` is a JSON array of property names. A
field the tool supplies a default for belongs out of `required` — a listed field is refused when it
is missing.

### W-RUN-007 — a formation member with no lifeline { #w-run-007 }

```text
warning[W-RUN-007]: this session is a member of formation frm_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b but was handed no lifeline, so it will not wind down when that formation ends; end it with `mur stop` (https://docs.murmur.nexus/reference/diagnostics/#w-run-007)
```

A `mur run` launched with `MURMUR_FORMATION_ID` set and no `MURMUR_FORMATION_LIFELINE`, other than
a delegated child, is a formation member started by hand. It runs as any other `mur run` does, for
as long as its lifecycle keeps it, and appears in [`mur ps`](cli.md#mur-ps). Nothing ends it when
its formation ends; end it with [`mur stop`](cli.md#mur-stop). The warning prints once, at launch.
Nothing is refused. See [How a formation ends](roster.md#launch-stop).

### W-RUN-008 — a caller that cannot reach a member's door { #w-run-008 }

```text
[capsule-runtime] warning[W-RUN-008]: roster.yaml lets 'lead' call 'worker', but its capabilities.network.allow reaches no loopback http door at an unpinned port, so every call-member call will be refused; declare "localhost" (https://docs.murmur.nexus/reference/diagnostics/#w-run-008)
```

A member that `roster.yaml` lets call another has the
[`call-member`](runtime-provided-tools.md#call-member) tool, but a roster rule grants a name and a
credential, never network access. Each call is checked against the member's own
[`capabilities.network.allow`](manifest.md#network-allow-entries) at the called member's real door,
which a formation serves on loopback `http` at a port chosen at launch. Only an entry that matches
`localhost` over `http` at every port reaches it:

| Entry | Reaches a member's door |
|---|---|
| `localhost` | Yes |
| `http://localhost` | No: a URL entry with no port means the scheme's default port, `80` |
| `localhost:8080`, `http://localhost:8080` | No: the door's port is chosen at launch |
| `127.0.0.1` | No: a door's address names `localhost` |

The warning prints once, at staging, to stderr and the member's `logs/bootstrap.log`. Nothing is
refused: the member launches and may still be called, and each `call-member` call it makes fails
in the same turn, naming `capabilities.network.allow`. Declare `localhost` in the member's
`capabilities.network.allow`. See [Giving a member work](roster.md#member-calls).

### W-RUN-009 — a driver lists no limits for the model { #w-run-009 }

```text
[capsule-runtime] warning[W-RUN-009]: driver murmur/driver-openai@1.0.0 declares no limits for model 'gpt-5.6-luna' (driver choice 'primary'), so the session uses inference.max_tokens (16384) as its output cap and knows no context window: compaction does not run and no seed budget applies; set context.max_tokens to give it one (https://docs.murmur.nexus/reference/diagnostics/#w-run-009)
```

The choice's driver has no [`models:`](manifest.md#driver-models) entry for its model and either
lists no models or declares `serves_only_listed_models: false`, the manifest sets
`inference.max_tokens`, and it sets no `context.max_tokens`. Any other driver refuses the model
instead, with [`E-RUN-068`](#e-run-068). The launch goes ahead on
the manifest's output cap, and for that choice:

| Without a context window | Effect |
|---|---|
| Compaction | Does not run |
| An `on-task-start` seed, when the choice is the primary | Refused with `reason: "no_budget"` |

The warning prints once per such choice, at staging, to stderr and `logs/bootstrap.log`, and
[`mur doctor`](cli.md#mur-doctor) prints the same text. A manifest that sets both
`inference.max_tokens` and `context.max_tokens` needs nothing from the table and draws no warning.
Set `context.max_tokens` to the model's context window, or install a release of the driver that
lists the model.

### W-RUN-010 — `node` under an address-space limit below 32 GiB { #w-run-010 }

```text
[capsule-runtime] warning[W-RUN-010]: capabilities.shell.allow names node, and its commands run under an address-space limit of 17179869184 bytes (capabilities.resources.memory_bytes). memory_bytes is RLIMIT_AS, and V8 reserves far more address space than it uses, so node can fail with "Cannot allocate Wasm memory" below 34359738368 bytes (32 GiB). memory_bytes: 68719476736 (64 GiB) works; cap RAM with capabilities.resources.cgroup_memory_bytes instead (https://docs.murmur.nexus/reference/diagnostics/#w-run-010)
```

**Fires when** an entry of `capabilities.shell.allow` is named `node` or `nodejs` and the
address-space limit its commands run under is below 34359738368 bytes (32 GiB). That limit is
[`capabilities.resources.memory_bytes`](resource-limits.md#host-resource-limits):

| Session | Limit checked |
|---|---|
| Contained (`advisory`, `scoped`, `sealed`) | `memory_bytes` as declared; no warning when it is not declared, since its default is 34359738368 (32 GiB) |
| Unconfined | `memory_bytes` as declared; no warning when it is not declared, since none is set |

`memory_bytes` is `RLIMIT_AS`, a bound on address space rather than on memory in use. V8 reserves
far more address space than it uses, so `node` fails well below its real memory use — WebAssembly
instantiation with `RangeError: WebAssembly.instantiate(): Out of memory: Cannot allocate Wasm
memory` is the usual symptom. The JVM reserves address space the same way, and draws no warning.

Nothing is refused. The warning prints once at staging, to stderr, and
[`mur doctor`](cli.md#mur-doctor) prints the same text and counts it among its warnings.

**What to do:** set `capabilities.resources.memory_bytes: 68719476736` (64 GiB) and cap the RAM the
subprocess tree may use with
[`capabilities.resources.cgroup_memory_bytes`](resource-limits.md#host-resource-limits). See
[How to run Node tests in a capsule](../how-to/run-node-tests-in-capsule.md).

---

## Security warnings

`mur run`, `mur build` and `mur doctor` print non-fatal warnings about capability and enforcement
gaps in a manifest or host. Each one carries a `W-SEC-NNN` code and a link back to its section on
this page:

```text
[capsule-runtime] warning[W-SEC-001]: capabilities.shell.allow is non-empty but this platform
has no kernel-level subprocess sandbox (Landlock/seccomp are Linux-only) — enforcement is
environment-only (synthetic HOME + credential env-stripping). This is permanent on this
platform. (https://docs.murmur.nexus/reference/diagnostics/#w-sec-001)
```

Where a warning is written depends on whether the session's records directory exists yet:

| Warning | Written to |
|---|---|
| `W-SEC-001`, `W-SEC-002`, `W-SEC-003`, `W-SEC-005`, `W-SEC-010`, `W-SEC-021`, `W-SEC-023`, `W-SEC-034` — decided at launch | stderr and the session's [`logs/bootstrap.log`](workdir.md#records-directory) |
| `W-SEC-006` to `W-SEC-009`, `W-SEC-011` to `W-SEC-019`, `W-SEC-024`, `W-SEC-025`, `W-SEC-027`, `W-SEC-028`, `W-SEC-029`, `W-SEC-030` — decided at staging, before the records directory exists | stderr |
| `W-SEC-004` — from `mur build` | stderr |
| `W-SEC-031` — decided mid-session, when the harness reports its session | stderr |
| `W-SEC-032` — decided at staging by `mur run`, by `mur doctor`, and by `mur deploy run` once the port is published | stderr from `mur run` and `mur deploy run`; stdout from `mur doctor` |
| `W-SEC-033` — decided at staging by `mur run`, and by `mur doctor` | stderr |
| `W-SEC-034` — from `mur doctor` | stderr |
| `W-SEC-035` — decided before staging by `mur run`, and by `mur doctor` | stderr |
| `W-SEC-036` — decided at launch, after staging succeeds | stderr, with `--json` too, and the session's [`logs/bootstrap.log`](workdir.md#records-directory) |

### W-RUN-011 — a declared program need this host cannot grant { #w-run-011 }

```text
  warning[W-RUN-011]: local/browser declares library libsoftokn3.so for chromium, and this host has none; install libnss3 (debian)
  warning[W-RUN-011]: local/browser declares system fonts for chromium, and this host has none; the artifact names no package for ubuntu, debian
  warning[W-RUN-011]: local/browser declares program_folder . for chromium, and it is not granted: program not found on PATH
```

**Fires when** a tool the capsule pins with an `operator` lock origin declares a
[need](containment.md#declared-program-needs) for a program `capabilities.shell.allow` grants, and
the need is reported `missing`: it resolves to nothing on this host, its program is not on `PATH`,
or what it resolves to is a location no need may reach.

[`mur doctor`](cli.md#mur-doctor) prints one line per missing need and counts each among its
warnings. Nothing is refused: a launch grants the needs this host has and reports the rest under
`declared_needs`.

| Why the need is missing | The line ends with |
|---|---|
| It resolves to nothing on this host | `this host has none; install <package> (<distribution>)`, the need's `packages` entry for this host's os-release `ID`, else for each `ID_LIKE` word in order (read from `/etc/os-release`, else `/usr/lib/os-release`). With no entry for this host: `the artifact names no package for <IDs checked>` |
| Its program is not on `PATH`, or it resolves to a location no need may reach | `it is not granted: <reason>`, with no package: installing one would not change it |

**What to do:** install the package named, or the one that provides the need on this
distribution. For a need that is not granted, put the program on `PATH`, or install the library
or file where the reason shows it is not under the home folder or a folder the capsule can write.

### W-RUN-012 — a pinned program with no usable copy { #w-run-012 }

```text
  warning[W-RUN-012]: local/pinned-tool pins fixture-prog for linux-x86_64, and the store holds no copy; run mur install
  warning[W-RUN-012]: local/pinned-tool's pinned copy of fixture-prog fails its checksum: files/fixture/data.txt changed since install; run mur install to fetch it again
  warning[W-RUN-012]: local/pinned-tool pins no download of fixture-prog for darwin-x86_64, and this host has no fixture-prog
```

**Fires when** a tool the capsule pins with an `operator` lock origin
[pins a download](containment.md#pinned-program-downloads) of a program
`capabilities.shell.allow` grants, and:

| Case | Line |
|---|---|
| No program of that name is on `PATH` and the store holds no copy | `… and the store holds no copy; run mur install` |
| A stored file changed, went missing or was added since install, even when a host program runs | `…'s pinned copy of <program> fails its checksum: <file> …` |
| The tool pins no download for this platform and no program of that name is on `PATH` | `… pins no download of <program> for <platform>, and this host has no <program>` |

[`mur doctor`](cli.md#mur-doctor) prints one line per program under `Pinned programs:` and counts
each warning with a `Fix:` line. Nothing is refused: a command naming the program fails as an
unknown command does.

**What to do:** run `mur install` in the project, which fetches a missing copy and replaces one that
fails its checksum. With no download for this platform, install the program so it is on `PATH`.

### W-RUN-013 — a process harness's login was not checked { #w-run-013 }

```text
  ⚠  warning[W-RUN-013]: login not checked — the harness has no way to report its login without a turn
```

**Fires when** [`mur doctor`](cli.md#doctor-process-harness) cannot tell whether a
`transport: process` capsule's harness is logged in for this user:

| Cause | The reason after `—` |
|---|---|
| The process driver's [`login-check`](wit-interfaces.md#process-login) is `unavailable` | The driver's reason |
| The login command could not be run, or did not answer within 10 seconds | `it could not be run: …` or `it did not answer within 10s` |
| The driver could not read what the command printed (`read-login` returned `unknown`, or failed) | The driver's reason, or its failure |

Nothing is refused, and `mur run` never asks: a harness that is logged out fails its first turn
with [`E-RUN-033`](#e-run-033).

**What to do:** check by hand that the harness is logged in as this user on this host.

### W-RUN-014 — a matching build cache entry was not seeded { #w-run-014 }

```text
warning[W-RUN-014]: build cache entry <entry> matches this work folder's Cargo.lock but was not seeded: <reason>; this run builds without it (https://docs.murmur.nexus/reference/diagnostics/#w-run-014)
```

**Fires when** `mur run` stages a session whose `--workdir` holds a `Cargo.lock` with an entry in the [build cache](cli.md#mur-build-cache), and the entry cannot be copied into the session:

| Cause | The reason |
|---|---|
| The entry plus what the work folder and the session's `tmp/` and `home/` hold would pass [`capabilities.resources.workdir_max_bytes`](resource-limits.md) | `its <n> bytes and the <m> bytes the work folder and the session's tmp/ and home/ already hold pass capabilities.resources.workdir_max_bytes of <max> bytes` |
| A file of the entry cannot be read | `cannot read <path>: <error>` |
| The entry's `entry.json` cannot be read | `its record cannot be read: <reason>` |
| The entry's dependency units were compiled from folders the work folder does not read its dependencies from ([sources check](cli.md#build-cache-checks)) | `it was built from dependency sources in <seed's folders> but this work folder reads its dependencies from <project's folder>, so Cargo would reuse none of its units` |
| A write into the session's home folder failed | `copying into <path> failed: <error>` |

The size and sources checks run before anything is copied. Whatever was copied is removed, `CARGO_TARGET_DIR` is not set, and the session runs and builds without the seed. `session_start.build_cache` records the same reason with `outcome: "skipped"`.

**What to do:** raise `capabilities.resources.workdir_max_bytes`, fix the entry's permissions, or add the entry again. For a sources mismatch, build the seed in a clone whose `.cargo/config.toml` points at the same dependency folder as the work folder's, then add it again; [`mur build-cache check`](cli.md#mur-build-cache) shows both folders.

### W-RUN-015 — a granted program that cannot run in this capsule { #w-run-015 }

```text
[mur doctor] warning[W-RUN-015]: unshare is in capabilities.shell.allow and cannot run in this capsule: the capsule's seccomp filter refuses unshare, setns, mount, pivot_root and chroot at every contained floor; unshare exited 1
```

**Fires when** [`mur doctor --programs`](cli.md#doctor-programs) starts a program
`capabilities.shell.allow` grants inside the sandbox this capsule would get on this host, and the
probe does not exit 0. The line goes to stderr and the warning is counted. The finding's `subject`
is the program, its message
`<program> is in capabilities.shell.allow and cannot run in this capsule: <reason>`, and its `Fix:`
the probe's grant, or `see the Programs section of mur doctor --programs` when the cause
(`failed`, `timed-out`) has none. The [causes](cli.md#doctor-programs-causes) table lists each
cause and its grant.

Nothing is refused: `mur run` still launches, and a command naming the program fails as the probe
did.

### W-RUN-016 — an open-file limit too low for many launches at once { #w-run-016 }

```text
[mur doctor] warning[W-RUN-016]: the open-file limit here is 1024 (hard 1048576), below 65536: a launcher started with it runs out of file descriptors with a few hundred capsules in flight
```

**Fires when** [`mur doctor`](cli.md#doctor-cgroup-scope) reads a soft open-file limit
(`RLIMIT_NOFILE`) that is finite and below 65,536. The line goes to stderr and the warning is
counted. The finding's `block` is `cgroup-scope` and its `subject` is `null`. The check runs for
every project, whether or not its capsule runs a subprocess, because the limit belongs to the shell
or unit that starts the launcher. An unlimited or unreadable limit, and any host that is not Linux,
gives no warning.

**Why 65,536:** a launcher started at a soft limit of 1,024 failed at about 500 launches in flight.
It holds about two descriptors per launch in flight, its pipes to each `mur run`. 65,536 is the
value [Prepare a server for many capsules](../how-to/prepare-a-server-for-many-capsules.md#open-files)
sets, so applying the fix silences the warning.

**Fix:** raise the limit where the launcher starts. The `Fix:` line names the form the hard limit
allows:

| Hard limit | `Fix:` |
|---|---|
| Unlimited, or at least 65,536 | `raise it where the launcher starts: LimitNOFILE=65536 in its systemd unit, or ulimit -n 65536 in its shell — see …` |
| Below 65,536 | `raise it where the launcher starts: LimitNOFILE=65536 in its systemd unit; ulimit -n 65536 needs a hard limit of at least 65536, and this one is <hard> — see …` |

Nothing is refused: the verdict stays `ready` and the exit status `0`. `mur run` does not print
this warning.

### W-RUN-017 — the record of a run that succeeded was not removed { #w-run-017 }

```text
warning[W-RUN-017]: trace.records: on_failure could not remove the records of a session that succeeded; <path> is left behind: <error> (https://docs.murmur.nexus/reference/diagnostics/#w-run-017)
```

**Fires when** a `mur run` under [`trace.records: on_failure`](manifest.md#trace-records-on-failure)
ends `status: ok`, has written its `--output` file, and a step of the removal fails:

| `<path>` | Removed |
|---|---|
| `<manifest-dir>/workdir/<session-id>` | The work folder the runtime created for a launch without `--workdir`. The records directory has not been touched. |
| The records directory | Part of it, or nothing. While `trace.jsonl` is left it says `trace_records: "on_failure"` and ends `exit_status: "ok"`. |
| An empty directory above the records directory, under `~/.murmur/records` | The whole records directory, and every empty directory below `<path>`. |

A link where a directory is expected is refused rather than followed, and is a cause like any
other. The warning goes to stderr once per launch. The run's exit status and stdout are those of a
run that succeeded.

**What to do:**

| `<path>` | Remove it with |
|---|---|
| The work folder or the records directory | [`mur trace rm`](cli.md#mur-trace-rm), or [`trace.retain`](manifest.md#trace-retain) at a later launch |
| An empty directory above the records directory | [`mur trace sweep`](cli.md#mur-trace-sweep) |

### W-RUN-018 — one delegated user scope per launch does not survive a burst { #w-run-018 }

```text
[mur doctor] warning[W-RUN-018]: mur doctor runs alone in a delegated user scope: one systemd-run --user --scope per launch serves one launch, and a burst of them fails in systemd-run itself
```

**Fires when** [`mur doctor`](cli.md#doctor-cgroup-scope) runs alone in a delegated user scope the
systemd user manager confirmed, the `delegated-scope` source: started as
`systemd-run --user --scope -p Delegate=yes mur doctor`. Its `bursts:` line reads `not suited`. The
line goes to stderr and the warning is counted. The finding's `block` is `cgroup-scope` and its
`subject` is `null`. The check runs for every project, whether or not its capsule runs a
subprocess.

**Why:** that form gives every launch a `systemd-run` and a scope of its own. On an AWS
`m7i.16xlarge` (64 vCPU, kernel 6.8, systemd 249), 4,000 launches started that way with 800 in
flight gave:

| Measured | Result |
|---|---|
| Failed in `systemd-run`, with `Failed to request invocation ID for scope: Connection timed out` | 481 of 4,000 |
| Launches per second, of the rest | about 20 |
| CPU of the systemd user manager per launch | 41.2 ms |

A launcher started once in one delegated user scope, whose launches adopt that scope as their
delegated parent, ran 223.3 launches per second on the same host with none failed. See
[Routes for a user without root](../how-to/prepare-a-server-for-many-capsules.md#burst-routes).

**Fix:** start the launcher once in one delegated user scope, with `<launcher command>` the program
that starts your `mur run` commands. The line's `echo` enables the controllers the systemd user
manager delegates ([`bursts:`](cli.md#doctor-cgroup-scope)); this one is from a host whose user
manager delegates io:

```text
Fix: start the launcher once in one delegated user scope, so every launch adopts it as its delegated parent: systemd-run --user --scope -p Delegate=yes sh -c 'U=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); mkdir -p "$U/launcher" && echo $$ > "$U/launcher/cgroup.procs" && echo "+memory +pids +cpu +io" > "$U/cgroup.subtree_control" && exec "$@"' sh <launcher command> — see https://docs.murmur.nexus/reference/diagnostics/#w-run-018
```

For a single launch the form is fine, and the warning can be left.

Nothing is refused: the verdict stays `ready` and the exit status `0`. `mur run` does not print
this warning.

### W-RUN-019 — `MURMUR_SUPERVISOR_WORKERS` is not a positive whole number { #w-run-019 }

```text
warning[W-RUN-019]: MURMUR_SUPERVISOR_WORKERS is "<value>", which is not a positive whole number; this run uses <n> async worker threads (https://docs.murmur.nexus/reference/diagnostics/#w-run-019)
```

**Fires when** a launch starts with
[`MURMUR_SUPERVISOR_WORKERS`](cli.md#mur-run-worker-threads) set to a value that is neither empty
nor a positive whole number: `0`, `-1`, `two` and `2.5` all fire it. `<value>` is the value as set,
quoted and escaped, and `<n>` is the count the run uses instead: the default for its kind of run.

The warning goes to stderr once per launch. A delegated child is handed the same value and warns
in its own launch. Nothing is refused: the run goes on with the default count.

**What to do:** set `MURMUR_SUPERVISOR_WORKERS` to a positive whole number, or unset it to keep the
default.

### W-RUN-020 — the configured persistent user scope is not used { #w-run-020 }

```text
[mur doctor] warning[W-RUN-020]: cgroup.user_scope names capsules.service, but a launch here is not attached to it: no unit capsules.service is loaded in the systemd user manager
```

**Fires when** [`cgroup.user_scope`](config.md#cgroup) is set in `~/.murmur/config.yaml` and
[`mur doctor`](cli.md#doctor-cgroup-scope) finds that a launch from this shell would not be
attached to the unit: the first check of
[Persistent user scope](resource-limits.md#persistent-user-scope) that fails is named after the
colon. It does not fire when the setting is unset, or when the delegated parent or `mur`'s own
delegated scope is adopted first (`user scope: <unit> is not needed`). The line goes to stderr and
the warning is counted; the verdict and exit status are unchanged. The finding's `block` is
`cgroup-scope` and its `subject` is `null`.

**What a launch does:** it asks the systemd user manager for a scope of its own, as without the
setting, and prints one line on stderr naming the same reason:

```text
[capsule-runtime] warning: cgroup.user_scope names capsules.service, but this launch is not attached to it (no unit capsules.service is loaded in the systemd user manager), so it asks the systemd user manager for a scope of its own — see https://docs.murmur.nexus/reference/resource-limits/#persistent-user-scope
```

**Fix:** install the unit once with the commands the `user scope:` line's `install it once with:`
prints for its name, or remove `cgroup.user_scope` from `~/.murmur/config.yaml`. For a unit that is
installed but fails a later check, the reason names what to change: `Delegate=yes`, the controllers
the unit delegates or enables, its `cpu.weight`, or its `launches` leaf.

### W-RUN-021 — the launch timeline line was not written { #w-run-021 }

```text
warning[W-RUN-021]: trace.timeline could not append the line for session ses_0192aaaa00007000800000000000cafe to /home/dev/.murmur/records/timeline.jsonl: No space left on device (os error 28) (https://docs.murmur.nexus/reference/diagnostics/#w-run-021)
```

**Fires when** a session of a capsule that sets
[`trace.timeline: true`](manifest.md#trace-timeline) writes its `session_end` and cannot append
its line to `~/.murmur/records/timeline.jsonl`. The cause follows the path:

| Cause | Printed after the path |
|---|---|
| The records root cannot be opened | The error opening it |
| `timeline.jsonl` is a link, not a regular file, or has more than one hard link | The refusal, naming `timeline.jsonl` |
| The write failed: a full disk, a read-only file system | The write error |
| The write was short | `short write: <n> of <m> bytes` |
| The line would be longer than 1,024 bytes | `the line is <n> bytes, longer than the 1024-byte limit; nothing was written` |

A failed rotation of a full file is named in parentheses only when the line could not be written
afterwards. The warning goes to stderr once, from the session that failed.

**What is left:** the session has no line in the timeline. Its outcome, exit status, stdout and
record are unchanged: a successful `mur run` still removes its record, a failed one keeps it.

**What to do:** free disk space, or make `~/.murmur/records` a directory you own and can write;
replace a link or other entry at `~/.murmur/records/timeline.jsonl` with nothing, and the next
session creates the file. A line over 1,024 bytes comes from a capsule name or version that long;
shorten it.


### W-RUN-022 — a build cache entry built from other dependency sources { #w-run-022 }

```text
warning[W-RUN-022]: mur build-cache add: it was built from dependency sources in /home/alice/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f but the project at /home/alice/src/app reads its dependencies from /srv/vendor, so a capsule seeded with it gets no reused units: Cargo compiles every dependency again (https://docs.murmur.nexus/reference/diagnostics/#w-run-022)
```

**Fires when** [`mur build-cache add`](cli.md#mur-build-cache) reads, from the target folder's dep-info files, the folders its dependency units were compiled from, and none of them is the folder the `--lockfile`'s project reads its dependencies from ([sources check](cli.md#build-cache-checks)):

| Seed's folders | Project's folder |
|---|---|
| A `directory` source | Another `directory` source, or Cargo's registry |
| Cargo's registry | A `directory` source |

The entry is stored all the same. A capsule whose work folder reads from another folder has it left out at staging with [`W-RUN-014`](#w-run-014).

**What to do:** build the target folder in a clone whose `.cargo/config.toml` points at the folder the capsules' work folders read from, and add it again.

### W-RUN-023 — an older `mur` comes first on `PATH` { #w-run-023 }

```text
[mur doctor] warning[W-RUN-023]: the first mur on PATH, /home/dev/.local/bin/mur (0.14.0), is older than /home/dev/.cargo/bin/mur (0.15.0): typing `mur` runs the older one
```

**Fires when** [`mur doctor`](cli.md#doctor-mur-on-path), in a project or a formation directory,
finds the first `mur` on `PATH`, the one typing `mur` runs:

| First `mur` on `PATH` | The warning names |
|---|---|
| Older, by semver precedence, than another `mur` doctor found: the running binary or a later `PATH` entry | Both paths and both versions. The newer one is the first listed that holds the newest version |
| Not the running binary, and its `--version` could not be read | Its path and the reason, and the running binary's path and version |

The line goes to stderr and the warning is counted. The finding's `block` is `host` and its
`subject` is the first `mur`'s path. A different file of the same version is not warned about, nor
is a later `mur` whose version could not be read.

A `mur` older than the subcommand typed answers `unrecognized subcommand`, whichever newer `mur`
is installed further down `PATH`.

**Fix:** remove the first `mur`, or put the newer one's directory first:

```text
Fix: remove /home/dev/.local/bin/mur, or put /home/dev/.cargo/bin before /home/dev/.local/bin in PATH
```

Nothing is refused: the verdict stays `ready` and the exit status `0`. `mur run` does not print
this warning.

### W-RUN-024 — an optional gateway credential is found nowhere { #w-run-024 }

```text
[capsule-runtime] warning[W-RUN-024]: optional gateway credential GOOGLE_CALENDAR_TOKEN of artifact 'local/calendar' was found nowhere (looked in oauth.GOOGLE_CALENDAR_TOKEN and credentials.GOOGLE_CALENDAR_TOKEN in /home/dev/.murmur/config.yaml, and the environment variable GOOGLE_CALENDAR_TOKEN); the capsule launches, and every keyed request of 'local/calendar' fails with E-RUN-069 — see https://docs.murmur.nexus/reference/diagnostics/#w-run-024
```

**Fires when** an artifact entry's `gateway.api_key: ${NAME}` is on an entry that writes
[`gateway.required: false`](manifest.md#gateway-required), and no source holds `NAME`: no
`control.secrets` name, no `oauth.NAME` entry, no non-empty `credentials.NAME` in
`~/.murmur/config.yaml`, no non-empty environment variable `NAME`.

| Command | What it does |
|---|---|
| `mur run` | Prints the line once per such credential at launch, then launches. Every keyed request of the artifact fails with [`E-RUN-069`](#e-run-069) and nothing reaches its upstream; its other requests and every other artifact work as before. [`session_start.gateways[].credential_source`](observability-schemas.md#session-trace-tracejsonl) is `"unresolved"` |
| `mur doctor` | Lists the variable as `✗ NAME   unset (optional)` and records a warning with `block` `environment` and `subject` `NAME`, instead of [`E-CAP-014`](#e-cap-014). A name also referenced by a required entry or by `capabilities.env.allow` stays `E-CAP-014` |

Nothing is refused, and the verdict and exit status of `mur doctor` do not change.

**Fix:** store the key with `mur config set -g credentials.NAME <key>`, or export `NAME`, and
relaunch: a credential found nowhere at launch is not looked for again during the session. Or
leave it, when the artifact is meant to run without it.

### W-SEC-001 — No kernel sandbox on this platform { #w-sec-001 }

**Fires when:** `capabilities.shell.allow` is non-empty and the host resolves to the
Environment-only tier — see [Subprocess enforcement tiers](containment.md#subprocess-enforcement-tiers) for which
hosts those are and why it is permanent there.

**Why it matters:** shell subprocesses on this host get environment-level protection only — a
synthetic `HOME` and credential env-stripping. No kernel enforcement constrains what they can read,
execute, or reach on the network.

**What to do:** treat `capabilities.shell.allow` and `capabilities.network.allow` as advisory on
this platform, not a security boundary. For kernel enforcement, run the capsule on a host that
resolves to an enforcing tier (see
[Subprocess enforcement tiers](containment.md#subprocess-enforcement-tiers)). If the capsule ingests untrusted
external content, use the
[data/action phase-separation pattern](../concepts/access-control.md#threat-model) instead of relying on the
allowlists to contain a compromised subprocess.

---

### W-SEC-002 — Landlock unavailable, filesystem scope unenforced { #w-sec-002 }

**Fires when:** `capabilities.shell.allow` is non-empty and the host resolves to the Seccomp-only
tier — see [Subprocess enforcement tiers](containment.md#subprocess-enforcement-tiers).

**Why it matters:** filesystem reads and writes outside the capsule workdir are not kernel-enforced
at all on this tier. **Nor is exec:** `capabilities.shell.allow` is enforced by granting the
Landlock `Execute` right on exactly the allowlisted binaries, so without Landlock there is no exec
mediation here and a shell subprocess can run any binary its uid can reach.

The [fixed capsule device set](containment.md#capsule-device-set) is a Landlock rule list, so it
does not apply here either — and the direction of that gap is worth being explicit about. Without
Landlock there is nothing to grant *and* nothing to deny: a capsule here can open `/dev/null`,
`/dev/zero` and `/dev/urandom`, but equally `/dev/random`, `/dev/mem` and any raw block device its
uid can reach.

What survives on this tier is everything that needs no Landlock — the shell child's capability drop
and the `socket(2)` domain denial, both described under
[What every Linux tier grants](containment.md#subprocess-enforcement-tiers). A host stuck below
kernel 5.13 is therefore not exposed to the `/var/run/docker.sock` escape.

**What to do:** upgrade the host kernel to move to the Full tier. Until then, treat filesystem scope
and exec scope as advisory on this host — neither has a mechanism here. This is also why this tier
cannot reach the `scoped` containment class.

---

### W-SEC-003 — `bash` bypasses the network allowlist { #w-sec-003 }

**Fires when:** `capabilities.shell.allow` contains the literal entry `"bash"` and
`capabilities.network.allow` is non-empty, on a host that resolves to the Environment-only tier
(see [W-SEC-001](#w-sec-001)). On the enforcing tiers a `bash` subprocess's own outbound
connections *are* constrained by the same allowlist, so this warning does not fire there.

**Why it matters:** `capabilities.network.allow` constrains requests the runtime itself makes
(outbound HTTP from tool and driver components). It does not constrain a `bash` subprocess's own
outbound connections on this tier — `bash` can reach any host regardless of what
`network.allow` declares.

**Maximum-risk combination:** `bash` in `shell.allow` combined with any external-fetch
capability (`network.allow`, or a tool/driver artifact that fetches independently) gives a
capsule both exposure to untrusted content and unchecked shell authority to act on it — see the
[threat model](../concepts/access-control.md#threat-model) for the full picture alongside prompt
injection.

**What to do:** run on a host that resolves to an enforcing tier (see
[Subprocess enforcement tiers](containment.md#subprocess-enforcement-tiers)), or avoid pairing `bash` with a
non-empty `network.allow` on platforms without one. Declaring `sh` or `zsh` instead only silences
the warning: the check matches the literal string `bash`, and the exposure is the same.

---

### W-SEC-004 — Literal secret in manifest { #w-sec-004 }

**Fires when:** `mur build` scans `murmur.yaml` and finds a credential-shaped field — one whose
key contains `api_key`, `token`, `secret` or `password` — holding a string that is not a
`${VAR_NAME}` reference and is either longer than 8 characters or begins with a known API-key
prefix (`sk-`, `sk-ant-`).

**Why it matters:** a literal secret in `murmur.yaml` ships inside the built artifact and is easy
to accidentally commit to version control.

**What to do:** replace the literal value with a `${VAR_NAME}` reference and inject the real
value via environment at run time. The build still succeeds — this is a warning, not a blocker —
but the artifact should not be published or committed until the literal is removed.

---

### W-SEC-005 — Linux kernel enforcement is in force { #w-sec-005 }

**Fires when:** `capabilities.shell.allow` is non-empty and the host resolves to the **Full** or
the **Sealed** tier (see
[Subprocess enforcement tiers](containment.md#subprocess-enforcement-tiers)). The strongest tiers
warn rather than stay silent, because each is a scope with documented exceptions and silence would
imply it has none.

**What the message says.** On the Full tier it names what the Landlock scope, the fixed device set,
the `socket(2)` domain deny and the default-deny syscall allowlist cover, including the read-only
[name-resolution files](containment.md#command-name-resolution-files) and the read-and-list grant on
the session's [private `/proc`](containment.md#capsule-proc) — see
[Subprocess enforcement tiers](containment.md#subprocess-enforcement-tiers) for the full grant. On
the Sealed tier it names what the composed root adds, and that its `/proc` is a bind of the
session's private `procfs`: the session's own processes and the kernel's world-readable files, with
no host process in it. Commands on both tiers run in the session's own PID namespace, so no host
process can be signalled from inside.

Where the host cannot mount a private `procfs`, `/proc` is the host's on both tiers and Landlock
refuses every open beneath it. What still reaches outside the capsule then:

| Call | What it reaches |
|---|---|
| `stat(2)` on `/proc/<pid>` | That a host process exists, its owner and its start time |

**The one documented exception a manifest controls.**
[`capabilities.network.unix_sockets: true`](manifest.md#field-capabilities) re-widens the
`AF_UNIX` half of the domain deny. Nothing else on the list has an opt-out:

| `socket(2)` domain | Default | Can a manifest widen it? |
|---|---|---|
| `AF_UNIX` | denied (`EACCES`) | yes — `capabilities.network.unix_sockets: true` |
| `AF_NETLINK` | denied (`EACCES`) | **no** |
| `AF_PACKET` | denied (`EACCES`) | **no** |
| `AF_INET`, `AF_INET6`, everything else | unaffected | governed by `capabilities.network.allow` — TCP and UDP by IP destination |

That key is coarse on purpose: it is a whole address family, not a per-socket-path allowlist, so
declaring it `true` re-exposes every unix socket the process can reach — `/var/run/docker.sock`,
which is host root, included. Landlock cannot substitute for it at any ABI, because ABI v6's
`LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET` scopes *abstract* unix sockets only and `docker.sock` is a
pathname socket. Declare it only when a shell tool genuinely needs a local daemon socket. `AF_UNIX`
is also how glibc's NSS reaches `nscd` and how `syslog(3)` reaches `/dev/log`, so the default deny
is the mechanism on this list most likely to interfere with an existing workload.

**Side effect worth knowing about:** the shell child's capability drop also removes
`CAP_DAC_OVERRIDE` from a root-run capsule's subprocess, so it no longer bypasses ordinary
file-permission checks. That is intended: a shell step that relies on root's usual "can read
anything" posture fails under it.

**What to do:** keep `shell.allow`, `network.allow` and `filesystem.scope` as narrow as the task
genuinely needs, and don't run `mur run` as root if you can avoid it — a non-root capsule never had
the `CAP_MKNOD` the workdir device-node restriction exists to backstop.

---

### W-SEC-006 — Inert sub-key in a hook's `capabilities:` block { #w-sec-006 }

**Fires when:** a `runtime: hook` artifact entry's `capabilities:` block declares `shell`,
`spawn`, `env`, `limits.memory_bytes`, `limits.table_elements`, `limits.instances`, `resources` or
`containment`. Per-hook grants (see [`artifacts[].capabilities`](manifest.md#hook-capabilities))
read only `network`, `filesystem`, `state`, `task_io`, `conversation` and
`limits.deadline_seconds` — the others are structurally accepted but nothing enforces them
per-hook. Each is named by its full key:

```text
[capsule-runtime] warning[W-SEC-006]: hook 'compactor' declares capabilities.limits.memory_bytes which the runtime does not apply per-hook — only capabilities.network, capabilities.filesystem, capabilities.state, capabilities.task_io, capabilities.conversation and capabilities.limits.deadline_seconds govern a hook (https://docs.murmur.nexus/reference/diagnostics/#w-sec-006)
```

**Why it matters:** an operator who declares, say, `capabilities.shell.allow` on a hook entry
expecting it to scope that hook's shell access would otherwise have no signal that the runtime
never reads it there — it is silently inert rather than rejected.

**What to do:** remove the inert sub-key from the hook's entry. Shell, spawn, env, the memory,
table and instance limits, resources and the containment floor are capsule-wide concerns — declare
them in the top-level `capabilities:` block instead. See [Hook capabilities](manifest.md#hook-capabilities) for
the full rules on what a per-hook grant does and does not cover.

---

### W-SEC-007 — Per-artifact network entry outside the capsule ceiling { #w-sec-007 }

**Fires when:** a `runtime: tool` or `runtime: driver` entry's `capabilities.network.allow` names
an entry the capsule-wide top-level `capabilities.network.allow` does not itself allow. Per-artifact
capabilities *narrow* (see [Tool and driver capabilities](manifest.md#tool-capabilities)):
the effective grant is `declaration ∩ ceiling`, so the uncovered entry is dropped from that
artifact's grant rather than granted. Staging continues.

A bare host (`api.example.com`) is broader than a scheme-bound ceiling entry
(`https://api.example.com`) because it spans both schemes and every port, so it is *not* covered
and will be dropped — this is the most common way to hit this warning by accident.

**Why it matters:** the artifact ends up with **less** access than the entry asked for. Nothing is
widened, so this is never an escalation — but a tool that silently cannot reach a host it was
"granted" fails in a way that is hard to trace back to the manifest.

**What to do:** either add the host to the capsule-wide `capabilities.network.allow` (if the whole
capsule should be able to reach it), or make the per-artifact entry at least as specific as the
ceiling entry it should sit under, or delete it if the drop was what you actually wanted.

---

### W-SEC-008 — Unapplied per-artifact grant on a tool or driver { #w-sec-008 }

**Fires when:** a `runtime: tool`/`runtime: driver` entry's `capabilities:` block declares `shell`,
`spawn`, `env`, `limits`, `resources` or `containment` — a per-artifact grant only reads `network`,
`filesystem` and `state` ([`W-SEC-006`](#w-sec-006) is the hook-side twin of this case, where
`task_io` is honored as well).

**Why it matters:** a declared-but-unapplied grant reads like a scoped artifact.

**What to do:** for an inert sub-key, remove it and declare it in the top-level `capabilities:`
block instead.

---

### W-SEC-009 — Interpreter-runtime grant couples the capsule to a host layout { #w-sec-009 }

**Fires when:** the capsule's top-level `capabilities.shell.interpreter_runtime` declares one or
more grants. Fires once per grant, from both `mur run` (at staging) and `mur doctor`.

**Why it matters:** an `interpreter_runtime` grant widens an already-allowlisted binary's Landlock
scope to specific host directories *outside* the workdir so a path-based interpreter (e.g. CPython)
can reach its standard library. A CPython or Perl interpreter needs no grant for its own import
path: `mur` [derives those directories](containment.md#derived-interpreter-runtime) from the
interpreter itself. For any other interpreter the grant is what lets it run, and it
**couples the capsule to a specific host distro/interpreter-version layout**: a grant naming
`/usr/lib/python3.11` stops resolving the moment the host ships Python 3.12, and a capsule that
runs on Debian may not run on Alpine. The durable fix is
[`capabilities.shell.staged_runtime`](containment.md#field-staged-runtime), which bind-mounts a
pinned runtime tree into the capsule's own composed root instead of reaching out to the host's; it
requires an effective `sealed` floor, while `interpreter_runtime` works at `scoped` too.

**What it grants, exactly:** one Landlock rule per named directory, and nothing else. Each directory
carries its own required `list_dir`:

| `list_dir` | Rights granted | Effect |
|---|---|---|
| `true` | `Execute + ReadFile + ReadDir` | The directory's own entries are enumerable — what CPython's `FileFinder` needs for a `sys.path` entry |
| `false` | `Execute + ReadFile` | Files inside can still be opened **by exact name**, but the directory itself cannot be listed |

There is no field that accepts a prefix and expands it, and `ReadDir` is never inferred — it is
granted only where an author wrote `list_dir: true`, and only on that one directory, never on its
parent or siblings. A directory not named in the manifest receives no rule at all.

**What to do:** for an allowlisted CPython or Perl interpreter, delete the grant unless it names a
directory the interpreter does not report on its own import path, such as a virtual environment's
`site-packages`; `mur run --explain-scope` lists what is derived under `derived interpreter
runtime`. A grant naming a trust-store directory such as `/etc/ssl` is not needed when the capsule
declares `capabilities.network.allow`: `mur` [grants the host's trust store](containment.md#trust-store)
then, so delete it. Otherwise, name the narrowest set of directories that actually works — measure the real
requirement with `strace -f -e trace=openat,getdents64 <interpreter> -c "import ..."` rather than
guessing, and set `list_dir: false` on any directory you only open known files inside. Accept
that the capsule is now pinned to this host's interpreter layout, or switch to
`capabilities.shell.staged_runtime` if the capsule can run at an effective `sealed` floor — it
carries no host-layout coupling and fires no `W-SEC-009`.

**Parse-time rejections.** A malformed `interpreter_runtime` fails `mur run`/`mur doctor` with
[`E-MAN-003`](#index) at manifest parse time, naming the offending value:

- a `binary` not present in the same block's `shell.allow` — this mechanism narrows filesystem
  access alongside an exec grant that already exists, and never itself grants exec
- a `dirs[].path` that is not absolute (does not start with `/`)
- a `dirs[]` entry that omits `list_dir` — enumerability is never inferred
- an `interpreter_runtime[]` entry with an empty `dirs` list

---

### W-SEC-010 — No aggregate bound on the subprocess tree { #w-sec-010 }

**Fires when:** the capsule can spawn a subprocess by any route
(`capabilities.shell.allow`, `capabilities.spawn.allow`, or a WASM tool, driver or hook — any `runtime: tool`, `runtime: driver` or `runtime: hook` artifact, or a non-empty `capabilities.install.tool` — because each runs in a [guest worker](../concepts/guest-workers.md) process) and
the host is not Linux — so no cgroup v2 scope can exist for its process tree.

**Why it matters:** `capabilities.resources` bounds subprocesses with two independent mechanisms,
and only the weaker one survives on this platform. Per-process `setrlimit(2)` ceilings still
apply, and still apply as **hard** limits the capsule cannot raise. But every *aggregate* bound —
`cgroup_memory_bytes`, `cgroup_pids_max`, `cgroup_cpu_percent`, `cgroup_io_bytes_per_sec` — is a
cgroup v2 feature, and cgroups are Linux-only. Nothing caps the subprocess tree's total memory,
task count, or CPU.

**`RLIMIT_NPROC` is not a substitute, and this is the specific reason cgroups are required.** It
is a per-**uid** ceiling, not a per-tree one: a fork bomb of distinct, short-lived processes that
fork and exit faster than the count is observed slips past it in practice even when it is set
correctly. Only a cgroup's `pids.max` bounds the tree as a whole. Two further gaps on macOS
specifically: it has no `RLIMIT_AS`, and its `RLIMIT_DATA` is present in the headers but not
enforceable (the kernel rejects any finite value with `EINVAL`), so
`capabilities.resources.memory_bytes` has no effect there either — a subprocess's memory is
bounded neither per-process nor in aggregate.

**The failure mode is denial of service.** A capsule that exhausts host resources has not read,
written, or reached anything outside its granted scope.

**What to do:** run capsules that spawn subprocesses on a Linux host with systemd user cgroup
delegation configured, where the aggregate bounds are real — see
[Verification](containment.md#verification) for how those bounds are checked by hand. On this platform,
treat `capabilities.resources`' `cgroup_*` fields as declared-but-inert and do not rely on them.
This is **permanent** on this platform, exactly like [`W-SEC-001`](#w-sec-001): a kernel without
cgroups cannot grow them.

Note the asymmetry with Linux, which is deliberate: there, the same condition (can spawn a
subprocess, no cgroup scope available) is a **refused launch** with `E-RUN-012`, not a warning —
on Linux a missing scope is a host misconfiguration an operator can fix, while here it is a
property of the platform.

---

### W-SEC-011 — Executable workdir makes `shell.allow` advisory { #w-sec-011 }

**Fires when:** the manifest declares
[`capabilities.filesystem.workdir_exec: true`](containment.md#field-workdir-exec). Once, at
staging, on stderr — from both `mur run` and `mur doctor`.

**Why it matters:** `capabilities.shell.allow` is enforced by granting the Landlock `Execute` right
on exactly the allowlisted binaries' own paths and withholding it everywhere the capsule can write
— above all its own work folder. `workdir_exec: true` gives that right back to the workdir. From
then on, a binary the agent compiles, downloads, unpacks or renames inside its workdir executes
regardless of what the allowlist says. There is no name check to defeat, because there is no name
check: the kernel is granting `Execute` on the path, and the path is inside the granted directory.

This is a *stated trade*, not a defect. Compile-and-run workloads — a capsule that runs
`gcc`/`cargo build` in its workdir and then executes the artefact — need it, and there is no
narrower form of the grant that distinguishes "a binary this capsule compiled" from "a binary this
capsule downloaded". What the runtime refuses to do is let the trade be silent.

**What the runtime does about it, beyond this warning:**

* the capsule's achieved containment class is **`advisory`**, on every host — including a
  Landlock-capable one that would otherwise report `scoped` or `sealed`;
* `mur run --explain-scope` prints `workdir exec: true` next to that `advisory`;
* `trace.jsonl`'s `session_start` event carries `workdir_exec: true`, so a completed session's
  record shows which guarantee was in force;
* declaring it alongside `capabilities.containment: scoped` (or `sealed`) refuses the launch with
  `E-CAP-003`, before any registry pull, artifact compile or workdir creation. The refusal text
  names the manifest key rather than a host mechanism, because no host can satisfy the pair.

**What to do:** remove `workdir_exec` if the capsule does not genuinely need to run something it
produced — that is the default, and it makes `capabilities.shell.allow` a boundary the kernel
enforces rather than a convention. If the capsule does need it, keep the declared containment floor
at `advisory` and treat `shell.allow` as documentation of intent, not as containment: use the
[data/action phase-separation pattern](../concepts/access-control.md#threat-model) to bound what the capsule
can be induced to build and run, and give it no network allowlist entry it does not need.

---

### W-SEC-012 — A compiler driver's toolchain has no `Execute` grant { #w-sec-012 }

**Fires when:** the capsule's declared containment floor is
[`sealed`](containment.md#field-containment) **and** `capabilities.shell.allow` names a known
compiler driver — `cc`, `gcc`, `g++`, `c++` — whose helper binaries have no grant carrying the
Landlock `Execute` right. Once per uncovered helper, at staging, on stderr, before any registry
pull or workdir creation. Also printed by `mur doctor`, which never launches anything.

**Why it matters:** `cc` compiles nothing. It forks and execs a front end (`cc1` for C, `cc1plus`
for C++), an assembler (`as`), a linker (`ld`) and a linker wrapper (`collect2`). Those are
separate binaries, and none of them appears in `cc`'s own `DT_NEEDED` closure — so the derivation
that stages an allowlisted binary's shared libraries into the composed root stages none of them.

They are still *present* inside the root, because they live under `/usr`, which
[`sealed`](containment.md#field-containment) bind-mounts read-only into every composed root.
What they do not have is permission to run: that fixed tree is granted `ReadFile + ReadDir` and
deliberately **not** `Execute`, because it is the one grant covering whole host trees the manifest
never named — it has to make them readable without making them runnable. The result is a capsule
where `cc --version` prints a version and the first real compile dies partway through, with an
exec failure on a path that is demonstrably right there.

**Example.** A capsule declaring `containment: sealed` and `shell.allow: [cc]` on a Debian-family
host gets, at staging:

```text
[capsule-runtime] warning[W-SEC-012]: capabilities.shell.allow grants the compiler driver 'cc',
but its helper 'cc1' at /usr/libexec/gcc/x86_64-linux-gnu/13/cc1 has no grant carrying the
Landlock Execute right under the 'sealed' composed root — ...
```

**What to do:** declare an
[`interpreter_runtime`](manifest.md#field-capabilities) (or
[`staged_runtime`](containment.md#field-staged-runtime)) grant for the driver, naming the
directories its helpers live in. Both grant shapes carry `Execute`, which is exactly what is
missing. Measure the directories on the host rather than guessing them:

```bash
cc -print-prog-name=cc1        # /usr/libexec/gcc/x86_64-linux-gnu/13/cc1
cc -print-prog-name=as         # `as` — deferred to PATH, i.e. /usr/bin/as
```

The warning itself names the helper's containing directory, so the common case is a copy-paste.

A driver that cannot be run to answer those questions gets [`W-SEC-029`](#w-sec-029) instead,
and no `W-SEC-012` for the helpers it was not asked about.

#### Why this warns where `E-CAP-006` refuses { #w-sec-012-vs-e-cap-006 }

Both fire only under a declared `sealed` floor, and both are about a `shell.allow` binary that
starts and then cannot finish. They differ in what is known:

| | [`E-CAP-006`](#e-cap-006) (refusal) | `W-SEC-012` (warning) |
|---|---|---|
| Trigger | an allowlisted `#!` script with no covering grant | an allowlisted compiler driver with an uncovered helper |
| Evidence | categorical — a script's ELF closure is *empty*, so staging it stages nothing it imports | heuristic — a `-print-prog-name=` probe over a fixed table of four driver names |
| Failure it predicts | a missing-module error inside the root, not a denial | an exec failure partway through a compile |
| Outcome | launch refused before any registry pull | launch proceeds, operator warned |

A capsule may compile successfully without every probed helper — a link-only workload never reaches
`cc1` — and a driver family outside the table is not probed at all, so refusing a launch on this
evidence would block capsules that would have worked.

---

### W-SEC-013 — Unprivileged user namespaces are unrestricted host-wide { #w-sec-013 }

**Fires when:** AppArmor is enabled on this host and
`kernel.apparmor_restrict_unprivileged_userns` is `0`. Once per launch, on stderr:

| Command | Prints it |
|---|---|
| `mur run` | Once, at staging |
| `mur run --roster` | Once, from the launcher, after the roster is admitted and before any member starts |
| A formation member, or a sub-capsule a capsule delegates to or a plan step starts | Never: the runtime that starts it sets `MURMUR_HOST_WARNINGS_REPORTED=1` in its environment |
| `mur doctor` | Always |

A `mur run` started with `MURMUR_HOST_WARNINGS_REPORTED=1` does not print it. Only the value `1`
silences it, and only on stderr: `session_start` still records the grant.

**Why it matters:** `capabilities.containment: sealed` and the capsule network namespace both need
an unprivileged user namespace, and on an AppArmor host something has to permit it. This warning is
about which of the two permitting postures the host is in — they differ enormously in blast radius:

| Grant | What it permits |
|---|---|
| `profile_confining` | `mur` alone creates unprivileged user namespaces; every other binary stays restricted |
| `restriction_disabled_host_wide` | **every** program on the machine creates them |

The other two values, and the line that prints them, are in
[Where the user namespace comes from](containment.md#userns-grant).

Ubuntu 23.10 and later ship the restriction on precisely because unprivileged user namespaces are a
recurring local privilege-escalation surface. Switching it off works, and on a host where no profile
can be loaded it is the right answer — but it is not the configuration murmur ships, and a `sealed`
result obtained that way is a different security statement from one obtained through the profile.

**What the runtime does about it, beyond this warning:** nothing is refused, and no exit code
changes — `mur doctor` on a project whose artifacts all check out still exits `0`. The grant is
*recorded* in the three places it can be read back:

* `mur doctor` prints an `AppArmor / user namespaces` block naming the grant;
* `mur run --explain-scope` prints `userns grant:` in its Containment block, and
  `--explain-scope --json` carries `userns_grant`;
* `trace.jsonl`'s `session_start` event carries `userns_grant` next to `containment_achieved`, so a
  finished session's record shows which of the two mechanisms was in force.

**What to do:** if the narrow grant is available to you, take it —

```sh
# 1. restore the hardening, removing any drop-in that disables it
sudo rm -f /etc/sysctl.d/*-userns.conf
sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=1

# 2. install and load the profile shipped with mur
sudo install -m 644 packaging/apparmor/mur-sealed /etc/apparmor.d/mur-sealed
sudo apparmor_parser -r /etc/apparmor.d/mur-sealed
```

Running a build out of a checkout, where the binary is `./target/debug/mur` or
`./target/release/mur` and no shipped profile attaches to it, use
`sudo scripts/install-dev-apparmor.sh` — it generates and loads the same grant for those two paths,
so a from-source developer never needs the host-wide sysctl. Then re-run `mur doctor` and expect
`userns grant: profile_confining`.

If the host genuinely cannot load a profile, keep the sysctl and keep this warning: it is a record
of the posture, not a defect to silence.

#### The installed-profile comparison { #w-sec-013-profile-drift }

`mur doctor` also compares `/etc/apparmor.d/mur-sealed` byte-for-byte against the profile the
running `mur` build ships, and prints both SHA-256 digests when they differ. That is a **file**
finding and nothing more: AppArmor loads from the kernel's policy cache, so a file can be edited
without `apparmor_parser -r` ever running, and a loaded profile can outlive the file it came from.
The `userns grant` line is the behavioural answer and stays the source of truth — the comparison
never changes a containment class and never changes an exit code.

Local customisation belongs in `/etc/apparmor.d/local/mur-sealed`, which both shipped profiles
`include if exists` and which is deliberately not hashed.

---

### W-SEC-014 — a capsule-wide `capabilities.state` block grants nothing { #w-sec-014 }

**Fires when:** the capsule's own top-level `capabilities:` block declares `state`. Once, at
staging, on stderr.

**Why it matters:** a [durable state store](workdir.md#state-store) is granted per *artifact* — it
is the `runtime: tool`, `runtime: driver` or `runtime: hook` entry that receives the second directory.
The capsule's own component is built with no artifact grant at all, so a top-level declaration reaches
nothing: no directory is created and no `state` path exists for anybody. Without this warning the
only signal is a store that never appears.

```text
[capsule-runtime] warning[W-SEC-014]: capsule-wide capabilities.state is declared, but a durable state store is granted per artifact — nothing reads a top-level declaration, so no store was created and no 'state' preopen exists. Move the block onto the tool, driver or hook entry that needs it (https://docs.murmur.nexus/reference/diagnostics/#w-sec-014)
```

**What the runtime does about it:** nothing is refused and no exit code changes. The block is
structurally valid, exactly as an inert `shell` block on a hook entry is
([`W-SEC-006`](#w-sec-006)), so it is reported rather than rejected.

**What to do:** move the block onto the artifact entry that needs the store —

```yaml
artifacts:
  - name: murmur/tool-corpus
    version: 0.1.0
    runtime: tool
    capabilities:
      state:
        store: shey
```

Two artifacts that need the same store each declare it, with the same `store:` name. There is no
capsule-wide form: sharing a store is written once per artifact, so reading any one entry tells you
what that artifact reaches.

---

### W-SEC-015 — retired { #w-sec-015 }

Nothing raises this code and nothing reuses it.

---

### W-SEC-016 — a capsule-wide `capabilities.conversation` block grants nothing { #w-sec-016 }

**Fires when:** the capsule's own top-level `capabilities:` block declares `conversation`. Once, at
staging, on stderr.

**Why it matters:** the `murmur:conversation/read` grant is per *hook* — it is the `runtime: hook`
entry whose component imports the interface that receives it. The capsule's own component holds no
artifact grant and compiles against a world with no such import, so a top-level declaration reaches
nothing and no artifact can read the [conversation record](workdir.md#the-conversation-record).

```text
[capsule-runtime] warning[W-SEC-016]: capsule-wide capabilities.conversation is declared, but the murmur:conversation/read grant is per artifact — nothing reads a top-level declaration, so no artifact can read the conversation record. Move the block onto the hook entry that needs it (https://docs.murmur.nexus/reference/diagnostics/#w-sec-016)
```

**What the runtime does about it:** nothing is refused and no exit code changes, on the same terms
as [`W-SEC-014`](#w-sec-014).

**What to do:** move the block onto the hook entry that reads the record —

```yaml
artifacts:
  - name: local/hook-recall
    version: 0.1.0
    runtime: hook
    capabilities:
      conversation:
        read: true
```

---

### W-SEC-017 — `read_only` is advisory for an allowlisted interpreter { #w-sec-017 }

**Fires when:** `capabilities.filesystem.read_only` is non-empty and `capabilities.shell.allow`
names an interpreter — a shell (`bash`, `sh`, `zsh`, `fish`, `dash`, `ksh`) or a general-purpose
one (`python`, `python3`, `perl`, `ruby`, `node`, `deno`, `bun`, `php`, `awk`, `gawk`, `mawk`,
`lua`, `tclsh`, `Rscript`). Once per such binary, at staging, on stderr.

**Why it matters:** the dispatch-time check reads a shell call's argv and its `-c` script body, and
flags what it can positively identify as a write — a redirection, or an argument in a write-target
position of a binary it knows. An interpreter's own file I/O is in neither:
`python3 -c "open(p,'w').write(x)"` is one opaque argument that names no redirection and no
recognized verb. The interpreter can construct a write into a declared read-only subtree, and it
will not be refused.

```text
[capsule-runtime] warning[W-SEC-017]: capabilities.filesystem.read_only is declared and capabilities.shell.allow includes 'python3', an interpreter that can construct a write the dispatch check cannot read — the declaration is advisory for that binary. It still holds for every tool call and for every shell command whose write the dispatch check can identify (https://docs.murmur.nexus/reference/diagnostics/#w-sec-017)
```

**What the runtime does about it:** nothing is refused and no exit code changes. The declaration
still applies in full to every tool call and to every shell command whose write the dispatch check can
identify, and every refusal is still recorded as
[`protected_path_denied`](observability-schemas.md#protected-path-denied).

**What to do:** treat the declaration as advisory for the named binary and decide whether that is
acceptable for this capsule. Removing the interpreter from `capabilities.shell.allow` closes the
gap; keeping it does not weaken any other part of the declaration. See
[Read-only paths](manifest.md#read-only-paths).

---

### W-SEC-018 — a tool's input schema does not say where it writes { #w-sec-018 }

**Fires when:** `capabilities.filesystem.read_only` is non-empty and an installed tool's
`input_schema` declares a path-shaped property (`path`, `file_path`, `filepath`, `filename`,
`file`) or a destination-shaped one (`dest`, `dest_path`, `destination`, `destination_path`,
`target_path`, `output_path`, `out_path`, `new_path`, `to`) that the key-name rules still judge.
Once per such tool, at staging, on stderr, naming every one of those properties.

The decision is per property. Annotating one property answers for that property alone, so a tool
that has declared some of its destinations keeps being asked about the rest. A schema-root
`murmur-destinations` list, including the empty one, answers for the whole tool. A property inside
a subtree declared `murmur-opaque` is never named, because the key-name rules do not descend there
either.

`murmur-opaque` answers for a property only where the schema declares that property an object or an
array. On a string property the dispatch check ignores it and keeps judging the value by key name,
so that property is still named here.

**Why it matters:** with nothing declared, the dispatch-time check guesses which of a tool's inputs
are filesystem destinations from those property names. The guess is wrong in both directions: a
note the tool merely stores, carrying a `{file, text}` pair, is refused as a write, and a
destination under a name no table carries is never checked.

```text
[capsule-runtime] warning[W-SEC-018]: capabilities.filesystem.read_only is declared and the tool 'guessed-tool' declares the property 'file_path' with no murmur annotation in effect — calls naming it are judged by key name. Annotate a destination property with "format": "murmur-destination", any object the tool only stores with "format": "murmur-opaque", and a destination derived from another property — or the absence of any — with the schema-root "murmur-destinations" list (https://docs.murmur.nexus/reference/diagnostics/#w-sec-018)
```

With more than one such property the line names them all: `declares the properties 'file', 'path'
with no murmur annotation in effect — calls naming them are judged by key name`.

**What the runtime does about it:** nothing is refused and no exit code changes. The named
properties keep the key-name rules.

**What to do:** say in the tool's `input_schema` what each named property is. A tool usually needs
more than one of these:

| Declaration | Says |
|---|---|
| `"format": "murmur-destination"` on a string property | That property's value is a file the tool writes |
| `"format": "murmur-opaque"` on an object or array property | That subtree is payload the tool stores, not filesystem intent |
| `"murmur-destinations": ["{repo_path}/.murmur"]` at the schema root | The tool writes a fixed path under another input's value |
| `"murmur-destinations": []` at the schema root | The tool writes nothing named by or derived from its input |

A property that is a destination under some input values and a read source under others — a `repo`
written under `checkout` and read under `log` — cannot be declared either way. It falls back on its
name: if the name is in one of the tables above it keeps the key-name rules and keeps firing this
warning; `repo` is in neither, so a tool with that shape is contained there only by
`capabilities.filesystem.scope`.

The warning is the tool author's to answer, not the operator's: a capsule cannot annotate a tool it
installs, and there is no way to suppress it for one. The entry grammar is in
[Read-only paths](manifest.md#read-only-paths).

### W-SEC-019 — an unrecognized key in `murmur.yaml` { #w-sec-019 }

**Fires when:** `murmur.yaml` carries a key no field of the block it sits in claims. Once per such
key, on stderr, from `mur run` and from `mur doctor` in identical words.

**Why it matters:** the manifest parser sets `deny_unknown_fields` nowhere, so a key it does not
recognize is accepted and applied to nothing. Without this warning a misspelled
`capabilities.filesystem.read-only` and a correctly spelled `read_only` produce the same silent,
successful launch — with opposite protections in force.

The wording distinguishes the two causes. A key within edit distance of one the block does
recognize is a spelling problem:

```text
[murmur-artifact] warning[W-SEC-019]: unrecognized key 'read-only' in capabilities.filesystem — did you mean 'read_only'? The manifest has a spelling problem here: the key was parsed and ignored, so whatever it declared is not in effect. Correct it in murmur.yaml (https://docs.murmur.nexus/reference/diagnostics/#w-sec-019)
```

A key with no near neighbour is one this build does not know, which a newer `mur` may:

```text
[murmur-artifact] warning[W-SEC-019]: unrecognized key 'quantum_teleport' at the top level — this build of mur does not recognize it and no key it does recognize there is close to it, so the key may come from a newer mur. It was parsed and ignored; nothing here says the manifest is misspelled (https://docs.murmur.nexus/reference/diagnostics/#w-sec-019)
```

| Part of the line | What it names |
|---|---|
| `'read-only'` | The key, spelled as the manifest spells it |
| `in capabilities.filesystem` | The block that held it, dotted. A per-artifact block carries its index: `artifacts[0].capabilities.shell`. A top-level key reads `at the top level` |
| `did you mean 'read_only'?` | The nearest key that block does recognize. Absent when none is near |

**What the runtime does about it:** nothing is refused and no exit code changes. The key is
reported and dropped; every other key in its block still parses and still applies. Refusing would
make a manifest written for a newer `mur` unloadable by an older one, which turns every optional-key
addition into a breaking change across a fleet.

**What to do:** correct the spelling when a suggestion is offered. When none is, check whether the
key belongs to a newer `mur` than the one running — `mur --version` against the release the
manifest was written for — and upgrade rather than edit the manifest.

### W-SEC-020 — retired { #w-sec-020 }

Nothing raises this code and nothing reuses it. A delegation's outcome is delivered into the task
that made it on every `lifecycle`, and that task ends any sub-capsule still running when it ends —
see [How the outcome arrives](roost-api.md#how-the-outcome-arrives).

### W-SEC-021 — a declared I/O ceiling did not apply { #w-sec-021 }

**Fires when:** the session was given a cgroup scope and the `io.max` write for
[`capabilities.resources.cgroup_io_bytes_per_sec`](manifest.md#field-capabilities) against that
scope did not succeed. Once per launch, on stderr and in the session's `logs/bootstrap.log`.

```text
[capsule-runtime] warning[W-SEC-021]: the declared capabilities.resources.cgroup_io_bytes_per_sec ceiling did not apply to this session's cgroup scope, so this capsule's subprocess tree has no I/O bandwidth bound; memory.max and pids.max are still enforced on the scope (declared 104857600 bytes/s): the filesystem mounted at /dev/shm is backed by `tmpfs`, which is not a block device, so no io.max ceiling can name one (https://docs.murmur.nexus/reference/diagnostics/#w-sec-021)
```

**Why it matters:** `io.max` names a block device by `MAJ:MIN`, and a filesystem with no block
device behind it — tmpfs, overlayfs, FUSE and network mounts — has none to name. Because a default
ceiling is always applied, every capsule that gets a cgroup scope has a declared I/O ceiling, and
this warning is what says the ceiling is not on the scope.

**What the runtime does about it:** nothing is refused and no exit code changes. `io.max` is the
one cgroup limit this runtime treats as non-fatal; `memory.max` and `pids.max` stay enforced on
the scope and stay fatal on failure. The message names the limits in force: it reads
`memory.max, pids.max and cpu.max` when
[`capabilities.resources.cgroup_cpu_percent`](manifest.md#field-capabilities) sets a CPU cap, and
`memory.max and pids.max` when it does not. See
[Whether the I/O ceiling applied](resource-limits.md#io-max-report).

**What to do:** the same reason this warning carries is in `io_max.reason`, in
`mur run --explain-scope --json` and in `session_start.effective_grants` in `trace.jsonl`. Move the
project onto a block-device-backed filesystem if an I/O bound matters for this capsule; otherwise
the warning is a report and the session is bounded by memory, pids and CPU as declared.

### W-SEC-022 — retired { #w-sec-022 }

Nothing raises this code and nothing reuses it. A shell command that moves to the background
returns a work id on every `lifecycle`, and the agent reads the command's state, waits for it or
stops it by that id with [`background-command`](runtime-provided-tools.md#background-command).

### W-SEC-023 — the session is not addressable { #w-sec-023 }

**Fires when:** a session's [running-capsule record](cli.md#running-capsule-records) could not be
written: an agent session's once its A2A door is open, a
[script capsule](../concepts/capsules.md#script-capsules)'s once its session starts. Once per
launch, on stderr and in the session's `logs/bootstrap.log`.

```text
[capsule-runtime] warning[W-SEC-023]: this session's record under ~/.murmur/running/ could not be written, so `mur watch` and `mur cancel` cannot reach it by session address — only by the URL it announces — and `mur token` cannot read the tokens of an authenticated door: failed to create the directory: Permission denied (os error 13) (https://docs.murmur.nexus/reference/diagnostics/#w-sec-023)
```

A script capsule's warning says what it loses instead:

```text
[capsule-runtime] warning[W-SEC-023]: this session's record under ~/.murmur/running/ could not be written, so `mur ps` cannot list it and `mur-roost` cannot count it: failed to create the directory: Permission denied (os error 13) (https://docs.murmur.nexus/reference/diagnostics/#w-sec-023)
```

**Why it matters:** for a script capsule, the record is what lets [`mur ps`](cli.md#mur-ps) list it
and a `mur-roost` started while it runs count it. For an agent session, the record is what lets [`mur watch`](cli.md#mur-watch) and
[`mur cancel`](cli.md#mur-cancel) name this session from a terminal that never saw its URL. Without
one, the address `mur run` printed is the only way back to the capsule, and it is gone as soon as
that terminal is. It is also where [`mur token`](cli.md#mur-token) reads a token: a capsule declaring
`network.authentication` whose record was not written has no token anyone can read, so its door
refuses every caller.

**What the runtime does about it:** nothing is refused and no exit code changes. An agent session
binds its port, serves its door and runs its tasks exactly as it would have; a script capsule runs
its `run` to the end.

**What to do:** the message carries the reason the write failed, usually a `~/.murmur` that is not
writable or a home directory the host would not resolve. Restore write access to `~/.murmur`, or
set `HOME` to a directory this user owns, and the next launch records itself.

### W-SEC-024 — `capabilities.env.allow` names a credential-shaped variable { #w-sec-024 }

**Fires when:** an entry in [`capabilities.env.allow`](manifest.md#field-capabilities) reaches every
WASM component and its name is credential-shaped. Either rule makes a name credential-shaped:

1. It contains `api_key`, `token`, `secret` or `password`, in any case.
2. One of its segments, split on every character that is not a letter or a digit, is `KEY`, `KEYS`,
   `PASS`, `PASSWD`, `PASSPHRASE`, `CREDENTIAL`, `CREDENTIALS`, `CREDS`, `DSN`, `AUTH`, `PAT` or
   `COOKIE`, in any case.

A name the credential backstop strips never reaches a component and is refused with
[`E-CAP-016`](#e-cap-016) instead. The warning prints once per distinct entry, in declaration order,
on stderr, from `mur run` (including `mur run --explain-scope`) and from `mur doctor` in identical
words.

The rule is measured against a fixed list of 26 names that carry credentials and 16 that do not:

| Result | Names |
|---|---|
| Caught: 22 of 26 | Rule 1 alone catches 6 of 26, including `DATABASE_PASSWORD`, `SLACK_BOT_TOKEN` and `STRIPE_API_KEY`. Rule 2 adds 16, including `PRIVATE_KEY`, `SSH_KEY`, `CREDENTIALS`, `SENTRY_DSN`, `SMTP_PASS` and `GH_PAT` |
| Missed | `DATABASE_URL`, `REDIS_URL`, `DB_PWD`, `CONNECTION_STRING` |
| Warned about but carry no credential | `TOKENIZERS_PARALLELISM`, `CACHE_KEY_PREFIX` |
| Never warned about | `PATH`, `PWD`, `AUTHOR_NAME`, `KEYBOARD_LAYOUT`, `PASSENGER_COUNT` and the other ordinary names on the list |

A name the rule misses is still delivered to every WASM component, so review a connection-string entry such
as `DATABASE_URL` yourself.

A credential-shaped name:

```text
[capsule-runtime] warning[W-SEC-024]: capabilities.env.allow names 'DATABASE_PASSWORD', a credential-shaped variable the credential backstop does not drop — every WASM guest this capsule runs observes the host's value. murmur does not broker this secret and cannot withdraw it: for as long as the capsule runs, the capsule holds it (https://docs.murmur.nexus/reference/diagnostics/#w-sec-024)
```

A credential-shaped name on a capsule whose resolved [`lifecycle.after_task`](manifest.md#lifecycle-after-task)
is `sleep` gets one further sentence, because the capsule holds the value after the task that
launched it is gone:

```text
[capsule-runtime] warning[W-SEC-024]: capabilities.env.allow names 'DATABASE_PASSWORD', a credential-shaped variable the credential backstop does not drop — every WASM guest this capsule runs observes the host's value. murmur does not broker this secret and cannot withdraw it, and lifecycle.after_task: sleep keeps this capsule alive past the task that launched it, so it holds that value with nothing left waiting on it (https://docs.murmur.nexus/reference/diagnostics/#w-sec-024)
```

**Why it matters:** `capabilities.env.allow` is the one grant whose value murmur never issues, sees
or revokes — an operator names a host variable, and the runtime passes it through. The line is how
you tell which of your capsules holds which secret.

**What the runtime does about it:** nothing is refused and no exit code changes. The grant is as
effective as it would be unwarned. The judgment is made from the variable's name alone: the line
reads the same on a host that has the variable set and one that does not, and no value ever appears
in it.

**What to do:** decide whether this capsule should hold that secret for its whole life, and point
the variable at the narrowest credential that does the job — murmur cannot rotate or withdraw it
for you.

A capsule that holds an operator-granted secret for its whole life is a legitimate shape, which is
why this is a warning and not a refusal — including with `after_task: sleep`.
[`lifecycle.after_task`](manifest.md#lifecycle-after-task) is not a trigger on its own: with no
credential-shaped name declared there is nothing being held.

### W-SEC-025 — `capabilities.network.allow` names a gateway's upstream { #w-sec-025 }

**Fires when:** an entry in the capsule-wide
[`capabilities.network.allow`](manifest.md#field-capabilities) matches any artifact's
[`gateway.endpoint`](manifest.md#artifact-gateway), or an entry in an artifact's own
`capabilities.network.allow` matches that artifact's `gateway.endpoint`. Once per matching entry,
naming the entry and the artifact, on stderr, from `mur run` (including `mur run --explain-scope`)
and from `mur doctor`.

```text
[capsule-runtime] warning[W-SEC-025]: capabilities.network.allow entry 'https://api.anthropic.com' names the gateway.endpoint host of artifact 'murmur/driver-anthropic'; the gateway does not use it — the runtime reaches that upstream itself — so the entry only grants tools, subprocesses and artifacts direct reach to that host without the key (https://docs.murmur.nexus/reference/diagnostics/#w-sec-025)
```

For an entry on an artifact's own `capabilities:`, the warning begins
`artifact '<name>' capabilities.network.allow entry`.

The runtime reaches the upstream for the artifact and attaches the key there, so the gateway works
with or without the entry. The entry still grants direct access to that host, without the key.
Remove it unless something other than the gateway needs that host.

### W-SEC-026 — retired { #w-sec-026 }

Nothing raises this code and nothing reuses it. [`spend.machine_tokens_per_day`](config.md#spend)
counts a [`transport: process`](manifest.md#transport-process) capsule's turns from the token
counts the harness reports and its driver relays. Two codes cover what happens around that:

| Code | Covers |
|---|---|
| [`E-RUN-038`](#e-run-038) | A spend ceiling set against a driver that reports no usage |
| [`W-SEC-031`](#w-sec-031) | A harness billing against something other than the subscription |

### W-SEC-027 — a gateway key is read only at launch { #w-sec-027 }

**Fires when:** an artifact's [`gateway.api_key`](manifest.md#gateway-api-key) can only be read at
launch. That is either a literal value in `murmur.yaml`, or a `${NAME}` that
[`credentials.<NAME>`](config.md#credentials) does not hold and the launching shell's environment
supplies. It fires once per such key, naming the artifact, on stderr, from `mur run` (including
`mur run --explain-scope`) and from `mur doctor`.

```text
[capsule-runtime] warning[W-SEC-027]: artifact 'murmur/driver-anthropic' gateway.api_key: ${ANTHROPIC_API_KEY} is read from the environment variable ANTHROPIC_API_KEY, because credentials.ANTHROPIC_API_KEY is not set in the global config, so the key is read once at launch and this capsule cannot pick up a rotated key until it is restarted; store the key with `mur config set -g credentials.ANTHROPIC_API_KEY <key>` to have it re-read (https://docs.murmur.nexus/reference/diagnostics/#w-sec-027)
```

For a literal, the warning names `artifact '<name>' gateway.api_key is written literally in
murmur.yaml` and never prints the value.

**Why it matters:** a key stored with `mur config set -g credentials.<NAME>` reaches every running
capsule on its next keyed request. This capsule keeps the key it launched with, so revoking that key
breaks it until it restarts — for the driver's key, with [`E-RUN-027`](#e-run-027).

**What the runtime does about it:** nothing is refused. Exporting the key is how CI runs are keyed.

**What to do:** store the key with `mur config set -g credentials.<NAME> <key>` and write
`gateway.api_key: ${NAME}` on the artifact's entry. A `${NAME}` that neither the config nor the
environment holds does not warn: the launch is refused with [`E-MAN-003`](#index).

### W-SEC-028 — a file holding a secret is readable by other accounts { #w-sec-028 }

**Fires when:** a path under `~/.murmur` that is expected to be owner-only has a mode wider than
that. It fires from two places, on stderr:

| Source | Fires for | How often |
|---|---|---|
| `mur run` | The config file a capsule reads a `gateway.api_key` from, as [`credentials.<NAME>`](config.md#credentials), when its mode grants any group or other permission | Once per launch. A key from the environment or a literal never fires it, and neither does a re-read while the capsule runs |
| `mur doctor` | Every owner-only entry in [the `~/.murmur` modes table](config.md#murmur-home-permissions) wider than its mode, and every directory wider than `0700` or file wider than `0600` beneath one — under `formations/`, down to each member's directory only | Once per path |

```text
[capsule-runtime] warning[W-SEC-028]: the credential credentials.ANTHROPIC_API_KEY is read from /home/alice/.murmur/config.yaml, which is mode 0644 and readable by other accounts on this host; run `chmod 600 /home/alice/.murmur/config.yaml` (https://docs.murmur.nexus/reference/diagnostics/#w-sec-028)
```

```text
[capsule-runtime] warning[W-SEC-028]: /home/alice/.murmur/deploy_keys/dep_x/id_ed25519 holds SSH private keys and is mode 0644, which other accounts on this host can read; run `chmod 600 /home/alice/.murmur/deploy_keys/dep_x/id_ed25519` (https://docs.murmur.nexus/reference/diagnostics/#w-sec-028)
```

**Why it matters:** any account on the host can read the provider key, deploy key or record the
path holds.

**What the runtime does about it:** nothing is refused and no mode is changed. A wide path was
loosened by hand, restored from a backup, or written by another tool. Inside a
[state store](workdir.md#state-store), it can also be a file or folder that was moved in from
outside the store, or one an earlier version of `mur` let a component create under the umask.

**What to do:** run the `chmod` the warning names. Running `mur config set -g` again also rewrites
`config.yaml` at `0600`.

### W-SEC-029 — a compiler driver could not be asked where its toolchain lives { #w-sec-029 }

**Fires when:** the capsule's declared containment floor is
[`sealed`](containment.md#field-containment), `capabilities.shell.allow` names a compiler driver
that [`W-SEC-012`](#w-sec-012) checks, and running that driver to ask where a helper lives fails
before the driver answers. It fires once per `shell.allow` entry, on stderr, at staging and from
`mur doctor`.

| Failure | Reported as |
|---|---|
| The driver could not be started — for example `Permission denied`, `Text file busy`, or a resource error | The operating system's error message |
| The driver was killed by a signal before it answered | `terminated by signal N` |

```text
[capsule-runtime] warning[W-SEC-029]: capabilities.shell.allow grants the compiler driver 'cc', but running /home/alice/bin/cc -print-prog-name=<helper> failed (Permission denied (os error 13)), so W-SEC-012 was not evaluated for its helpers [cc1, cc1plus, as, ld, collect2] and they may have no Execute grant under the 'sealed' composed root; check that /home/alice/bin/cc can be executed by this user and re-run `mur doctor` (https://docs.murmur.nexus/reference/diagnostics/#w-sec-029)
```

The bracketed list names the helpers that were not checked. Helpers checked before the failure
are reported with `W-SEC-012` as usual.

**Why it matters:** the helpers in the bracketed list were not checked, so the capsule may have a
toolchain it cannot run under `sealed` even though no `W-SEC-012` names it.

**What the runtime does about it:** nothing is refused, and the driver is not run again.

**What to do:** make the driver named in the warning runnable by the user launching the capsule,
then run `mur doctor`. A `Text file busy` or resource error that clears on its own is gone on
the next `mur doctor`.

### W-SEC-030 — an unmetered credential gateway { #w-sec-030 }

**Fires when:** an artifact entry declares [`gateway:`](manifest.md#artifact-gateway) and is not the
`transport: http` driver `inference.driver.artifact` names. Once per such gateway, on stderr, from
`mur run` (including `mur run --explain-scope`) and from `mur doctor`. Never for the configured
driver.

```text
[capsule-runtime] warning[W-SEC-030]: artifact 'local/tool-web-search' reaches api.tavily.com through the credential gateway, unmetered — murmur neither counts nor limits what its calls spend, and inference.max_session_tokens and spend.machine_tokens_per_day do not cover it (https://docs.murmur.nexus/reference/diagnostics/#w-sec-030)
```

**Why it matters:** only the configured driver's calls count toward the spend ceilings. This
artifact's calls count toward neither, so a capsule that stops at its token ceiling can keep
spending on this upstream.

**What the runtime does about it:** nothing is refused. [`session_start.gateways`](observability-schemas.md#session-trace-tracejsonl)
records the gateway with `metered: false`.

**What to do:** bound the artifact's spend with the upstream's own controls, such as a key with its
own quota.

### W-SEC-031 — a harness that is not on a subscription { #w-sec-031 }

```text
[capsule-runtime] warning[W-SEC-031]: the harness session reports auth 'api-key', not 'subscription' — this run's spend may be billed to an API key rather than to the subscription this transport exists for (https://docs.murmur.nexus/reference/diagnostics/#w-sec-031)
```

**Why it matters:** a [`transport: process`](manifest.md#transport-process) capsule runs on a
harness the operator is already signed in to, and the point of that is spend on that plan. A harness
billing another way spends money against a key instead. The ceilings still count it —
[`inference.max_session_tokens`](manifest.md#inference-max-session-tokens) and
[`spend.machine_tokens_per_day`](config.md#spend) are enforced against whatever the harness
reports, however it is billing — but the bill arrives somewhere the operator did not choose.

**What the runtime does about it:** nothing is refused. The value is whatever the harness reported
through its process driver, compared only against `subscription`. The trace carries the same text as
a `harness_warning` event, beside the `harness_session` event that reported it.

**What to do:** sign the harness in on the plan the run should spend from, or bound the key's spend
with the provider's own controls.

### W-SEC-032 — a public door off loopback { #w-sec-032 }

**Fires when:** a capsule's A2A door is exposed off this host and its manifest declares no
[`network.authentication`](manifest.md#field-network-authentication). Once per invocation, from:

| Command | Exposure |
|---|---|
| [`mur run --bind <ADDR>`](cli.md#mur-run) | `ADDR` is off loopback |
| [`mur doctor --bind <ADDR>`](cli.md#mur-doctor) | `ADDR` is off loopback |
| [`mur deploy run`](cli.md#mur-deploy-run) | Always: it publishes the port at the VM's public address |

Loopback is an IPv4 address in `127.0.0.0/8`, `::1` or `localhost`; `0.0.0.0`, `::` and every other
address or hostname are off it. A capsule with no `inference:` block serves no door and never
warns. `mur run` and `mur doctor` print the same bytes for the same manifest and address.

```text
warning[W-SEC-032]: the door is bound to 0.0.0.0 and network.authentication is not declared — any caller that reaches it can call SendMessage, SendStreamingMessage, murmur.WatchSession, GetTask, ListTasks, CancelTask, SubscribeToTask, murmur.StopSession, murmur.MarkDelivered, and the agent card publishes to any A2A client the session id, tools [bash], shell: true, network: true and planes [files] (https://docs.murmur.nexus/reference/diagnostics/#w-sec-032)
```

**Why it matters:** a public door answers every caller that reaches the port. Anyone on the network
can start tasks, read and watch every task, cancel every task at once, and end the process with
[`murmur.StopSession`](agent-card.md#stop-session), and the [agent card](agent-card.md) tells them
the session id, the tools, and whether the capsule holds shell and network grants. The methods and
the disclosure in the line are read from the manifest.

**What the runtime does about it:** nothing is refused. The capsule binds and serves as it would on
loopback.

**What to do:** declare [`network.authentication`](manifest.md#field-network-authentication), hand
callers the tokens [`mur run`](cli.md#mur-run) prints, and put a TLS terminator in front of the
door, which speaks plain HTTP. Or bind to loopback.

### W-SEC-033 — the runtime or records directory lies inside the workdir { #w-sec-033 }

**Fires when:** `~/.murmur/sessions`, where every session's
[runtime directory](workdir.md#runtime-directory) is created, or the session's
[records directory](workdir.md#records-directory), lies inside the work folder:

| From | When |
|---|---|
| `mur run` | Once per launch, when the declared containment is `advisory` |
| `mur doctor` | For `<manifest-dir>/workdir`, whatever the declared containment |

```text
[capsule-runtime] warning[W-SEC-033]: the runtime directory /home/dev/.murmur/sessions and the records directory /home/dev/.murmur/records/home/dev/<session-id> lie inside the workdir /home/dev, so this capsule's commands can change the files the runtime owns — task.md, MURMUR.md, plans and installed tools — and the records it keeps about the session — its trace, logs, eval scores and delegation outcome; run with a --workdir that does not contain ~/.murmur (https://docs.murmur.nexus/reference/diagnostics/#w-sec-033)
```

**Why it matters:** the capsule's commands can rewrite the task, `MURMUR.md`, a submitted plan
before it runs, an installed tool before its next call, or the trace and eval scores every
later reader trusts.

**What the runtime does about it:** the launch runs, records `achieved_containment: advisory`, and
reports `read_only_to_commands: false` for the directory that lies inside. A `scoped` or `sealed` floor is refused with
[`E-CAP-003`](#e-cap-003) instead.

**What to do:** run with a `--workdir` that does not contain `~/.murmur`.

### W-SEC-034 — a route this capsule runs code on is outside its class { #w-sec-034 }

**Fires when:** the declared floor is `scoped` or `sealed` and the capsule has a present route
the class does not cover. Every route is under the class: shell commands, plan shell steps, a
[process harness](containment.md#process-harness) with every tool it runs, and the
[guest workers](../concepts/guest-workers.md) that run WASM tools, drivers and hooks. So no route is
named today, and the warning does not fire. [Routes and what holds each](containment.md#routes) says
when each route is present.

One warning names every such route:

| From | When |
|---|---|
| `mur run` | Once per launch |
| `mur doctor` | For the project's declared floor |

**Why it matters:** a route outside the class runs with your authority.

**What the runtime does about it:** nothing is refused. The launch runs at the declared class.

**What to do:** read the `Routes` block of `mur run --explain-scope` for what holds each route.

### W-SEC-035 — a host path reaches a credential location { #w-sec-035 }

**Fires when:** a [`host_paths`](config.md#host-paths) entry is, lies under, or contains one of
these locations, and that location exists in the `HOME` `mur` runs with:

| Location | Credential backstop pattern for the same credential |
|---|---|
| `~/.ssh`, `~/.gnupg`, `~/.netrc`, `~/.git-credentials` | — |
| `~/.aws` | `AWS_*` |
| `~/.config/gh` | `GITHUB_TOKEN`, `GH_TOKEN` |
| `~/.docker` | `DOCKER_*` |
| `~/.kube` | `KUBECONFIG` |
| `~/.npmrc` | `NPM_TOKEN` |
| `~/.pypirc` | `PYPI_TOKEN` |
| `~/.cargo/credentials.toml`, `~/.cargo/credentials` | `CARGO_REGISTRY_TOKEN` |
| `~/.config/gcloud` | `GOOGLE_API_KEY` |
| `~/.cache/huggingface` | `HUGGING_FACE_HUB_TOKEN` |
| `~/.murmur` | Provider keys in `config.yaml` |

| From | When |
|---|---|
| `mur run` | Once per entry per launch, before staging |
| `mur doctor` | Once per entry |

```text
[capsule-runtime] warning[W-SEC-035]: host_paths entry ~/.cargo (read-write) reaches the credential location ~/.cargo/credentials.toml, so every scoped or sealed capsule on this host can read and change it (https://docs.murmur.nexus/reference/diagnostics/#w-sec-035)
```

**Why it matters:** the [credential backstop](#e-cap-016) keeps these
credentials out of a command's environment, and a host path hands the file that holds them to every
contained capsule on the host.

**What the runtime does about it:** the launch runs. The entry's
`effective_grants.host_paths[i].credential_location` names the location.

**What to do:** lend a narrower folder that does not hold the credential, or accept the warning.

### W-SEC-036 — the capsule runs unconfined { #w-sec-036 }

**Fires when:** the launch runs [unconfined](containment.md#unconfined), chosen with
`mur run --unconfined` or `containment: unconfined` in `~/.murmur/config.yaml`. Exactly once per
launch, after staging succeeds; `mur run --explain-scope` does not print it. It replaces the tier
warnings `W-SEC-001`, `W-SEC-002`, `W-SEC-005` and `W-SEC-010`.

```text
[capsule-runtime] warning[W-SEC-036]: this capsule runs unconfined: its shell commands, plan shell steps and process harness run as ana (uid 1000) with HOME /home/ana, the whole environment mur run was started with (credential variables included), the host filesystem and network as that account has them, and no no_new_privs, so sudo works wherever that account's sudoers allows it (https://docs.murmur.nexus/reference/diagnostics/#w-sec-036)
```

**What to do:** nothing, when you meant to run the capsule as yourself. Otherwise run without
`--unconfined`, or pass `--containment <class>` when the global config chooses it.
