---
name: author-murmur-capsule-manifest
description: Author or revise a Murmur runtime capsule manifest (murmur.yaml) for `mur run`, translating a plain-language use case into the smallest correct capsule definition — identity, artifacts, capabilities, inference, and context. Use when creating or changing a runtime capsule manifest; do not use for an artifact build or publish manifest.
---

# Murmur Capsule Manifest Authoring

Use this skill when you need to create or revise a **runtime capsule manifest** (`murmur.yaml`) for `mur run` from a plain-language use case.

Assume the requester may know nothing about Murmur. Translate their desired workload into the smallest correct capsule definition. Do not make them learn the schema before you can help them.

Schema reference: https://docs.murmur.nexus/reference/manifest/

## What you are creating

A Murmur capsule manifest describes **one runtime assembly**:

- the capsule's identity;
- the artifacts participating in this launch;
- what those artifacts and the capsule may reach or execute;
- how model inference is performed, if a model is needed;
- context, lifecycle, observability, persistence, peer exchange, and exported files when the use case requires them.

Do **not** confuse this with an artifact build/publish manifest. The capsule manifest says what this launch assembles and permits. An artifact's own manifest says what that artifact is and how it is packaged or implemented.

The manifest is not merely configuration. Treat it simultaneously as:

1. an executable security boundary;
2. a reproducibility contract;
3. a capability declaration;
4. an incident/audit record;
5. an engineering agreement that another person should be able to inspect without reading the implementation.

That changes how you author it: every extra declaration needs a reason.

---

## Authoring doctrine

Apply these rules before thinking about individual fields.

### Start from absence

Murmur is intentionally sparse. Do not begin from a large template and delete things. Begin with identity and the artifacts that are definitely required, then add capabilities only because the workload needs them.

Omission is often meaningful: no network allow-list means no IP destinations; no shell allow-list means no shell binaries; a hook without per-hook grants starts with no network or filesystem access.

When you can run the capsule, prefer this loop:

1. write the minimum;
2. run it;
3. inspect the failure or warning;
4. add the smallest declaration that resolves the real requirement;
5. repeat.

### Declare roles, not implementations

In the capsule manifest, describe the role an artifact plays:

- `tool` — a capability the capsule can invoke;
- `driver` — the inference adapter used by `transport: http`;
- `hook` — lifecycle/runtime behavior supplied by an artifact;
- `skill` — packaged guidance or instructions.

Do not put artifact implementation details such as packaging into the capsule manifest. Those belong to the artifact's own manifest.

### Pin what must be reproducible

For registry artifacts, use concrete versions. Treat a version as identity and a channel such as `latest`, `stable`, or `edge` as a moving pointer. A production or shared capsule should be reproducible from its manifest plus lock state.

Do not invent artifact names or versions. Use the artifacts provided by the requester, already present in project context, or discoverable from the relevant registry/configuration. If you cannot resolve a required artifact, state the unresolved dependency instead of fabricating one.

### Secrets are references, never manifest data

Never place credentials, tokens, passwords, or API keys literally in `murmur.yaml`.

Use environment references such as:

```yaml
gateway:
  endpoint: https://<provider-host>
  api_key: ${PROVIDER_API_KEY}
```

A manifest is plaintext that will be committed, diffed, shared, logged, and pasted into incidents. A literal secret in it is already a disclosure.

### One question gets one answer

Do not configure the same semantic choice through multiple mechanisms.

Examples:

- choose exactly one of `inference.system_prompt`, `system_prompt_file`, or `system_prompt_artifact`;
- choose either `interpreter_runtime` or `staged_runtime` for a given binary, never both;
- do not keep a broad shell path as a "fallback" when a narrower structured tool already performs the operation.

Redundancy is not resilience when one path is broader than the other. The broader path becomes the real security surface.

### Modifiers never imply their gate

A field that refines an existing capability does not grant the capability itself.

Examples:

- a `source:` path only works when local sourcing is enabled for that artifact;
- `interpreter_runtime` or `staged_runtime` only applies to a binary already listed in `shell.allow`;
- `system_prompt_artifact` requires an artifact declared in `artifacts:` and eligible as prompt payload.

When a refinement seems to have no effect, look for the missing gate rather than widening unrelated permissions.

### Configure mechanisms completely

A threshold, budget, or policy is useful only if the mechanism that acts on it exists.

