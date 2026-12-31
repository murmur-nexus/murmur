# Observability Schemas

Every session writes a structured record of what it did, and streams what it is doing to any
client watching it. This page documents the file formats, the OpenTelemetry span tree they map
onto, and the task stream's `artifact` frame.

---

## Session trace (`trace.jsonl`) schema { #session-trace-tracejsonl }

Every agent session produces a structured trace at `trace.jsonl` in its
[records directory](workdir.md#records-directory),
`~/.murmur/records/<workdir root>/<session_id>/trace.jsonl`. The runtime writes it directly: a
capsule that declares no hook artifacts still produces one, and where the host can enforce it the
capsule's commands can read it and cannot change it.

**Format:** one JSON object per line (JSONL), UTF-8, line-terminated. Every line carries these
five fields, in this order, before its own payload:

| Field | Type | Notes |
|---|---|---|
| `event_type` | string | Discriminator |
| `event_id` | string | `evt_` followed by a UUID v7 in undashed lowercase hex. Unique within the file, and unique across files: an id is minted at the moment the line is written and never reused, derived from content, or reconstructed. Ids sort by mint time and carry their own millisecond timestamp |
| `parent_id` | string \| null | The `event_id` of the event this one hangs off. Always present; `null` only on `session_start` |
| `session_id` | string | Identical on every line in a session, and the name of the session directory |
| `timestamp` | u64 | Unix milliseconds |

Every line also **ends** with `prev_hash`, the hash of the line before it (`"genesis"` on line
1), which chains the file so a changed, inserted or removed line is detectable. A reader that
parses lines as JSON objects ignores it; [Sealed records](#sealed-records) has the format.

**Tasks running at once.** In a session whose [`lifecycle.max_running`](manifest.md#lifecycle-max-running)
is above `1`, lines of different tasks interleave, and every line a task's work writes names the
task and context it belongs to: its own lines, and the lines its tool calls, plans, shell stall
watches, `session-status` calls and background commands write, then or after it ends.

| A line written | `task_id` | `context_id` |
|---|---|---|
| For a task, naming no task or a `null` one | That task's | That task's |
| For a task, naming a task | Kept | The named task's context |
| By the session, naming a task: a background command's `shell_completed` or `shell_abandoned` names the task that started it, and a `task_canceled` the task, started or still queued | Kept | The named task's context |
| By the session, naming no task | Absent | Absent |

The session's own lines belong to no task, and name none:

| When it is written | Lines |
|---|---|
| The session's start and end | `session_start`, `session_end`, `token_table_unwritten` |
| At launch, before the first task | `retention`, `effects_unfinished`, and the `record_check_failed` of a refused [`context.retain.max_messages`](manifest.md#retention) truncation |
| By the door | `resource_list`, `resource_read`, `peer_handle_redeem`, `control_change`, `control_refused` |
| For the session's credential | `inference_credential`, `gateway_credential` |
| As something outside ends the session | `deadline_reached`, `formation_ended`, `spawner_ended` |

A value a line already carries is never replaced, and a key added this way comes after the line's
own payload. `parent_id` still hangs each line off its own task's node, so
[`mur trace steps`](cli.md#mur-trace-steps) builds one tree per task.

**The event tree.** `parent_id` makes the file walkable: every non-null `parent_id` names an
`event_id` that appears earlier in the same file, and following them upward from any line
terminates at `session_start`. The tree is session → task → turn → the turn's own events:

| Event | Parents to |
|---|---|
| `session_start` | Nothing — its `event_id` is the session node |
| `task_start` | The session node. Its `event_id` is the task node |
| `task_end`, `task_reopened`, `task_continued`, `keep_working`, `done_check`, `task_canceled`, `task_failed`, `context_seed` | The task node, or the session node for a `task_failed` written outside any task |
| `workdir_path_refused` | The task node, or the session node outside any task |
| `inference` (agent loop's own) | The task node, or the session node between tasks. Its `event_id` is the turn node — a turn has no line of its own |
| `inference` (a hook's, carrying `origin`), `effect_started`, `tool_call`, `skill_call`, `shell`, `shell_detached`, `shell_detach_unrecorded`, `safety_check`, `compaction`, `compaction_declined`, `record_check_failed` | The turn node, falling back to the task node and then the session node |
| `call_denied`, `protected_path_denied`, `tool_input_refused`, `spend_ceiling_reached`, `inference_retry`, `call_deadline` | The turn node, falling back to the task node and then the session node |
| `harness_start`, `harness_warning`, `harness_session`, `harness_session_forgotten`, `harness_retry`, `harness_note`, `harness_quota`, `harness_suggestion`, `harness_failed`, `harness_interrupt`, `harness_exit` | The task node |
| `session_end`, `token_table_unwritten`, `effects_unfinished`, `a2a_task_received`, `a2a_send`, `artifact_pulled`, `hook_dispatch_error`, `retention`, `task_rejected`, `formation_ended`, `spawner_ended`, `session_status`, `background_command`, `deadline_notice`, `deadline_reached`, `process_start`, `process_exit`, `process_refused`, `code_mode_instance_start`, `code_mode_instance_end`, `code_mode_detach` | The session node |
| `inference_credential`, `gateway_credential` | The session node — written as the keyed request is sent, outside any turn |
| `control_change`, `control_refused` | The session node — written as the control surface answers, outside any turn |
| `delivery_marked` | The session node — written as the door answers, outside any turn |
| `control_applied`, `tools_refreshed` | The task node, or the session node between tasks. Written just before the turn's own `inference` line |
| `shell_completed`, `shell_abandoned` | The session node — by the time either lands, the turn that started the command is over |
| `shell_stalled` | The session node — written from the thread that watches the command, outside any turn |
| `shell_lost` | The `session_start` node of the session named in `session_id`, which is the session that started the command and not the one that wrote the line |
| `resource_list`, `resource_read`, `peer_handle_mint`, `peer_handle_redeem`, `peer_file_fetch`, `delegation_start`, `delegation`, `member_call_busy`, `member_call_start`, `member_call`, `member_request`, `network_request` | The session node |
| `plan_start` | The session node. Its `event_id` is the plan node |
| `plan_step_start`, `plan_step` | The plan node |
| `plan_end` | The plan node, or the session node for a plan file that never parsed and so has none |

**`session_start`** — written once per launch, before the `on-session-start` hooks fire and
before the first task begins

| Field | Type | Notes |
|---|---|---|
| `capsule_name` | string | Manifest `name` |
| `capsule_version` | string | Manifest `version` |
| `model` | string | `inference.model` |
| `max_turns` | u32 \| null | [`inference.max_turns`](manifest.md#inference-max-turns) — the turn ceiling each task of this launch runs under. Always present; `null` when no cap applies |
| `model_limits` | object \| null | The primary driver choice's [output cap, context window, input ceiling and input budget](manifest.md#inference-max-tokens), keys below. Always present; `null` under `transport: process` |
| `max_session_tokens` | u64 \| null | [`inference.max_session_tokens`](manifest.md#inference-max-session-tokens). Always present; `null` when no session ceiling applies |
| `machine_tokens_per_day` | u64 \| null | [`spend.machine_tokens_per_day`](config.md#spend) when this session is counted against it. Always present; `null` when no machine ceiling was in effect, and under `transport: process` |
| `max_running` | u64 | [`lifecycle.max_running`](manifest.md#lifecycle-max-running). Present only when it is above `1` and the session runs `task_acceptance: queue` with `after_task: sleep` |
| `deadline` | object \| null | The [deadline](cli.md#mur-run-deadline) this session runs under, the earliest placed on it: `at` (string, RFC 3339 UTC, when the runtime ends the session), `secs` (u64, seconds from `mur run`'s start to `at`: the `--deadline` value, or for an inherited deadline the seconds left at the start, rounded up, `0` once passed), `notice_secs` (u64, the [notice](runtime-provided-tools.md#deadline-notice) margin in force; `0` sends none) and `source` (string, `"own"` for the session's own `--deadline`, `"inherited"` for the formation's or its parent's). Every key is always present; `null` when the session has no deadline |
| `capabilities` | string[] | The capability categories the manifest granted anything under: `"network"`, `"filesystem"`, `"shell"` |
| `tools_declared` | string[] | Names of the tools offered to the model: each artifact's bare name, the part of its full name after the `/` |
| `tool_refresh` | string \| null | [`inference.tool_refresh`](manifest.md#inference-tool-refresh): `"compaction"` \| `"immediate"` under `transport: http`, `null` under `transport: process`. Always written |
| `runtime_artifacts` | array of object | Every staged artifact whose [`murmur.lock` pin](workdir.md#lock-origin) a running capsule fetched, in staging order. One object per artifact: `name` (the full name, `<scope>/<name>`), `version`, `origin` (always `"runtime"`), `session` (the session whose `manage.pull()` wrote the pin) and `trust` (always `"untrusted"`). Each reached the model marked — see [Artifact origin](../concepts/access-control.md#artifact-origin). Always written; `[]` when every staged artifact is operator-pinned |
| `host_facts` | array of object | One object per [`capabilities.shell.allow` binary](containment.md#host-facts) staging examined, ordered by resolved path: `binary` (the resolved path) and `source`, `"kept"` when the launch took the binary's facts from `~/.murmur/host_facts/` or `"derived"` when it worked them out. A `"derived"` object adds `reason`: `"absent"`, `"changed"`, `"unreadable"` or `"not-kept"`, and for `"changed"` also `changed_path`, the first recorded path that differed. Always written; `[]` when no binary was examined |
| `containment_declared` | string | `"advisory"` \| `"scoped"` \| `"sealed"` — the strongest class the manifest, workspace config or `--containment` asked for. Always present; `"advisory"` when none of them declared one |
| `containment_achieved` | string | `"advisory"` \| `"scoped"` \| `"sealed"` — the class this session's commands ran under: the class of `effective_grants.enforcement_tier`, capped at `"advisory"` by `workdir_exec` or a runtime directory inside the work folder. Only a session declaring `"sealed"` records `"sealed"`. See [Declared class and host tier](containment.md#declared-class-and-host-tier) |
| `userns_grant` | string \| null | Where this host's permission to create an unprivileged user namespace came from: `"apparmor_absent"`, `"restriction_disabled_host_wide"`, `"profile_confining"` or `"withheld"`. Always written; `null` only off Linux, where AppArmor does not exist. Two sessions can reach the same `containment_achieved` through different permissions, so read this alongside it. See [`W-SEC-013`](diagnostics.md#w-sec-013) |
| `workdir_exec` | bool | `capabilities.filesystem.workdir_exec`, always written. `true` means the work folder kept its `Execute` right, so `capabilities.shell.allow` was advisory inside it — and it is why `containment_achieved` can read `"advisory"` on a Landlock-capable host. See [`W-SEC-011`](diagnostics.md#w-sec-011) |
| `resumed_from` | string \| null | The session [`mur run --resume`](cli.md#mur-run) continued: the `session_id` on the resumed trace's own `session_start` line, wherever that `trace.jsonl` sits, or the name of its directory when it has no `session_start`. `null` on an ordinary launch. Always written, so its absence identifies a trace from a runtime predating the field |
| `context_id` | string \| null | The context id every task of this launch runs under: the `mur run --context` value, or the id `--resume` resolved to. `null` when each task mints its own — `task_start.context_id` carries the id a task actually ran under either way. Always written, on the same terms as `resumed_from` |
| `control` | object | What may be changed on this session: `settings` (the names `control.settings` lists), `secrets` (the names `control.secrets` lists) and `agent_settings` (the names `control.agent_settings` lists; absent when it lists none). Written only when the manifest declares [`control:`](manifest.md#field-control); absent otherwise. Never a value — see [Control surface](control-surface.md) |
| `inference_choices` | array of object | Every [driver choice](manifest.md#inference-alternates), `primary` first, one object each: `name`, `driver` (the driver artifact's full name), `model`, `credential_source` (as on `gateways`, or `"none"` for a credential found nowhere at launch), `available` (whether that credential resolved at launch; an injected one is `true` here and checked again at each switch) and `model_limits` (the choice's own, shaped as the top-level `model_limits`). Written only when `inference.alternates` is declared; absent otherwise |
| `spawned_by` | string | `ses_…` — the session that spawned this one, for a capsule another capsule launched with [`delegate-task`](runtime-provided-tools.md) or with a plan's [`capsule` step](plans.md). Written only then; the field is absent from every other line rather than written as `null` |
| `delegation_id` | string | `dlg_…` — the delegation that created this session, character-identical to the id on the spawning session's own `delegation_start`. Present exactly when `spawned_by` is |
| `formation_id` | string | `frm_…` — the [formation](cli.md#mur-run-formation) this session is a member of. Written only for a member; absent rather than `null` otherwise. `session_start` is always the trace's first line, so this is too. See [Reading a formation](#formation) |
| `formation_member` | string | This session's roster name. Written only for a session `mur run --roster` launched as a member, which is handed its credentials on a [formation channel](roster.md#formation-channel); absent otherwise, a member's delegated child included |
| `formation_callees` | list of strings | The members this one may call, in roster order: `[]` for a member that may call nobody. Present exactly when `formation_member` is. See [How reachability is enforced](roster.md#enforcement) |
| `trace_sync` | object | The manifest's [`trace.sync`](manifest.md#trace-sync) in force: `{"mode":"line"}`, or `{"mode":"interval","interval_secs":5}` for a duration, in whole seconds. Written only when the field is set; absent rather than `null` otherwise |
| `trace_records` | string | The level the session ran at: `"light"` under [`trace.records: light`](manifest.md#trace-records), `"on_failure"` under [`trace.records: on_failure`](manifest.md#trace-records-on-failure), whose record carries `effective_grants` as a full one does. The last field before `prev_hash`. Absent means a full record |
| `effective_grants_sha256` | string | SHA-256 (lowercase hex) of the exact bytes a full session writes as the value of `effective_grants`. Written only under [`trace.records: light`](manifest.md#trace-records), in place of `effective_grants`. See [Light records](manifest.md#trace-records) for how to recompute it |
| `unconfined` | object | `effective_grants.unconfined` of an unconfined session, mirrored to the top level. Written only under [`trace.records: light`](manifest.md#trace-records), and only on an unconfined session |
| `system_prompt_source` | string | `"manifest"` \| `"cli"` \| `"none"` — where the system prompt in effect came from. `"cli"` whenever [`mur run --system-prompt`](cli.md#mur-run) was passed, including when its value was empty and therefore cleared the prompt. Always written, so its absence identifies a trace from a runtime predating the field rather than a session with no prompt |
| `credential_source` | string | `"config"` \| `"environment"` \| `"manifest"` \| `"oauth"` \| `"keyless"` \| `"none"` — where the inference key this session attaches came from: [`credentials.<NAME>`](config.md#credentials) in the global config, the launching environment, a literal `gateway.api_key` on the driver's entry, an [`oauth.<NAME>`](config.md#oauth-gateway) entry whose access token is refreshed from its state file, a driver entry with [`keyless: true`](manifest.md#gateway-keyless), or no inference gateway at all. Never the key, a hash of it, its length or any part of it |
| `gateways` | array of object | Every [credential gateway](manifest.md#artifact-gateway) the session holds, the configured driver's first and the rest by artifact name. One object per gateway: `artifact` (the entry's full name, `scope/name`), `host` (the host of `gateway.endpoint`, with its port when one was written), `credential_source` (`"config"` \| `"environment"` \| `"manifest"` \| `"keyless"` as `credential_source` above, `"injected"` for a name in [`control.secrets`](manifest.md#field-control), supplied by a controller and held in memory only, `"oauth"` for an [`oauth.<NAME>`](config.md#oauth-gateway) entry, or `"unresolved"` for a credential marked [`gateway.required: false`](manifest.md#gateway-required) that was found nowhere, whose keyed requests fail with [`E-RUN-069`](diagnostics.md#e-run-069)) and `metered` (`true` only for the gateways of the configured `transport: http` driver and of each `inference.alternates` driver, whose calls count toward the spend ceilings). Always written; `[]` when no entry declares `gateway:`. Never a key |
| `system_prompt_sha256` | string \| null | SHA-256 (lowercase hex) of the prompt as resolved — the manifest's or the override's own text, before the runtime prepends its `[Capsule]` identity block. `null` when no prompt was in effect. Always written, so two sessions can be compared for prompt equality without either trace carrying the prompt itself. Under [`trace.capture: content`](manifest.md#field-trace) those bytes are also stored as `blobs/<system_prompt_sha256>`. Deliberately a different value from `inference.system_sha`, which covers the augmented prompt that went on the wire |
| `capsule_block` | object \| null | The [`[Capsule]` block](../concepts/session-loop.md#capsule-block) the model received: `standard` (`true` when the manifest omitted no part), `received` (the [part names](manifest.md#context-capsule-block) in the system prompt, in prompt order) and `omitted` (the manifest's [`context.capsule_block.omit`](manifest.md#context-capsule-block), in the order the parts appear in the block). `null` for a session with no agent loop. Written on every `session_start` under every [`trace.records`](manifest.md#field-trace) level, directly after `system_prompt_sha256`. [`mur trace show`](cli.md#mur-trace-show) prints a `capsule:` line when `standard` is `false` |
| `instruction_files` | array of object \| null | One object per [`inference.instruction_files`](manifest.md#inference-instruction-files) entry, in manifest order: `path` (the entry as written) and `status` (`"read"` \| `"missing"` \| `"same_file"` \| `"outside_work_folder"` \| `"not_a_file"` \| `"not_utf8"` \| `"empty"` \| `"unreadable"`). A `"read"` object adds `resolved` (the path relative to the work folder after links), `bytes` (the file's size), `included_bytes` (what reached the prompt), `truncated` (bool) and `sha256` (of the included text); `"same_file"` adds `same_as` (the earlier entry, as written, that read the same file); `"unreadable"` adds `error`. Always written; `null` when the manifest does not set the field, `[]` for an empty list |
| `build_cache` | object \| null | What staging did with the [build cache](cli.md#mur-build-cache) entry keyed by the SHA-256 of the work folder's `Cargo.lock`, keys [below](#session-start-build-cache). A provision, so it sits beside `effective_grants` rather than in it. Always written; `null` when no entry matched: no `Cargo.lock` at the work folder's root (a link there is not followed), one larger than 16 MiB, no entry for it, or a run without `--workdir` |
| `effective_grants` | object | The complete grant set this session ran under — the same object [`mur run --explain-scope --json`](../how-to/different-ways-to-run-murmur.md#step-5-inspect-the-capsules-reach-before-launching-it) prints for the same manifest on the same host: `declared_containment`, `achieved_containment` (the class this session's commands ran under, as `containment_achieved` above), `host_containment` (the class this host could back for a capsule declaring `sealed`; never the session's class), `floor_met`, `shortfall_reason` (present only when `floor_met` is `false`), `enforcement_tier` (the tier this session installed: `mountns+pivot_root+landlock+seccomp`, `landlock+seccomp`, `seccomp-only` or `none`), `routes` (always seven rows, one per route a capsule can run code on — `route`, `present`, `under_class`, `mechanism` (`enforcement_tier`'s value when `under_class`, `host-process` when not), `note` (`null` when `under_class`) and `artifacts`; see [Routes and what holds each](containment.md#routes)), `userns_grant`, `landlock_abi` (the [Landlock ABI the ruleset is built at](containment.md#landlock-abi), `null` when no Landlock domain is installed), `filesystem_scope`, `workdir_exec`, `read_only_paths` (the subtrees [`capabilities.filesystem.read_only`](manifest.md#read-only-paths) protects; `[]` when the manifest declares none), `read_only_advisory_for` (the entries of `shell_allow` that protection is only advisory against; `[]` when it is enforced for every call the runtime can read as a write), `network_allow`, `unix_sockets`, `shell_allow`, `spawn_allow`, `spawn_workdir_snapshot` (the entries of [`capabilities.spawn.workdir_snapshot`](manifest.md#field-capabilities); `[]` when the manifest declares none), `spawn_dispatch` (always present; `true` only when the manifest declares [`capabilities.spawn.dispatch: true`](manifest.md#field-capabilities)), `parent_workdir` (`null` except in a delegated child whose parent copied its work folder into the child's: the parent's `delegation_start.workdir_snapshot` object plus `restriction` — `absent`, `enforced` or `advisory`, the child's `filesystem_boundary.restriction`, saying what keeps its commands off the parent's real folder; see [Workdir snapshot](roost-api.md#workdir-snapshot)), `env_allow`, `install_skill` and `install_tool` (the entries of [`capabilities.install`](manifest.md#field-install); `[]` when the manifest declares none), `install_from` (`["stores"]` or `["stores", "sources"]`, from `capabilities.install.from`; `[]` when the manifest declares no `capabilities.install`), `interpreter_runtime_grants`, `derived_interpreter_runtime` (each path `mur` derived from an allowlisted interpreter's own import path, as `<binary>: <path> (list_dir)` for a directory and `<binary>: <path>` for a zip archive or library; `[]` when no allowlisted binary is a recognised interpreter; see [Derived interpreter runtimes](containment.md#derived-interpreter-runtime)), `trust_store` (each host trust-store path `mur` granted, as `<path> (list_dir)` for a directory and `<path>` for a file; `[]` when `network_allow` or `shell_allow` is empty or the host has none of the checked locations; see [The trust store for commands that reach the network](containment.md#trust-store)), `declared_needs` (always present; see its row below), `pinned_programs` (always present; see its row below), `name_resolution` (always present; the host files a command reads to resolve `localhost`, `["/etc/hosts", "/etc/nsswitch.conf"]` on `landlock+seccomp` and `mountns+pivot_root+landlock+seccomp`, `[]` on every other tier; see [What a command reads](containment.md#command-name-resolution-files)), `host_paths` (each host folder [`host_paths:`](config.md#host-paths) in `~/.murmur/config.yaml` lends, in config order, as `path`, `declared`, `access`, `mechanism` and `credential_location`; `[]` without the key; see [Host paths](containment.md#host-path-reach)), `lead_folder` (always present; `null` except in a roster member with [`reads_lead: true`](roster.md#reads-lead): the formation lead's work folder as `path` (resolved), `access` (always `read`), `mechanism` (`landlock` or `bind`) and `credential_location` (`null` when it reaches none)), `staged_runtime_grants`, `preopens` (one entry per `runtime: tool`, `runtime: driver` and `runtime: hook` entry — `artifact`, `role`, the declared `scope` or `null`, and a `surface` of `whole-workdir`, `scoped-subtree`, `nothing` or `records-hooks` (a hook declared [`capabilities.filesystem.records: true`](manifest.md#hook-capabilities), whose current directory is the records directory's `hooks/`), and `runtime_dir_reach`: how a `runtime: tool` with no `scope` reaches the [runtime directory](workdir.md#runtime-directory) read-only — `"murmur-runtime"` — and `null` for every other entry; and `extra_roots`, the [host folders the tool is handed](#preopens) beyond them; `[]` when the capsule declares only skills), `state_stores` (`[]` when no artifact declares [`capabilities.state`](manifest.md#field-capabilities)), `configured_artifacts` (`[]` when no artifact declares [`config:`](manifest.md#artifact-config)), `exports_files` (`null` when the manifest declares no [`exports.files`](manifest.md#field-exports)), `peer_files` (`null` when the manifest declares no [`exports.peer_files`](manifest.md#field-exports-peer-files)), `peer_tasks` (`true` only when the manifest declares [`exports.peer_tasks.accept: true`](manifest.md#field-exports-peer-tasks); `false` otherwise), `peer_fetch_allow` (`[]` when the manifest declares no [`capabilities.peer_fetch`](manifest.md#field-peer-fetch)), `runtime_writes`, `filesystem_boundary` (always present; a `restriction` of `advisory`, `enforced` or `absent` naming the filesystem mechanism this session installs, which follows from `enforcement_tier`, and `not_protected`, the statements `mur run --explain-scope` prints under `Not protected here` — below `absent`, one statement about the filesystem and one about the `HOME` rewrite, and on the `seccomp-only` and `none` tiers a third saying `HOME` is relocated, not protected, plus `runtime_dir.not_protected_because` and `records_dir.not_protected_because` whenever each is set; see [Testing containment honestly](containment.md#testing-containment)), `runtime_dir`, `records_dir`, `temp_dir` and `process_view` (always present; see the next four rows), `resources` and `shell_env` (always present; see the two rows after them), `manifest_files` (always present; see the row after those), `gateway_credentials` (always present; see its row below) and `io_max` (always present; `declared_bytes_per_sec`, a `status` of `enforced`, `unavailable`, `not-required` or `not-probed`, and a `reason` absent only when the status is `enforced` — see [Whether the I/O ceiling applied](resource-limits.md#io-max-report)) and `cgroup_scope` (always present; a `status` of `delegated` when the launch created its scope or `not-required` when it asked for none, and a `reason` for `not-required` — see [Whether the launch gets its cgroup scope](containment.md#cgroup-scope)). Where `capabilities` above names categories, this names the actual destinations, binaries, capsule names and paths. Absent under [`trace.records: light`](manifest.md#trace-records), which writes `effective_grants_sha256` instead |
| `effective_grants.runtime_dir` | object | The session's [runtime directory](workdir.md#runtime-directory) and what it is to the capsule's commands: `path` (`<home>/.murmur/sessions/<session-id>/runtime`, with the literal segment `<session-id>`), `read_only_to_commands` (boolean), `enforced_by` (`"mountns+landlock"` on the sealed tier, `"landlock"` on the Landlock tier at Landlock ABI 3 or later, `null` whenever `read_only_to_commands` is `false`) and `not_protected_because` (why a command can change it, `null` when none can). Derived from the tier this session applies, `landlock_abi` and whether the directory lies inside the workdir |
| `effective_grants.records_dir` | object | The session's [records directory](workdir.md#records-directory), with `runtime_dir`'s four keys: `path` is `<home>/.murmur/records/<workdir root>/<session-id>`, with the literal segment `<session-id>` |
| `effective_grants.temp_dir` | object | The [session's temporary folder](containment.md#temp-folder) and how the session's commands reach it: `path` (`<home>/.murmur/records/<workdir root>/<session-id>/tmp`, with the literal segment `<session-id>`), `tmpdir` (the value of `TMPDIR`, `TMP` and `TEMP`: `/tmp` when `tmp_mapped` is `true`, `path` when it is `false`), `tmp_mapped` (boolean: whether a literal `/tmp` is the folder), `mapped_by` (`"composed-root"`, `"mount-namespace"`, or `null` when not mapped) and `not_mapped_because` (why a literal `/tmp` is not the folder, `null` when it is). Derived from the tier this session applies, whether the host can give a command a private mount namespace, and whether the workdir is `/tmp` |
| `effective_grants.process_view` | object | The `/proc` the session's commands see — [A capsule's own `/proc`](containment.md#capsule-proc): `private` (boolean: whether commands see a private `procfs` of the session's PID namespace), `mounted_by` (`"pid-namespace"`, or `null` for the host's `/proc`) and `not_private_because` (why commands see the host's `/proc`, `null` when the view is private). Derived from the tier this session applies and whether the namespace probe mounted a private `procfs` |
| <span id="effective-grants-inference"></span>`effective_grants.inference` | object \| null | The primary driver choice the session runs: `model` (string, `null` when empty), [`effort`](manifest.md#inference-effort-thinking) and `thinking` (each a string, `null` when unset), and `from_roster` (array of string: the keys among `model`, `effort` and `thinking` the session's [roster member](roster.md#member-inference) entry set, in that order; `[]` when none, and listed even when the value equals the manifest's). `null` for a capsule with no `inference` block. Read from the manifest with the roster's keys applied; no driver is consulted |
| `effective_grants.resources` | object | The [`capabilities.resources`](resource-limits.md#host-resource-limits) values this session ran under, keyed by the ten field names (`memory_bytes`, `workdir_max_bytes`, `max_open_files`, `max_file_size_bytes`, `max_processes`, `cpu_seconds`, `cgroup_memory_bytes`, `cgroup_pids_max`, `cgroup_cpu_percent`, `cgroup_io_bytes_per_sec`), each `{value, declared}`: `value` is the declared value or the default (`null` for `cpu_seconds` or `cgroup_cpu_percent` left out, which set no limit) and `declared` is `true` when the manifest sets the field. An unconfined session applies only the declared fields |
| `effective_grants.shell_env` | object | The names, never the values, of the environment a contained session's shell commands start with — [Process environment](manifest.md#process-environment); an [unconfined](containment.md#unconfined) session's commands inherit `mur run`'s environment instead: `baseline` (the names passed through from `mur run`'s environment when it has them set: the default baseline plus `capabilities.shell.baseline_env`, less every name the session sets itself or a credential pattern or `strip_env` removes; sorted), `always_removed` (the credential patterns removed whatever the manifest says, in order), `strip_env` (`capabilities.shell.strip_env`, verbatim) and `session_set` (`HOME`, `MURMUR_RECORDS_DIR`, `MURMUR_RUNTIME_DIR`, `TEMP`, `TMP`, `TMPDIR` and `USERPROFILE`, which the session sets from its own folders). `CARGO_TARGET_DIR` is also the session's when it holds a [build cache](cli.md#mur-build-cache) seed, and is not listed |
| `effective_grants.manifest_files` | array of object | One object per path the manifest names a file by, in the order `inference.system_prompt_file`, `inference.compaction.system_prompt_file`, then each local-source `artifacts[].source` in manifest order: `key` (the manifest key, `artifacts[<name>].source` for a source), `declared` (the path as written), `resolved` (where it is read from: a host path, or `<scope>/<name>@<version>!/<entry>` inside an installed package) and `base` (`"manifest-folder"` \| `"installed-package"` \| `"host-path"`). When `instructions.md` is the [default system prompt](manifest.md#default-system-prompt), a row with `key` `"default_system_prompt"` and `declared` `"instructions.md"` takes the `inference.system_prompt_file` slot. `[]` when the manifest names no file. Under `--system-prompt` it holds neither an `inference.system_prompt_file` nor a `default_system_prompt` row. See [Paths a manifest names](manifest.md#manifest-relative-paths) |
| `effective_grants.gateway_credentials` | array of object | One object per artifact entry whose [`gateway:`](manifest.md#artifact-gateway) has an `api_key`, in manifest order: `artifact` (the entry's full name), `credential` (the `${NAME}` name, `null` for a literal key), `required` ([`gateway.required`](manifest.md#gateway-required), `true` when absent) and `source` (`"injected"` \| `"oauth"` \| `"config"` \| `"environment"` \| `"manifest"` \| `"unresolved"`: where the key resolves from at launch, as `gateways[].credential_source`). `[]` when no entry has a keyed gateway. Names only, never a value |
| `effective_grants.declared_needs` | array of object | What the host programs the capsule's tools run need, one object per artifact and program with at least one need, for tools pinned with an `operator` lock origin and programs `shell_allow` grants: `artifact` (as the manifest names it), `program`, `granted` (each `{need, paths}`: `need` is the form and its value, such as `library libm.so.6` or `program_folder .`; `paths` are rendered `<path>` for a file and `<path> (list_dir)` for a directory) and `missing` (each `{need, reason}`: `not found on this host`, `program not found on PATH`, or the location a resolved path may not reach). `[]` with none. See [Declared program needs](containment.md#declared-program-needs) |
| `effective_grants.pinned_programs` | array of object | Which copy of each program a tool [pins a download](containment.md#pinned-program-downloads) of runs, one object per artifact and program, for tools pinned with an `operator` lock origin, programs `shell_allow` grants and downloads pinned for this host's platform: `artifact`, `program`, `platform` (`linux-x86_64`, `linux-aarch64`, `darwin-aarch64` or `darwin-x86_64`), `source` (`pinned`, `host` or `missing`), `path` (the file that runs, canonical; absent for `missing`), `url` and `sha256` (only for `pinned`) and `reason` (only for `missing`). `[]` with none |
| `effective_grants.runtime_writes` | array of object | Every path the runtime itself writes inside the work folder, so a consumer for whom that folder is the deliverable can subtract them and be left with what the capsule changed. One object per path, with `path`, `kind` (`"file"` \| `"directory"`) and `condition`, relative to the work folder. Exactly two rows: `{"path":"peer-in","kind":"directory","condition":"peer-fetch"}` and `{"path":"out","kind":"directory","condition":"script-session"}`. The set is the same on every tier: a condition names when the path appears, never whether the row is listed. See [What the capsule changed](workdir.md#what-the-capsule-changed) |

#### `session_start.build_cache` { #session-start-build-cache }

| Key | Type | Notes |
|---|---|---|
| `outcome` | string | `"seeded"`: the entry was copied whole and every command of the session reads `CARGO_TARGET_DIR`. `"skipped"`: it could not be used ([`W-RUN-014`](diagnostics.md#w-run-014)) and nothing was copied |
| `reason` | string \| null | Why the entry was skipped, the same text as the warning; `null` when seeded. The causes, including an entry built from dependency folders the work folder does not read, are listed under [`W-RUN-014`](diagnostics.md#w-run-014) |
| `lockfile_sha256` | string | SHA-256 of the work folder's `Cargo.lock`, the entry's key |
| `entry` | string | The entry folder, `~/.murmur/build-cache/<sha256>`, as an absolute path |
| `target_dir` | string \| null | The seed, `<records_dir>/home/.cache/cargo-target`, and the value of `CARGO_TARGET_DIR`; `null` when skipped. Removed when the session ends |
| `files` | u64 | Regular files copied from the entry: `reflinked` plus `copied`. `0` when skipped |
| `bytes` | u64 | Bytes of regular-file content copied from the entry, counted against [`capabilities.resources.workdir_max_bytes`](resource-limits.md) with the rest of the home folder. `0` when skipped |
| `reflinked` | u64 | Files sharing their extents with the store (btrfs, XFS) |
| `copied` | u64 | Files whose bytes were copied |
| `duration_ms` | u64 | From the start of the lookup to the end of the copy, or to the skip |
| `rustc` | string \| null | The entry's `rustc` line from its [`entry.json`](cli.md#build-cache-entry); `null` when it names none or the record cannot be read |

The `model_limits` object, on `session_start` and on each `inference_choices` element, in this
order:

| Key | Type | Notes |
|---|---|---|
| `max_output_tokens` | u32 | The choice's output cap |
| `max_output_tokens_source` | string | `"manifest"` (`inference.max_tokens`) \| `"driver"` (the driver's [`models:`](manifest.md#driver-models) entry) |
| `context_window` | u32 \| null | The choice's context window; `null` when it has none |
| `context_window_source` | string | `"manifest"` (`context.max_tokens`) \| `"driver"` \| `"none"` |
| `max_input_tokens` | u32 \| null | The input ceiling the driver's entry declares; `null` when it declares none |
| `max_input_tokens_source` | string | `"driver"` \| `"none"`. The manifest has no ceiling key |
| `input_budget` | u32 \| null | The [input budget](manifest.md#inference-max-tokens) of a call sending `max_output_tokens`; `null` with no window |
| `input_budget_basis` | string | Which limit sets `input_budget`: `"max_input_tokens"` (the ceiling, at most the window less the cap; a tie goes here) \| `"context_window_less_output_cap"` \| `"none"` (no window) |

Each `effective_grants.preopens` element's `extra_roots`{ #preopens } lists the host folders that
entry's component is handed under `murmur-host` ([extra roots](containment.md#wasm-extra-roots)), in
the order they are opened. It is always present: `[]` for an entry holding none, which is every
entry but a `runtime: tool` with no `scope` in a session that is unconfined, has
[`host_paths`](config.md#host-paths), or is lent the [lead work folder](roster.md#reads-lead). Each element, every key always present:

| Key | Type | Notes |
|---|---|---|
| `guest_path` | string | Where the tool opens it: `"murmur-host"` followed by `path` |
| `path` | string | The host directory, resolved |
| `access` | string | `"read"` \| `"read-write"` |
| `source` | string | `"unconfined"` (the host's `/`) \| `"host_paths"` (a `host_paths` entry) \| `"lead_folder"` (the formation lead's work folder, lent by [`reads_lead: true`](roster.md#reads-lead)) |

**`inference`**{ #inference } — written after each driver call, including one that failed

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | Zero-based turn index, counted across every attempt of the task: a task an `on-task-end` hook reopened, or that continued with the outcomes of handed-off work, carries on from its last turn. Starts again at 0 for each task. A hook's `run-inference` record carries the number of the turn it ran inside |
| `task_id` | string \| null | The task this turn belongs to. `null` when no task is in scope |
| `input_tokens` | u64 | What this turn's input cost, and the number the task and session totals accumulate. Under `transport: http` it is one of two numbers, which `tokens_basis` names. `"estimate"`: the runtime's estimate of the request, the number its spend reservation was made on: the provider's count from the last call in the task that reported one, plus the tiktoken (`cl100k_base`) count of each message added since, or the tiktoken count of the whole request when no reported count applies. `"actual"`: the provider's count of the request, `input_tokens_actual + cached_tokens + cache_write_tokens`. Under `transport: process` the count the harness reported and its driver relayed. Absent when nothing counted the turn: a process driver reporting no usage, or a [failed call](#inference-failed) that is not counted — never the same fact as `0` |
| `output_tokens` | u64 | What this turn's output cost. Under `transport: http` the tiktoken count of the raw driver response when `tokens_basis` is `"estimate"`, and `output_tokens_actual` when it is `"actual"`; under `transport: process` the harness's count |
| `tokens_basis` | string | Which number an agent-loop turn's `input_tokens` and `output_tokens` are: `"estimate"` \| `"actual"`. `"actual"` only on a capsule with no [spend ceiling](manifest.md#inference-max-session-tokens) and no hook, for a call the provider reported both counts of: nothing there reads the runtime's own count, so the call is not counted. Written on every `transport: http` agent-loop turn; absent on a hook's `run-inference`, a [failed call](#inference-failed) and the `process` transport |
| `decision` | string | `"tool_call"` \| `"end_turn"` \| `"capped"` \| `"text"` \| `"error"` — what the loop does with the response. `"capped"` is a turn the provider cut at the [output cap](manifest.md#inference-max-tokens-reached), `stop_reason` `"max_tokens"`, whether the task goes on from it or ends on it. `"text"` is any other stop reason. `"error"` is a [failed call](#inference-failed) |
| `stop_reason` | string | The provider's own stop reason, verbatim as the loop dispatched on it — `"max_tokens"` for a turn stopped at [`inference.max_tokens`](manifest.md#inference-max-tokens). Written on every agent-loop turn, and as `""` when the driver reported none. `"error"` on every failed call, on both transports and for a hook's `run-inference`. Absent on any other record no driver response was parsed for: a hook's successful `run-inference` and a `process` turn that ended |
| `tool_name` | string \| null | The tool the response asked for; `null` when it asked for none |
| `input_tokens_actual` | u64 | The provider's own count of the request, from the driver's [`usage`](wit-interfaces.md#driver-usage) block. `transport: http` only: on `process` the harness's own count is already `input_tokens`, and writing it twice would invent a second measurement |
| `output_tokens_actual` | u64 | The provider's own count of the completion, on the same terms |
| `cached_tokens` | u64 | Request tokens the provider served from its prompt cache. Beside `input_tokens`, never inside it |
| `cache_write_tokens` | u64 | Request tokens the provider wrote into its prompt cache. Beside `input_tokens`, never inside it |
| `thinking_tokens` | u64 | The part of the output reported as reasoning — a subset of `output_tokens`, never an addition to it |
| `origin` | string | `hook:<hook name>` when a hook produced this completion through [`run-inference`](wit-interfaces.md#murmurruntimeinference). Absent for an ordinary agent-loop turn |
| `driver_choice` | string | The [driver choice](manifest.md#inference-alternates) that served an agent-loop turn, by name. Written only when `inference.alternates` is declared |
| `model` | string | The model this call was sent to. Written alongside `origin`, and alongside `driver_choice` |
| `max_output_tokens` | u32 | The output cap the request carried as `max_tokens`, and the amount the spend meter reserved for the call. Written on every `transport: http` record — agent-loop turn, hook `run-inference` and failed call alike — and never under `transport: process`. See [Call settings](#inference-call-settings) |
| `input_budget` | u32 \| null | The call's [input budget](manifest.md#inference-max-tokens): the input ceiling, or the context window less `max_output_tokens`, whichever is smaller. An agent-loop turn's compaction check measures against it. `null` when the call's model has no window. Written exactly when `max_output_tokens` is. See [Call settings](#inference-call-settings) |
| `driver_config` | object \| null | The driver config the call's driver ran with, as `MURMUR_INFERENCE_DRIVER_CONFIG` handed it over, with every credential value the session holds replaced by `[redacted]`. `null` when the driver was handed none. Written exactly when `max_output_tokens` is. See [Call settings](#inference-call-settings) |
| `effort` | string \| null | The `effort` the request carried as a top-level key, from the manifest's [`effort`](manifest.md#inference-effort-thinking) for the call. `null` when the request carried none. Written exactly when `max_output_tokens` is. See [Call settings](#inference-call-settings) |
| `thinking` | string \| null | The `thinking` the request carried: `"enabled"` or `"disabled"`, or `null` when it carried none. Written exactly when `max_output_tokens` is. See [Call settings](#inference-call-settings) |
| `message_ids` | array of string | Ids of the messages this request embedded, in the order they sat in it. Under an active [driver continuation](wit-interfaces.md#stateful-driver-continuation) only the tail the driver has not seen is sent, and this names exactly that tail. Absent when the list is empty: a hook's own completion and the `process` transport both send a message list the runtime never minted |
| `system_sha` | string | SHA-256 (lowercase hex) of this request's `system` string — the resolved prompt with the `[Capsule]` identity block already prepended |
| `tools_sha` | string | SHA-256 (lowercase hex) of this request's serialized `tools` array |
| `response_sha` | string | SHA-256 (lowercase hex) of the raw driver response body, as the runtime read it before parsing |
| `message_shas` | array of string | SHA-256 (lowercase hex) of each message this request embedded, in send order — one entry per `message_ids` entry, over the same messages once the runtime's own identity keys are stripped |
| `error_code` | string | Why the call failed — one of the [`error_code` values](#inference-error-code). Present exactly when `decision` is `"error"` |
| `error` | string | The failure in words, present exactly when `error_code` is. Every credential value the session holds is replaced with `[redacted]`, and the text is capped at 2,000 bytes. For `credential_rejected` it is the runtime's own `E-RUN-027` message, never the provider's reply |
| `provider_status` | u16 | The HTTP status the runtime's credential gateway received for the failed call. Absent when the request reached no provider, on the `process` transport, and for a driver with no `gateway:` |
| `gateway_reached_ms` | u64 \| null | Milliseconds from the start of the attempt this record describes — the last, when the call was retried — until the driver's first request reached the runtime's credential gateway. `null` when no request reached it. Present on every call made through the gateway of a `gateway:` driver, failed or not: an agent-loop `transport: http` turn and a hook's `run-inference`. Absent on the `process` transport and for a driver with no `gateway:` |
| `upstream_responded_ms` | u64 \| null | Milliseconds from the start of the same attempt until the provider's last response head arrived at the gateway. `null` when none arrived. Present exactly when `gateway_reached_ms` is |
| `attempts` | u32 | How many attempts the call took under [`inference.retry`](manifest.md#inference-retry). Written only when it took more than one; each earlier attempt has an [`inference_retry`](#inference-retry) line |
| `retry_stopped` | string | Why a call whose last attempt failed transiently was not made again: `"max_retries"` \| `"retry_after"` \| `"deadline"`. Written only on such a failed call |

The five provider-reported fields are written only when the driver reported that member, and are
absent otherwise — never `0`. See [Reported token usage](wit-interfaces.md#driver-usage) for what a
driver sends and what the runtime does with it.

Which of them appear depends on the transport, because the two transports make a different number
of measurements:

| Transport | `input_tokens` / `output_tokens` | `*_actual` | `cached_tokens`, `cache_write_tokens`, `thinking_tokens` |
|---|---|---|---|
| `http` | The runtime's own estimate, always present; the provider's counts instead where `tokens_basis` is `"actual"` | The provider's own counts, beside the estimate so drift is a subtraction on one line. With both present, they are what the compaction trigger compares and what the spend meter charged | Present when the driver reported them |
| `process` | The harness's own reported counts, absent when its driver reports none | Always absent: there is one count on this transport and it is recorded once | Present when the driver reported them |

#### Call settings { #inference-call-settings }

`max_output_tokens`, `input_budget`, `driver_config`, `effort` and `thinking` say how one call
was sent. Each record carries all five in full: `session_start` holds no baseline for them, and one session can send calls under several
settings, because a [controller](manifest.md#field-control) can change `inference.max_tokens` from
the next call, a driver switch changes the cap to that choice's own, and the compaction call has
its own cap and config.

`effort` and `thinking` are what the request carried, per the
[call table](manifest.md#inference-effort-thinking): an agent-loop turn the serving choice's, a
compaction call on the compaction model the compaction values, any other hook call with
`model: none` the primary's, and any other hook call naming a model neither.

| Call | `max_output_tokens` | `input_budget` | `driver_config` |
|---|---|---|---|
| Agent-loop turn | The cap that turn sent: a value a controller set, otherwise [`inference.max_tokens`](manifest.md#inference-max-tokens), otherwise the entry for the serving [driver choice](manifest.md#inference-alternates)'s model in the driver's [`models:`](manifest.md#driver-models) table | Cut from the serving choice's window and ceiling with that cap | [`inference.driver.config`](manifest.md#field-inference), the same for every driver choice |
| A hook's `run-inference` while it serves `on-compaction` | `inference.compaction.max_tokens` when set, otherwise as any other hook call | Cut with that cap from `context.max_tokens`, else the primary driver's table entry for the model called | [`inference.compaction.driver_config`](manifest.md#field-inference) laid over `inference.driver.config` |
| Any other hook `run-inference` | The driver's declared ceiling for the model called, otherwise the agent's cap | As for a compaction call. `0` when that cap fills a window the launch did not check | `inference.driver.config` |

Every credential value the session holds is replaced with `[redacted]` wherever it appears in an
object key or a string, and a number whose digits contain one is written as the string
`"[redacted]"`. The driver artifact's own [`artifacts[].config`](manifest.md#artifact-config)
is not recorded here.

A record with none of the five keys is a `transport: process` call, where the harness runs the model and the
runtime sets no cap, or a record from a Murmur version that did not write them.

#### Failed calls { #inference-failed }

A model call that fails writes one `inference` record with `decision` and `stop_reason` `"error"`,
`error_code`, `error` and, when the gateway saw one, `provider_status`. It never carries
`system_sha`, `tools_sha`, `response_sha` or `message_shas`, and stores no blob, at any
`trace.capture`. Its provider counts appear only when the driver's error payload carried a `usage`
block. Whether it counts as a turn depends on where it failed:

| Failed call | `input_tokens` / `output_tokens` | Counted in `task_end.turns`, `session_end.total_turns` and the token totals |
|---|---|---|
| Agent loop, `transport: http` | Absent | No |
| `transport: process`, with a turn open when the harness failed | The harness's own counts, as for any turn | Yes |
| `transport: process`, with no turn open | Absent | No |
| A hook's `run-inference` | `input_tokens` only: the runtime's count of the request it sent | Yes, as every hook record is |

`gateway_reached_ms` and `upstream_responded_ms` tell apart the two ways a call through a
`gateway:` driver can hang until its [deadline](../concepts/capsules.md#execution-limits) stops it:

| `gateway_reached_ms` | `upstream_responded_ms` | The call |
|---|---|---|
| `null` | `null` | Never sent: the driver stopped before its request reached the gateway |
| A number | `null` | Slow provider: the request went out and no response came back |
| A number | A number | Answered |

The gateway is shared by the agent loop and every hook's `run-inference`, so a hook's request made
during an agent-loop call counts toward that call's two values, and the reverse.

A call that returned an answer the loop could not act on — `stop_reason: "tool_call"` with no tool
call, or an unsupported stop reason — succeeded, and is recorded with the provider's own
`stop_reason` before the [`task_failed`](#task-failed) that ends the attempt.

##### `error_code` { #inference-error-code }

| Value | Written when |
|---|---|
| `credential_rejected` | The provider answered `401` and the key, re-read and resent, was refused too |
| `driver_error` | The driver reported the call failed: a provider HTTP error, the driver's own error, a request the runtime refused before sending it, or a response whose `stop_reason` is `"error"` |
| `driver_failed` | The driver component could not be run, or stopped partway: it failed to load, hit `capabilities.limits.deadline_seconds` while computing or waiting on the host, or exceeded its memory limit. A call stopped while waiting on the host is preceded by a [`call_deadline`](#call-deadline) line |
| `malformed_response` | The driver reported success with no response body, or a body that is not JSON |
| `harness_auth` | A `process` harness reported a `turn-failed` of kind `auth` |
| `harness_quota` | A `process` harness reported a `turn-failed` of kind `quota` |
| `harness_error` | A `process` harness reported a `turn-failed` of kind `harness-error` |
| `harness_other` | A `process` harness reported a `turn-failed` of kind `other` |
| `harness_inactive` | A `process` harness produced no output for the inactivity limit and was stopped ([`E-RUN-035`](diagnostics.md#e-run-035)) |

A spend ceiling that refuses a call before it is sent, a canceled call, and a `process` harness
failure of kind `max-turns` or `canceled` write no failed record.

### Resources used { #resources-used }

`session_end.resources_used` holds, for each [`capabilities.resources`](resource-limits.md#host-resource-limits)
limit `mur` can measure, the largest value the session reached (`peak`) and the value it ran under
(`limit`). A delegated child's [`completion.json`](roost-api.md#what-the-completion-carries) carries the
same object.

```json
"resources_used": {
  "workdir_max_bytes":   { "peak": 104923136, "limit": 209715200 },
  "cgroup_memory_bytes": { "peak": 529534976, "limit": 1073741824 },
  "cgroup_cpu_percent":  { "peak": 12,        "limit": null },
  "cgroup_pids_max":     { "peak": 6,         "limit": 256 }
}
```

| Key | `peak` | `limit` |
|---|---|---|
| `workdir_max_bytes` | Bytes. The largest sum of the work folder, `$HOME` and `$TMPDIR` that the [size checks](resource-limits.md#host-resource-limits) took, so it can be a little below the true peak between two checks. For a session ended by [`E-RUN-013`](workdir.md#work-folder-ceiling), the byte count the error names | `workdir_max_bytes`, declared or default |
| `cgroup_memory_bytes` | Bytes, page cache included: files the commands read and wrote count as well as what they allocated | `cgroup_memory_bytes`, declared or default |
| `cgroup_cpu_percent` | Percent of one core, averaged over the whole session and rounded up. Two cores busy throughout read `200`; a short burst in a long session reads low | `cgroup_cpu_percent`, or `null` when undeclared |
| `cgroup_pids_max` | Tasks alive at once. Every thread counts | `cgroup_pids_max`, declared or default |

A `workdir_max_bytes` `peak` can be above its `limit` in a session that `E-RUN-013` did not end. A
script capsule's run and a canceled task are not checked against the ceiling when they stop, though
what they left on disk can still be measured.

In an [unconfined](containment.md#unconfined) session a limit the manifest does not declare is
`null`. A `peak` of `0` is a measured zero, such as a session that ran no command.

A key is absent when nothing measured it:

| Absent key | When |
|---|---|
| `workdir_max_bytes` | The session has no size check: it is unconfined and does not declare `workdir_max_bytes` |
| The three `cgroup_*` keys | The session has no session cgroup: the platform is not Linux, the capsule can start no process, or it is unconfined and declares no `cgroup_*` field |
| `cgroup_memory_bytes` | The kernel has no `memory.peak`, which Linux 5.19 added |
| `cgroup_pids_max` | The kernel has no `pids.peak`, which Linux 6.1 added |

`cgroup_io_bytes_per_sec` is never recorded: the kernel counts total bytes and keeps no peak rate.

The `cgroup_*` peaks cover the [session cgroup](resource-limits.md#cgroup-placement): shell
commands, `murmur:process` programs, a `transport: process` harness and every process they start.
Guest workers and a [plan](plans.md)'s shell steps run in cgroups of their own and are not counted.

### `call_deadline` { #call-deadline }

Written when a component call is stopped at
[`capabilities.limits.deadline_seconds`](../concepts/capsules.md#execution-limits) while it waited on
the host, one line per stopped call. A driver's or a tool's comes before the `inference` or
`tool_call` record of the call it stopped, and every one comes before `session_end`. A call stopped
while running its own code writes none.

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task in scope. Absent outside a task |
| `component` | string | The artifact's tool name for a tool or driver, the hook's name, or the capsule's `name` for a capsule's own `run` |
| `role` | string | `"capsule"` \| `"driver"` — an inference driver run for a model call, the agent loop's or a hook's `run-inference` \| `"tool"` \| `"hook"` \| `"process_driver"` |
| `call` | string | `"instantiate"` \| `"run"` \| a hook lifecycle function such as `"on-session-start"` or `"on-stage"` \| a process driver function: `"describe"`, `"launch"`, `"parse"` or `"classify-exit"` |
| `deadline_seconds` | u64 | The deadline in force for the call |
| `elapsed_ms` | u64 | How long the stopped phase had run: the deadline plus the 2-second grace, and a little more |

`mur trace show` lists each under **Call deadlines**, as
`call_deadline  driver stall-driver run  stopped at 3s`.

### `inference_credential` { #inference-credential }

Written when the configured `transport: http` driver's credential is rotated, rejected or cannot
be read, or, for an [OAuth credential](config.md#oauth-gateway), refreshed or refused, at the
moment it happens.

| Field | Type | Notes |
|---|---|---|
| `source` | string | `"config"` \| `"environment"` \| `"manifest"` \| `"injected"` \| `"oauth"` — as `session_start.credential_source` |
| `credential` | string | The credential name the driver entry's `gateway.api_key: ${NAME}` referenced. Absent for a manifest literal |
| `change` | string | One of the values in the table below |
| `trigger` | string | With `change: "rotated"`: `"file_changed"` — the config file, or an OAuth state file, held a different key when a request read it; `"rejection"` — the re-read after a `401`. With `change: "refreshed"`: `"missing"`, `"expiring"` or `"rejection"` |
| `status` | u16 | The provider's status, `401`. Only with `change: "rejected"` |
| `retried` | bool | `true` when the rejected request was the one resend made with a re-read key. Only with `change: "rejected"` |
| `reason` | string | With `change: "unreadable"`, `"needs_sign_in"` or `"refresh_failed"`; the values in the table below |

| `change` | Written when | `reason` |
|---|---|---|
| `"rotated"` | A re-read found a different key | — |
| `"rejected"` | The provider answered `401` and the rejection stood | — |
| `"unreadable"` | The config file or its entry could not supply a key, and the last key read stays in use. Written once per state of the file and reason | `"missing"`, `"unreadable"`, `"unparseable"`, `"no_entry"`, `"empty_entry"` |
| `"refreshed"` | This session's request refreshed an OAuth access token. A session that used a token another refresh wrote records `"rotated"` with `trigger: "file_changed"` instead | — |
| `"refresh_token_rotated"` | The token endpoint returned a new refresh token, saved in the state file | — |
| `"refresh_failed"` | One OAuth refresh attempt failed | `"connection"`, `"timeout"`, `"too_large"` (over 64 KiB), `"redirect"`, `"http_status"`, an RFC 6749 error code (`"invalid_request"`, `"invalid_client"`, `"unauthorized_client"`, `"unsupported_grant_type"`, `"invalid_scope"`), `"no_access_token"`, `"unparseable_response"`, `"invalid_grant"`, `"client_secret_missing"`, `"lock_timeout"`, `"lock_unavailable"`, `"state_write_failed"` (the token was minted and is used by this process, but the state file could not be rewritten) |
| `"needs_sign_in"` | An OAuth credential is not signed in, and its keyed requests are refused with [`E-RUN-069`](diagnostics.md#e-run-069). Written once per period with no usable token | `"missing"`, `"unreadable"`, `"unparseable"`, `"no_refresh_token"`, `"flagged"`, `"invalid_grant"`, `"reachable"` |

No field carries the key, a hash of it, its length or any part of it. See
[Rotating a key](config.md#credentials-rotation).

### `gateway_credential` { #gateway-credential }

Written when the credential of any other artifact's [gateway](manifest.md#artifact-gateway) is
rotated, rejected or cannot be read, or, for an [OAuth credential](config.md#oauth-gateway),
refreshed or refused, at the moment it happens. Its fields are those of
[`inference_credential`](#inference-credential), read against that artifact's `gateway.api_key`
and upstream, plus:

| Field | Type | Notes |
|---|---|---|
| `artifact` | string | The full name of the artifact entry whose `gateway.api_key` this is |

A `change: "rejected"` here fails nothing: the `401` went back to the artifact as its response.

When the refused request was a tool call's that has an `artifact` frame, the frame names the refusal
as `code` and this event's `credential`: see [Credential refusal](streaming-protocol.md#credential-refusal).

For a name in [`control.secrets`](manifest.md#field-control), `source` is `"injected"`, and
`change: "unreadable"` carries `reason: "not_injected"`: a keyed request found no value a controller
had injected, and was refused without being sent. It is written once per period with no value —
before the first injection, and again after a `mur control forget`. A replaced value writes no
`rotated` line; the [`control_change`](#control-events) that set it is the record.

### Control events { #control-events }

Written by the [control surface](control-surface.md) and the agent loop. No field carries a secret
value, a hash of it, its length or any part of it, or the control token.

**`control_change`** — a change was accepted, from a controller or from the agent's
[`switch-driver`](runtime-provided-tools.md#switch-driver) call

| Field | Type | Notes |
|---|---|---|
| `principal` | string | `"controller"` \| `"agent"` |
| `token_id` | string | The first 16 hex characters of the SHA-256 of the token the request carried. Absent when `principal` is `"agent"` |
| `kind` | string | `"setting"` \| `"secret"` |
| `name` | string | The setting or secret, as the manifest spells it |
| `action` | string | `"set"` \| `"forget"` (a secret's `DELETE`) |
| `previous` | number \| string | The setting's value before the change: a number for `inference.max_tokens`, a choice name for `inference.driver`. Settings only |
| `value` | number \| string | The setting's new value, on the same terms. Settings only |
| `applies_from` | string | `"next_inference_call"`. Settings only |
| `replaced` | bool | Whether the secret replaced a value already held. Secret `set` only |

**`control_refused`** — the control surface refused a request, or the runtime refused the agent's
`switch-driver` call

| Field | Type | Notes |
|---|---|---|
| `principal` | string | `"controller"` for every request to the surface, `"agent"` for a `switch-driver` call |
| `status` | u16 | The HTTP status answered, or the one a controller would have been answered for the agent's refusal |
| `reason` | string | `"unauthenticated"`, `"unknown_path"`, `"undeclared_setting"`, `"undeclared_secret"`, `"method_not_allowed"`, `"not_loopback"`, `"body_too_large"`, `"missing_body"`, `"unsupported_media_type"`, `"invalid_value"`, `"undeclared_driver"`, `"credential_unresolvable"`, `"in_use"` or `"truncated_body"` — see [Refusals](control-surface.md#refusals) |
| `kind` | string | `"setting"` \| `"secret"`, when the path named one. Absent on a `401` |
| `name` | string | The setting or secret the path named, declared or not. Absent on a `401` |
| `token_id` | string | As on `control_change`. Absent on a `401` and on the agent's refusal |

A capsule with no `control:` block writes nothing: every request under `/control` is `404`.

**`control_applied`** — the first agent-loop inference call to use a setting value a controller or the agent set

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | Zero-based, the same number the turn's own `inference` line carries |
| `task_id` | string \| null | The task the turn belongs to |
| `name` | string | The setting |
| `value` | number \| string | The value this call used: a choice name for `inference.driver` |
| `change_id` | string | The `event_id` of the `control_change` that set `value` |

Written only when the value differs from the one the previous call used. Compaction calls and a
hook's `run-inference` never write it.

### `delivery_marked` { #delivery-marked }

Written when a [`murmur.MarkDelivered`](agent-card.md#mark-delivered) call appends a
[delivery line](workdir.md#delivery-lines) to the conversation record. A repeated mark that writes
nothing, and every refusal, write no line. A session whose trace cannot be opened still marks, and
writes none. Neither text is in the line.

| Field | Type | Notes |
|---|---|---|
| `context_id` | string | The context the reply is in |
| `task_id` | string | The task that produced the reply |
| `message_id` | string | The reply's record id |
| `delivered_chars` | integer | Characters of the delivered text stored |
| `reply_chars` | integer | Characters of the whole reply |
| `turn_canceled` | boolean | `true` when the marked reply belongs to a cancelled task |
| `caller` | string | Who the door let the request in as: `operator`, `credential` or `public`, as on [`a2a_task_received`](#a2a-task-received) |

### `tools_refreshed` { #tools-refreshed }

Written when the tool list an agent-loop inference call sends differs from the one the previous
call sent, because an artifact was installed or removed during the task. It comes just before that call's
`inference` line, whose `tools_sha` is the new list's. See
[`inference.tool_refresh`](manifest.md#inference-tool-refresh).

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | Zero-based, the same number the call's own `inference` line carries |
| `task_id` | string \| null | The task the turn belongs to |
| `trigger` | string | `"compaction"` — a compaction replaced the context since the previous call, under either value; `"agent"` — the model's own [`pull-artifact`](runtime-provided-tools.md#pull-artifact) or [`remove-artifact`](runtime-provided-tools.md#remove-artifact) call on the previous turn changed the installed set, under either value; `"immediate"` — `inference.tool_refresh: immediate` released any other change. The first that applies is written |
| `added` | string[] | Names offered now and not before, sorted |
| `removed` | string[] | Names offered before and not now, sorted |
| `tools` | string[] | Every name the list now offers, in the order it is sent, which is sorted |

An install that leaves the list byte-identical, such as a skill that is the
[`inference.system_prompt_artifact`](manifest.md#inference-system-prompt-artifact), writes nothing.
Never written under `transport: process`.

### What the wire hashes cover { #wire-hashes }

`system_sha`, `tools_sha`, `response_sha` and `message_shas` are the bytes Murmur **sent**, not
what the model **saw**: provider-side prompt injection, tokenizer differences and safety layers
all happen past the wire and are invisible to the runtime.

They are taken from the same request the driver was handed, so a `message_shas` entry hashes a
message exactly as it was serialized into that request — after the runtime's own `id` and
`source_id` bookkeeping keys are stripped, which is why no blob ever contains one.

The hashes do not cover the output cap the request carried or the driver config, which reaches
the driver through its environment rather than in the request; those are
[`max_output_tokens` and `driver_config`](#inference-call-settings).

All four are written under [`trace.capture`](manifest.md#field-trace) `meta` and `content`, and
none under `none`. They are absent on a record the runtime did not build the request for: a hook's
own completion through [`run-inference`](wit-interfaces.md#murmurruntimeinference), and the
`process` transport, both of which send a request the runtime never held.

`message_shas` does not duplicate `message_ids`. An id names an entity and is freshly minted every
run, so comparing two runs' id arrays only reports that every id differs; a hash names content, and
repeats exactly when content repeats. Comparing two runs' `message_shas` pairwise gives the
divergence index — the first position at which the two prompts stopped agreeing.

### Content blobs (`blobs/`) { #trace-blobs }

Under [`trace.capture: content`](manifest.md#field-trace) the body behind every hash above is also
written to `blobs/<sha256>` in the records directory, beside `trace.jsonl`. A reader resolves a
hash to its body by joining the two: `cat <records dir>/blobs/<the sha the line names>`.

| Property | Value |
|---|---|
| Path | `~/.murmur/records/<workdir root>/<session_id>/blobs/<sha256>` |
| Filename | The lowercase-hex SHA-256 of that file's own contents — no prefix, no extension |
| Directory mode | `0o700`, owner only |
| Created | On the first blob written, and only under `capture: content` |
| Write policy | Write-once. A path that already exists is never rewritten, so a system prompt unchanged across a session costs one file |
| Lifetime | Session-scoped. Readable exactly as long as the session directory is; nothing prunes it |

A message blob holds the message as the conversation record holds it: an image is its reference
block, `{"type":"image","source":{"type":"file","sha256":…}}`, never its bytes, and the image
itself is the conversation's `blobs/<sha256>` — see
[The conversation record](workdir.md#the-conversation-record).

`system_prompt_sha256` from `session_start` resolves the same way, to the resolved prompt before
the `[Capsule]` block was prepended, and so does `message_sha256` from
[`a2a_task_received`](#a2a-task-received), to the message text of a task the door let in.
`request_sha256` and `response_sha256` from [`network_request`](#network-request) resolve to the
request body the component sent and the response body it read. Both blobs are written with the
line, once the request has ended, so under `content` each body is also held in memory until then.

**Blob bodies are the payload verbatim, unredacted** — including any peer handle token, which
`tool_call` redacts out of its own `input` and `output`. Setting `capture: content` opts in to
storing the wire payload as sent; the default, `meta`, stores no bodies at all.

**`effect_started`**{ #effect-started } — written for each tool call the runtime dispatches,
before the dispatch begins. A shell command is a call to a shell tool and is covered by the same
line. Under `transport: http` it is written for every call the model makes once every check has let
it through; under `transport: process`, for every bridged call the session's gate lets run, before
the bridge is answered

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | |
| `task_id` | string \| null | The task this call belongs to. `null` when no task is in scope |
| `effect_id` | string | `eff_` followed by 32 hex digits. Every outcome line written for the call names it |
| `kind` | string | `"shell"` for a call that runs a shell command, `"tool_call"` for every other |
| `tool_name` | string | The tool as the model named it |
| `tool_call_id` | string \| null | The provider's id for the call. `null` when the provider named none, and always `null` under `transport: process` |
| `binary` | string | As on [`shell`](#shell). `kind: "shell"` only; absent otherwise |
| `command` | string | As on `shell`. `kind: "shell"` only; absent otherwise |
| `input` | object | The call's arguments, with peer handle tokens redacted as on `tool_call`. Written under every [`trace.capture`](manifest.md#field-trace) mode |
| `input_bytes` | u64 | Byte length of the serialized arguments |

The call's outcome lines name the same `effect_id`:

| Outcome line | Written for |
|---|---|
| [`tool_call`](#tool-call), or [`skill_call`](#skill-call) for a skill | Every journaled call, when it ends. A command moved to the background ends its call at the move |
| [`shell`](#shell) | A shell call whose command ran in the foreground |

An `effect_started` that no outcome line names is a call that started and recorded nothing after:
the runtime was killed or failed while it ran. A call refused before dispatch — by a required-field
check, a policy hook, a `read_only` path or an unacknowledged safety check — has no `effect_started`.
Under [`trace.sync`](manifest.md#trace-sync) the line is synced to disk before the call is
dispatched. A failure to write it ends the run as a failed trace write, and the call is not
dispatched. It counts toward no total.

Under `transport: process` the outcome is paired by tool name and arguments, because the bridge's
request carries no id. A result whose arguments the harness changed is written without `effect_id`,
and its `effect_started` stays unpaired.

**`tool_call`**{ #tool-call } — written after each tool invocation returns

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | |
| `task_id` | string \| null | The task this call belongs to. `null` when no task is in scope |
| `tool_name` | string | |
| `tool_call_id` | string \| null | The provider's own id for this call, recorded verbatim and never parsed. It is what pairs this line with the tool-result message the runtime sent back. `null` when the provider named none |
| `input` | object | The tool input, as the model supplied it |
| `input_bytes` | u64 | Byte length of the serialized tool input |
| `output` | string | The tool output text, with peer handle tokens redacted. Carries the [untrusted fence](untrusted-fence.md) the model received it inside. Under `transport: process`, wherever the harness's result repeats an image the tool server returned, the image is replaced by `[image: <media_type>, <n> bytes, sha256 <hex>]`. Written only under [`trace.capture: content`](manifest.md#field-trace) |
| `output_bytes` | u64 | Byte length of the tool output text, fence markers included, after any image replacement |
| `duration_ms` | u64 | |
| `status` | string | `"ok"` \| `"error"` |
| `error` | string | The runtime's own text when it could not run the call, such as a shell command whose sandbox setup failed before exec. Written under every [`trace.capture`](manifest.md#field-trace) mode, with peer handle tokens redacted, and capped at 2,000 bytes. Absent when the tool ran, including when the tool reported its own failure |
| `state_effect` | string | `"read"` \| `"mutate"`, as the tool declared it. Absent when the tool declared none — see [`state_effect`](wit-interfaces.md#murmurtoolrun) |
| `resource_id` | string | The resource this call addressed, as the tool declared it. An opaque, tool-defined string. Absent when the tool declared none |
| `attachments` | array of objects | The images the call [returned](wit-interfaces.md#tool-attachments), in the order it named them. An accepted one is `{"path", "media_type", "bytes", "sha256"}`, where `sha256` names its blob in the conversation's `blobs/`; a refused one is `{"path", "media_type", "refused"}`, where `refused` is the refusal code. Written on both transports; under `transport: process` an accepted entry names no blob, since nothing is stored. Never holds image bytes. Absent when the call returned none |
| `origin` | string | `"code_mode"` for a call a code mode program made through [`murmur:bus`](wit-interfaces.md#bus). Absent on the model's own calls |
| `repl_call_id` | string \| null | The `tool_call_id` of the model's call to the code mode tool the program ran in; `null` when that call had none. Present exactly when `origin` is |
| `refusal` | string | Why the runtime did not run a code mode program's call, one of the [bus refusal reasons](wit-interfaces.md#bus-refusals): `not-listed`, `code-mode-tool`, `not-served`, `input-not-json`, `required-fields`, `capabilities.filesystem.read_only`, `on-tool-call`, `on-shell`, `detached` or `not-answered`. Present only for a refused call |
| `effect_id` | string | The [`effect_started`](#effect-started) line written for this call before it was dispatched. Absent for a call that was never journaled: a code mode program's call through `murmur:bus`, a script capsule's `invoke`, a call refused before dispatch |

A call a code mode program made through `murmur:bus` writes exactly the records the model's call to
that tool writes — `tool_call`, or `skill_call` for a skill; `shell`, and `shell_detached` or
`shell_detach_unrecorded` when the command moves to the background, for a shell tool — with `origin`, `repl_call_id` and, for a refused call, `refusal` added. No OTel span is
posted for it. A refused call writes a `tool_call` the model's refused call does not:

| Field | On a refused code mode call |
|---|---|
| `tool_call_id` | `null` |
| `input` | The input as JSON when it parses, else the text as a JSON string |
| `status` | `"error"` |
| `error` | The refusal text the program was handed |
| `refusal` | The reason |
| `duration_ms` | `0` |

A `required-fields` refusal also writes its [`tool_input_refused`](#tool-input-refused) line and is
observed by the `on-tool-call` hooks as a failed call, as the model's is; a refusal at the decision
point also writes its `call_denied` or `protected_path_denied` line. No other refusal reaches an
observation hook.

A `detached` or `not-answered` refusal is written as a session-level record, hung off the
session node, with the turn and `task_id` the call was made in (turn `0` for a call made through a
`transport: process` harness). It is not counted in `session_end.total_tool_calls` or
`task_end.tool_calls`. Every other code mode `tool_call` parents to its turn node and is counted.

A [script capsule](../concepts/capsules.md#script-capsules) writes one `tool_call` for every
`murmur:tool-registry/invoke` call, a refused one included:

| Field | In a script capsule's trace |
|---|---|
| `turn` | `0`: a script capsule has no turns |
| `task_id`, `tool_call_id` | `null` |
| `input` | The `data` the component passed, as JSON when it parses as JSON, else as a string. `null` when it passed none |
| `input_bytes` | The byte length of `data`, `0` when it passed none |
| `output` | The tool's `data`, else its `summary`, unfenced; for a refused call, the refusal the component received |
| `status` | `"ok"` when the tool returned `passed`, else `"error"` |
| `error` | The refusal, for a call the runtime refused, such as a tool not in the manifest's `artifacts:` |

**`skill_call`**{ #skill-call } — written after each skill invocation returns

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | |
| `task_id` | string \| null | The task this call belongs to. `null` when no task is in scope |
| `skill_name` | string | |
| `output_bytes` | u64 | Byte length of the returned `SKILL.md` body. An operator-pinned skill's result carries no [fence](untrusted-fence.md); a runtime-pinned one's does |
| `duration_ms` | u64 | |
| `status` | string | `"ok"` \| `"error"` |
| `origin` | string | `"operator"` \| `"runtime"` — the skill's [`murmur.lock` origin](workdir.md#lock-origin). A skill with no lock entry, such as a `source:` skill, is `"operator"`. Always written |
| `trust` | string | `"trusted"` \| `"untrusted"` — derived from `origin`, in the spelling `task_start.trust` uses. `"untrusted"` means the guidance reached the model fenced under `skill:<skill_name>`. Always written |
| `call_origin` | string | `"code_mode"` for a skill a code mode program read through [`murmur:bus`](wit-interfaces.md#bus); absent otherwise. Named `call_origin` because `origin` holds the lock origin |
| `repl_call_id` | string \| null | As on [`tool_call`](#tool-call). Present exactly when `call_origin` is |
| `refusal` | string | As on `tool_call`. Present only for a refused call |
| `effect_id` | string | The [`effect_started`](#effect-started) line written for this call before it was dispatched. Absent for a call that was never journaled: a code mode program's call through `murmur:bus`, a script capsule's `invoke`, a call refused before dispatch |

Skill calls are counted separately from tool calls: they never raise `total_tool_calls` or a
`task_end`'s `tool_calls`.

**`shell`**{ #shell } — written after each shell command returns (follows its `tool_call` line)

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | |
| `task_id` | string \| null | The task this command belongs to. `null` when no task is in scope |
| `binary` | string | The program that ran — canonicalized absolute path when the invoked name resolved against the host `PATH` (e.g. `/usr/bin/pytest`), else the bare invoked name |
| `command` | string | The argument list alone; for a shell interpreter, the script text passed via `-c`. Read `binary` to know what ran |
| `exit_code` | i32 | Non-zero is data, not an error |
| `stdout_bytes` | u64 | |
| `stderr_bytes` | u64 | |
| `duration_ms` | u64 | |
| `resource_limit` | string | The `capabilities.resources` field this subprocess hit — `cpu_seconds`, `max_file_size_bytes`, `cgroup_memory_bytes` or `cgroup_pids_max`. Written only when the kernel's own evidence names exactly one limit, and omitted from the line otherwise — see [Which limit a subprocess hit](resource-limits.md#which-limit) |
| `effect_id` | string | The [`effect_started`](#effect-started) line of the shell tool call that ran this command, the same id its `tool_call` carries. Absent for a command whose call was never journaled: a code mode program's call through `murmur:bus`, a script capsule's `invoke` |
| `stopped` | string | `"stalled"` when the runtime killed the command for making no progress for [`lifecycle.shell_stall_stop_secs`](manifest.md#lifecycle-shell-stall-secs); `exit_code` is then `137`. Omitted otherwise |

**`shell_detached`** — written when a command moves to the background, in place of that command's
`shell` line: it outran
[`lifecycle.shell_grace_secs`](manifest.md#lifecycle-shell-grace-secs) or the
[bridged call bound](manifest.md#bridged-call-bound), or its task was canceled. A command a
`transport: process` harness stopped waiting for before the bound moves to the background with no
`shell_detached` line; a `harness_note` records the call

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | |
| `task_id` | string \| null | The task this command belongs to. `null` when no task is in scope |
| `work_id` | string | `wrk_` followed by a UUID v7 in undashed lowercase hex. The same id appears on this command's `shell_completed` or `shell_abandoned` line |
| `binary` | string | As on `shell` |
| `command` | string | As on `shell` |
| `grace_ms` | u64, optional | The [`lifecycle.shell_grace_secs`](manifest.md#lifecycle-shell-grace-secs) in force, in milliseconds. Absent when the capsule sets none |
| `demoted_by` | string | What moved the command to the background: `"shell_grace_secs"`, `"call_limit"` (the [bridged call bound](manifest.md#bridged-call-bound)) or `"canceled"` (its task was canceled) |
| `call_limit_ms` | u64, optional | The bridged call bound the command outran, in milliseconds. Present only for `demoted_by: "call_limit"` |

A demoted command raises `total_shell_calls` and its task's `shell_calls` here, and its
`shell_completed` line does not, so each shell command is counted exactly once whichever way it
ran.

**`shell_completed`**{ #shell-completed } — written once per demoted command whose result reached the agent, at the
moment it did. Whichever delivery comes first writes the line:

| Delivery | `delivered_via` | Written |
|---|---|---|
| A [`background-command`](runtime-provided-tools.md#background-command) `status`, `wait` or `stop` returned the finished state | `"background_command"` | Right after that call's `background_command` line, so a `wait` that returns the exit writes it at the exit |
| The task loop queued the result as a `completion`-origin task | `"task"` | When the task is queued, before that task's `task_start` |

| Field | Type | Notes |
|---|---|---|
| `work_id` | string | The `shell_detached` line's `work_id` |
| `binary` | string | As on `shell` |
| `command` | string | As on `shell` |
| `exit_code` | i32 | `128 + signal` for a signal kill |
| `duration_ms` | u64 | From spawn to exit, foreground portion included |
| `exited_at_ms` | u64 | Epoch milliseconds at which the runtime recorded the command's exit. Never later than the line's `timestamp`; the gap is how long the result waited to reach the agent |
| `output_path` | string | The absolute path of the file holding the command's full stdout and stderr: `logs/<work_id>.log` in the session's [records directory](workdir.md#records-directory) |
| `output_bytes` | u64 | Size of that file, header and `Exit code:` line included. `0` when it could not be written |
| `resource_limit` | string | As on `shell`, and omitted on the same terms |
| `status` | string | `"ok"` \| `"error"`. `"error"` for a non-zero exit, a signal kill, an attributed `resource_limit`, a stall stop, or a wait that itself failed |
| `delivered_via` | string | `"background_command"` \| `"task"`, as in the table above |
| `completion_task_id` | string | The `task_id` of the `completion`-origin task this result was queued as, so a reader can join a command to the task that reported it. Present exactly when `delivered_via` is `"task"`. A queued task's own `task_start` or `task_rejected` says whether it ran |
| `task_id` | string | Only when [`lifecycle.max_running`](manifest.md#lifecycle-max-running) is above `1`. With `delivered_via: "task"`, the task whose call started the command; with `"background_command"`, the task that made the call |
| `stopped` | string | As on `shell`. Omitted otherwise |

**`shell_stalled`**{ #shell-stalled } — written only when
[`lifecycle.shell_stall_secs`](manifest.md#lifecycle-shell-stall-secs) is set: when a shell command
has gone that long with no output, under 1 % of a CPU and no process started or ended, when it
makes progress again after that, and when
[`lifecycle.shell_stall_stop_secs`](manifest.md#lifecycle-shell-stall-secs) stops it. A command
gets at most one `noted` line per stall, followed by one `resumed`, one `stopped`, or nothing if it
exits first; a command that stalls again after resuming is noted again. A `stopped` line is
written before the stopped command's own `shell` or `shell_completed` line.

| Field | Type | Notes |
|---|---|---|
| `action` | string | `"noted"` (a stall began), `"resumed"` (progress after a noted stall) or `"stopped"` (`shell_stall_stop_secs` killed the command) |
| `task_id` | string \| null | The task in scope when the command started. `null` when none was, as for a plan step outside a task |
| `work_id` | string | The command's `shell_detached` `work_id`, once it moved to the background. Omitted for a command still in the foreground |
| `binary` | string | As on `shell` |
| `command` | string | As on `shell`. For a shell tool call, the same text its `shell` or `shell_detached` line carries |
| `pid` | u32 | The process `mur` started for the command, which leads its process group. Where commands run in the session's own PID namespace, this is the runtime's relay into it, named after the `mur` thread that started it (such as `tokio-rt-worker`) and listed with a `note`; the command is its child |
| `age_ms` | u64 | Time since the command started |
| `quiet_ms` | u64 | How long the command has made no progress. On `resumed`, how long the stall lasted |
| `cpu_ms` | u64 | CPU time the command's processes used during that stretch |
| `output_bytes` | u64 | Bytes the command has printed on stdout and stderr since it started |
| `stall_secs` | u64 | `lifecycle.shell_stall_secs` |
| `stop_secs` | u64 | `lifecycle.shell_stall_stop_secs`. Omitted when it is not set |
| `processes` | array of object | On `noted` and `stopped`; omitted on `resumed`. The command's processes, the one `mur` started first and the rest by pid, at most 32. Keys below |
| `processes_omitted` | u32 | How many processes the 32-process limit left out. Omitted when none were |
| `wait_unavailable` | string | Present when a process of the command that is not running had no readable wait channel: its `/proc/<pid>/wchan` read `0`, was empty or could not be read. Names the pids, says the host did not expose the file to `mur`, and gives the read error when there was one. Never names the runtime's relay |

Each `processes` object:

| Key | Type | Notes |
|---|---|---|
| `pid` | u32 | |
| `ppid` | u32 | |
| `name` | string | The process name from `/proc/<pid>/stat` |
| `state` | string | `"running"`, `"sleeping"`, `"disk_wait"`, `"stopped"`, `"tracing_stop"`, `"zombie"`, `"idle"` or `"dead"`; any other state is the kernel's own letter |
| `wait` | string \| null | The kernel function the process waits in, from `/proc/<pid>/wchan`, such as `do_wait`, `pipe_read` or `hrtimer_nanosleep`. `null` for a running, zombie or dead process, for the runtime's relay, and when the host did not expose it |
| `note` | string | Present only on the runtime's relay into the session's PID namespace. Says it is Murmur's own process and its wait is not shown |

The command's processes are the one `mur` started, every process in its process group, and every
process descended from it; a test runner that puts each test in a process group of its own is
covered by the last. A program a WASM tool starts through `murmur:process` and a
`transport: process` harness are not watched.

**`shell_abandoned`** — written once per demoted command the session ended without carrying its
result back, whether it was still running when the session ended or finished while it was shutting
down

| Field | Type | Notes |
|---|---|---|
| `work_id` | string | The `shell_detached` line's `work_id` |
| `binary` | string | As on `shell` |
| `command` | string | As on `shell` |
| `running_ms` | u64 | How long the command had been running when the session gave up on it. For one that finished during teardown, its full duration from spawn to exit |
| `exit_code` | i32 | As on `shell_completed`. Written only for a command that finished during teardown; absent for one still running |
| `output_path` | string | As on `shell_completed`. Present exactly when `exit_code` is |
| `output_bytes` | u64 | As on `shell_completed`. Present exactly when `output_path` is |
| `task_id` | string | The task whose call started the command. Written only when [`lifecycle.max_running`](manifest.md#lifecycle-max-running) is above `1` |

The last three are omitted rather than written as `null`, so a command still running produces a
line carrying only the first four fields — `null` would read as a known-absent exit code rather
than an unknown one. Their absence means no exit code exists. The command's log holds the output
written before the kill, with no `Exit code:` line.

No task carries the result either way. The session does not wait for the command; its end kills
it, and one grouped report naming every discarded command is written to stderr and to
`logs/bootstrap.log` in the session's [records directory](workdir.md#records-directory) — see
[`lifecycle.shell_grace_secs`](manifest.md#lifecycle-shell-grace-secs). A command whose exit the
agent already read through `background-command` is recorded as `shell_completed` instead.

**`shell_lost`** — written once per demoted command a later `mur run --resume` found with no
`shell_completed` and no `shell_abandoned`, and appended to the `trace.jsonl` that `--resume`
named rather than to the resuming session's own: the records directory of the session that started
the command, or the folder a copy of its trace was moved to. A trace with no `session_start` line
names no session to mark, so nothing is reported or appended for it, and one line on stderr says so

| Field | Type | Notes |
|---|---|---|
| `session_id` | string | The session that started the command, as the trace's own `session_start` names it, so the line matches the file it is written into |
| `parent_id` | string | That session's `session_start` node. Absent when that record could not be read back |
| `work_id` | string | The `shell_detached` line's `work_id` |
| `binary` | string | As on `shell` |
| `command` | string | As on `shell` |
| `detached_at_ms` | u64 | The `shell_detached` line's own timestamp |
| `reconciled_by_session` | string | The session that found the command unaccounted for and reported it |
| `reconciled_task_id` | string | The `task_id` of the `completion`-origin task that reported it, whose `task_start` carries `source: "detached_lost"` |

An unmatched `shell_detached` means the session was killed outright: the teardown sweep that
writes `shell_abandoned` runs on every clean exit. This line carries no `exit_code`, no `status`,
no `duration_ms`, no `output_path` and no `output_bytes`, because a command whose runtime was
killed produced none of them — including no output log, which is written from inside the
runtime after the command exits. Its presence is also what keeps a second resume of the same
trace from reporting the same work id again.

**`effects_unfinished`**{ #effects-unfinished } — written once into the trace of a session
`mur run --resume` launched, when the resumed session's trace holds `effect_started` lines that no
`tool_call`, `skill_call` or `shell` line names. Nothing is written into the resumed session's trace

| Field | Type | Notes |
|---|---|---|
| `from_session` | string | The session whose trace was read: its own `session_start.session_id`, or the session `--resume` named when that trace has no `session_start` |
| `effects` | array of object | One object per unpaired `effect_started`, in the order they were written. Keys below |

Each `effects` object, in this order:

| Key | Type | Notes |
|---|---|---|
| `effect_id` | string | The `effect_started` line's `effect_id` |
| `kind` | string | `"shell"` \| `"tool_call"` |
| `tool_name` | string | |
| `tool_call_id` | string \| null | |
| `binary`, `command` | string | `kind: "shell"` only; absent otherwise |
| `turn` | u32 | |
| `task_id` | string \| null | |
| `started_at_ms` | u64 | The `effect_started` line's own `timestamp` |

The input is not repeated; it stays on the resumed session's `effect_started` line. The same list is
handed to the resumed launch's first task — see
[What a resume reports](../concepts/session-loop.md#what-a-resume-reports-about-the-session-before-it).
Every resume of the same session writes the same list again.

**`shell_detach_unrecorded`** — written when a command was moved to the background and its own
`shell_detached` line could not be written

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | |
| `task_id` | string \| null | The task the command belongs to. `null` when no task is in scope |
| `work_id` | string | The work id of the command that was moved to the background |
| `binary` | string | As on `shell` |
| `reason` | string | The write error, as the operating system reported it |

The demotion stands: the command keeps running and the turn keeps its handle. This record is
attempted into the file whose write just failed, so it is usually absent and the failure reaches
stderr instead. Either way the command has no `shell_detached` line, so a later resume finds
nothing to report about it.

<a id="safety-check"></a>
**`safety_check`** — written once for each tool call a driver attached
[safety checks](wit-interfaces.md#safety-checks) to, when the person answered or could not be
asked. For an acknowledged call it comes before the call's `tool_call` line; a call that did not
run has no `tool_call` line

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | |
| `task_id` | string \| null | The task the call belongs to. `null` when no task is in scope |
| `tool_call_id` | string | The call's id, as the driver returned it |
| `tool` | string | The tool the call named |
| `checks` | any | The call's `safety_checks` exactly as the driver sent them, a malformed value included |
| `outcome` | string | `acknowledged`, `declined`, `timed_out`, `canceled`, `no_input_channel` or `malformed` |

The person's reply is never written to the trace.

**`compaction`** — written when context compaction fires

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | |
| `task_id` | string \| null | The task this compaction belongs to. `null` when no task is in scope |
| `tokens_before` | u64 | Context occupancy the trigger compared against the threshold × the turn's `input_budget`. The `on-compaction` event's `threshold` is `tokens_before` ÷ that budget |
| `tokens_before_source` | string | Which number `tokens_before` is. Always written |
| `tokens_after` | u64 | The runtime's estimate of the committed context: the tiktoken count of the whole serialized driver payload, system prompt, tool inventory and `messages` array. Always the estimate; the next `inference` line carries the provider's first count of it |

| `tokens_before_source` | `tokens_before` |
|---|---|
| `"actual"` | The provider's count of the turn's call: `input_tokens_actual + cached_tokens + cache_write_tokens + output_tokens_actual`, an absent cache member counted as `0`. Written when that call reported both `*_actual` members |
| `"estimate"` | The turn's `input_tokens + output_tokens`. Written when the call reported no usable count, and always for [`mur run --resume-mode compact`](cli.md#mur-run), which compacts a loaded context no call has counted |

**`compaction_declined`** — written when the compaction threshold is crossed and the context is
left as it was

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | The turn that crossed the threshold |
| `task_id` | string \| null | The task this turn belongs to. `null` when no task is in scope |
| `tokens` | u64 | Context occupancy at the moment of the decline — the same measurement `compaction` records as `tokens_before`, compared against the threshold × the turn's `input_budget`, and the budget the session went on running over. The `on-compaction` event the hooks declined carried `threshold` = `tokens` ÷ that budget |
| `tokens_source` | string | `"actual"` \| `"estimate"`: which number `tokens` is, on the terms of `compaction`'s `tokens_before_source`. Always written |
| `reason` | string | `"no_hook_replacement"` when no bound hook returned `replace-context`; `"record_check_failed"` when a hook's replacement failed the [record check](#record-check-failed), whose `record_check_failed` line comes just before this one |

The session continues over budget on both. Each decline is also written to
`logs/bootstrap.log` in the session's records directory. A trace can hold any number of them, and a `compaction_declined` on
one turn does not stop a later turn from compacting successfully.

**`record_check_failed`**{ #record-check-failed } — written when a rewritten conversation fails
the record check and is not saved. Two rewrites are checked before they are saved: the context a
compaction hook's `replace-context` would commit, on the per-turn threshold trigger and on
[`mur run --resume-mode compact`](cli.md#mur-run), and the messages a
[`context.retain.max_messages`](manifest.md#field-context) truncation would keep. The record the
session had stays as it was, in memory and on disk, and the session carries on with it

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 \| null | The turn whose compaction was refused. `null` for a truncation, which runs at launch before any turn |
| `task_id` | string \| null | The task in scope. `null` when none is, which is always the case for a truncation |
| `rewrite` | string | `"compaction"` or `"truncation"` |
| `messages` | u32 | How many messages the refused rewrite held: the messages the hook returned, or the messages the truncation would keep |
| `faults_total` | u32 | Every fault the check found |
| `faults` | list of object | The first 20 faults, in record order. Each is one row of the table below |

| Fault field | Type | Notes |
|---|---|---|
| `check` | string | The rule broken — see below |
| `index` | u32 | Position of the offending message in the refused rewrite, counting from 0. For a compaction, a position in the list the hook returned, counting a message the runtime could not read |
| `message_id` | string \| null | The message's `msg_` id. `null` when it has none, which includes a tool result the hook returned unreadable |
| `tool_call_id` | string \| null | The tool call the fault concerns. `null` when the message names none, or names an empty or non-string one |
| `detail` | string | One sentence saying what is wrong. Never contains argument or result text |

| `check` | The rewrite holds |
|---|---|
| `"orphaned_tool_result"` | A tool result that names no tool call made by an earlier assistant message: an unknown id, a result placed before its call, no `tool_call_id`, or — for a compaction — content the runtime could not read as a tool result, such as cut-off JSON |
| `"unparseable_tool_arguments"` | A tool call whose arguments are present and are not a JSON object: a string, whether or not the string would parse, an array, a number, a boolean or `null`. A call with no arguments at all is dispatched as `{}` and passes |
| `"unanswered_tool_call"` | A tool call with no tool result after it, or with no id. A call that was in flight in the record the rewrite replaces — one that record held without a result — may stay unanswered; any other may not |

A refused compaction is followed by a `compaction_declined` line with
`reason: "record_check_failed"` and a `[compaction]` line in `logs/bootstrap.log`. A refused
truncation writes no `retention` line, prints a `[retention]` line to stderr and
`logs/bootstrap.log`, and the record keeps growing.

**`context_seed`**{ #context-seed } — written once per task whose `on-task-start` hook returned
`seed-context`, recording what the runtime did with it

| Field | Type | Notes |
|---|---|---|
| `task_id` | string \| null | The task the seed was proposed for. `null` when no task is in scope |
| `hook_name` | string | Manifest name of the hook that returned the `seed-context` |
| `tokens` | u64 | Tokens actually committed to the head of the context. `0` on a rejection |
| `proposed_tokens` | u64 | Tokens the hook returned, before any trim or summarization |
| `budget_tokens` | u64 | The ceiling in force: the primary choice's [input budget](manifest.md#inference-max-tokens) at launch × `context.seed_budget`, rounded down. `0` when it has no window |
| `outcome` | string | What the runtime did — see below |
| `reason` | string | Why nothing was committed. Present on `"rejected"` only; absent otherwise |
| `message_ids` | list of string | The `msg_`-prefixed id of every committed message, in the order they were placed. Empty on a rejection. The same ids appear on the `inference` line of each request that carried these messages, and on their lines in the [conversation record](workdir.md#the-conversation-record); none of them ever reaches the driver |

| `outcome` | Meaning |
|---|---|
| `"seeded"` | The whole proposal fit the budget and was committed as-is |
| `"trimmed"` | The proposal was over budget; its oldest messages were dropped from the front until the rest fit |
| `"compacted"` | The overflowing front was summarized by the compaction hook, and that summary became the seed's first message. No `compaction` line is written — nothing about the session's own context was compacted |
| `"rejected"` | Nothing was committed |

| `reason` | Meaning |
|---|---|
| `"message_over_budget"` | One message alone was wider than the whole budget, so no trim could fit it |
| `"overflow_over_limit"` | The proposal overflowed the budget by more than three times the budget |
| `"no_budget"` | The primary choice has no [context window](manifest.md#field-context) — neither `context.max_tokens` nor its driver's `models:` entry gives one — so there is no ceiling to enforce |
| `"unsupported_transport"` | The session runs `inference.transport: process`, which owns its own context |

A rejection never fails the task: the seed is dropped, the task runs without it, and a
`hook_dispatch_error` with `arm: "seed-rejected"` is written alongside naming the same hook. Every
outcome is also written to `logs/bootstrap.log` in the session's records directory. A capsule with no seeding hook, or one
whose bound hook returned `none`, writes no `context_seed` line at all.

**`session_end`** — written once per launch, after the `on-session-end` hooks fire and the task
loop has exited, on every exit path

| Field | Type | Notes |
|---|---|---|
| `total_turns` | u32 | Equals the count of `inference` lines |
| `total_input_tokens` | u64 | |
| `total_output_tokens` | u64 | |
| `total_tool_calls` | u32 | Equals the count of `tool_call` lines, less any code mode refusal with `refusal` `detached` or `not-answered` |
| `total_shell_calls` | u32 | Equals the count of `shell` plus `shell_detached` lines |
| `duration_ms` | u64 | Wall-clock time from session start |
| `exit_status` | string | `"ok"` \| `"failed"` \| `"max_turns_reached"` \| `"spend_ceiling_reached"` \| `"canceled"` \| `"formation_ended"` \| `"deadline_reached"` for an agent session, and `"ok"` \| `"trapped"` \| `"deadline_exceeded"` \| `"resource_limit"` \| `"failed"` for a [script capsule](#script-capsule-endings). For an agent session, the launch's outcome, which is the status [`mur run`](cli.md#mur-run-status) prints. The first [task that decides the launch](cli.md#mur-run-status) and ended anything but `"ok"` sets it, and no later run replaces it. `"formation_ended"`: a formation member was running a task when its [formation ended](roster.md#launch-stop), and the wind-down canceled that task. `"deadline_reached"`: the session reached its [deadline](cli.md#mur-run-deadline), own or inherited, whether or not a task was running |
| `resources_used` | object | The peak the session reached against each resource limit, and the limit it ran under; see [Resources used](#resources-used) |

<span id="script-capsule-endings"></span>A [script capsule](../concepts/capsules.md#script-capsules)'s
`exit_status` says how its `run` ended:

| `exit_status` | `run` |
|---|---|
| `"ok"` | Returned |
| `"trapped"` | Stopped on an error in the component's own code, such as a panic |
| `"deadline_exceeded"` | Ran past [`capabilities.limits.deadline_seconds`](manifest.md#field-capabilities). This is not `"deadline_reached"`, which is an agent session's `--deadline` |
| `"resource_limit"` | Hit its memory, table or instance cap under `capabilities.limits` |
| `"failed"` | Could not be run by the runtime, or a trace line could not be written |

A script capsule ended by `SIGKILL`, `SIGTERM` or its spawner's lifeline writes no `session_end`.

**`token_table_unwritten`**{ #token-table-unwritten } — written once, immediately before
`session_end`, when this process could not write the [shared token table](config.md#murmur-home-permissions)
and counted with tables it built in its own process

| Field | Type | Notes |
|---|---|---|
| `path` | string | The table file the write was for, `~/.murmur/token_tables/cl100k-<digest>.bin` |
| `reason` | string | One line naming the cause, such as a `token_tables/` directory that cannot be written |

A process writes at most one such line, in the first `session_end` it writes. A write that fails
after that `session_end` is not recorded.

<span id="a2a-task-received"></span>**`a2a_task_received`** — written when an incoming message reserves the task slot

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | Runtime-generated UUID |
| `context_id` | string | Echoed or generated `contextId` |
| `message_id` | string | `messageId` from the incoming A2A Message |
| `traceparent_from_caller` | string \| null | W3C `traceparent` header from the incoming request |
| `caller` | string | Who the door let the task in as — see the table below. Always written |
| `caller_member` | string | The roster name of the formation member that called. Present exactly when `caller` is `"member"` |
| `caller_credential` | string | The name of the declared credential whose token let the task in. Present exactly when `caller` is `"credential"` |
| `member_request_id` | string | The `call_id` of the caller's [`member_request`](#member-request): the `x-murmur-member-request-id` header's value. Present only when `caller` is `"member"` and the request carried exactly one value of the form `mrq_` and 32 lowercase hex digits |
| `message_sha256` | string | `sha256` of the message text, the text written to `task.md`. Written under [`trace.capture`](manifest.md#field-trace) `meta` and `content`, absent under `none`. Under `content` the text is stored at [`<session_id>/blobs/<message_sha256>`](#trace-blobs) |

| `caller` | The request carried |
|---|---|
| `"operator"` | The session's [operator token](cli.md#mur-token) |
| `"member"` | A [formation token](roster.md#formation-token) |
| `"credential"` | The token of a credential declared under [`network.authentication.credentials`](manifest.md#field-network-authentication) |
| `"public"` | Anything, or nothing: the door declares no `network.authentication` |

No field carries a token, and the message text itself is never written to `trace.jsonl`.

**`a2a_send`** — written when a script capsule calls `murmur:message/send` and the peer answers

| Field | Type | Notes |
|---|---|---|
| `peer_url` | string | Target capsule URL |
| `message_id` | string | `message-id` from the outgoing Message |
| `task_id` | string | Task ID returned by the peer |
| `context_id` | string | Context ID returned by the peer |
| `traceparent` | string \| null | W3C `traceparent` injected on the outgoing request |
| `trust` | string | `"trusted"` \| `"untrusted"` — the class the sending runtime stamped on `x-murmur-task-trust`, which is the class the sending capsule's own task ran under. The receiving capsule records the same value as `task_start.trust` |

**`artifact_pulled`** — written for each successful pull, by [`manage.pull()`](wit-interfaces.md#murmurartifact-managermanage) or by the [`pull-artifact`](runtime-provided-tools.md#pull-artifact) tool. A refused or failed pull writes nothing

| Field | Type | Notes |
|---|---|---|
| `name` | string | The full name of the artifact pulled, `<scope>/<name>` |
| `version` | string | The version pulled |
| `runtime` | string | `"skill"` \| `"tool"` |
| `origin` | string | `"runtime"` \| `"operator"` — the lock entry's origin after the pull. `"operator"` when the operator had already pinned the same version, which a pull leaves the operator's |
| `session` | string \| null | The session the lock entry names as the puller — this session, unless an earlier pull of the same pin recorded another. `null` when `origin` is `"operator"`. Always written |
| `trust` | string | `"trusted"` \| `"untrusted"`, derived from `origin` |
| `fetched_from` | string | Where the payload came from: `"project store"`, `"global store"` or `"github:<owner>/<repo>"` |
| `owner_id` | u64 | GitHub's numeric id of the scope's owner, pinned in `murmur.lock` beside the entry. Absent when neither the source nor the stored payload records one |

A script capsule writes each one as its `manage.pull()` call returns. An agent capsule writes each
one after the `pull-artifact` call that made it.

**`task_start`**{ #task-start-record } — written at the start of each task, before the agent loop runs

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task's id on the capsule's door, generated by the runtime. `GetTask`, `ListTasks` and the task's stream carry the same id |
| `context_id` | string | Context UUID for this task |
| `source` | string | Which door the task came through: `"a2a"` for a task from a peer, `"task_md"` for the launch's own task — `mur run --task`, or a `task.md` or `input.txt` in the workdir — `"detached_shell"` for a completion the runtime enqueued for itself when a [demoted shell command](manifest.md#lifecycle-shell-grace-secs) finished, `"detached_lost"` for the report a resume enqueues about demoted commands the session it resumes never accounted for, `"detached_delegation"` for the outcome of a [`dispatch-task`](roost-api.md#dispatch-task) delegation |
| `origin` | string | `"user"` \| `"peer"` \| `"schedule"` \| `"event"` \| `"completion"` \| `"system"` — why the capsule woke. `"task_md"` tasks are `"user"`; an A2A task is whatever the peer door derived from the request headers. See [Task origin and trust class](../concepts/access-control.md#task-origin-and-trust-class) |
| `trust` | string | `"trusted"` \| `"untrusted"` — derived from `origin` and, for `"peer"` and `"completion"`, from the sending capsule's own class. Never taken from a value a capsule component supplied |
| `lane` | string | `"user"` \| `"peer"` \| `"bg"` — the queue lane the task waited in, derived from `origin`. See [Queue lanes](../concepts/session-loop.md#queue-lanes) for the mapping |
| `message_parts_bytes` | u64 | Byte length of the task message text: for an A2A task, the text the agent reads, with each data part fenced and the referenced-tasks block appended — see [Parts](agent-card.md#parts) |
| `part_kinds` | array of strings | `"text"` \| `"data"` \| `"raw"` for each part of the A2A message the task arrived as, in order. `"raw"` is an image part. Absent on a task that did not arrive over the door |
| `reference_task_ids` | array of strings | The message's [`referenceTaskIds`](agent-card.md#reference-task-ids), each once, in first-occurrence order. Absent when it referenced none |
| `attachments` | array of objects | The images the message's `raw` parts carried, each `{"path", "media_type", "bytes", "sha256"}` with `path` as `message.parts[<i>]`. Never holds image bytes. Absent when it carried none |

Resets all per-task counters. Follows `a2a_task_received` for A2A tasks. Only an `"a2a"` task has an
`a2a_task_received` line: the others are enqueued on the door by the runtime itself. A `"task_md"`
task is a task on the door from the moment the door is announced, listed by `ListTasks` and
cancellable by `CancelTask`, and its `task_start` is its first record. A `"detached_shell"` task
follows the `shell_completed` line that enqueued it. A `"detached_lost"` task
names every lost work id in one message, and joins to the `shell_lost` lines in the resumed-from
session's trace through `reconciled_task_id`. A `"detached_delegation"` task follows the terminal
`delegation` line whose `outcome_task_id` names it. Any other delegated sub-capsule's outcome starts
no task: it is delivered into the task that made the delegation, which writes the terminal
`delegation` line before its own `task_end`.

**`task_end`**{ #task-end } — written after the agent loop returns and any hook-requested reopens are resolved,
for every task, on every exit path

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | Matches the corresponding `task_start` |
| `exit_status` | string | `"ok"` if the last attempt succeeded; `"failed"` if it did not; `"max_turns_reached"` if it spent the `inference.max_turns` budget without finishing; `"spend_ceiling_reached"` if a [spend ceiling](manifest.md#inference-max-session-tokens) refused its next driver call — an agent turn, or a compaction hook's `run-inference` call before the hook returned an error; `"reopen_budget_exhausted"` if an `on-task-end` hook still wanted to reopen the task after `lifecycle.max_task_reopens` (or the `inference.max_turns` ceiling) was reached; `"canceled"` if a person stopped the task with [`CancelTask`](../how-to/capsules-a2a-messaging.md#cancelling-a-running-task), or a formation's end or the spawner's exit cancelled it; `"deadline_reached"`, the word `session_end` uses, if the session [deadline](cli.md#mur-run-deadline) ended the task — cancelled it, or stopped it while it was kept working or its done check ran; `"no_answer"` if the model ended it with [`end-without-answer`](runtime-provided-tools.md#end-without-answer). The task's A2A state is separate: a deadline-cancelled task reads `canceled`, and one that held an answer when the deadline stopped it reads `completed` with that answer |
| `duration_ms` | u64 | Wall-clock time from `task_start` to `task_end`, across every attempt |
| `turns` | u32 | Cumulative inference turns for this task across every attempt (reset at `task_start`) |
| `input_tokens` | u64 | Input tokens for this task only |
| `output_tokens` | u64 | Output tokens for this task only |
| `tool_calls` | u32 | Tool calls for this task only |
| `shell_calls` | u32 | Shell calls for this task only |
| `reopen_count` | u32 | Times an `on-task-end` hook reopened this task before it ended. `0` for a task that ran once (the common case). A reader that finds no `reopen_count` field should default it to `0` |
| `capped_turns` | u32 | The task's agent-loop turns that stopped at the [output cap](manifest.md#inference-max-tokens-reached), its `inference` lines with `stop_reason` `"max_tokens"`. Always present; `0` when none did. A reader that finds no `capped_turns` field should default it to `0` |
| `running_commands` | array of string | The `work_id`s of the shell commands moved to the background and still running when the task ended, oldest first — the same commands the task's A2A result names in [`metadata.murmur.runningCommands`](agent-card.md#no-answer-metadata). Absent when there were none |
| `keep_working` | object | Present only when the capsule sets [`lifecycle.keep_working`](manifest.md#lifecycle-keep-working): `used` (u32), the continuations sent across reopens; `limit` (u32), `lifecycle.keep_working.limit`; `stopped_by` (string \| null), what stopped the task being kept working — `"limit"`, `"max_turns"`, `"spend_ceiling"`, `"deadline"` or `"no_session"` (see [Keeping a task working](../concepts/session-loop.md#keep-working)) — and `null` when it ended any other way. A task stopped by `"deadline"` has `exit_status` `"deadline_reached"`; every other stop has `"ok"` |
| `done_check` | object | Present only when the capsule sets [`lifecycle.done_check`](manifest.md#lifecycle-done-check): `runs` (u32), the check's runs across reopens; `reopens` (u32), the reopens failing runs caused; `limit` (u32), `lifecycle.done_check.limit`; `met` (bool \| null), whether the last run passed — `null` when the check never ran, `false` after a run a cancel or the deadline stopped; `stopped_by` (string \| null), what ended the task with the check unmet — `"limit"`, `"max_turns"`, `"spend_ceiling"` or `"deadline"` (see [Done check](../concepts/session-loop.md#done-check)) — and `null` otherwise. A task stopped by `"deadline"` has `exit_status` `"deadline_reached"`; every other stop, the limit included, has `"ok"` |
| `max_turns_stop` | object | Present when [`inference.max_turns`](manifest.md#inference-max-turns-one), not the model, ended the task on `transport: http`: its last allowed turn stopped with `"max_tokens"` or `"tool_call"`, either of which would otherwise have started another turn. `max_turns` (u32), the task's `inference.max_turns`; `turn` (u32), that turn's `inference` line's `turn`; `stop_reason` (string), that line's `stop_reason`. `exit_status` is always `"ok"` for `"max_tokens"` and `"max_turns_reached"` for `"tool_call"`. Absent when the model ended the task (`"end_turn"`); when a failure, cancel, spend ceiling, deadline or refused reopen ended it, even after its last allowed turn (the `output_cap` bound included); and on `transport: process` |

**`task_canceled`**{ #task-canceled } — written where the agent loop stopped because a person
called [`CancelTask`](../how-to/capsules-a2a-messaging.md#cancelling-a-running-task)

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task that was stopped |
| `turn` | u32 | The turn that was in flight, 0-based. Absent for a task cancelled before it ran |
| `phase` | string | `"queued"` \| `"turn"` \| `"inference"` \| `"input"` \| `"delegation"` \| `"member_call"` \| `"harness"` \| `"plan"` \| `"background_wait"` \| `"shell"` — which wait the cancel interrupted. `"delegation"` is a wait on a `delegate-task` delegation: its child coming up, or a finished attempt waiting for its outcome. `"member_call"` is a wait on a [`call-member`](runtime-provided-tools.md#call-member) call: reaching the member's door, or waiting for its answer. `"harness"` is a [`transport: process`](manifest.md#transport-process) run, where the harness itself is interrupted. `"plan"` is a `submit-plan` call running its steps, which stops the plan and ends any `capsule` step's sub-capsule — see [When the task is cancelled](plans.md#when-the-task-is-cancelled). `"background_wait"` is a [`background-command`](runtime-provided-tools.md#background-command) `wait`, which ends while the command keeps running. `"shell"` is a foreground shell command, which is moved to the background at once and keeps its own lifecycle: a `shell_detached` record names it, and the session's end kills it if it is still running |
| `detached_work_ids` | array of string | Demoted shell commands still running when the loop stopped |
| `delegation_ids` | array of string | Delegations in flight when the loop stopped, named before the task ended them |

Appears at most once per task, before that task's terminal `task_end`. A task cancelled at
`"queued"` never started, so it has no `task_start` and no `task_end` — this is its only record.
A command named in `detached_work_ids` keeps the lifecycle it already had. A delegation named in
`delegation_ids` is then ended by the cancelled task, which closes it with a `delegation` line
(`outcome: terminated`, `reason: the delegating task was cancelled`) before its `task_end`. The
arrays are a snapshot taken where the loop stopped, so they may differ from the `residue` artifact
the `CancelTask` response carried, which was taken when that response was sent.

**`task_rejected`**{ #task-rejected } — written once per task the session refused because it
stopped taking work while the task was still queued, as described under
[Tasks queued when the session ends](manifest.md#queued-tasks-at-session-end)

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The refused task |
| `context_id` | string | The task's context id |
| `source` | string | Where the task came from: `"a2a"` \| `"detached_shell"` \| `"detached_lost"` \| `"detached_delegation"`, as on `task_start` |
| `cause` | string | Why the session stopped taking work, from the table below |
| `reason` | string | The text of the `status.message` of the task's terminal `TASK_STATE_REJECTED` [status](streaming-protocol.md#one-final-status) |

| `cause` | Written when |
|---|---|
| `session_ended` | The session ended on its own: its task finished under `after_task: exit` or `task_acceptance: single`, its launch task failed, or the [idle timeout](manifest.md#idle-timeout) fired |
| `session_stopped` | [`mur stop`](cli.md#mur-stop) or `SIGTERM` ended the session |

Written when the session stops taking work, before `session_end` and whatever
[`trace.capture`](manifest.md#field-trace) is. A refused task never started, so it has no
`task_start` and no `task_end`, and never a `task_failed` — this is its only record. A task
cancelled while still queued keeps its [`task_canceled`](#task-canceled) line and has no
`task_rejected`.

**`formation_ended`**{ #formation-ended } — written once by a formation member whose
[lifeline](roster.md#launch-stop) closed: its formation ended, and the session is winding down
because of it

| Field | Type | Notes |
|---|---|---|
| `formation_id` | string | The formation that ended, as `session_start.formation_id` names it |

Written at the moment the member sees its lifeline close, before every `task_canceled`, `task_end`,
`task_rejected` and `session_end` its wind-down writes. A member already ending because of
`SIGTERM` or [`mur stop`](cli.md#mur-stop) when its lifeline closes writes none, and neither does a
session in no formation.

```json
{"event_type":"formation_ended","event_id":"evt_0192a5b3c4d97c1e9a3b5d0c4e8f2a61","parent_id":"evt_0192a5b3c4a17b2c8d4e6f0a1b3c5d7e","session_id":"ses_0192a5b3c4a07e6f8a9b0c1d2e3f4a5b","timestamp":1767225600123,"formation_id":"frm_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b"}
```

**`spawner_ended`**{ #spawner-ended } — written once by a delegated child whose
[spawner lifeline](roost-api.md#spawner-lifeline) closed: the process that delegated to it ended,
and the session is winding down because of it

| Field | Type | Notes |
|---|---|---|
| `spawned_by` | string | The `ses_` id of the session that spawned this one, as `session_start.spawned_by` names it. Absent, not null, when the session was launched with no `MURMUR_SPAWNER` |
| `delegation_id` | string | The `dlg_` id of the delegation this session was launched for, as `session_start.delegation_id` names it. Absent under the same condition |

Written at the moment the child sees its lifeline close, before every `task_canceled`, `task_end`,
`task_rejected`, `shell_abandoned` and `session_end` its wind-down writes. A child already ending
because of `SIGTERM` or [`mur stop`](cli.md#mur-stop) writes none.

```json
{"event_type":"spawner_ended","event_id":"evt_01a1058d3a9070319d2783f65aa594f3","parent_id":"evt_01a1058d39ef70d18c55d007dae98732","session_id":"ses_01a1058d39de73f18822af4c5494398f","timestamp":1791094504080,"spawned_by":"ses_01a1058d39217722b5e52c896926dbf4","delegation_id":"dlg_01a1058d39a07992a594e3ff0888c45a"}
```

**`deadline_reached`**{ #deadline-reached } — written once when the session reaches its
[deadline](cli.md#mur-run-deadline), and is winding down because of it

| Field | Type | Notes |
|---|---|---|
| `deadline_at` | string | When the deadline fell, RFC 3339 UTC, as `session_start.deadline.at` names it |
| `deadline_secs` | u64 | `session_start.deadline.secs` |
| `source` | string | `"own"` or `"inherited"`, as `session_start.deadline.source` names it |

Written before every `task_canceled`, `task_end`, `task_rejected`, `shell_abandoned` and
`session_end` the wind-down writes. A `SIGTERM`, `mur stop` or lifeline EOF that arrives once the
deadline has passed is recorded as the deadline: a formation member whose lifeline closes because
another member ended at the shared deadline writes `deadline_reached`, not `formation_ended`. A
session already ending because of one of them before the deadline writes none.

```json
{"event_type":"deadline_reached","event_id":"evt_01a159926fbf70138104548d543e102b","parent_id":"evt_01a159926fa973e0999c70200a61aec4","session_id":"ses_01a159926f337512afbba4069bfd85ce","timestamp":1792504131519,"deadline_at":"2026-10-20T13:48:18Z","deadline_secs":25,"source":"own"}
```

**`session_status`**{ #session-status } — written once per
[`session-status`](runtime-provided-tools.md#session-status) call, at the call, on both transports

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task that made the call. Absent outside a task |
| `status` | object | The object the call returned, field for field — see [`session-status`](runtime-provided-tools.md#session-status). Its `quota` is present only on a `process` session whose harness has reported a window |

**`background_command`**{ #background-command } — written once per answered
[`background-command`](runtime-provided-tools.md#background-command) call, at the call, on both
transports. A refused call writes none

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task that made the call. Absent outside a task |
| `work_id` | string | The `shell_detached` line's `work_id`, or the `code_mode_detach` line's |
| `operation` | string | `"status"` \| `"wait"` \| `"output"` \| `"stop"` |
| `state` | string | `"running"` \| `"exited"` \| `"stopped"` for a shell command, `"running"` \| `"finished"` \| `"stopped"` for a code mode call, as the call returned it |
| `exit_code` | i32 | As on `shell_completed`. Present for a shell command's `"exited"` and `"stopped"`. An `"output"` call does not count as reading the exit and writes no `shell_completed` |
| `waited_ms` | u64 | How long a `wait` waited. Present on `"wait"` only |
| `output_bytes` | u64 | Bytes of output in the command's log, as the call returned it; for `"output"`, the log's whole length. For a code mode call, the bytes of the call's own result text once it has finished, and `0` before |
| `artifact` | string | The code mode artifact's full name. Present for a code mode work id only |

```json
{"event_type":"background_command","event_id":"evt_01a15992…","parent_id":"evt_01a15991…","session_id":"ses_01a15991…","timestamp":1792504131519,"task_id":"tsk_01a15991…","work_id":"wrk_0199a3f1c2d47e8ab5c6d7e8f9a0b1c2","operation":"wait","state":"exited","exit_code":1,"waited_ms":312004,"output_bytes":48213}
```

**Code mode records**{ #code-mode-records } — written only by a capsule that declares
[`code_mode`](manifest.md#code-mode), each hung off the session node with `task_id`, the task of
the call concerned, absent outside a task. A capsule without the block writes none.

**`code_mode_instance_start`**{ #code-mode-instance-start } — written by the call that starts a
code mode instance, before that call's `tool_call` line

| Field | Type | Notes |
|---|---|---|
| `artifact` | string | The artifact's full `<scope>/<name>`, as `code_mode.repl` names it |
| `tool` | string | The tool name the model calls it by |
| `instance` | u64 | `1` for the session's first instance, `2` for the one started after it ended, and so on |

**`code_mode_instance_end`**{ #code-mode-instance-end } — written once per instance, when it ends;
for `session_end`, before the `session_end` line

| Field | Type | Notes |
|---|---|---|
| `artifact` | string | As on `code_mode_instance_start` |
| `tool` | string | As on `code_mode_instance_start` |
| `instance` | u64 | As on `code_mode_instance_start` |
| `reason` | string | `"session_end"` \| `"stopped"` (a `background-command stop`) \| `"trap"` (the tool crashed) \| `"deadline"` (past `capabilities.limits.deadline_seconds`) \| `"resource_limit"` (past a `capabilities.limits` cap) \| `"canceled"` (a call canceled before it moved to the background) \| `"worker_lost"` |
| `calls` | u64 | The calls this instance answered with a result |
| `message` | string | The failure text the call returned. Present for `"trap"`, `"deadline"` and `"resource_limit"` |

**`code_mode_detach`**{ #code-mode-detach } — written when a call to the code mode tool moves to
the background

| Field | Type | Notes |
|---|---|---|
| `artifact` | string | As on `code_mode_instance_start` |
| `tool` | string | As on `code_mode_instance_start` |
| `instance` | u64 | The instance the call runs in |
| `work_id` | string | The work id the call returned |
| `after_ms` | u64 | How long the call had run when it moved |

```json
{"event_type":"code_mode_detach","event_id":"evt_01a1c0d2…","parent_id":"evt_01a1c0c1…","session_id":"ses_01a1c0c1…","timestamp":1793820031004,"task_id":"tsk_01a1c0c1…","artifact":"ana/js-repl","tool":"js-repl","instance":1,"work_id":"wrk_0199a3f1c2d47e8ab5c6d7e8f9a0b1c2","after_ms":30002}
```

**`process_start`**{ #process-start } — written when a program a WASM tool runs through
[`murmur:process`](wit-interfaces.md#process) has started: one per `run`, one per `start` that
started a process

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task whose tool call started it. Absent outside a task |
| `tool` | string | The tool that started it |
| `process_id` | string | The session process's handle, or a `prc_` id minted for one `run` |
| `kind` | string | `"run"` \| `"session"` |
| `name` | string or null | The session process's name; null for a `run` |
| `binary` | string | The program, resolved against the host `PATH` |
| `argv` | array of strings | The arguments, without the program |
| `pid` | i32 | The process's pid, which also names its process group |

```json
{"event_type":"process_start","event_id":"evt_01a1b0c2…","parent_id":"evt_01a1b0c1…","session_id":"ses_01a1b0c1…","timestamp":1793820000000,"task_id":"tsk_01a1b0c1…","tool":"process-probe","process_id":"prc_019a5a7c3e1f7d2c9b8a6f5e4d3c2b1a","kind":"session","name":"web","binary":"/usr/bin/python3","argv":["-m","http.server","--bind","127.0.0.1","8765"],"pid":412233}
```

**`process_exit`**{ #process-exit } — written once for every `process_start`, when the process
exits: for a session process when it happens, not at the tool's next call

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | As on `process_start` |
| `tool` | string | As on `process_start` |
| `process_id` | string | As on `process_start` |
| `kind` | string | As on `process_start` |
| `name` | string or null | As on `process_start` |
| `binary` | string | As on `process_start` |
| `exit_code` | i32 | The exit code; a death by signal `n` is `128 + n` |
| `reason` | string | `"exited"` \| `"stopped"` (a `stop` call) \| `"timed_out"` (a `run` past its time limit) \| `"session_end"` (killed as the session ended, written before `session_end`) |
| `duration_ms` | u64 | From the start to the exit |

```json
{"event_type":"process_exit","event_id":"evt_01a1b0d9…","parent_id":"evt_01a1b0c1…","session_id":"ses_01a1b0c1…","timestamp":1793820004200,"task_id":"tsk_01a1b0c1…","tool":"process-probe","process_id":"prc_019a5a7c3e1f7d2c9b8a6f5e4d3c2b1a","kind":"session","name":"web","binary":"/usr/bin/python3","exit_code":137,"reason":"session_end","duration_ms":4200}
```

**`process_refused`**{ #process-refused } — written when a rule refuses a `run`, a `start` or a
`connect`; nothing ran. The rules are listed under
[`murmur:process/process`](wit-interfaces.md#process). A refusal at the decision point also writes
the `call_denied` or `protected_path_denied` line it always writes

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | As on `process_start` |
| `tool` | string | The tool whose call was refused |
| `kind` | string | `"run"` \| `"session"` \| `"connect"` |
| `name` | string or null | The session process named; null for a `run` |
| `binary` | string | The program, resolved. Absent for `"connect"` |
| `port` | u16 | The port asked for. Present for `"connect"` only |
| `rule` | string | The rule that refused |
| `reason` | string | What the rule found |

```json
{"event_type":"process_refused","event_id":"evt_01a1b0c5…","parent_id":"evt_01a1b0c1…","session_id":"ses_01a1b0c1…","timestamp":1793820001000,"task_id":"tsk_01a1b0c1…","tool":"process-probe","kind":"connect","name":"web","port":443,"rule":"connect","reason":"no process in the group of 'web' listens on port 443 at a loopback or wildcard address"}
```

**`deadline_notice`**{ #deadline-notice } — written once, when a tool result carries the
[deadline notice](runtime-provided-tools.md#deadline-notice)

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task whose tool result carried it. Absent outside a task |
| `tool_name` | string | The tool whose result carried it |
| `deadline_at` | string | When the runtime ends the session, RFC 3339 UTC |
| `left_secs` | u64 | Whole seconds left when the result was handed back: the number the notice line states |
| `notice_secs` | u64 | The margin it was due under |

**`member_call_busy`**{ #member-call-busy } — written once per offer of a
[`call-member`](runtime-provided-tools.md#call-member) call's task that the member's door turned
away busy: it answered a task in `TASK_STATE_REJECTED` with the status message
`task rejected: capsule is busy`. The first is written as the tool call returns, each later one as
the runtime offers the task again — see [A busy member](runtime-provided-tools.md#call-member-busy)

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The calling task |
| `call_id` | string | `mcl_` and 32 hex digits, as the tool result names it |
| `member` | string | The called member's roster name |
| `offer` | u32 | Which offer of the call this was, from 1 |
| `waited_ms` | u64 | From the tool call to this refusal |
| `message` | string | The door's status message: always `task rejected: capsule is busy` |

A call's lines are written in order: its `member_call_busy` lines, then `member_call_start` if the
member took the task, then its `member_call`.

```json
{"event_type":"member_call_busy","event_id":"evt_01a106502a33702a9a3b5d0c4e8f2a61","parent_id":"evt_01a10650283b7a82bd5a5b81e6aa7554","session_id":"ses_01a10650282f7610a69952ba1dee5781","timestamp":1791107280431,"task_id":"tsk_01a10650283e7881b7a192a438359df9","call_id":"mcl_01a106502a3f7d4189618000400406c5","member":"reviewer","offer":2,"waited_ms":1187,"message":"task rejected: capsule is busy"}
```

**`member_call_start`**{ #member-call-start } — written once per
[`call-member`](runtime-provided-tools.md#call-member) call whose member holds the task: as the
tool call returns, or, for a member that was busy, when it takes the task on a later offer

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The calling task |
| `call_id` | string | `mcl_` and 32 hex digits, as the tool result names it |
| `member` | string | The called member's roster name |
| `member_task_id` | string | The id of the task the member's door holds: the `task_id` on the member's own `a2a_task_received` |

```json
{"event_type":"member_call_start","event_id":"evt_01a106502a41776088ec506b49b10a1c","parent_id":"evt_01a10650283b7a82bd5a5b81e6aa7554","session_id":"ses_01a10650282f7610a69952ba1dee5781","timestamp":1791107279425,"task_id":"tsk_01a10650283e7881b7a192a438359df9","call_id":"mcl_01a106502a3f7d4189618000400406c5","member":"worker","member_task_id":"tsk_01a106502a41745381369d93d349d695"}
```

**`member_call`**{ #member-call } — written once per `call-member` call, when it is accounted for:
delivered to the calling task, or left behind when that task ended

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The calling task |
| `call_id` | string | As on `member_call_start` |
| `member` | string | The called member's roster name |
| `member_task_id` | string | As on `member_call_start`. Absent for a call the member never held |
| `status` | string | `completed`, `failed`, `canceled`, `rejected`, `timed_out`, `unreachable`, `abandoned` or `no_answer` — see below |
| `duration_ms` | u64 | From the tool call to this outcome |
| `output` | string | The member's answer for `completed`, its task's status message for `failed`, `canceled` and `rejected`, or why the call ended otherwise. At most 64 KiB and a cut marker |
| `truncated` | bool | Whether `output` was cut |
| `delivered` | bool | Whether the calling task received `output`: as the tool result for a call that ended within its tool call, as a continuation for any other. `false` for every `abandoned` call, and for an answer that arrived when the task did not wait for it — see [How the answer arrives](runtime-provided-tools.md#call-member-answer) |
| `no_answer_below` | array of `{"member", "status"}` | The members further down the member reported as giving it no answer, from its [`GetTask` metadata](agent-card.md#no-answer-metadata). Only on a `completed` or `no_answer` call; absent when empty |

| `status` | Meaning |
|---|---|
| `completed`, `failed`, `canceled`, `rejected` | The member's task ended in that state, which its door reports as `TASK_STATE_COMPLETED`, `TASK_STATE_FAILED`, `TASK_STATE_CANCELED` or `TASK_STATE_REJECTED` — see [Task states](agent-card.md#task-states) |
| `rejected`, with no `member_task_id` | The member never held the task: it stayed busy for the whole [`lifecycle.delegation_deadline_secs`](manifest.md#lifecycle-delegation-deadline-secs), or its door refused the task because its session was closing |
| `failed`, with no `member_task_id` | Every other call that never started: the caller's `capabilities.network.allow` does not reach the member's door, the door's address never arrived, the door answered an error, or it could not be reached |
| `timed_out` | The member had not answered within [`lifecycle.delegation_deadline_secs`](manifest.md#lifecycle-delegation-deadline-secs); its task was not cancelled |
| `unreachable` | The member's door stopped answering |
| `no_answer` | The member ended its task with [`end-without-answer`](runtime-provided-tools.md#end-without-answer): it is `failed`, and `output` is its reason |
| `abandoned` | The calling task ended before the answer arrived. There is no `member_task_id` when the task ended while a busy member was still being offered the task, or was cancelled while the member's door was being reached. Always `delivered: false` |

No member call line carries the member's door address or a token.

```json
{"event_type":"member_call","event_id":"evt_01a106502c377c72bcc0f222268e783d","parent_id":"evt_01a10650283b7a82bd5a5b81e6aa7554","session_id":"ses_01a10650282f7610a69952ba1dee5781","timestamp":1791107279927,"task_id":"tsk_01a10650283e7881b7a192a438359df9","call_id":"mcl_01a106502a3f7d4189618000400406c5","member":"worker","member_task_id":"tsk_01a106502a41745381369d93d349d695","status":"completed","duration_ms":504,"output":"WORKER-0123456789abcdef0123456789abcdef","truncated":false,"delivered":true}
```

A call to a member that ended without an answer because its own call timed out:

```json
{"event_type":"member_call","event_id":"evt_01a106502c377c72bcc0f222268e783e","parent_id":"evt_01a10650283b7a82bd5a5b81e6aa7554","session_id":"ses_01a10650282f7610a69952ba1dee5781","timestamp":1791107282511,"task_id":"tsk_01a10650283e7881b7a192a438359df9","call_id":"mcl_01a106502a3f7d4189618000400406c6","member":"p","member_task_id":"tsk_01a106502a41745381369d93d349d696","status":"no_answer","duration_ms":3088,"output":"q gave no answer","truncated":false,"delivered":true,"no_answer_below":[{"member":"q","status":"timed_out"}]}
```

**`member_request`**{ #member-request } — written once per request a member's runtime routed to
a callee's virtual address (`http://<member>.formation.invalid`), refused requests included. The
sender is a WASM tool, a hook, a `transport: http` driver, or a script capsule through its own HTTP
requests or [`murmur:message/send`](wit-interfaces.md#message-send). Written after the request
is accounted for and before `session_end`. A session in no formation writes none, and a
[`call-member`](runtime-provided-tools.md#call-member) call writes its own lines instead.

| Field | Type | Notes |
|---|---|---|
| `call_id` | string | `mrq_` and 32 lowercase hex digits, minted by the runtime and sent to the member's door as `x-murmur-member-request-id`. The callee's `a2a_task_received.member_request_id` carries the same value |
| `task_id` | string | The task the request was sent for. Absent for a request sent for no task: a hook's, a hook's `run-inference` driver's, and a script capsule's |
| `member` | string | The roster name the address names. Absent when its host names no single member, such as `formation.invalid` or `a.coder.formation.invalid` |
| `component` | string | The artifact's tool name for a tool or driver, the hook's name, or the capsule's `name` |
| `role` | string | `"tool"` \| `"driver"` \| `"hook"` \| `"capsule"` — as [`call_deadline.role`](#call-deadline) |
| `via` | string | `"wasi_http"` — the component's own HTTP request \| `"message_send"` — a script capsule's `murmur:message/send` |
| `outcome` | string | `"sent"` \| `"refused"` \| `"failed"` — see the table below |
| `reason` | string | Present exactly for `refused` and `failed` — see the table below |
| `http_status` | u16 | The member door's HTTP status. Present when a response arrived |
| `member_task_id` | string | The callee's task: the `task.id` of the `SendMessage` answer. Present when the response carried one |
| `duration_ms` | u64 | From the request leaving the component to the request ending: for `sent`, the end of the response or the moment the component dropped it |

| `outcome` | `reason` | Written when |
|---|---|---|
| `"sent"` | — | The member's door answered. A non-2xx status or a JSON-RPC error is `sent`, with its `http_status` |
| `"refused"` | `"not_a_virtual_address"` | The address is not `http://<name>.formation.invalid`: another scheme, a port, user info, or more or fewer labels |
| `"refused"` | `"not_a_callee"` | The roster does not let this member call the name, whether or not such a member exists |
| `"refused"` | `"address_not_arrived"` | The callee's door address did not arrive within 10 seconds — see [formation peers](roster.md#formation-peers) |
| `"refused"` | `"egress_not_allowed"` | `capabilities.network.allow` does not reach the callee's door |
| `"refused"` | `"unreadable_address"` | The callee's door address is not a URL a request can be sent to |
| `"failed"` | `"connection_failed"` | No response arrived: the connection or the write failed |
| `"failed"` | `"response_interrupted"` | The response could not be read to its end. Keeps `http_status` when the status had arrived |

A refused request opens no connection, and the component sees the same refusal for every reason. No
field carries a door address, a port, a token, a header value or a request or response body.

```json
{"event_type":"member_request","event_id":"evt_01a2c4e0b7d17a40b9f3c2d1e0a9b8c7","parent_id":"evt_01a2c4e0a1f07b1c8d2e3f4a5b6c7d8e","session_id":"ses_01a2c4e0a1e57c3d9e8f7a6b5c4d3e2f","timestamp":1793820004120,"call_id":"mrq_01a2c4e0b7c07d5e8f9a0b1c2d3e4f50","task_id":"tsk_01a2c4e0a2017e6f9a0b1c2d3e4f5a6b","member":"coder","component":"formation-probe","role":"tool","via":"wasi_http","outcome":"sent","http_status":200,"member_task_id":"tsk_01a2c4e0b8a27f708192a3b4c5d6e7f8","duration_ms":38}
```

`mur trace steps` lists each as
`member_request coder  mrq_01a2…  sent  200  38ms  via tool formation-probe`, and a refused one as
`member_request reviewer  mrq_01a2…  refused not_a_callee  0ms  via tool formation-probe`.

**`network_request`**{ #network-request } — written once per HTTP request a component sent on
its own, refused requests included. The component is a WASM tool, a `transport: http` driver
reached as a tool, a hook, or a script capsule's own component. The request went straight to the
host it named, through that artifact's own [credential gateway](manifest.md#artifact-gateway), or
was refused before any connection opened. Written once the request has ended and before
`session_end`; a tool's requests are written before that call's `tool_call` line. A request still
open when its component's call ends is ended with it, so a call stopped at its
[`call_deadline`](#call-deadline) still leaves a line for each request it sent.

Two kinds of request are recorded by their own line and never by this one:

| Request | Recorded by |
|---|---|
| A model call through the inference gateway | [`inference`](#inference) |
| A request to a member's virtual address (`http://<member>.formation.invalid`) | [`member_request`](#member-request) |

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task the request was sent for. Absent for a request sent for no task: a hook's, a hook's `run-inference` driver's, a script capsule's, and the agent capsule's own |
| `component` | string | The artifact's tool name for a tool or driver, the hook's name, or the capsule's `name` |
| `role` | string | `"tool"` \| `"driver"` \| `"hook"` \| `"capsule"` — as [`call_deadline.role`](#call-deadline). A driver reached by name is `"tool"` |
| `route` | string | `"direct"` — to the host the request named \| `"gateway"` — through the artifact's credential gateway |
| `scheme` | string | `"http"` \| `"https"`: the request's, or for `gateway` that of the artifact's `gateway.endpoint` |
| `host` | string | The host, with `:port` when the address names a port: the request's, or for `gateway` that of the artifact's `gateway.endpoint`. Absent only when the request names no host |
| `method` | string | The HTTP method, such as `"GET"` |
| `outcome` | string | `"sent"` \| `"refused"` \| `"failed"` — see the table below |
| `reason` | string | Present exactly for `refused` and `failed` — see the table below |
| `http_status` | u16 | The host's HTTP status. Present when a response arrived |
| `request_bytes` | u64 | Request body bytes the runtime read. Absent for `refused` |
| `response_bytes` | u64 | Response body bytes the component read, which is fewer than the body holds when it stopped reading early. Present when a response arrived |
| `request_sha256` | string | SHA-256 of exactly the `request_bytes` bytes. Present when `request_bytes` is, under [`trace.capture`](manifest.md#field-trace) `meta` and `content`. Under `content` the body is stored at [`blobs/<request_sha256>`](#trace-blobs) |
| `response_sha256` | string | SHA-256 of exactly the `response_bytes` bytes, present on the same terms as `request_sha256` |
| `duration_ms` | u64 | From the request leaving the component to the request ending: for `sent`, the end of the response, the moment the component dropped it, or the end of its call |

| `outcome` | `reason` | Written when |
|---|---|---|
| `"sent"` | — | The host answered, whatever the status. A response the component dropped before its end, or was still reading when its call ended, is `sent` with the bytes read |
| `"refused"` | `"not_allowed"` | No [`capabilities.network.allow`](manifest.md#network-allow-entries) rule reaches the host |
| `"refused"` | `"not_admitted"` | The request is addressed to the inference gateway with no driver call open to send it for. `route` is `gateway` |
| `"failed"` | `"connection_failed"` | No response arrived: the connection or the write failed, or the gateway held no credential to send: a [`control.secrets`](manifest.md#field-control) value not injected, an [OAuth](config.md#oauth-gateway) credential with no usable access token, or an [optional credential](manifest.md#gateway-required) found nowhere |
| `"failed"` | `"response_interrupted"` | The response could not be read to its end. Keeps `http_status` and counts the bytes read |
| `"failed"` | `"interrupted"` | No response arrived before the request was abandoned: the component's call ended — past its [`capabilities.limits.deadline_seconds`](manifest.md#field-capabilities), cancelled, or with its [guest worker](../concepts/guest-workers.md) lost — or the component dropped the request |

A refused request opens no connection. A gateway that resends a request once with a re-read
credential after a `401` writes one line for it. No field carries a path, a query, a header name
or value, a key or a token, or any request or response body text.

```json
{"event_type":"network_request","event_id":"evt_01a2c4e0b7d17a40b9f3c2d1e0a9b8c9","parent_id":"evt_01a2c4e0a1f07b1c8d2e3f4a5b6c7d8e","session_id":"ses_01a2c4e0a1e57c3d9e8f7a6b5c4d3e2f","timestamp":1793820004120,"task_id":"tsk_01a2c4e0a2017e6f9a0b1c2d3e4f5a6b","component":"fetcher","role":"tool","route":"direct","scheme":"https","host":"api.example.com","method":"GET","outcome":"sent","http_status":200,"request_bytes":12,"response_bytes":4100,"request_sha256":"3bdb5a5184dacfb4b6f55949a13a800168b87a30b92ca33f71289af60abfa35b","response_sha256":"1bf9e588060a73e6748479719beb68975d292ff1a0a358e9ac848b0d846e8ed8","duration_ms":38}
```

`mur trace steps` lists each as
`network_request  GET https api.example.com  sent  200  12B→4.1KB  38ms  via tool fetcher`, and a
refused one as
`network_request  GET https blocked.example.com  refused not_allowed  0ms  via capsule probe-capsule`.
Body sizes are bytes below 1000, then KB and MB to one decimal place; `-` stands for a response
that never arrived.

**`task_failed`**{ #task-failed } — written once per task attempt that failed, before that task's
terminal `task_end`

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task in progress. Absent for a failure recorded before any `task_start` |
| `turn` | u32 | The turn that failed, 0-based. Absent when the failure is the task's rather than one turn's: `reopen_budget_exhausted`, `runtime_error`, `workdir_path_refused`, and a `host_call_panic` noticed only once the attempt ended |
| `cause` | string | Why the attempt failed, from the table below |
| `reason` | string | What went wrong, in words: the driver's or provider's error text, the refusal, the runtime error. A `driver_error` or `compaction_hook` reason has every credential value the session holds replaced with `[redacted]`, as `out/result.txt` does. A failed driver call that was [retried](manifest.md#inference-retry), or whose retrying was stopped, ends with ` (<n> attempts; retry stopped: <reason>)`, or the part of it that applies, kept whole within the cap. At most 2,000 bytes; the whole text is in `out/result.txt` in the session's [records directory](workdir.md#records-directory). For a launch that ends `failed`, this is the reason [`E-RUN-040`](diagnostics.md#e-run-040) prints |

| `cause` | Written when |
|---|---|
| `driver_error` | The driver returned an error, or a response whose `stop_reason` is `"error"`: a body it could not parse, a body cut off in transit, an HTTP error, provider error text, a provider request that timed out |
| `credential_rejected` | As `driver_error`, while the provider keeps rejecting the inference credential. The reason is the [`E-RUN-027`](diagnostics.md#e-run-027) message |
| `malformed_response` | The response the driver handed back asked for a tool call and carried none, or its `stop_reason` is missing or one the runtime does not handle |
| `compaction_hook` | A hook bound to `on-compaction` returned an error |
| `output_cap` | Two agent-loop turns in a row stopped at the [output cap](manifest.md#inference-max-tokens-reached) with no text and no tool call. The reason names both turns and the cap |
| `input_timeout` | A `request-input` wait passed [`lifecycle.input_timeout_secs`](manifest.md#lifecycle-input-timeout-secs) with no answer. The attempt makes no further inference call |
| `reopen_budget_exhausted` | An `on-task-end` hook still asked to reopen the task after `lifecycle.max_task_reopens` or `inference.max_turns` was spent. The reason names the limit |
| `runtime_error` | The attempt ended in any other error, for example a [`transport: process`](manifest.md#transport-process) failure (`E-RUN-033`–`E-RUN-036`). The reason is the error's text |
| `host_call_panic` | `mur` panicked while it answered one of the [calls from a guest worker](../concepts/guest-workers.md#a-panic-while-mur-answers-a-call) this task's attempt made, or in work it started to answer one: a model request through the credential gateway, an OAuth token refresh, a tool's HTTP request, a blocking hook's `run-inference`, a session process call. The reason is `a host call panicked while serving <call>: <panic message>`, with every credential value the session holds replaced with `[redacted]`. The panic does not by itself [end the session or another task](../concepts/guest-workers.md#a-panic-while-mur-answers-a-call) |
| `workdir_path_refused` | The runtime met a symbolic link, or the wrong kind of file, inside the workdir, and refused the write, read, create or removal. Preceded by one [`workdir_path_refused`](#workdir-path-refused) line per refusal. The reason is every refusal's text, joined with `; ` |

Written whatever [`trace.capture`](manifest.md#field-trace) is. A task that ended `ok`,
`max_turns_reached`, `spend_ceiling_reached` or `canceled` has no `task_failed` line: its
`task_end` status, a [`spend_ceiling_reached`](#spend-ceiling-reached) line or a
[`task_canceled`](#task-canceled) line already says what happened.

**`workdir_path_refused`**{ #workdir-path-refused } — written once for each path the runtime refused
to write, append to, read, create or remove because it met a symbolic link or the wrong kind of
file inside the work folder, the records directory or the runtime directory. See
[Links inside the work folder](workdir.md#links-inside-the-workdir).

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task in progress. Absent outside a task |
| `path` | string | The path the runtime meant to touch, relative to the work folder; beneath the [runtime directory](workdir.md#runtime-directory) or the [records directory](workdir.md#records-directory), its absolute path |
| `operation` | string | `write`, `append`, `read`, `create_dir` or `remove` |
| `refused_at` | string | The part of `path` found to be a link or the wrong kind of file, named the way `path` is |
| `reason` | string | `symlink`, `hard_link`, `not_a_regular_file` or `invalid_component` |

Written whatever [`trace.capture`](manifest.md#field-trace) is, before the
[`task_failed`](#task-failed) with cause `workdir_path_refused` that ends the task:

```json
{"event_type":"workdir_path_refused","event_id":"evt_01a142aa41ec77c0b1e8188aaae1057d","parent_id":"evt_01a142aa41eb7b80afc03940d4eb02ad","session_id":"ses_01a142aa414e7080a922ff3d88fd476e","timestamp":1792119816684,"task_id":"tsk_01a142aa41eb7b80afc0392fe989e57f","path":"task.md","operation":"read","refused_at":"task.md","reason":"symlink"}
```

**`task_reopened`** — written once per reopen, between two agent-loop attempts of the same task,
when a blocking `on-task-end` hook (`commit_policy: reopen-task`) returns `reopen-task(reason)` and
the reopen is granted

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task being reopened |
| `hook_name` | string | Manifest name of the hook that requested the reopen |
| `reason` | string | Feedback text the hook returned; the next attempt receives it as one new user message |
| `reopen_number` | u32 | 1-based ordinal of this reopen within the task (first reopen = `1`) |
| `attempt_context` | string | `continued` — the next attempt continues the task's conversation with the feedback appended; `restarted` — the previous attempt left nothing to continue, so the next one starts from the rewritten `task.md` |
| `turns_remaining` | u32 \| null | Turns the next attempt is handed: `inference.max_turns` less every turn the task's attempts have spent. `null` when `inference.max_turns` sets no cap |

Appears zero or more times per task, always before the task's terminal `task_end`. See [Task
reopening](../concepts/session-loop.md#task-reopening-commit_policy-reopen-task) for the full
mechanism.

**`task_continued`**{ #task-continued } — written once per continuation with handed-off work's
outcomes: the task's attempt ended with a turn left, the task waited until no
[`call-member`](runtime-provided-tools.md#call-member-answer) call and no
[`delegate-task`](roost-api.md#how-the-outcome-arrives) delegation was outstanding, and the next
attempt receives every answer and outcome in one message

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task that continues |
| `continuation_number` | u32 | 1-based ordinal of this continuation within the task, counted across reopens |
| `member_calls` | string[] | The `mcl_` id of every call whose outcome this continuation delivers, in arrival order. `[]` when it delivers none |
| `delegations` | string[] | The `dlg_` id of every delegation whose outcome this continuation delivers — arrived, or ended by the backstop — in id order. `[]` when it delivers none |
| `waited_ms` | u64 | How long the task waited, from its attempt's end until nothing was outstanding |
| `turns_remaining` | u32 \| null | Turns the continued attempt is handed: `inference.max_turns` less every turn the task's attempts have spent. `null` when `inference.max_turns` sets no cap |

```json
{"event_type":"task_continued","event_id":"evt_0193…","parent_id":"evt_0192…","session_id":"ses_0192…","timestamp":1791273600000,"task_id":"tsk_0192…","continuation_number":1,"member_calls":["mcl_01a1…","mcl_01a2…","mcl_01a3…"],"delegations":[],"waited_ms":12210,"turns_remaining":8}
```

Written after the round's `member_call` and `delegation` lines and before the continued attempt's
first `inference`. Not written when the task is cancelled while it waits, when the attempt ended any
other way, or when no turn is left. `mur trace show` counts these lines under **Turns** as
`continued:  <N>  (<A> member answer(s), <D> delegation outcome(s))`.

**`keep_working`**{ #keep-working } — written once per continuation
[`lifecycle.keep_working`](manifest.md#lifecycle-keep-working) sends: the task's attempt ended at a
turn end, and the next attempt receives the operator's message

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task kept working |
| `number` | u32 | 1-based ordinal of this continuation within the task, counted across reopens |
| `limit` | u32 | `lifecycle.keep_working.limit` |
| `turns_remaining` | u32 \| null | Turns the continued attempt is handed: `inference.max_turns` less every turn the task's attempts have spent. `null` when `inference.max_turns` sets no cap |
| `message_bytes` | u64 | Byte length of the message sent |

```json
{"event_type":"keep_working","event_id":"evt_0193…","parent_id":"evt_0192…","session_id":"ses_0192…","timestamp":1791273600000,"task_id":"tsk_0192…","number":1,"limit":20,"turns_remaining":null,"message_bytes":66}
```

Written after the `inference` of the turn end it answers and before the continued attempt's first
`inference`. `mur trace show` lists each under **Turns** as
`keep working: <number> of <limit>  turns remaining <n>  message <bytes> bytes`, followed by one
`kept working: <used> of <limit> (stopped by <stop>)` line per task from `task_end.keep_working`.

**`done_check`**{ #done-check } — written once per run of
[`lifecycle.done_check`](manifest.md#lifecycle-done-check)'s command, at a stop of the task's agent

| Field | Type | Notes |
|---|---|---|
| `task_id` | string | The task checked |
| `number` | u32 | 1-based ordinal of this run within the task, counted across reopens |
| `command` | string | `lifecycle.done_check.command` as declared |
| `outcome` | string | `"passed"` (exit `0`), `"failed"` (any other exit, a resource-limit kill included), `"timed_out"` (killed at `timeout_secs`), `"stopped"` (killed by a cancel or the session deadline) or `"not_started"` |
| `exit_code` | i32 \| null | `null` for `timed_out`, `stopped` and `not_started` |
| `duration_ms` | u64 | How long the run took |
| `stdout_bytes` | u64 | Bytes of stdout kept, after the 16 KiB cap |
| `stderr_bytes` | u64 | Bytes of stderr kept, after the 16 KiB cap |
| `truncated` | bool | Whether either stream was cut at the cap |
| `resource_limit` | string \| null | The `capabilities.resources` limit that killed the command |
| `reopened` | bool | Whether this run reopened the task |
| `reopens_left` | u32 | Reopens the check may still cause in this task, after this run |
| `turns_remaining` | u32 \| null | `inference.max_turns` less every turn the task has spent. `null` when `inference.max_turns` sets no cap |

```json
{"event_type":"done_check","event_id":"evt_0193…","parent_id":"evt_0192…","session_id":"ses_0192…","timestamp":1791273600000,"task_id":"tsk_0192…","number":1,"command":"cargo test --quiet","outcome":"failed","exit_code":101,"duration_ms":8412,"stdout_bytes":2210,"stderr_bytes":96,"truncated":false,"resource_limit":null,"reopened":true,"reopens_left":2,"turns_remaining":null}
```

Written after the stop's `inference` and any `keep_working` record, and before the reopened
attempt's first `inference` or the task's `task_end`. A run the session deadline stops follows the
`deadline_reached` record. The check writes no `shell` record. `mur trace show` lists each run
under **Turns** as `done check <number>: <outcome> exit <code|->  <ms> ms  reopened|not reopened`,
followed by one `done check: met|not met|not run  reopens <r> of <limit>` line per task from
`task_end.done_check`, with ` (stopped by <stop>)` when set.

**`call_denied`**{ #call-denied } — written when a [policy hook](../concepts/hooks.md#policy-hooks)
refuses a shell command or tool call before it runs

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | The turn the refused call was requested in |
| `event` | string | `"on-shell"` \| `"on-tool-call"` — the gated lifecycle function whose decision point refused |
| `hook_name` | string | Manifest name of the policy hook that refused |
| `target` | string | What was refused: the resolved executable path for a shell call, the tool name otherwise |
| `reason` | string | The hook's own reason, or the runtime's when the hook returned none it could use — a crash, a deadline, an unsupported arm, an empty reason |

No `tool_call` or `shell` event accompanies it: the call did not run, so there is nothing to
record about a run. A refusal is not a session failure and the turn continues. An unsupported arm
returned at the decision point produces a `hook_dispatch_error` alongside this line.

**`protected_path_denied`**{ #protected-path-denied } — written when the capsule manifest's
[`capabilities.filesystem.read_only`](manifest.md#read-only-paths) refuses a shell command or tool
call before it runs

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | The turn the refused call was requested in |
| `call` | string | `"shell"` \| `"tool"` — which dispatch path was refused |
| `target` | string | What was refused: the resolved executable path for a shell call, the tool name otherwise |
| `path` | string | The resolved workdir-relative path. Always the resolved form, never the string the model typed, so two spellings of one file produce one comparable record |
| `rule` | string | The `read_only` entry that covers `path`, exactly as the manifest declared it |
| `signal` | string | What identified the call as a write: the redirection operator, the write-target argument position of a named binary, the tool-input key pairing, or the location the tool's own `input_schema` declared a destination (`edits[].path`) |
| `reason` | string | The same sentence the model was given, so the trace and the agent agree on why |

No `tool_call` or `shell` event accompanies it: the call did not run. A refusal is not a session
failure and the turn continues. The manifest is asked before any [policy
hook](../concepts/hooks.md#policy-hooks), so a call refused here produces no `call_denied` line
beside it. `mur trace show` reports the count as `protected-path refusals`.

Distinct from `call_denied` above, which is a *hook's* refusal and names the hook.

**`tool_input_refused`**{ #tool-input-refused } — written when a tool call's input lacks a name
the tool's [`input_schema`](manifest.md#input-schema) lists in `required`, and the call is refused
before the tool runs

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | The turn the refused call was requested in |
| `tool_name` | string | The tool the model called |
| `tool_call_id` | string \| null | The provider's id for the call. `null` under `transport: process`, whose bridged calls carry none |
| `missing` | string[] | Every required name the input lacked, in the order the schema declares them |
| `reason` | string | The text the model was handed, so the trace and the agent agree on why |

Written whatever [`trace.capture`](manifest.md#field-trace) is. A `tool_call` record with
`status: "error"` accompanies it on both transports — the call is reported as a failed tool call —
and under the default `trace.capture: meta` that record carries no `output`, so this is the line
that holds the reason. No `call_denied` or `protected_path_denied` sits beside it: this check runs
first and the policy hook is not asked. A refusal is not a session failure and the turn continues.

A plan `tool` step refused for the same reason writes no `tool_input_refused`; its
[`plan_step`](#plan-events) record carries the same text in `error`.

**`spend_ceiling_reached`**{ #spend-ceiling-reached } — written when a spend ceiling refuses a
driver call before it is sent

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | The turn the refused call belonged to |
| `task_id` | string \| null | The task in scope, `null` between tasks |
| `limit` | string | `"session"` — [`inference.max_session_tokens`](manifest.md#inference-max-session-tokens) \| `"machine"` — [`spend.machine_tokens_per_day`](config.md#spend) |
| `ceiling` | u64 | The ceiling's value |
| `used` | u64 | `"session"`: this session's settled tokens plus its calls in flight. `"machine"`: the day's ledger total plus this session's calls in flight |
| `requested` | u64 | The refused call's `input_tokens` plus the most output it could request, and `0` for a ceiling reached rather than crossed by a call — which is every refusal under `transport: process`, where the spend is already made by the time the runtime learns of it |
| `origin` | string | `"hook:<hook name>"` for a hook's `run-inference` call. Absent for an agent turn |

Under `transport: http` no `inference` line accompanies it: nothing was sent. Under
`transport: process` it follows the `inference` line of the turn whose spend reached the ceiling,
which is the turn its `turn` names. A `"session"` refusal latches, so every later driver call in
the session writes one of these too; a `"machine"` refusal is checked again on every call.

**`inference_retry`**{ #inference-retry } — written when a driver call failed transiently and is
about to be made again under [`inference.retry`](manifest.md#inference-retry). Written before the
wait; the call's one `inference` record follows its last attempt

| Field | Type | Notes |
|---|---|---|
| `turn` | u32 | The turn the call belongs to |
| `task_id` | string \| null | The task in scope, `null` between tasks |
| `attempt` | u32 | The attempt that failed, counting from 1 |
| `max_retries` | u32 | `inference.retry.max_retries` in force |
| `reason` | string | `"status"` — the provider answered a retryable status \| `"connection"` — the connection broke before a response arrived \| `"driver"` — the driver marked its failure [`transient`](wit-interfaces.md#murmurtoolrun) |
| `provider_status` | u16 | The status the credential gateway received for the failed attempt, on a `"status"` retry. Absent on any other |
| `error` | string | The failed attempt's error text, every credential value the session holds replaced with `[redacted]`, capped at 2,000 bytes |
| `delay_ms` | u64 | The wait before the next attempt |
| `retry_after_ms` | u64 | The wait the provider asked for through `retry-after-ms` or `retry-after`, equal to `delay_ms`. Absent when it asked for none |
| `charged_tokens` | u64 | What the spend meter was charged for the failed attempt: `0` for `"status"` and `"connection"`, the provider's reported counts or the request's estimate for `"driver"` |
| `origin` | string | `"hook:<hook name>"` for a hook's `run-inference` call. Absent for an agent turn |

A retry is not a turn: it adds nothing to `task_end.turns`, `session_end.total_turns` or the token
totals.

**`hook_dispatch_error`** — written when a hook call fails in a way the session survives

| Field | Type | Notes |
|---|---|---|
| `hook_name` | string | Manifest name of the hook the fault is attributed to |
| `event` | string | WIT lifecycle function name, e.g. `"on-tool-call"`, or `"drain"` for a fault raised by the session-end drain rather than by one call |
| `arm` | string | The unsupported [`hook-output` arm](wit-interfaces.md#what-each-handler-can-commit), e.g. `"write-manifests"`; or, for an async hook, `"error"` when the call returned an error, `"queue-overflow"` when its queue was full and its entry declares `on_overflow: drop`, and `"timeout"` when it was still working when the drain budget ran out |

Non-fatal: the session continues exactly as if the hook had returned `none`. A blocking hook is
recorded here when it returns an arm the event does not honor; an async hook is recorded for that
and for the three failures nothing else can surface. `on-stage` faults never reach the trace,
because staging runs before `trace.jsonl` exists. Every fault is also written to
`workdir/logs/hook-<name>.log`. Faults are flushed just before the `session_end` they precede, so
they always appear earlier in the file than the event that flushed them.

**Harness records**{ #harness-records } — written only under
[`transport: process`](manifest.md#transport-process), where a harness CLI runs the turn and a
[process driver](manifest.md#process-driver) reads its output. No argument value, environment
value or file content is recorded on any of them — only names and counts.

**`harness_start`** — written once per harness run, after the driver plans it and before the
process exists

| Field | Type | Notes |
|---|---|---|
| `driver` | string | Artifact name of the process driver |
| `driver_version` | string | Its version |
| `harness` | string | The harness the driver names in its `describe()` |
| `tier` | string | The enforcement tier the harness ran under, as a wire name — the same spelling [`ScopeReport.enforcement_tier`](containment.md#routes) uses (`landlock+seccomp`, `mountns+pivot_root+landlock+seccomp`, `unconfined`, …). The harness runs under the capsule's class — see [The process harness](containment.md#process-harness) |
| `binary` | string | Absolute path of the executable spawned |
| `binary_source` | string | `"inference.command"` or `"the process driver's describe()"` — which named the binary |
| `harness_version` | string \| null | The line the binary printed for its version arguments. `null` when it could not be read |
| `version_tested` | bool | Whether that line names a version the driver lists as tested. See [`W-RUN-002`](diagnostics.md#w-run-002) |
| `effort` | string \| null | The `effort` this launch's request handed the driver: [`inference.effort`](manifest.md#inference-effort-thinking), unchanged. `null` when the manifest sets none. Always present |
| `thinking` | string \| null | The `thinking` this launch's request handed the driver: `"enabled"` or `"disabled"`, from [`inference.thinking`](manifest.md#inference-effort-thinking). `null` when the manifest sets none. Always present |
| `harness_session_id` | string | The session id handed to the driver. Distinct from `session_id`, the murmur session |
| `session_mode` | string | `"new"` or `"resume"` — whether this run started the harness on a fresh session or continued the one its context already had |
| `args_count` | u32 | How many arguments the driver asked for. Never the arguments |
| `env_names` | array of string | Names of the environment variables the harness was given, sorted. Never their values |
| `account_env_unset` | array of string | Which of `USER` and `LOGNAME` the host did not set, and so the harness did not receive, sorted. `[]` when the host set both. Always present. Never their values — see [Process environment](manifest.md#process-environment) |
| `files` | array of string | Names of the files the driver asked to be written into the run's private directory. Never their contents |
| `bridge_tools` | array of string | The capsule's tool names offered over the loopback tool server. `[]` when the capsule declares no tools |
| `stdin_bytes` | u64 | Bytes written to the harness's stdin |
| `keep_stdin_open` | bool | Whether stdin stayed open after those bytes |
| `system_prompt_sha256` | string | SHA-256 (lowercase hex) of the exact system prompt handed to the process driver: the runtime's fact lines, the resolved prompt and any [instruction-file](manifest.md#inference-instruction-files) blocks. Always present. Under [`trace.capture: content`](manifest.md#field-trace) the text is stored as `blobs/<system_prompt_sha256>`. Differs from `session_start.system_prompt_sha256`, which covers only the prompt the manifest or `--system-prompt` gave |

**`harness_session`** — written when the harness reports the session it opened

| Field | Type | Notes |
|---|---|---|
| `harness_session_id` | string | The session id the harness itself reports, which need not be the one it was given |
| `auth` | string | How the harness is authenticating. Anything other than `"subscription"` also raises [`W-SEC-031`](diagnostics.md#w-sec-031) |
| `model` | string \| null | The model the harness chose. `null` when it reported none |

**`harness_session_forgotten`**{ #harness-session-forgotten } — written when a person asked this
capsule to drop the harness session a context names, and there was one to drop. See
[what removes an entry](workdir.md#what-removes-an-entry)

| Field | Type | Notes |
|---|---|---|
| `context_id` | string | The context whose entry was dropped |
| `harness_session_id` | string | The id that was dropped, which the harness is no longer asked to continue |
| `requested_by` | string | `"cli"` for `mur run --forget-session`, `"a2a"` for the door's [`forgetSession`](agent-card.md#forget-session) message field |

**`harness_warning`** — written beside each warning the run printed to stderr

| Field | Type | Notes |
|---|---|---|
| `code` | string | [`W-RUN-002`](diagnostics.md#w-run-002) or [`W-SEC-031`](diagnostics.md#w-sec-031) |
| `message` | string | The same text the stderr line carried |

**`harness_failed`** — written when the turn failed

| Field | Type | Notes |
|---|---|---|
| `kind` | string | `"auth"`, `"quota"`, `"max-turns"`, `"canceled"`, `"harness-error"` or `"other"` |
| `message` | string | What failed, from the harness or from the runtime |
| `source` | string | `"harness"` when the harness reported the failure, `"runtime"` when a turn opened past `inference.max_turns` |

The run ends with [`E-RUN-033`](diagnostics.md#e-run-033) naming the same kind.

**`harness_retry`** — written when the harness reports that it is retrying

| Field | Type | Notes |
|---|---|---|
| `attempt` | u32 | Which attempt the harness is on |
| `reason` | string | Why it is retrying |

**`harness_note`**{ #harness-note } — written for:

- anything else the harness said;
- a tool result that matched no call;
- each tool call the run ended without a result for;
- an interrupt that could not be delivered;
- a `classify-exit` call the driver never answered;
- a tool call whose connection the harness closed before the call returned;
- a tool call murmur answered with a failure because it had not finished 5 seconds before the
  driver's [`tool_call_limit_secs`](manifest.md#bridged-call-bound), naming the tool, the seconds
  and whether anything ran;
- a tool call refused at the [concurrent tool call limit](../how-to/run-capsule-on-subscription.md#step-7-know-the-three-fixed-limits);
- the windows of a `quota` report the runtime refused, each named with why, in one note;
- each event other than `quota`, `suggested-prompt` and `note` the driver read
  [after the turn's terminal event](wit-interfaces.md#process-after-terminal), as
  `<event> after the turn's terminal event, ignored`;
- a `parse` call that failed after the turn's terminal event.

| Field | Type | Notes |
|---|---|---|
| `text` | string | The note |

**`harness_quota`**{ #harness-quota } — written for each
[`quota` report](wit-interfaces.md#process-quota) with at least one window the runtime kept,
including one read after the turn's terminal event

| Field | Type | Notes |
|---|---|---|
| `windows` | array | The windows of this report, as the driver sent them after the refused ones were dropped |
| `windows[].name` | string | The window's name |
| `windows[].used` | f64 | Fraction from 0 to 1. Absent when the harness did not report it |
| `windows[].resets_at_ms` | u64 | When the window resets, unix milliseconds. Absent when not reported |
| `windows[].window_minutes` | u64 | The window's length. Absent when not reported |
| `windows[].state` | string | `"ok"`, `"warning"` or `"exhausted"`. Absent when not reported |

A report is a snapshot of the windows it names: the latest window per name across every
`harness_quota` record is what [`session-status`](runtime-provided-tools.md#session-status) and
`mur trace show` report. This record is unrelated to the `inference` record's `error_code` value
`harness_quota`, which names a turn that failed on quota.

```json
{"event_type":"harness_quota","event_id":"evt_01a3b1d0a0c9771f8f4c0e1f2a3b4c5d","parent_id":"evt_01a3b1d09f2a7a3c9b1e2d3f4a5b6c7d","session_id":"ses_01a3b1d09e1b7c4d8e2f3a4b5c6d7e8f","timestamp":1793481601000,"task_id":"tsk_01a3b1d09f2a7a3c","windows":[{"name":"five-hour","used":0.25,"resets_at_ms":1793491200000,"window_minutes":300,"state":"ok"},{"name":"seven-day","used":0.1}]}
```

**`harness_suggestion`**{ #harness-suggestion } — written for each non-empty
[suggested prompt](wit-interfaces.md#process-suggested-prompt), including one read after the turn's
terminal event

| Field | Type | Notes |
|---|---|---|
| `text` | string | The harness's prediction of what the person will ask next |

**`harness_interrupt`** — written when a person cancels a task whose harness is running, before
the harness is given any grace

| Field | Type | Notes |
|---|---|---|
| `method` | string | `"stdin-message"`, `"signal-int"` or `"unsupported"` — the interrupt the [process driver](manifest.md#process-driver)'s `describe()` declares |
| `delivered` | bool | Whether a graceful interrupt reached the harness. `false` for `"unsupported"`, for a `"stdin-message"` driver whose own launch plan left nothing to write to or nothing to write, and for a `SIGINT` the kernel refused — each of which is also a `harness_note` |
| `grace_ms` | u64 | How long the harness has to end on its own before it is killed: 10000, or `0` whenever `delivered` is `false` |

The attempt ends `canceled` from here on, whatever the harness says next. Its `harness_exit`
carries `cause: "canceled"`, and `killed` says whether the runtime had to reap it.

**`harness_exit`** — written once per spawned harness, after it is gone

| Field | Type | Notes |
|---|---|---|
| `code` | i32 \| null | Exit code. `null` when a signal ended it |
| `signal` | i32 \| null | Signal that ended it. `null` when it exited normally |
| `cause` | string | `"terminal"` (the harness finished the turn), `"eof"` (its output ended first), `"inactivity"` ([`E-RUN-035`](diagnostics.md#e-run-035)), `"max_turns"`, `"driver_error"` or `"canceled"` (a person stopped the task) |
| `killed` | bool | Whether the runtime had to kill it rather than wait for it |
| `duration_ms` | u64 | How long the process lived |

**`retention`**{ #retention } — written when a [`retain:` policy](manifest.md#retention) deleted
something, once per (`store`, `reason`) pair that removed anything

| Field | Type | Notes |
|---|---|---|
| `store` | string | `"sessions"` for the session directories under the workdir, `"records"` for the conversation records under `~/.murmur/conversations/` |
| `reason` | string | `"max_sessions"`, `"max_age"` or `"max_messages"` — the key that condemned what went |
| `removed` | u32 | Units removed: session directories, context directories, or, for `"max_messages"`, the one record that was rewritten. Never `0` |
| `targets` | array of string | What went: `ses_` directory names for `"sessions"`, context ids for `"records"` |
| `messages_dropped` | u64 | Messages dropped from the front of the record. Written for `"max_messages"` only, and absent otherwise |

Written immediately after `session_start`, in the trace of the session that performed the
deletion. A launch that removed nothing writes no line.

**`resource_list`** — written when the [resource plane](resource-plane.md) answers a `list`, served
or refused

| Field | Type | Notes |
|---|---|---|
| `root` | string | `exports.files.root` verbatim. Empty when the capsule declares no export and the request was refused |
| `entry_count` | u64 | Regular files listed. `0` on any non-`ok` outcome |
| `total_bytes` | u64 | Sum of the listed files' sizes. `0` on any non-`ok` outcome |
| `generation` | u64 | Completed tasks in this process at the moment of the request |
| `containment_achieved` | string | `"advisory"` \| `"scoped"` \| `"sealed"` — the class this session achieved |
| `outcome` | string | `"ok"`, or the [error code](resource-plane.md#errors) the caller received |
| `reason` | string \| null | `null` on `"ok"`; one sentence otherwise |

**`resource_read`** — written when the resource plane answers a `read`, served or refused

| Field | Type | Notes |
|---|---|---|
| `path` | string | The requested path after percent-decoding, before any validation, so `%2e%2e%2f` and `../` read as one attempt |
| `outcome` | string | `"ok"`, or the [error code](resource-plane.md#errors) the caller received |
| `bytes` | u64 \| null | Bytes served. `null` on any non-`ok` outcome |
| `sha256` | string \| null | SHA-256 (lowercase hex) of the bytes served — the same value as the response's `etag`. `null` on any non-`ok` outcome |
| `generation` | u64 | Completed tasks in this process at the moment of the request |
| `containment_achieved` | string | `"advisory"` \| `"scoped"` \| `"sealed"` |
| `reason` | string \| null | `null` on `"ok"`; one sentence otherwise |

Both events are written at the moment of the request rather than at a task boundary, so a read of a
finished-but-alive capsule is recorded after that session's `session_end`.

**`peer_handle_mint`** — written by the `share-file` tool when a
[peer-file handle](resource-plane.md#peer-plane) is minted or refused

| Field | Type | Notes |
|---|---|---|
| `handle_id` | string \| null | First 16 lowercase hex characters of `sha256(<token>)`. `null` on any non-`ok` outcome — a refused mint produced no token |
| `path` | string | Relative to `exports.peer_files.root`, canonicalised on `"ok"`, and as the agent asked for it on a refusal. Never a host path |
| `audience` | string | `<peer name>@<host:port>`, lowercased. Empty when the peer's agent card could not be read |
| `expires_at_ms` | u64 \| null | Absolute expiry, Unix milliseconds. `null` on any non-`ok` outcome |
| `outcome` | string | `"ok"`, `"peer_unreachable"`, or the [error code](resource-plane.md#redeem) the mint was refused with |
| `reason` | string \| null | `null` on `"ok"`; one sentence otherwise |

**`peer_handle_redeem`** — written by the listener when `GET /resources/peer/<handle>` is answered,
served or refused

| Field | Type | Notes |
|---|---|---|
| `handle_id` | string | As above. Always present: it is derived from the token as presented, whatever the token turns out to be |
| `path` | string \| null | The handle's path relative to `exports.peer_files.root`. `null` until the MAC has verified — a payload that failed it is caller-controlled and is not recorded as fact |
| `generation` | u64 | The runtime's own counter at the moment of the request, never a value taken from the token |
| `audience_asserted` | string \| null | The `x-murmur-audience` header exactly as asserted. `null` when none was sent |
| `bytes` | u64 \| null | Bytes served. `null` on any non-`ok` outcome |
| `sha256` | string \| null | SHA-256 (lowercase hex) of the bytes served — the same value as the response's `etag`. `null` on any non-`ok` outcome |
| `outcome` | string | `"ok"`, or the [error code](resource-plane.md#redeem) the caller received |
| `reason` | string \| null | `null` on `"ok"`; one sentence otherwise |

**`peer_file_fetch`** — written by the `fetch-peer-file` tool on the ingesting side, served or
refused

| Field | Type | Notes |
|---|---|---|
| `peer` | string | The peer address the tool was given |
| `handle_id` | string | As above. Equal to the minting capsule's `handle_id` for the same handle |
| `stored_path` | string \| null | Where the bytes landed, relative to the work folder. `null` on any non-`ok` outcome |
| `bytes` | u64 \| null | Bytes stored. `null` on any non-`ok` outcome |
| `sha256` | string \| null | SHA-256 (lowercase hex) of the bytes stored. `null` on any non-`ok` outcome |
| `outcome` | string | `"ok"`, `"peer_not_allowed"`, `"peer_unreachable"`, `"etag_mismatch"`, `"io_error"`, `"path_refused"` — `peer-in/` or the stored name is a link inside the workdir, and nothing was written — or the peer's own [error code](resource-plane.md#redeem) |
| `reason` | string \| null | `null` on `"ok"`; one sentence otherwise |

`peer_handle_mint` and `peer_file_fetch` come from the agent loop; `peer_handle_redeem` is written
by the listener, concurrently with any running task. All three are written at the moment of the
event.

**`delegation_start`** — written once per launched child, as soon as that child's process is up
and has reported its session id

| Field | Type | Notes |
|---|---|---|
| `delegation_id` | string | `dlg_…`, the id the delegation is named by. Always present: a delegation with no id was never launched and writes no line here |
| `capsule` | string | The full name, `<scope>/<name>`, of the sub-capsule that was named |
| `version` | string | The version that was named |
| `child_session_id` | string | `ses_…`, the session the child's runtime minted for itself |
| `child_workdir` | string | The child's work folder, absolute: `<this session's records directory>/children/<capsule>-<16 hex>` |
| `child_records_dir` | string | The child's [records directory](workdir.md#records-directory), absolute, as the child reported it on its readiness line. Its own `trace.jsonl` and `completion.json` are there |
| `workdir_snapshot` | object \| null | What this session's runtime copied from its work folder into the child's before the child started, for a capsule listed under [`capabilities.spawn.workdir_snapshot`](manifest.md#field-capabilities); `null` for every other child. Keys: `source` (this session's work folder, absolute), `files`, `dirs` (beneath the child's folder), `symlinks`, `repointed_symlinks` (links re-pointed from this folder into the copy), `bytes` (regular-file content copied), `skipped_count`, and `skipped`, at most 20 `{path, reason}` samples with `reason` one of `fifo`, `socket`, `device`, `unreadable` or `runtime-owned`. See [Workdir snapshot](roost-api.md#workdir-snapshot) |
| `repl_call_id` | string | The `tool_call_id` of the model's code mode call whose program made this delegation through [`murmur:bus`](wit-interfaces.md#bus). Absent for the model's own delegations and a plan step's, and when that code mode call had no id |
| `dispatched` | bool | `true` for a [`dispatch-task`](roost-api.md#dispatch-task) delegation, whose outcome arrives as a new task rather than in the task that made it. Absent on every other delegation |

Written when the child starts, so a child that then hangs, crashes or is ended is attributable
from the parent's side whatever happens next. A delegation the daemon refused writes none of these
— nothing was launched — and is recorded only by the `delegation` line below.

**`delegation`** — written once per delegation, when it ends

| Field | Type | Notes |
|---|---|---|
| `capsule` | string | The full name, `<scope>/<name>`, of the sub-capsule that was named |
| `version` | string | The version that was named |
| `delegation_id` | string \| null | `dlg_…`, the id the delegation is named by. `null` whenever no child was launched: a delegation the daemon refused, or one that was never started, was never made |
| `child_session_id` | string \| null | `ses_…`, the child's own session, so its trace is findable. `null` when no child ran |
| `duration_ms` | u64 | How long the child ran, on an outcome; how long the call took, on one that never started |
| `outcome` | string | How the delegation ended, in one of two vocabularies — see [Which outcome vocabulary applies](#delegation-outcome) |
| `reason` | string \| null | `null` on `"ok"`, `"error"` and `"completed"`; otherwise one sentence — the sub-capsule's `detail`, the sentence the model was given, or why the delegating task or the session ended the sub-capsule (see [How the outcome arrives](roost-api.md#how-the-outcome-arrives) and [Dispatching a task](roost-api.md#dispatch-task)) |
| `repl_call_id` | string | As on `delegation_start` |
| `outcome_task_id` | string | The `task_id` of the task a [`dispatch-task`](roost-api.md#dispatch-task) delegation's outcome arrives as. That task's `task_start` follows this line. Absent on every other delegation, and on a dispatched one whose outcome no task carries: one the session ended, or one cancelled while it was starting |

### Which outcome vocabulary applies { #delegation-outcome }

`outcome` is drawn from the sub-capsule's own vocabulary whenever the delegating task, rather than
the call, closes the delegation:

| Delegation | Closed by | Vocabulary |
|---|---|---|
| A [`delegate-task`](runtime-provided-tools.md) call whose child started | The task | Sub-capsule |
| A plan [`capsule` step](plans.md) whose task was cancelled while its child ran | The task | Sub-capsule |
| Any other plan `capsule` step | The step | Delegating call |
| A `delegate-task` call whose child never started | The call | Delegating call |

The two vocabularies name different subjects: one names what a child that ran did, the other names
how far the delegating call got. A delegation that was `refused` never existed; one that `crashed`
did. A single merged list would lose that, so the two are kept apart.

The sub-capsule's vocabulary, read out of the child's own
[`completion.json`](roost-api.md#the-completion-path):

| Value | Means |
|---|---|
| `"ok"` | The child's session finished, and reported so itself |
| `"error"` | The child's session ran and failed, and reported so itself |
| `"crashed"` | The child's process ended without recording a completion |
| `"terminated"` | The child was ended: by the delegating task as it ended — including a cancel of the task running a plan, which ends a `capsule` step's child — at [`lifecycle.delegation_deadline_secs`](manifest.md#lifecycle-delegation-deadline-secs), or by the task's backstop 30 seconds after it |
| `"unknown"` | A completion arrived, and the parent found no readable `completion.json` behind it. The parent's own word, and reachable on no other path |

The delegating call's vocabulary, read out of the call's result:

| Value | Surface | Means |
|---|---|---|
| `"completed"` | `capsule` step only | The child answered the caller that was waiting for it |
| `"timed_out"` | `capsule` step only | The child had not answered within [`lifecycle.delegation_deadline_secs`](manifest.md#lifecycle-delegation-deadline-secs) and was stopped |
| `"failed"` | either | The spawn was approved and no answer came back — a child that could not be launched or handed its task, or one whose own task failed |
| `"refused"` | either | `mur-roost` refused the spawn, so no child was launched |

**`ok` and `completed` are the only two values that say the sub-capsule did the work** — `ok` from
a `delegate-task` delegation, `completed` from a plan `capsule` step. A `delegate-task` delegation
reaches `ok`, never `completed`.

**`started` is never an `outcome`.** It is the
[`delegate-task` result's `status`](roost-api.md#the-delegation-tool), naming a delegation still in
flight, and a delegation in flight has written no `delegation` line at all: its terminal line is
written when its outcome is delivered or the task ends it.

**Three surfaces launch children**: the [`delegate-task`](runtime-provided-tools.md) and
[`dispatch-task`](roost-api.md#dispatch-task) tools an agent calls, and a plan's
[`capsule` step](plans.md). All three write both lines under the session node. A `dispatch-task`
delegation's `delegation_start` carries `dispatched: true`; otherwise no line names the surface —
where the `outcome` value does not settle it, a reader can tell that a delegation happened but not
which surface made it.

They differ in when the terminal line lands, because the two tools return as soon as the child is
up while a `capsule` step waits for the answer:

| | `delegate-task` | `dispatch-task` | `capsule` step |
|---|---|---|---|
| Child started | `delegation_start` in the turn that called the tool; `delegation` later in the same task, when the outcome is delivered or the task ends the child | `delegation_start` in the turn that called the tool; `delegation` when the outcome arrives, just before the `task_start` of the task it arrives as, or when the session ends the child | both lines within the step; when the task is cancelled while the child runs, `delegation` is written by the task after `task_canceled` |
| Child never started | `delegation` only, in the same turn, with no `delegation_id` | `delegation` only, in the same turn, with no `delegation_id` | `delegation` only, within the step, with no `delegation_id` |
| Repeat launches | one pair per call | one pair per call | one pair per attempt, so a step with `retries` writes several |

A `capsule` step's `plan_step` records are not a second copy of this: the plan-step pair records
the scheduler's unit of work — its dependencies, its attempts, its status after `on_error` — and
the delegation pair records one child launch.

The `delegation` line carries neither the task text nor the child's answer — both are the agent's
own conversation, which the `tool_call` line for the same call already records under the session's
[`trace.capture`](manifest.md#field-trace) setting.

### Reading a formation { #formation }

A formation member's id is recorded in two places:

| Where | Field | Lifetime |
|---|---|---|
| The first line of the member's `trace.jsonl` | `session_start.formation_id` | As long as the trace is kept |
| The member's [running-capsule record](cli.md#running-capsule-records) | `formation_id` | While the session runs |

[`mur trace show <formation-id>`](cli.md#mur-trace-show-formation) reconstructs a formation from
the session roots it searches: it reads the first line of each
session's trace, and for each member reads on to its `session_end`. A member with no `session_end`
— killed, or still running — is listed as `no session_end`. A session whose first line is not a
`session_start` is no member. The command does not follow `delegation_start` lines into other
roots; it counts a member's children found elsewhere, and the member's own `mur trace show` names
each child's trace. [`mur ps`](cli.md#mur-ps-formations) reads the same lines to account for members it does not
list.

A member that wound down because its formation ended carries one
[`formation_ended`](#formation-ended) line, ahead of its `session_end`.

A request one member's runtime routed to another member's virtual address is recorded once from
each end and joined by the `mrq_` id: the sender's [`member_request.call_id`](#member-request) and
the callee's [`a2a_task_received.member_request_id`](#a2a-task-received). A `call-member` call is
joined by its message id instead: the callee's `message_id` is `msg_` followed by the caller's
`mcl_` call id.

A session resumed with `mur run --resume` is a member only when its own launch names a formation;
its `resumed_from` names the member it continues.

### Reading a delegation tree { #delegation-lineage }

The relationship between a parent and a child is recorded once, from both ends, and joined by the
`dlg_` id:

| From | Read | To reach |
|---|---|---|
| A parent's trace | `delegation_start.child_records_dir` | `<child_records_dir>/trace.jsonl` |
| A child's trace | `session_start.spawned_by` | The `ses_` id of the session that spawned it |
| A child's trace | `spawner_ended.spawned_by` and `delegation_id` | The same lineage, on a child that wound down because that session's process ended |
| A parent's trace | `delegation_start.delegation_id` | The terminal `delegation` line with the same `delegation_id`, written by the task that made the delegation before its `task_end`, or for a `dispatch-task` delegation by the session |
| A parent's trace | `delegation.outcome_task_id` | The `task_start` of the task a `dispatch-task` delegation's outcome arrived as |

[`mur trace show`](cli.md#mur-trace-show) renders both ends within the one file it is given: a child's
header names the session that spawned it and the delegation that created it, and a parent grows a
Delegations section listing each delegation, the child session it launched, how it ended and why.
No command walks a delegation tree across files.

**A resumed child's lineage is one hop back.** `spawned_by` is written at spawn and never
rewritten, so resuming a *parent* keeps the child reachable: the resumed session's `resumed_from`
names the session the child's `spawned_by` names. Resuming a *child* is the other direction and the
window is open — that resume is an operator launch with no `MURMUR_SPAWNER` in its environment, so
the new session writes no `spawned_by` at all, and its `resumed_from` names the child session that
was spawned. The lineage is in the session it continues, one `resumed_from` hop back.

**The handle itself never appears in a trace, on either side.** Where a token would otherwise reach
one — most obviously as the recorded `handle` argument of a `fetch-peer-file` `tool_call` — it is
replaced with `<handle:<handle_id>>`.

**`plan_start`**{ #plan-events } — written once by the plan scheduler, as soon as the plan file
parses

| Field | Type | Notes |
|---|---|---|
| `plan_id` | string | The plan's authored `id` |
| `step_count` | usize | How many steps the plan declares |
| `steps` | array of object | The DAG as authored, one entry per step in file order: `step_id`, `kind` (`"tool"`, `"shell"` or `"capsule"`; `"unknown"` for a step declaring none or several, which the scheduler refuses), `depends_on`, and `has_condition` — whether the step carries an `if` and so may settle without ever being dispatched |

Written before the plan is validated, so a plan the scheduler refuses still records the shape it
was refused for. The structure is recorded once, up front, which is what keeps a run legible for a
step that never ran.

**`plan_step_start`** — written once per step the scheduler dispatches, as it hands the step to a
worker

| Field | Type | Notes |
|---|---|---|
| `plan_id` | string | The run this step belongs to |
| `step_id` | string | The step's authored id |
| `kind` | string | `"tool"`, `"shell"` or `"capsule"` |
| `depends_on` | string[] | The steps this one waited on. `[]` when it waited on none |

A step that settled without being dispatched — an `if` that evaluated false, a dependency that
never resolved, a plan the validator refused — writes none of these, only its terminal
`plan_step`. Joins to that line on `(plan_id, step_id)`.

**`plan_step`** — written once per settled step, after the step's `on_error` policy has been
applied

| Field | Type | Notes |
|---|---|---|
| `plan_id` | string | The run this step belongs to |
| `step_id` | string | The step's authored id |
| `kind` | string | `"tool"`, `"shell"` or `"capsule"`; `"unknown"` for a step whose dispatch thread died and named nothing the plan declared |
| `status` | string | `"success"`, `"failed"` or `"skipped"` — the status the run's own report carries for this step. A step that failed under `on_error: skip` reads `"skipped"` here, because that is what the report settled it as |
| `attempts` | u32 | How many times the step was dispatched, `retries` included. `0` for a step that settled without dispatch |
| `duration_ms` | u64 | Wall-clock time across every attempt. `0` for a step that settled without dispatch |
| `error` | string | The step's own error text. Absent when there is none, including on a step demoted to `"skipped"` by a policy that carried no text |
| `input` | object | The interpolated step input, with peer handle tokens redacted. Written for a tool step only |
| `state_effect` | string | `"read"` \| `"mutate"`, as the tool declared it. Absent when the tool declared none. Feeds the same redundant-call analysis `tool_call.state_effect` does, against the same resource history — a plan step that re-reads what an agent turn already read is flagged, and the other way round |
| `resource_id` | string | The resource this step addressed, as the tool declared it. An opaque, tool-defined string. Absent when the tool declared none. Read on the same terms as `tool_call.resource_id`, falling back to a path sniffed out of `input` |

Only a step that succeeded takes part in the redundancy analysis: a step that failed or was
skipped observed nothing.

**`plan_end`** — written once as the run returns, whatever ended it

| Field | Type | Notes |
|---|---|---|
| `plan_id` | string | The plan's authored `id`. The empty string for a plan file that never parsed |
| `outcome` | string | `"completed"`, `"failed"` or `"canceled"`. `"canceled"` is a run whose task was cancelled — see [When the task is cancelled](plans.md#when-the-task-is-cancelled) |
| `failed_step` | string | The step that ended the run. `"plan"` when the run failed before any step could — a file that would not parse or validate, a cgroup scope the host refused. Absent on `"completed"` and `"canceled"` |
| `steps_total` | usize | How many steps the plan declared |
| `steps_succeeded` | usize | |
| `steps_failed` | usize | |
| `steps_skipped` | usize | |
| `duration_ms` | u64 | Wall-clock time for the whole run, the plan file read included |
| `reason` | string | Why the run ended when the reason was not a step's own failure: `the task running this plan was cancelled` on `"canceled"`. Absent otherwise |

The three counts cover the steps that settled, and sum to less than `steps_total` on a run that
failed early. A `"canceled"` run settles every step, so its counts sum to `steps_total`.

**Guarantees:**

- `trace.jsonl` exists after any capsule session, regardless of exit cause.
- One `session_start`/`session_end` pair per launch, framing every task. A launch that handles
  three queued tasks writes one pair and three `task_start`/`task_end` pairs inside it.
- Each task writes one `task_start`/`task_end` pair, however many agent-loop attempts an
  `on-task-end` hook reopened it for.
- `session_id` is identical on every line, and `event_id` is distinct on every line.
- Every non-null `parent_id` names an `event_id` written earlier in the same file.
- Count fields in the last `session_end` are cumulative across every task and attempt in the
  session, and equal the sum of the corresponding per-task fields on every `task_end`.

**Non-obvious behaviour:**

- A trace write that fails ends the session with `E-RUN-007` (see [Diagnostics](diagnostics.md)).
  The exceptions are `compaction`, `compaction_declined`, `record_check_failed` and
  `context_seed`: that failure is logged to `logs/bootstrap.log` in the session's records
  directory and the session continues. A `record_check_failed` for a truncation, like
  `retention`, is not logged when its write fails.
- When the launch fails before `session_start` is written (a missing driver artifact, for
  example), `trace.jsonl` is created but empty. No `session_end` is written, because no session
  started.
- A `task_end` carries the attempt's own terminal outcome, so it reads `"failed"`,
  `"max_turns_reached"` or `"spend_ceiling_reached"` on a task the runtime survived and reported
  on, and `"deadline_reached"` on a task the session deadline ended. The launch's own
  `session_end` carries the first of those outcomes among the tasks that decide the launch, and a
  later task that completed does not replace it.
- Every failed attempt writes one `task_failed` line before its task's `task_end`.

---

## Sealed records { #sealed-records }

A session's records can be checked by anyone holding the host's public key and nothing else. The
`mur` process, never the capsule, chains every stream as it is written and signs each stream's
chain head with the host's Ed25519 record-seal key when the session ends. `mur trace verify`
([CLI](cli.md#mur-trace-verify)) checks a session with the public key alone. The formats below are
**stable**: a check capsule can implement them without `mur`.

| Stream | Where | Chain |
|---|---|---|
| `trace.jsonl` | The records directory | Inline: every line ends with `prev_hash` |
| `hooks/eval.jsonl` | The records directory, written by a scoring hook | Listed in the seal |
| `completion.json` | A delegated child's records directory | Listed in the seal, the whole file as one line |
| `conversation:<record>/<context-id>` | `~/.murmur/conversations/<record>/<context-id>/conversation.jsonl` | Listed in the seal |

The three listed streams keep their bytes exactly as written: a scoring hook writes
`eval.jsonl`, `completion.json` is replaced whole, and a conversation record's lines are read
back as model messages, so none of them gains a field.

**Line hash.** `"sha256:"` followed by the lowercase hex SHA-256 of the line's bytes without its
trailing newline. `completion.json` is hashed as one line: every byte of the file.

**Inline chain.** Every `trace.jsonl` line is a JSON object whose last key is `prev_hash`:
`"genesis"` on line 1, otherwise the line hash of the line before. The writer inserts it before
the object's closing `}`. Every runtime writer of the file shares one chain, so lines from the
agent loop, the resource plane, a plan run and a resumed session's `shell_lost` markers all link.

**Seal file.** `<stream>.seal` beside the stream (`trace.jsonl.seal`, `hooks/eval.jsonl.seal`,
`completion.json.seal`, `conversation.jsonl.seal`): one JSON object, written to a temporary name
and renamed into place.

| Key | Type | Meaning |
|---|---|---|
| `format` | string | `"murmur.seal/1"` |
| `stream` | string | `"trace.jsonl"`, `"hooks/eval.jsonl"`, `"completion.json"`, or `"conversation:<record>/<context-id>"` |
| `chain` | string | `"inline"` for `trace.jsonl`, `"listed"` for the other three |
| `session_id` | string | The session whose runtime sealed it: the record's own session for the trace, eval and completion; for a conversation, the session that appended to it, or `"mur conversation"` after a truncation from the command line |
| `lines` | integer | Lines covered, from line 1 |
| `line_hashes` | array of strings | `"listed"` only: the line hash of each covered line, in order |
| `head` | string | `"inline"`: the line hash of line `lines` (`"genesis"` when `lines` is 0). `"listed"`: `"sha256:"` and the hex SHA-256 of `line_hashes` joined by `\n` |
| `sealed_at` | integer | Milliseconds since the epoch. Not signed |
| `key_id` | string | The first 16 hex characters of the SHA-256 of the raw 32-byte public key |
| `algorithm` | string | `"ed25519"` |
| `signature` | string | 128 hex characters: Ed25519 over the UTF-8 bytes `murmur.seal/1\n<stream>\n<session_id>\n<lines>\n<head>\n` |
| `conversation` | object | `trace.jsonl.seal` only, and only when the session appended to a conversation record: `{"record": …, "context_id": …}`. Not signed; it tells a verifier where to look |

**When each seal is written.**

| Seal | Written |
|---|---|
| `trace.jsonl.seal` | Right after `session_end`, and again at teardown when a line landed after it (a resource read served after `session_end`). A resumed session that appends `shell_lost` markers to the prior session's trace seals it again, for that session |
| `hooks/eval.jsonl.seal` | At teardown, once every hook has drained |
| `completion.json.seal` | After every write of `completion.json`: the child's own, the rewrite after delivery, and the parent launcher's for a child that could not report |
| `conversation.jsonl.seal` | At teardown, for every record the session appended to; and right after a truncation (at launch, or by `mur conversation truncate`) or a header adoption rewrites the record |

A seal that cannot be written, for instance because the key cannot be used, never fails the
session: `mur` prints one line naming the key file and the reason, and the record reads as
`unsealed`.

**Verdicts.** Each stream, and the record as a whole, reads as one of these; the worst wins, in
this order:

| Verdict | Meaning |
|---|---|
| `changed` | A line no longer hashes to what the chain or the seal recorded, a line is missing its `prev_hash`, a listed hash differs, the seal's `head` or `lines` does not match, or the signature fails under a key whose `key_id` matches. Names the first bad line |
| `unsealed` | The chain is intact but no seal covers it, or the seal covers fewer lines than the stream holds (lines appended after it) or more (lines cut off). Says where the chain stops and what the seal covers, and that the session ended without a seal or is still running |
| `unverifiable` | Written before records were sealed (no `prev_hash` on line 1), no public key available, or sealed by a different `key_id` than the key given, naming both |
| `verified` | The chain is intact, a seal covers every line, and its signature is valid under the given key |

A stream that does not exist is `absent` and does not count. A line that is not a JSON object,
which a writer killed mid-line leaves, does not break the chain when the next line names its
hash: it is reported as a note. For a changed byte on line *k*, the first bad line is *k*: line
*k*+1's `prev_hash`, or the seal's `head` for the last line, no longer matches it. A changed
`prev_hash` on line *k* reads as "line *k*-1 changed, or line *k*'s prev_hash did". A chain
recomputed forward by someone without the key keeps its links and fails the seal's `head`.

**The host key.**

| File | Contents | Mode |
|---|---|---|
| `~/.murmur/keys/` | | `0700` |
| `~/.murmur/keys/record-seal.key` | The 32-byte Ed25519 seed as 64 hex characters and a newline | `0600` |
| `~/.murmur/keys/record-seal.pub` | The 32-byte public key as 64 hex characters and a newline | `0644` |

Both are created by the first launch that needs them. A launch refuses to use a key file that is
a link, not a regular file, owned by another user, or readable by group or others. A missing
`record-seal.pub` beside a valid key is written again. Copy `record-seal.pub` beside a record to
verify it on another machine.

**What is not covered.** The records directory's `home/`, `tmp/`, `logs/` and `out/` are not
sealed streams, nor are [`attachments/`](#record-attachments) and `blobs/` (each blob is named by
its own sha256, which the trace records).
Deleting a stream together with its seal reads as `absent`, and `trace.jsonl.seal`'s
`conversation` pointer is not signed, so removing it drops the conversation record from the check.

**Who can re-seal.** A seal proves a record unchanged by anything that cannot read
`record-seal.key`:

| Who | Can read the key |
|---|---|
| A capsule's commands at `scoped` or `sealed` | No ([containment](containment.md#record-seal-key)) |
| A capsule's commands at `advisory` or `unconfined` | Yes: a record sealed under those tiers proves only that `mur` or the capsule wrote it |
| Any other process running as your user | Yes: it can change a record and seal it again |

To keep a copy of each session's head that nothing on the host can rewrite, export spans to an
OTel collector: the `capsule.session` span carries [`murmur.record.head`](#otel-span-emission).

To hand a sealed record to someone else, pack it with its blobs, attachments and conversation
record as a [run bundle](run-bundle.md).

### Attachments { #record-attachments }

An attachment is an outside party's judgment of a sealed record — a reviewer's, a CI job's, a
second model's, an eval check's — kept beside the record and never in it. Two commands write one,
each only after the record verifies; the runtime never writes one.

| Writer | When | `evaluator` | `value` | `events` |
|---|---|---|---|---|
| [`mur trace attach`](cli.md#mur-trace-attach) | When run | `--evaluator` | `--value` or `--value-file` | `--event` |
| [`mur eval run`](cli.md#mur-eval-run) | After each run's check exits | `check: <command>`, each control character written as its escape (a newline as `\n`) | The check's result: `pass`, `fail`, `timed_out` or `error` | `[]` |

`mur eval run` writes none for a run whose check did not run (`not_run`) or for a case with no
check. [`mur trace verify`](cli.md#mur-trace-verify-attachments) lists each attachment with whether
it points at the head that verified.

**File.** `attachments/<attachment_id>.json` in the session's
[records directory](workdir.md#records-directory): one pretty-printed JSON object and a newline,
written to a temporary name and renamed into place, at mode `0666` less the umask. The format is
**stable**.

| Key | Type | Meaning |
|---|---|---|
| `format` | string | `"murmur.attachment/1"` |
| `attachment_id` | string | `att_` and a UUID v7 as 32 lowercase hex characters; also the file's name |
| `session_id` | string | The session whose record it judges |
| `evaluator` | string | Who or what judged it, as the writer above names it |
| `value` | string | The judgment exactly as given: a number, a label, JSON or any UTF-8 text. `mur` never parses it |
| `events` | array of strings | `event_id`s of `trace.jsonl` the judgment points at, each present when it was written; `[]` for none |
| `attached_at` | integer | Milliseconds since the epoch, set by `mur` |
| `record` | object | The record it judges, copied from `trace.jsonl.seal`: `stream` (`"trace.jsonl"`), `head`, `lines` and `key_id` |

`record.head` is always a head that verified when the attachment was written. The same head is
what the session's last `capsule.session` span carries as
[`murmur.record.head`](#otel-span-emission), so an attachment can be matched against a collector's
copy.

**Trust.** An attachment is neither signed nor sealed. Anyone who can write the records directory
can add, edit or remove one, and nothing in Murmur vouches for its value or its evaluator.
`mur trace verify` says only whether an attachment points at the head that verified; an
attachment's status never changes the record's verdict or the command's exit status. A capsule's
commands at `scoped` and `sealed` see the records directory read-only apart from `home/` and
`tmp/`, so a contained capsule cannot write an attachment.

## Launch timeline line { #timeline-line }

`~/.murmur/records/timeline.jsonl` holds one JSON object per line, one line per ended session of a
capsule that sets [`trace.timeline: true`](manifest.md#trace-timeline). Keys are written in this
order, and every key is always present:

| Key | Type | Value |
|---|---|---|
| `session_id` | string | The session's id, as `session_start.session_id` |
| `capsule_name` | string | `session_start.capsule_name` |
| `capsule_version` | string | `session_start.capsule_version` |
| `started_ms` | integer | The first `session_start` line's `timestamp`, Unix milliseconds |
| `task_started_ms` | integer or `null` | The first `task_start` line's `timestamp`; `null` when no task started |
| `ended_ms` | integer | The last `task_end` line's `timestamp`, or the `session_end` line's when no task ended |
| `exit_status` | string | `session_end.exit_status` |

A line is neither chained nor sealed, and is at most 1,024 bytes, newline included. Lines from
concurrent launches are in the order their sessions ended. The file, its size cap and its rotation
are in [Launch timeline](manifest.md#trace-timeline).

## Task stream `artifact` frame { #task-stream-artifact-frame }

The `artifact` frame on a capsule's event stream, and every other frame, is listed in
[Streaming Protocol](streaming-protocol.md#event-artifact).

---

## Structured evaluation (`eval.jsonl`) schema { #structured-evaluation-evaljsonl }

`murmur/hook-eval` writes `eval.jsonl` in its current directory at session end when the capsule
declares the hook and [`observability.eval.scorers`](manifest.md#field-observability) holds at
least one scorer. Declared [`capabilities.filesystem.records: true`](manifest.md#hook-capabilities),
that directory is the session [records directory](workdir.md#records-directory)'s `hooks/`, so the
file is `~/.murmur/records/<workdir root>/<session_id>/hooks/eval.jsonl`, beside `trace.jsonl`,
where `mur eval` reads it. The hook writes this file, not the runtime.

**Format:** one JSON object per line (JSONL). Two record types, distinguished by `record_type`.

**Per-event score** (`record_type = "event_score"`) — one line per scorer:

| Field | Type | Notes |
|---|---|---|
| `record_type` | `"event_score"` | discriminator |
| `ts` | u64 | Unix milliseconds |
| `turn` | u32 | Turn count at the time of scoring |
| `event_type` | string | Lifecycle event that triggered the score (e.g. `"session_end"`) |
| `scorer` | string | Scorer name from manifest |
| `result` | `"pass"` \| `"fail"` | Binary outcome |
| `score` | f64 | `1.0` = pass, `0.0` = fail |
| `reason` | string | Human-readable explanation (e.g. `"turns=3 max=5"`) |

**Dataset run summary** (`record_type = "dataset_run"`) — one line per session, always last:

| Field | Type | Notes |
|---|---|---|
| `record_type` | `"dataset_run"` | discriminator |
| `ts` | u64 | Unix milliseconds |
| `dataset_id` | string \| null | From `observability.eval.dataset_id` |
| `case_id` | string \| null | From `MURMUR_CASE_ID` (set by `mur eval run`) |
| `overall` | `"pass"` \| `"fail"` \| `"no_scores"` | `fail` if any scorer fails; `no_scores` if no scores were emitted |
| `scores` | object | Map of scorer name → float score |

Example:

```jsonl
{"record_type":"event_score","ts":1778161473790,"turn":2,"event_type":"session_end","scorer":"turn_limit","result":"pass","score":1.0,"reason":"turns=2 max=5"}
{"record_type":"dataset_run","ts":1778161473790,"dataset_id":"my-ds","case_id":"case_001","overall":"pass","scores":{"turn_limit":1.0,"success_check":1.0}}
```

**Scorer types**, configured under
[`observability.eval.scorers`](manifest.md#field-observability):

| Type | Passes when |
|---|---|
| `exit_ok` | `exit_status == "ok"` |
| `max_turns` | `total_turns <= max` |
| `max_tokens` | `total_input_tokens + total_output_tokens <= max` |
| `tool_sequence` | `expected` list is a subsequence of observed tool calls |
| `llm_judge` | unimplemented: it logs a warning and emits no score |

## Eval-run record { #eval-run-record }

Every [`mur eval run`](cli.md#mur-eval-run) writes one JSON file in the records group of the
baseline's workdir root, beside the session directories, at `0600`:

```
~/.murmur/records/<baseline capsule dir without its leading />/workdir/evr_<32 hex>.json
```

The 32 hex characters are a uuid v7, so the names sort by when the runs started. The file is
replaced in one rename after every run with `complete: false`, and a last time with
`complete: true`, so an interrupted run leaves a record of the runs it finished.
[`mur eval diff --run`](cli.md#mur-eval-diff-run) reads it and nothing else: the record holds
every measure it prints, copied from the sessions' traces when they ran.

| Field | Type | Notes |
|---|---|---|
| `record_version` | u32 | `1` |
| `run_id` | string | `evr_<32 hex>`, the file name without `.json` |
| `started_at_ms` | u64 | Unix milliseconds |
| `ended_at_ms` | u64 \| null | Unix milliseconds; `null` until `complete` |
| `complete` | bool | `true` once every run is recorded |
| `dataset` | string | The dataset file, absolute |
| `repeat` | u32 | `--repeat` |
| `arms` | array | One object per manifest, `baseline` first: `name` (`baseline` \| `variant`), `manifest` (absolute path), `manifest_sha256` (hex, of the manifest file's bytes), `model` (`inference.model`, or `null`) |
| `cases` | array | One object per dataset line, in file order |

Each `cases[]` entry:

| Field | Type | Notes |
|---|---|---|
| `case_id` | string | |
| `task_path` | string | As written in the dataset |
| `start` | string \| null | The `start` directory, absolute |
| `start_sha256` | string \| null | The source's [start digest](#start-digest), taken before any run |
| `check` | object \| null | `command` (string), `files` (absolute path or `null`), `timeout_secs` (u64) |
| `runs` | array | One object per run, in the order they ran |

Each `runs[]` entry:

| Field | Type | Notes |
|---|---|---|
| `arm` | string | `baseline` \| `variant` |
| `repeat` | u32 | 0-based |
| `order` | u32 | `0` when this arm ran first in its repeat, `1` when second |
| `session_id` | string \| null | `null` when staging failed |
| `records_dir` | string \| null | The session's [records directory](workdir.md#records-directory) |
| `workdir` | string \| null | The session's work folder |
| `start_sha256` | string \| null | The digest of the start as copied into this run's work folder |
| `outcome` | string | `completed`, `launch_failed` (the launch returned an error), `stage_failed` or `start_mismatch` (not launched) |
| `exit_status` | string \| null | The trace's `session_end.exit_status` |
| `check_result` | string \| null | `pass`, `fail`, `timed_out`, `error`, `not_run`; `null` for a case with no check |
| `check` | object \| null | The [check outcome](#check-outcome); `null` when the check did not run |
| `attachment_id` | string \| null | The [attachment](#record-attachments) holding this run's check result; `null` when the check did not run or none could be written |
| `attachment_error` | string \| null | `<code>: <message>` saying why no attachment was written for a check that ran; `null` otherwise |
| `turns` | u32 \| null | From the trace; `null` when it could not be read |
| `input_tokens` | u64 \| null | The provider's count summed over the session's inference records, or the session's total where no driver reported one |
| `output_tokens` | u64 \| null | The same, for output |
| `cached_tokens` | u64 \| null | The provider's cache-read count, beside `input_tokens`; `null` when no driver reported it |
| `cache_write_tokens` | u64 \| null | The provider's cache-write count, on the same terms |
| `agent_ms` | u64 \| null | The sum of the trace's `task_end.duration_ms` |
| `spend_tokens` | u64 \| null | The tokens the session's spend meter was charged, the number [`inference.max_session_tokens`](manifest.md#field-inference) counts, read back from the trace as listed below. `null` for a run never launched or whose trace could not be read; a record from an older `mur` has no key |
| `scores_overall` | string \| null | `overall` of the session's `hooks/eval.jsonl` [`dataset_run`](#structured-evaluation-evaljsonl) record, or `null` |

`spend_tokens` is the sum over the session's trace of:

| Line | Charge |
|---|---|
| `inference` carrying both `input_tokens_actual` and `output_tokens_actual` | `input_tokens_actual + cached_tokens + cache_write_tokens + output_tokens_actual`, an absent cache count read as 0 |
| Any other `inference` | `input_tokens + output_tokens`, an absent count read as 0. This covers the runtime's own counts and a `transport: process` harness's reported counts |
| `inference_retry` | `charged_tokens` |

Thinking tokens are never added; the meter does not charge them. One charge the trace does not
state: an agent-loop call whose last attempt failed with no provider `usage` (a dispatch error, a
refused status, an unreadable or `"error"` response) is charged the runtime's input estimate, or
its input and output estimates when the response could not be parsed, and its failed `inference`
line carries neither token count. Such a call reads as 0, so `spend_tokens` can be below what the
meter counted for a session whose last call failed that way. The tokens a delegated child spent
are in the child's own trace.

### Check outcome { #check-outcome }

| Field | Type | Notes |
|---|---|---|
| `result` | string | `pass`, `fail`, `timed_out` or `error` |
| `exit_code` | i32 \| null | `null` when the command timed out or never ran |
| `duration_ms` | u64 | From the command's start to its exit or kill; `0` when it never started |
| `resource_limit` | string \| null | The host resource limit that killed the command |
| `output_tail` | string | The last 4096 bytes of stdout followed by stderr |
| `output_log` | string \| null | `logs/check.log` in the session's records directory, `0600`, holding stdout then stderr |
| `error` | string \| null | Why the result is `error`, naming the path a refused copy stopped at; beside another result, why `logs/check.log` could not be written |
| `containment` | string | The class the session's `session_start.containment_achieved` recorded, which the check ran under |

### Start digest { #start-digest }

The digest of a `start` directory, and of its copy in a work folder: sha256, in lowercase hex,
over every entry beneath the directory, in byte-wise order of its relative path. Each entry adds:

| Part | Value |
|---|---|
| Kind | `d` for a directory, `f` for a regular file |
| A space | |
| Mode | The permission bits, `mode & 0o7777`, in octal: `644`, `755` |
| A space | |
| Path | Relative to the directory, `/`-separated |
| `\0` | |
| For a file only | Its length in decimal, `\0`, then its bytes |

The directory itself contributes nothing, and a symbolic link or special file anywhere beneath it
refuses the run before it starts. Two copies digest equal exactly when they hold the same names,
modes and bytes.

---

## OTel span emission

Setting [`observability.otel_endpoint`](manifest.md#field-observability) turns on two independent
export paths:

| Path | Exports | Failures |
|---|---|---|
| The runtime's own emitter | Each span as an OTLP/HTTP JSON POST to `<otel_endpoint>/v1/traces`, sent as its event happens; the root `capsule.session` span goes last. Always present — no artifact required | Logged to `workdir/logs/otel.log` |
| Hook-side export | The runtime injects the endpoint as the `MURMUR_OTEL_ENDPOINT` environment variable into every hook component. `murmur/hook-grafana` (and any hook that reads it) uses this to export its own enriched span tree | Logged to `workdir/logs/hook-<name>.log` |

Neither path can suppress or corrupt the other, and a failure on either is non-fatal.

**Span schema** — how `trace.jsonl` events map to OTel span names and attributes:

| Span name | Source event | Attributes |
|---|---|---|
| `capsule.session` | One per task; one per launch for a script capsule | `exit_status`; `murmur.record.head`, `murmur.record.lines` and `murmur.record.key_id` (below) |
| `capsule.inference` | `inference` | `turn`, `input_tokens` and `output_tokens` (each when the turn was counted at all), `decision`, `stop_reason` (the provider's own reason, on every agent-loop turn), `tool_name` (when the response asked for one), `input_tokens_actual`, `output_tokens_actual`, `cached_tokens`, `cache_write_tokens` and `thinking_tokens` (each when the driver reported it), plus `origin` and `model` for a hook-run completion |
| `capsule.tool_call` | `tool_call` | `tool_name`, `input_bytes`, `output_bytes`, `duration_ms`, `status` |
| `capsule.shell` | `shell` | `command` (first 200 characters), `exit_code`, `duration_ms` |
| `capsule.compaction` | `compaction` | `tokens_before`, `tokens_after` |

Every span carries two resource attributes: `service.name` (the capsule name) and
`service.version` (the manifest `version`). The `skill_call`, task and A2A events have no span of
their own — they appear in `trace.jsonl` alone.

A `capsule.session` span covers one task, under its own trace id. A launch that handles three
queued tasks therefore posts three of them, where `trace.jsonl` holds a single
`session_start`/`session_end` pair around three `task_start`/`task_end` pairs. Correlate the two
by task, not by session.

The `capsule.session` span is a copy of the trace's chain head that the host cannot later
rewrite, held wherever the spans are exported:

| Attribute | Value |
|---|---|
| `murmur.record.head` | The line hash of the last `trace.jsonl` line when the span was posted: the `session_end` line for the session's last span, the seal's `head` |
| `murmur.record.lines` | That line's number, as a string |
| `murmur.record.key_id` | The `key_id` of the key that sealed it. Absent on a span posted before `session_end`, and when no key was usable |

An agent session posts each task's `capsule.session` span when the next task begins, and the last
one at teardown, after `session_end` is sealed. A script capsule posts one `capsule.session` span
for its run, with a `capsule.tool_call` child for each `invoke`, and stamps its outgoing
`murmur:message/send` requests, and their `a2a_send.traceparent`, with that session span.

**Non-obvious behaviour:**

- Each span except an agent session's `capsule.session` is POSTed as its event happens, over a
  connection the agent loop waits on, so a slow endpoint slows the session down.
- `trace.jsonl` is written whether or not `observability.otel_endpoint` is set, and whether or not
  the endpoint is reachable.
- A session that belongs to a [formation](cli.md#mur-run-formation) hands its formation id to every
  hook as `MURMUR_FORMATION_ID`, and `murmur/hook-grafana` adds it to the root span as
  `murmur.formation_id`. A session in no formation hands none.