Before adding a knob, ask: **what runtime component reads or enforces this?** If nothing does, omit it. Do not create a manifest that looks safer or more controlled than the runtime behavior actually is.

### Choose a mode before its fields

Some fields belong to a specific operating mode. Pick the mode first and write only that mode's dialect.

The most important partition is inference:

- `transport: http` uses a Murmur driver artifact, endpoint, model, and optional API-key reference;
- `transport: process` invokes a host CLI command and does not use the HTTP driver fields;
- no `inference:` block means the capsule runs without model inference.

Do not mix fields from both transports. Accepted-but-inert fields are still bad manifest design because they mislead the next reader.

### Do not restate mechanical defaults without a reason

Explicitness has a maintenance cost. Declare a default only when changing it, or when a security-relevant choice must be visible in the file.

Examples of defaults you often do **not** need to restate:

- `inference.transport: http`;
- `lifecycle.task_acceptance: single`;
- `lifecycle.after_task: exit`;
- `trace.capture: meta`.

Model limits follow the same rule. `inference.max_turns` omitted means no turn cap; set it only when a task must stop after a fixed number of turns. `inference.max_tokens` and `context.max_tokens` default to the `max_output_tokens` and `context_window` the driver's `models:` table declares for the model. Set `inference.max_tokens` when the driver declares no limits for the model, which otherwise refuses the launch with `E-RUN-052`, or to send a smaller cap. A driver whose `models:` table lists models refuses any other model with `E-RUN-068` whatever the caps say, unless its `murmur.yaml` declares `serves_only_listed_models: false`: change the model to one the error names. Run `mur doctor` to see the cap, window, input ceiling and input budget each driver choice resolves to.

`effort` and `thinking` are optional keys beside `model` under `inference`, each `inference.alternates` entry and `inference.compaction`. Under `transport: process` only the two directly under `inference` are valid, and the process driver passes them to its harness. Leave them out unless the user asks: the driver's `murmur.yaml` must declare the value for the model, and `mur run` and `mur doctor` refuse any other with [`E-RUN-070`](https://docs.murmur.nexus/reference/diagnostics/#e-run-070).

When omission and an explicit empty collection mean different things, preserve that distinction. For example, a tool/driver `network.allow: []` is a deliberate narrowing to zero, while omitting that per-artifact network block means it inherits the capsule ceiling.

### The weakest declaration defines the posture

Do not assess a manifest by counting narrow grants. Find the declaration that most weakens containment.

The canonical example is:

```yaml
capabilities:
  filesystem:
    workdir_exec: true
```

This is needed when the workload must execute binaries it produced inside the workdir, such as compiled test binaries. It also makes `shell.allow` unenforceable for workdir-produced executables and caps the achieved containment class at `advisory`.

Use it only when the workload genuinely needs compile-and-run behavior. Interpreted workflows can often keep it `false` by running source through an allowlisted interpreter.

### Know what is enforced and where

For every security-relevant declaration, be able to answer:

- what component enforces it;
- on which platform(s) that enforcement exists;
- whether it is a hard runtime wall or merely a provider/application parameter.

Examples:

- `inference.max_turns` is a Murmur turn ceiling, and omitted there is none;
- `inference.max_tokens` is passed to the provider and an unsupported upper value may fail at the provider;
- cgroup resource controls are Linux-specific;
- containment guarantees differ by platform and host capability.

Never rely on an advisory value for a property that must be impossible to exceed.

### Treat ingress separately from egress

A capability that lets data **enter** the capsule deserves its own decision even if the same host is already reachable outbound.

`capabilities.peer_fetch` is deliberately separate from `capabilities.network`: redeeming a peer file writes content into the capsule workdir and therefore creates an ingestion and prompt-injection surface.

Do not infer ingress permission from network permission or vice versa.

---

## How to turn a use case into a manifest

Do not begin by asking the requester for Murmur field names. Build a capability brief in ordinary workload terms.

### 1. Identify the task boundary

Determine:

- What is the capsule expected to do?
- What inputs does it receive?
- What outputs must survive or be exposed?
- Is it one task and exit, or a service that accepts many tasks?
- Does it need model inference at all?

Examples:

- **research capsule**: receive a question, retrieve allowed sources, synthesize a report, write results;
- **coding capsule**: inspect a repository, edit files, run selected developer tools/tests, return a patch or result;
- **review capsule**: read existing files/diffs and produce findings without modifying the project;
- **worker capsule**: accept queued tasks, process them repeatedly, and sleep between tasks.

### 2. Build the artifact inventory

List every artifact that participates. The list is explicit; do not assume transitive artifacts will appear for you.

For each artifact decide:

- role: `tool`, `driver`, `hook`, or `skill`;
- registry version, or local source when intentionally authoring a local skill;
- whether it needs artifact-specific `config:`;
- whether its effective capabilities should be narrower than the capsule ceiling;
- whether it needs durable `state`.

A registry artifact normally looks like this, named by its full name `<scope>/<name>` (`murmur/<name>` for one Murmur publishes, `local/<name>` for one installed from a `.mur.zip` file):

```yaml
artifacts:
  - name: <scope>/<artifact-name>
    version: "<pinned-version>"
    runtime: tool
```

A local skill keeps its bare name, with no scope:

```yaml
artifacts:
  - name: project-conventions
    source: ./skills/project-conventions/
    runtime: skill
```

For a local `runtime: skill`, `local_source` defaults to enabled. Do not add a meaningless registry `version` beside `source:`; local-source versions are ignored.

The folder is an [Agent Skills](https://docs.murmur.nexus/how-to/package-skill-artifact/#step-1-write-the-skill-folder) folder: a root `SKILL.md`, named exactly so, whose front block gives `name` (equal to the folder's name) and `description`, and no `murmur.yaml`. Anything else is refused at launch with [`E-BLD-009`](https://docs.murmur.nexus/reference/diagnostics/#e-bld-009).

### 3. Decide inference architecture

#### No model

Omit `inference:` entirely when the capsule only runs tools or infrastructure behavior.

#### HTTP inference

Use when model calls should go through a Murmur driver artifact.

Required structure:

```yaml
artifacts:
  - name: <scope>/<driver-artifact>
    version: "<pinned-version>"
    runtime: driver
    gateway:
      endpoint: https://<provider-host>
      api_key: ${PROVIDER_API_KEY}

inference:
  model: <model-id>
  driver:
    artifact: <scope>/<driver-artifact>
```

Rules:

- the provider's URL and key go in `gateway:` on the driver's own `artifacts:` entry; `inference.endpoint` and `inference.api_key` are refused with `E-MAN-003`;
- the driver artifact named under `inference.driver.artifact` must also appear in `artifacts:` as `runtime: driver`, and its entry must carry `gateway:`;
- `gateway.endpoint` must use `https://`; `http://` is only valid for loopback hosts, and userinfo (`user@`), `${`, a query or a fragment are refused;
- never list the provider host in `network.allow`: the gateway does not use that entry, and it gives every tool and shell subprocess direct, unkeyed reach to the provider (`W-SEC-025`);
- a provider that takes no key, such as a local model server, is declared with `keyless: true` in place of `api_key`; a `gateway:` with neither is refused with `E-CAP-018`, whatever its address;
- use `inference.driver.config` for settings that make sense for the driver role generally;
- use the driver's own artifact `config:` for implementation-specific settings, never for a key;
- a WASM tool or hook that calls a third-party API takes its key the same way, through `gateway:` on its own entry; those gateways are not metered by the spend ceilings, which `W-SEC-030` reports at launch.

#### Process inference

Use when the capsule intentionally delegates inference to a host CLI such as a supported Claude Code or Codex-compatible command.

```yaml
capabilities:
  harness:
    paths:
      - { path: <folder-the-driver-declares>, access: read-write }
  network:
    allow: [<host-the-driver-declares>]
inference:
  transport: process
  driver:
    artifact: <process-driver-artifact>
  command: <optional-cli-path>
  model: <optional-model-id>
```

Do not give any `runtime: driver` entry a `gateway:`; it is refused with `E-MAN-003`.

The harness and every program it starts run under the capsule's containment class, like a shell command: each program it starts besides itself must be in `capabilities.shell.allow`, and `capabilities.resources.memory_bytes` bounds its address space. Its process driver declares the folders and hosts the harness needs; grant each under `capabilities.harness.paths` and `capabilities.network.allow`, or the launch is refused with `E-CAP-021`. Run `mur run --explain-scope` to see every need and whether it is granted.

### 4. Derive capsule-wide capabilities from actual operations

Think in verbs, not fields.

#### Network

Ask: **Which exact destinations must this workload contact?**

```yaml
capabilities:
  network:
    allow:
      - https://api.example.com
      - https://registry.example.org
```

Prefer scheme + host, and port when needed. Do not add broad domains "just in case".

`network.unix_sockets` defaults to `false`. Set it to `true` only when the workload genuinely needs local daemon sockets. It is coarse-grained and can expose sensitive sockets reachable by the process, so it is a major posture change.

#### Filesystem

Ask: **Which part of the work folder does the capsule actually need?**

```yaml
capabilities:
  filesystem:
    scope: project
```

`scope` must be relative and cannot escape via `..`. If the capsule should see its full accessible workdir, the top-level scope can normally be omitted.

Do not confuse workdir access with durable state. They are different grants.

#### Shell

Ask: **Which host binaries are truly necessary?**

```yaml
capabilities:
  shell:
    allow:
      - git
      - rg
      - python3
```

Each entry is a bare binary name, found on the `PATH` `mur run` starts with. A path such as `/opt/uv/bin/uv` is refused with `E-MAN-003` when the manifest is read; name the binary `uv` and put `/opt/uv/bin` on `PATH` instead.

Prefer a structured Murmur tool over a raw binary when both accomplish the same job. Add shell only when the workload needs the general host executable.

Use `strip_env` to remove sensitive/unnecessary subprocess environment variables. Keep only the baseline environment genuinely required by allowed commands.

An allowlisted CPython or Perl interpreter needs no declaration for its own standard library and installed packages: on Linux, `mur` asks the interpreter for its import path and grants those directories read-only (`mur run --explain-scope` lists them under `derived interpreter runtime`). Do not add `interpreter_runtime` for them.

Likewise, allowlisted commands in a capsule with a non-empty `capabilities.network.allow` get the host's TLS trust store read-only on Linux (`mur run --explain-scope` lists it under `trust store`). Do not add `interpreter_runtime` for `/etc/ssl` or another CA-certificate directory.

A tool artifact whose own `murmur.yaml` has a `programs:` block declares what each host program it runs needs (libraries by soname, files beside them, its program folder, fonts, the CA bundle, `/etc` names). A capsule that pins the tool with `mur install` and lists the program in `shell.allow` gets those needs read-only on Linux (`mur run --explain-scope` lists them under `declared needs`; `mur doctor` warns with `W-RUN-011` for each one the host lacks). Do not add `interpreter_runtime` or `host_paths` for paths a tool already declares; see [Declared program needs](https://docs.murmur.nexus/reference/containment/#declared-program-needs). The same block can pin a download of the program per platform (`programs.<program>.download`: `url`, `sha256`, optional `run`): `mur install` fetches it once into `~/.murmur/programs/`, and a capsule that pins the tool with `mur install` and lists the program in `shell.allow` runs that copy by name, unless a program of that name is on the host's `PATH`. Do not add a `PATH` entry or a host path for such a program; `mur doctor` warns with `W-RUN-012` when no copy is usable. See [Pinned program downloads](https://docs.murmur.nexus/reference/containment/#pinned-program-downloads).

On Linux kernel tiers every command also gets a private `/proc` (its own processes, `cpuinfo`, `meminfo`, `stat`) and, on `scoped`, read-only `/etc/hosts` and `/etc/nsswitch.conf`. Do not grant `/proc` or those files. A capsule that allows `node` still needs `/etc/ssl/openssl.cnf` (the one file, `list_dir: false`) under `interpreter_runtime` on `node`, the system library folder there if a native addon loads libraries, and `capabilities.resources.memory_bytes` of at least 32 GiB (`W-RUN-010` warns below it); see [How to run Node tests in a capsule](https://docs.murmur.nexus/how-to/run-node-tests-in-capsule/).

If another interpreter, or a directory a recognised one does not report (such as a virtual environment's `site-packages`), needs host runtime directories outside the workdir, use one of:

- `interpreter_runtime` — explicitly grants the required host runtime directories;
- `staged_runtime` — mounts an already-pinned runtime tree into a `sealed` capsule.

Both require the binary to already be in `shell.allow`. They are mutually exclusive per binary.

#### Environment

`capabilities.env.allow` exposes selected **non-secret** host environment values to WASM components. Do not use it as a secret-delivery mechanism; credential-shaped variables are intentionally filtered.

#### Resource bounds

Use `capabilities.limits` for component-level WASM limits and `capabilities.resources` for subprocess-tree limits.

Only override defaults when the workload needs a different hard ceiling. CPU time (`cpu_seconds`) and the cgroup CPU cap (`cgroup_cpu_percent`) have no default: an unset field means no CPU bound, so set them when the capsule needs one. Useful subprocess controls include:

- process/task count;
- open files;
- single-file size;
- CPU seconds;
- per-process memory;
- Linux cgroup aggregate memory, PID, CPU, and I/O limits;
- total size of the work folder, `$HOME` and `$TMPDIR` together (`workdir_max_bytes`; under `--workdir` the whole folder counts).

If the capsule runs untrusted or potentially runaway developer commands, resource limits are part of the security design, not performance tuning.

#### Containment

Use:

```yaml
capabilities:
  containment: sealed
```

only when the workload requires that minimum class and the deployment host can provide it. Valid floors are `advisory`, `scoped`, and `sealed` in ascending strength. A capsule that declares a computer tool — a tool artifact whose own `murmur.yaml` carries a `provider_tool:` block — [requires `sealed`](https://docs.murmur.nexus/reference/containment/#provider-tools); below it the launch is refused with [`E-CAP-003`](https://docs.murmur.nexus/reference/diagnostics/#e-cap-003).

Do not claim a stronger posture than another field makes possible. In particular, `workdir_exec: true` collapses the achieved posture to `advisory`.

#### Spawn

Use `capabilities.spawn.allow` only when this capsule may create named sub-capsules. List exact allowed capsule full names (`<scope>/<name>`); no two may share the part after the `/`. Do not use shell permissions as a substitute for Murmur capsule spawning.

A child starts in an empty work folder. When a child must read or run this capsule's files — a reviewer running the tests, for example — also list it under `capabilities.spawn.workdir_snapshot`: each delegation to it then starts in a copy of this capsule's work folder, and nothing the child writes reaches the original. Every entry must also be in `spawn.allow`, and the copy counts against the child's `capabilities.resources.workdir_max_bytes`.

Set `capabilities.spawn.dispatch: true` only when this capsule must keep answering while a sub-capsule works. It adds `dispatch-task`, whose sub-capsule outlives the task that started it and reports back as a new task. It needs a non-empty `spawn.allow`, `lifecycle.task_acceptance: queue` and `lifecycle.after_task: sleep`; any other lifecycle is refused with [`E-RUN-074`](https://docs.murmur.nexus/reference/diagnostics/#e-run-074).

#### Peer file ingestion

Use `capabilities.peer_fetch.allow` only when the capsule must redeem file handles from specific peers. This is separate from general network access and its `allow` list must be non-empty when present.

### 5. Decide per-artifact grants correctly

This is one of the most important Murmur distinctions.

#### Hooks: start at zero

A hook inherits neither the capsule network ceiling nor the capsule filesystem. Grant each hook exactly what it needs on its own artifact entry.

```yaml
artifacts:
  - name: <scope>/<hook-artifact>
    version: "<version>"
    runtime: hook
    capabilities:
      network:
        allow:
          - https://telemetry.example.com
      filesystem:
        scope: hook-state
```

Hook-specific grants may also include:

- `state` for durable state;
- `filesystem.records: true`, in place of a `filesystem.scope`, for a hook that writes records — a scorer such as `murmur/hook-eval` writing `eval.jsonl`. Its current directory becomes the session records directory's `hooks/`, outside the workdir, where `mur eval` reads `hooks/eval.jsonl`. Declaring it beside `scope`, on a non-hook entry or at capsule scope fails with `E-MAN-003`;
- `task_io.read: true` to read task input/result through the host interface;
- `conversation.read: true` to read the capsule conversation record through the host interface.

Do not put hook-only grants at capsule scope or on tools/drivers.

#### Tools and drivers: inherit and clamp

A tool or driver with no per-artifact capability block inherits the capsule-wide ceiling. A per-artifact block narrows it:

```yaml
capabilities:
  network:
    allow:
      - https://api.example.com
      - https://other.example.com

artifacts:
  - name: local/focused-tool
    version: "<version>"
    runtime: tool
    capabilities:
      network:
        allow:
          - https://api.example.com
      filesystem:
        scope: cache
```

The effective network/filesystem grant is the intersection of the artifact declaration and capsule ceiling. A narrowing can subtract, not widen.

Write a narrowing at least as specific as its ceiling. For example, a bare `api.example.com` does not fit beneath a ceiling of `https://api.example.com` because the bare host implies more schemes/ports.

`state` is the deliberate exception: on tools/drivers/hooks it opens a separate durable state directory and therefore widens storage beyond the workdir rather than narrowing it.

### 6. Add artifact configuration only where it belongs

Use `config:` on an `artifacts:` entry for settings specific to that exact artifact implementation:

```yaml
artifacts:
  - name: local/corpus-tool
    version: "<version>"
    runtime: tool
    config:
      read_recent:
        default: 20
        max: 100
```

Under `transport: http` the runtime retries a rate limit, a provider `5xx` or a dropped connection itself; tune it with `inference.retry` (`max_retries`, `initial_delay_ms`, `max_delay_ms`), not with driver config. `inference.retry` is refused under `transport: process`. Use `inference.driver.config` for other driver-role behavior, such as a timeout, **only when the selected driver actually documents and supports those keys**.

The runtime validates the shape of these config blocks, not their semantics. Do not invent config keys.

### 7. Add context only for a reason

`context.max_tokens` is the context window and is distinct from `inference.max_tokens`, which is the per-turn model output cap. Omitted, the window is the `context_window` the driver's `models:` table declares for the model; set it only to override that, or for a model the driver does not list and still serves. Compaction's threshold and `context.seed_budget` are fractions of the input budget: the driver's `max_input_tokens` for the model, or the window less the output cap, whichever is smaller. A window at or below the output cap leaves no input budget and refuses the launch with `E-RUN-055`, so a smaller window needs a smaller `inference.max_tokens`.

For HTTP inference, context compaction requires a context window. The compaction settings refine that mechanism; do not add them to a process-inference capsule where they are inert.

Example pattern:

```yaml
context:
  max_tokens: 120000

inference:
  # ...HTTP inference...
  max_tokens: 16000
  compaction:
    threshold: 0.85
```

The actual compaction behavior also depends on a suitable hook artifact whose binding is defined by the artifact itself. The capsule operator includes the hook but does not rewrite the hook's binding contract in the capsule manifest.

Use `context.record: off` when durable conversation recording is intentionally unwanted. Otherwise the default is `on` for HTTP sessions, except that a capsule declaring `lifecycle.conversation: stateless` keeps a record only with an explicit `context.record: on`, a hook granted `conversation.read`, or a `mur run --resume` launch. Write `context.record: on` beside a declared `stateless` when the operator will resume its sessions.

Use retention only when you have an actual retention requirement. Omission means records are not automatically deleted.

### 8. Choose lifecycle from workload shape

For a normal one-shot capsule, defaults are usually sufficient:

- accepts one task;
- exits after it finishes.

For a long-running worker:

```yaml
lifecycle:
  task_acceptance: queue
  after_task: sleep
  queue_depth: 4
```

Rules:

- `queue_depth` only matters in queue mode, where it must be `1` or more: `queue_depth: 0` under `task_acceptance: queue` is refused with [`E-MAN-003`](https://docs.murmur.nexus/reference/diagnostics/#e-man-003);
- a queue capsule holds one running task plus `queue_depth` waiting ones. Under `after_task: sleep`, [`max_running`](https://docs.murmur.nexus/reference/manifest/#lifecycle-max-running) (`1` to `16`, default `1`) runs up to that many tasks at once, each of a different context, and they share the work folder; above `1` it is refused with [`E-MAN-003`](https://docs.murmur.nexus/reference/diagnostics/#e-man-003) beside `transport: process`, `code_mode`, a hook, `capabilities.install` or a non-empty `capabilities.spawn.allow`; for a roster member that several members may call, `mur doctor` reports [`W-ROS-001`](https://docs.murmur.nexus/reference/diagnostics/#w-ros-001) with the `queue_depth` that holds every caller;
- `after_task: sleep` is for a capsule intended to remain available;
- use `conversation: threaded` only when tasks sharing a context should accumulate conversational history;
- add `input_timeout_secs` only when tools can request human/input replies and indefinite waiting is unacceptable;
- add [`keep_working`](https://docs.murmur.nexus/reference/manifest/#lifecycle-keep-working) (`message` and `limit`, both required, `limit` at least `1`) only when the operator wants the agent kept working past its turn ends until a budget is spent; every continuation resends the whole context, so pair it with `inference.max_turns`, a spend ceiling or `mur run --deadline`. Omit it to keep the default, where a task ends at its first turn end;
- add [`done_check`](https://docs.murmur.nexus/reference/manifest/#lifecycle-done-check) (`command` and `limit` required, `timeout_secs` default `600`) only when a command can say whether the work is done, such as `cargo test --quiet`; its program must be in `capabilities.shell.allow`, a failing run reopens the task up to `limit` times, and a task at the limit still ends `ok` with `task_end.done_check.met: false`. Omit it to end a task when the model stops.

### 9. Add observability deliberately

The runtime already produces local trace data. Add external OTel export only when needed:

```yaml
observability:
  otel_endpoint: http://localhost:4318
```

`trace.capture: content` stores unredacted inference bodies, tool outputs, and the request and response bodies of every HTTP request a tool, hook or script capsule sends on its own, in blobs. Treat that as sensitive data collection, not a harmless debugging switch. Prefer the default metadata-only capture unless full content is required.

Evaluation scorer configuration is meaningful only when the corresponding evaluation hook/artifact is actually present and supports the intended scorer behavior. A scoring hook must declare `capabilities.filesystem.records: true`; with `scope: .` it writes `eval.jsonl` into the workdir, where `mur eval` does not read it.

### 10. Add exports only when another actor must read files

`exports.files` and `exports.peer_files` open read-only views onto explicit workdir subtrees. They do not grant the agent extra filesystem reach; they grant external readers access to data the capsule already produced.

Keep roots narrow and size/TTL ceilings explicit when the use case requires sharing.

---

## Use-case patterns

These are reasoning patterns, not copy-paste manifests. Artifact names, versions, model IDs, package registries, and required binaries are workload-specific and must be resolved rather than guessed.

### Research capsule

Typical shape:

- one inference driver;
- one or more structured research/retrieval tools;
- optional domain skill;
- network only to the model endpoint and explicitly required research sources/services;
- no shell unless local transformation genuinely needs it;
- a narrow output directory if only report files need writing;
- larger context/compaction only for long research sessions;
- one-shot lifecycle unless acting as a research service.

Security bias: prefer structured fetch/search tools over `curl` + broad network. Every additional research source is also an ingestion surface.

### Coding capsule

Typical shape:

- one inference driver or process-inference CLI;
- repository/workdir access;
- a small shell allow-list such as the exact VCS, search, formatter, compiler/runtime, and test commands needed by the project;
- no internet by default;
- add package registries, source hosts, or API endpoints only when the task explicitly requires dependency installation or remote access;
- resource limits appropriate for builds/tests;
- optional project-conventions skill;
- trace metadata by default.

Important distinction:

- editing files and running them through an interpreter usually does **not** require executable workdir files;
- compiling and then executing binaries produced inside the workdir generally **does** require `filesystem.workdir_exec: true`, which weakens containment to `advisory`.

Do not turn on `workdir_exec` merely because the capsule "codes". Turn it on because a concrete workflow must execute workdir-produced binaries.

### Read-only review capsule

Typical shape:

- model inference;
- only read-oriented structured tools where possible;
- no shell if a dedicated diff/file tool suffices;
- no outbound network beyond inference unless required;
- no durable state unless the reviewer truly needs cross-session memory;
- no exports unless findings must be exposed as files.

A review capsule should not inherit a coding capsule's broader grants merely because both operate on source code.

### Long-running worker capsule

Typical shape:

- `task_acceptance: queue`;
- `after_task: sleep`;
- bounded `queue_depth`;
- explicit resource ceilings;
- bounded conversation/trace retention if persistent operation would otherwise accumulate indefinitely;
- narrow state store only when cross-task state is required.

Long-running does not imply broad access. It increases the value of narrow grants because the exposure lasts longer.

---

## Questions to resolve when information is missing

Do not interrogate the requester field-by-field. Ask only questions that materially change the manifest, and phrase them in workload terms.

Good questions include:

- Which model/provider or local inference command should this capsule use?
- Which existing Murmur tools, hooks, skills, or driver artifacts are available, and at what versions?
- What files/directories should the capsule be able to work with?
- Which host commands must it run?
- Does it need internet access? If yes, which exact hosts/services?
- Must it install dependencies or execute compiled artifacts it creates?
- Should state or conversation survive across tasks/sessions?
- Is this one-shot or long-running/queued?
- Must other capsules/operators retrieve files it produces?
- What hard CPU/memory/process/storage ceilings are required?
- What minimum containment class must deployment guarantee?

If the requester does not know a value and a safe omission exists, prefer omission over invention.

If a required artifact name/version, endpoint, model ID, or host path cannot be known from context, leave it clearly unresolved rather than fabricating a runnable-looking value.

---

## Manifest construction order

Use this order when writing the final YAML. It keeps dependencies readable and exposes posture early:

1. `name`, `version`, and an optional `deploy.mur_version` deploy pin, written under `deploy:` — a top-level `mur_version` is refused with [`E-MAN-003`](https://docs.murmur.nexus/reference/diagnostics/#e-man-003);
2. `artifacts`;
3. capsule-wide `capabilities`;
4. `network` only when a fixed A2A internal port is required;
5. `inference`;
6. `context`;
7. `lifecycle`;
8. `observability` / `trace`;
9. `exports`.

Do not add an empty section merely to preserve this order.

---

## Validation pass before you finish

Audit the completed manifest semantically, not just syntactically.

### Identity and inventory

- `name` and `version` are present.
- Every registry artifact has a real pinned version.
- No artifact dependency was assumed transitively.
- Runtime roles describe roles, not implementation technology.
- Local `source:` is intentional and legally gated.

### Inference

- No inference fields exist when no model is required.
- `http` and `process` fields are not mixed.
- HTTP driver is declared as an artifact.
- Remote HTTP endpoints use TLS.
- Model/output/context budgets are not confused.
- Exactly one system-prompt mechanism is used.
- API keys are environment references, never literals.

### Capability posture

- Every network destination has a concrete workload justification.
- Every shell binary has a concrete workload justification.
- `unix_sockets` is off unless explicitly needed.
- `workdir_exec` is off unless executing workdir-produced binaries is required.
- Filesystem scopes are relative and do not escape.
- Ingress via peer fetch is separately justified.
- Spawn allow-list contains only intended child capsules.
- Hard resource ceilings exist where runaway subprocess workloads are plausible.
- The declared containment floor is compatible with the rest of the manifest.

### Per-artifact semantics

- Hook grants start from zero and are explicit.
- Tool/driver network and filesystem blocks only narrow the capsule ceiling.
- Narrowings are at least as specific as their ceiling entries.
- `state` is recognized as a separate durable-store widening, not a narrowing.
- Hook-only grants are not placed on tools/drivers or at capsule scope.
- Artifact config keys are documented by the artifact; none were invented.

### Couplings and modes

- Every modifier has its gate.
- Every threshold/budget has a mechanism that can act on it.
- No question is answered twice.
- No fields belong to a mode that was not selected.
- No derived default is restated without a reason.
- Empty collections are used only when they intentionally differ from omission.
- A narrow structured capability is not undermined by an unnecessary broader fallback.

### Audit honesty

For each meaningful line ask:

> If this capsule caused an incident, would this line accurately describe what was structurally possible and why it was permitted?

If not, remove or tighten it.

---

## Verify with Murmur

When execution is available, do not stop after writing YAML.

1. Install/resolve registry artifacts as appropriate for the project.
2. Inspect effective grants:

```bash
mur run --explain-scope
```

3. Read **warnings**, not just errors. A warning often means a declaration is inert, dropped, weaker than intended, or reducing the achieved containment class.
4. Run the capsule.
5. If it fails because a capability is absent, add the narrowest declaration that satisfies that exact requirement and run again.
6. Re-check effective grants after every security-relevant change.

A manifest that parses but contains inert or misleading declarations is not finished.

---

## Output contract

When this skill is asked to create a manifest:

1. Produce the smallest valid `murmur.yaml` you can justify from the available use-case information.
2. If you have filesystem write access, write/update `murmur.yaml`; otherwise return it in one YAML block.
3. Do not include speculative grants "for convenience".
4. Do not invent artifact names, versions, model IDs, config keys, secret names, host paths, or network destinations.
5. If essential information remains unresolved, mark the unresolved dependency clearly outside the YAML rather than disguising placeholders as a runnable manifest.
6. Briefly explain only the **non-obvious** decisions: broad shell access, executable workdir, unix sockets, durable state, peer ingestion, spawning, content traces, exports, or unusually broad network access.
7. End with the exact validation commands that are applicable, normally including `mur run --explain-scope` and `mur run`.

The goal is not a manifest with many fields. The goal is a manifest whose every line is necessary, enforceable where expected, and explainable.
